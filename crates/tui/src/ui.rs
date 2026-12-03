use chrono::Utc;
use gpuq_types::{Job, JobStatus, JobType};
use ratatui::{
    layout::{Constraint, Direction, Layout, Rect},
    style::{Color, Modifier, Style},
    symbols,
    text::{Line, Span, Text},
    widgets::{
        Axis, Block, BorderType, Borders, Cell, Chart, Clear, Dataset, Gauge, GraphType, List,
        ListItem, Paragraph, Row, Table, TableState, Wrap,
    },
    Frame,
};
use ratatui_image::StatefulImage;

use crate::{
    app::{
        clamp_cursor, estimate_job_eta, format_bytes, format_duration_short, format_relative_time,
        format_timestamp, short_id, App, ConfirmAction, InputMode, InspectorTab, QueueFocus,
        ResultContent, StatusKind, SubmitField, Tab,
    },
    theme::{Theme, ThemePreset},
};

fn panel(title: impl Into<String>, bg: Color, border: Color, title_fg: Color) -> Block<'static> {
    Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(border))
        .style(Style::default().bg(bg))
        .title(Span::styled(
            title.into(),
            Style::default().fg(title_fg).add_modifier(Modifier::BOLD),
        ))
}

pub fn draw(frame: &mut Frame, app: &mut App) {
    let t = app.theme_preset.palette();
    // Paint the entire frame in `t.base` so layered `mantle` / `surface0` cards have visual depth.
    frame.render_widget(
        Block::default().style(Style::default().bg(t.base).fg(t.text)),
        frame.area(),
    );

    let root = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3),
            Constraint::Min(10),
            Constraint::Length(2),
        ])
        .split(frame.area());

    draw_top_bar(frame, app, &t, root[0]);
    match app.tab {
        Tab::Queue => draw_queue(frame, app, &t, root[1]),
        Tab::Submit => draw_submit(frame, app, &t, root[1]),
        Tab::Result => draw_result(frame, app, &t, root[1]),
        Tab::System => draw_system(frame, app, &t, root[1]),
    }
    draw_footer(frame, app, &t, root[2]);

    match app.mode {
        InputMode::ThemePicker => draw_theme_picker(frame, app, &t),
        InputMode::FilePicker => draw_file_picker(frame, app, &t),
        InputMode::Help => draw_help_modal(frame, &t),
        InputMode::Confirm(action) => draw_confirm_modal(frame, app, &t, action),
        InputMode::Normal | InputMode::Editing | InputMode::Search => {}
    }
}

fn draw_top_bar(frame: &mut Frame, app: &App, t: &Theme, area: Rect) {
    let outer = Block::default()
        .borders(Borders::BOTTOM)
        .border_style(Style::default().fg(t.surface1))
        .style(Style::default().bg(t.crust));
    let inner = outer.inner(area);
    frame.render_widget(outer, area);

    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Min(42), Constraint::Length(56)])
        .split(inner);

    let mut left_spans = vec![
        Span::styled(
            " ◆ gpuq ",
            Style::default()
                .bg(t.accent)
                .fg(t.crust)
                .add_modifier(Modifier::BOLD),
        ),
        Span::raw(" "),
    ];
    for tab in Tab::ALL {
        let active = tab == app.tab;
        let style = if active {
            Style::default()
                .bg(t.surface1)
                .fg(t.accent)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().bg(t.mantle).fg(t.subtext)
        };
        left_spans.push(Span::styled(tab.title(), style));
        left_spans.push(Span::raw(" "));
    }
    if !app.active_sse_watches.is_empty() {
        left_spans.push(Span::styled(
            format!(" ⚡ SSE:{} ", app.active_sse_watches.len()),
            Style::default()
                .bg(t.surface0)
                .fg(t.sapphire)
                .add_modifier(Modifier::BOLD),
        ));
    }
    frame.render_widget(
        Paragraph::new(Line::from(left_spans)).style(Style::default().bg(t.crust)),
        cols[0],
    );

    let mut right_spans = vec![
        Span::styled(
            format!(" {} ", app.theme_preset.label()),
            Style::default().bg(t.mantle).fg(t.muted),
        ),
        Span::raw(" "),
    ];
    match (&app.api_connected, &app.workers) {
        (false, _) => right_spans.push(Span::styled(
            " ● API offline ",
            Style::default()
                .bg(t.surface0)
                .fg(t.red)
                .add_modifier(Modifier::BOLD),
        )),
        (true, Some(w)) if !w.online || w.workers.is_empty() => right_spans.push(Span::styled(
            " ○ Worker offline ",
            Style::default()
                .bg(t.surface0)
                .fg(t.yellow)
                .add_modifier(Modifier::BOLD),
        )),
        (true, Some(w)) => {
            let first = &w.workers[0];
            if first.data_mount_ok == Some(false) {
                right_spans.push(Span::styled(
                    " ! NAS unmounted ",
                    Style::default()
                        .bg(t.red)
                        .fg(t.crust)
                        .add_modifier(Modifier::BOLD),
                ));
            } else {
                let gpu = first.gpu.as_deref().unwrap_or(&first.name);
                let short_gpu = gpu.strip_prefix("NVIDIA GeForce ").unwrap_or(gpu);
                let vram = match (first.vram_used_mb, first.vram_total_mb) {
                    (Some(u), Some(tot)) => {
                        format!(" {:.1}/{:.1}G", u as f64 / 1024.0, tot as f64 / 1024.0)
                    }
                    _ => String::new(),
                };
                let util = first.gpu_util.map(|u| format!(" {u}%")).unwrap_or_default();
                right_spans.push(Span::styled(
                    format!(" ● {short_gpu}{vram}{util} "),
                    Style::default()
                        .bg(t.surface0)
                        .fg(t.green)
                        .add_modifier(Modifier::BOLD),
                ));
            }
        }
        (true, None) => right_spans.push(Span::styled(
            " ○ Connecting... ",
            Style::default().bg(t.surface0).fg(t.subtext),
        )),
    }
    if let Some(ref w) = app.workers {
        if w.dead_letter_count > 0 {
            right_spans.push(Span::raw(" "));
            right_spans.push(Span::styled(
                format!(" ⚠ DLQ:{} ", w.dead_letter_count),
                Style::default()
                    .bg(t.red)
                    .fg(t.crust)
                    .add_modifier(Modifier::BOLD),
            ));
        }
    }

    frame.render_widget(
        Paragraph::new(Line::from(right_spans))
            .alignment(ratatui::layout::Alignment::Right)
            .style(Style::default().bg(t.crust)),
        cols[1],
    );
}

fn draw_queue(frame: &mut Frame, app: &App, t: &Theme, area: Rect) {
    let outer = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(3), Constraint::Min(8)])
        .split(area);

    draw_queue_toolbar(frame, app, t, outer[0]);

    if outer[1].width >= 104 {
        let split = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Percentage(47), Constraint::Percentage(53)])
            .split(outer[1]);
        draw_job_table(frame, app, t, split[0]);
        draw_inspector_pane(frame, app, t, split[1]);
    } else {
        let split = Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Percentage(52), Constraint::Percentage(48)])
            .split(outer[1]);
        draw_job_table(frame, app, t, split[0]);
        draw_inspector_pane(frame, app, t, split[1]);
    }
}

fn render_editable_spans(
    text: &str,
    cursor: usize,
    editing: bool,
    base_style: Style,
    t: &Theme,
    pad_edges: bool,
) -> Vec<Span<'static>> {
    let lead = if pad_edges { " " } else { "" };
    if !editing {
        return vec![Span::styled(format!("{lead}{text}{lead}"), base_style)];
    }
    let pos = clamp_cursor(text, cursor);
    let before = &text[..pos];
    let rest = &text[pos..];
    let cursor_style = Style::default()
        .bg(t.accent)
        .fg(t.crust)
        .add_modifier(Modifier::BOLD);
    if let Some(ch) = rest.chars().next() {
        let after = &rest[ch.len_utf8()..];
        vec![
            Span::styled(format!("{lead}{before}"), base_style),
            Span::styled(ch.to_string(), cursor_style),
            Span::styled(format!("{after}{lead}"), base_style),
        ]
    } else {
        let mut end_style = Style::default().fg(t.accent);
        if let Some(bg) = base_style.bg {
            end_style = end_style.bg(bg);
        }
        vec![
            Span::styled(format!("{lead}{before}"), base_style),
            Span::styled("█", end_style),
            Span::styled(lead.to_string(), base_style),
        ]
    }
}

