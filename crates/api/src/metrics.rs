//! Prometheus exposition endpoint (`GET /metrics`) and HTTP request telemetry middleware.

use std::{
    collections::{BTreeMap, HashMap},
    fmt::Write as _,
    sync::{Arc, Mutex},
    time::Instant,
};

use axum::{
    body::Body,
    extract::{MatchedPath, Request, State},
    http::{header, StatusCode},
    middleware::Next,
    response::{IntoResponse, Response},
};
use chrono::{DateTime, Utc};
use gpuq_types::{JobStatus, JobType};
use redis::AsyncCommands;
use serde_json::Value;

use crate::{routes::collect_cluster_snapshot, ApiError, AppState};

const HTTP_BUCKETS: &[f64] = &[
    0.005, 0.01, 0.025, 0.05, 0.1, 0.25, 0.5, 1.0, 2.5, 5.0, 10.0, 30.0,
];
const JOB_BUCKETS: &[f64] = &[1.0, 5.0, 15.0, 30.0, 60.0, 120.0, 300.0, 600.0, 1800.0];
const INDEX_KEY: &str = "jobs:index";

#[derive(Default)]
struct Histogram {
    bucket_counts: Vec<u64>,
    sum: f64,
    count: u64,
}

impl Histogram {
    fn new(buckets: &[f64]) -> Self {
        Self {
            bucket_counts: vec![0; buckets.len()],
            sum: 0.0,
            count: 0,
        }
    }

    fn observe(&mut self, buckets: &[f64], value: f64) {
        for (i, &bound) in buckets.iter().enumerate() {
            if value <= bound {
                self.bucket_counts[i] += 1;
            }
        }
        self.sum += value;
        self.count += 1;
    }
}

#[derive(Default)]
struct HttpStore {
    requests: BTreeMap<(String, String, u16), u64>,
    latencies: BTreeMap<(String, String), Histogram>,
}

/// Process-local HTTP request counters and latency histograms exposed via `/metrics`.
#[derive(Default)]
pub struct ApiMetrics {
    http: Mutex<HttpStore>,
}

impl ApiMetrics {
    pub fn record_http(&self, method: &str, path: &str, status: u16, duration_secs: f64) {
        let Ok(mut store) = self.http.lock() else {
            return;
        };
        *store
            .requests
            .entry((method.to_string(), path.to_string(), status))
            .or_insert(0) += 1;
        store
            .latencies
            .entry((method.to_string(), path.to_string()))
            .or_insert_with(|| Histogram::new(HTTP_BUCKETS))
            .observe(HTTP_BUCKETS, duration_secs.max(0.0));
    }

    fn render_http(&self, out: &mut String) {
        let Ok(store) = self.http.lock() else {
            return;
        };
        let _ = writeln!(
            out,
            "# HELP gpuq_http_requests_total Total HTTP requests handled by gpuq-api."
        );
        let _ = writeln!(out, "# TYPE gpuq_http_requests_total counter");
        for ((method, path, status), count) in &store.requests {
            let _ = writeln!(
                out,
                "gpuq_http_requests_total{{method=\"{}\",path=\"{}\",status=\"{status}\"}} {count}",
                esc(method),
                esc(path),
            );
        }

        let _ = writeln!(
            out,
            "# HELP gpuq_http_request_duration_seconds HTTP request duration in seconds."
        );
        let _ = writeln!(out, "# TYPE gpuq_http_request_duration_seconds histogram");
        let bucket_metric = "gpuq_http_request_duration_seconds_bucket";
        for ((method, path), hist) in &store.latencies {
            let m = esc(method);
            let p = esc(path);
            for (bound, c) in HTTP_BUCKETS.iter().zip(&hist.bucket_counts) {
                let _ = writeln!(
                    out,
                    "{bucket_metric}{{method=\"{m}\",path=\"{p}\",le=\"{bound}\"}} {c}"
                );
            }
            let _ = writeln!(
                out,
                "{bucket_metric}{{method=\"{m}\",path=\"{p}\",le=\"+Inf\"}} {}",
                hist.count
            );
            let _ = writeln!(
                out,
                "gpuq_http_request_duration_seconds_sum{{method=\"{m}\",path=\"{p}\"}} {:.6}",
                hist.sum
            );
            let _ = writeln!(
                out,
                "gpuq_http_request_duration_seconds_count{{method=\"{m}\",path=\"{p}\"}} {}",
                hist.count
            );
        }
    }
}

