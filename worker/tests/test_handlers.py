from __future__ import annotations

import sys
import types
from pathlib import Path
from typing import Any

import pytest

from gpuq_worker.handlers import _REGISTRY, Handler, JobContext, get_handler_class
from gpuq_worker.handlers.base import Cancelled
from gpuq_worker.handlers.image import ImageHandler
from gpuq_worker.handlers.image import resolve_preset as resolve_image_preset
from gpuq_worker.handlers.music import MusicHandler
from gpuq_worker.handlers.music import resolve_preset as resolve_music_preset
from gpuq_worker.handlers.tts import TtsHandler, resolve_lang_code
from gpuq_worker.model_manager import ModelManager


@pytest.fixture(autouse=True)
def restore_registry():
    snap = dict(_REGISTRY)
    yield
    _REGISTRY.clear()
    _REGISTRY.update(snap)


def _install_fake_torch(monkeypatch: pytest.MonkeyPatch, *, cuda: bool = True) -> dict[str, int]:
    calls = {"empty_cache": 0, "ipc_collect": 0, "seed": 0}
    torch_mod = types.ModuleType("torch")
    torch_mod.float16 = "float16"
    torch_mod.bfloat16 = "bfloat16"
    torch_mod.float32 = "float32"

    class FakeTensor:
        def __init__(self, data: Any) -> None:
            self._data = data

        def detach(self) -> FakeTensor:
            return self

        def float(self) -> FakeTensor:
            return self

        def cpu(self) -> FakeTensor:
            return self

        def numpy(self) -> Any:
            return self._data

    class FakeGenerator:
        def __init__(self, device: str = "cpu") -> None:
            self.device = device

        def manual_seed(self, seed: int) -> FakeGenerator:
            calls["seed"] = seed
            return self

    cuda_mod = types.SimpleNamespace(
        is_available=lambda: cuda,
        empty_cache=lambda: calls.__setitem__("empty_cache", calls["empty_cache"] + 1),
        ipc_collect=lambda: calls.__setitem__("ipc_collect", calls["ipc_collect"] + 1),
        manual_seed_all=lambda _s: None,
    )
    torch_mod.Tensor = FakeTensor
    torch_mod.Generator = FakeGenerator
    torch_mod.cuda = cuda_mod
    torch_mod.manual_seed = lambda s: calls.__setitem__("seed", s)
    monkeypatch.setitem(sys.modules, "torch", torch_mod)
    return calls


class _FakeArray:
    def __init__(self, data: list[Any], ndim: int = 1) -> None:
        self.data = data
        self.ndim = ndim
        self.size = len(data)

    def astype(self, _dtype: Any, copy: bool = False) -> _FakeArray:
        return self

    @property
    def T(self) -> _FakeArray:
        return _FakeArray(self.data, ndim=self.ndim)


def _install_fake_audio_stack(monkeypatch: pytest.MonkeyPatch) -> dict[str, Any]:
    written: dict[str, Any] = {}

    np_mod = types.ModuleType("numpy")
    np_mod.float32 = "float32"
    np_mod.zeros = lambda n, dtype=None: _FakeArray([0.0] * n)
    np_mod.asarray = lambda x, dtype=None: x if isinstance(x, _FakeArray) else _FakeArray(list(x))
    np_mod.reshape = lambda x, _shape: x
    np_mod.concatenate = lambda items: _FakeArray([v for it in items for v in it.data])
    np_mod.clip = lambda x, _lo, _hi: x
    monkeypatch.setitem(sys.modules, "numpy", np_mod)

    sf_mod = types.ModuleType("soundfile")

    def fake_write(path: str, data: Any, samplerate: int, subtype: str | None = None) -> None:
        Path(path).write_bytes(b"RIFFfakewav")
        written["path"] = path
        written["samplerate"] = samplerate
        written["subtype"] = subtype
        written["samples"] = len(data.data)

    sf_mod.write = fake_write
    monkeypatch.setitem(sys.modules, "soundfile", sf_mod)
    return written


def _ctx(
    tmp_path: Path,
    params: dict[str, Any],
    *,
    cancel_after: int | None = None,
) -> tuple[JobContext, list[float]]:
    progress: list[float] = []
    checks = {"n": 0}

    def is_cancelled() -> bool:
        checks["n"] += 1
        return cancel_after is not None and checks["n"] > cancel_after

    ctx = JobContext(
        job_id="job-123",
        params=params,
        input_path=None,
        output_dir=str(tmp_path / "outputs"),
        report_progress=progress.append,
        is_cancelled=is_cancelled,
    )
    return ctx, progress


def test_registry_resolves_all_job_types() -> None:
    for kind in ("transcribe", "image", "tts", "music"):
        cls = get_handler_class(kind)
        assert cls.job_type == kind
    with pytest.raises(KeyError):
        get_handler_class("unknown")