fn draw_queue_toolbar(frame: &mut Frame, app: &App, t: &Theme, area: Rect) {
    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Min(30), Constraint::Length(56)])
        .split(area);

    let searching = app.mode == InputMode::Search;
    let search_border = if searching { t.accent } else { t.surface1 };
    let search_line = if searching {
        let mut spans = vec![Span::styled(
            " / ",
            Style::default().fg(t.accent).add_modifier(Modifier::BOLD),
        )];
        spans.extend(render_editable_spans(
            &app.search_query,
            app.edit_cursor,
            true,
            Style::default().fg(t.text),
            t,
            false,
        ));
        Line::from(spans)
    } else if !app.search_query.is_empty() {
        Line::from(vec![
            Span::styled(" / ", Style::default().fg(t.accent)),
            Span::styled(&app.search_query, Style::default().fg(t.text)),
            Span::styled("  (Esc clear)", Style::default().fg(t.muted)),
        ])
    } else {
        Line::from(vec![
            Span::styled(" / ", Style::default().fg(t.accent)),
            Span::styled(
                "Search ID, prompt, model, or @image @tts @music @transcribe",
                Style::default().fg(t.muted),
            ),
        ])
    };
    frame.render_widget(
        Paragraph::new(search_line).block(panel(" Search ", t.mantle, search_border, t.subtext)),
        cols[0],
    );

    let [queued, running, done, failed, cancelled] = app.status_counts();
    let strip = Line::from(vec![
        Span::styled(
            format!(" [f] {} ", app.queue_filter.label()),
            Style::default()
                .bg(t.surface1)
                .fg(t.accent)
                .add_modifier(Modifier::BOLD),
        ),
        Span::raw(" "),
        Span::styled(format!("⏳ {queued} "), Style::default().fg(t.yellow)),
        Span::styled(format!("▶ {running} "), Style::default().fg(t.sapphire)),
        Span::styled(format!("✓ {done} "), Style::default().fg(t.green)),
        Span::styled(format!("✗ {failed} "), Style::default().fg(t.red)),
        Span::styled(format!("⊘ {cancelled}"), Style::default().fg(t.muted)),
    ]);
    frame.render_widget(
        Paragraph::new(strip).block(panel(" Queue Status ", t.mantle, t.surface1, t.subtext)),
        cols[1],
    );
}

fn draw_job_table(frame: &mut Frame, app: &App, t: &Theme, area: Rect) {
    let filtered = app.filtered_jobs();
    let now = Utc::now();
    let focused = app.queue_focus == QueueFocus::List;
    let border = if focused { t.accent } else { t.surface1 };
    let title_fg = if focused { t.accent } else { t.subtext };

    let rows: Vec<Row> = filtered
        .iter()
        .map(|job| {
            let model = job
                .params
                .get("model")
                .and_then(|v| v.as_str())
                .unwrap_or("-");
            let pct = (job.progress.clamp(0.0, 1.0) * 100.0).round() as u32;
            let bar = smooth_progress_bar(job.progress, 8);
            let timing = job_timing_label(job, now);
            let summary = job_brief(job, model);

            Row::new([
                Cell::from(short_id(job.id)).style(Style::default().fg(t.muted)),
                Cell::from(job.job_type.as_str()).style(type_style(job.job_type, t)),
                Cell::from(status_label(job.status)).style(status_style(job.status, t)),
                Cell::from(format!("{bar} {pct:>3}%")).style(progress_style(job.status, t)),
                Cell::from(summary).style(Style::default().fg(t.text)),
                Cell::from(timing).style(Style::default().fg(t.subtext)),
            ])
        })
        .collect();

    let table = Table::new(
        rows,
        [
            Constraint::Length(9),
            Constraint::Length(11),
            Constraint::Length(12),
            Constraint::Length(14),
            Constraint::Min(12),
            Constraint::Length(8),
        ],
    )
    .header(
        Row::new(["ID", "Type", "Status", "Progress", "Model / Prompt", "Time"])
            .style(
                Style::default()
                    .bg(t.surface0)
                    .fg(t.yellow)
                    .add_modifier(Modifier::BOLD),
            )
            .bottom_margin(0),
    )
    .block(panel(
        format!(" Jobs ({}/{}) [h] ", filtered.len(), app.jobs.len()),
        t.mantle,
        border,
        title_fg,
    ))
    .row_highlight_style(
        Style::default()
            .bg(t.surface1)
            .fg(t.text)
            .add_modifier(Modifier::BOLD),
    )
    .highlight_symbol("▌");

    let mut state = TableState::default();
    state.select(app.selected_filtered_index());
    frame.render_stateful_widget(table, area, &mut state);
}

fn draw_inspector_pane(frame: &mut Frame, app: &App, t: &Theme, area: Rect) {
    let focused = app.queue_focus == QueueFocus::Inspector;
    let border = if focused { t.accent } else { t.surface1 };
    let title_fg = if focused { t.accent } else { t.subtext };

    let outer = panel(" Inspector [l] ", t.mantle, border, title_fg);
    let inner = outer.inner(area);
    frame.render_widget(outer, area);

    let Some(job) = app.selected_job() else {
        frame.render_widget(
            Paragraph::new("Select a job on the left or press [2] to submit a new job.")
                .style(Style::default().fg(t.muted).bg(t.mantle)),
            inner,
        );
        return;
    };

    let sections = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(4),
            Constraint::Length(1),
            Constraint::Min(4),
        ])
        .split(inner);

    // 1. Fixed Inspector Header (`surface0` card)
    let now = Utc::now();
    let eta = estimate_job_eta(job, now).unwrap_or_else(|| "-".into());
    let (badge_bg, badge_fg) = status_pill_colors(job.status, t);
    let header_lines = vec![
        Line::from(vec![
            Span::styled(
                format!(" {} ", status_label(job.status).to_uppercase()),
                Style::default()
                    .bg(badge_bg)
                    .fg(badge_fg)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::raw(" "),
            Span::styled(
                format!(" {} ", job.job_type.as_str()),
                Style::default()
                    .bg(t.surface1)
                    .fg(type_color(job.job_type, t))
                    .add_modifier(Modifier::BOLD),
            ),
            Span::raw("  "),
            Span::styled(job.id.to_string(), Style::default().fg(t.subtext)),
        ]),
        Line::from(vec![
            Span::styled(" Progress: ", Style::default().fg(t.muted)),
            Span::styled(
                format!("{:.0}%", job.progress.clamp(0.0, 1.0) * 100.0),
                Style::default().fg(t.text).add_modifier(Modifier::BOLD),
            ),
            Span::styled("   ETA: ", Style::default().fg(t.muted)),
            Span::styled(eta, Style::default().fg(t.sapphire)),
            Span::styled("   Attempts: ", Style::default().fg(t.muted)),
            Span::styled(job.attempts.to_string(), Style::default().fg(t.text)),
        ]),
        Line::from(vec![
            Span::styled(" Actions: ", Style::default().fg(t.muted)),
            Span::styled(detail_hint(job.status), detail_hint_style(job.status, t)),
        ]),
    ];
    frame.render_widget(
        Paragraph::new(header_lines).style(Style::default().bg(t.surface0)),
        sections[0],
    );

    // 2. Inspector Sub-Tabs (`Summary | Params JSON`)
    let sum_style = if app.inspector_tab == InspectorTab::Summary {
        Style::default()
            .bg(t.accent)
            .fg(t.crust)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().bg(t.surface0).fg(t.subtext)
    };
    let param_style = if app.inspector_tab == InspectorTab::Params {
        Style::default()
            .bg(t.accent)
            .fg(t.crust)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().bg(t.surface0).fg(t.subtext)
    };
    let sub_tabs = Line::from(vec![
        Span::styled(" Summary ", sum_style),
        Span::raw(" "),
        Span::styled(" Params JSON ", param_style),
        Span::styled("   ([ / ] switch)", Style::default().fg(t.muted)),
    ]);
    frame.render_widget(
        Paragraph::new(sub_tabs).style(Style::default().bg(t.mantle)),
        sections[1],
    );

    // 3. Scrollable Inspector Body
    let body_lines: Vec<Line> = match app.inspector_tab {
        InspectorTab::Summary => build_inspector_summary(job, t, now),
        InspectorTab::Params => build_colored_json_lines(&job.params, t),
    };
    frame.render_widget(
        Paragraph::new(body_lines)
            .style(Style::default().bg(t.mantle).fg(t.text))
            .wrap(Wrap { trim: false })
            .scroll((app.inspector_scroll, 0)),
        sections[2],
    );
}