/// Axum middleware recording per-route request counts and durations.
pub async fn track_http(
    State(metrics): State<Arc<ApiMetrics>>,
    req: Request<Body>,
    next: Next,
) -> Response {
    let method = req.method().as_str().to_string();
    let path = req
        .extensions()
        .get::<MatchedPath>()
        .map(|m| m.as_str().to_string())
        .unwrap_or_else(|| "unmatched".to_string());
    let start = Instant::now();
    let resp = next.run(req).await;
    metrics.record_http(
        &method,
        &path,
        resp.status().as_u16(),
        start.elapsed().as_secs_f64(),
    );
    resp
}

struct RedisSnapshot {
    workers: Vec<Value>,
    stream_stats: Vec<(JobType, u64, u64)>,
    dead_letter_count: u64,
    job_counts: BTreeMap<(&'static str, &'static str), u64>,
    job_durations: BTreeMap<&'static str, Histogram>,
}

async fn gather_redis_snapshot(state: &AppState) -> Result<RedisSnapshot, ApiError> {
    let mut r = state.redis.clone();
    let (workers, streams, dead_letter_count) = collect_cluster_snapshot(&mut r).await?;

    let stream_stats = JobType::ALL
        .iter()
        .zip(streams)
        .map(|(&kind, s)| (kind, s.length, s.pending))
        .collect();

    let mut job_counts = BTreeMap::new();
    let mut job_durations = BTreeMap::new();
    for kind in JobType::ALL {
        let ks = kind.as_str();
        job_durations.insert(ks, Histogram::new(JOB_BUCKETS));
        for st in ["queued", "running", "done", "failed", "cancelled"] {
            job_counts.insert((ks, st), 0);
        }
    }

    let ids: Vec<String> = r.zrevrange(INDEX_KEY, 0, 499).await?;
    if !ids.is_empty() {
        let mut pipe = redis::pipe();
        for id in &ids {
            pipe.hgetall(format!("job:{id}"));
        }
        let hashes: Vec<HashMap<String, String>> = pipe.query_async(&mut r).await?;
        for h in hashes {
            let Some(kind) = h.get("type").and_then(|s| parse_kind(s)) else {
                continue;
            };
            let Some(status) = h.get("status").and_then(|s| parse_status(s)) else {
                continue;
            };
            *job_counts.entry((kind, status)).or_insert(0) += 1;

            if status == "done" {
                if let Some(secs) = elapsed_job_secs(&h) {
                    if let Some(hist) = job_durations.get_mut(kind) {
                        hist.observe(JOB_BUCKETS, secs);
                    }
                }
            }
        }
    }

    Ok(RedisSnapshot {
        workers,
        stream_stats,
        dead_letter_count,
        job_counts,
        job_durations,
    })
}

fn parse_kind(raw: &str) -> Option<&'static str> {
    JobType::ALL.iter().map(|k| k.as_str()).find(|&k| k == raw)
}

fn status_label(status: JobStatus) -> &'static str {
    match status {
        JobStatus::Queued => "queued",
        JobStatus::Running => "running",
        JobStatus::Done => "done",
        JobStatus::Failed => "failed",
        JobStatus::Cancelled => "cancelled",
    }
}

fn parse_status(raw: &str) -> Option<&'static str> {
    let st = match raw {
        "queued" => JobStatus::Queued,
        "running" => JobStatus::Running,
        "done" => JobStatus::Done,
        "failed" => JobStatus::Failed,
        "cancelled" => JobStatus::Cancelled,
        _ => return None,
    };
    Some(status_label(st))
}

