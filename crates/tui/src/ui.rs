use chrono::Utc;
use gpuq_types::{Job, JobStatus, JobType};
use ratatui::{
    layout::{Constraint, Direction, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span, Text},
    widgets::{
        Block, Borders, Cell, Clear, Gauge, List, ListItem, Paragraph, Row, Table, TableState,
        Tabs, Wrap,
    },
    Frame,
};

use crate::app::{
    format_bytes, format_relative_time, format_timestamp, short_id, App, InputMode, ResultContent,
    StatusKind, SubmitField, Tab,
};

pub fn draw(frame: &mut Frame, app: &App) {
    let root = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3),
            Constraint::Min(8),
            Constraint::Length(2),
        ])
        .split(frame.area());

    draw_header(frame, app, root[0]);
    match app.tab {
        Tab::Queue => draw_queue(frame, app, root[1]),
        Tab::Submit => draw_submit(frame, app, root[1]),
        Tab::Result => draw_result(frame, app, root[1]),
        Tab::System => draw_system(frame, app, root[1]),
    }
    draw_footer(frame, app, root[2]);

    match app.mode {
        InputMode::FilePicker => draw_file_picker(frame, app),
        InputMode::Help => draw_help_modal(frame),
        InputMode::Normal | InputMode::Editing => {}
    }
}

fn draw_header(frame: &mut Frame, app: &App, area: Rect) {
    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Min(38), Constraint::Length(44)])
        .split(area);

    let titles: Vec<Line> = Tab::ALL.iter().map(|t| Line::from(t.title())).collect();
    let selected = Tab::ALL.iter().position(|&t| t == app.tab).unwrap_or(0);
    let tabs = Tabs::new(titles)
        .block(Block::default().borders(Borders::ALL).title(" gpuq "))
        .select(selected)
        .style(Style::default().fg(Color::Gray))
        .highlight_style(
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        );
    frame.render_widget(tabs, cols[0]);

    let worker_line = match (&app.api_connected, &app.workers) {
        (false, _) => Line::from(vec![
            Span::styled("● ", Style::default().fg(Color::Red)),
            Span::styled("API disconnected", Style::default().fg(Color::Red)),
        ]),
        (true, Some(w)) if !w.online || w.workers.is_empty() => Line::from(vec![
            Span::styled("○ ", Style::default().fg(Color::Yellow)),
            Span::styled("Worker offline", Style::default().fg(Color::Yellow)),
        ]),
        (true, Some(w)) => {
            let first = &w.workers[0];
            if first.data_mount_ok == Some(false) {
                Line::from(vec![
                    Span::styled("! ", Style::default().fg(Color::Red)),
                    Span::styled("NAS unmounted on worker", Style::default().fg(Color::Red)),
                ])
            } else {
                let vram = match (first.vram_used_mb, first.vram_total_mb) {
                    (Some(u), Some(t)) => format!(" {u}/{t} MiB"),
                    _ => String::new(),
                };
                let gpu = first.gpu.as_deref().unwrap_or(&first.name);
                let short_gpu = gpu.strip_prefix("NVIDIA GeForce ").unwrap_or(gpu);
                Line::from(vec![
                    Span::styled("● ", Style::default().fg(Color::Green)),
                    Span::styled(
                        format!("{short_gpu}{vram}"),
                        Style::default().fg(Color::Green),
                    ),
                ])
            }
        }
        (true, None) => Line::from("Checking worker..."),
    };

    let status = Paragraph::new(worker_line)
        .block(Block::default().borders(Borders::ALL).title(" Worker "));
    frame.render_widget(status, cols[1]);
}