fn build_inspector_summary<'a>(
    job: &'a Job,
    t: &Theme,
    now: chrono::DateTime<Utc>,
) -> Vec<Line<'a>> {
    let mut lines = Vec::new();
    lines.push(Line::from(""));
    if let Some(model) = job.params.get("model").and_then(|v| v.as_str()) {
        lines.push(kv_line("Model", model.to_string(), t.accent_alt, t));
    }
    if let Some(prompt) = job
        .params
        .get("prompt")
        .or_else(|| job.params.get("text"))
        .and_then(|v| v.as_str())
    {
        lines.push(kv_line(
            if job.job_type == JobType::Tts {
                "Text"
            } else {
                "Prompt"
            },
            prompt.to_string(),
            t.text,
            t,
        ));
    }
    lines.push(kv_line(
        "Created",
        format!(
            "{} ({})",
            job.created_at.format("%H:%M:%S UTC"),
            format_relative_time(job.created_at, now)
        ),
        t.subtext,
        t,
    ));
    if let Some(st) = job.started_at {
        lines.push(kv_line(
            "Started",
            st.format("%H:%M:%S UTC").to_string(),
            t.subtext,
            t,
        ));
    }
    if let Some(fin) = job.finished_at {
        lines.push(kv_line(
            "Finished",
            fin.format("%H:%M:%S UTC").to_string(),
            t.subtext,
            t,
        ));
    }
    lines.push(kv_line(
        "Input Key",
        job.input_key.as_deref().unwrap_or("-").to_string(),
        t.subtext,
        t,
    ));
    lines.push(kv_line(
        "Result Key",
        job.result_key.as_deref().unwrap_or("-").to_string(),
        if job.result_key.is_some() {
            t.green
        } else {
            t.muted
        },
        t,
    ));
    if let Some(ref err) = job.error {
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            " Error ",
            Style::default()
                .bg(t.red)
                .fg(t.crust)
                .add_modifier(Modifier::BOLD),
        )));
        lines.push(Line::from(Span::styled(
            err.as_str(),
            Style::default().fg(t.red),
        )));
    }
    lines
}

fn kv_line<'a>(label: &'a str, val: String, val_color: Color, t: &Theme) -> Line<'a> {
    Line::from(vec![
        Span::styled(format!(" {label:<11}: "), Style::default().fg(t.muted)),
        Span::styled(val, Style::default().fg(val_color)),
    ])
}

fn build_colored_json_lines(val: &serde_json::Value, t: &Theme) -> Vec<Line<'static>> {
    let pretty = serde_json::to_string_pretty(val).unwrap_or_else(|_| val.to_string());
    pretty
        .lines()
        .map(|line| {
            if let Some((k, rest)) = line.split_once("\": ") {
                let indent_and_key = format!("{k}\"");
                let val_color = if rest.trim_start().starts_with('"') {
                    t.green
                } else if rest.trim_start().starts_with('{') || rest.trim_start().starts_with('[') {
                    t.text
                } else {
                    t.peach
                };
                Line::from(vec![
                    Span::styled(indent_and_key, Style::default().fg(t.sapphire)),
                    Span::styled(": ", Style::default().fg(t.muted)),
                    Span::styled(rest.to_string(), Style::default().fg(val_color)),
                ])
            } else {
                Line::from(Span::styled(line.to_string(), Style::default().fg(t.text)))
            }
        })
        .collect()
}

fn draw_submit(frame: &mut Frame, app: &App, t: &Theme, area: Rect) {
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Min(10), Constraint::Length(4)])
        .split(area);

    let (form_area, tips_area) = if chunks[0].width >= 98 {
        let cols = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Percentage(62), Constraint::Percentage(38)])
            .split(chunks[0]);
        (cols[0], Some(cols[1]))
    } else {
        (chunks[0], None)
    };

    let fields = app.submit.fields();
    let focused = app.submit.focused_field();
    let editing = app.mode == InputMode::Editing;

    let mut lines = Vec::new();
    lines.push(Line::from(Span::styled(
        "Up/Down field · Left/Right presets · Enter/e edit · f browse · Ctrl+S submit",
        Style::default().fg(t.muted),
    )));
    lines.push(Line::from(""));

    for field in fields {
        let is_focus = field == focused;
        let marker = if is_focus {
            Span::styled(
                "▌ ",
                Style::default().fg(t.accent).add_modifier(Modifier::BOLD),
            )
        } else {
            Span::raw("  ")
        };
        let label_style = if is_focus {
            Style::default().fg(t.accent).add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(t.subtext)
        };
        let val_bg = if is_focus { t.surface1 } else { t.surface0 };

        let line = match field {
            SubmitField::JobType => {
                let mut type_spans = vec![marker, Span::styled("Job Type : ", label_style)];
                for kind in JobType::ALL {
                    let s = if kind == app.submit.job_type {
                        Style::default()
                            .fg(t.crust)
                            .bg(type_color(kind, t))
                            .add_modifier(Modifier::BOLD)
                    } else {
                        Style::default().bg(t.surface0).fg(t.muted)
                    };
                    type_spans.push(Span::styled(format!(" {} ", kind.as_str()), s));
                    type_spans.push(Span::raw(" "));
                }
                Line::from(type_spans)
            }
            SubmitField::FilePath => {
                let mut spans = vec![marker, Span::styled("Audio    : ", label_style)];
                if app.submit.file_path.is_empty() && !(is_focus && editing) {
                    spans.push(Span::styled(
                        " <press Enter or f to browse> ",
                        Style::default().bg(val_bg).fg(t.text),
                    ));
                } else {
                    spans.extend(render_editable_spans(
                        &app.submit.file_path,
                        app.edit_cursor,
                        is_focus && editing,
                        Style::default().bg(val_bg).fg(t.text),
                        t,
                        true,
                    ));
                }
                Line::from(spans)
            }
            SubmitField::Model => {
                let cursor = if is_focus && editing { "█" } else { "" };
                Line::from(vec![
                    marker,
                    Span::styled("Model    : ", label_style),
                    Span::styled(
                        format!(" ◀ {} ▶{cursor} ", app.submit.model),
                        Style::default().bg(val_bg).fg(t.sapphire),
                    ),
                ])
            }
            SubmitField::Language => {
                let cursor = if is_focus && editing { "█" } else { "" };
                Line::from(vec![
                    marker,
                    Span::styled("Language : ", label_style),
                    Span::styled(
                        format!(" ◀ {} ▶{cursor} ", app.submit.language),
                        Style::default().bg(val_bg).fg(t.text),
                    ),
                ])
            }
            SubmitField::PromptOrText => {
                let label = if app.submit.job_type == JobType::Tts {
                    "Text     : "
                } else {
                    "Prompt   : "
                };
                let mut spans = vec![marker, Span::styled(label, label_style)];
                if app.submit.prompt.is_empty() && !(is_focus && editing) {
                    spans.push(Span::styled(
                        " <press Enter to type> ",
                        Style::default().bg(val_bg).fg(t.muted),
                    ));
                } else {
                    spans.extend(render_editable_spans(
                        &app.submit.prompt,
                        app.edit_cursor,
                        is_focus && editing,
                        Style::default().bg(val_bg).fg(t.text),
                        t,
                        true,
                    ));
                }
                Line::from(spans)
            }
            SubmitField::Steps => {
                let mut spans = vec![marker, Span::styled("Steps    : ", label_style)];
                spans.extend(render_editable_spans(
                    &app.submit.steps,
                    app.edit_cursor,
                    is_focus && editing,
                    Style::default().bg(val_bg).fg(t.peach),
                    t,
                    true,
                ));
                Line::from(spans)
            }
            SubmitField::Size => {
                let cursor = if is_focus && editing { "█" } else { "" };
                Line::from(vec![
                    marker,
                    Span::styled("Size     : ", label_style),
                    Span::styled(
                        format!(" ◀ {} ▶{cursor} ", app.submit.size),
                        Style::default().bg(val_bg).fg(t.text),
                    ),
                ])
            }
            SubmitField::Voice => {
                let cursor = if is_focus && editing { "█" } else { "" };
                Line::from(vec![
                    marker,
                    Span::styled("Voice    : ", label_style),
                    Span::styled(
                        format!(" ◀ {} ▶{cursor} ", app.submit.voice),
                        Style::default().bg(val_bg).fg(t.teal),
                    ),
                ])
            }
            SubmitField::Speed => {
                let cursor = if is_focus && editing { "█" } else { "" };
                Line::from(vec![
                    marker,
                    Span::styled("Speed    : ", label_style),
                    Span::styled(
                        format!(" ◀ {}x ▶{cursor} ", app.submit.speed),
                        Style::default().bg(val_bg).fg(t.peach),
                    ),
                ])
            }
            SubmitField::Duration => {
                let cursor = if is_focus && editing { "█" } else { "" };
                Line::from(vec![
                    marker,
                    Span::styled("Duration : ", label_style),
                    Span::styled(
                        format!(" ◀ {}s ▶{cursor} ", app.submit.duration),
                        Style::default().bg(val_bg).fg(t.peach),
                    ),
                ])
            }
            SubmitField::Seed => {
                let mut spans = vec![marker, Span::styled("Seed     : ", label_style)];
                if app.submit.seed.is_empty() && !(is_focus && editing) {
                    spans.push(Span::styled(
                        " <random> ",
                        Style::default().bg(val_bg).fg(t.muted),
                    ));
                } else {
                    spans.extend(render_editable_spans(
                        &app.submit.seed,
                        app.edit_cursor,
                        is_focus && editing,
                        Style::default().bg(val_bg).fg(t.peach),
                        t,
                        true,
                    ));
                }
                Line::from(spans)
            }
            SubmitField::SubmitButton => {
                let btn_style = if app.submitting {
                    Style::default().bg(t.surface0).fg(t.muted)
                } else if is_focus {
                    Style::default()
                        .fg(t.crust)
                        .bg(t.green)
                        .add_modifier(Modifier::BOLD)
                } else {
                    Style::default()
                        .bg(t.surface1)
                        .fg(t.green)
                        .add_modifier(Modifier::BOLD)
                };
                Line::from(vec![marker, Span::styled("  ◆ Submit Job  ", btn_style)])
            }
        };
        lines.push(line);
        lines.push(Line::from(""));
    }

    let (title, border) = if editing {
        (" Submit Job [EDITING] ", t.peach)
    } else {
        (" Submit Job ", t.accent)
    };
    frame.render_widget(
        Paragraph::new(lines)
            .block(panel(title, t.mantle, border, border))
            .wrap(Wrap { trim: false }),
        form_area,
    );

    if let Some(t_area) = tips_area {
        frame.render_widget(
            Paragraph::new(model_guide_lines(app.submit.job_type, &app.submit.model, t))
                .block(panel(
                    " Model Guide · 12 GB VRAM ",
                    t.surface0,
                    t.surface1,
                    t.sapphire,
                ))
                .wrap(Wrap { trim: true }),
            t_area,
        );
    }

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
        frame.render_widget(
            Gauge::default()
                .block(panel(" Upload Progress ", t.mantle, t.sapphire, t.sapphire))
                .gauge_style(Style::default().fg(t.sapphire).bg(t.surface0))
                .ratio(ratio)
                .label(label),
            chunks[1],
        );
    } else {
        let hint = if editing {
            "EDIT MODE — type value, press Enter or Esc when done"
        } else {
            "Tip: press R on any Queue row to clone its parameters directly into this form"
        };
        frame.render_widget(
            Paragraph::new(hint)
                .style(Style::default().fg(t.subtext))
                .block(panel(" Hint ", t.mantle, t.surface1, t.muted)),
            chunks[1],
        );
    }
}

