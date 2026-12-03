use std::{
    process::{Child, Command, Stdio},
    time::Duration,
};

use reqwest::Client;
use tokio::net::TcpStream;

use crate::config::TuiConfig;

/// Guard that terminates a TUI-owned `kubectl port-forward` child process on drop.
pub struct PortForwardGuard {
    child: Option<Child>,
}

impl Drop for PortForwardGuard {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

/// If `api_url` targets `http://localhost:<port>` or `http://127.0.0.1:<port>`, returns the
/// IPv4-normalized URL (`http://127.0.0.1:<port>`) and the port number.
pub fn parse_local_port(api_url: &str) -> Option<(String, u16)> {
    let rest = api_url
        .trim()
        .trim_end_matches('/')
        .strip_prefix("http://")?;
    if rest.contains('/') {
        return None;
    }
    let (host, port_str) = rest.split_once(':')?;
    if !matches!(host, "localhost" | "127.0.0.1") {
        return None;
    }
    let port: u16 = port_str.parse().ok()?;
    Some((format!("http://127.0.0.1:{port}"), port))
}

/// For `http://localhost:<port>` / `http://127.0.0.1:<port>`, normalizes to `127.0.0.1` and
/// starts `kubectl -n gpuq port-forward` when nothing is listening yet (matching `scripts/lib.sh`).
pub async fn ensure_local_api(
    cfg: &mut TuiConfig,
    no_port_forward: bool,
) -> Result<Option<PortForwardGuard>, String> {
    let Some((normalized, port)) = parse_local_port(&cfg.api_url) else {
        return Ok(None);
    };
    cfg.api_url = normalized.clone();
    if no_port_forward {
        return Ok(None);
    }

    let probe_client = Client::builder()
        .timeout(Duration::from_secs(1))
        .build()
        .map_err(|e| format!("failed to build probe HTTP client: {e}"))?;

    let addr = format!("127.0.0.1:{port}");
    if matches!(
        tokio::time::timeout(Duration::from_millis(250), TcpStream::connect(&addr)).await,
        Ok(Ok(_))
    ) {
        if probe_healthz(&probe_client, &normalized).await {
            return Ok(None);
        }
        return Err(format!(
            "port {port} is already in use, but not by gpuq-api (stale port-forward?).\n\
             Free it with: pkill -f 'kubectl.*port-forward'"
        ));
    }

    eprintln!("starting kubectl port-forward on 127.0.0.1:{port} -> deploy/gpuq-api:8080 ...");
    let mut child = Command::new("kubectl")
        .args([
            "-n",
            "gpuq",
            "port-forward",
            "--address",
            "127.0.0.1",
            "deploy/gpuq-api",
            &format!("{port}:8080"),
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| {
            format!(
                "failed to launch `kubectl port-forward`: {e}\n\
                 Pass `--no-port-forward` (or `GPUQ_NO_PORT_FORWARD=1`) for non-k8s local APIs, \
                 or point `--api` / `GPUQ_API` at your remote API URL."
            )
        })?;

    // Wait up to 8s for /healthz, failing fast if kubectl exits with an error.
    for _ in 0..32 {
        match child.try_wait() {
            Ok(Some(status)) => {
                let mut err_text = String::new();
                if let Some(mut stderr) = child.stderr.take() {
                    use std::io::Read as _;
                    let _ = stderr.read_to_string(&mut err_text);
                }
                let detail = err_text.trim();
                return Err(if detail.is_empty() {
                    format!("`kubectl port-forward` exited early ({status})")
                } else {
                    format!("`kubectl port-forward` failed ({status}): {detail}")
                });
            }
            Ok(None) => {}
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("failed to check `kubectl port-forward`: {e}"));
            }
        }
        if probe_healthz(&probe_client, &normalized).await {
            return Ok(Some(PortForwardGuard { child: Some(child) }));
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }

    let _ = child.kill();
    let _ = child.wait();
    Err(format!(
        "timed out waiting for `kubectl port-forward` on 127.0.0.1:{port}\n\
         Check cluster connectivity (`make doctor`) or switch to your ingress URL via \
         `./scripts/gpuq-login.sh https://...`"
    ))
}

async fn probe_healthz(client: &Client, base_url: &str) -> bool {
    client
        .get(format!("{base_url}/healthz"))
        .send()
        .await
        .is_ok_and(|r| r.status().is_success())
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use axum::{http::StatusCode, routing::get, Router};
    use tokio::net::TcpListener;

    use super::*;

    fn cfg_for(url: String) -> TuiConfig {
        TuiConfig {
            api_url: url,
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

    #[test]
    fn parses_localhost_and_loopback_http_urls() {
        assert_eq!(
            parse_local_port("http://localhost:8080"),
            Some(("http://127.0.0.1:8080".into(), 8080))
        );
        assert_eq!(
            parse_local_port("http://127.0.0.1:9090/"),
            Some(("http://127.0.0.1:9090".into(), 9090))
        );
        assert_eq!(parse_local_port("https://gpuq.zahaan.online"), None);
        assert_eq!(parse_local_port("http://192.168.29.240:8080"), None);
        assert_eq!(parse_local_port("http://localhost:8080/v1"), None);
    }

    #[tokio::test]
    async fn reuses_healthy_localhost_api_and_normalizes_to_ipv4() {
        let app = Router::new().route("/healthz", get(|| async { "ok" }));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let mut cfg = cfg_for(format!("http://localhost:{port}"));
        let guard = ensure_local_api(&mut cfg, false).await.unwrap();
        assert!(guard.is_none());
        assert_eq!(cfg.api_url, format!("http://127.0.0.1:{port}"));
        server.abort();
    }

    #[tokio::test]
    async fn rejects_occupied_port_not_serving_healthz() {
        let app = Router::new().route("/healthz", get(|| async { StatusCode::NOT_FOUND }));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let mut cfg = cfg_for(format!("http://localhost:{port}"));
        let err = ensure_local_api(&mut cfg, false).await.err().unwrap();
        assert!(err.contains("already in use"));
        server.abort();
    }
}