fn draw_queue(frame: &mut Frame, app: &App, area: Rect) {
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Min(8), Constraint::Length(8)])
        .split(area);

    let now = Utc::now();
    let rows: Vec<Row> = app
        .jobs
        .iter()
        .map(|job| {
            let model = job
                .params
                .get("model")
                .and_then(|v| v.as_str())
                .unwrap_or("-")
                .to_string();
            let pct = (job.progress.clamp(0.0, 1.0) * 100.0).round() as u32;
            let bar = progress_bar(job.progress, 10);
            let age = format_relative_time(job.created_at, now);

            Row::new([
                Cell::from(short_id(job.id)),
                Cell::from(job.job_type.as_str()),
                Cell::from(status_label(job.status)).style(status_style(job.status)),
                Cell::from(format!("{bar} {pct:>3}%")),
                Cell::from(model),
                Cell::from(age),
            ])
        })
        .collect();

    let table = Table::new(
        rows,
        [
            Constraint::Length(10),
            Constraint::Length(11),
            Constraint::Length(11),
            Constraint::Length(17),
            Constraint::Min(14),
            Constraint::Length(10),
        ],
    )
    .header(
        Row::new(["ID", "Type", "Status", "Progress", "Model", "Created"]).style(
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD),
        ),
    )
    .block(
        Block::default()
            .borders(Borders::ALL)
            .title(format!(" Jobs ({}) ", app.jobs.len())),
    )
    .row_highlight_style(
        Style::default()
            .bg(Color::DarkGray)
            .add_modifier(Modifier::BOLD),
    )
    .highlight_symbol("▶ ");

    let mut state = TableState::default();
    state.select(app.selected_index());
    frame.render_stateful_widget(table, chunks[0], &mut state);

    draw_job_detail(frame, app.selected_job(), chunks[1]);
}

fn draw_job_detail(frame: &mut Frame, job: Option<&Job>, area: Rect) {
    let lines = match job {
        None => vec![Line::from("No jobs yet. Press [2] or [n] to submit a job.")],
        Some(job) => {
            let mut l = vec![
                Line::from(vec![
                    Span::styled("ID: ", Style::default().fg(Color::DarkGray)),
                    Span::raw(job.id.to_string()),
                    Span::styled("   Attempts: ", Style::default().fg(Color::DarkGray)),
                    Span::raw(job.attempts.to_string()),
                ]),
                Line::from(vec![
                    Span::styled("Input: ", Style::default().fg(Color::DarkGray)),
                    Span::raw(job.input_key.as_deref().unwrap_or("-")),
                    Span::styled("   Result: ", Style::default().fg(Color::DarkGray)),
                    Span::raw(job.result_key.as_deref().unwrap_or("-")),
                ]),
                Line::from(vec![
                    Span::styled("Params: ", Style::default().fg(Color::DarkGray)),
                    Span::raw(job.params.to_string()),
                ]),
            ];
            if let Some(ref err) = job.error {
                l.push(Line::from(vec![
                    Span::styled("Error: ", Style::default().fg(Color::Red)),
                    Span::styled(err.as_str(), Style::default().fg(Color::Red)),
                ]));
            } else if job.status == JobStatus::Done {
                l.push(Line::from(Span::styled(
                    "Press Enter to open result viewer",
                    Style::default().fg(Color::Green),
                )));
            }
            l
        }
    };

    let detail = Paragraph::new(lines)
        .block(Block::default().borders(Borders::ALL).title(" Details "))
        .wrap(Wrap { trim: true });
    frame.render_widget(detail, area);
}

