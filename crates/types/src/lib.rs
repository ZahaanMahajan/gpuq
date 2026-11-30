//! Shared job contract. The Python worker mirrors this in `worker/src/gpuq_worker/contract.py`.
//! Both sides are tested against `contracts/job.example.json` so drift fails CI.

use std::collections::HashMap;

use chrono::{DateTime, SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Bump on breaking changes to the wire format (also the API path prefix: `/v1`).
pub const SCHEMA_VERSION: u32 = 1;

/// Redis key helpers, so key names live in exactly one place per language.
pub mod keys {
    use super::{JobType, Uuid};

    pub const CONSUMER_GROUP: &str = "gpu-workers";
    pub const DEAD_LETTER_STREAM: &str = "jobs:dead";

    pub fn stream(t: JobType) -> String {
        format!("jobs:{}", t.as_str())
    }
    pub fn job(id: Uuid) -> String {
        format!("job:{id}")
    }
    pub fn events(id: Uuid) -> String {
        format!("job:{id}:events")
    }
    pub fn worker(name: &str) -> String {
        format!("worker:{name}")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobType {
    Transcribe,
    Image,
    Tts,
    Music,
}

impl JobType {
    pub const ALL: [JobType; 4] = [Self::Transcribe, Self::Image, Self::Tts, Self::Music];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Transcribe => "transcribe",
            Self::Image => "image",
            Self::Tts => "tts",
            Self::Music => "music",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobStatus {
    Queued,
    Running,
    Done,
    Failed,
    Cancelled,
}

impl JobStatus {
    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Done | Self::Failed | Self::Cancelled)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Job {
    pub id: Uuid,
    #[serde(rename = "type")]
    pub job_type: JobType,
    /// Handler-specific parameters (model, language, prompt, steps, seed ...).
    pub params: serde_json::Value,
    pub input_key: Option<String>,
    pub status: JobStatus,
    pub progress: f32,
    pub result_key: Option<String>,
    pub error: Option<String>,
    pub attempts: u32,
    pub created_at: DateTime<Utc>,
    pub started_at: Option<DateTime<Utc>>,
    pub finished_at: Option<DateTime<Utc>>,
}

impl Job {
    pub fn new(job_type: JobType, params: serde_json::Value, input_key: Option<String>) -> Self {
        Self {
            id: Uuid::new_v4(),
            job_type,
            params,
            input_key,
            status: JobStatus::Queued,
            progress: 0.0,
            result_key: None,
            error: None,
            attempts: 0,
            created_at: Utc::now(),
            started_at: None,
            finished_at: None,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct HashError(pub String);

impl std::fmt::Display for HashError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "invalid job hash: {}", self.0)
    }
}
impl std::error::Error for HashError {}

fn ts(t: DateTime<Utc>) -> String {
    t.to_rfc3339_opts(SecondsFormat::Secs, true)
}

impl Job {
    /// Fields as stored in the Redis hash `job:{id}`. `None` is stored as an empty string,
    /// matching what the Python worker writes.
    pub fn to_hash(&self) -> Vec<(&'static str, String)> {
        let status = serde_json::to_value(self.status).ok();
        let kind = serde_json::to_value(self.job_type).ok();
        vec![
            ("id", self.id.to_string()),
            (
                "type",
                kind.and_then(|v| v.as_str().map(String::from))
                    .unwrap_or_default(),
            ),
            ("params", self.params.to_string()),
            ("input_key", self.input_key.clone().unwrap_or_default()),
            (
                "status",
                status
                    .and_then(|v| v.as_str().map(String::from))
                    .unwrap_or_default(),
            ),
            ("progress", self.progress.to_string()),
            ("result_key", self.result_key.clone().unwrap_or_default()),
            ("error", self.error.clone().unwrap_or_default()),
            ("attempts", self.attempts.to_string()),
            ("created_at", ts(self.created_at)),
            ("started_at", self.started_at.map(ts).unwrap_or_default()),
            ("finished_at", self.finished_at.map(ts).unwrap_or_default()),
        ]
    }

    /// Parse a hash written by the API or the worker. The id comes from the key.
    pub fn from_hash(id: Uuid, h: &HashMap<String, String>) -> Result<Job, HashError> {
        let get = |k: &str| h.get(k).map(String::as_str).filter(|v| !v.is_empty());
        let req = |k: &str| get(k).ok_or_else(|| HashError(format!("missing field `{k}`")));
        let enum_of = |k: &str| -> Result<serde_json::Value, HashError> {
            Ok(serde_json::Value::String(req(k)?.to_string()))
        };
        let time = |k: &str| -> Result<Option<DateTime<Utc>>, HashError> {
            get(k)
                .map(|v| {
                    DateTime::parse_from_rfc3339(v)
                        .map(|d| d.with_timezone(&Utc))
                        .map_err(|e| HashError(format!("bad `{k}`: {e}")))
                })
                .transpose()
        };
        Ok(Job {
            id,
            job_type: serde_json::from_value(enum_of("type")?)
                .map_err(|e| HashError(format!("bad `type`: {e}")))?,
            params: match get("params") {
                Some(p) => {
                    serde_json::from_str(p).map_err(|e| HashError(format!("bad `params`: {e}")))?
                }
                None => serde_json::json!({}),
            },
            input_key: get("input_key").map(String::from),
            status: serde_json::from_value(enum_of("status")?)
                .map_err(|e| HashError(format!("bad `status`: {e}")))?,
            progress: get("progress").and_then(|v| v.parse().ok()).unwrap_or(0.0),
            result_key: get("result_key").map(String::from),
            error: get("error").map(String::from),
            attempts: get("attempts").and_then(|v| v.parse().ok()).unwrap_or(0),
            created_at: time("created_at")?
                .ok_or_else(|| HashError("missing field `created_at`".into()))?,
            started_at: time("started_at")?,
            finished_at: time("finished_at")?,
        })
    }
}

fn empty_params_object() -> serde_json::Value {
    serde_json::Value::Object(serde_json::Map::new())
}

/// Request payload for `POST /v1/jobs`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SubmitJobRequest {
    #[serde(rename = "type")]
    pub job_type: JobType,
    #[serde(default = "empty_params_object")]
    pub params: serde_json::Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_key: Option<String>,
}

/// Response payload for `POST /v1/uploads`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UploadResponse {
    pub input_key: String,
    pub bytes: u64,
}

/// Worker heartbeat payload returned inside `GET /v1/worker`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorkerInfo {
    pub name: String,
    #[serde(default)]
    pub loaded_model: Option<String>,
    #[serde(default)]
    pub data_mount_ok: Option<bool>,
    #[serde(default)]
    pub ts: Option<i64>,
    #[serde(default)]
    pub job_types: Vec<String>,
    #[serde(default)]
    pub gpu: Option<String>,
    #[serde(default)]
    pub vram_used_mb: Option<u64>,
    #[serde(default)]
    pub vram_total_mb: Option<u64>,
    #[serde(default)]
    pub gpu_util: Option<u64>,
}

/// Queue length and pending count for a single Redis job stream.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StreamStats {
    pub stream: String,
    pub length: u64,
    pub pending: u64,
}

