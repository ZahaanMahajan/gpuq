from __future__ import annotations

import gc
import os
from collections.abc import Callable
from dataclasses import dataclass
from typing import Any, ClassVar


class Cancelled(Exception):
    pass


def free_cuda_memory() -> None:
    """Release Python object references and reclaim CUDA allocator caches."""
    gc.collect()
    try:
        import torch

        if torch.cuda.is_available():
            torch.cuda.empty_cache()
            torch.cuda.ipc_collect()
    except ImportError:
        pass


def atomic_write_via_temp(target_path: str, writer: Callable[[str], None]) -> None:
    """Write output to a hidden temp sibling file and atomically replace `target_path`."""
    parent = os.path.dirname(target_path)
    base = os.path.basename(target_path)
    os.makedirs(parent, exist_ok=True)
    tmp_path = os.path.join(parent, f".tmp-{base}")
    try:
        writer(tmp_path)
        os.replace(tmp_path, target_path)
    except BaseException:
        if os.path.exists(tmp_path):
            try:
                os.remove(tmp_path)
            except OSError:
                pass
        raise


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
    model_name: str | None = None

    def load(self, params: dict[str, Any]) -> None: ...
    def unload(self) -> None: ...

    def run(self, ctx: JobContext) -> str:
        """Write output under ctx.output_dir and return the result key (relative path)."""
        raise NotImplementedError
