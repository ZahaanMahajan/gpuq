"""Music & audio generation handler (MusicGen stereo/mono + optional Stable Audio Open)."""
from __future__ import annotations

import logging
import os
from dataclasses import dataclass
from typing import TYPE_CHECKING, Any

if TYPE_CHECKING:
    import numpy as np

from . import register
from .base import Cancelled, Handler, JobContext, atomic_write_via_temp, free_cuda_memory

log = logging.getLogger(__name__)

DEFAULT_MODEL = "musicgen-stereo-medium"
MUSICGEN_TOKENS_PER_SEC = 50
MUSICGEN_MAX_TOKENS = 1500


@dataclass(frozen=True)
class MusicPreset:
    repo_id: str
    family: str  # "musicgen" | "stable-audio"


PRESETS: dict[str, MusicPreset] = {
    "musicgen-stereo-medium": MusicPreset("facebook/musicgen-stereo-medium", "musicgen"),
    "musicgen-stereo-small": MusicPreset("facebook/musicgen-stereo-small", "musicgen"),
    "musicgen-stereo-large": MusicPreset("facebook/musicgen-stereo-large", "musicgen"),
    "musicgen-medium": MusicPreset("facebook/musicgen-medium", "musicgen"),
    "musicgen-small": MusicPreset("facebook/musicgen-small", "musicgen"),
    "stable-audio-open": MusicPreset("stabilityai/stable-audio-open-1.0", "stable-audio"),
}


def resolve_preset(name: str) -> MusicPreset:
    if name in PRESETS:
        return PRESETS[name]
    if "/" in name:
        family = "stable-audio" if "stable-audio" in name.lower() else "musicgen"
        return MusicPreset(name, family)
    raise ValueError(f"Unknown music model '{name}'")


