use std::{
    path::Path,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    },
    time::Duration,
};

use futures_util::StreamExt;
use gpuq_types::{
    ApiErrorBody, BulkDeleteResponse, DeleteJobResponse, Job, SubmitJobRequest, UploadResponse,
    WorkersResponse,
};
use reqwest::{header, Client, Response, StatusCode};
use thiserror::Error;
use tokio::sync::mpsc;
use tokio_util::io::ReaderStream;
use uuid::Uuid;

use crate::{app::BgEvent, config::TuiConfig};

#[derive(Debug, Error)]
pub enum ClientError {
    #[error("{}", format_reqwest_err(.0))]
    Http(#[from] reqwest::Error),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("API error ({status}): {message}")]
    Api { status: StatusCode, message: String },
}

fn format_reqwest_err(err: &reqwest::Error) -> String {
    use std::error::Error as _;
    let mut out = err.to_string();
    let mut cur = err.source();
    while let Some(src) = cur {
        out.push_str(": ");
        out.push_str(&src.to_string());
        cur = src.source();
    }
    out
}

#[derive(Debug, Clone)]
pub struct DownloadedResult {
    pub bytes: Vec<u8>,
    pub content_type: String,
    pub filename: String,
}

#[derive(Clone)]
pub struct ApiClient {
    http: Client,
    base_url: String,
    token: String,
}

impl ApiClient {
    pub fn new(cfg: &TuiConfig) -> Result<Self, ClientError> {
        let http = Client::builder()
            .danger_accept_invalid_certs(cfg.insecure_tls)
            .connect_timeout(Duration::from_secs(5))
            .build()?;
        Ok(Self {
            http,
            base_url: cfg.api_url.clone(),
            token: cfg.api_token.clone(),
        })
    }

    fn url(&self, path: &str) -> String {
        format!("{}{}", self.base_url, path)
    }

    pub async fn readyz(&self) -> Result<(), ClientError> {
        let resp = self
            .http
            .get(self.url("/readyz"))
            .timeout(Duration::from_secs(4))
            .send()
            .await?;
        check_status(resp).await?;
        Ok(())
    }

    pub async fn list_jobs(&self, limit: usize) -> Result<Vec<Job>, ClientError> {
        let resp = self
            .http
            .get(self.url(&format!("/v1/jobs?limit={limit}")))
            .bearer_auth(&self.token)
            .timeout(Duration::from_secs(10))
            .send()
            .await?;
        let resp = check_status(resp).await?;
        Ok(resp.json().await?)
    }

    pub async fn workers(&self) -> Result<WorkersResponse, ClientError> {
        let resp = self
            .http
            .get(self.url("/v1/worker"))
            .bearer_auth(&self.token)
            .timeout(Duration::from_secs(10))
            .send()
            .await?;
        let resp = check_status(resp).await?;
        Ok(resp.json().await?)
    }

    /// Streams `path` to `POST /v1/uploads?name=...` without buffering the whole file in memory.
    pub async fn upload_file(
        &self,
        path: &Path,
        progress: Option<mpsc::UnboundedSender<(u64, u64)>>,
    ) -> Result<UploadResponse, ClientError> {
        let file = tokio::fs::File::open(path).await?;
        let total_bytes = file.metadata().await?.len();
        let file_name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("upload.bin");

        let sent = Arc::new(AtomicU64::new(0));
        let stream = ReaderStream::with_capacity(file, 64 * 1024).map(move |chunk| {
            if let Ok(ref bytes) = chunk {
                let total_sent =
                    sent.fetch_add(bytes.len() as u64, Ordering::Relaxed) + bytes.len() as u64;
                if let Some(ref tx) = progress {
                    let _ = tx.send((total_sent, total_bytes));
                }
            }
            chunk
        });

        let resp = self
            .http
            .post(self.url("/v1/uploads"))
            .query(&[("name", file_name)])
            .bearer_auth(&self.token)
            .header(header::CONTENT_TYPE, "application/octet-stream")
            .header(header::CONTENT_LENGTH, total_bytes)
            .body(reqwest::Body::wrap_stream(stream))
            .send()
            .await?;
        let resp = check_status(resp).await?;
        Ok(resp.json().await?)
    }

    pub async fn submit_job(&self, req: &SubmitJobRequest) -> Result<Job, ClientError> {
        let resp = self
            .http
            .post(self.url("/v1/jobs"))
            .bearer_auth(&self.token)
            .json(req)
            .timeout(Duration::from_secs(15))
            .send()
            .await?;
        let resp = check_status(resp).await?;
        Ok(resp.json().await?)
    }

