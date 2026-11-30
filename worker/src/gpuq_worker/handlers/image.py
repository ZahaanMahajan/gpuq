"""Image generation handler tuned for 12 GB VRAM (FLUX.1 NF4 + SDXL + SD 3.5)."""
from __future__ import annotations

import logging
import os
from dataclasses import dataclass
from typing import Any

from . import register
from .base import Cancelled, Handler, JobContext, atomic_write_via_temp, free_cuda_memory

log = logging.getLogger(__name__)

DEFAULT_MODEL = "flux-schnell"


@dataclass(frozen=True)
class ImagePreset:
    repo_id: str
    family: str  # "flux" | "sdxl" | "sd3" | "auto"
    default_steps: int
    default_guidance: float
    max_seq_len: int | None = None
    quantize_nf4: bool = False


PRESETS: dict[str, ImagePreset] = {
    "flux-schnell": ImagePreset(
        repo_id="black-forest-labs/FLUX.1-schnell",
        family="flux",
        default_steps=4,
        default_guidance=0.0,
        max_seq_len=256,
        quantize_nf4=True,
    ),
    "black-forest-labs/FLUX.1-schnell": ImagePreset(
        repo_id="black-forest-labs/FLUX.1-schnell",
        family="flux",
        default_steps=4,
        default_guidance=0.0,
        max_seq_len=256,
        quantize_nf4=True,
    ),
    "flux-dev": ImagePreset(
        repo_id="black-forest-labs/FLUX.1-dev",
        family="flux",
        default_steps=28,
        default_guidance=3.5,
        max_seq_len=512,
        quantize_nf4=True,
    ),
    "black-forest-labs/FLUX.1-dev": ImagePreset(
        repo_id="black-forest-labs/FLUX.1-dev",
        family="flux",
        default_steps=28,
        default_guidance=3.5,
        max_seq_len=512,
        quantize_nf4=True,
    ),
    "sdxl": ImagePreset(
        repo_id="stabilityai/stable-diffusion-xl-base-1.0",
        family="sdxl",
        default_steps=30,
        default_guidance=7.5,
    ),
    "sdxl-base-1.0": ImagePreset(
        repo_id="stabilityai/stable-diffusion-xl-base-1.0",
        family="sdxl",
        default_steps=30,
        default_guidance=7.5,
    ),
    "sd3.5-medium": ImagePreset(
        repo_id="stabilityai/stable-diffusion-3.5-medium",
        family="sd3",
        default_steps=28,
        default_guidance=4.5,
    ),
    "sd35-medium": ImagePreset(
        repo_id="stabilityai/stable-diffusion-3.5-medium",
        family="sd3",
        default_steps=28,
        default_guidance=4.5,
    ),
}


def resolve_preset(name: str) -> ImagePreset:
    if name in PRESETS:
        return PRESETS[name]
    if "/" in name:
        lower = name.lower()
        if "flux" in lower:
            is_dev = "dev" in lower
            return ImagePreset(
                repo_id=name,
                family="flux",
                default_steps=28 if is_dev else 4,
                default_guidance=3.5 if is_dev else 0.0,
                max_seq_len=512 if is_dev else 256,
                quantize_nf4=True,
            )
        if "stable-diffusion-3" in lower or "sd3" in lower:
            return ImagePreset(repo_id=name, family="sd3", default_steps=28, default_guidance=4.5)
        if "xl" in lower:
            return ImagePreset(repo_id=name, family="sdxl", default_steps=30, default_guidance=7.5)
        return ImagePreset(repo_id=name, family="auto", default_steps=25, default_guidance=7.0)
    raise ValueError(f"Unknown image model '{name}'")


def _enable_vram_savers(pipe: Any) -> None:
    if hasattr(pipe, "enable_model_cpu_offload"):
        pipe.enable_model_cpu_offload()
    vae = getattr(pipe, "vae", None)
    if vae is not None:
        if hasattr(vae, "enable_slicing"):
            vae.enable_slicing()
        if hasattr(vae, "enable_tiling"):
            vae.enable_tiling()