/// Response payload for `GET /v1/worker`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorkersResponse {
    pub online: bool,
    #[serde(default)]
    pub workers: Vec<WorkerInfo>,
    #[serde(default)]
    pub streams: Vec<StreamStats>,
    #[serde(default)]
    pub dead_letter_count: u64,
}

/// Response payload for `DELETE /v1/jobs/{id}?purge=true`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeleteJobResponse {
    pub id: Uuid,
    pub purged: bool,
    pub files_deleted: bool,
}

/// Response payload for `DELETE /v1/jobs?scope=...`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BulkDeleteResponse {
    pub deleted: u64,
}

/// Error JSON payload returned by the API on non-2xx responses.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApiErrorBody {
    pub error: String,
}

/// A single timestamped segment inside a `transcribe` job result JSON.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TranscriptSegment {
    pub start: f64,
    pub end: f64,
    pub text: String,
}

/// Output JSON written by `WhisperHandler` (`outputs/{job_id}.json`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TranscriptResult {
    #[serde(default)]
    pub language: Option<String>,
    #[serde(default)]
    pub duration: Option<f64>,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub segments: Vec<TranscriptSegment>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contract_example_parses_and_roundtrips() {
        let raw = include_str!("../../../contracts/job.example.json");
        let job: Job = serde_json::from_str(raw).expect("contract example must parse");
        assert_eq!(job.job_type, JobType::Transcribe);
        assert_eq!(job.status, JobStatus::Queued);
        let again: Job = serde_json::from_str(&serde_json::to_string(&job).unwrap()).unwrap();
        assert_eq!(job, again);
    }

    #[test]
    fn stream_names_are_stable() {
        assert_eq!(keys::stream(JobType::Transcribe), "jobs:transcribe");
        assert_eq!(keys::stream(JobType::Tts), "jobs:tts");
    }

    #[test]
    fn terminal_states() {
        assert!(JobStatus::Done.is_terminal());
        assert!(!JobStatus::Running.is_terminal());
    }

    #[test]
    fn hash_roundtrip() {
        let job = Job::new(
            JobType::Transcribe,
            serde_json::json!({"model": "x"}),
            Some("inputs/a.wav".into()),
        );
        let map: HashMap<String, String> = job
            .to_hash()
            .into_iter()
            .map(|(k, v)| (k.to_string(), v))
            .collect();
        let back = Job::from_hash(job.id, &map).unwrap();
        assert_eq!(back.job_type, job.job_type);
        assert_eq!(back.params, job.params);
        assert_eq!(back.input_key, job.input_key);
        assert_eq!(back.status, JobStatus::Queued);
    }

    #[test]
    fn parses_hash_as_the_worker_writes_it() {
        // Mirrors scripts/enqueue_test_job.py followed by worker updates (empty strings for None).
        let h: HashMap<String, String> = [
            ("type", "transcribe"),
            ("status", "done"),
            ("progress", "1"),
            ("attempts", "0"),
            ("input_key", "inputs/demo.wav"),
            ("params", "{\"model\": \"large-v3-turbo\"}"),
            ("created_at", "2026-11-28T16:54:30Z"),
            ("started_at", "2026-11-28T16:54:30Z"),
            ("finished_at", "2026-11-28T16:54:31Z"),
            ("error", ""),
            ("result_key", "outputs/x.json"),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
        let job = Job::from_hash(Uuid::nil(), &h).unwrap();
        assert_eq!(job.status, JobStatus::Done);
        assert_eq!(job.error, None);
        assert!(job.finished_at.is_some());
    }

    #[test]
    fn rejects_hash_without_type() {
        let h = HashMap::new();
        assert!(Job::from_hash(Uuid::nil(), &h).is_err());
    }

    #[test]
    fn api_dtos_roundtrip() {
        let req = SubmitJobRequest {
            job_type: JobType::Transcribe,
            params: serde_json::json!({"model": "large-v3-turbo", "language": "auto"}),
            input_key: Some("inputs/demo.wav".into()),
        };
        let parsed: SubmitJobRequest =
            serde_json::from_str(&serde_json::to_string(&req).unwrap()).unwrap();
        assert_eq!(parsed, req);

        // Minimal SubmitJobRequest defaults params to `{}`.
        let min: SubmitJobRequest = serde_json::from_str(r#"{"type":"image"}"#).unwrap();
        assert_eq!(min.job_type, JobType::Image);
        assert_eq!(min.params, serde_json::json!({}));
        assert_eq!(min.input_key, None);

        let workers: WorkersResponse = serde_json::from_str(
            r#"{"online":true,"workers":[{"name":"main-pc","gpu":"RTX 4070 Ti","vram_used_mb":700,"loaded_model":null}]}"#,
        )
        .unwrap();
        assert!(workers.online);
        assert_eq!(workers.workers[0].name, "main-pc");
        assert_eq!(workers.workers[0].vram_total_mb, None);
        assert!(workers.streams.is_empty());
        assert_eq!(workers.dead_letter_count, 0);

        let del = DeleteJobResponse {
            id: Uuid::nil(),
            purged: true,
            files_deleted: false,
        };
        assert_eq!(
            serde_json::from_str::<DeleteJobResponse>(&serde_json::to_string(&del).unwrap())
                .unwrap(),
            del
        );
        let bulk = BulkDeleteResponse { deleted: 3 };
        assert_eq!(
            serde_json::from_str::<BulkDeleteResponse>(&serde_json::to_string(&bulk).unwrap())
                .unwrap(),
            bulk
        );

        let tr: TranscriptResult = serde_json::from_str(
            r#"{"language":"en","duration":2.5,"text":"hello world","segments":[{"start":0.0,"end":2.5,"text":"hello world"}]}"#,
        )
        .unwrap();
        assert_eq!(tr.segments.len(), 1);
        assert_eq!(tr.text, "hello world");
    }
}
