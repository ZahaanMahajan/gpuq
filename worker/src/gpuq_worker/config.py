from __future__ import annotations

import os
import socket
from dataclasses import dataclass, field


def _env(name: str, default: str | None = None) -> str:
    value = os.environ.get(name, default)
    if value is None:
        raise RuntimeError(f"Missing required environment variable {name}")
    return value


@dataclass(frozen=True)
class Config:
    redis_url: str
    data_dir: str = "/data"
    worker_name: str = field(default_factory=socket.gethostname)
    job_types: tuple[str, ...] = ("transcribe",)
    max_attempts: int = 3
    claim_idle_ms: int = 5 * 60 * 1000   # re-claim jobs a dead worker left pending
    block_ms: int = 5000
    heartbeat_s: int = 5
    idle_unload_s: int = 600
    job_ttl_s: int = 7 * 24 * 3600
    # File that must exist in DATA_DIR (created once on the NAS). While it is missing the NAS is
    # not mounted, and the worker takes no jobs instead of writing into an empty local folder.
    data_marker: str | None = None
    storage_url: str | None = None
    s3_endpoint_url: str | None = None

    @classmethod
    def from_env(cls) -> Config:
        return cls(
            redis_url=_env("REDIS_URL"),
            data_dir=_env("DATA_DIR", "/data"),
            worker_name=_env("WORKER_NAME", socket.gethostname()),
            job_types=tuple(t.strip() for t in _env("JOB_TYPES", "transcribe").split(",")),
            max_attempts=int(_env("MAX_ATTEMPTS", "3")),
            idle_unload_s=int(_env("IDLE_UNLOAD_S", "600")),
            data_marker=os.environ.get("DATA_MARKER") or None,
            storage_url=(os.environ.get("STORAGE_URL") or "").strip() or None,
            s3_endpoint_url=(
                os.environ.get("S3_ENDPOINT_URL")
                or os.environ.get("AWS_ENDPOINT_URL")
                or os.environ.get("AWS_ENDPOINT")
                or ""
            ).strip()
            or None,
        )