fn draw_submit(frame: &mut Frame, app: &App, area: Rect) {
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Min(10), Constraint::Length(5)])
        .split(area);

    let fields = app.submit.fields();
    let focused = app.submit.focused_field();
    let editing = app.mode == InputMode::Editing;

    let mut lines = Vec::new();
    lines.push(Line::from(Span::styled(
        "Use Up/Down to move, Left/Right to cycle presets, Enter to edit/browse, Ctrl+S to submit.",
        Style::default().fg(Color::DarkGray),
    )));
    lines.push(Line::from(""));

    for field in fields {
        let is_focus = field == focused;
        let marker = if is_focus { "▶ " } else { "  " };
        let label_style = if is_focus {
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(Color::Gray)
        };

        let line = match field {
            SubmitField::JobType => {
                let note = if app.submit.job_type == JobType::Transcribe {
                    ""
                } else {
                    "  (Phase 6 worker handler pending)"
                };
                Line::from(vec![
                    Span::styled(format!("{marker}Job Type : "), label_style),
                    Span::styled(
                        format!("< {} >", app.submit.job_type.as_str()),
                        Style::default().fg(Color::Yellow),
                    ),
                    Span::styled(note, Style::default().fg(Color::DarkGray)),
                ])
            }
            SubmitField::FilePath => {
                let val = if app.submit.file_path.is_empty() {
                    "<press Enter or f to browse>".to_string()
                } else {
                    app.submit.file_path.clone()
                };
                let cursor = if is_focus && editing { "_" } else { "" };
                Line::from(vec![
                    Span::styled(format!("{marker}Audio    : "), label_style),
                    Span::raw(format!("{val}{cursor}")),
                ])
            }
            SubmitField::Model => {
                let cursor = if is_focus && editing { "_" } else { "" };
                Line::from(vec![
                    Span::styled(format!("{marker}Model    : "), label_style),
                    Span::raw(format!("< {} >{cursor}", app.submit.model)),
                ])
            }
            SubmitField::Language => {
                let cursor = if is_focus && editing { "_" } else { "" };
                Line::from(vec![
                    Span::styled(format!("{marker}Language : "), label_style),
                    Span::raw(format!("< {} >{cursor}", app.submit.language)),
                ])
            }
            SubmitField::PromptOrText => {
                let label = if app.submit.job_type == JobType::Tts {
                    "Text     "
                } else {
                    "Prompt   "
                };
                let val = if app.submit.prompt.is_empty() && !(is_focus && editing) {
                    "<press Enter to type>".to_string()
                } else {
                    app.submit.prompt.clone()
                };
                let cursor = if is_focus && editing { "_" } else { "" };
                Line::from(vec![
                    Span::styled(format!("{marker}{label}: "), label_style),
                    Span::raw(format!("{val}{cursor}")),
                ])
            }
            SubmitField::SubmitButton => {
                let btn_style = if app.submitting {
                    Style::default().fg(Color::DarkGray)
                } else if is_focus {
                    Style::default()
                        .fg(Color::Black)
                        .bg(Color::Green)
                        .add_modifier(Modifier::BOLD)
                } else {
                    Style::default()
                        .fg(Color::Green)
                        .add_modifier(Modifier::BOLD)
                };
                Line::from(vec![
                    Span::raw(marker),
                    Span::styled(" [ Submit Job ] ", btn_style),
                ])
            }
        };
        lines.push(line);
        lines.push(Line::from(""));
    }

    let form = Paragraph::new(lines)
        .block(Block::default().borders(Borders::ALL).title(" Submit Job "))
        .wrap(Wrap { trim: false });
    frame.render_widget(form, chunks[0]);

    if let Some((ref name, sent, total)) = app.upload_progress {
        let ratio = if total == 0 {
            0.0
        } else {
            (sent as f64 / total as f64).clamp(0.0, 1.0)
        };
        let label = if total == 0 {
            format!("Uploading {name}...")
        } else {
            format!(
                "Uploading {name}: {} / {} ({:.0}%)",
                format_bytes(sent),
                format_bytes(total),
                ratio * 100.0
            )
        };
        let gauge = Gauge::default()
            .block(
                Block::default()
                    .borders(Borders::ALL)
                    .title(" Upload Progress "),
            )
            .gauge_style(Style::default().fg(Color::Cyan))
            .ratio(ratio)
            .label(label);
        frame.render_widget(gauge, chunks[1]);
    } else {
        let mode_hint = if editing {
            "EDIT MODE — type text, press Enter or Esc when done"
        } else {
            "Ready — press f or Ctrl+F to browse local audio files, e to edit text inline"
        };
        let box_w = Paragraph::new(mode_hint)
            .block(Block::default().borders(Borders::ALL).title(" Hint "));
        frame.render_widget(box_w, chunks[1]);
    }
}

