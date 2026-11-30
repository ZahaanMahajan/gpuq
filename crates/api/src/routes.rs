use std::{collections::HashMap, convert::Infallible, time::Duration};

use axum::{
    body::Body,
    extract::{Path, Query, State},
    http::{header, StatusCode},
    response::{
        sse::{Event, KeepAlive, Sse},
        IntoResponse, Response,
    },
    Json,
};
use chrono::{SecondsFormat, Utc};
use futures_util::StreamExt;
use gpuq_types::{
    keys, BulkDeleteResponse, DeleteJobResponse, Job, JobStatus, JobType, StreamStats,
    SubmitJobRequest, UploadResponse,
};
use redis::AsyncCommands;
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::io::AsyncWriteExt;
use tokio_util::io::ReaderStream;
use uuid::Uuid;

use crate::{ApiError, AppState};

const INDEX_KEY: &str = "jobs:index";

// ---------- health ----------

pub async fn healthz() -> &'static str {
    "ok"
}

pub async fn readyz(State(s): State<AppState>) -> Result<&'static str, ApiError> {
    let mut r = s.redis.clone();
    let pong: String = redis::cmd("PING").query_async(&mut r).await?;
    if pong == "PONG" {
        Ok("ready")
    } else {
        Err(ApiError::Internal("unexpected PING reply".into()))
    }
}

// ---------- submit ----------

/// `input_key` is joined onto the worker's data directory, so it must stay inside it.
fn validate_key(key: &str) -> Result<(), ApiError> {
    let bad = key.is_empty()
        || key.len() > 512
        || key.starts_with('/')
        || key.contains('\\')
        || key.contains('\0')
        || key.split('/').any(|part| part == ".." || part == ".");
    if bad {
        return Err(ApiError::BadRequest(
            "input_key must be a relative path inside the data directory".into(),
        ));
    }
    Ok(())
}

fn require_nonempty_str(
    obj: &serde_json::Map<String, Value>,
    field: &str,
    max_len: usize,
) -> Result<(), ApiError> {
    let val = obj
        .get(field)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| ApiError::BadRequest(format!("params.{field} must be a non-empty string")))?;
    if val.chars().count() > max_len {
        return Err(ApiError::BadRequest(format!(
            "params.{field} exceeds {max_len} characters"
        )));
    }
    Ok(())
}

fn check_opt_int(
    obj: &serde_json::Map<String, Value>,
    field: &str,
    min: i64,
    max: i64,
    multiple_of: i64,
) -> Result<(), ApiError> {
    let Some(val) = obj.get(field).filter(|v| !v.is_null()) else {
        return Ok(());
    };
    let n = val
        .as_i64()
        .ok_or_else(|| ApiError::BadRequest(format!("params.{field} must be an integer")))?;
    if !(min..=max).contains(&n) {
        return Err(ApiError::BadRequest(format!(
            "params.{field} must be between {min} and {max}"
        )));
    }
    if multiple_of > 1 && n % multiple_of != 0 {
        return Err(ApiError::BadRequest(format!(
            "params.{field} must be a multiple of {multiple_of}"
        )));
    }
    Ok(())
}

fn check_opt_num(
    obj: &serde_json::Map<String, Value>,
    field: &str,
    min: f64,
    max: f64,
) -> Result<(), ApiError> {
    let Some(val) = obj.get(field).filter(|v| !v.is_null()) else {
        return Ok(());
    };
    let n = val
        .as_f64()
        .filter(|v| v.is_finite())
        .ok_or_else(|| ApiError::BadRequest(format!("params.{field} must be a finite number")))?;
    if !(min..=max).contains(&n) {
        return Err(ApiError::BadRequest(format!(
            "params.{field} must be between {min} and {max}"
        )));
    }
    Ok(())
}