    pub async fn download_result(&self, id: Uuid) -> Result<DownloadedResult, ClientError> {
        let resp = self
            .http
            .get(self.url(&format!("/v1/jobs/{id}/result")))
            .bearer_auth(&self.token)
            .timeout(Duration::from_secs(60))
            .send()
            .await?;
        let resp = check_status(resp).await?;
        let content_type = resp
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("application/octet-stream")
            .to_string();
        let filename = resp
            .headers()
            .get(header::CONTENT_DISPOSITION)
            .and_then(|v| v.to_str().ok())
            .and_then(parse_disposition_filename)
            .unwrap_or_else(|| format!("{id}.bin"));
        let bytes = resp.bytes().await?.to_vec();
        Ok(DownloadedResult {
            bytes,
            content_type,
            filename,
        })
    }

    pub async fn cancel_job(&self, id: Uuid, terminate: bool) -> Result<Job, ClientError> {
        let path = if terminate {
            format!("/v1/jobs/{id}?terminate=true")
        } else {
            format!("/v1/jobs/{id}")
        };
        let resp = self
            .http
            .delete(self.url(&path))
            .bearer_auth(&self.token)
            .timeout(Duration::from_secs(10))
            .send()
            .await?;
        let resp = check_status(resp).await?;
        Ok(resp.json().await?)
    }

    pub async fn purge_job(
        &self,
        id: Uuid,
        delete_files: bool,
    ) -> Result<DeleteJobResponse, ClientError> {
        let resp = self
            .http
            .delete(self.url(&format!("/v1/jobs/{id}?purge=true&files={delete_files}")))
            .bearer_auth(&self.token)
            .timeout(Duration::from_secs(15))
            .send()
            .await?;
        let resp = check_status(resp).await?;
        Ok(resp.json().await?)
    }

    pub async fn bulk_delete(
        &self,
        scope: &str,
        delete_files: bool,
    ) -> Result<BulkDeleteResponse, ClientError> {
        let resp = self
            .http
            .delete(self.url(&format!("/v1/jobs?scope={scope}&files={delete_files}")))
            .bearer_auth(&self.token)
            .timeout(Duration::from_secs(30))
            .send()
            .await?;
        let resp = check_status(resp).await?;
        Ok(resp.json().await?)
    }

    /// Streams real-time `job` snapshots from `GET /v1/jobs/{id}/events` until terminal state.
    pub async fn watch_job_events(
        &self,
        id: Uuid,
        tx: mpsc::UnboundedSender<BgEvent>,
    ) -> Result<(), ClientError> {
        let resp = self
            .http
            .get(self.url(&format!("/v1/jobs/{id}/events")))
            .bearer_auth(&self.token)
            .header(header::ACCEPT, "text/event-stream")
            .send()
            .await?;
        let resp = check_status(resp).await?;
        let mut stream = resp.bytes_stream();
        let mut parser = SseParser::default();

        while let Some(chunk) = stream.next().await {
            let chunk = chunk?;
            for (event_name, data) in parser.push_bytes(&chunk) {
                if event_name.as_deref() == Some("job") || event_name.is_none() {
                    if let Ok(job) = serde_json::from_str::<Job>(&data) {
                        let done = job.status.is_terminal();
                        let _ = tx.send(BgEvent::JobStreamUpdate(job));
                        if done {
                            return Ok(());
                        }
                    }
                }
            }
        }
        Ok(())
    }
}

#[derive(Default)]
pub struct SseParser {
    buf: Vec<u8>,
    event: Option<String>,
    data_lines: Vec<String>,
}

impl SseParser {
    pub fn push_bytes(&mut self, chunk: &[u8]) -> Vec<(Option<String>, String)> {
        self.buf.extend_from_slice(chunk);
        let mut events = Vec::new();
        while let Some(pos) = self.buf.iter().position(|&b| b == b'\n') {
            let mut line_bytes: Vec<u8> = self.buf.drain(..=pos).collect();
            if line_bytes.ends_with(b"\n") {
                line_bytes.pop();
            }
            if line_bytes.ends_with(b"\r") {
                line_bytes.pop();
            }
            let line = String::from_utf8_lossy(&line_bytes);
            if line.is_empty() {
                if !self.data_lines.is_empty() {
                    let ev = self.event.take();
                    let data = self.data_lines.join("\n");
                    self.data_lines.clear();
                    events.push((ev, data));
                } else {
                    self.event = None;
                }
                continue;
            }
            if line.starts_with(':') {
                continue;
            }
            if let Some(rest) = line.strip_prefix("event:") {
                self.event = Some(rest.trim_start().to_string());
            } else if let Some(rest) = line.strip_prefix("data:") {
                self.data_lines.push(rest.trim_start().to_string());
            }
        }
        events
    }
}

async fn check_status(resp: Response) -> Result<Response, ClientError> {
    let status = resp.status();
    if status.is_success() {
        return Ok(resp);
    }
    let body = resp.text().await.unwrap_or_default();
    let message = serde_json::from_str::<ApiErrorBody>(&body)
        .map(|b| b.error)
        .unwrap_or_else(|_| {
            if body.trim().is_empty() {
                status.canonical_reason().unwrap_or("unknown error").into()
            } else {
                body.chars().take(200).collect()
            }
        });
    Err(ClientError::Api { status, message })
}

fn parse_disposition_filename(val: &str) -> Option<String> {
    val.split(';')
        .map(str::trim)
        .find_map(|part| part.strip_prefix("filename="))
        .map(|name| name.trim_matches('"').to_string())
        .filter(|name| !name.is_empty() && !name.contains('/') && !name.contains('\\'))
}

#[cfg(test)]
mod tests {
    use std::{convert::Infallible, path::PathBuf};

