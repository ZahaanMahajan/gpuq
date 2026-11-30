from __future__ import annotations

import logging
import time
from typing import Any

from .handlers import Handler, get_handler_class

log = logging.getLogger(__name__)


class ModelManager:
    """Keeps at most one handler resident in VRAM; unloads on type switch or idle."""

    def __init__(self, idle_unload_s: int):
        self.idle_unload_s = idle_unload_s
        self.current: Handler | None = None
        self.last_used = time.monotonic()

    def acquire(self, job_type: str, params: dict[str, Any]) -> Handler:
        if self.current is not None and self.current.job_type != job_type:
            log.info("unloading %s", self.current.job_type)
            self.current.unload()
            self.current = None
        if self.current is None:
            self.current = get_handler_class(job_type)()
        try:
            self.current.load(params)
        except Exception:
            # Never leave a half-initialized handler resident in VRAM.
            try:
                self.current.unload()
            except Exception:
                pass
            self.current = None
            raise
        self.last_used = time.monotonic()
        return self.current

    def unload_if_idle(self) -> None:
        if self.current and time.monotonic() - self.last_used > self.idle_unload_s:
            log.info("idle timeout: unloading %s", self.current.job_type)
            self.current.unload()
            self.current = None

    @property
    def loaded(self) -> str | None:
        if self.current is None:
            return None
        if self.current.model_name:
            return f"{self.current.job_type}:{self.current.model_name}"
        return self.current.job_type