fn validate(req: &SubmitJobRequest) -> Result<(), ApiError> {
    let Some(obj) = req.params.as_object() else {
        return Err(ApiError::BadRequest("params must be a JSON object".into()));
    };
    if let Some(key) = &req.input_key {
        validate_key(key)?;
    }
    match req.job_type {
        JobType::Transcribe => {
            if req.input_key.is_none() {
                return Err(ApiError::BadRequest(
                    "transcribe jobs require input_key".into(),
                ));
            }
        }
        JobType::Image => {
            require_nonempty_str(obj, "prompt", 4000)?;
            check_opt_int(obj, "steps", 1, 100, 1)?;
            check_opt_int(obj, "width", 256, 1536, 8)?;
            check_opt_int(obj, "height", 256, 1536, 8)?;
            check_opt_num(obj, "guidance_scale", 0.0, 20.0)?;
            check_opt_int(obj, "seed", i64::MIN, i64::MAX, 1)?;
        }
        JobType::Tts => {
            require_nonempty_str(obj, "text", 10_000)?;
            check_opt_num(obj, "speed", 0.5, 2.0)?;
        }
        JobType::Music => {
            require_nonempty_str(obj, "prompt", 2000)?;
            check_opt_num(obj, "duration", 1.0, 47.0)?;
            check_opt_int(obj, "steps", 1, 200, 1)?;
            check_opt_num(obj, "guidance_scale", 0.0, 20.0)?;
            check_opt_int(obj, "seed", i64::MIN, i64::MAX, 1)?;
        }
    }
    Ok(())
}

pub async fn submit_job(
    State(s): State<AppState>,
    Json(req): Json<SubmitJobRequest>,
) -> Result<impl IntoResponse, ApiError> {
    validate(&req)?;
    if let Some(key) = &req.input_key {
        let is_file = tokio::fs::metadata(s.cfg.data_dir.join(key))
            .await
            .map(|m| m.is_file())
            .unwrap_or(false);
        if !is_file {
            return Err(ApiError::BadRequest(
                "input file not found; upload it first with POST /v1/uploads".into(),
            ));
        }
    }
    let job = Job::new(req.job_type, req.params, req.input_key);
    let key = keys::job(job.id);

    let mut pipe = redis::pipe();
    pipe.atomic()
        .hset_multiple(&key, &job.to_hash())
        .ignore()
        .expire(&key, s.cfg.job_ttl_secs)
        .ignore()
        .zadd(INDEX_KEY, job.id.to_string(), job.created_at.timestamp())
        .ignore()
        // The stream message carries only the id; state lives in the hash.
        .xadd(
            keys::stream(job.job_type),
            "*",
            &[("job_id", job.id.to_string())],
        )
        .ignore();
    let mut r = s.redis.clone();
    let _: () = pipe.query_async(&mut r).await?;

    tracing::info!(job_id = %job.id, kind = job.job_type.as_str(), "job queued");
    Ok((StatusCode::CREATED, Json(job)))
}

// ---------- read ----------

async fn load_job(r: &mut redis::aio::ConnectionManager, id: Uuid) -> Result<Job, ApiError> {
    let h: HashMap<String, String> = r.hgetall(keys::job(id)).await?;
    if h.is_empty() {
        return Err(ApiError::NotFound);
    }
    Job::from_hash(id, &h).map_err(|e| ApiError::Internal(format!("job {id}: {e}")))
}

