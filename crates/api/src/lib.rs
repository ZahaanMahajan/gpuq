//! gpuq API: validates and enqueues jobs into Redis Streams, exposes status and progress.

mod auth;
mod error;
mod metrics;
mod routes;

use std::{path::PathBuf, sync::Arc};

use axum::{
    middleware,
    routing::{get, post},
    Router,
};
use redis::aio::ConnectionManager;
use tower_http::{limit::RequestBodyLimitLayer, trace::TraceLayer};

pub use error::ApiError;

/// Removes `.tmp-*` files in `dir` that have not been written to for `max_age`: leftovers from
/// uploads whose connection vanished. Returns how many were removed.
pub async fn cleanup_stale_uploads(dir: &std::path::Path, max_age: std::time::Duration) -> usize {
    let mut removed = 0;
    let Ok(mut entries) = tokio::fs::read_dir(dir).await else {
        return 0;
    };
    while let Ok(Some(entry)) = entries.next_entry().await {
        if !entry.file_name().to_string_lossy().starts_with(".tmp-") {
            continue;
        }
        let stale = entry
            .metadata()
            .await
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|age| age > max_age);
        if stale && tokio::fs::remove_file(entry.path()).await.is_ok() {
            removed += 1;
        }
    }
    removed
}

#[derive(Clone)]
pub struct Config {
    pub redis_url: String,
    pub api_token: String,
    pub bind: String,
    pub job_ttl_secs: i64,
    /// Shared NFS folder: `inputs/` is written here by uploads, `outputs/` by the worker.
    pub data_dir: PathBuf,
    pub max_upload_bytes: u64,
}

impl Config {
    pub fn from_env() -> Result<Self, String> {
        let var = |k: &str| std::env::var(k).map_err(|_| format!("missing env var {k}"));
        let api_token = var("API_TOKEN")?;
        if api_token.len() < 16 {
            return Err("API_TOKEN must be at least 16 characters".into());
        }
        Ok(Self {
            redis_url: var("REDIS_URL")?,
            api_token,
            bind: std::env::var("BIND").unwrap_or_else(|_| "0.0.0.0:8080".into()),
            job_ttl_secs: 7 * 24 * 3600,
            data_dir: std::env::var("DATA_DIR")
                .unwrap_or_else(|_| "/data".into())
                .into(),
            max_upload_bytes: std::env::var("MAX_UPLOAD_BYTES")
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(2 * 1024 * 1024 * 1024),
        })
    }
}

#[derive(Clone)]
pub struct AppState {
    pub cfg: Arc<Config>,
    pub redis: ConnectionManager,
    pub client: redis::Client,
    pub metrics: Arc<metrics::ApiMetrics>,
}

impl AppState {
    pub async fn connect(cfg: Config) -> Result<Self, redis::RedisError> {
        let client = redis::Client::open(cfg.redis_url.as_str())?;
        let redis = ConnectionManager::new(client.clone()).await?;
        Ok(Self {
            cfg: Arc::new(cfg),
            redis,
            client,
            metrics: Arc::new(metrics::ApiMetrics::default()),
        })
    }
}

pub fn build_router(state: AppState) -> Router {
    // Small JSON documents: keep a tight body limit.
    let json_routes = Router::new()
        .route(
            "/jobs",
            get(routes::list_jobs)
                .post(routes::submit_job)
                .delete(routes::bulk_delete_jobs),
        )
        .route(
            "/jobs/{id}",
            get(routes::get_job).delete(routes::cancel_job),
        )
        .route("/jobs/{id}/events", get(routes::job_events))
        .route("/worker", get(routes::workers))
        .layer(RequestBodyLimitLayer::new(64 * 1024));

    // Large bodies are streamed to/from disk; the upload handler enforces its own size cap.
    let file_routes = Router::new()
        .route("/uploads", post(routes::upload))
        .route("/jobs/{id}/result", get(routes::job_result));

    let v1 = json_routes
        .merge(file_routes)
        .layer(middleware::from_fn_with_state(
            state.clone(),
            auth::require_token,
        ));

    Router::new()
        .route("/healthz", get(routes::healthz))
        .route("/readyz", get(routes::readyz))
        .route("/metrics", get(metrics::metrics))
        .nest("/v1", v1)
        .layer(middleware::from_fn_with_state(
            state.metrics.clone(),
            metrics::track_http,
        ))
        .layer(TraceLayer::new_for_http())
        .with_state(state)
}