def test_model_manager_switches_and_recovers_failed_load() -> None:
    events: list[str] = []

    class DummyA(Handler):
        job_type = "image"

        def load(self, params: dict[str, Any]) -> None:
            self.model_name = params.get("model", "flux-schnell")
            events.append(f"load-a:{self.model_name}")

        def unload(self) -> None:
            events.append("unload-a")

    class DummyB(Handler):
        job_type = "tts"

        def load(self, params: dict[str, Any]) -> None:
            if params.get("boom"):
                raise RuntimeError("cuda out of memory")
            self.model_name = "kokoro-82m"
            events.append("load-b")

        def unload(self) -> None:
            events.append("unload-b")

    _REGISTRY["image"] = DummyA
    _REGISTRY["tts"] = DummyB

    mm = ModelManager(idle_unload_s=60)
    mm.acquire("image", {"model": "sdxl"})
    assert mm.loaded == "image:sdxl"

    with pytest.raises(RuntimeError, match="out of memory"):
        mm.acquire("tts", {"boom": True})
    # Failed load must unload and clear current handler so no partial state stays resident.
    assert mm.current is None
    assert mm.loaded is None
    assert events == ["load-a:sdxl", "unload-a", "unload-b"]


def test_image_presets_and_handler_run_and_cancel(
    monkeypatch: pytest.MonkeyPatch, tmp_path: Path
) -> None:
    _install_fake_torch(monkeypatch)
    seen: dict[str, Any] = {}

    class FakeImg:
        def save(self, path: str, format: str = "PNG") -> None:
            Path(path).write_bytes(b"\x89PNGfakepng")
            seen["format"] = format

    class FakeVae:
        def enable_slicing(self) -> None:
            seen["slicing"] = True

        def enable_tiling(self) -> None:
            seen["tiling"] = True

    class FakePipe:
        vae = FakeVae()

        def enable_model_cpu_offload(self) -> None:
            seen["offload"] = True

        def __call__(self, **kwargs: Any) -> Any:
            seen["kwargs"] = kwargs
            cb = kwargs["callback_on_step_end"]
            cb_kwargs = {"latents": None}
            for idx in range(kwargs["num_inference_steps"]):
                cb(self, idx, 0, cb_kwargs)
            return types.SimpleNamespace(images=[FakeImg()])

    class FakeComponent:
        def __init__(self, name: str, kwargs: dict[str, Any]) -> None:
            self.name = name
            self.kwargs = kwargs

        def to(self, device: str) -> FakeComponent:
            seen.setdefault("offloaded_to_cpu", []).append((self.name, device))
            return self

    class FakeTransformer:
        @classmethod
        def from_pretrained(cls, repo_id: str, **kwargs: Any) -> FakeComponent:
            return FakeComponent("transformer", kwargs)

    class FakeT5:
        @classmethod
        def from_pretrained(cls, repo_id: str, **kwargs: Any) -> FakeComponent:
            return FakeComponent("text_encoder_2", kwargs)

    class FakeFluxPipeline:
        @classmethod
        def from_pretrained(cls, repo_id: str, **kwargs: Any) -> FakePipe:
            seen["repo_id"] = repo_id
            seen["from_pretrained"] = kwargs
            return FakePipe()

    class FakeBnb:
        def __init__(self, **kwargs: Any) -> None:
            self.kwargs = kwargs

    diffusers_mod = types.ModuleType("diffusers")
    diffusers_mod.FluxPipeline = FakeFluxPipeline
    diffusers_mod.FluxTransformer2DModel = FakeTransformer
    diffusers_mod.BitsAndBytesConfig = FakeBnb
    diffusers_mod.AutoPipelineForText2Image = FakeFluxPipeline
    transformers_mod = types.ModuleType("transformers")
    transformers_mod.BitsAndBytesConfig = FakeBnb
    transformers_mod.T5EncoderModel = FakeT5

    monkeypatch.setitem(sys.modules, "diffusers", diffusers_mod)
    monkeypatch.setitem(sys.modules, "transformers", transformers_mod)

    assert resolve_image_preset("flux-schnell").default_steps == 4
    assert resolve_image_preset("sdxl").family == "sdxl"

    handler = ImageHandler()
    handler.load({"model": "flux-schnell"})
    assert seen["repo_id"] == "black-forest-labs/FLUX.1-schnell"
    assert seen["offloaded_to_cpu"] == [("text_encoder_2", "cpu"), ("transformer", "cpu")]
    assert seen["offload"] and seen["slicing"] and seen["tiling"]

    ctx, progress = _ctx(tmp_path, {"prompt": "a neon fox", "seed": 42, "width": 1030})
    key = handler.run(ctx)
    assert key == "outputs/job-123.png"
    assert (tmp_path / key).is_file()
    assert seen["kwargs"]["width"] == 1024  # rounded down to multiple of 16 for Flux
    assert seen["kwargs"]["guidance_scale"] == 0.0
    assert progress == [0.25, 0.5, 0.75, 0.98]

    cancel_ctx, _ = _ctx(tmp_path, {"prompt": "abort me"}, cancel_after=2)
    with pytest.raises(Cancelled):
        handler.run(cancel_ctx)
    handler.unload()
    assert handler.pipe is None