pub async fn get_job(
    State(s): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Json<Job>, ApiError> {
    let mut r = s.redis.clone();
    Ok(Json(load_job(&mut r, id).await?))
}

#[derive(Deserialize)]
pub struct ListQuery {
    limit: Option<isize>,
}

pub async fn list_jobs(
    State(s): State<AppState>,
    Query(q): Query<ListQuery>,
) -> Result<Json<Vec<Job>>, ApiError> {
    let limit = q.limit.unwrap_or(50).clamp(1, 200);
    let mut r = s.redis.clone();
    let ids: Vec<String> = r.zrevrange(INDEX_KEY, 0, limit - 1).await?;

    let mut pipe = redis::pipe();
    for id in &ids {
        pipe.hgetall(format!("job:{id}"));
    }
    let hashes: Vec<HashMap<String, String>> = pipe.query_async(&mut r).await?;

    let mut jobs = Vec::with_capacity(ids.len());
    let mut stale = Vec::new();
    for (id, h) in ids.iter().zip(hashes) {
        let Ok(uuid) = Uuid::parse_str(id) else {
            continue;
        };
        if h.is_empty() {
            stale.push(id.clone()); // hash expired (TTL); drop it from the index
            continue;
        }
        match Job::from_hash(uuid, &h) {
            Ok(job) => jobs.push(job),
            Err(e) => tracing::warn!("skipping {id}: {e}"),
        }
    }
    if !stale.is_empty() {
        let _: Result<i64, _> = r.zrem(INDEX_KEY, stale).await;
    }
    Ok(Json(jobs))
}

// ---------- cancel, terminate & purge ----------

#[derive(Deserialize, Default)]
pub struct DeleteJobQuery {
    #[serde(default)]
    purge: bool,
    #[serde(default)]
    files: bool,
    #[serde(default)]
    terminate: bool,
}

#[derive(Deserialize, Default)]
pub struct BulkDeleteQuery {
    scope: Option<String>,
    #[serde(default)]
    files: bool,
}

async fn remove_job_files(data_dir: &std::path::Path, job: &Job) -> bool {
    let mut removed = false;
    if let Some(ref key) = job.input_key {
        if key.starts_with("inputs/")
            && validate_key(key).is_ok()
            && tokio::fs::remove_file(data_dir.join(key)).await.is_ok()
        {
            removed = true;
        }
    }
    if let Some(ref key) = job.result_key {
        if key.starts_with("outputs/")
            && validate_key(key).is_ok()
            && tokio::fs::remove_file(data_dir.join(key)).await.is_ok()
        {
            removed = true;
        }
    }
    removed
}

async fn purge_job_entry(
    s: &AppState,
    r: &mut redis::aio::ConnectionManager,
    job: &Job,
    delete_files: bool,
) -> Result<bool, ApiError> {
    if !job.status.is_terminal() {
        let key = keys::job(job.id);
        let _: () = r.hset(&key, "cancel_requested", "1").await?;
        let _: () = r
            .publish(
                keys::events(job.id),
                json!({"cancel_requested": "1"}).to_string(),
            )
            .await?;
    }
    let mut pipe = redis::pipe();
    pipe.atomic()
        .del(keys::job(job.id))
        .ignore()
        .zrem(INDEX_KEY, job.id.to_string())
        .ignore();
    let _: () = pipe.query_async(r).await?;
    let files_deleted = if delete_files {
        remove_job_files(&s.cfg.data_dir, job).await
    } else {
        false
    };
    Ok(files_deleted)
}

pub async fn cancel_job(
    State(s): State<AppState>,
    Path(id): Path<Uuid>,
    Query(q): Query<DeleteJobQuery>,
) -> Result<Response, ApiError> {
    let mut r = s.redis.clone();
    let job = load_job(&mut r, id).await?;

    if q.purge {
        let files_deleted = purge_job_entry(&s, &mut r, &job, q.files).await?;
        tracing::info!(job_id = %id, files_deleted, "job purged");
        return Ok(Json(DeleteJobResponse {
            id,
            purged: true,
            files_deleted,
        })
        .into_response());
    }

    if job.status.is_terminal() {
        return Err(ApiError::Conflict(
            format!("job already {:?}", job.status).to_lowercase(),
        ));
    }
    let key = keys::job(id);
    let _: () = r.hset(&key, "cancel_requested", "1").await?;
    if job.status == JobStatus::Queued || q.terminate {
        // Not picked up yet or force-terminated: worker acks and drops cancelled jobs.
        let now = Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true);
        let _: () = r
            .hset_multiple(
                &key,
                &[("status", "cancelled"), ("finished_at", now.as_str())],
            )
            .await?;
    }
    let _: () = r
        .publish(
            keys::events(id),
            json!({"cancel_requested": "1"}).to_string(),
        )
        .await?;
    Ok(Json(load_job(&mut r, id).await?).into_response())
}

