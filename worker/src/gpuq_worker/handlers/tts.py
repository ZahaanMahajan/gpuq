"""Text-to-speech handler using Kokoro-82M (fast, natural 24 kHz WAV, <1 GB VRAM)."""
from __future__ import annotations

import logging
import os
from typing import TYPE_CHECKING, Any

if TYPE_CHECKING:
    import numpy as np

from . import register
from .base import Cancelled, Handler, JobContext, atomic_write_via_temp, free_cuda_memory

log = logging.getLogger(__name__)

DEFAULT_MODEL = "kokoro-82m"
DEFAULT_VOICE = "af_heart"
SAMPLE_RATE = 24_000
VALID_LANG_CODES = frozenset("abefhijpz")

MODEL_REPOS: dict[str, str] = {
    "kokoro-82m": "hexgrad/Kokoro-82M",
    "kokoro": "hexgrad/Kokoro-82M",
    "hexgrad/Kokoro-82M": "hexgrad/Kokoro-82M",
}


def resolve_lang_code(language: str | None, voice: str) -> str:
    if language and language != "auto":
        code = language.strip().lower()[:1]
        if code in VALID_LANG_CODES:
            return code
    prefix = voice.strip().lower()[:1]
    return prefix if prefix in VALID_LANG_CODES else "a"


@register
class TtsHandler(Handler):
    job_type = "tts"

    def __init__(self) -> None:
        self.pipelines: dict[str, Any] = {}
        self.model_name: str | None = None
        self.repo_id: str = MODEL_REPOS[DEFAULT_MODEL]

    def load(self, params: dict[str, Any]) -> None:
        name = str(params.get("model") or DEFAULT_MODEL)
        repo_id = MODEL_REPOS.get(name)
        if repo_id is None:
            if "/" in name:
                repo_id = name
            else:
                raise ValueError(f"Unknown TTS model '{name}'")
        if self.model_name != name:
            self.unload()
            self.model_name = name
            self.repo_id = repo_id
        voice = str(params.get("voice") or DEFAULT_VOICE)
        lang_code = resolve_lang_code(params.get("language"), voice)
        self._ensure_pipeline(lang_code)

    def _ensure_pipeline(self, lang_code: str) -> Any:
        if lang_code not in self.pipelines:
            import torch
            from kokoro import KPipeline

            device = "cuda" if torch.cuda.is_available() else "cpu"
            log.info("loading Kokoro pipeline lang=%s device=%s", lang_code, device)
            self.pipelines[lang_code] = KPipeline(
                lang_code=lang_code,
                repo_id=self.repo_id,
                device=device,
            )
        return self.pipelines[lang_code]

    def unload(self) -> None:
        self.pipelines.clear()
        self.model_name = None
        free_cuda_memory()

    def run(self, ctx: JobContext) -> str:
        import numpy as np
        import soundfile as sf
        import torch

        text = str(ctx.params.get("text", "")).strip()
        if not text:
            raise ValueError("tts job requires non-empty params.text")

        voice = str(ctx.params.get("voice") or DEFAULT_VOICE).strip()
        speed = float(ctx.params.get("speed") or 1.0)
        speed = max(0.5, min(speed, 2.0))
        lang_code = resolve_lang_code(ctx.params.get("language"), voice)
        pipeline = self._ensure_pipeline(lang_code)

        chunks: list[np.ndarray] = []
        gap = np.zeros(int(SAMPLE_RATE * 0.08), dtype=np.float32)
        total_chars = max(len(text), 1)
        seen_chars = 0

        try:
            for gs, _ps, audio in pipeline(text, voice=voice, speed=speed):
                ctx.check_cancel()
                if isinstance(audio, torch.Tensor):
                    arr = audio.detach().float().cpu().numpy()
                else:
                    arr = np.asarray(audio, dtype=np.float32)
                arr = np.reshape(arr, (-1,)).astype(np.float32, copy=False)
                if arr.size > 0:
                    if chunks:
                        chunks.append(gap)
                    chunks.append(arr)
                seen_chars += max(len(gs), 1)
                ctx.report_progress(min(seen_chars / total_chars, 0.98))
        except Cancelled:
            free_cuda_memory()
            raise

        if not chunks:
            raise RuntimeError("TTS pipeline produced no audio")

        waveform = np.clip(np.concatenate(chunks), -1.0, 1.0)
        result_key = f"outputs/{ctx.job_id}.wav"
        dest = os.path.join(os.path.dirname(ctx.output_dir), result_key)
        atomic_write_via_temp(
            dest, lambda p: sf.write(p, waveform, SAMPLE_RATE, subtype="PCM_16")
        )
        return result_key