fn draw_result(frame: &mut Frame, app: &App, area: Rect) {
    if app.downloading_result {
        let loading = Paragraph::new("Downloading result from API...")
            .block(Block::default().borders(Borders::ALL).title(" Result "));
        frame.render_widget(loading, area);
        return;
    }

    let Some(ref view) = app.result_view else {
        let empty = Paragraph::new(
            "No result loaded.\nSelect a completed job in Queue [1] and press Enter.",
        )
        .block(Block::default().borders(Borders::ALL).title(" Result "));
        frame.render_widget(empty, area);
        return;
    };

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(4), Constraint::Min(6)])
        .split(area);

    let saved = view
        .saved_path
        .as_ref()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| "not saved locally".into());

    let meta_line = match &view.content {
        ResultContent::Transcript(tr) => {
            let lang = tr.language.as_deref().unwrap_or("?");
            let dur = tr
                .duration
                .map(|d| format!("{d:.1}s"))
                .unwrap_or_else(|| "-".into());
            let view_mode = if view.show_segments {
                "segments"
            } else {
                "full text"
            };
            format!(
                "Job {} · lang={lang} · duration={dur} · view={view_mode} (press t to toggle)\n\
                 Saved copy: {saved}",
                short_id(view.job.id)
            )
        }
        ResultContent::Text(_) => format!("Job {}\nSaved copy: {saved}", short_id(view.job.id)),
        ResultContent::Binary {
            content_type,
            bytes,
            filename,
        } => format!(
            "Job {} · {filename} ({content_type}, {})\nSaved copy: {saved}",
            short_id(view.job.id),
            format_bytes(*bytes as u64)
        ),
    };

    let header = Paragraph::new(meta_line)
        .block(Block::default().borders(Borders::ALL).title(" Result Info "))
        .wrap(Wrap { trim: true });
    frame.render_widget(header, chunks[0]);

    let body: Text = match &view.content {
        ResultContent::Transcript(tr) => {
            if view.show_segments && !tr.segments.is_empty() {
                let lines: Vec<Line> = tr
                    .segments
                    .iter()
                    .map(|seg| {
                        Line::from(vec![
                            Span::styled(
                                format!(
                                    "[{} -> {}] ",
                                    format_timestamp(seg.start),
                                    format_timestamp(seg.end)
                                ),
                                Style::default().fg(Color::Cyan),
                            ),
                            Span::raw(seg.text.clone()),
                        ])
                    })
                    .collect();
                Text::from(lines)
            } else {
                Text::from(tr.text.clone())
            }
        }
        ResultContent::Text(s) => Text::from(s.clone()),
        ResultContent::Binary {
            content_type,
            bytes,
            filename,
        } => Text::from(format!(
            "Binary file downloaded: {filename}\nContent-Type: {content_type}\nSize: {}\n\n\
             Inline image previews & audio playback arrive in Phase 7.",
            format_bytes(*bytes as u64)
        )),
    };

    let content_widget = Paragraph::new(body)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title(" Output (j/k scroll, t toggle view, s re-download) "),
        )
        .wrap(Wrap { trim: false })
        .scroll((view.scroll, 0));
    frame.render_widget(content_widget, chunks[1]);
}

