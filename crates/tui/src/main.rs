mod app;
mod audio;
mod client;
mod config;
mod picker;
mod port_forward;
mod theme;
mod ui;

use std::time::Duration;

use app::{App, BgEvent, Command};
use clap::Parser;
use client::ApiClient;
use config::{CliArgs, TuiConfig};
use crossterm::event::{Event, EventStream};
use futures_util::StreamExt;
use gpuq_types::SubmitJobRequest;
use ratatui_image::picker::Picker;
use serde_json::json;
use tokio::sync::mpsc;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args = CliArgs::parse();
    let mut cfg = match TuiConfig::load(&args) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("gpuq: {e}");
            std::process::exit(1);
        }
    };

    let no_port_forward = cfg.no_port_forward;
    let pf_guard = match port_forward::ensure_local_api(&mut cfg, no_port_forward).await {
        Ok(guard) => guard,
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
    let image_picker = Picker::from_query_stdio().unwrap_or_else(|_| Picker::halfblocks());
    let run_res = run(&mut terminal, cfg, client, image_picker).await;
    ratatui::restore();
    drop(pf_guard);
    run_res
}

async fn shutdown_signal() {
    #[cfg(unix)]
    if let Ok(mut sig) =
        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
    {
        sig.recv().await;
        return;
    }
    std::future::pending::<()>().await;
}

async fn run(
    terminal: &mut ratatui::DefaultTerminal,
    cfg: TuiConfig,
    client: ApiClient,
    image_picker: Picker,
) -> Result<(), Box<dyn std::error::Error>> {
    let mut app = App::new(
        cfg.api_url.clone(),
        cfg.results_dir.clone(),
        image_picker,
        cfg.theme,
    )
    .with_theme_save_path(cfg.theme_save_path.clone());
    let (bg_tx, mut bg_rx) = mpsc::unbounded_channel::<BgEvent>();
    let mut events = EventStream::new();
    let mut poll_tick = tokio::time::interval(Duration::from_millis(cfg.poll_interval_ms));
    poll_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut ui_tick = tokio::time::interval(Duration::from_millis(250));
    ui_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let term_sig = shutdown_signal();
    tokio::pin!(term_sig);

    app.poll_in_flight = true;
    dispatch(Command::RefreshAll, &client, &bg_tx);

    loop {
        for id in app.take_new_sse_targets() {
            spawn_sse_watch(id, &client, &bg_tx);
        }
        terminal.draw(|f| ui::draw(f, &mut app))?;
        if app.should_quit {
            break;
        }

        tokio::select! {
            _ = &mut term_sig => {
                break;
            }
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
                let needs_refresh = matches!(bg, BgEvent::BulkDeleted(Ok(_)));
                app.apply_bg_event(bg);
                if needs_refresh && !app.poll_in_flight {
                    app.poll_in_flight = true;
                    dispatch(Command::RefreshAll, &client, &bg_tx);
                }
            }
            _ = poll_tick.tick() => {
                if !app.poll_in_flight {
                    app.poll_in_flight = true;
                    dispatch(Command::RefreshAll, &client, &bg_tx);
                }
            }
            _ = ui_tick.tick() => {
                if app.audio.poll_finished() {
                    app.set_banner(app::StatusKind::Info, "Playback finished");
                }
            }
        }
    }

    app.audio.stop();
    Ok(())
}

fn spawn_sse_watch(
    id: uuid::Uuid,
    client: &ApiClient,
    tx: &mpsc::UnboundedSender<BgEvent>,
) {
    let client = client.clone();
    let tx = tx.clone();
    tokio::spawn(async move {
        let _ = client.watch_job_events(id, tx.clone()).await;
        let _ = tx.send(BgEvent::JobStreamEnded(id));
    });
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
        Command::CancelJob { id, terminate } => {
            tokio::spawn(async move {
                let res = client
                    .cancel_job(id, terminate)
                    .await
                    .map_err(|e| e.to_string());
                let _ = tx.send(BgEvent::Cancelled(res));
            });
        }
        Command::PurgeJob { id, delete_files } => {
            tokio::spawn(async move {
                let res = client
                    .purge_job(id, delete_files)
                    .await
                    .map_err(|e| e.to_string());
                let _ = tx.send(BgEvent::Purged(res));
            });
        }
        Command::BulkDelete {
            scope,
            delete_files,
        } => {
            tokio::spawn(async move {
                let res = client
                    .bulk_delete(scope, delete_files)
                    .await
                    .map_err(|e| e.to_string());
                let _ = tx.send(BgEvent::BulkDeleted(res));
            });
        }
    }
}
