use std::{
    collections::{HashSet, VecDeque},
    path::{Path, PathBuf},
    time::Instant,
};

use chrono::{DateTime, Utc};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use gpuq_types::{
    BulkDeleteResponse, DeleteJobResponse, Job, JobStatus, JobType, SubmitJobRequest,
    TranscriptResult, WorkersResponse,
};
use ratatui_image::{picker::Picker, protocol::StatefulProtocol};
use serde_json::json;
use uuid::Uuid;

use crate::{
    audio::{open_externally, parse_wav_metadata, AudioPlayer, WavMetadata},
    client::DownloadedResult,
    config::save_theme_to_config,
    picker::FilePicker,
    theme::ThemePreset,
};

const WHISPER_MODELS: &[&str] = &[
    "large-v3-turbo",
    "large-v3",
    "medium",
    "small",
    "base",
    "tiny",
];
const LANGUAGES: &[&str] = &["auto", "en", "hi", "es", "fr", "de", "ja", "zh"];
const IMAGE_MODELS: &[&str] = &["flux-schnell", "sdxl", "flux-dev", "sd3.5-medium"];
const IMAGE_SIZES: &[&str] = &["1024x1024", "1152x896", "896x1152", "1280x720", "720x1280"];
const TTS_MODELS: &[&str] = &["kokoro-82m"];
const TTS_VOICES: &[&str] = &[
    "af_heart",
    "af_bella",
    "af_nicole",
    "am_adam",
    "am_michael",
    "bf_emma",
    "bm_george",
];
const TTS_SPEEDS: &[&str] = &["0.8", "1.0", "1.1", "1.25", "1.5"];
const MUSIC_MODELS: &[&str] = &[
    "musicgen-stereo-medium",
    "musicgen-stereo-small",
    "musicgen-stereo-large",
    "stable-audio-open",
];
const MUSIC_DURATIONS: &[&str] = &["5", "10", "15", "20", "30"];
const MAX_SSE_WATCHES: usize = 4;
const GPU_HISTORY_LEN: usize = 60;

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
            Self::Queue => " 1 Queue ",
            Self::Submit => " 2 Submit ",
            Self::Result => " 3 Result ",
            Self::System => " 4 System ",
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
pub enum QueueFilter {
    All,
    Active,
    Done,
    Failed,
}

impl QueueFilter {
    pub fn next(self) -> Self {
        match self {
            Self::All => Self::Active,
            Self::Active => Self::Done,
            Self::Done => Self::Failed,
            Self::Failed => Self::All,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Active => "Active",
            Self::Done => "Done",
            Self::Failed => "Failed/Cancelled",
        }
    }

