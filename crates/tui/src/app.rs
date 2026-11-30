use std::{
    path::{Path, PathBuf},
    time::Instant,
};

use chrono::{DateTime, Utc};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use gpuq_types::{
    Job, JobStatus, JobType, SubmitJobRequest, TranscriptResult, WorkersResponse,
};
use serde_json::json;
use uuid::Uuid;

use crate::{client::DownloadedResult, picker::FilePicker};

const WHISPER_MODELS: &[&str] = &[
    "large-v3-turbo",
    "large-v3",
    "medium",
    "small",
    "base",
    "tiny",
];
const LANGUAGES: &[&str] = &["auto", "en", "hi", "es", "fr", "de", "ja", "zh"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    Queue,
    Submit,
    Result,
    System,
}

impl Tab {
    pub const ALL: [Self; 4] = [Self::Queue, Self::Submit, Self::Result, Self::System];

    pub fn title(self) -> &'static str {
        match self {
            Self::Queue => "1 Queue",
            Self::Submit => "2 Submit",
            Self::Result => "3 Result",
            Self::System => "4 System",
        }
    }

    pub fn next(self) -> Self {
        match self {
            Self::Queue => Self::Submit,
            Self::Submit => Self::Result,
            Self::Result => Self::System,
            Self::System => Self::Queue,
        }
    }

    pub fn prev(self) -> Self {
        match self {
            Self::Queue => Self::System,
            Self::Submit => Self::Queue,
            Self::Result => Self::Submit,
            Self::System => Self::Result,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputMode {
    Normal,
    Editing,
    FilePicker,
    Help,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubmitField {
    JobType,
    FilePath,
    Model,
    Language,
    PromptOrText,
    SubmitButton,
}

#[derive(Debug, Clone)]
pub struct SubmitForm {
    pub job_type: JobType,
    pub file_path: String,
    pub model: String,
    pub language: String,
    pub prompt: String,
    pub focus: usize,
}

impl Default for SubmitForm {
    fn default() -> Self {
        Self {
            job_type: JobType::Transcribe,
            file_path: String::new(),
            model: WHISPER_MODELS[0].to_string(),
            language: LANGUAGES[0].to_string(),
            prompt: String::new(),
            focus: 1, // start directly on File Path for quick audio selection
        }
    }
}

impl SubmitForm {
    pub fn fields(&self) -> Vec<SubmitField> {
        match self.job_type {
            JobType::Transcribe => vec![
                SubmitField::JobType,
                SubmitField::FilePath,
                SubmitField::Model,
                SubmitField::Language,
                SubmitField::SubmitButton,
            ],
            JobType::Image | JobType::Tts | JobType::Music => vec![
                SubmitField::JobType,
                SubmitField::PromptOrText,
                SubmitField::Model,
                SubmitField::SubmitButton,
            ],
        }
    }

    pub fn focused_field(&self) -> SubmitField {
        let fields = self.fields();
        fields[self.focus.min(fields.len() - 1)]
    }

    pub fn next_field(&mut self) {
        let len = self.fields().len();
        self.focus = (self.focus + 1) % len;
    }

    pub fn prev_field(&mut self) {
        let len = self.fields().len();
        self.focus = if self.focus == 0 {
            len - 1
        } else {
            self.focus - 1
        };
    }

    fn cycle_job_type(&mut self, forward: bool) {
        let idx = JobType::ALL
            .iter()
            .position(|&t| t == self.job_type)
            .unwrap_or(0);
        let next = if forward {
            (idx + 1) % JobType::ALL.len()
        } else if idx == 0 {
            JobType::ALL.len() - 1
        } else {
            idx - 1
        };
        self.job_type = JobType::ALL[next];
        self.model = match self.job_type {
            JobType::Transcribe => WHISPER_MODELS[0].to_string(),
            JobType::Image => "sdxl-base-1.0".to_string(),
            JobType::Tts => "kokoro-82m".to_string(),
            JobType::Music => "musicgen-small".to_string(),
        };
        let len = self.fields().len();
        if self.focus >= len {
            self.focus = len - 1;
        }
    }

    fn cycle_option(current: &mut String, presets: &[&str], forward: bool) {
        let next = match presets.iter().position(|&p| p == current.as_str()) {
            Some(idx) if forward => (idx + 1) % presets.len(),
            Some(idx) if idx == 0 => presets.len() - 1,
            Some(idx) => idx - 1,
            None => 0,
        };
        *current = presets[next].to_string();
    }

    fn active_text_mut(&mut self) -> Option<&mut String> {
        match self.focused_field() {
            SubmitField::FilePath => Some(&mut self.file_path),
            SubmitField::Model => Some(&mut self.model),
            SubmitField::Language => Some(&mut self.language),
            SubmitField::PromptOrText => Some(&mut self.prompt),
            SubmitField::JobType | SubmitField::SubmitButton => None,
        }
    }
}

#[derive(Debug, Clone)]
pub enum ResultContent {
    Transcript(TranscriptResult),
    Text(String),
    Binary {
        content_type: String,
        bytes: usize,
        filename: String,
    },
}

#[derive(Debug, Clone)]
pub struct ResultView {
    pub job: Job,
    pub content: ResultContent,
    pub saved_path: Option<PathBuf>,
    pub show_segments: bool,
    pub scroll: u16,
}

#[derive(Debug, Clone)]
pub enum Command {
    RefreshAll,
    SubmitTranscribe {
        file_path: PathBuf,
        model: String,
        language: String,
    },
    SubmitGeneric(SubmitJobRequest),
    FetchResult(Job),
    Quit,
}

#[derive(Debug)]
pub enum BgEvent {
    Refreshed {
        jobs: Result<Vec<Job>, String>,
        workers: Result<WorkersResponse, String>,
    },
    UploadProgress {
        filename: String,
        sent: u64,
        total: u64,
    },
    Submitted(Result<Job, String>),
    ResultLoaded {
        job: Job,
        result: Result<DownloadedResult, String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StatusKind {
    Info,
    Success,
    Error,
}

#[derive(Debug, Clone)]
pub struct StatusBanner {
    pub kind: StatusKind,
    pub text: String,
}

pub struct App {
    pub api_url: String,
    pub results_dir: PathBuf,
    pub tab: Tab,
    pub mode: InputMode,
    pub jobs: Vec<Job>,
    pub selected_job_id: Option<Uuid>,
    pub workers: Option<WorkersResponse>,
    pub api_connected: bool,
    pub api_error: Option<String>,
    pub last_refresh: Option<Instant>,
    pub poll_in_flight: bool,
    pub submitting: bool,
    pub upload_progress: Option<(String, u64, u64)>,
    pub downloading_result: bool,
    pub submit: SubmitForm,
    pub picker: Option<FilePicker>,
    pub result_view: Option<ResultView>,
    pub banner: Option<StatusBanner>,
    pub should_quit: bool,
}

impl App {
    pub fn new(api_url: String, results_dir: PathBuf) -> Self {
        Self {
            api_url,
            results_dir,
            tab: Tab::Queue,
            mode: InputMode::Normal,
            jobs: Vec::new(),
            selected_job_id: None,
            workers: None,
            api_connected: false,
            api_error: None,
            last_refresh: None,
            poll_in_flight: false,
            submitting: false,
            upload_progress: None,
            downloading_result: false,
            submit: SubmitForm::default(),
            picker: None,
            result_view: None,
            banner: None,
            should_quit: false,
        }
    }

    pub fn selected_job(&self) -> Option<&Job> {
        let id = self.selected_job_id?;
        self.jobs.iter().find(|j| j.id == id)
    }

    pub fn selected_index(&self) -> Option<usize> {
        let id = self.selected_job_id?;
        self.jobs.iter().position(|j| j.id == id)
    }

    pub fn set_banner(&mut self, kind: StatusKind, text: impl Into<String>) {
        self.banner = Some(StatusBanner {
            kind,
            text: text.into(),
        });
    }

    pub fn handle_key(&mut self, key: KeyEvent) -> Option<Command> {
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
            self.should_quit = true;
            return Some(Command::Quit);
        }

        match self.mode {
            InputMode::Help => {
                if matches!(
                    key.code,
                    KeyCode::Esc | KeyCode::Char('?') | KeyCode::Char('q') | KeyCode::Enter
                ) {
                    self.mode = InputMode::Normal;
                }
                None
            }
            InputMode::FilePicker => self.handle_picker_key(key),
            InputMode::Editing => self.handle_editing_key(key),
            InputMode::Normal => self.handle_normal_key(key),
        }
    }

    fn handle_picker_key(&mut self, key: KeyEvent) -> Option<Command> {
        let Some(ref mut picker) = self.picker else {
            self.mode = InputMode::Normal;
            return None;
        };
        match key.code {
            KeyCode::Esc => {
                self.picker = None;
                self.mode = InputMode::Normal;
            }
            KeyCode::Up | KeyCode::Char('k') => picker.move_up(),
            KeyCode::Down | KeyCode::Char('j') => picker.move_down(),
            KeyCode::Backspace | KeyCode::Left | KeyCode::Char('h') => picker.go_parent(),
            KeyCode::Char('a') => picker.toggle_audio_filter(),
            KeyCode::Enter | KeyCode::Right | KeyCode::Char('l') => {
                if let Some(chosen) = picker.activate_selected() {
                    self.submit.file_path = chosen.display().to_string();
                    self.picker = None;
                    self.mode = InputMode::Normal;
                    self.set_banner(
                        StatusKind::Info,
                        format!("Selected {}", chosen.display()),
                    );
                }
            }
            _ => {}
        }
        None
    }

    fn handle_editing_key(&mut self, key: KeyEvent) -> Option<Command> {
        match key.code {
            KeyCode::Esc | KeyCode::Enter => {
                self.mode = InputMode::Normal;
            }
            KeyCode::Backspace => {
                if let Some(buf) = self.submit.active_text_mut() {
                    buf.pop();
                }
            }
            KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                if let Some(buf) = self.submit.active_text_mut() {
                    buf.push(c);
                }
            }
            _ => {}
        }
        None
    }

    fn handle_normal_key(&mut self, key: KeyEvent) -> Option<Command> {
        match key.code {
            KeyCode::Char('q') => {
                self.should_quit = true;
                return Some(Command::Quit);
            }
            KeyCode::Char('?') => {
                self.mode = InputMode::Help;
                return None;
            }
            KeyCode::Char('1') => {
                self.tab = Tab::Queue;
                return None;
            }
            KeyCode::Char('2') => {
                self.tab = Tab::Submit;
                return None;
            }
            KeyCode::Char('3') => {
                self.tab = Tab::Result;
                return None;
            }
            KeyCode::Char('4') => {
                self.tab = Tab::System;
                return None;
            }
            KeyCode::Tab => {
                self.tab = self.tab.next();
                return None;
            }
            KeyCode::BackTab => {
                self.tab = self.tab.prev();
                return None;
            }
            KeyCode::Char('r') => {
                if !self.poll_in_flight {
                    self.poll_in_flight = true;
                    return Some(Command::RefreshAll);
                }
                return None;
            }
            _ => {}
        }

        match self.tab {
            Tab::Queue => self.handle_queue_key(key),
            Tab::Submit => self.handle_submit_key(key),
            Tab::Result => self.handle_result_key(key),
            Tab::System => None,
        }
    }

    fn handle_queue_key(&mut self, key: KeyEvent) -> Option<Command> {
        match key.code {
            KeyCode::Up | KeyCode::Char('k') => self.move_job_selection(-1),
            KeyCode::Down | KeyCode::Char('j') => self.move_job_selection(1),
            KeyCode::Char('g') => {
                if let Some(first) = self.jobs.first() {
                    self.selected_job_id = Some(first.id);
                }
            }
            KeyCode::Char('G') => {
                if let Some(last) = self.jobs.last() {
                    self.selected_job_id = Some(last.id);
                }
            }
            KeyCode::Char('n') => {
                self.tab = Tab::Submit;
            }
            KeyCode::Enter => {
                if let Some(job) = self.selected_job().cloned() {
                    return self.open_job_result(job);
                }
            }
            _ => {}
        }
        None
    }

    fn open_job_result(&mut self, job: Job) -> Option<Command> {
        if job.status != JobStatus::Done {
            self.set_banner(
                StatusKind::Info,
                format!(
                    "Job {} is {:?} — result available once done",
                    short_id(job.id),
                    job.status
                ),
            );
            return None;
        }
        self.tab = Tab::Result;
        if let Some(ref existing) = self.result_view {
            if existing.job.id == job.id {
                return None;
            }
        }
        self.downloading_result = true;
        self.set_banner(
            StatusKind::Info,
            format!("Fetching result for {}...", short_id(job.id)),
        );
        Some(Command::FetchResult(job))
    }

    fn move_job_selection(&mut self, delta: isize) {
        if self.jobs.is_empty() {
            self.selected_job_id = None;
            return;
        }
        let cur = self.selected_index().unwrap_or(0) as isize;
        let next = (cur + delta).clamp(0, self.jobs.len() as isize - 1) as usize;
        self.selected_job_id = Some(self.jobs[next].id);
    }

    fn handle_submit_key(&mut self, key: KeyEvent) -> Option<Command> {
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('s') {
            return self.try_submit();
        }
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('f') {
            self.open_picker();
            return None;
        }

        match key.code {
            KeyCode::Down | KeyCode::Char('j') => self.submit.next_field(),
            KeyCode::Up | KeyCode::Char('k') => self.submit.prev_field(),
            KeyCode::Left | KeyCode::Char('h') => match self.submit.focused_field() {
                SubmitField::JobType => self.submit.cycle_job_type(false),
                SubmitField::Model if self.submit.job_type == JobType::Transcribe => {
                    SubmitForm::cycle_option(&mut self.submit.model, WHISPER_MODELS, false);
                }
                SubmitField::Language => {
                    SubmitForm::cycle_option(&mut self.submit.language, LANGUAGES, false);
                }
                _ => {}
            },
            KeyCode::Right | KeyCode::Char('l') => match self.submit.focused_field() {
                SubmitField::JobType => self.submit.cycle_job_type(true),
                SubmitField::Model if self.submit.job_type == JobType::Transcribe => {
                    SubmitForm::cycle_option(&mut self.submit.model, WHISPER_MODELS, true);
                }
                SubmitField::Language => {
                    SubmitForm::cycle_option(&mut self.submit.language, LANGUAGES, true);
                }
                _ => {}
            },
            KeyCode::Char('e') => {
                if self.submit.active_text_mut().is_some() {
                    self.mode = InputMode::Editing;
                }
            }
            KeyCode::Char('f') => {
                if self.submit.job_type == JobType::Transcribe {
                    self.open_picker();
                }
            }
            KeyCode::Enter | KeyCode::Char(' ') => match self.submit.focused_field() {
                SubmitField::JobType => self.submit.cycle_job_type(true),
                SubmitField::FilePath => self.open_picker(),
                SubmitField::Model | SubmitField::Language | SubmitField::PromptOrText => {
                    self.mode = InputMode::Editing;
                }
                SubmitField::SubmitButton => return self.try_submit(),
            },
            _ => {}
        }
        None
    }

    fn open_picker(&mut self) {
        let start = if self.submit.file_path.trim().is_empty() {
            std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
        } else {
            PathBuf::from(self.submit.file_path.trim())
        };
        self.picker = Some(FilePicker::open(start));
        self.mode = InputMode::FilePicker;
    }

    fn try_submit(&mut self) -> Option<Command> {
        if self.submitting {
            self.set_banner(StatusKind::Info, "Submission already in progress...");
            return None;
        }
        match self.submit.job_type {
            JobType::Transcribe => {
                let raw = self.submit.file_path.trim();
                if raw.is_empty() {
                    self.set_banner(StatusKind::Error, "Choose an audio file first (Enter or f)");
                    return None;
                }
                let path = PathBuf::from(raw);
                if !path.is_file() {
                    self.set_banner(
                        StatusKind::Error,
                        format!("File not found: {}", path.display()),
                    );
                    return None;
                }
                let model = if self.submit.model.trim().is_empty() {
                    WHISPER_MODELS[0].to_string()
                } else {
                    self.submit.model.trim().to_string()
                };
                let language = if self.submit.language.trim().is_empty() {
                    "auto".to_string()
                } else {
                    self.submit.language.trim().to_string()
                };
                self.submitting = true;
                self.upload_progress = Some((
                    path.file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("file")
                        .to_string(),
                    0,
                    0,
                ));
                self.set_banner(StatusKind::Info, "Uploading input file...");
                Some(Command::SubmitTranscribe {
                    file_path: path,
                    model,
                    language,
                })
            }
            JobType::Image | JobType::Tts | JobType::Music => {
                let text = self.submit.prompt.trim();
                if text.is_empty() {
                    self.set_banner(StatusKind::Error, "Enter a prompt/text before submitting");
                    return None;
                }
                let params = match self.submit.job_type {
                    JobType::Tts => json!({ "text": text, "model": self.submit.model.trim() }),
                    _ => json!({ "prompt": text, "model": self.submit.model.trim() }),
                };
                self.submitting = true;
                self.set_banner(StatusKind::Info, "Submitting job...");
                Some(Command::SubmitGeneric(SubmitJobRequest {
                    job_type: self.submit.job_type,
                    params,
                    input_key: None,
                }))
            }
        }
    }

    fn handle_result_key(&mut self, key: KeyEvent) -> Option<Command> {
        let Some(ref mut view) = self.result_view else {
            return None;
        };
        match key.code {
            KeyCode::Down | KeyCode::Char('j') => {
                view.scroll = view.scroll.saturating_add(1);
            }
            KeyCode::Up | KeyCode::Char('k') => {
                view.scroll = view.scroll.saturating_sub(1);
            }
            KeyCode::PageDown => {
                view.scroll = view.scroll.saturating_add(10);
            }
            KeyCode::PageUp => {
                view.scroll = view.scroll.saturating_sub(10);
            }
            KeyCode::Char('g') => {
                view.scroll = 0;
            }
            KeyCode::Char('t') => {
                view.show_segments = !view.show_segments;
                view.scroll = 0;
            }
            KeyCode::Char('s') => {
                let job = view.job.clone();
                self.downloading_result = true;
                return Some(Command::FetchResult(job));
            }
            _ => {}
        }
        None
    }

    pub fn apply_bg_event(&mut self, ev: BgEvent) {
        match ev {
            BgEvent::Refreshed { jobs, workers } => {
                self.poll_in_flight = false;
                self.last_refresh = Some(Instant::now());
                match jobs {
                    Ok(list) => {
                        self.api_connected = true;
                        self.api_error = None;
                        self.update_jobs(list);
                    }
                    Err(e) => {
                        self.api_connected = false;
                        self.api_error = Some(e);
                    }
                }
                if let Ok(w) = workers {
                    self.workers = Some(w);
                }
            }
            BgEvent::UploadProgress {
                filename,
                sent,
                total,
            } => {
                self.upload_progress = Some((filename, sent, total));
            }
            BgEvent::Submitted(res) => {
                self.submitting = false;
                self.upload_progress = None;
                match res {
                    Ok(job) => {
                        let id = job.id;
                        self.jobs.retain(|j| j.id != id);
                        self.jobs.insert(0, job);
                        self.selected_job_id = Some(id);
                        self.tab = Tab::Queue;
                        self.set_banner(
                            StatusKind::Success,
                            format!("Queued job {}", short_id(id)),
                        );
                    }
                    Err(err) => {
                        self.set_banner(StatusKind::Error, err);
                    }
                }
            }
            BgEvent::ResultLoaded { job, result } => {
                self.downloading_result = false;
                match result {
                    Ok(downloaded) => {
                        let saved_path = save_local_copy(&self.results_dir, &downloaded);
                        let content = parse_result_content(&downloaded);
                        self.result_view = Some(ResultView {
                            job: job.clone(),
                            content,
                            saved_path: saved_path.as_ref().ok().cloned(),
                            show_segments: true,
                            scroll: 0,
                        });
                        match saved_path {
                            Ok(p) => self.set_banner(
                                StatusKind::Success,
                                format!("Saved result to {}", p.display()),
                            ),
                            Err(e) => self.set_banner(
                                StatusKind::Info,
                                format!("Loaded result (could not save locally: {e})"),
                            ),
                        }
                    }
                    Err(err) => {
                        self.set_banner(StatusKind::Error, err);
                    }
                }
            }
        }
    }

    fn update_jobs(&mut self, list: Vec<Job>) {
        let keep = self
            .selected_job_id
            .filter(|id| list.iter().any(|j| &j.id == id));
        self.jobs = list;
        self.selected_job_id = keep.or_else(|| self.jobs.first().map(|j| j.id));
    }

    pub fn status_counts(&self) -> [usize; 5] {
        let mut counts = [0usize; 5];
        for job in &self.jobs {
            match job.status {
                JobStatus::Queued => counts[0] += 1,
                JobStatus::Running => counts[1] += 1,
                JobStatus::Done => counts[2] += 1,
                JobStatus::Failed => counts[3] += 1,
                JobStatus::Cancelled => counts[4] += 1,
            }
        }
        counts
    }
}

fn save_local_copy(dir: &Path, dl: &DownloadedResult) -> Result<PathBuf, std::io::Error> {
    std::fs::create_dir_all(dir)?;
    let safe_name = Path::new(&dl.filename)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("result.bin");
    let dest = dir.join(safe_name);
    std::fs::write(&dest, &dl.bytes)?;
    Ok(dest)
}

fn parse_result_content(dl: &DownloadedResult) -> ResultContent {
    if dl.content_type.contains("json") || dl.filename.ends_with(".json") {
        if let Ok(tr) = serde_json::from_slice::<TranscriptResult>(&dl.bytes) {
            if !tr.text.is_empty() || !tr.segments.is_empty() {
                return ResultContent::Transcript(tr);
            }
        }
        if let Ok(val) = serde_json::from_slice::<serde_json::Value>(&dl.bytes) {
            if let Ok(pretty) = serde_json::to_string_pretty(&val) {
                return ResultContent::Text(pretty);
            }
        }
    }
    if dl.content_type.starts_with("text/") {
        if let Ok(text) = String::from_utf8(dl.bytes.clone()) {
            return ResultContent::Text(text);
        }
    }
    ResultContent::Binary {
        content_type: dl.content_type.clone(),
        bytes: dl.bytes.len(),
        filename: dl.filename.clone(),
    }
}

pub fn short_id(id: Uuid) -> String {
    id.to_string().chars().take(8).collect()
}

pub fn format_timestamp(secs: f64) -> String {
    let total = secs.max(0.0);
    let mins = (total / 60.0).floor() as u64;
    let rem = total - (mins as f64 * 60.0);
    format!("{mins:02}:{rem:04.1}")
}

pub fn format_bytes(bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    const MIB: f64 = 1024.0 * 1024.0;
    const GIB: f64 = 1024.0 * 1024.0 * 1024.0;
    let b = bytes as f64;
    if b >= GIB {
        format!("{:.2} GiB", b / GIB)
    } else if b >= MIB {
        format!("{:.1} MiB", b / MIB)
    } else if b >= KIB {
        format!("{:.1} KiB", b / KIB)
    } else {
        format!("{bytes} B")
    }
}

pub fn format_relative_time(ts: DateTime<Utc>, now: DateTime<Utc>) -> String {
    let delta = now.signed_duration_since(ts).num_seconds().max(0);
    if delta < 60 {
        format!("{delta}s ago")
    } else if delta < 3600 {
        format!("{}m ago", delta / 60)
    } else if delta < 86_400 {
        format!("{}h ago", delta / 3600)
    } else {
        format!("{}d ago", delta / 86_400)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpuq_types::{WorkerInfo, WorkersResponse};

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn sample_job(status: JobStatus) -> Job {
        let mut job = Job::new(
            JobType::Transcribe,
            json!({"model": "large-v3-turbo"}),
            Some("inputs/a.wav".into()),
        );
        job.status = status;
        job
    }

    #[test]
    fn preserves_selected_job_across_refresh() {
        let mut app = App::new("http://localhost:8080".into(), PathBuf::from("/tmp/out"));
        let j1 = sample_job(JobStatus::Done);
        let j2 = sample_job(JobStatus::Running);
        let j3 = sample_job(JobStatus::Queued);

        app.apply_bg_event(BgEvent::Refreshed {
            jobs: Ok(vec![j1.clone(), j2.clone()]),
            workers: Ok(WorkersResponse {
                online: true,
                workers: vec![WorkerInfo {
                    name: "main-pc".into(),
                    loaded_model: Some("transcribe".into()),
                    data_mount_ok: Some(true),
                    ts: None,
                    job_types: vec!["transcribe".into()],
                    gpu: Some("RTX 4070 Ti".into()),
                    vram_used_mb: Some(1000),
                    vram_total_mb: Some(12282),
                    gpu_util: Some(15),
                }],
            }),
        });
        // Move to second job.
        app.handle_key(key(KeyCode::Down));
        assert_eq!(app.selected_job_id, Some(j2.id));

        // New job j3 arrives at front; selection stays on j2.
        app.apply_bg_event(BgEvent::Refreshed {
            jobs: Ok(vec![j3, j1, j2.clone()]),
            workers: Err("ignored".into()),
        });
        assert_eq!(app.selected_job_id, Some(j2.id));
    }

    #[test]
    fn opens_done_job_and_parses_transcript() {
        let out_dir = std::env::temp_dir().join(format!("gpuq-app-out-{}", Uuid::new_v4()));
        let mut app = App::new("http://localhost:8080".into(), out_dir.clone());
        let job = sample_job(JobStatus::Done);
        app.jobs = vec![job.clone()];
        app.selected_job_id = Some(job.id);

        let cmd = app.handle_key(key(KeyCode::Enter));
        assert!(matches!(cmd, Some(Command::FetchResult(_))));
        assert_eq!(app.tab, Tab::Result);

        let payload = br#"{"language":"en","duration":3.2,"text":"hello gpuq","segments":[{"start":0.0,"end":3.2,"text":"hello gpuq"}]}"#;
        app.apply_bg_event(BgEvent::ResultLoaded {
            job: job.clone(),
            result: Ok(DownloadedResult {
                bytes: payload.to_vec(),
                content_type: "application/json".into(),
                filename: format!("{}.json", job.id),
            }),
        });
        let view = app.result_view.as_ref().unwrap();
        assert!(matches!(view.content, ResultContent::Transcript(_)));
        assert!(view.saved_path.as_ref().unwrap().exists());

        let _ = std::fs::remove_dir_all(&out_dir);
    }

    #[test]
    fn tab_and_help_shortcuts_work() {
        let mut app = App::new("http://localhost:8080".into(), PathBuf::from("/tmp"));
        app.handle_key(key(KeyCode::Tab));
        assert_eq!(app.tab, Tab::Submit);
        app.handle_key(key(KeyCode::Char('?')));
        assert_eq!(app.mode, InputMode::Help);
        app.handle_key(key(KeyCode::Esc));
        assert_eq!(app.mode, InputMode::Normal);
        app.handle_key(key(KeyCode::Char('q')));
        assert!(app.should_quit);
    }
}
