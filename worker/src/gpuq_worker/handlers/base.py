from __future__ import annotations

from collections.abc import Callable
from dataclasses import dataclass
from typing import Any, ClassVar


class Cancelled(Exception):
    pass


@dataclass
class JobContext:
    job_id: str
    params: dict[str, Any]
    input_path: str | None
    output_dir: str
    report_progress: Callable[[float], None]
    is_cancelled: Callable[[], bool]

    def check_cancel(self) -> None:
        if self.is_cancelled():
            raise Cancelled()


class Handler:
    """One file per model family. load() is expensive, run() is per job."""

    job_type: ClassVar[str]

    def load(self, params: dict[str, Any]) -> None: ...
    def unload(self) -> None: ...

    def run(self, ctx: JobContext) -> str:
        """Write output under ctx.output_dir and return the result key (relative path)."""
        raise NotImplementedError
