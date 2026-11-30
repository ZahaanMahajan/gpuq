mod app;
mod client;
mod config;
mod picker;
mod ui;

use std::time::Duration;

use app::{App, BgEvent, Command};
use clap::Parser;
use client::ApiClient;
use config::{CliArgs, TuiConfig};
use crossterm::event::{Event, EventStream};
use futures_util::StreamExt;
use gpuq_types::SubmitJobRequest;
use serde_json::json;
use tokio::sync::mpsc;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args = CliArgs::parse();
    let cfg = match TuiConfig::load(&args) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("gpuq: {e}");
            std::process::exit(1);
        }
    };

    let client = ApiClient::new(&cfg)?;

    let prev_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        ratatui::restore();
        prev_hook(info);
    }));

    let mut terminal = ratatui::init();
    let run_res = run(&mut terminal, cfg, client).await;
    ratatui::restore();
    run_res
}

async fn run(
    terminal: &mut ratatui::DefaultTerminal,
    cfg: TuiConfig,
    client: ApiClient,
) -> Result<(), Box<dyn std::error::Error>> {
    let mut app = App::new(cfg.api_url.clone(), cfg.results_dir.clone());
    let (bg_tx, mut bg_rx) = mpsc::unbounded_channel::<BgEvent>();
    let mut events = EventStream::new();
    let mut poll_tick = tokio::time::interval(Duration::from_millis(cfg.poll_interval_ms));
    poll_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

    // Kick off initial refresh immediately.
    app.poll_in_flight = true;
    dispatch(Command::RefreshAll, &client, &bg_tx);

    loop {
        terminal.draw(|f| ui::draw(f, &app))?;
        if app.should_quit {
            break;
        }

        tokio::select! {
            maybe_ev = events.next() => {
                match maybe_ev {
                    Some(Ok(Event::Key(key))) => {
                        if let Some(cmd) = app.handle_key(key) {
                            if matches!(cmd, Command::Quit) {
                                break;
                            }
                            dispatch(cmd, &client, &bg_tx);
                        }
                    }
                    Some(Ok(Event::Resize(_, _))) => {}
                    Some(Err(e)) => return Err(Box::new(e)),
                    None => break,
                    _ => {}
                }
            }
            Some(bg) = bg_rx.recv() => {
                app.apply_bg_event(bg);
            }
            _ = poll_tick.tick() => {
                if !app.poll_in_flight {
                    app.poll_in_flight = true;
                    dispatch(Command::RefreshAll, &client, &bg_tx);
                }
            }
        }
    }

    Ok(())
}

fn dispatch(cmd: Command, client: &ApiClient, tx: &mpsc::UnboundedSender<BgEvent>) {
    let client = client.clone();
    let tx = tx.clone();
    match cmd {
        Command::Quit => {}
        Command::RefreshAll => {
            tokio::spawn(async move {
                let (jobs_res, workers_res) =
                    tokio::join!(client.list_jobs(50), client.workers());
                let jobs = match jobs_res {
                    Ok(j) => Ok(j),
                    Err(e) => {
                        // Distinguish reachable-but-unready Redis from offline API on failure.
                        let detail = match client.readyz().await {
                            Ok(()) => e.to_string(),
                            Err(re) => format!("{e} (readyz: {re})"),
                        };
                        Err(detail)
                    }
                };
                let workers = workers_res.map_err(|e| e.to_string());
                let _ = tx.send(BgEvent::Refreshed { jobs, workers });
            });
        }
        Command::SubmitTranscribe {
            file_path,
            model,
            language,
        } => {
            tokio::spawn(async move {
                let fname = file_path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("audio")
                    .to_string();
                let (prog_tx, mut prog_rx) = mpsc::unbounded_channel::<(u64, u64)>();
                let fwd_tx = tx.clone();
                let fwd = tokio::spawn(async move {
                    while let Some((sent, total)) = prog_rx.recv().await {
                        let _ = fwd_tx.send(BgEvent::UploadProgress {
                            filename: fname.clone(),
                            sent,
                            total,
                        });
                    }
                });

                let upload = client.upload_file(&file_path, Some(prog_tx)).await;
                let _ = fwd.await;

                let res = match upload {
                    Ok(up) => client
                        .submit_job(&SubmitJobRequest {
                            job_type: gpuq_types::JobType::Transcribe,
                            params: json!({ "model": model, "language": language }),
                            input_key: Some(up.input_key),
                        })
                        .await
                        .map_err(|e| e.to_string()),
                    Err(e) => Err(e.to_string()),
                };
                let _ = tx.send(BgEvent::Submitted(res));
            });
        }
        Command::SubmitGeneric(req) => {
            tokio::spawn(async move {
                let res = client.submit_job(&req).await.map_err(|e| e.to_string());
                let _ = tx.send(BgEvent::Submitted(res));
            });
        }
        Command::FetchResult(job) => {
            tokio::spawn(async move {
                let result = client
                    .download_result(job.id)
                    .await
                    .map_err(|e| e.to_string());
                let _ = tx.send(BgEvent::ResultLoaded { job, result });
            });
        }
    }
}