    pub fn matches(self, job: &Job) -> bool {
        match self {
            Self::All => true,
            Self::Active => matches!(job.status, JobStatus::Queued | JobStatus::Running),
            Self::Done => job.status == JobStatus::Done,
            Self::Failed => matches!(job.status, JobStatus::Failed | JobStatus::Cancelled),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfirmAction {
    CancelOrTerminate { job_id: Uuid, is_running: bool },
    PurgeJob { job_id: Uuid, has_files: bool },
    BulkClear,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueueFocus {
    List,
    Inspector,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InspectorTab {
    Summary,
    Params,
}

impl InspectorTab {
    pub fn toggle(self) -> Self {
        match self {
            Self::Summary => Self::Params,
            Self::Params => Self::Summary,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputMode {
    Normal,
    Editing,
    Search,
    FilePicker,
    ThemePicker,
    Help,
    Confirm(ConfirmAction),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubmitField {
    JobType,
    FilePath,
    Model,
    Language,
    PromptOrText,
    Steps,
    Size,
    Voice,
    Speed,
    Duration,
    Seed,
    SubmitButton,
}

#[derive(Debug, Clone)]
pub struct SubmitForm {
    pub job_type: JobType,
    pub file_path: String,
    pub model: String,
    pub language: String,
    pub prompt: String,
    pub steps: String,
    pub size: String,
    pub voice: String,
    pub speed: String,
    pub duration: String,
    pub seed: String,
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
            steps: "4".to_string(),
            size: IMAGE_SIZES[0].to_string(),
            voice: TTS_VOICES[0].to_string(),
            speed: "1.0".to_string(),
            duration: "10".to_string(),
            seed: String::new(),
            focus: 1,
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
            JobType::Image => vec![
                SubmitField::JobType,
                SubmitField::PromptOrText,
                SubmitField::Model,
                SubmitField::Steps,
                SubmitField::Size,
                SubmitField::Seed,
                SubmitField::SubmitButton,
            ],
            JobType::Tts => vec![
                SubmitField::JobType,
                SubmitField::PromptOrText,
                SubmitField::Model,
                SubmitField::Voice,
                SubmitField::Speed,
                SubmitField::SubmitButton,
            ],
            JobType::Music => vec![
                SubmitField::JobType,
                SubmitField::PromptOrText,
                SubmitField::Model,
                SubmitField::Duration,
                SubmitField::Seed,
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

    fn set_job_type(&mut self, job_type: JobType) {
        self.job_type = job_type;
        self.model = match self.job_type {
            JobType::Transcribe => WHISPER_MODELS[0].to_string(),
            JobType::Image => IMAGE_MODELS[0].to_string(),
            JobType::Tts => TTS_MODELS[0].to_string(),
            JobType::Music => MUSIC_MODELS[0].to_string(),
        };
        if self.job_type == JobType::Image {
            self.steps = default_image_steps(&self.model).to_string();
        }
        let len = self.fields().len();
        if self.focus >= len {
            self.focus = len - 1;
        }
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
        self.set_job_type(JobType::ALL[next]);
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

    fn cycle_model(&mut self, forward: bool) {
        let presets = match self.job_type {
            JobType::Transcribe => WHISPER_MODELS,
            JobType::Image => IMAGE_MODELS,
            JobType::Tts => TTS_MODELS,
            JobType::Music => MUSIC_MODELS,
        };
        Self::cycle_option(&mut self.model, presets, forward);
        if self.job_type == JobType::Image {
            self.steps = default_image_steps(&self.model).to_string();
        }
    }

    fn active_text_mut(&mut self) -> Option<&mut String> {
        match self.focused_field() {
            SubmitField::FilePath => Some(&mut self.file_path),
            SubmitField::Model => Some(&mut self.model),
            SubmitField::Language => Some(&mut self.language),
            SubmitField::PromptOrText => Some(&mut self.prompt),
            SubmitField::Steps => Some(&mut self.steps),
            SubmitField::Size => Some(&mut self.size),
            SubmitField::Voice => Some(&mut self.voice),
            SubmitField::Speed => Some(&mut self.speed),
            SubmitField::Duration => Some(&mut self.duration),
            SubmitField::Seed => Some(&mut self.seed),
            SubmitField::JobType | SubmitField::SubmitButton => None,
        }
    }

    pub fn load_from_job(&mut self, job: &Job) {
        self.set_job_type(job.job_type);
        if let Some(m) = job.params.get("model").and_then(|v| v.as_str()) {
            self.model = m.to_string();
        }
        match job.job_type {
            JobType::Transcribe => {
                if let Some(lang) = job.params.get("language").and_then(|v| v.as_str()) {
                    self.language = lang.to_string();
                }
                self.focus = 1;
            }
            JobType::Image => {
                self.prompt = job
                    .params
                    .get("prompt")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                if let Some(steps) = job.params.get("steps").and_then(|v| v.as_i64()) {
                    self.steps = steps.to_string();
                }
                if let (Some(w), Some(h)) = (
                    job.params.get("width").and_then(|v| v.as_i64()),
                    job.params.get("height").and_then(|v| v.as_i64()),
                ) {
                    self.size = format!("{w}x{h}");
                }
                self.seed = job
                    .params
                    .get("seed")
                    .and_then(|v| v.as_i64())
                    .map(|s| s.to_string())
                    .unwrap_or_default();
                self.focus = 1;
            }
            JobType::Tts => {
                self.prompt = job
                    .params
                    .get("text")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                if let Some(voice) = job.params.get("voice").and_then(|v| v.as_str()) {
                    self.voice = voice.to_string();
                }
                if let Some(speed) = job.params.get("speed").and_then(|v| v.as_f64()) {
                    self.speed = format!("{speed}");
                }
                self.focus = 1;
            }
            JobType::Music => {
                self.prompt = job
                    .params
                    .get("prompt")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                if let Some(dur) = job.params.get("duration").and_then(|v| v.as_f64()) {
                    self.duration = format!("{dur}");
                }
                self.seed = job
                    .params
                    .get("seed")
                    .and_then(|v| v.as_i64())
                    .map(|s| s.to_string())
                    .unwrap_or_default();
                self.focus = 1;
            }
        }
    }
}

fn default_image_steps(model: &str) -> u32 {
    match model {
        "flux-schnell" => 4,
        "sdxl" => 30,
        _ => 28,
    }
}

pub enum ResultContent {
    Transcript(TranscriptResult),
    Text(String),
    Image {
        protocol: StatefulProtocol,
        width: u32,
        height: u32,
        bytes: usize,
        filename: String,
    },
    Audio {
        bytes: usize,
        filename: String,
        wav: Option<WavMetadata>,
    },
    Binary {
        content_type: String,
        bytes: usize,
        filename: String,
    },
}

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
    CancelJob {
        id: Uuid,
        terminate: bool,
    },
    PurgeJob {
        id: Uuid,
        delete_files: bool,
    },
    BulkDelete {
        scope: &'static str,
        delete_files: bool,
    },
    Quit,
}

#[derive(Debug)]
pub enum BgEvent {
    Refreshed {
        jobs: Result<Vec<Job>, String>,
        workers: Result<WorkersResponse, String>,
    },
    JobStreamUpdate(Job),
    JobStreamEnded(Uuid),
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
    Cancelled(Result<Job, String>),
    Purged(Result<DeleteJobResponse, String>),
    BulkDeleted(Result<BulkDeleteResponse, String>),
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

/// Clamp a byte offset onto a valid UTF-8 character boundary within `s`.
pub fn clamp_cursor(s: &str, cursor: usize) -> usize {
    let mut pos = cursor.min(s.len());
    while pos > 0 && !s.is_char_boundary(pos) {
        pos -= 1;
    }
    pos
}

fn prev_char_boundary(s: &str, cursor: usize) -> usize {
    let pos = clamp_cursor(s, cursor);
    s[..pos].char_indices().next_back().map_or(0, |(i, _)| i)
}

fn next_char_boundary(s: &str, cursor: usize) -> usize {
    let pos = clamp_cursor(s, cursor);
    match s[pos..].chars().next() {
        Some(ch) => pos + ch.len_utf8(),
        None => s.len(),
    }
}

fn prev_word_boundary(s: &str, cursor: usize) -> usize {
    let pos = clamp_cursor(s, cursor);
    let mut iter = s[..pos].char_indices().rev().peekable();
    while iter.peek().is_some_and(|&(_, ch)| ch.is_whitespace()) {
        iter.next();
    }
    let mut start = 0;
    for (idx, ch) in iter {
        if ch.is_whitespace() {
            break;
        }
        start = idx;
    }
    start
}

fn next_word_boundary(s: &str, cursor: usize) -> usize {
    let pos = clamp_cursor(s, cursor);
    let mut iter = s[pos..].char_indices().peekable();
    while iter.peek().is_some_and(|&(_, ch)| ch.is_whitespace()) {
        iter.next();
    }
    while let Some(&(idx, ch)) = iter.peek() {
        if ch.is_whitespace() {
            return pos + idx;
        }
        iter.next();
    }
    s.len()
}

/// Apply cursor movement, readline deletion shortcuts, and text insertion to `buf`.
/// Returns `true` if `buf` was modified.
fn apply_text_edit(buf: &mut String, cursor: &mut usize, key: KeyEvent) -> bool {
    *cursor = clamp_cursor(buf, *cursor);
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let alt = key.modifiers.contains(KeyModifiers::ALT);
    let word_mod = ctrl || alt;

    match key.code {
        KeyCode::Left if word_mod => *cursor = prev_word_boundary(buf, *cursor),
        KeyCode::Right if word_mod => *cursor = next_word_boundary(buf, *cursor),
        KeyCode::Char('b') if alt => *cursor = prev_word_boundary(buf, *cursor),
        KeyCode::Char('f') if alt => *cursor = next_word_boundary(buf, *cursor),
        KeyCode::Left => *cursor = prev_char_boundary(buf, *cursor),
        KeyCode::Right => *cursor = next_char_boundary(buf, *cursor),
        KeyCode::Home => *cursor = 0,
        KeyCode::End => *cursor = buf.len(),
        KeyCode::Char('a') if ctrl => *cursor = 0,
        KeyCode::Char('e') if ctrl => *cursor = buf.len(),
        KeyCode::Char('w') if ctrl => {
            let prev = prev_word_boundary(buf, *cursor);
            if prev < *cursor {
                buf.drain(prev..*cursor);
                *cursor = prev;
                return true;
            }
        }
        KeyCode::Backspace if word_mod => {
            let prev = prev_word_boundary(buf, *cursor);
            if prev < *cursor {
                buf.drain(prev..*cursor);
                *cursor = prev;
                return true;
            }
        }
        KeyCode::Delete if word_mod => {
            let next = next_word_boundary(buf, *cursor);
            if *cursor < next {
                buf.drain(*cursor..next);
                return true;
            }
        }
        KeyCode::Char('d') if alt => {
            let next = next_word_boundary(buf, *cursor);
            if *cursor < next {
                buf.drain(*cursor..next);
                return true;
            }
        }
        KeyCode::Char('u') if ctrl => {
            if *cursor > 0 {
                buf.drain(..*cursor);
                *cursor = 0;
                return true;
            }
        }
        KeyCode::Char('k') if ctrl => {
            if *cursor < buf.len() {
                buf.truncate(*cursor);
                return true;
            }
        }
        KeyCode::Backspace => {
            if *cursor > 0 {
                let prev = prev_char_boundary(buf, *cursor);
                buf.drain(prev..*cursor);
                *cursor = prev;
                return true;
            }
        }
        KeyCode::Char('h') if ctrl => {
            if *cursor > 0 {
                let prev = prev_char_boundary(buf, *cursor);
                buf.drain(prev..*cursor);
                *cursor = prev;
                return true;
            }
        }
        KeyCode::Delete => {
            if *cursor < buf.len() {
                let next = next_char_boundary(buf, *cursor);
                buf.drain(*cursor..next);
                return true;
            }
        }
        KeyCode::Char('d') if ctrl => {
            if *cursor < buf.len() {
                let next = next_char_boundary(buf, *cursor);
                buf.drain(*cursor..next);
                return true;
            }
        }
        KeyCode::Char(c) if !ctrl && !alt => {
            buf.insert(*cursor, c);
            *cursor += c.len_utf8();
            return true;
        }
        _ => {}
    }
    false
}

pub struct App {
    pub api_url: String,
    pub results_dir: PathBuf,
    pub theme_preset: ThemePreset,
    pub theme_save_path: Option<PathBuf>,
    pub theme_picker_idx: usize,
    pub theme_before_picker: Option<ThemePreset>,
    pub tab: Tab,
    pub mode: InputMode,
    pub queue_filter: QueueFilter,
    pub queue_focus: QueueFocus,
    pub inspector_tab: InspectorTab,
    pub inspector_scroll: u16,
    pub search_query: String,
    pub jobs: Vec<Job>,
    pub selected_job_id: Option<Uuid>,
    pub workers: Option<WorkersResponse>,
    pub gpu_util_history: VecDeque<u64>,
    pub vram_history: VecDeque<u64>,
    pub api_connected: bool,
    pub api_error: Option<String>,
    pub last_refresh: Option<Instant>,
    pub poll_in_flight: bool,
    pub submitting: bool,
    pub upload_progress: Option<(String, u64, u64)>,
    pub downloading_result: bool,
    pub active_sse_watches: HashSet<Uuid>,
    pub image_picker: Picker,
    pub audio: AudioPlayer,
    pub submit: SubmitForm,
    pub edit_cursor: usize,
    pub picker: Option<FilePicker>,
    pub result_view: Option<ResultView>,
    pub banner: Option<StatusBanner>,
    pub should_quit: bool,
}

impl App {
    pub fn new(
        api_url: String,
        results_dir: PathBuf,
        image_picker: Picker,
        theme_preset: ThemePreset,
    ) -> Self {
        Self {
            api_url,
            results_dir,
            theme_preset,
            theme_save_path: None,
            theme_picker_idx: theme_preset.index(),
            theme_before_picker: None,
            tab: Tab::Queue,
            mode: InputMode::Normal,
            queue_filter: QueueFilter::All,
            queue_focus: QueueFocus::List,
            inspector_tab: InspectorTab::Summary,
            inspector_scroll: 0,
            search_query: String::new(),
            jobs: Vec::new(),
            selected_job_id: None,
            workers: None,
            gpu_util_history: VecDeque::with_capacity(GPU_HISTORY_LEN),
            vram_history: VecDeque::with_capacity(GPU_HISTORY_LEN),
            api_connected: false,
            api_error: None,
            last_refresh: None,
            poll_in_flight: false,
            submitting: false,
            upload_progress: None,
            downloading_result: false,
            active_sse_watches: HashSet::new(),
            image_picker,
            audio: AudioPlayer::default(),
            submit: SubmitForm::default(),
            edit_cursor: 0,
            picker: None,
            result_view: None,
            banner: None,
            should_quit: false,
        }
    }

    pub fn with_theme_save_path(mut self, path: Option<PathBuf>) -> Self {
        self.theme_save_path = path;
        self
    }

    pub fn filtered_jobs(&self) -> Vec<&Job> {
        self.jobs
            .iter()
            .filter(|j| self.queue_filter.matches(j) && matches_search(j, &self.search_query))
            .collect()
    }

    pub fn selected_job(&self) -> Option<&Job> {
        let filtered = self.filtered_jobs();
        if let Some(id) = self.selected_job_id {
            if let Some(found) = filtered.iter().copied().find(|j| j.id == id) {
                return Some(found);
            }
        }
        filtered.first().copied()
    }

    pub fn selected_filtered_index(&self) -> Option<usize> {
        let filtered = self.filtered_jobs();
        if filtered.is_empty() {
            return None;
        }
        let id = self.selected_job_id?;
        filtered.iter().position(|j| j.id == id).or(Some(0))
    }

    pub fn set_banner(&mut self, kind: StatusKind, text: impl Into<String>) {
        self.banner = Some(StatusBanner {
            kind,
            text: text.into(),
        });
    }

    pub fn take_new_sse_targets(&mut self) -> Vec<Uuid> {
        let mut to_watch = Vec::new();
        for job in &self.jobs {
            if self.active_sse_watches.len() >= MAX_SSE_WATCHES {
                break;
            }
            if !job.status.is_terminal() && !self.active_sse_watches.contains(&job.id) {
                self.active_sse_watches.insert(job.id);
                to_watch.push(job.id);
            }
        }
        to_watch
    }

    pub fn handle_key(&mut self, key: KeyEvent) -> Option<Command> {
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
            self.audio.stop();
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
            InputMode::Confirm(action) => self.handle_confirm_key(action, key),
            InputMode::ThemePicker => self.handle_theme_picker_key(key),
            InputMode::FilePicker => self.handle_picker_key(key),
            InputMode::Editing => self.handle_editing_key(key),
            InputMode::Search => self.handle_search_key(key),
            InputMode::Normal => self.handle_normal_key(key),
        }
    }

    fn open_theme_picker(&mut self) {
        self.theme_before_picker = Some(self.theme_preset);
        self.theme_picker_idx = self.theme_preset.index();
        self.mode = InputMode::ThemePicker;
    }

    fn set_theme_picker_idx(&mut self, idx: usize) {
        let len = ThemePreset::ALL.len();
        self.theme_picker_idx = idx % len;
        self.theme_preset = ThemePreset::ALL[self.theme_picker_idx];
    }

    fn apply_and_save_theme(&mut self, preset: ThemePreset) {
        self.theme_preset = preset;
        if let Some(path) = &self.theme_save_path {
            match save_theme_to_config(path, preset) {
                Ok(()) => self.set_banner(
                    StatusKind::Success,
                    format!("Theme: {} (saved)", preset.label()),
                ),
                Err(err) => self.set_banner(
                    StatusKind::Error,
                    format!("Theme: {} (save failed: {err})", preset.label()),
                ),
            }
        } else {
            self.set_banner(StatusKind::Info, format!("Theme: {}", preset.label()));
        }
    }

    fn handle_theme_picker_key(&mut self, key: KeyEvent) -> Option<Command> {
        let len = ThemePreset::ALL.len();
        match key.code {
            KeyCode::Esc | KeyCode::Char('q') => {
                if let Some(prev) = self.theme_before_picker.take() {
                    self.theme_preset = prev;
                    self.theme_picker_idx = prev.index();
                }
                self.mode = InputMode::Normal;
            }
            KeyCode::Enter | KeyCode::Char(' ') => {
                let selected = ThemePreset::ALL[self.theme_picker_idx];
                self.theme_before_picker = None;
                self.mode = InputMode::Normal;
                self.apply_and_save_theme(selected);
            }
            KeyCode::Up | KeyCode::Char('k') | KeyCode::BackTab => {
                self.set_theme_picker_idx((self.theme_picker_idx + len - 1) % len);
            }
            KeyCode::Down | KeyCode::Char('j') | KeyCode::Tab | KeyCode::Char('T') => {
                self.set_theme_picker_idx((self.theme_picker_idx + 1) % len);
            }
            KeyCode::Char('t') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                self.set_theme_picker_idx((self.theme_picker_idx + 1) % len);
            }
            KeyCode::Home | KeyCode::Char('g') => {
                self.set_theme_picker_idx(0);
            }
            KeyCode::End | KeyCode::Char('G') => {
                self.set_theme_picker_idx(len.saturating_sub(1));
            }
            KeyCode::Char(c @ '1'..='9') => {
                let idx = (c as usize) - ('1' as usize);
                if idx < len {
                    self.set_theme_picker_idx(idx);
                }
            }
            _ => {}
        }
        None
    }

    fn handle_search_key(&mut self, key: KeyEvent) -> Option<Command> {
        match key.code {
            KeyCode::Enter => {
                self.mode = InputMode::Normal;
            }
            KeyCode::Esc => {
                self.search_query.clear();
                self.edit_cursor = 0;
                self.sync_filtered_selection();
                self.mode = InputMode::Normal;
            }
            _ => {
                if apply_text_edit(&mut self.search_query, &mut self.edit_cursor, key) {
                    self.sync_filtered_selection();
                }
            }
        }
        None
    }

    fn handle_confirm_key(&mut self, action: ConfirmAction, key: KeyEvent) -> Option<Command> {
        match (action, key.code) {
            (_, KeyCode::Esc | KeyCode::Char('n') | KeyCode::Char('N')) => {
                self.mode = InputMode::Normal;
                None
            }
            (
                ConfirmAction::CancelOrTerminate { job_id, .. },
                KeyCode::Char('y') | KeyCode::Char('Y') | KeyCode::Enter,
            ) => {
                self.mode = InputMode::Normal;
                self.set_banner(
                    StatusKind::Info,
                    format!("Cancelling job {}...", short_id(job_id)),
                );
                Some(Command::CancelJob {
                    id: job_id,
                    terminate: false,
                })
            }
            (
                ConfirmAction::CancelOrTerminate { job_id, .. },
                KeyCode::Char('t') | KeyCode::Char('T'),
            ) => {
                self.mode = InputMode::Normal;
                self.set_banner(
                    StatusKind::Info,
                    format!("Force terminating job {}...", short_id(job_id)),
                );
                Some(Command::CancelJob {
                    id: job_id,
                    terminate: true,
                })
            }
            (
                ConfirmAction::PurgeJob { job_id, .. },
                KeyCode::Char('y') | KeyCode::Char('Y') | KeyCode::Enter,
            ) => {
                self.mode = InputMode::Normal;
                self.set_banner(
                    StatusKind::Info,
                    format!("Deleting job {}...", short_id(job_id)),
                );
                Some(Command::PurgeJob {
                    id: job_id,
                    delete_files: false,
                })
            }
            (ConfirmAction::PurgeJob { job_id, .. }, KeyCode::Char('f') | KeyCode::Char('F')) => {
                self.mode = InputMode::Normal;
                self.set_banner(
                    StatusKind::Info,
                    format!("Deleting job {} and NAS files...", short_id(job_id)),
                );
                Some(Command::PurgeJob {
                    id: job_id,
                    delete_files: true,
                })
            }
            (ConfirmAction::BulkClear, KeyCode::Char('1')) => {
                self.mode = InputMode::Normal;
                self.set_banner(StatusKind::Info, "Deleting failed jobs...");
                Some(Command::BulkDelete {
                    scope: "failed",
                    delete_files: false,
                })
            }
            (ConfirmAction::BulkClear, KeyCode::Char('2')) => {
                self.mode = InputMode::Normal;
                self.set_banner(StatusKind::Info, "Deleting cancelled jobs...");
                Some(Command::BulkDelete {
                    scope: "cancelled",
                    delete_files: false,
                })
            }
            (ConfirmAction::BulkClear, KeyCode::Char('3')) => {
                self.mode = InputMode::Normal;
                self.set_banner(StatusKind::Info, "Deleting all finished jobs...");
                Some(Command::BulkDelete {
                    scope: "terminal",
                    delete_files: false,
                })
            }
            _ => None,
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
                    self.set_banner(StatusKind::Info, format!("Selected {}", chosen.display()));
                }
            }
            _ => {}
        }
        None
    }

    fn enter_editing_mode(&mut self) {
        if let Some(buf) = self.submit.active_text_mut() {
            self.edit_cursor = buf.len();
            self.mode = InputMode::Editing;
        }
    }

    fn handle_editing_key(&mut self, key: KeyEvent) -> Option<Command> {
        match key.code {
            KeyCode::Esc | KeyCode::Enter => {
                self.mode = InputMode::Normal;
            }
            _ => {
                let mut cursor = self.edit_cursor;
                if let Some(buf) = self.submit.active_text_mut() {
                    apply_text_edit(buf, &mut cursor, key);
                    self.edit_cursor = cursor;
                }
            }
        }
        None
    }

    fn handle_normal_key(&mut self, key: KeyEvent) -> Option<Command> {
        match key.code {
            KeyCode::Char('q') => {
                self.audio.stop();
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
            KeyCode::Char('t') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                let next = self.theme_preset.next();
                self.apply_and_save_theme(next);
                return None;
            }
            KeyCode::Char('T') => {
                self.open_theme_picker();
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
            KeyCode::Char('/') => {
                self.edit_cursor = self.search_query.len();
                self.mode = InputMode::Search;
            }
            KeyCode::Esc if !self.search_query.is_empty() => {
                self.search_query.clear();
                self.sync_filtered_selection();
            }
            KeyCode::Left | KeyCode::Char('h') => {
                self.queue_focus = QueueFocus::List;
            }
            KeyCode::Right | KeyCode::Char('l') => {
                self.queue_focus = QueueFocus::Inspector;
            }
            KeyCode::Char('[') | KeyCode::Char(']') => {
                self.inspector_tab = self.inspector_tab.toggle();
                self.inspector_scroll = 0;
            }
            KeyCode::Up | KeyCode::Char('k') => {
                if self.queue_focus == QueueFocus::Inspector {
                    self.inspector_scroll = self.inspector_scroll.saturating_sub(1);
                } else {
                    self.move_job_selection(-1);
                }
            }
            KeyCode::Down | KeyCode::Char('j') => {
                if self.queue_focus == QueueFocus::Inspector {
                    self.inspector_scroll = self.inspector_scroll.saturating_add(1);
                } else {
                    self.move_job_selection(1);
                }
            }
            KeyCode::Char('g') => {
                if self.queue_focus == QueueFocus::Inspector {
                    self.inspector_scroll = 0;
                } else if let Some(first) = self.filtered_jobs().first() {
                    self.selected_job_id = Some(first.id);
                    self.inspector_scroll = 0;
                }
            }
            KeyCode::Char('G') => {
                if let Some(last) = self.filtered_jobs().last() {
                    self.selected_job_id = Some(last.id);
                    self.inspector_scroll = 0;
                }
            }
            KeyCode::Char('f') => {
                self.queue_filter = self.queue_filter.next();
                self.sync_filtered_selection();
                self.set_banner(
                    StatusKind::Info,
                    format!("Filter: {}", self.queue_filter.label()),
                );
            }
            KeyCode::Char('n') => {
                self.tab = Tab::Submit;
            }
            KeyCode::Char('R') => {
                if let Some(job) = self.selected_job().cloned() {
                    self.submit.load_from_job(&job);
                    self.tab = Tab::Submit;
                    self.set_banner(
                        StatusKind::Info,
                        format!("Cloned parameters from job {}", short_id(job.id)),
                    );
                }
            }
            KeyCode::Char('c') => {
                if let Some(job) = self.selected_job().cloned() {
                    if job.status.is_terminal() {
                        self.set_banner(
                            StatusKind::Info,
                            format!(
                                "Job {} is already {:?} — press d to delete it",
                                short_id(job.id),
                                job.status
                            ),
                        );
                    } else {
                        self.mode = InputMode::Confirm(ConfirmAction::CancelOrTerminate {
                            job_id: job.id,
                            is_running: job.status == JobStatus::Running,
                        });
                    }
                }
            }
            KeyCode::Char('d') | KeyCode::Delete => {
                if let Some(job) = self.selected_job().cloned() {
                    let has_files = job.input_key.is_some() || job.result_key.is_some();
                    self.mode = InputMode::Confirm(ConfirmAction::PurgeJob {
                        job_id: job.id,
                        has_files,
                    });
                }
            }
            KeyCode::Char('X') => {
                if self.jobs.iter().any(|j| j.status.is_terminal()) {
                    self.mode = InputMode::Confirm(ConfirmAction::BulkClear);
                } else {
                    self.set_banner(StatusKind::Info, "No finished/failed jobs to clear");
                }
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
        self.audio.stop();
        self.downloading_result = true;
        self.set_banner(
            StatusKind::Info,
            format!("Fetching result for {}...", short_id(job.id)),
        );
        Some(Command::FetchResult(job))
    }

    fn move_job_selection(&mut self, delta: isize) {
        let filtered = self.filtered_jobs();
        if filtered.is_empty() {
            self.selected_job_id = None;
            self.inspector_scroll = 0;
            return;
        }
        let cur = self.selected_filtered_index().unwrap_or(0) as isize;
        let next = (cur + delta).clamp(0, filtered.len() as isize - 1) as usize;
        self.selected_job_id = Some(filtered[next].id);
        self.inspector_scroll = 0;
    }

    fn sync_filtered_selection(&mut self) {
        let filtered = self.filtered_jobs();
        let keep = self
            .selected_job_id
            .filter(|id| filtered.iter().any(|j| &j.id == id));
        self.selected_job_id = keep.or_else(|| filtered.first().map(|j| j.id));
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
            KeyCode::Left | KeyCode::Char('h') => self.cycle_focused_preset(false),
            KeyCode::Right | KeyCode::Char('l') => self.cycle_focused_preset(true),
            KeyCode::Char('e') => self.enter_editing_mode(),
            KeyCode::Char('f') => {
                if self.submit.job_type == JobType::Transcribe {
                    self.open_picker();
                }
            }
            KeyCode::Enter | KeyCode::Char(' ') => match self.submit.focused_field() {
                SubmitField::JobType => self.submit.cycle_job_type(true),
                SubmitField::FilePath => self.open_picker(),
                SubmitField::SubmitButton => return self.try_submit(),
                _ => self.enter_editing_mode(),
            },
            _ => {}
        }
        None
    }

    fn cycle_focused_preset(&mut self, forward: bool) {
        match self.submit.focused_field() {
            SubmitField::JobType => self.submit.cycle_job_type(forward),
            SubmitField::Model => self.submit.cycle_model(forward),
            SubmitField::Language => {
                SubmitForm::cycle_option(&mut self.submit.language, LANGUAGES, forward);
            }
            SubmitField::Size => {
                SubmitForm::cycle_option(&mut self.submit.size, IMAGE_SIZES, forward);
            }
            SubmitField::Voice => {
                SubmitForm::cycle_option(&mut self.submit.voice, TTS_VOICES, forward);
            }
            SubmitField::Speed => {
                SubmitForm::cycle_option(&mut self.submit.speed, TTS_SPEEDS, forward);
            }
            SubmitField::Duration => {
                SubmitForm::cycle_option(&mut self.submit.duration, MUSIC_DURATIONS, forward);
            }
            _ => {}
        }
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
            JobType::Image => {
                let prompt = self.submit.prompt.trim().to_string();
                if prompt.is_empty() {
                    self.set_banner(StatusKind::Error, "Enter a prompt before submitting");
                    return None;
                }
                let steps: i64 = match self.submit.steps.trim().parse() {
                    Ok(n) if (1..=100).contains(&n) => n,
                    _ => {
                        self.set_banner(StatusKind::Error, "Steps must be an integer (1..100)");
                        return None;
                    }
                };
                let (width, height) = match parse_dimensions(self.submit.size.trim()) {
                    Ok(dims) => dims,
                    Err(msg) => {
                        self.set_banner(StatusKind::Error, msg);
                        return None;
                    }
                };
                let mut params = json!({
                    "prompt": prompt,
                    "model": self.submit.model.trim(),
                    "steps": steps,
                    "width": width,
                    "height": height,
                });
                if !self.submit.seed.trim().is_empty() {
                    let seed: i64 = match self.submit.seed.trim().parse() {
                        Ok(s) => s,
                        Err(_) => {
                            self.set_banner(StatusKind::Error, "Seed must be an integer");
                            return None;
                        }
                    };
                    params["seed"] = json!(seed);
                }
                self.submitting = true;
                self.set_banner(StatusKind::Info, "Submitting image job...");
                Some(Command::SubmitGeneric(SubmitJobRequest {
                    job_type: JobType::Image,
                    params,
                    input_key: None,
                }))
            }
            JobType::Tts => {
                let text = self.submit.prompt.trim().to_string();
                if text.is_empty() {
                    self.set_banner(StatusKind::Error, "Enter text before submitting");
                    return None;
                }
                let speed = match self.submit.speed.trim().parse::<f64>() {
                    Ok(s) if s.is_finite() && (0.5..=2.0).contains(&s) => s,
                    _ => {
                        self.set_banner(StatusKind::Error, "Speed must be between 0.5 and 2.0");
                        return None;
                    }
                };
                let params = json!({
                    "text": text,
                    "model": self.submit.model.trim(),
                    "voice": self.submit.voice.trim(),
                    "speed": speed,
                });
                self.submitting = true;
                self.set_banner(StatusKind::Info, "Submitting TTS job...");
                Some(Command::SubmitGeneric(SubmitJobRequest {
                    job_type: JobType::Tts,
                    params,
                    input_key: None,
                }))
            }
            JobType::Music => {
                let prompt = self.submit.prompt.trim().to_string();
                if prompt.is_empty() {
                    self.set_banner(StatusKind::Error, "Enter a prompt before submitting");
                    return None;
                }
                let duration = match self.submit.duration.trim().parse::<f64>() {
                    Ok(d) if d.is_finite() && (1.0..=47.0).contains(&d) => d,
                    _ => {
                        self.set_banner(
                            StatusKind::Error,
                            "Duration must be between 1 and 47 seconds",
                        );
                        return None;
                    }
                };
                let mut params = json!({
                    "prompt": prompt,
                    "model": self.submit.model.trim(),
                    "duration": duration,
                });
                if !self.submit.seed.trim().is_empty() {
                    let seed: i64 = match self.submit.seed.trim().parse() {
                        Ok(s) => s,
                        Err(_) => {
                            self.set_banner(StatusKind::Error, "Seed must be an integer");
                            return None;
                        }
                    };
                    params["seed"] = json!(seed);
                }
                self.submitting = true;
                self.set_banner(StatusKind::Info, "Submitting music job...");
                Some(Command::SubmitGeneric(SubmitJobRequest {
                    job_type: JobType::Music,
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
                return None;
            }
            KeyCode::Up | KeyCode::Char('k') => {
                view.scroll = view.scroll.saturating_sub(1);
                return None;
            }
            KeyCode::PageDown => {
                view.scroll = view.scroll.saturating_add(10);
                return None;
            }
            KeyCode::PageUp => {
                view.scroll = view.scroll.saturating_sub(10);
                return None;
            }
            KeyCode::Char('g') => {
                view.scroll = 0;
                return None;
            }
            KeyCode::Char('t') => {
                view.show_segments = !view.show_segments;
                view.scroll = 0;
                return None;
            }
            KeyCode::Char('s') => {
                let job = view.job.clone();
                self.downloading_result = true;
                return Some(Command::FetchResult(job));
            }
            _ => {}
        }

        match key.code {
            KeyCode::Char(' ') | KeyCode::Char('p') => {
                let audio_target = match &view.content {
                    ResultContent::Audio { wav, .. } => Some((
                        view.saved_path.clone(),
                        wav.as_ref().map(|w| w.duration_secs),
                    )),
                    _ => None,
                };
                if let Some((saved_path, dur)) = audio_target {
                    if self.audio.is_active() {
                        match self.audio.toggle_pause() {
                            Ok(paused) => self.set_banner(
                                StatusKind::Info,
                                if paused {
                                    "Playback paused"
                                } else {
                                    "Playback resumed"
                                },
                            ),
                            Err(e) => self.set_banner(StatusKind::Error, e),
                        }
                    } else if let Some(path) = saved_path {
                        match self.audio.play(&path, dur) {
                            Ok(backend) => self
                                .set_banner(StatusKind::Success, format!("Playing via {backend}")),
                            Err(e) => self.set_banner(StatusKind::Error, e),
                        }
                    } else {
                        self.set_banner(StatusKind::Error, "Audio file not saved locally");
                    }
                }
            }
            KeyCode::Char('x') => {
                if self.audio.is_active() {
                    self.audio.stop();
                    self.set_banner(StatusKind::Info, "Playback stopped");
                }
            }
            KeyCode::Char('o') => {
                if let Some(path) = view.saved_path.clone() {
                    match open_externally(&path) {
                        Ok(()) => {
                            self.set_banner(StatusKind::Info, format!("Opened {}", path.display()))
                        }
                        Err(e) => self.set_banner(StatusKind::Error, e),
                    }
                }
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
                    if let Some(first) = w.workers.first() {
                        if let Some(util) = first.gpu_util {
                            push_history(&mut self.gpu_util_history, util);
                        }
                        if let (Some(used), Some(total)) = (first.vram_used_mb, first.vram_total_mb)
                        {
                            if total > 0 {
                                let pct = (used * 100 / total).min(100);
                                push_history(&mut self.vram_history, pct);
                            }
                        }
                    }
                    self.workers = Some(w);
                }
            }
            BgEvent::JobStreamUpdate(job) => {
                self.upsert_job(job);
            }
            BgEvent::JobStreamEnded(id) => {
                self.active_sse_watches.remove(&id);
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
                        let content = parse_result_content(&downloaded, &mut self.image_picker);
                        self.result_view = Some(ResultView {
                            job,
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
            BgEvent::Cancelled(res) => match res {
                Ok(job) => {
                    let id = job.id;
                    let status = job.status;
                    self.upsert_job(job);
                    self.set_banner(
                        StatusKind::Success,
                        format!("Job {} -> {:?}", short_id(id), status),
                    );
                }
                Err(err) => self.set_banner(StatusKind::Error, err),
            },
            BgEvent::Purged(res) => match res {
                Ok(del) => {
                    self.jobs.retain(|j| j.id != del.id);
                    if self.selected_job_id == Some(del.id) {
                        self.sync_filtered_selection();
                    }
                    if self
                        .result_view
                        .as_ref()
                        .is_some_and(|v| v.job.id == del.id)
                    {
                        self.audio.stop();
                        self.result_view = None;
                    }
                    let msg = if del.files_deleted {
                        format!("Deleted job {} and NAS files", short_id(del.id))
                    } else {
                        format!("Deleted job {} from queue", short_id(del.id))
                    };
                    self.set_banner(StatusKind::Success, msg);
                }
                Err(err) => self.set_banner(StatusKind::Error, err),
            },
            BgEvent::BulkDeleted(res) => match res {
                Ok(bulk) => {
                    self.set_banner(
                        StatusKind::Success,
                        format!("Cleared {} job(s); refreshing...", bulk.deleted),
                    );
                }
                Err(err) => self.set_banner(StatusKind::Error, err),
            },
        }
    }

    fn upsert_job(&mut self, job: Job) {
        if let Some(existing) = self.jobs.iter_mut().find(|j| j.id == job.id) {
            *existing = job;
        } else {
            self.jobs.insert(0, job);
        }
    }

    fn update_jobs(&mut self, list: Vec<Job>) {
        self.jobs = list;
        self.sync_filtered_selection();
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

fn parse_result_content(dl: &DownloadedResult, picker: &mut Picker) -> ResultContent {
    if dl.content_type.starts_with("image/")
        || dl.filename.ends_with(".png")
        || dl.filename.ends_with(".jpg")
        || dl.filename.ends_with(".jpeg")
        || dl.filename.ends_with(".webp")
    {
        if let Ok(dyn_img) = image::load_from_memory(&dl.bytes) {
            let width = dyn_img.width();
            let height = dyn_img.height();
            let protocol = picker.new_resize_protocol(dyn_img);
            return ResultContent::Image {
                protocol,
                width,
                height,
                bytes: dl.bytes.len(),
                filename: dl.filename.clone(),
            };
        }
    }
    if dl.content_type.starts_with("audio/")
        || dl.filename.ends_with(".wav")
        || dl.filename.ends_with(".mp3")
        || dl.filename.ends_with(".ogg")
        || dl.filename.ends_with(".flac")
    {
        return ResultContent::Audio {
            bytes: dl.bytes.len(),
            filename: dl.filename.clone(),
            wav: parse_wav_metadata(&dl.bytes),
        };
    }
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

fn parse_dimensions(raw: &str) -> Result<(i64, i64), &'static str> {
    let (w, h) = raw
        .split_once(['x', 'X'])
        .ok_or("Size must be WxH (e.g. 1024x1024)")?;
    let width: i64 = w.trim().parse().map_err(|_| "Width must be an integer")?;
    let height: i64 = h.trim().parse().map_err(|_| "Height must be an integer")?;
    if !(256..=1536).contains(&width)
        || !(256..=1536).contains(&height)
        || width % 8 != 0
        || height % 8 != 0
    {
        return Err("Width and height must be 256..1536 and divisible by 8");
    }
    Ok((width, height))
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

pub fn format_duration_short(secs: i64) -> String {
    let s = secs.max(0);
    if s < 60 {
        format!("{s}s")
    } else if s < 3600 {
        format!("{}m{}s", s / 60, s % 60)
    } else {
        format!("{}h{}m", s / 3600, (s % 3600) / 60)
    }
}

pub fn estimate_job_eta(job: &Job, now: DateTime<Utc>) -> Option<String> {
    if job.status != JobStatus::Running {
        return None;
    }
    let started = job.started_at?;
    let p = f64::from(job.progress);
    if !(0.02..0.995).contains(&p) {
        return None;
    }
    let elapsed = now.signed_duration_since(started).num_seconds().max(1) as f64;
    let rem = (elapsed * (1.0 - p) / p).round() as i64;
    Some(format!("~{}", format_duration_short(rem)))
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

fn push_history(buf: &mut VecDeque<u64>, val: u64) {
    if buf.len() >= GPU_HISTORY_LEN {
        buf.pop_front();
    }
    buf.push_back(val);
}

fn matches_search(job: &Job, query: &str) -> bool {
    let q = query.trim().to_ascii_lowercase();
    if q.is_empty() {
        return true;
    }
    let id_str = job.id.to_string().to_ascii_lowercase();
    let kind_str = job.job_type.as_str();
    let status_str = format!("{:?}", job.status).to_ascii_lowercase();
    let params_str = job.params.to_string().to_ascii_lowercase();
    let input_str = job.input_key.as_deref().unwrap_or("").to_ascii_lowercase();
    let result_str = job.result_key.as_deref().unwrap_or("").to_ascii_lowercase();
    let err_str = job.error.as_deref().unwrap_or("").to_ascii_lowercase();

    for token in q.split_whitespace() {
        if let Some(prefix) = token.strip_prefix('@') {
            if !kind_str.starts_with(prefix) {
                return false;
            }
            continue;
        }
        let hit = id_str.contains(token)
            || kind_str.contains(token)
            || status_str.contains(token)
            || params_str.contains(token)
            || input_str.contains(token)
            || result_str.contains(token)
            || err_str.contains(token);
        if !hit {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use gpuq_types::{WorkerInfo, WorkersResponse};
    use image::{DynamicImage, ImageFormat, RgbaImage};

    use super::*;

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn test_app() -> App {
        App::new(
            "http://localhost:8080".into(),
            PathBuf::from("/tmp/out"),
            Picker::halfblocks(),
            ThemePreset::default(),
        )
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
        let mut app = test_app();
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
                streams: vec![],
                dead_letter_count: 0,
            }),
        });
        assert_eq!(app.gpu_util_history.back(), Some(&15));
        app.handle_key(key(KeyCode::Down));
        assert_eq!(app.selected_job_id, Some(j2.id));

        app.apply_bg_event(BgEvent::Refreshed {
            jobs: Ok(vec![j3, j1, j2.clone()]),
            workers: Err("ignored".into()),
        });
        assert_eq!(app.selected_job_id, Some(j2.id));
    }

    #[test]
    fn opens_done_job_and_parses_transcript_and_image() {
        let out_dir = std::env::temp_dir().join(format!("gpuq-app-out-{}", Uuid::new_v4()));
        let mut app = App::new(
            "http://localhost:8080".into(),
            out_dir.clone(),
            Picker::halfblocks(),
            ThemePreset::default(),
        );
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

        // Also test PNG decoding into ResultContent::Image.
        let mut png_bytes = Vec::new();
        let dyn_img = DynamicImage::ImageRgba8(RgbaImage::new(8, 8));
        dyn_img
            .write_to(&mut Cursor::new(&mut png_bytes), ImageFormat::Png)
            .unwrap();
        let img_job = sample_job(JobStatus::Done);
        app.apply_bg_event(BgEvent::ResultLoaded {
            job: img_job.clone(),
            result: Ok(DownloadedResult {
                bytes: png_bytes,
                content_type: "image/png".into(),
                filename: format!("{}.png", img_job.id),
            }),
        });
        assert!(matches!(
            app.result_view.as_ref().unwrap().content,
            ResultContent::Image {
                width: 8,
                height: 8,
                ..
            }
        ));

        let _ = std::fs::remove_dir_all(&out_dir);
    }

    #[test]
    fn cancel_terminate_and_purge_modals_dispatch_commands() {
        let mut app = test_app();
        let running = sample_job(JobStatus::Running);
        let failed = sample_job(JobStatus::Failed);
        app.jobs = vec![running.clone(), failed.clone()];
        app.selected_job_id = Some(running.id);

        // Press 'c' -> opens CancelOrTerminate modal -> 't' force terminates.
        assert!(app.handle_key(key(KeyCode::Char('c'))).is_none());
        assert!(matches!(
            app.mode,
            InputMode::Confirm(ConfirmAction::CancelOrTerminate {
                is_running: true,
                ..
            })
        ));
        let cmd = app.handle_key(key(KeyCode::Char('t')));
        assert!(matches!(
            cmd,
            Some(Command::CancelJob {
                terminate: true,
                ..
            })
        ));

        // Move to failed job -> 'd' -> 'f' purges record + NAS files.
        app.handle_key(key(KeyCode::Down));
        assert_eq!(app.selected_job_id, Some(failed.id));
        app.handle_key(key(KeyCode::Char('d')));
        assert!(matches!(
            app.mode,
            InputMode::Confirm(ConfirmAction::PurgeJob { .. })
        ));
        let cmd = app.handle_key(key(KeyCode::Char('f')));
        assert!(matches!(
            cmd,
            Some(Command::PurgeJob {
                delete_files: true,
                ..
            })
        ));

        app.apply_bg_event(BgEvent::Purged(Ok(DeleteJobResponse {
            id: failed.id,
            purged: true,
            files_deleted: true,
        })));
        assert!(!app.jobs.iter().any(|j| j.id == failed.id));
    }

    #[test]
    fn clones_job_into_submit_form_and_builds_submissions() {
        let mut app = test_app();
        let mut img_job = Job::new(
            JobType::Image,
            json!({"prompt": "neon dragon", "model": "sdxl", "steps": 30, "width": 1024, "height": 1024, "seed": 7}),
            None,
        );
        img_job.status = JobStatus::Done;
        app.jobs = vec![img_job.clone()];
        app.selected_job_id = Some(img_job.id);

        app.handle_key(key(KeyCode::Char('R')));
        assert_eq!(app.tab, Tab::Submit);
        assert_eq!(app.submit.job_type, JobType::Image);
        assert_eq!(app.submit.model, "sdxl");
        assert_eq!(app.submit.prompt, "neon dragon");
        assert_eq!(app.submit.seed, "7");

        let cmd = app.try_submit().unwrap();
        assert!(matches!(cmd, Command::SubmitGeneric(_)));
    }

    #[test]
    fn search_focus_inspector_and_theme_switching_work() {
        let mut app = test_app();
        let tr = sample_job(JobStatus::Done);
        let mut img = Job::new(
            JobType::Image,
            json!({"prompt": "neon cyberpunk city", "model": "flux-schnell"}),
            None,
        );
        img.status = JobStatus::Running;
        app.jobs = vec![tr, img.clone()];
        app.selected_job_id = Some(img.id);

        // Search `@image neon` matches only the image job.
        app.handle_key(key(KeyCode::Char('/')));
        assert_eq!(app.mode, InputMode::Search);
        for ch in "@image neon".chars() {
            app.handle_key(key(KeyCode::Char(ch)));
        }
        app.handle_key(key(KeyCode::Enter));
        assert_eq!(app.mode, InputMode::Normal);
        assert_eq!(app.filtered_jobs().len(), 1);
        assert_eq!(app.filtered_jobs()[0].id, img.id);

        // Esc clears search in Normal mode.
        app.handle_key(key(KeyCode::Esc));
        assert!(app.search_query.is_empty());
        assert_eq!(app.filtered_jobs().len(), 2);

        // Focus switching & inspector sub-tabs.
        app.handle_key(key(KeyCode::Char('l')));
        assert_eq!(app.queue_focus, QueueFocus::Inspector);
        app.handle_key(key(KeyCode::Char(']')));
        assert_eq!(app.inspector_tab, InspectorTab::Params);
        app.handle_key(key(KeyCode::Char('j')));
        assert_eq!(app.inspector_scroll, 1);
        app.handle_key(key(KeyCode::Char('h')));
        assert_eq!(app.queue_focus, QueueFocus::List);

        // Quick theme cycling (`Ctrl+T`) and Theme Picker (`T`) with live preview + revert/save.
        let initial = app.theme_preset;
        app.handle_key(KeyEvent::new(KeyCode::Char('t'), KeyModifiers::CONTROL));
        assert_ne!(app.theme_preset, initial);

        let before_picker = app.theme_preset;
        app.handle_key(key(KeyCode::Char('T')));
        assert_eq!(app.mode, InputMode::ThemePicker);
        app.handle_key(key(KeyCode::Char('j')));
        assert_ne!(app.theme_preset, before_picker);
        app.handle_key(key(KeyCode::Esc));
        assert_eq!(app.mode, InputMode::Normal);
        assert_eq!(app.theme_preset, before_picker);
    }

    #[test]
    fn theme_picker_live_previews_and_persists_to_toml() {
        let dir = std::env::temp_dir().join(format!("gpuq-app-theme-{}", uuid::Uuid::new_v4()));
        let cfg_path = dir.join("config.toml");
        let mut app = test_app().with_theme_save_path(Some(cfg_path.clone()));
        assert_eq!(app.theme_preset, ThemePreset::CatppuccinMocha);

        app.handle_key(key(KeyCode::Char('T')));
        assert_eq!(app.mode, InputMode::ThemePicker);
        // Jump straight to Solarized Osaka (4th preset: key '4').
        app.handle_key(key(KeyCode::Char('4')));
        assert_eq!(app.theme_preset, ThemePreset::SolarizedOsaka);
        // Confirm selection -> persists to config.toml.
        app.handle_key(key(KeyCode::Enter));
        assert_eq!(app.mode, InputMode::Normal);
        assert_eq!(app.theme_preset, ThemePreset::SolarizedOsaka);
        let saved = std::fs::read_to_string(&cfg_path).unwrap();
        assert_eq!(saved, "theme = \"solarized-osaka\"\n");

        // Ctrl+T quick-cycles and persists immediately.
        app.handle_key(KeyEvent::new(KeyCode::Char('t'), KeyModifiers::CONTROL));
        assert_eq!(app.theme_preset, ThemePreset::Dracula);
        let saved = std::fs::read_to_string(&cfg_path).unwrap();
        assert_eq!(saved, "theme = \"dracula\"\n");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn editing_supports_cursor_navigation_and_readline_shortcuts() {
        let mut app = test_app();
        app.tab = Tab::Submit;
        app.submit.set_job_type(JobType::Image);
        // Move focus onto PromptOrText.
        while app.submit.focused_field() != SubmitField::PromptOrText {
            app.handle_key(key(KeyCode::Down));
        }
        app.handle_key(key(KeyCode::Char('e')));
        assert_eq!(app.mode, InputMode::Editing);

        for ch in "neon owl city".chars() {
            app.handle_key(key(KeyCode::Char(ch)));
        }
        assert_eq!(app.submit.prompt, "neon owl city");
        assert_eq!(app.edit_cursor, "neon owl city".len());

        // Move left by word (`Ctrl+Left`) and insert a word in the middle.
        app.handle_key(KeyEvent::new(KeyCode::Left, KeyModifiers::CONTROL));
        assert_eq!(app.edit_cursor, "neon owl ".len());
        for ch in "cyber ".chars() {
            app.handle_key(key(KeyCode::Char(ch)));
        }
        assert_eq!(app.submit.prompt, "neon owl cyber city");

        // Move left 1 char onto the space before "city" and delete it forward (`Delete`).
        app.handle_key(key(KeyCode::Left));
        app.handle_key(key(KeyCode::Delete)); // deletes ' ' before "city"
        assert_eq!(app.submit.prompt, "neon owl cybercity");

        // `End` + `Ctrl+W` deletes the whole word "cybercity".
        app.handle_key(key(KeyCode::End));
        app.handle_key(KeyEvent::new(KeyCode::Char('w'), KeyModifiers::CONTROL));
        assert_eq!(app.submit.prompt, "neon owl ");

        // `Home` + `Right` + `Ctrl+K` deletes from cursor to end.
        app.handle_key(key(KeyCode::Home));
        for _ in 0..4 {
            app.handle_key(key(KeyCode::Right));
        }
        app.handle_key(KeyEvent::new(KeyCode::Char('k'), KeyModifiers::CONTROL));
        assert_eq!(app.submit.prompt, "neon");

        // `Ctrl+U` clears the entire line before cursor.
        app.handle_key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL));
        assert_eq!(app.submit.prompt, "");
        assert_eq!(app.edit_cursor, 0);

        // Esc exits editing cleanly.
        app.handle_key(key(KeyCode::Esc));
        assert_eq!(app.mode, InputMode::Normal);
    }
}