fn draw_system(frame: &mut Frame, app: &App, area: Rect) {
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(6), Constraint::Min(6)])
        .split(area);

    let [queued, running, done, failed, cancelled] = app.status_counts();
    let api_status = if app.api_connected {
        Span::styled("connected", Style::default().fg(Color::Green))
    } else {
        Span::styled(
            app.api_error.as_deref().unwrap_or("disconnected"),
            Style::default().fg(Color::Red),
        )
    };
    let last_poll = app
        .last_refresh
        .map(|t| format!("{}s ago", t.elapsed().as_secs()))
        .unwrap_or_else(|| "never".into());

    let api_lines = vec![
        Line::from(vec![
            Span::styled("API URL    : ", Style::default().fg(Color::DarkGray)),
            Span::raw(&app.api_url),
            Span::raw("   ("),
            api_status,
            Span::raw(format!(", polled {last_poll})")),
        ]),
        Line::from(vec![
            Span::styled("Results Dir: ", Style::default().fg(Color::DarkGray)),
            Span::raw(app.results_dir.display().to_string()),
        ]),
        Line::from(vec![
            Span::styled("Job Counts : ", Style::default().fg(Color::DarkGray)),
            Span::raw(format!(
                "queued={queued}  running={running}  done={done}  failed={failed}  cancelled={cancelled}"
            )),
        ]),
    ];
    let api_box = Paragraph::new(api_lines)
        .block(Block::default().borders(Borders::ALL).title(" Cluster & API "))
        .wrap(Wrap { trim: true });
    frame.render_widget(api_box, chunks[0]);

    let Some(ref workers_resp) = app.workers else {
        let waiting = Paragraph::new("Waiting for worker status...")
            .block(Block::default().borders(Borders::ALL).title(" Workers "));
        frame.render_widget(waiting, chunks[1]);
        return;
    };

    if !workers_resp.online || workers_resp.workers.is_empty() {
        let offline = Paragraph::new(
            "No online workers detected.\nStart the worker on your PC with `make worker-up`.",
        )
        .style(Style::default().fg(Color::Yellow))
        .block(Block::default().borders(Borders::ALL).title(" Workers "));
        frame.render_widget(offline, chunks[1]);
        return;
    }

    let w = &workers_resp.workers[0];
    let inner = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(5),
            Constraint::Length(3),
            Constraint::Length(3),
            Constraint::Min(0),
        ])
        .split(chunks[1]);

    let mount_str = match w.data_mount_ok {
        Some(true) => "OK",
        Some(false) => "MISSING (check /mnt/nas/gpuq)",
        None => "unknown",
    };
    let hb_age = w
        .ts
        .map(|ts| {
            let now_s = Utc::now().timestamp();
            format!("{}s ago", (now_s - ts).max(0))
        })
        .unwrap_or_else(|| "-".into());
    let types = if w.job_types.is_empty() {
        "-".into()
    } else {
        w.job_types.join(", ")
    };

    let info = Paragraph::new(vec![
        Line::from(format!(
            "Worker: {}   Loaded model: {}   Heartbeat: {hb_age}",
            w.name,
            w.loaded_model.as_deref().unwrap_or("none")
        )),
        Line::from(format!(
            "GPU: {}   Job types: {types}   NAS mount: {mount_str}",
            w.gpu.as_deref().unwrap_or("unknown")
        )),
    ])
    .block(
        Block::default()
            .borders(Borders::ALL)
            .title(format!(" Workers ({}) ", workers_resp.workers.len())),
    );
    frame.render_widget(info, inner[0]);

    let (vram_ratio, vram_label) = match (w.vram_used_mb, w.vram_total_mb) {
        (Some(used), Some(total)) if total > 0 => (
            (used as f64 / total as f64).clamp(0.0, 1.0),
            format!("{used} / {total} MiB"),
        ),
        _ => (0.0, "VRAM telemetry unavailable".into()),
    };
    let vram_gauge = Gauge::default()
        .block(Block::default().borders(Borders::ALL).title(" VRAM "))
        .gauge_style(Style::default().fg(Color::Magenta))
        .ratio(vram_ratio)
        .label(vram_label);
    frame.render_widget(vram_gauge, inner[1]);

    let (util_ratio, util_label) = match w.gpu_util {
        Some(u) => ((u as f64 / 100.0).clamp(0.0, 1.0), format!("{u}%")),
        None => (0.0, "GPU util unavailable".into()),
    };
    let util_gauge = Gauge::default()
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title(" GPU Utilization "),
        )
        .gauge_style(Style::default().fg(Color::Cyan))
        .ratio(util_ratio)
        .label(util_label);
    frame.render_widget(util_gauge, inner[2]);
}

