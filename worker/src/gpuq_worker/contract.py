"""Python mirror of crates/types. Keep in sync; tests/test_contract.py enforces it."""
from __future__ import annotations

CONSUMER_GROUP = "gpu-workers"
DEAD_LETTER_STREAM = "jobs:dead"

JOB_TYPES = ("transcribe", "image", "tts", "music")
STATUSES = ("queued", "running", "done", "failed", "cancelled")


def stream(job_type: str) -> str:
    return f"jobs:{job_type}"


def job_key(job_id: str) -> str:
    return f"job:{job_id}"


def events_channel(job_id: str) -> str:
    return f"job:{job_id}:events"


def worker_key(name: str) -> str:
    return f"worker:{name}"