pub async fn bulk_delete_jobs(
    State(s): State<AppState>,
    Query(q): Query<BulkDeleteQuery>,
) -> Result<Json<BulkDeleteResponse>, ApiError> {
    let scope = q.scope.as_deref().unwrap_or("terminal");
    let matches_scope = |status: JobStatus| -> Result<bool, ApiError> {
        match scope {
            "terminal" => Ok(status.is_terminal()),
            "done" => Ok(status == JobStatus::Done),
            "failed" => Ok(status == JobStatus::Failed),
            "cancelled" => Ok(status == JobStatus::Cancelled),
            other => Err(ApiError::BadRequest(format!(
                "invalid delete scope {other:?}; use terminal, done, failed, or cancelled"
            ))),
        }
    };
    // Validate scope eagerly even if the queue is empty.
    let _ = matches_scope(JobStatus::Done)?;

    let mut r = s.redis.clone();
    let ids: Vec<String> = r.zrevrange(INDEX_KEY, 0, 499).await?;
    let mut deleted: u64 = 0;
    for id_str in ids {
        let Ok(id) = Uuid::parse_str(&id_str) else {
            continue;
        };
        let Ok(job) = load_job(&mut r, id).await else {
            let _: Result<i64, _> = r.zrem(INDEX_KEY, &id_str).await;
            continue;
        };
        if matches_scope(job.status)? {
            let _ = purge_job_entry(&s, &mut r, &job, q.files).await?;
            deleted += 1;
        }
    }
    tracing::info!(scope, deleted, "bulk deleted terminal jobs");
    Ok(Json(BulkDeleteResponse { deleted }))
}

// ---------- live progress (SSE) ----------