fn draw_result(frame: &mut Frame, app: &mut App, t: &Theme, area: Rect) {
    if app.downloading_result {
        frame.render_widget(
            Paragraph::new("Downloading result from API...")
                .style(Style::default().fg(t.sapphire))
                .block(panel(" Result ", t.mantle, t.accent, t.accent)),
            area,
        );
        return;
    }

    let Some(ref mut view) = app.result_view else {
        frame.render_widget(
            Paragraph::new(
                "No result loaded.\nSelect a completed job in Queue [1] and press Enter.",
            )
            .style(Style::default().fg(t.muted))
            .block(panel(" Result ", t.mantle, t.surface1, t.subtext)),
            area,
        );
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
                "Job {} · lang={lang} · duration={dur} · view={view_mode} ([t] toggle · [o] open)\n\
                 Saved: {saved}",
                short_id(view.job.id)
            )
        }
        ResultContent::Image {
            width,
            height,
            bytes,
            filename,
            ..
        } => format!(
            "Job {} · {filename} · {width}x{height} · {} ([o] open in viewer · [s] re-download)\n\
             Saved: {saved}",
            short_id(view.job.id),
            format_bytes(*bytes as u64)
        ),
        ResultContent::Audio {
            bytes,
            filename,
            wav,
            ..
        } => {
            let wav_info = wav
                .as_ref()
                .map(|w| {
                    let ch = if w.channels == 2 { "stereo" } else { "mono" };
                    format!(" · {} Hz {ch} · {:.1}s", w.sample_rate, w.duration_secs)
                })
                .unwrap_or_default();
            format!(
                "Job {} · {filename}{wav_info} · {} ([Space/p] play/pause · [x] stop · [o] open)\n\
                 Saved: {saved}",
                short_id(view.job.id),
                format_bytes(*bytes as u64)
            )
        }
        ResultContent::Text(_) => format!(
            "Job {} ([o] open externally)\nSaved: {saved}",
            short_id(view.job.id)
        ),
        ResultContent::Binary {
            content_type,
            bytes,
            filename,
        } => format!(
            "Job {} · {filename} ({content_type}, {}) ([o] open externally)\nSaved: {saved}",
            short_id(view.job.id),
            format_bytes(*bytes as u64)
        ),
    };

    frame.render_widget(
        Paragraph::new(meta_line)
            .style(Style::default().fg(t.text))
            .block(panel(" Result Info ", t.surface0, t.surface1, t.sapphire))
            .wrap(Wrap { trim: true }),
        chunks[0],
    );

    match &mut view.content {
        ResultContent::Image { protocol, .. } => {
            let img_block = panel(
                " Image Preview ([o] open · [s] re-download) ",
                t.mantle,
                t.accent,
                t.accent,
            );
            let inner = img_block.inner(chunks[1]);
            frame.render_widget(img_block, chunks[1]);
            frame.render_stateful_widget(StatefulImage::default(), inner, protocol);
        }
        ResultContent::Audio { wav, filename, .. } => {
            let audio_chunks = Layout::default()
                .direction(Direction::Vertical)
                .constraints([Constraint::Length(5), Constraint::Min(3)])
                .split(chunks[1]);

            let elapsed_s = app.audio.elapsed().as_secs_f64();
            let total_s = app
                .audio
                .duration_secs()
                .or_else(|| wav.as_ref().map(|w| w.duration_secs));

            let (ratio, label, bar_fg) = if app.audio.is_active() {
                let state_icon = if app.audio.is_paused() {
                    "⏸ Paused"
                } else {
                    "▶ Playing"
                };
                let backend = app.audio.backend().unwrap_or("audio");
                let lbl = match total_s {
                    Some(tot) if tot > 0.0 => format!(
                        "{state_icon} ({backend})  {} / {}",
                        format_timestamp(elapsed_s),
                        format_timestamp(tot)
                    ),
                    _ => format!("{state_icon} ({backend})  {}", format_timestamp(elapsed_s)),
                };
                let r = total_s
                    .filter(|&tot| tot > 0.0)
                    .map(|tot| (elapsed_s / tot).clamp(0.0, 1.0))
                    .unwrap_or(0.0);
                (
                    r,
                    lbl,
                    if app.audio.is_paused() {
                        t.yellow
                    } else {
                        t.green
                    },
                )
            } else {
                let dur = total_s
                    .map(format_timestamp)
                    .unwrap_or_else(|| "--:--".into());
                (
                    0.0,
                    format!("■ Stopped  00:00.0 / {dur} — press Space or p to play"),
                    t.teal,
                )
            };

            frame.render_widget(
                Gauge::default()
                    .block(panel(
                        format!(" Audio Studio — {filename} "),
                        t.surface0,
                        t.accent,
                        t.accent,
                    ))
                    .gauge_style(Style::default().fg(bar_fg).bg(t.surface1))
                    .ratio(ratio)
                    .label(label),
                audio_chunks[0],
            );

            let prompt_info = view
                .job
                .params
                .get("prompt")
                .or_else(|| view.job.params.get("text"))
                .and_then(|v| v.as_str())
                .map(|s| format!("Prompt / Text:\n{s}"))
                .unwrap_or_else(|| format!("Params:\n{}", view.job.params));
            frame.render_widget(
                Paragraph::new(prompt_info)
                    .style(Style::default().fg(t.text))
                    .block(panel(" Job Input ", t.mantle, t.surface1, t.subtext))
                    .wrap(Wrap { trim: false }),
                audio_chunks[1],
            );
        }
        ResultContent::Transcript(tr) => {
            let body: Text = if view.show_segments && !tr.segments.is_empty() {
                let lines: Vec<Line> = tr
                    .segments
                    .iter()
                    .map(|seg| {
                        Line::from(vec![
                            Span::styled(
                                format!(
                                    " {} -> {} ",
                                    format_timestamp(seg.start),
                                    format_timestamp(seg.end)
                                ),
                                Style::default().bg(t.surface0).fg(t.sapphire),
                            ),
                            Span::raw(" "),
                            Span::styled(seg.text.clone(), Style::default().fg(t.text)),
                        ])
                    })
                    .collect();
                Text::from(lines)
            } else {
                Text::from(tr.text.clone())
            };
            frame.render_widget(
                Paragraph::new(body)
                    .style(Style::default().fg(t.text))
                    .block(panel(
                        " Transcript (j/k scroll · t toggle view · s re-download) ",
                        t.mantle,
                        t.accent,
                        t.accent,
                    ))
                    .wrap(Wrap { trim: false })
                    .scroll((view.scroll, 0)),
                chunks[1],
            );
        }
        ResultContent::Text(s) => {
            frame.render_widget(
                Paragraph::new(s.clone())
                    .style(Style::default().fg(t.text))
                    .block(panel(
                        " Output (j/k scroll · s re-download) ",
                        t.mantle,
                        t.accent,
                        t.accent,
                    ))
                    .wrap(Wrap { trim: false })
                    .scroll((view.scroll, 0)),
                chunks[1],
            );
        }
        ResultContent::Binary {
            content_type,
            bytes,
            filename,
        } => {
            let msg = format!(
                "Binary file downloaded: {filename}\nContent-Type: {content_type}\nSize: {}\n\
                 Press [o] to open with xdg-open.",
                format_bytes(*bytes as u64)
            );
            frame.render_widget(
                Paragraph::new(msg).block(panel(" Output ", t.mantle, t.surface1, t.subtext)),
                chunks[1],
            );
        }
    }
}

