from __future__ import annotations

from .base import Handler, JobContext

_REGISTRY: dict[str, type[Handler]] = {}


def register(cls: type[Handler]) -> type[Handler]:
    _REGISTRY[cls.job_type] = cls
    return cls


def get_handler_class(job_type: str) -> type[Handler]:
    if job_type not in _REGISTRY:
        # Import lazily so heavy deps (torch, faster-whisper) load only when needed.
        if job_type == "transcribe":
            from . import whisper  # noqa: F401
    if job_type not in _REGISTRY:
        raise KeyError(f"No handler registered for job type '{job_type}'")
    return _REGISTRY[job_type]


__all__ = ["Handler", "JobContext", "register", "get_handler_class"]