def test_tts_handler_run_and_cancel(monkeypatch: pytest.MonkeyPatch, tmp_path: Path) -> None:
    _install_fake_torch(monkeypatch)
    written = _install_fake_audio_stack(monkeypatch)

    class FakeKPipeline:
        def __init__(self, lang_code: str, repo_id: str, device: str) -> None:
            self.lang_code = lang_code
            self.repo_id = repo_id
            self.device = device

        def __call__(self, text: str, voice: str, speed: float):
            yield ("Hello.", "h", _FakeArray([0.1, 0.2]))
            yield ("World!", "w", _FakeArray([0.3, 0.4]))

    kokoro_mod = types.ModuleType("kokoro")
    kokoro_mod.KPipeline = FakeKPipeline
    monkeypatch.setitem(sys.modules, "kokoro", kokoro_mod)

    assert resolve_lang_code("auto", "bf_emma") == "b"
    assert resolve_lang_code("es", "af_heart") == "e"

    handler = TtsHandler()
    handler.load({"model": "kokoro-82m", "voice": "af_heart"})
    ctx, progress = _ctx(tmp_path, {"text": "Hello. World!", "voice": "af_heart", "speed": 1.1})
    key = handler.run(ctx)
    assert key == "outputs/job-123.wav"
    assert (tmp_path / key).is_file()
    assert written["samplerate"] == 24_000
    assert len(progress) == 2

    cancel_ctx, _ = _ctx(tmp_path, {"text": "Hello. World!"}, cancel_after=1)
    with pytest.raises(Cancelled):
        handler.run(cancel_ctx)
    handler.unload()
    assert handler.pipelines == {}


def test_music_handler_run_and_cancel(monkeypatch: pytest.MonkeyPatch, tmp_path: Path) -> None:
    torch_calls = _install_fake_torch(monkeypatch)
    written = _install_fake_audio_stack(monkeypatch)
    FakeTensor = sys.modules["torch"].Tensor

    class FakeParam:
        device = "cpu"

    class FakeMusicModel:
        config = types.SimpleNamespace(audio_encoder=types.SimpleNamespace(sampling_rate=32_000))

        def parameters(self):
            return iter([FakeParam()])

        def to(self, _dev: str) -> FakeMusicModel:
            return self

        def generate(self, **kwargs: Any) -> list[Any]:
            streamer = kwargs["streamer"]
            for i in range(10):
                streamer.put(i)
            streamer.end()
            return [FakeTensor(_FakeArray([0.1, 0.2, 0.3], ndim=2))]

    class FakeProcessor:
        def __call__(self, **_kwargs: Any) -> dict[str, Any]:
            class DummyTensor:
                def to(self, _d: str) -> DummyTensor:
                    return self

            return {"input_ids": DummyTensor()}

    class FakeBaseStreamer:
        pass

    transformers_mod = types.ModuleType("transformers")
    transformers_mod.AutoProcessor = types.SimpleNamespace(
        from_pretrained=lambda *_a, **_kw: FakeProcessor()
    )
    transformers_mod.MusicgenForConditionalGeneration = types.SimpleNamespace(
        from_pretrained=lambda *_a, **_kw: FakeMusicModel()
    )
    gen_mod = types.ModuleType("transformers.generation")
    streamers_mod = types.ModuleType("transformers.generation.streamers")
    streamers_mod.BaseStreamer = FakeBaseStreamer
    monkeypatch.setitem(sys.modules, "transformers", transformers_mod)
    monkeypatch.setitem(sys.modules, "transformers.generation", gen_mod)
    monkeypatch.setitem(sys.modules, "transformers.generation.streamers", streamers_mod)

    assert resolve_music_preset("musicgen-stereo-medium").family == "musicgen"
    assert resolve_music_preset("stable-audio-open").family == "stable-audio"

    handler = MusicHandler()
    handler.load({"model": "musicgen-stereo-medium"})
    ctx, progress = _ctx(tmp_path, {"prompt": "warm synthwave", "duration": 2.0, "seed": 7})
    key = handler.run(ctx)
    assert key == "outputs/job-123.wav"
    assert (tmp_path / key).is_file()
    assert written["samplerate"] == 32_000
    assert torch_calls["seed"] == 7
    assert progress[-1] == 0.1  # 10 / 100 tokens

    cancel_ctx, _ = _ctx(tmp_path, {"prompt": "stop"}, cancel_after=3)
    with pytest.raises(Cancelled):
        handler.run(cancel_ctx)
    handler.unload()
    assert handler.model is None