fn draw_footer(frame: &mut Frame, app: &App, area: Rect) {
    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(1), Constraint::Length(1)])
        .split(area);

    let msg_line = if let Some(ref banner) = app.banner {
        let color = match banner.kind {
            StatusKind::Info => Color::Cyan,
            StatusKind::Success => Color::Green,
            StatusKind::Error => Color::Red,
        };
        Line::from(Span::styled(&banner.text, Style::default().fg(color)))
    } else if let Some(ref err) = app.api_error {
        Line::from(Span::styled(
            format!("API error: {err}"),
            Style::default().fg(Color::Red),
        ))
    } else {
        Line::from(Span::styled(
            "Ready",
            Style::default().fg(Color::DarkGray),
        ))
    };
    frame.render_widget(Paragraph::new(msg_line), rows[0]);

    let hints = match app.mode {
        InputMode::Editing => "Type value · Enter/Esc finish editing",
        InputMode::FilePicker => "j/k move · Enter select/open · Backspace parent · a toggle audio filter · Esc close",
        InputMode::Help => "Esc / ? close help",
        InputMode::Normal => match app.tab {
            Tab::Queue => "1-4/Tab screens · j/k move · Enter view result · n new job · r refresh · ? help · q quit",
            Tab::Submit => "1-4/Tab screens · Up/Down field · Left/Right preset · f browse file · e edit · Ctrl+S submit · q quit",
            Tab::Result => "1-4/Tab screens · j/k/PgUp/PgDn scroll · t toggle segments · s re-download · ? help · q quit",
            Tab::System => "1-4/Tab screens · r refresh · ? help · q quit",
        },
    };
    frame.render_widget(
        Paragraph::new(hints).style(Style::default().fg(Color::DarkGray)),
        rows[1],
    );
}

fn draw_file_picker(frame: &mut Frame, app: &App) {
    let Some(ref picker) = app.picker else {
        return;
    };
    let area = centered_rect(76, 76, frame.area());
    frame.render_widget(Clear, area);

    let filter_label = if picker.audio_only {
        "audio/media only"
    } else {
        "all files"
    };
    let title = format!(
        " Pick Input File ({filter_label}) — {} ",
        picker.current_dir.display()
    );

    let items: Vec<ListItem> = picker
        .entries
        .iter()
        .enumerate()
        .map(|(i, e)| {
            let prefix = if e.is_dir { "[DIR] " } else { "      " };
            let size = e
                .size_bytes
                .map(|b| format!(" ({})", format_bytes(b)))
                .unwrap_or_default();
            let style = if i == picker.selected {
                Style::default()
                    .bg(Color::DarkGray)
                    .fg(Color::White)
                    .add_modifier(Modifier::BOLD)
            } else if e.is_dir {
                Style::default().fg(Color::Cyan)
            } else {
                Style::default()
            };
            ListItem::new(format!("{prefix}{}{size}", e.name)).style(style)
        })
        .collect();

    let list = List::new(items).block(Block::default().borders(Borders::ALL).title(title));
    frame.render_widget(list, area);
}

fn draw_help_modal(frame: &mut Frame) {
    let area = centered_rect(64, 60, frame.area());
    frame.render_widget(Clear, area);
    let help_text = "\
Global:
  1-4 / Tab / Shift-Tab   Switch tabs (Queue, Submit, Result, System)
  r                       Force refresh jobs & worker status
  ?                       Toggle this help overlay
  q / Ctrl+C              Quit

Queue Tab:
  j/k or Up/Down          Select job
  g / G                   Jump to top / bottom
  Enter                   Open completed job in Result Viewer
  n                       Jump to Submit tab

Submit Tab:
  Up/Down                 Move between form fields
  Left/Right              Cycle Job Type / Model / Language presets
  f or Ctrl+F             Open local File Picker
  e or Enter              Edit active text field
  Ctrl+S                  Upload file and submit job

Result Tab:
  j/k, PgUp/PgDn, g       Scroll output
  t                       Toggle timestamped segments vs full text
  s                       Re-download and save local copy";

    let modal = Paragraph::new(help_text)
        .block(Block::default().borders(Borders::ALL).title(" Help "))
        .wrap(Wrap { trim: false });
    frame.render_widget(modal, area);
}

