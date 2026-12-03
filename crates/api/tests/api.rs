//! Integration tests against a real Redis. Set TEST_REDIS_URL (CI does); otherwise they skip.

use axum::{
    body::Body,
    http::{header, Request, StatusCode},
    Router,
};
use gpuq_api::{build_router, AppState, Config};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;

const TOKEN: &str = "test-token-0123456789";

async fn app() -> Option<(Router, redis::aio::ConnectionManager, std::path::PathBuf)> {
    let url = std::env::var("TEST_REDIS_URL").ok()?;
    let data_dir = std::env::temp_dir().join(format!("gpuq-test-{}", uuid::Uuid::new_v4()));
    for sub in ["inputs", "outputs"] {
        std::fs::create_dir_all(data_dir.join(sub)).unwrap();
    }
    let state = AppState::connect(Config {
        redis_url: url,
        api_token: TOKEN.into(),
        bind: "127.0.0.1:0".into(),
        job_ttl_secs: 60,
        data_dir: data_dir.clone(),
        storage_url: None,
        max_upload_bytes: 1024 * 1024,
    })
    .await
    .expect("redis must be reachable when TEST_REDIS_URL is set");
    let conn = state.redis.clone();
    Some((build_router(state), conn, data_dir))
}

macro_rules! app_or_skip {
    () => {
        match app().await {
            Some(a) => a,
            None => {
                eprintln!("TEST_REDIS_URL not set, skipping");
                return;
            }
        }
    };
}

async fn call(
    app: &Router,
    method: &str,
    uri: &str,
    body: Option<Value>,
    auth: bool,
) -> (StatusCode, String) {
    let mut req = Request::builder().method(method).uri(uri);
    if auth {
        req = req.header(header::AUTHORIZATION, format!("Bearer {TOKEN}"));
    }
    let body = match body {
        Some(v) => {
            req = req.header(header::CONTENT_TYPE, "application/json");
            Body::from(v.to_string())
        }
        None => Body::empty(),
    };
    let resp = app.clone().oneshot(req.body(body).unwrap()).await.unwrap();
    let status = resp.status();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    (status, String::from_utf8(bytes.to_vec()).unwrap())
}

async fn upload(app: &Router, name: &str, bytes: Vec<u8>) -> (StatusCode, String) {
    let req = Request::builder()
        .method("POST")
        .uri(format!("/v1/uploads?name={name}"))
        .header(header::AUTHORIZATION, format!("Bearer {TOKEN}"))
        .body(Body::from(bytes))
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let body = resp.into_body().collect().await.unwrap().to_bytes();
    (status, String::from_utf8(body.to_vec()).unwrap())
}

/// Uploads a small file and returns its input_key.
async fn make_input(app: &Router) -> String {
    let (st, body) = upload(app, "speech.wav", b"RIFFfake".to_vec()).await;
    assert_eq!(st, StatusCode::CREATED, "{body}");
    serde_json::from_str::<Value>(&body).unwrap()["input_key"]
        .as_str()
        .unwrap()
        .to_string()
}

fn transcribe(key: &str) -> Value {
    json!({"type": "transcribe", "params": {"model": "large-v3-turbo"}, "input_key": key})
}