fn draw_system(frame: &mut Frame, app: &App, t: &Theme, area: Rect) {
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(7),
            Constraint::Length(7),
            Constraint::Min(9),
        ])
        .split(area);

    let top_cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(52), Constraint::Percentage(48)])
        .split(chunks[0]);

    let [queued, running, done, failed, cancelled] = app.status_counts();
    let api_status = if app.api_connected {
        Span::styled(
            " ● CONNECTED ",
            Style::default()
                .bg(t.green)
                .fg(t.crust)
                .add_modifier(Modifier::BOLD),
        )
    } else {
        Span::styled(
            " ● DISCONNECTED ",
            Style::default()
                .bg(t.red)
                .fg(t.crust)
                .add_modifier(Modifier::BOLD),
        )
    };
    let last_poll = app
        .last_refresh
        .map(|inst| format!("{}s ago", inst.elapsed().as_secs()))
        .unwrap_or_else(|| "never".into());

    let api_lines = vec![
        Line::from(vec![
            api_status,
            Span::raw("  "),
            Span::styled(&app.api_url, Style::default().fg(t.sapphire)),
            Span::styled(format!("  ({last_poll})"), Style::default().fg(t.muted)),
        ]),
        kv_line("Results", app.results_dir.display().to_string(), t.text, t),
        Line::from(vec![
            Span::styled(" Jobs       : ", Style::default().fg(t.muted)),
            Span::styled(format!("Q:{queued} "), Style::default().fg(t.yellow)),
            Span::styled(format!("R:{running} "), Style::default().fg(t.sapphire)),
            Span::styled(format!("D:{done} "), Style::default().fg(t.green)),
            Span::styled(format!("F:{failed} "), Style::default().fg(t.red)),
            Span::styled(format!("C:{cancelled}"), Style::default().fg(t.muted)),
        ]),
    ];
    frame.render_widget(
        Paragraph::new(api_lines)
            .block(panel(" Cluster & API ", t.mantle, t.surface1, t.accent_alt))
            .wrap(Wrap { trim: true }),
        top_cols[0],
    );

    draw_streams_card(frame, app.workers.as_ref(), t, top_cols[1]);

    // Middle: Worker Info + Live VRAM & GPU Gauges
    draw_worker_gauges(frame, app, t, chunks[1]);

    // Bottom: Two Side-by-Side Braille Time-Series Charts (GPU Util % + VRAM %)
    draw_metric_charts(frame, app, t, chunks[2]);
}

fn draw_streams_card(
    frame: &mut Frame,
    workers: Option<&gpuq_types::WorkersResponse>,
    t: &Theme,
    area: Rect,
) {
    let Some(w) = workers else {
        frame.render_widget(
            Paragraph::new("Waiting for stream stats...")
                .style(Style::default().fg(t.muted))
                .block(panel(" Redis Queues ", t.mantle, t.surface1, t.sapphire)),
            area,
        );
        return;
    };
    let mut lines: Vec<Line> = w
        .streams
        .iter()
        .map(|s| {
            let short_name = s.stream.strip_prefix("jobs:").unwrap_or(&s.stream);
            let len_color = if s.length > 0 { t.yellow } else { t.text };
            Line::from(vec![
                Span::styled(
                    format!(" {short_name:<11}"),
                    Style::default().fg(t.sapphire),
                ),
                Span::styled(" len=", Style::default().fg(t.muted)),
                Span::styled(format!("{:<4}", s.length), Style::default().fg(len_color)),
                Span::styled(" pending=", Style::default().fg(t.muted)),
                Span::styled(s.pending.to_string(), Style::default().fg(t.peach)),
            ])
        })
        .collect();
    let dlq_style = if w.dead_letter_count > 0 {
        Style::default().fg(t.red).add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(t.muted)
    };
    lines.push(Line::from(Span::styled(
        format!(" jobs:dead   len={}", w.dead_letter_count),
        dlq_style,
    )));
    frame.render_widget(
        Paragraph::new(lines).block(panel(
            " Redis Queues & DLQ ",
            t.mantle,
            t.surface1,
            t.sapphire,
        )),
        area,
    );
}

fn draw_worker_gauges(frame: &mut Frame, app: &App, t: &Theme, area: Rect) {
    let Some(ref workers_resp) = app.workers else {
        frame.render_widget(
            Paragraph::new("Waiting for worker heartbeat...")
                .style(Style::default().fg(t.muted))
                .block(panel(" Workers ", t.mantle, t.surface1, t.subtext)),
            area,
        );
        return;
    };
    if !workers_resp.online || workers_resp.workers.is_empty() {
        frame.render_widget(
            Paragraph::new(
                "No online workers detected. Start the GPU worker on your PC with `make worker-up`.",
            )
            .style(Style::default().fg(t.yellow))
            .block(panel(" Workers ", t.mantle, t.yellow, t.yellow)),
            area,
        );
        return;
    }

    let w = &workers_resp.workers[0];
    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(4), Constraint::Length(3)])
        .split(area);

    let mount_span = match w.data_mount_ok {
        Some(true) => Span::styled("OK", Style::default().fg(t.green)),
        Some(false) => Span::styled("MISSING", Style::default().fg(t.red)),
        None => Span::styled("unknown", Style::default().fg(t.muted)),
    };
    let hb_age =
        w.ts.map(|ts| format!("{}s ago", (Utc::now().timestamp() - ts).max(0)))
            .unwrap_or_else(|| "-".into());
    let types = if w.job_types.is_empty() {
        "-".into()
    } else {
        w.job_types.join(", ")
    };

    let info = Paragraph::new(vec![
        Line::from(vec![
            Span::styled(" Worker: ", Style::default().fg(t.muted)),
            Span::styled(
                &w.name,
                Style::default().fg(t.green).add_modifier(Modifier::BOLD),
            ),
            Span::styled("   Loaded: ", Style::default().fg(t.muted)),
            Span::styled(
                w.loaded_model.as_deref().unwrap_or("none"),
                Style::default().fg(t.accent),
            ),
            Span::styled("   Heartbeat: ", Style::default().fg(t.muted)),
            Span::styled(hb_age, Style::default().fg(t.text)),
        ]),
        Line::from(vec![
            Span::styled(" GPU   : ", Style::default().fg(t.muted)),
            Span::styled(
                w.gpu.as_deref().unwrap_or("unknown"),
                Style::default().fg(t.sapphire),
            ),
            Span::styled("   NAS: ", Style::default().fg(t.muted)),
            mount_span,
            Span::styled("   Types: ", Style::default().fg(t.muted)),
            Span::styled(types, Style::default().fg(t.subtext)),
        ]),
    ])
    .block(panel(
        format!(" Worker Telemetry ({}) ", workers_resp.workers.len()),
        t.mantle,
        t.surface1,
        t.green,
    ));
    frame.render_widget(info, rows[0]);

    let gauge_cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(50), Constraint::Percentage(50)])
        .split(rows[1]);

    let (vram_ratio, vram_label) = match (w.vram_used_mb, w.vram_total_mb) {
        (Some(used), Some(total)) if total > 0 => (
            (used as f64 / total as f64).clamp(0.0, 1.0),
            format!("{used} / {total} MiB"),
        ),
        _ => (0.0, "VRAM unavailable".into()),
    };
    frame.render_widget(
        Gauge::default()
            .block(panel(" VRAM ", t.mantle, t.surface1, t.teal))
            .gauge_style(Style::default().fg(t.teal).bg(t.surface0))
            .ratio(vram_ratio)
            .label(vram_label),
        gauge_cols[0],
    );

    let (util_ratio, util_label) = match w.gpu_util {
        Some(u) => ((u as f64 / 100.0).clamp(0.0, 1.0), format!("{u}%")),
        None => (0.0, "GPU util unavailable".into()),
    };
    frame.render_widget(
        Gauge::default()
            .block(panel(" GPU Compute ", t.mantle, t.surface1, t.accent))
            .gauge_style(Style::default().fg(t.accent).bg(t.surface0))
            .ratio(util_ratio)
            .label(util_label),
        gauge_cols[1],
    );
}