def _load_pipeline(preset: ImagePreset) -> Any:
    import diffusers
    import torch

    token = os.environ.get("HF_TOKEN") or None

    if preset.family == "flux":
        from diffusers import BitsAndBytesConfig as DiffusersBitsAndBytesConfig
        from diffusers import FluxPipeline, FluxTransformer2DModel
        from transformers import BitsAndBytesConfig as TransformersBitsAndBytesConfig
        from transformers import T5EncoderModel

        t5_quant = TransformersBitsAndBytesConfig(
            load_in_4bit=True,
            bnb_4bit_quant_type="nf4",
            bnb_4bit_compute_dtype=torch.bfloat16,
        )
        flux_quant = DiffusersBitsAndBytesConfig(
            load_in_4bit=True,
            bnb_4bit_quant_type="nf4",
            bnb_4bit_compute_dtype=torch.bfloat16,
        )
        # Quantize T5-XXL and FLUX transformer sequentially and offload each to CPU before
        # loading the next so peak VRAM never holds both quantized models on GPU at once.
        text_encoder_2 = T5EncoderModel.from_pretrained(
            preset.repo_id,
            subfolder="text_encoder_2",
            quantization_config=t5_quant,
            torch_dtype=torch.bfloat16,
            token=token,
        )
        text_encoder_2.to("cpu")
        free_cuda_memory()

        transformer = FluxTransformer2DModel.from_pretrained(
            preset.repo_id,
            subfolder="transformer",
            quantization_config=flux_quant,
            torch_dtype=torch.bfloat16,
            token=token,
        )
        transformer.to("cpu")
        free_cuda_memory()

        pipe = FluxPipeline.from_pretrained(
            preset.repo_id,
            transformer=transformer,
            text_encoder_2=text_encoder_2,
            torch_dtype=torch.bfloat16,
            token=token,
        )
        _enable_vram_savers(pipe)
        return pipe

    if preset.family == "sd3":
        from diffusers import StableDiffusion3Pipeline

        pipe = StableDiffusion3Pipeline.from_pretrained(
            preset.repo_id,
            torch_dtype=torch.bfloat16,
            token=token,
        )
        _enable_vram_savers(pipe)
        return pipe

    if preset.family == "sdxl":
        from diffusers import StableDiffusionXLPipeline

        try:
            pipe = StableDiffusionXLPipeline.from_pretrained(
                preset.repo_id,
                torch_dtype=torch.float16,
                variant="fp16",
                use_safetensors=True,
                token=token,
            )
        except OSError:
            pipe = StableDiffusionXLPipeline.from_pretrained(
                preset.repo_id,
                torch_dtype=torch.float16,
                token=token,
            )
        _enable_vram_savers(pipe)
        return pipe

    pipe = diffusers.AutoPipelineForText2Image.from_pretrained(
        preset.repo_id,
        torch_dtype=torch.float16,
        token=token,
    )
    _enable_vram_savers(pipe)
    return pipe


def _round_dim(val: Any, default: int, step: int) -> int:
    raw = int(val) if val is not None else default
    clamped = max(256, min(raw, 1536))
    return (clamped // step) * step


@register
class ImageHandler(Handler):
    job_type = "image"

    def __init__(self) -> None:
        self.pipe: Any = None
        self.model_name: str | None = None
        self.preset: ImagePreset | None = None

    def load(self, params: dict[str, Any]) -> None:
        name = str(params.get("model") or DEFAULT_MODEL)
        preset = resolve_preset(name)
        if self.pipe is not None and name == self.model_name:
            return
        self.unload()
        log.info("loading image model %s (%s)", name, preset.repo_id)
        self.pipe = _load_pipeline(preset)
        self.model_name = name
        self.preset = preset

    def unload(self) -> None:
        self.pipe = None
        self.model_name = None
        self.preset = None
        free_cuda_memory()

    def run(self, ctx: JobContext) -> str:
        assert self.pipe is not None and self.preset is not None
        import torch

        prompt = str(ctx.params.get("prompt", "")).strip()
        if not prompt:
            raise ValueError("image job requires non-empty params.prompt")

        steps = int(ctx.params.get("steps") or self.preset.default_steps)
        steps = max(1, min(steps, 100))
        guidance = ctx.params.get("guidance_scale")
        guidance_scale = (
            float(guidance) if guidance is not None else self.preset.default_guidance
        )
        align = 16 if self.preset.family in ("flux", "sd3") else 8
        width = _round_dim(ctx.params.get("width"), 1024, align)
        height = _round_dim(ctx.params.get("height"), 1024, align)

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
            "width": width,
            "height": height,
            "num_inference_steps": steps,
            "guidance_scale": guidance_scale,
            "callback_on_step_end": on_step_end,
        }
        if generator is not None:
            kwargs["generator"] = generator
        if self.preset.max_seq_len is not None:
            kwargs["max_sequence_length"] = self.preset.max_seq_len
        neg = ctx.params.get("negative_prompt")
        if neg and self.preset.family != "flux":
            kwargs["negative_prompt"] = str(neg)

        ctx.check_cancel()
        try:
            image = self.pipe(**kwargs).images[0]
        except Cancelled:
            free_cuda_memory()
            raise

        result_key = f"outputs/{ctx.job_id}.png"
        dest = os.path.join(os.path.dirname(ctx.output_dir), result_key)
        atomic_write_via_temp(dest, lambda p: image.save(p, format="PNG"))
        return result_key