#[tokio::test]
async fn health_needs_no_auth_but_v1_does() {
    let (app, _, _) = app_or_skip!();
    assert_eq!(
        call(&app, "GET", "/healthz", None, false).await.0,
        StatusCode::OK
    );
    assert_eq!(
        call(&app, "GET", "/readyz", None, false).await.0,
        StatusCode::OK
    );
    assert_eq!(
        call(&app, "GET", "/v1/jobs", None, false).await.0,
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn submit_get_list_and_stream_entry() {
    let (app, mut r, _) = app_or_skip!();
    let key = make_input(&app).await;
    let (st, body) = call(&app, "POST", "/v1/jobs", Some(transcribe(&key)), true).await;
    assert_eq!(st, StatusCode::CREATED, "{body}");
    let job: Value = serde_json::from_str(&body).unwrap();
    let id = job["id"].as_str().unwrap().to_string();
    assert_eq!(job["status"], "queued");

    let (st, body) = call(&app, "GET", &format!("/v1/jobs/{id}"), None, true).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        serde_json::from_str::<Value>(&body).unwrap()["input_key"],
        key.as_str()
    );

    let (_, body) = call(&app, "GET", "/v1/jobs?limit=200", None, true).await;
    let list: Vec<Value> = serde_json::from_str(&body).unwrap();
    assert!(list.iter().any(|j| j["id"] == id.as_str()));

    // The worker's contract: a message with this job_id must be on the stream.
    let entries: redis::streams::StreamRangeReply = redis::cmd("XRANGE")
        .arg("jobs:transcribe")
        .arg("-")
        .arg("+")
        .query_async(&mut r)
        .await
        .unwrap();
    assert!(entries
        .ids
        .iter()
        .any(|e| e.get::<String>("job_id").as_deref() == Some(id.as_str())));
}

#[tokio::test]
async fn rejects_bad_input() {
    let (app, _, _) = app_or_skip!();
    for key in [
        "/etc/passwd",
        "../secret.wav",
        "inputs/../../x",
        "a\\b.wav",
        "",
    ] {
        let (st, _) = call(&app, "POST", "/v1/jobs", Some(transcribe(key)), true).await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "key {key:?} must be rejected");
    }
    let (st, _) = call(
        &app,
        "POST",
        "/v1/jobs",
        Some(json!({"type": "transcribe"})),
        true,
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "transcribe without input_key");
    let (st, _) = call(
        &app,
        "POST",
        "/v1/jobs",
        Some(json!({"type": "image", "params": [1]})),
        true,
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "params must be an object");
    for bad in [
        json!({"type": "image", "params": {"prompt": ""}}),
        json!({"type": "image", "params": {"prompt": "a cat", "width": 4096}}),
        json!({"type": "tts", "params": {"text": ""}}),
        json!({"type": "music", "params": {"prompt": "jazz", "duration": 99}}),
    ] {
        let (st, _) = call(&app, "POST", "/v1/jobs", Some(bad), true).await;
        assert_eq!(st, StatusCode::BAD_REQUEST);
    }
    let (st, _) = call(
        &app,
        "POST",
        "/v1/jobs",
        Some(json!({"type": "nope"})),
        true,
    )
    .await;
    assert!(st.is_client_error(), "unknown type");
}