    use axum::{
        body::Bytes,
        extract::Query,
        http::{header, HeaderMap, StatusCode},
        response::{
            sse::{Event, Sse},
            IntoResponse,
        },
        routing::{get, post},
        Json, Router,
    };
    use gpuq_types::{Job, JobStatus, JobType, SubmitJobRequest, UploadResponse, WorkersResponse};
    use serde::Deserialize;
    use serde_json::json;
    use tokio::net::TcpListener;

    use super::*;

    #[test]
    fn parses_content_disposition_filename() {
        assert_eq!(
            parse_disposition_filename("attachment; filename=\"abc.json\""),
            Some("abc.json".into())
        );
        assert_eq!(
            parse_disposition_filename("attachment; filename=\"../evil\""),
            None
        );
    }

    #[test]
    fn sse_parser_handles_chunked_frames_and_keepalives() {
        let mut parser = SseParser::default();
        assert!(parser
            .push_bytes(b": keep-alive\n\nevent: job\r\n")
            .is_empty());
        assert!(parser.push_bytes(b"data: {\"a\":1}\r\n").is_empty());
        let events = parser.push_bytes(b"data: {\"b\":2}\n\n");
        assert_eq!(
            events,
            vec![(Some("job".into()), "{\"a\":1}\n{\"b\":2}".into())]
        );
    }

    #[derive(Deserialize)]
    struct NameQ {
        name: Option<String>,
    }

    fn test_cfg(base_url: String) -> TuiConfig {
        TuiConfig {
            api_url: base_url,
            api_token: "test-token-0123456789".into(),
            insecure_tls: false,
            no_port_forward: false,
            results_dir: PathBuf::from("/tmp"),
            poll_interval_ms: 1000,
            theme: crate::theme::ThemePreset::default(),
            config_source: None,
            theme_save_path: None,
        }
    }

