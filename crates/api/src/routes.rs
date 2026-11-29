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
use futures_util::{Stream, StreamExt};
use gpuq_types::{keys, Job, JobStatus, JobType};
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

#[derive(Deserialize)]
pub struct SubmitJob {
    #[serde(rename = "type")]
    job_type: JobType,
    #[serde(default = "empty_object")]
    params: Value,
    input_key: Option<String>,
}

fn empty_object() -> Value {
    json!({})
}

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

fn validate(req: &SubmitJob) -> Result<(), ApiError> {
    if !req.params.is_object() {
        return Err(ApiError::BadRequest("params must be a JSON object".into()));
    }
    if let Some(key) = &req.input_key {
        validate_key(key)?;
    }
    if req.job_type == JobType::Transcribe && req.input_key.is_none() {
        return Err(ApiError::BadRequest(
            "transcribe jobs require input_key".into(),
        ));
    }
    Ok(())
}

pub async fn submit_job(
    State(s): State<AppState>,
    Json(req): Json<SubmitJob>,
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

// ---------- cancel ----------

pub async fn cancel_job(
    State(s): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Json<Job>, ApiError> {
    let mut r = s.redis.clone();
    let job = load_job(&mut r, id).await?;
    if job.status.is_terminal() {
        return Err(ApiError::Conflict(
            format!("job already {:?}", job.status).to_lowercase(),
        ));
    }
    let key = keys::job(id);
    let _: () = r.hset(&key, "cancel_requested", "1").await?;
    if job.status == JobStatus::Queued {
        // Not picked up yet: the worker acks and skips jobs already marked cancelled.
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
    Ok(Json(load_job(&mut r, id).await?))
}

// ---------- live progress (SSE) ----------

pub async fn job_events(
    State(s): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Sse<impl Stream<Item = Result<Event, Infallible>>>, ApiError> {
    let mut r = s.redis.clone();
    // Subscribe before the first snapshot so no update falls in the gap.
    let mut pubsub = s.client.get_async_pubsub().await?;
    pubsub.subscribe(keys::events(id)).await?;
    let first = load_job(&mut r, id).await?;

    let stream = async_stream::stream! {
        let mut job = first;
        loop {
            let done = job.status.is_terminal();
            yield Ok(Event::default().event("job").json_data(&job).unwrap_or_default());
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
    Ok(Sse::new(stream).keep_alive(KeepAlive::default()))
}

// ---------- worker status ----------

pub async fn workers(State(s): State<AppState>) -> Result<Json<Value>, ApiError> {
    let mut r = s.redis.clone();
    let mut cursor: u64 = 0;
    let mut found: Vec<String> = Vec::new();
    loop {
        let (next, batch): (u64, Vec<String>) = redis::cmd("SCAN")
            .arg(cursor)
            .arg("MATCH")
            .arg("worker:*")
            .arg("COUNT")
            .arg(100)
            .query_async(&mut r)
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
    Ok(Json(
        json!({ "online": !workers.is_empty(), "workers": workers }),
    ))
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
        Json(json!({ "input_key": format!("inputs/{file_name}"), "bytes": written })),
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