fn elapsed_job_secs(fields: &HashMap<String, String>) -> Option<f64> {
    let start = fields.get("started_at").filter(|s| !s.is_empty())?;
    let end = fields.get("finished_at").filter(|s| !s.is_empty())?;
    let start_dt: DateTime<Utc> = start.parse().ok()?;
    let end_dt: DateTime<Utc> = end.parse().ok()?;
    let secs = (end_dt - start_dt).num_milliseconds() as f64 / 1000.0;
    (secs >= 0.0).then_some(secs)
}

fn render_redis_snapshot(snap: &RedisSnapshot, out: &mut String) {
    let _ = writeln!(
        out,
        "# HELP gpuq_queue_depth Queued stream length per job type."
    );
    let _ = writeln!(out, "# TYPE gpuq_queue_depth gauge");
    for (kind, len, _) in &snap.stream_stats {
        let _ = writeln!(out, "gpuq_queue_depth{{type=\"{}\"}} {len}", kind.as_str());
    }

    let _ = writeln!(
        out,
        "# HELP gpuq_queue_pending Unacknowledged entries pending in consumer group."
    );
    let _ = writeln!(out, "# TYPE gpuq_queue_pending gauge");
    for (kind, _, pending) in &snap.stream_stats {
        let _ = writeln!(
            out,
            "gpuq_queue_pending{{type=\"{}\"}} {pending}",
            kind.as_str()
        );
    }

    let _ = writeln!(out, "# HELP gpuq_dlq_depth Dead-letter stream length.");
    let _ = writeln!(out, "# TYPE gpuq_dlq_depth gauge");
    let _ = writeln!(out, "gpuq_dlq_depth {}", snap.dead_letter_count);

    let _ = writeln!(
        out,
        "# HELP gpuq_jobs_total Recent indexed jobs partitioned by type and status."
    );
    let _ = writeln!(out, "# TYPE gpuq_jobs_total gauge");
    for ((kind, status), count) in &snap.job_counts {
        let _ = writeln!(
            out,
            "gpuq_jobs_total{{type=\"{kind}\",status=\"{status}\"}} {count}"
        );
    }

    let _ = writeln!(
        out,
        "# HELP gpuq_job_duration_seconds Execution duration of completed jobs in seconds."
    );
    let _ = writeln!(out, "# TYPE gpuq_job_duration_seconds histogram");
    for (kind, hist) in &snap.job_durations {
        for (bound, c) in JOB_BUCKETS.iter().zip(&hist.bucket_counts) {
            let _ = writeln!(
                out,
                "gpuq_job_duration_seconds_bucket{{type=\"{kind}\",le=\"{bound}\"}} {c}"
            );
        }
        let _ = writeln!(
            out,
            "gpuq_job_duration_seconds_bucket{{type=\"{kind}\",le=\"+Inf\"}} {}",
            hist.count
        );
        let _ = writeln!(
            out,
            "gpuq_job_duration_seconds_sum{{type=\"{kind}\"}} {:.3}",
            hist.sum
        );
        let _ = writeln!(
            out,
            "gpuq_job_duration_seconds_count{{type=\"{kind}\"}} {}",
            hist.count
        );
    }

    let online = u8::from(!snap.workers.is_empty());
    let _ = writeln!(
        out,
        "# HELP gpuq_worker_online Whether at least one worker heartbeat is active."
    );
    let _ = writeln!(out, "# TYPE gpuq_worker_online gauge");
    let _ = writeln!(out, "gpuq_worker_online {online}");

    let _ = writeln!(
        out,
        "# HELP gpuq_workers_online_count Number of online workers."
    );
    let _ = writeln!(out, "# TYPE gpuq_workers_online_count gauge");
    let _ = writeln!(out, "gpuq_workers_online_count {}", snap.workers.len());

    let _ = writeln!(
        out,
        "# HELP gpuq_worker_vram_used_bytes GPU VRAM currently used per worker in bytes."
    );
    let _ = writeln!(out, "# TYPE gpuq_worker_vram_used_bytes gauge");
    for w in &snap.workers {
        let name = w.get("name").and_then(Value::as_str).unwrap_or("unknown");
        let gpu = w.get("gpu").and_then(Value::as_str).unwrap_or("unknown");
        if let Some(mb) = w.get("vram_used_mb").and_then(Value::as_u64) {
            let bytes = mb * 1024 * 1024;
            let _ = writeln!(
                out,
                "gpuq_worker_vram_used_bytes{{worker=\"{}\",gpu=\"{}\"}} {bytes}",
                esc(name),
                esc(gpu),
            );
        }
    }

    let _ = writeln!(
        out,
        "# HELP gpuq_worker_vram_total_bytes Total GPU VRAM per worker in bytes."
    );
    let _ = writeln!(out, "# TYPE gpuq_worker_vram_total_bytes gauge");
    for w in &snap.workers {
        let name = w.get("name").and_then(Value::as_str).unwrap_or("unknown");
        let gpu = w.get("gpu").and_then(Value::as_str).unwrap_or("unknown");
        if let Some(mb) = w.get("vram_total_mb").and_then(Value::as_u64) {
            let bytes = mb * 1024 * 1024;
            let _ = writeln!(
                out,
                "gpuq_worker_vram_total_bytes{{worker=\"{}\",gpu=\"{}\"}} {bytes}",
                esc(name),
                esc(gpu),
            );
        }
    }

    let _ = writeln!(
        out,
        "# HELP gpuq_worker_gpu_utilization_ratio GPU compute utilization (0.0 to 1.0) per worker."
    );
    let _ = writeln!(out, "# TYPE gpuq_worker_gpu_utilization_ratio gauge");
    for w in &snap.workers {
        let name = w.get("name").and_then(Value::as_str).unwrap_or("unknown");
        let gpu = w.get("gpu").and_then(Value::as_str).unwrap_or("unknown");
        if let Some(pct) = w.get("gpu_util").and_then(Value::as_u64) {
            let ratio = pct as f64 / 100.0;
            let _ = writeln!(
                out,
                "gpuq_worker_gpu_utilization_ratio{{worker=\"{}\",gpu=\"{}\"}} {ratio:.2}",
                esc(name),
                esc(gpu),
            );
        }
    }

    let _ = writeln!(
        out,
        "# HELP gpuq_worker_data_mount_ok Whether the worker NAS marker check passes (1 or 0)."
    );
    let _ = writeln!(out, "# TYPE gpuq_worker_data_mount_ok gauge");
    for w in &snap.workers {
        let name = w.get("name").and_then(Value::as_str).unwrap_or("unknown");
        let ok = u8::from(
            w.get("data_mount_ok")
                .and_then(Value::as_bool)
                .unwrap_or(false),
        );
        let _ = writeln!(
            out,
            "gpuq_worker_data_mount_ok{{worker=\"{}\"}} {ok}",
            esc(name)
        );
    }
}