fn draw_metric_charts(frame: &mut Frame, app: &App, t: &Theme, area: Rect) {
    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(50), Constraint::Percentage(50)])
        .split(area);

    let gpu_pts: Vec<(f64, f64)> = app
        .gpu_util_history
        .iter()
        .enumerate()
        .map(|(i, &v)| (i as f64, v as f64))
        .collect();
    draw_single_braille_chart(
        frame,
        " GPU Utilization (%) ",
        "GPU %",
        &gpu_pts,
        t.accent,
        t,
        cols[0],
    );

    let vram_pts: Vec<(f64, f64)> = app
        .vram_history
        .iter()
        .enumerate()
        .map(|(i, &v)| (i as f64, v as f64))
        .collect();
    draw_single_braille_chart(
        frame,
        " VRAM Utilization (%) ",
        "VRAM %",
        &vram_pts,
        t.teal,
        t,
        cols[1],
    );
}

fn draw_single_braille_chart(
    frame: &mut Frame,
    title: &str,
    series_name: &str,
    points: &[(f64, f64)],
    line_color: Color,
    t: &Theme,
    area: Rect,
) {
    let max_x = (points.len().max(10) - 1) as f64;
    let datasets = vec![Dataset::default()
        .name(series_name)
        .marker(symbols::Marker::Braille)
        .graph_type(GraphType::Area)
        .fill_to_y(0.0)
        .style(Style::default().fg(line_color))
        .data(points)];

    let chart = Chart::new(datasets)
        .block(panel(title, t.mantle, t.surface1, line_color))
        .style(Style::default().bg(t.mantle).fg(t.text))
        .x_axis(
            Axis::default()
                .style(Style::default().fg(t.surface2))
                .bounds([0.0, max_x])
                .labels([
                    Span::styled("older", Style::default().fg(t.muted)),
                    Span::styled("now", Style::default().fg(t.subtext)),
                ]),
        )
        .y_axis(
            Axis::default()
                .style(Style::default().fg(t.surface2))
                .bounds([0.0, 100.0])
                .labels([
                    Span::styled("0%", Style::default().fg(t.muted)),
                    Span::styled("50%", Style::default().fg(t.muted)),
                    Span::styled("100%", Style::default().fg(t.subtext)),
                ]),
        );
    frame.render_widget(chart, area);
}

fn draw_footer(frame: &mut Frame, app: &App, t: &Theme, area: Rect) {
    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(1), Constraint::Length(1)])
        .split(area);

    let msg_line = if let Some(ref banner) = app.banner {
        let color = match banner.kind {
            StatusKind::Info => t.sapphire,
            StatusKind::Success => t.green,
            StatusKind::Error => t.red,
        };
        Line::from(vec![
            Span::styled(" ● ", Style::default().fg(color)),
            Span::styled(&banner.text, Style::default().fg(color)),
        ])
    } else if let Some(ref err) = app.api_error {
        Line::from(vec![
            Span::styled(" ● ", Style::default().fg(t.red)),
            Span::styled(format!("API error: {err}"), Style::default().fg(t.red)),
        ])
    } else {
        Line::from(vec![
            Span::styled(" ● ", Style::default().fg(t.green)),
            Span::styled("Ready", Style::default().fg(t.muted)),
        ])
    };
    frame.render_widget(
        Paragraph::new(msg_line).style(Style::default().bg(t.crust)),
        rows[0],
    );

    let keycaps: &[(&str, &str)] = match app.mode {
        InputMode::Editing => &[
            ("←/→/Home/End", "move"),
            ("Ctrl+W", "del word"),
            ("Ctrl+U", "clear"),
            ("Enter/Esc", "finish edit"),
        ],
        InputMode::Search => &[
            ("type", "filter (@image/@tts/@music)"),
            ("Enter", "keep"),
            ("Esc", "clear"),
        ],
        InputMode::FilePicker => &[
            ("j/k", "move"),
            ("Enter", "open/select"),
            ("Bksp", "parent"),
            ("a", "audio filter"),
            ("Esc", "close"),
        ],
        InputMode::ThemePicker => &[
            ("j/k/1-7", "preview"),
            ("Enter", "apply & save"),
            ("Esc", "revert"),
        ],
        InputMode::Help => &[("Esc/?", "close")],
        InputMode::Confirm(_) => &[("option", "confirm"), ("Esc", "cancel")],
        InputMode::Normal => match app.tab {
            Tab::Queue => &[
                ("j/k", "move"),
                ("h/l", "pane"),
                ("[/]", "subtab"),
                ("/", "search"),
                ("Enter", "result"),
                ("c", "cancel"),
                ("d", "delete"),
                ("X", "clear"),
                ("R", "clone"),
                ("T", "theme"),
                ("?", "help"),
                ("q", "quit"),
            ],
            Tab::Submit => &[
                ("↑/↓", "field"),
                ("←/→", "preset"),
                ("f", "browse"),
                ("e", "edit"),
                ("Ctrl+S", "submit"),
                ("T", "theme"),
                ("?", "help"),
                ("q", "quit"),
            ],
            Tab::Result => &[
                ("j/k", "scroll"),
                ("Space/p", "play/pause"),
                ("x", "stop"),
                ("t", "segments"),
                ("o", "open"),
                ("s", "re-fetch"),
                ("T", "theme"),
                ("q", "quit"),
            ],
            Tab::System => &[
                ("1-4/Tab", "screens"),
                ("r", "refresh"),
                ("T", "theme"),
                ("?", "help"),
                ("q", "quit"),
            ],
        },
    };

    let mut spans = Vec::with_capacity(keycaps.len() * 3);
    spans.push(Span::raw(" "));
    for (key, desc) in keycaps {
        spans.push(Span::styled(
            format!(" {key} "),
            Style::default()
                .bg(t.surface0)
                .fg(t.accent)
                .add_modifier(Modifier::BOLD),
        ));
        spans.push(Span::styled(
            format!(" {desc}  "),
            Style::default().fg(t.subtext),
        ));
    }
    frame.render_widget(
        Paragraph::new(Line::from(spans)).style(Style::default().bg(t.crust)),
        rows[1],
    );
}

fn draw_confirm_modal(frame: &mut Frame, app: &App, t: &Theme, action: ConfirmAction) {
    let area = centered_rect(58, 34, frame.area());
    frame.render_widget(Clear, area);

    let (title, text) = match action {
        ConfirmAction::CancelOrTerminate { job_id, is_running } => {
            let state = if is_running { "running" } else { "queued" };
            (
                " Cancel / Terminate Job ",
                format!(
                    "Job {} is currently {state}.\n\n\
                     [y / Enter]  Graceful cancel (worker stops at next step)\n\
                     [t]          Force terminate now (marks cancelled immediately)\n\
                     [Esc / n]    Keep job running",
                    short_id(job_id)
                ),
            )
        }
        ConfirmAction::PurgeJob { job_id, has_files } => {
            let file_line = if has_files {
                "[f]          Delete queue record AND NAS input/result files\n"
            } else {
                ""
            };
            (
                " Delete Job ",
                format!(
                    "Remove job {} from the queue?\n\n\
                     [y / Enter]  Delete queue record only (keep NAS files)\n\
                     {file_line}\
                     [Esc / n]    Cancel",
                    short_id(job_id)
                ),
            )
        }
        ConfirmAction::BulkClear => {
            let [_, _, done, failed, cancelled] = app.status_counts();
            (
                " Clear Finished / Failed Jobs ",
                format!(
                    "Choose which jobs to remove from the queue (NAS files are kept):\n\n\
                     [1]  Failed jobs only ({failed})\n\
                     [2]  Cancelled jobs only ({cancelled})\n\
                     [3]  All finished jobs (done={done}, failed={failed}, cancelled={cancelled})\n\
                     [Esc / n]  Cancel"
                ),
            )
        }
    };

    let modal = Paragraph::new(text)
        .style(Style::default().fg(t.text))
        .block(panel(title, t.surface0, t.yellow, t.yellow))
        .wrap(Wrap { trim: false });
    frame.render_widget(modal, area);
}

