use std::time::Duration;

use gpuq_api::{build_router, cleanup_stale_uploads, AppState, Config};
use tokio::net::TcpListener;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "gpuq_api=info,tower_http=info".into()),
        )
        .init();

    let cfg = Config::from_env()?;
    let bind = cfg.bind.clone();
    for sub in ["inputs", "outputs"] {
        let dir = cfg.data_dir.join(sub);
        std::fs::create_dir_all(&dir).map_err(|e| format!("cannot use {}: {e}", dir.display()))?;
    }
    let inputs = cfg.data_dir.join("inputs");
    tokio::spawn(async move {
        loop {
            let n = cleanup_stale_uploads(&inputs, Duration::from_secs(3600)).await;
            if n > 0 {
                tracing::info!(removed = n, "removed stale upload temp files");
            }
            tokio::time::sleep(Duration::from_secs(3600)).await;
        }
    });
    let state = AppState::connect(cfg).await?;
    let listener = TcpListener::bind(&bind).await?;
    tracing::info!("listening on {bind}");
    axum::serve(listener, build_router(state))
        .with_graceful_shutdown(shutdown_signal())
        .await?;
    Ok(())
}

async fn shutdown_signal() {
    let ctrl_c = async { tokio::signal::ctrl_c().await.ok() };
    #[cfg(unix)]
    let term = async {
        if let Ok(mut s) = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            s.recv().await;
        }
    };
    #[cfg(not(unix))]
    let term = std::future::pending::<()>();
    tokio::select! { _ = ctrl_c => {}, _ = term => {} }
    tracing::info!("shutting down");
}