pub async fn job_events(
    State(s): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<impl IntoResponse, ApiError> {
    let mut r = s.redis.clone();
    // Subscribe before the first snapshot so no update falls in the gap.
    let mut pubsub = s.client.get_async_pubsub().await?;
    pubsub.subscribe(keys::events(id)).await?;
    let first = load_job(&mut r, id).await?;

    let stream = async_stream::stream! {
        let mut job = first;
        loop {
            let done = job.status.is_terminal();
            yield Ok::<Event, Infallible>(
                Event::default().event("job").json_data(&job).unwrap_or_default(),
            );
            if done {
                break;
            }
            {
                let mut msgs = pubsub.on_message();
                // Wake on any update, or every 15s as a safety net against a missed message.
                let _ = tokio::time::timeout(Duration::from_secs(15), msgs.next()).await;
            }
            match load_job(&mut r, id).await {
                Ok(j) => job = j,
                Err(_) => break, // expired or unreadable: end the stream
            }
        }
    };
    let sse = Sse::new(stream).keep_alive(KeepAlive::new().interval(Duration::from_secs(10)));
    let headers = [
        (header::CACHE_CONTROL, "no-cache, no-transform"),
        (
            header::HeaderName::from_static("x-accel-buffering"),
            "no",
        ),
    ];
    Ok((headers, sse))
}

// ---------- worker status ----------

pub(crate) async fn collect_cluster_snapshot(
    r: &mut redis::aio::ConnectionManager,
) -> Result<(Vec<Value>, Vec<StreamStats>, u64), ApiError> {
    let mut cursor: u64 = 0;
    let mut found: Vec<String> = Vec::new();
    loop {
        let (next, batch): (u64, Vec<String>) = redis::cmd("SCAN")
            .arg(cursor)
            .arg("MATCH")
            .arg("worker:*")
            .arg("COUNT")
            .arg(100)
            .query_async(r)
            .await?;
        found.extend(batch);
        cursor = next;
        if cursor == 0 {
            break;
        }
    }
    found.sort();
    let mut workers = Vec::new();
    for key in found {
        // Heartbeat keys expire on their own, so a present key means "online".
        let raw: Option<String> = r.get(&key).await?;
        if let Some(raw) = raw {
            let mut info: Value = serde_json::from_str(&raw).unwrap_or_else(|_| json!({}));
            info["name"] = json!(key.trim_start_matches("worker:"));
            workers.push(info);
        }
    }
    let mut streams = Vec::with_capacity(JobType::ALL.len());
    for kind in JobType::ALL {
        let stream = keys::stream(kind);
        let length: u64 = redis::cmd("XLEN")
            .arg(&stream)
            .query_async(r)
            .await
            .unwrap_or(0);
        let pending = match redis::cmd("XPENDING")
            .arg(&stream)
            .arg(keys::CONSUMER_GROUP)
            .query_async::<Vec<redis::Value>>(r)
            .await
        {
            Ok(items) => match items.first() {
                Some(redis::Value::Int(n)) if *n >= 0 => *n as u64,
                _ => 0,
            },
            Err(_) => 0,
        };
        streams.push(StreamStats {
            stream,
            length,
            pending,
        });
    }
    let dead_letter_count: u64 = redis::cmd("XLEN")
        .arg(keys::DEAD_LETTER_STREAM)
        .query_async(r)
        .await
        .unwrap_or(0);

    Ok((workers, streams, dead_letter_count))
}

pub async fn workers(State(s): State<AppState>) -> Result<Json<Value>, ApiError> {
    let mut r = s.redis.clone();
    let (workers, streams, dead_letter_count) = collect_cluster_snapshot(&mut r).await?;

    Ok(Json(json!({
        "online": !workers.is_empty(),
        "workers": workers,
        "streams": streams,
        "dead_letter_count": dead_letter_count,
    })))
}

// ---------- files: upload and result download ----------

#[derive(Deserialize)]
pub struct UploadQuery {
    name: Option<String>,
}

/// Only the extension of the client's file name is used; the stored name is server-generated.
fn safe_ext(name: &str) -> Option<String> {
    let ext = name.rsplit_once('.')?.1.to_ascii_lowercase();
    (!ext.is_empty() && ext.len() <= 8 && ext.bytes().all(|b| b.is_ascii_alphanumeric()))
        .then_some(ext)
}

fn io_err(e: std::io::Error) -> ApiError {
    ApiError::Internal(format!("storage: {e}"))
}

/// `POST /v1/uploads?name=speech.wav` with the raw file as the body (streamed to disk).
/// Returns the `input_key` to use when submitting a job.
pub async fn upload(
    State(s): State<AppState>,
    Query(q): Query<UploadQuery>,
    body: Body,
) -> Result<impl IntoResponse, ApiError> {
    let id = Uuid::new_v4();
    let file_name = match q.name.as_deref().and_then(safe_ext) {
        Some(ext) => format!("{id}.{ext}"),
        None => id.to_string(),
    };
    let dir = s.cfg.data_dir.join("inputs");
    let tmp = dir.join(format!(".tmp-{id}"));
    let dest = dir.join(&file_name);

    let mut file = tokio::fs::File::create(&tmp).await.map_err(io_err)?;
    let mut stream = body.into_data_stream();
    let mut written: u64 = 0;
    let result: Result<(), ApiError> = async {
        while let Some(chunk) = stream.next().await {
            let chunk =
                chunk.map_err(|e| ApiError::BadRequest(format!("upload interrupted: {e}")))?;
            written += chunk.len() as u64;
            if written > s.cfg.max_upload_bytes {
                return Err(ApiError::PayloadTooLarge(format!(
                    "upload exceeds {} bytes",
                    s.cfg.max_upload_bytes
                )));
            }
            file.write_all(&chunk).await.map_err(io_err)?;
        }
        if written == 0 {
            return Err(ApiError::BadRequest("empty upload".into()));
        }
        file.flush().await.map_err(io_err)?;
        file.sync_all().await.map_err(io_err)?; // make sure NFS has it before we report success
        Ok(())
    }
    .await;
    drop(file);
    if let Err(e) = result {
        let _ = tokio::fs::remove_file(&tmp).await;
        return Err(e);
    }
    // Rename is atomic: the worker never sees a half-written input.
    tokio::fs::rename(&tmp, &dest).await.map_err(io_err)?;
    tracing::info!(input_key = %file_name, bytes = written, "upload stored");
    Ok((
        StatusCode::CREATED,
        Json(UploadResponse {
            input_key: format!("inputs/{file_name}"),
            bytes: written,
        }),
    ))
}

fn content_type(key: &str) -> &'static str {
    match key
        .rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase())
        .as_deref()
    {
        Some("json") => "application/json",
        Some("txt") => "text/plain; charset=utf-8",
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("webp") => "image/webp",
        Some("wav") => "audio/wav",
        Some("mp3") => "audio/mpeg",
        Some("flac") => "audio/flac",
        Some("ogg") => "audio/ogg",
        _ => "application/octet-stream",
    }
}