fn esc(raw: &str) -> String {
    let mut s = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '\\' => s.push_str("\\\\"),
            '"' => s.push_str("\\\""),
            '\n' => s.push_str("\\n"),
            c => s.push(c),
        }
    }
    s
}

/// `GET /metrics`: Prometheus exposition format (0.0.4).
pub async fn metrics(State(state): State<AppState>) -> Result<impl IntoResponse, ApiError> {
    let snap = gather_redis_snapshot(&state).await?;
    let mut body = String::with_capacity(4096);
    state.metrics.render_http(&mut body);
    render_redis_snapshot(&snap, &mut body);
    Ok((
        StatusCode::OK,
        [(
            header::CONTENT_TYPE,
            "text/plain; version=0.0.4; charset=utf-8",
        )],
        body,
    ))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn renders_http_and_redis_prometheus_exposition() {
        let metrics = ApiMetrics::default();
        metrics.record_http("GET", "/v1/jobs", 200, 0.012);
        metrics.record_http("POST", "/v1/uploads", 201, 1.5);

        let mut counts = BTreeMap::new();
        counts.insert(("image", "done"), 3);
        counts.insert(("transcribe", "failed"), 1);

        let mut durs = BTreeMap::new();
        let mut img_hist = Histogram::new(JOB_BUCKETS);
        img_hist.observe(JOB_BUCKETS, 18.4);
        durs.insert("image", img_hist);

        let snap = RedisSnapshot {
            workers: vec![json!({
                "name": "fedora",
                "gpu": "NVIDIA GeForce \"RTX 4070 Ti\"",
                "vram_used_mb": 4096,
                "vram_total_mb": 12282,
                "gpu_util": 75,
                "data_mount_ok": true,
            })],
            stream_stats: vec![
                (JobType::Transcribe, 1, 0),
                (JobType::Image, 2, 1),
                (JobType::Tts, 0, 0),
                (JobType::Music, 0, 0),
            ],
            dead_letter_count: 1,
            job_counts: counts,
            job_durations: durs,
        };

        let mut out = String::new();
        metrics.render_http(&mut out);
        render_redis_snapshot(&snap, &mut out);

        assert!(out.contains(concat!(
            "gpuq_http_requests_total",
            "{method=\"GET\",path=\"/v1/jobs\",status=\"200\"} 1",
        )));
        assert!(out.contains("gpuq_queue_depth{type=\"image\"} 2"));
        assert!(out.contains("gpuq_queue_pending{type=\"image\"} 1"));
        assert!(out.contains("gpuq_dlq_depth 1"));
        assert!(out.contains("gpuq_jobs_total{type=\"image\",status=\"done\"} 3"));
        assert!(out.contains("gpuq_job_duration_seconds_bucket{type=\"image\",le=\"30\"} 1"));
        assert!(out.contains("gpuq_worker_online 1"));
        assert!(out.contains(concat!(
            "gpuq_worker_vram_used_bytes",
            "{worker=\"fedora\",gpu=\"NVIDIA GeForce \\\"RTX 4070 Ti\\\"\"} 4294967296",
        )));
        assert!(out.contains(concat!(
            "gpuq_worker_gpu_utilization_ratio",
            "{worker=\"fedora\",gpu=\"NVIDIA GeForce \\\"RTX 4070 Ti\\\"\"} 0.75",
        )));
        assert!(out.contains("gpuq_worker_data_mount_ok{worker=\"fedora\"} 1"));
    }

    #[tokio::test]
    async fn track_http_records_matched_route_template() {
        use axum::{middleware, routing::get, Router};
        use tower::ServiceExt;

        let metrics = Arc::new(ApiMetrics::default());
        let nested = Router::new().route("/jobs/{id}", get(|| async { "ok" }));
        let router = Router::new()
            .nest("/v1", nested)
            .layer(middleware::from_fn_with_state(metrics.clone(), track_http));

        let req = Request::builder()
            .method("GET")
            .uri("/v1/jobs/550e8400-e29b-41d4-a716-446655440000")
            .body(Body::empty())
            .unwrap();
        let resp = router.oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);

        let mut out = String::new();
        metrics.render_http(&mut out);
        assert!(out.contains(concat!(
            "gpuq_http_requests_total",
            "{method=\"GET\",path=\"/v1/jobs/{id}\",status=\"200\"} 1",
        )));
    }

    #[test]
    fn elapsed_job_secs_ignores_invalid_or_missing_timestamps() {
        let mut h = HashMap::new();
        h.insert("started_at".into(), "2026-11-30T05:50:00Z".into());
        h.insert("finished_at".into(), "2026-11-30T05:50:12Z".into());
        assert_eq!(elapsed_job_secs(&h), Some(12.0));

        h.insert("finished_at".into(), String::new());
        assert_eq!(elapsed_job_secs(&h), None);
    }

    #[test]
    fn parses_job_status_enum_exhaustively() {
        let _ = JobStatus::Queued;
        assert_eq!(parse_status("queued"), Some("queued"));
        assert_eq!(parse_status("bogus"), None);
    }
}