fn draw_file_picker(frame: &mut Frame, app: &App, t: &Theme) {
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
                    .bg(t.surface1)
                    .fg(t.text)
                    .add_modifier(Modifier::BOLD)
            } else if e.is_dir {
                Style::default().fg(t.sapphire)
            } else {
                Style::default().fg(t.text)
            };
            ListItem::new(format!("{prefix}{}{size}", e.name)).style(style)
        })
        .collect();

    let list = List::new(items).block(panel(title, t.surface0, t.accent, t.accent));
    frame.render_widget(list, area);
}

fn draw_theme_picker(frame: &mut Frame, app: &App, t: &Theme) {
    let area = frame.area();
    let width = 66u16.min(area.width.saturating_sub(2)).max(20);
    let height = (ThemePreset::ALL.len() as u16 + 7)
        .min(area.height.saturating_sub(2))
        .max(10);
    let x = area.x + area.width.saturating_sub(width) / 2;
    let y = area.y + area.height.saturating_sub(height) / 2;
    let modal_area = Rect::new(x, y, width, height);
    frame.render_widget(Clear, modal_area);

    let mut lines = Vec::with_capacity(ThemePreset::ALL.len() + 5);
    lines.push(Line::from(Span::styled(
        "  Live preview — moves update UI immediately",
        Style::default().fg(t.subtext),
    )));
    lines.push(Line::raw(""));

    for (i, &preset) in ThemePreset::ALL.iter().enumerate() {
        let selected = i == app.theme_picker_idx;
        let saved_before = app.theme_before_picker == Some(preset);
        let p = preset.palette();
        let row_bg = if selected { t.surface1 } else { t.mantle };
        let marker = if selected { " ▶ " } else { "   " };
        let mode_tag = if preset.is_light() { "light" } else { "dark " };
        let name_style = if selected {
            Style::default()
                .fg(t.accent)
                .bg(row_bg)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(t.text).bg(row_bg)
        };

        let mut spans = vec![
            Span::styled(
                marker,
                Style::default()
                    .fg(t.accent)
                    .bg(row_bg)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!("[{}] ", i + 1),
                Style::default().fg(t.muted).bg(row_bg),
            ),
            Span::styled(format!("{:<17}", preset.label()), name_style),
            Span::styled(
                format!("{mode_tag} "),
                Style::default().fg(t.muted).bg(row_bg),
            ),
            Span::styled(
                " Aa ",
                Style::default()
                    .fg(p.text)
                    .bg(p.base)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(" ", Style::default().bg(row_bg)),
        ];

        for swatch in [
            p.accent,
            p.accent_alt,
            p.sapphire,
            p.green,
            p.yellow,
            p.peach,
            p.red,
        ] {
            spans.push(Span::styled("██", Style::default().fg(swatch).bg(row_bg)));
            spans.push(Span::styled(" ", Style::default().bg(row_bg)));
        }
        let check = if saved_before { "✓ " } else { "  " };
        spans.push(Span::styled(
            check,
            Style::default()
                .fg(t.green)
                .bg(row_bg)
                .add_modifier(Modifier::BOLD),
        ));
        lines.push(Line::from(spans).style(Style::default().bg(row_bg)));
    }

    lines.push(Line::raw(""));
    let persist_hint = if app.theme_save_path.is_some() {
        "  Persists selection to ~/.config/gpuq/config.toml"
    } else {
        "  Session theme preview (set config path to persist)"
    };
    lines.push(Line::from(Span::styled(
        persist_hint,
        Style::default().fg(t.muted),
    )));
    lines.push(Line::from(Span::styled(
        "  j/k or 1-7 preview · Enter apply & save · Esc revert",
        Style::default().fg(t.subtext),
    )));

    let modal = Paragraph::new(lines).block(panel(" Color Theme ", t.mantle, t.accent, t.accent));
    frame.render_widget(modal, modal_area);
}

fn draw_help_modal(frame: &mut Frame, t: &Theme) {
    let area = centered_rect(72, 74, frame.area());
    frame.render_widget(Clear, area);
    let help_text = "\
Global:
  1-4 / Tab / Shift-Tab   Switch tabs (Queue, Submit, Result, System)
  T / Ctrl+T              Open Theme Picker / Quick-cycle & save theme
  r                       Force refresh jobs & worker status
  ?                       Toggle this help overlay
  q / Ctrl+C              Quit

Themes (Theme Picker `T` or `--theme`):
  Catppuccin Mocha, Catppuccin Latte, Tokyo Night, Solarized Osaka,
  Dracula, Nord, Gruvbox Dark

Queue Tab:
  j/k or Up/Down          Navigate job list (or scroll Inspector when focused)
  h / l                   Focus Job List / Inspector pane
  [ / ]                   Switch Inspector sub-tab (Summary / Params JSON)
  /                       Search jobs (supports @image, @tts, @music, @transcribe)
  f                       Cycle filter (All / Active / Done / Failed)
  Enter                   Open completed job in Result Viewer
  c                       Cancel or Force-Terminate queued/running job
  d / Delete              Delete job (record only or + NAS files)
  X                       Bulk clear failed / cancelled / terminal jobs
  R                       Clone selected job parameters into Submit tab

Submit Tab:
  Up/Down / Left/Right    Move fields / cycle presets
  f or Ctrl+F             Open local File Picker (Transcribe)
  e or Enter              Edit active text field
  ←/→, Ctrl+←/→, Home/End Move cursor by char/word while editing
  Ctrl+W / Ctrl+U / Ctrl+K Delete word / before cursor / to end
  Ctrl+S                  Upload file (if needed) and submit job

Result Tab:
  j/k, PgUp/PgDn, g       Scroll transcript/text output
  t                       Toggle timestamped segments vs full text
  Space / p / x           Play/Pause / Stop audio playback
  o                       Open saved file externally (xdg-open)
  s                       Re-download and save local copy";

    let modal = Paragraph::new(help_text)
        .style(Style::default().fg(t.text))
        .block(panel(
            " Keyboard Shortcuts ",
            t.surface0,
            t.accent,
            t.accent,
        ))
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

fn model_guide_lines<'a>(job_type: JobType, model: &'a str, t: &Theme) -> Vec<Line<'a>> {
    let (headline, vram_est, bullets): (&str, &str, Vec<&str>) = match job_type {
        JobType::Transcribe => (
            "Whisper Speech-to-Text",
            "~3–4 GB / 12 GB",
            vec![
                "large-v3-turbo: fastest high-accuracy model",
                "large-v3: maximum multilingual accuracy",
                "Output: JSON transcript with timestamps",
            ],
        ),
        JobType::Image => (
            "Image Generation (12 GB Tuned)",
            "~7–10 GB / 12 GB",
            vec![
                "flux-schnell: 4-bit NF4 + CPU offload (4 steps, HF token)",
                "sdxl: fp16 + VAE slicing, ungated (30 steps)",
                "flux-dev / sd3.5-medium: higher detail (HF_TOKEN)",
            ],
        ),
        JobType::Tts => (
            "Kokoro Text-to-Speech",
            "<1 GB / 12 GB",
            vec![
                "kokoro-82m: natural 24 kHz WAV speech",
                "Voices: af_/am_ (US) · bf_/bm_ (UK)",
                "Playback: built-in Result Studio player",
            ],
        ),
        JobType::Music => (
            "Music & Audio Generation",
            "~4.5–7.5 GB / 12 GB",
            vec![
                "musicgen-stereo-medium: 32 kHz stereo (1–30s)",
                "musicgen-stereo-large: richer stereo (~7.5 GB)",
                "stable-audio-open: 44.1 kHz up to 47s (HF_TOKEN)",
            ],
        ),
    };

    let mut lines = vec![
        Line::from(Span::styled(
            headline,
            Style::default().fg(t.accent).add_modifier(Modifier::BOLD),
        )),
        Line::from(""),
        kv_line("Selected", model.to_string(), t.sapphire, t),
        kv_line("VRAM Est", vram_est.to_string(), t.teal, t),
        Line::from(""),
    ];
    for b in bullets {
        lines.push(Line::from(vec![
            Span::styled(" • ", Style::default().fg(t.accent)),
            Span::styled(b, Style::default().fg(t.subtext)),
        ]));
    }
    lines
}