#[tokio::test]
async fn cancel_queued_then_conflict() {
    let (app, _, _) = app_or_skip!();
    let key = make_input(&app).await;
    let (_, body) = call(&app, "POST", "/v1/jobs", Some(transcribe(&key)), true).await;
    let id = serde_json::from_str::<Value>(&body).unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();

    let (st, body) = call(&app, "DELETE", &format!("/v1/jobs/{id}"), None, true).await;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_eq!(
        serde_json::from_str::<Value>(&body).unwrap()["status"],
        "cancelled"
    );

    let (st, _) = call(&app, "DELETE", &format!("/v1/jobs/{id}"), None, true).await;
    assert_eq!(st, StatusCode::CONFLICT);

    // Purge terminal job removes it from Redis (and leaves a 404).
    let (st, body) = call(
        &app,
        "DELETE",
        &format!("/v1/jobs/{id}?purge=true&files=true"),
        None,
        true,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{body}");
    let del: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(del["purged"], true);
    assert_eq!(del["files_deleted"], true);
    let (st, _) = call(&app, "GET", &format!("/v1/jobs/{id}"), None, true).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn terminate_running_and_bulk_delete_terminal_jobs() {
    let (app, mut r, _) = app_or_skip!();
    let (_, body) = call(
        &app,
        "POST",
        "/v1/jobs",
        Some(json!({"type": "tts", "params": {"text": "hello"}})),
        true,
    )
    .await;
    let id = serde_json::from_str::<Value>(&body).unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();

    // Simulate worker starting it.
    let _: () = redis::cmd("HSET")
        .arg(format!("job:{id}"))
        .arg("status")
        .arg("running")
        .query_async(&mut r)
        .await
        .unwrap();

    let (st, body) = call(
        &app,
        "DELETE",
        &format!("/v1/jobs/{id}?terminate=true"),
        None,
        true,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_eq!(
        serde_json::from_str::<Value>(&body).unwrap()["status"],
        "cancelled"
    );

    let (st, body) = call(&app, "DELETE", "/v1/jobs?scope=cancelled", None, true).await;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert!(
        serde_json::from_str::<Value>(&body).unwrap()["deleted"]
            .as_u64()
            .unwrap()
            >= 1
    );
}

#[tokio::test]
async fn unknown_job_is_404() {
    let (app, _, _) = app_or_skip!();
    let (st, _) = call(
        &app,
        "GET",
        "/v1/jobs/00000000-0000-0000-0000-000000000000",
        None,
        true,
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn events_stream_ends_after_terminal_snapshot() {
    let (app, mut r, _) = app_or_skip!();
    let key = make_input(&app).await;
    let (_, body) = call(&app, "POST", "/v1/jobs", Some(transcribe(&key)), true).await;
    let id = serde_json::from_str::<Value>(&body).unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    // Pretend the worker finished it.
    let _: () = redis::cmd("HSET")
        .arg(format!("job:{id}"))
        .arg("status")
        .arg("done")
        .arg("progress")
        .arg("1")
        .query_async(&mut r)
        .await
        .unwrap();

    let (st, body) = call(&app, "GET", &format!("/v1/jobs/{id}/events"), None, true).await;
    assert_eq!(st, StatusCode::OK);
    assert!(
        body.contains("event: job") && body.contains("\"status\":\"done\""),
        "{body}"
    );
}

#[tokio::test]
async fn worker_heartbeat_is_reported() {
    let (app, mut r, _) = app_or_skip!();
    let _: () = redis::cmd("SET")
        .arg("worker:test-pc")
        .arg(json!({"gpu": "RTX", "vram_used_mb": 700, "loaded_model": null}).to_string())
        .arg("EX")
        .arg(30)
        .query_async(&mut r)
        .await
        .unwrap();
    let (st, body) = call(&app, "GET", "/v1/worker", None, true).await;
    assert_eq!(st, StatusCode::OK);
    let v: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v["online"], true);
    assert!(v["workers"]
        .as_array()
        .unwrap()
        .iter()
        .any(|w| w["name"] == "test-pc" && w["gpu"] == "RTX"));
}

#[tokio::test]
async fn submit_rejects_missing_input_file() {
    let (app, _, _) = app_or_skip!();
    let (st, body) = call(
        &app,
        "POST",
        "/v1/jobs",
        Some(transcribe("inputs/not-uploaded.wav")),
        true,
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert!(body.contains("upload it first"), "{body}");
}

#[tokio::test]
async fn upload_is_stored_with_a_server_chosen_name() {
    let (app, _, dir) = app_or_skip!();
    // A hostile client name must not influence where the file lands.
    let (st, body) = upload(&app, "..%2F..%2Fevil.WAV", b"data".to_vec()).await;
    assert_eq!(st, StatusCode::CREATED, "{body}");
    let key = serde_json::from_str::<Value>(&body).unwrap()["input_key"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(
        key.starts_with("inputs/") && key.ends_with(".wav") && !key.contains(".."),
        "{key}"
    );
    assert_eq!(std::fs::read(dir.join(&key)).unwrap(), b"data");
    // No temp files are left behind.
    let leftovers = std::fs::read_dir(dir.join("inputs"))
        .unwrap()
        .filter_map(Result::ok)
        .filter(|e| e.file_name().to_string_lossy().starts_with(".tmp-"))
        .count();
    assert_eq!(leftovers, 0);
}

#[tokio::test]
async fn upload_limits_and_empty_bodies() {
    let (app, _, dir) = app_or_skip!();
    let (st, _) = upload(&app, "a.wav", vec![]).await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "empty upload");
    let (st, _) = upload(&app, "a.wav", vec![0u8; 1024 * 1024 + 1]).await;
    assert_eq!(st, StatusCode::PAYLOAD_TOO_LARGE);
    let files = std::fs::read_dir(dir.join("inputs")).unwrap().count();
    assert_eq!(files, 0, "failed uploads must not leave files");
}

#[tokio::test]
async fn result_download_flow() {
    let (app, mut r, dir) = app_or_skip!();
    let key = make_input(&app).await;
    let (_, body) = call(&app, "POST", "/v1/jobs", Some(transcribe(&key)), true).await;
    let id = serde_json::from_str::<Value>(&body).unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();

    // Not finished yet.
    let (st, _) = call(&app, "GET", &format!("/v1/jobs/{id}/result"), None, true).await;
    assert_eq!(st, StatusCode::CONFLICT);

    // Pretend the worker finished: result file on the shared folder, then the hash update.
    let result_key = format!("outputs/{id}.json");
    std::fs::write(dir.join(&result_key), br#"{"text":"hello"}"#).unwrap();
    let _: () = redis::cmd("HSET")
        .arg(format!("job:{id}"))
        .arg("status")
        .arg("done")
        .arg("result_key")
        .arg(&result_key)
        .query_async(&mut r)
        .await
        .unwrap();

    let (st, body) = call(&app, "GET", &format!("/v1/jobs/{id}/result"), None, true).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body, r#"{"text":"hello"}"#);

    // A tampered result_key must never read outside outputs/.
    let _: () = redis::cmd("HSET")
        .arg(format!("job:{id}"))
        .arg("result_key")
        .arg("outputs/../../etc/passwd")
        .query_async(&mut r)
        .await
        .unwrap();
    let (st, _) = call(&app, "GET", &format!("/v1/jobs/{id}/result"), None, true).await;
    assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR);
}

#[tokio::test]
async fn file_routes_require_auth() {
    let (app, _, _) = app_or_skip!();
    let req = Request::builder()
        .method("POST")
        .uri("/v1/uploads")
        .body(Body::from("x"))
        .unwrap();
    assert_eq!(
        app.clone().oneshot(req).await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn stale_upload_temp_files_are_swept() {
    let dir = std::env::temp_dir().join(format!("gpuq-sweep-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let old = dir.join(".tmp-old");
    let fresh = dir.join(".tmp-fresh");
    let real = dir.join("keep.wav");
    for f in [&old, &fresh, &real] {
        std::fs::write(f, b"x").unwrap();
    }
    let two_hours_ago = std::time::SystemTime::now() - std::time::Duration::from_secs(7200);
    std::fs::File::options()
        .write(true)
        .open(&old)
        .unwrap()
        .set_modified(two_hours_ago)
        .unwrap();
    // Even an old non-temp file must never be touched.
    std::fs::File::options()
        .write(true)
        .open(&real)
        .unwrap()
        .set_modified(two_hours_ago)
        .unwrap();

    let removed = gpuq_api::cleanup_stale_uploads(&dir, std::time::Duration::from_secs(3600)).await;
    assert_eq!(removed, 1);
    assert!(!old.exists() && fresh.exists() && real.exists());
}

#[tokio::test]
async fn metrics_and_sse_anti_buffering_headers_work() {
    let (app, mut r, _) = app_or_skip!();
    let _: () = redis::cmd("SET")
        .arg("worker:fedora")
        .arg(concat!(
            r#"{"gpu":"RTX 4070 Ti","vram_used_mb":1024,"#,
            r#""vram_total_mb":12282,"gpu_util":50,"data_mount_ok":true}"#,
        ))
        .query_async(&mut r)
        .await
        .unwrap();

    let (st, created) = call(
        &app,
        "POST",
        "/v1/jobs",
        Some(json!({"type": "tts", "params": {"text": "hello metrics"}})),
        true,
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let id = serde_json::from_str::<Value>(&created).unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();

    let sse_req = Request::builder()
        .method("GET")
        .uri(format!("/v1/jobs/{id}/events"))
        .header(header::AUTHORIZATION, format!("Bearer {TOKEN}"))
        .body(Body::empty())
        .unwrap();
    let sse_resp = app.clone().oneshot(sse_req).await.unwrap();
    assert_eq!(sse_resp.status(), StatusCode::OK);
    assert_eq!(sse_resp.headers().get("x-accel-buffering").unwrap(), "no");

    let (st, body) = call(&app, "GET", "/metrics", None, false).await;
    assert_eq!(st, StatusCode::OK);
    assert!(body.contains(concat!(
        "gpuq_http_requests_total",
        "{method=\"POST\",path=\"/v1/jobs\",status=\"201\"} 1",
    )));
    assert!(body.contains("gpuq_queue_depth{type=\"tts\"} 1"));
    assert!(body.contains("gpuq_worker_online 1"));
}
