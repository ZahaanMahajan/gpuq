from __future__ import annotations

import json
import logging
import os
import signal
import threading
import traceback
from urllib.parse import urlparse

import redis

from .config import Config
from .handlers.base import Cancelled, JobContext, free_cuda_memory
from .model_manager import ModelManager
from .queue import Delivery, JobQueue, now_iso
from .storage import StorageBackend, storage_from_config

log = logging.getLogger("gpuq")


def mount_ok(cfg: Config) -> bool:
    if cfg.storage_url:
        parsed = urlparse(cfg.storage_url)
        if parsed.scheme in ("s3", "s3a"):
            return True
        if parsed.scheme == "file" and parsed.path:
            return cfg.data_marker is None or os.path.exists(
                os.path.join(parsed.path, cfg.data_marker)
            )
    return cfg.data_marker is None or os.path.exists(os.path.join(cfg.data_dir, cfg.data_marker))


def gpu_stats() -> dict:
    try:
        import subprocess
        out = subprocess.check_output(
            ["nvidia-smi", "--query-gpu=name,memory.used,memory.total,utilization.gpu",
             "--format=csv,noheader,nounits"], text=True, timeout=3).strip().split(", ")
        return {"gpu": out[0], "vram_used_mb": int(out[1]), "vram_total_mb": int(out[2]),
                "gpu_util": int(out[3])}
    except Exception:  # no GPU or nvidia-smi unavailable
        return {}


def process(
    q: JobQueue,
    models: ModelManager,
    cfg: Config,
    d: Delivery,
    storage: StorageBackend | None = None,
) -> None:
    job = q.get_job(d.job_id)
    if not job:
        log.error("job %s has no state hash; dropping", d.job_id)
        q.ack(d)
        return
    if job.get("status") == "cancelled" or q.is_cancel_requested(d.job_id):
        q.update(d.job_id, status="cancelled", finished_at=now_iso())
        q.ack(d)
        return

    params = json.loads(job.get("params") or "{}")
    q.update(d.job_id, status="running", started_at=now_iso(), progress=0, error="")
    store = storage or storage_from_config(cfg)
    try:
        with store.job_workspace(d.job_id, job.get("input_key") or None) as ws:
            ctx = JobContext(
                job_id=d.job_id,
                params=params,
                input_path=ws.input_path,
                output_dir=ws.output_dir,
                report_progress=lambda p: q.update(d.job_id, progress=round(p, 3)),
                is_cancelled=lambda: q.is_cancel_requested(d.job_id),
            )
            handler = models.acquire(job["type"], params)
            result_key = handler.run(ctx)
            latest = q.get_job(d.job_id)
            if not latest:
                log.info("job %s was purged while running; acking", d.job_id)
            elif latest.get("status") == "cancelled" or q.is_cancel_requested(d.job_id):
                q.update(d.job_id, status="cancelled", finished_at=now_iso())
            else:
                ws.publish_result(result_key)
                q.update(
                    d.job_id,
                    status="done",
                    progress=1,
                    result_key=result_key,
                    finished_at=now_iso(),
                )
            q.ack(d)
    except Cancelled:
        if q.get_job(d.job_id):
            q.update(d.job_id, status="cancelled", finished_at=now_iso())
        q.ack(d)
    except Exception as e:  # noqa: BLE001 - boundary: any handler failure is a job failure
        log.exception("job %s failed", d.job_id)
        msg = str(e).lower()
        # Drop exception frame references so half-loaded CUDA tensors can be garbage-collected.
        if e.__traceback__ is not None:
            traceback.clear_frames(e.__traceback__)
            e.__traceback__ = None
        if isinstance(e, MemoryError) or "out of memory" in msg or "alloc_failed" in msg:
            if models.current is not None:
                models.current.unload()
                models.current = None
            else:
                free_cuda_memory()
        q.retry_or_fail(d, job, f"{type(e).__name__}: {e}")


def ensure_groups_until_ready(
    q: JobQueue,
    stop: threading.Event,
    retry_s: float = 5.0,
) -> bool:
    warned = False
    while not stop.is_set():
        try:
            q.ensure_groups()
            if warned:
                log.info("redis connection established")
            return True
        except (redis.ConnectionError, redis.TimeoutError):
            if not warned:
                log.warning("redis unavailable, retrying in %.0fs", retry_s)
                warned = True
            stop.wait(retry_s)
    return False


def main() -> None:
    logging.basicConfig(level=os.environ.get("LOG_LEVEL", "INFO"),
                        format="%(asctime)s %(levelname)s %(name)s: %(message)s")
    for noisy in ("httpx", "httpx2", "huggingface_hub", "urllib3"):
        logging.getLogger(noisy).setLevel(logging.WARNING)
    cfg = Config.from_env()
    r = redis.Redis.from_url(
        cfg.redis_url,
        decode_responses=True,
        socket_connect_timeout=5,
        socket_timeout=cfg.block_ms / 1000 + 15,  # must exceed the XREADGROUP BLOCK time
        health_check_interval=30,
    )
    q = JobQueue(r, cfg)
    stop = threading.Event()
    for sig in (signal.SIGINT, signal.SIGTERM):
        signal.signal(sig, lambda *_: stop.set())
    if not ensure_groups_until_ready(q, stop):
        log.info("shutting down")
        return
    storage = storage_from_config(cfg)
    models = ModelManager(cfg.idle_unload_s)

    def beat() -> None:
        while not stop.wait(cfg.heartbeat_s):
            try:
                q.heartbeat({
                    "loaded_model": models.loaded,
                    "data_mount_ok": mount_ok(cfg),
                    **gpu_stats(),
                })
            except redis.RedisError:
                log.warning("heartbeat failed")

    threading.Thread(target=beat, daemon=True).start()
    log.info("worker %s listening on %s", cfg.worker_name, q.streams)
    warned = False
    while not stop.is_set():
        if not mount_ok(cfg):
            if not warned:
                log.error("%s missing in %s: NAS not mounted? taking no jobs",
                          cfg.data_marker, cfg.data_dir)
                warned = True
            stop.wait(5)
            continue
        if warned:
            log.info("data directory is available again")
            warned = False
        try:
            d = q.next_delivery()
            if d is None:
                models.unload_if_idle()
                continue
            process(q, models, cfg, d, storage=storage)
        except (redis.ConnectionError, redis.TimeoutError):
            log.warning("redis unavailable, retrying in 5s")
            stop.wait(5)
    log.info("shutting down")


if __name__ == "__main__":
    main()