/// `GET /v1/jobs/{id}/result`: streams the file the worker produced.
pub async fn job_result(
    State(s): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Response, ApiError> {
    let mut r = s.redis.clone();
    let job = load_job(&mut r, id).await?;
    if job.status != JobStatus::Done {
        return Err(ApiError::Conflict(
            format!("job is {:?}, not done", job.status).to_lowercase(),
        ));
    }
    let key = job.result_key.ok_or(ApiError::NotFound)?;
    // The worker wrote this value, but never trust a path read from shared state.
    if !key.starts_with("outputs/") {
        return Err(ApiError::Internal(format!(
            "job {id}: unexpected result_key {key:?}"
        )));
    }
    validate_key(&key).map_err(|_| ApiError::Internal(format!("job {id}: bad result_key")))?;

    let file = tokio::fs::File::open(s.cfg.data_dir.join(&key))
        .await
        .map_err(|_| ApiError::NotFound)?;
    let len = file.metadata().await.map_err(io_err)?.len();
    let name = key.rsplit('/').next().unwrap_or("result");
    let resp = Response::builder()
        .header(header::CONTENT_TYPE, content_type(&key))
        .header(header::CONTENT_LENGTH, len)
        .header(
            header::CONTENT_DISPOSITION,
            format!("attachment; filename=\"{name}\""),
        )
        .body(Body::from_stream(ReaderStream::new(file)))
        .map_err(|e| ApiError::Internal(e.to_string()))?;
    Ok(resp)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_phase6_job_params() {
        assert!(validate(&SubmitJobRequest {
            job_type: JobType::Image,
            params: json!({"prompt": "neon owl", "steps": 4, "width": 1024, "height": 1024}),
            input_key: None,
        })
        .is_ok());

        assert!(validate(&SubmitJobRequest {
            job_type: JobType::Image,
            params: json!({"prompt": "   "}),
            input_key: None,
        })
        .is_err());

        assert!(validate(&SubmitJobRequest {
            job_type: JobType::Image,
            params: json!({"prompt": "owl", "width": 1025}),
            input_key: None,
        })
        .is_err());

        assert!(validate(&SubmitJobRequest {
            job_type: JobType::Tts,
            params: json!({"text": "hello world", "speed": 1.1}),
            input_key: None,
        })
        .is_ok());

        assert!(validate(&SubmitJobRequest {
            job_type: JobType::Tts,
            params: json!({"text": "hi", "speed": 4.0}),
            input_key: None,
        })
        .is_err());

        assert!(validate(&SubmitJobRequest {
            job_type: JobType::Music,
            params: json!({"prompt": "lofi beat", "duration": 10.0, "seed": 42}),
            input_key: None,
        })
        .is_ok());

        assert!(validate(&SubmitJobRequest {
            job_type: JobType::Music,
            params: json!({"prompt": "lofi beat", "duration": 120.0}),
            input_key: None,
        })
        .is_err());
    }

    #[tokio::test]
    async fn remove_job_files_respects_boundaries() {
        let dir = std::env::temp_dir().join(format!("gpuq-rm-{}", Uuid::new_v4()));
        std::fs::create_dir_all(dir.join("inputs")).unwrap();
        std::fs::create_dir_all(dir.join("outputs")).unwrap();
        std::fs::write(dir.join("inputs/a.wav"), b"in").unwrap();
        std::fs::write(dir.join("outputs/a.json"), b"out").unwrap();
        std::fs::write(dir.join("keep.txt"), b"keep").unwrap();

        let mut bad_job = Job::new(
            JobType::Transcribe,
            json!({}),
            Some("inputs/../keep.txt".into()),
        );
        bad_job.result_key = Some("../keep.txt".into());
        assert!(!remove_job_files(&dir, &bad_job).await);
        assert!(dir.join("keep.txt").exists());

        let mut good_job = Job::new(JobType::Transcribe, json!({}), Some("inputs/a.wav".into()));
        good_job.result_key = Some("outputs/a.json".into());
        assert!(remove_job_files(&dir, &good_job).await);
        assert!(!dir.join("inputs/a.wav").exists());
        assert!(!dir.join("outputs/a.json").exists());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