fn centered_rect(pct_x: u16, pct_y: u16, r: Rect) -> Rect {
    let vert = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Percentage((100 - pct_y) / 2),
            Constraint::Percentage(pct_y),
            Constraint::Percentage((100 - pct_y) / 2),
        ])
        .split(r);
    Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Percentage((100 - pct_x) / 2),
            Constraint::Percentage(pct_x),
            Constraint::Percentage((100 - pct_x) / 2),
        ])
        .split(vert[1])[1]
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

fn status_style(status: JobStatus) -> Style {
    match status {
        JobStatus::Queued => Style::default().fg(Color::Yellow),
        JobStatus::Running => Style::default().fg(Color::Cyan),
        JobStatus::Done => Style::default().fg(Color::Green),
        JobStatus::Failed => Style::default().fg(Color::Red),
        JobStatus::Cancelled => Style::default().fg(Color::DarkGray),
    }
}

fn progress_bar(progress: f32, width: usize) -> String {
    let clamped = progress.clamp(0.0, 1.0);
    let filled = (clamped * width as f32).round() as usize;
    let empty = width.saturating_sub(filled);
    format!("{}{}", "█".repeat(filled), "░".repeat(empty))
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use gpuq_types::{TranscriptResult, TranscriptSegment, WorkerInfo, WorkersResponse};
    use ratatui::{backend::TestBackend, Terminal};
    use serde_json::json;

    use super::*;
    use crate::app::ResultView;

    #[test]
    fn renders_all_tabs_and_overlays_without_panicking() {
        let backend = TestBackend::new(100, 30);
        let mut terminal = Terminal::new(backend).unwrap();

        let mut app = App::new("https://gpuq.zahaan.online".into(), PathBuf::from("/tmp/out"));
        let mut job = Job::new(
            JobType::Transcribe,
            json!({"model": "large-v3-turbo", "language": "auto"}),
            Some("inputs/a.wav".into()),
        );
        job.status = JobStatus::Done;
        job.progress = 1.0;
        job.result_key = Some(format!("outputs/{}.json", job.id));
        app.jobs = vec![job.clone()];
        app.selected_job_id = Some(job.id);
        app.api_connected = true;
        app.workers = Some(WorkersResponse {
            online: true,
            workers: vec![WorkerInfo {
                name: "main-pc".into(),
                loaded_model: Some("transcribe".into()),
                data_mount_ok: Some(true),
                ts: Some(Utc::now().timestamp()),
                job_types: vec!["transcribe".into()],
                gpu: Some("NVIDIA GeForce RTX 4070 Ti".into()),
                vram_used_mb: Some(2500),
                vram_total_mb: Some(12282),
                gpu_util: Some(40),
            }],
        });
        app.result_view = Some(ResultView {
            job,
            content: ResultContent::Transcript(TranscriptResult {
                language: Some("en".into()),
                duration: Some(4.2),
                text: "hello world".into(),
                segments: vec![TranscriptSegment {
                    start: 0.0,
                    end: 4.2,
                    text: "hello world".into(),
                }],
            }),
            saved_path: Some(PathBuf::from("/tmp/out/a.json")),
            show_segments: true,
            scroll: 0,
        });

        for tab in Tab::ALL {
            app.tab = tab;
            terminal.draw(|f| draw(f, &app)).unwrap();
        }
        app.mode = InputMode::Help;
        terminal.draw(|f| draw(f, &app)).unwrap();
    }
}