    #[tokio::test]
    async fn client_exercises_all_mvp_endpoints() {
        let job = Job::new(
            JobType::Transcribe,
            json!({"model": "large-v3-turbo"}),
            Some("inputs/demo.wav".into()),
        );
        let mut done_job = job.clone();
        done_job.status = JobStatus::Done;
        done_job.progress = 1.0;
        done_job.result_key = Some(format!("outputs/{}.json", job.id));

        let jobs_for_list = vec![done_job.clone()];
        let job_for_submit = job.clone();

        let job_for_sse = done_job.clone();
        let job_for_del = job.clone();

        let app = Router::new()
            .route("/readyz", get(|| async { "ready" }))
            .route(
                "/v1/uploads",
                post(
                    |headers: HeaderMap, Query(q): Query<NameQ>, body: Bytes| async move {
                        let auth = headers
                            .get(header::AUTHORIZATION)
                            .and_then(|v| v.to_str().ok())
                            .unwrap_or("");
                        if auth != "Bearer test-token-0123456789" {
                            return (
                                StatusCode::UNAUTHORIZED,
                                Json(json!({"error": "missing or invalid bearer token"})),
                            )
                                .into_response();
                        }
                        assert_eq!(q.name.as_deref(), Some("clip.wav"));
                        (
                            StatusCode::CREATED,
                            Json(UploadResponse {
                                input_key: "inputs/demo.wav".into(),
                                bytes: body.len() as u64,
                            }),
                        )
                            .into_response()
                    },
                ),
            )
            .route(
                "/v1/jobs",
                get(move || {
                    let jobs = jobs_for_list.clone();
                    async move { Json(jobs) }
                })
                .post(move |Json(req): Json<SubmitJobRequest>| {
                    let mut created = job_for_submit.clone();
                    created.job_type = req.job_type;
                    created.params = req.params;
                    created.input_key = req.input_key;
                    async move { (StatusCode::CREATED, Json(created)) }
                })
                .delete(|| async { Json(BulkDeleteResponse { deleted: 2 }) }),
            )
            .route(
                "/v1/jobs/{id}",
                axum::routing::delete(
                    move |Query(q): Query<std::collections::HashMap<String, String>>| {
                        let mut cancelled = job_for_del.clone();
                        cancelled.status = JobStatus::Cancelled;
                        async move {
                            if q.get("purge").map(String::as_str) == Some("true") {
                                Json(DeleteJobResponse {
                                    id: cancelled.id,
                                    purged: true,
                                    files_deleted: q.get("files").map(String::as_str)
                                        == Some("true"),
                                })
                                .into_response()
                            } else {
                                Json(cancelled).into_response()
                            }
                        }
                    },
                ),
            )
            .route(
                "/v1/jobs/{id}/events",
                get(move || {
                    let j = job_for_sse.clone();
                    async move {
                        let stream = futures_util::stream::once(async move {
                            Ok::<Event, Infallible>(
                                Event::default().event("job").json_data(&j).unwrap(),
                            )
                        });
                        Sse::new(stream)
                    }
                }),
            )
            .route(
                "/v1/worker",
                get(|| async {
                    Json(WorkersResponse {
                        online: true,
                        workers: vec![],
                        streams: vec![],
                        dead_letter_count: 0,
                    })
                }),
            )
            .route(
                "/v1/jobs/{id}/result",
                get(|| async {
                    (
                        [
                            (header::CONTENT_TYPE, "application/json"),
                            (
                                header::CONTENT_DISPOSITION,
                                "attachment; filename=\"result.json\"",
                            ),
                        ],
                        br#"{"language":"en","duration":1.0,"text":"ok","segments":[]}"#.as_slice(),
                    )
                }),
            );

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let client = ApiClient::new(&test_cfg(format!("http://{addr}"))).unwrap();
        client.readyz().await.unwrap();

        let clip_dir = std::env::temp_dir().join(format!("gpuq-clip-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&clip_dir).unwrap();
        let clip = clip_dir.join("clip.wav");
        std::fs::write(&clip, b"RIFF1234").unwrap();
        let (ptx, mut prx) = mpsc::unbounded_channel();
        let up = client.upload_file(&clip, Some(ptx)).await.unwrap();
        assert_eq!(up.input_key, "inputs/demo.wav");
        assert_eq!(up.bytes, 8);
        assert_eq!(prx.recv().await, Some((8, 8)));
        let _ = std::fs::remove_dir_all(&clip_dir);

        let submitted = client
            .submit_job(&SubmitJobRequest {
                job_type: JobType::Transcribe,
                params: json!({"model": "large-v3-turbo"}),
                input_key: Some(up.input_key),
            })
            .await
            .unwrap();
        assert_eq!(submitted.status, JobStatus::Queued);

        let listed = client.list_jobs(50).await.unwrap();
        assert_eq!(listed.len(), 1);

        let workers = client.workers().await.unwrap();
        assert!(workers.online);

        let dl = client.download_result(done_job.id).await.unwrap();
        assert_eq!(dl.filename, "result.json");
        assert!(dl.content_type.contains("application/json"));

        let cancelled = client.cancel_job(done_job.id, true).await.unwrap();
        assert_eq!(cancelled.status, JobStatus::Cancelled);

        let purged = client.purge_job(done_job.id, true).await.unwrap();
        assert!(purged.purged && purged.files_deleted);

        let bulk = client.bulk_delete("failed", false).await.unwrap();
        assert_eq!(bulk.deleted, 2);

        let (sse_tx, mut sse_rx) = mpsc::unbounded_channel();
        client.watch_job_events(done_job.id, sse_tx).await.unwrap();
        match sse_rx.recv().await {
            Some(BgEvent::JobStreamUpdate(j)) => assert_eq!(j.id, done_job.id),
            other => panic!("unexpected SSE event: {other:?}"),
        }

        // Verify unauthorized error parsing.
        let mut bad_cfg = test_cfg(format!("http://{addr}"));
        bad_cfg.api_token = "wrong-token".into();
        let bad_client = ApiClient::new(&bad_cfg).unwrap();
        let clip_dir2 = std::env::temp_dir().join(format!("gpuq-clip2-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&clip_dir2).unwrap();
        let clip2 = clip_dir2.join("clip.wav");
        std::fs::write(&clip2, b"x").unwrap();
        let err = bad_client.upload_file(&clip2, None).await.unwrap_err();
        assert!(err.to_string().contains("missing or invalid bearer token"));
        let _ = std::fs::remove_dir_all(&clip_dir2);

        server.abort();
    }
}