@register
class MusicHandler(Handler):
    job_type = "music"

    def __init__(self) -> None:
        self.model: Any = None
        self.processor: Any = None
        self.pipe: Any = None
        self.model_name: str | None = None
        self.preset: MusicPreset | None = None

    def load(self, params: dict[str, Any]) -> None:
        name = str(params.get("model") or DEFAULT_MODEL)
        preset = resolve_preset(name)
        if self.model_name == name and (self.model is not None or self.pipe is not None):
            return
        self.unload()
        token = os.environ.get("HF_TOKEN") or None
        log.info("loading music model %s (%s)", name, preset.repo_id)

        import torch

        if preset.family == "stable-audio":
            from diffusers import StableAudioPipeline

            pipe = StableAudioPipeline.from_pretrained(
                preset.repo_id,
                torch_dtype=torch.float16,
                token=token,
            )
            if hasattr(pipe, "enable_model_cpu_offload"):
                pipe.enable_model_cpu_offload()
            self.pipe = pipe
        else:
            from transformers import AutoProcessor, MusicgenForConditionalGeneration

            has_cuda = torch.cuda.is_available()
            dtype = torch.float16 if has_cuda else torch.float32
            self.processor = AutoProcessor.from_pretrained(preset.repo_id, token=token)
            self.model = MusicgenForConditionalGeneration.from_pretrained(
                preset.repo_id,
                torch_dtype=dtype,
                token=token,
            )
            if has_cuda:
                self.model = self.model.to("cuda")

        self.model_name = name
        self.preset = preset

    def unload(self) -> None:
        self.model = None
        self.processor = None
        self.pipe = None
        self.model_name = None
        self.preset = None
        free_cuda_memory()

    def run(self, ctx: JobContext) -> str:
        assert self.preset is not None
        prompt = str(ctx.params.get("prompt", "")).strip()
        if not prompt:
            raise ValueError("music job requires non-empty params.prompt")

        try:
            if self.preset.family == "stable-audio":
                waveform, sample_rate = self._run_stable_audio(ctx, prompt)
            else:
                waveform, sample_rate = self._run_musicgen(ctx, prompt)
        except Cancelled:
            free_cuda_memory()
            raise

        import soundfile as sf

        result_key = f"outputs/{ctx.job_id}.wav"
        dest = os.path.join(os.path.dirname(ctx.output_dir), result_key)
        atomic_write_via_temp(
            dest, lambda p: sf.write(p, waveform, sample_rate, subtype="PCM_16")
        )
        return result_key

    def _run_musicgen(self, ctx: JobContext, prompt: str) -> tuple[np.ndarray, int]:
        assert self.model is not None and self.processor is not None
        import torch
        from transformers.generation.streamers import BaseStreamer

        duration = float(ctx.params.get("duration") or 10.0)
        duration = max(1.0, min(duration, 30.0))
        max_new_tokens = min(
            max(int(round(duration * MUSICGEN_TOKENS_PER_SEC)), 50),
            MUSICGEN_MAX_TOKENS,
        )
        guidance_scale = float(ctx.params.get("guidance_scale") or 3.0)

        seed = ctx.params.get("seed")
        if seed is not None:
            torch.manual_seed(int(seed))
            if torch.cuda.is_available():
                torch.cuda.manual_seed_all(int(seed))

        inputs = self.processor(text=[prompt], padding=True, return_tensors="pt")
        device = next(self.model.parameters()).device
        inputs = {k: v.to(device) for k, v in inputs.items()}

        class ProgressStreamer(BaseStreamer):
            def __init__(self) -> None:
                self.steps = 0

            def put(self, _value: Any) -> None:
                self.steps += 1
                ctx.check_cancel()
                if self.steps == 1 or self.steps % 10 == 0 or self.steps >= max_new_tokens:
                    ctx.report_progress(min(self.steps / max_new_tokens, 0.98))

            def end(self) -> None:
                pass

        ctx.check_cancel()
        audio_values = self.model.generate(
            **inputs,
            do_sample=True,
            guidance_scale=guidance_scale,
            max_new_tokens=max_new_tokens,
            streamer=ProgressStreamer(),
        )
        sample_rate = int(self.model.config.audio_encoder.sampling_rate)
        arr = audio_values[0].detach().float().cpu().numpy()
        return _format_pcm_float(arr), sample_rate

    def _run_stable_audio(self, ctx: JobContext, prompt: str) -> tuple[np.ndarray, int]:
        assert self.pipe is not None
        import torch

        duration = float(ctx.params.get("duration") or 10.0)
        duration = max(1.0, min(duration, 47.0))
        steps = int(ctx.params.get("steps") or 100)
        steps = max(10, min(steps, 200))
        guidance_scale = float(ctx.params.get("guidance_scale") or 7.0)
        negative_prompt = str(ctx.params.get("negative_prompt") or "Low quality.")

        seed = ctx.params.get("seed")
        generator = None
        if seed is not None:
            device = "cuda" if torch.cuda.is_available() else "cpu"
            generator = torch.Generator(device=device).manual_seed(int(seed))

        def on_step_end(
            _pipe: Any, step_index: int, _timestep: Any, callback_kwargs: dict[str, Any]
        ) -> dict[str, Any]:
            ctx.check_cancel()
            ctx.report_progress(min((step_index + 1) / steps, 0.98))
            return callback_kwargs

        kwargs: dict[str, Any] = {
            "prompt": prompt,
            "negative_prompt": negative_prompt,
            "num_inference_steps": steps,
            "audio_end_in_s": duration,
            "guidance_scale": guidance_scale,
            "callback_on_step_end": on_step_end,
        }
        if generator is not None:
            kwargs["generator"] = generator

        ctx.check_cancel()
        audio = self.pipe(**kwargs).audios[0]
        arr = audio.detach().float().cpu().numpy()
        sample_rate = int(getattr(self.pipe.vae, "sampling_rate", 44_100))
        return _format_pcm_float(arr), sample_rate


def _format_pcm_float(arr: Any) -> np.ndarray:
    """Convert `(channels, samples)` or `(samples,)` tensor output to `(samples, channels)`."""
    import numpy as np

    arr = np.clip(arr.astype(np.float32, copy=False), -1.0, 1.0)
    if arr.ndim == 2:
        return arr.T
    return np.reshape(arr, (-1,))