fn job_brief(job: &Job, model: &str) -> String {
    if let Some(prompt) = job
        .params
        .get("prompt")
        .or_else(|| job.params.get("text"))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let preview: String = prompt.chars().take(28).collect();
        if prompt.chars().count() > 28 {
            return format!("{model} · {preview}…");
        }
        return format!("{model} · {preview}");
    }
    model.to_string()
}

fn job_timing_label(job: &Job, now: chrono::DateTime<Utc>) -> String {
    if let Some(eta) = estimate_job_eta(job, now) {
        return eta;
    }
    if let (Some(start), Some(end)) = (job.started_at, job.finished_at) {
        let secs = end.signed_duration_since(start).num_seconds().max(0);
        return format_duration_short(secs);
    }
    if let Some(start) = job.started_at {
        let secs = now.signed_duration_since(start).num_seconds().max(0);
        return format_duration_short(secs);
    }
    "-".into()
}

fn detail_hint(status: JobStatus) -> &'static str {
    match status {
        JobStatus::Done => "[Enter] view · [d] delete · [R] clone",
        JobStatus::Queued | JobStatus::Running => "[c] cancel/term · [d] purge · [R] clone",
        JobStatus::Failed | JobStatus::Cancelled => "[d] delete · [X] clear · [R] clone",
    }
}

fn detail_hint_style(status: JobStatus, t: &Theme) -> Style {
    match status {
        JobStatus::Done => Style::default().fg(t.green),
        JobStatus::Queued | JobStatus::Running => Style::default().fg(t.sapphire),
        JobStatus::Failed | JobStatus::Cancelled => Style::default().fg(t.yellow),
    }
}

fn type_color(kind: JobType, t: &Theme) -> Color {
    match kind {
        JobType::Transcribe => t.sapphire,
        JobType::Image => t.accent,
        JobType::Tts => t.teal,
        JobType::Music => t.peach,
    }
}

fn type_style(kind: JobType, t: &Theme) -> Style {
    Style::default()
        .fg(type_color(kind, t))
        .add_modifier(Modifier::BOLD)
}

fn status_label(status: JobStatus) -> &'static str {
    match status {
        JobStatus::Queued => "⏳ queued",
        JobStatus::Running => "▶ running",
        JobStatus::Done => "✓ done",
        JobStatus::Failed => "✗ failed",
        JobStatus::Cancelled => "⊘ cancelled",
    }
}

fn status_style(status: JobStatus, t: &Theme) -> Style {
    let fg = match status {
        JobStatus::Queued => t.yellow,
        JobStatus::Running => t.sapphire,
        JobStatus::Done => t.green,
        JobStatus::Failed => t.red,
        JobStatus::Cancelled => t.muted,
    };
    Style::default().fg(fg)
}

fn status_pill_colors(status: JobStatus, t: &Theme) -> (Color, Color) {
    match status {
        JobStatus::Queued => (t.yellow, t.crust),
        JobStatus::Running => (t.sapphire, t.crust),
        JobStatus::Done => (t.green, t.crust),
        JobStatus::Failed => (t.red, t.crust),
        JobStatus::Cancelled => (t.surface1, t.subtext),
    }
}

fn progress_style(status: JobStatus, t: &Theme) -> Style {
    match status {
        JobStatus::Done => Style::default().fg(t.green),
        JobStatus::Running => Style::default().fg(t.accent),
        JobStatus::Failed => Style::default().fg(t.red),
        _ => Style::default().fg(t.muted),
    }
}

fn smooth_progress_bar(progress: f32, width: usize) -> String {
    const BLOCKS: [&str; 8] = ["▏", "▎", "▍", "▌", "▋", "▊", "▉", "█"];
    let clamped = progress.clamp(0.0, 1.0);
    let total_eighths = (clamped * (width * 8) as f32).round() as usize;
    let full = total_eighths / 8;
    let rem = total_eighths % 8;
    let mut out = "█".repeat(full.min(width));
    if full < width {
        if rem > 0 {
            out.push_str(BLOCKS[rem - 1]);
            out.push_str(&"░".repeat(width - full - 1));
        } else {
            out.push_str(&"░".repeat(width - full));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use gpuq_types::{
        StreamStats, TranscriptResult, TranscriptSegment, WorkerInfo, WorkersResponse,
    };
    use image::{DynamicImage, RgbaImage};
    use ratatui::{backend::TestBackend, Terminal};
    use ratatui_image::picker::Picker;
    use serde_json::json;

    use super::*;
    use crate::{app::ResultView, audio::WavMetadata};

    #[test]
    fn renders_all_tabs_themes_charts_and_modals_without_panicking() {
        let backend = TestBackend::new(124, 38);
        let mut terminal = Terminal::new(backend).unwrap();

        let picker = Picker::halfblocks();
        let mut app = App::new(
            "https://gpuq.zahaan.online".into(),
            PathBuf::from("/tmp/out"),
            Picker::halfblocks(),
            ThemePreset::CatppuccinMocha,
        );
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
        app.gpu_util_history.extend([10, 35, 80, 95]);
        app.vram_history.extend([12, 48, 72, 74]);
        app.workers = Some(WorkersResponse {
            online: true,
            workers: vec![WorkerInfo {
                name: "main-pc".into(),
                loaded_model: Some("image:flux-schnell".into()),
                data_mount_ok: Some(true),
                ts: Some(Utc::now().timestamp()),
                job_types: vec!["transcribe".into(), "image".into()],
                gpu: Some("NVIDIA GeForce RTX 4070 Ti".into()),
                vram_used_mb: Some(2500),
                vram_total_mb: Some(12282),
                gpu_util: Some(40),
            }],
            streams: vec![StreamStats {
                stream: "jobs:image".into(),
                length: 2,
                pending: 1,
            }],
            dead_letter_count: 1,
        });
        app.result_view = Some(ResultView {
            job: job.clone(),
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

        for preset in ThemePreset::ALL {
            app.theme_preset = preset;
            for tab in Tab::ALL {
                app.tab = tab;
                terminal.draw(|f| draw(f, &mut app)).unwrap();
            }
        }
        app.tab = Tab::Queue;
        app.inspector_tab = InspectorTab::Params;
        terminal.draw(|f| draw(f, &mut app)).unwrap();

        app.tab = Tab::Submit;
        for kind in JobType::ALL {
            app.submit.job_type = kind;
            terminal.draw(|f| draw(f, &mut app)).unwrap();
        }

        app.tab = Tab::Result;
        let protocol = picker.new_resize_protocol(DynamicImage::ImageRgba8(RgbaImage::new(8, 8)));
        app.result_view = Some(ResultView {
            job: job.clone(),
            content: ResultContent::Image {
                protocol,
                width: 8,
                height: 8,
                bytes: 128,
                filename: "a.png".into(),
            },
            saved_path: Some(PathBuf::from("/tmp/out/a.png")),
            show_segments: false,
            scroll: 0,
        });
        terminal.draw(|f| draw(f, &mut app)).unwrap();

        app.result_view = Some(ResultView {
            job,
            content: ResultContent::Audio {
                bytes: 2048,
                filename: "a.wav".into(),
                wav: Some(WavMetadata {
                    sample_rate: 24_000,
                    channels: 1,
                    bits_per_sample: 16,
                    duration_secs: 2.0,
                }),
            },
            saved_path: Some(PathBuf::from("/tmp/out/a.wav")),
            show_segments: false,
            scroll: 0,
        });
        terminal.draw(|f| draw(f, &mut app)).unwrap();

        app.tab = Tab::Submit;
        app.submit.job_type = JobType::Image;
        app.submit.focus = 2;
        app.submit.prompt = "neon cyber owl".into();
        app.edit_cursor = 5;
        app.mode = InputMode::Editing;
        terminal.draw(|f| draw(f, &mut app)).unwrap();

        app.mode = InputMode::Help;
        terminal.draw(|f| draw(f, &mut app)).unwrap();
        app.mode = InputMode::Confirm(ConfirmAction::BulkClear);
        terminal.draw(|f| draw(f, &mut app)).unwrap();
        app.mode = InputMode::ThemePicker;
        app.theme_picker_idx = ThemePreset::SolarizedOsaka.index();
        app.theme_preset = ThemePreset::SolarizedOsaka;
        app.theme_before_picker = Some(ThemePreset::CatppuccinMocha);
        let completed = terminal.draw(|f| draw(f, &mut app)).unwrap();
        let screen: String = completed
            .buffer
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(screen.contains("Solarized Osaka"));
        assert!(screen.contains("Catppuccin Latte"));
        assert!(screen.contains("Tokyo Night"));
    }
}
