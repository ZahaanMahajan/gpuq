from __future__ import annotations

import json
import os
from typing import Any

from . import register
from .base import Handler, JobContext, atomic_write_via_temp, free_cuda_memory

DEFAULT_MODEL = "large-v3-turbo"


@register
class WhisperHandler(Handler):
    job_type = "transcribe"

    def __init__(self) -> None:
        self.model = None
        self.model_name: str | None = None

    def load(self, params: dict[str, Any]) -> None:
        from faster_whisper import WhisperModel

        name = params.get("model", DEFAULT_MODEL)
        if self.model is not None and name == self.model_name:
            return
        self.unload()
        self.model = WhisperModel(name, device="cuda", compute_type="float16")
        self.model_name = name

    def unload(self) -> None:
        self.model = None
        self.model_name = None
        free_cuda_memory()

    def run(self, ctx: JobContext) -> str:
        assert self.model is not None and ctx.input_path
        language = ctx.params.get("language", "auto")
        segments, info = self.model.transcribe(
            ctx.input_path,
            language=None if language == "auto" else language,
            vad_filter=True,
        )
        out = []
        for seg in segments:  # generator: transcription happens lazily here
            ctx.check_cancel()
            out.append({"start": seg.start, "end": seg.end, "text": seg.text.strip()})
            if info.duration:
                ctx.report_progress(min(seg.end / info.duration, 0.99))
        result_key = f"outputs/{ctx.job_id}.json"
        dest = os.path.join(os.path.dirname(ctx.output_dir), result_key)
        payload = {
            "language": info.language,
            "duration": info.duration,
            "text": " ".join(s["text"] for s in out),
            "segments": out,
        }
        atomic_write_via_temp(dest, lambda p: _write_json(p, payload))
        return result_key


def _write_json(path: str, payload: dict[str, Any]) -> None:
    with open(path, "w") as f:
        json.dump(payload, f)
