import json
import threading

import redis

from gpuq_worker import contract as c
from gpuq_worker.handlers import Handler, register
from gpuq_worker.main import ensure_groups_until_ready, process
from gpuq_worker.model_manager import ModelManager


@register
class FakeHandler(Handler):
    job_type = "transcribe"
    fail = False

    def load(self, params): ...
    def unload(self): ...

    def run(self, ctx):
        if FakeHandler.fail:
            raise RuntimeError("boom")
        ctx.report_progress(0.5)
        return f"outputs/{ctx.job_id}.json"


def enqueue(q, job_id="j1"):
    q.r.hset(c.job_key(job_id), mapping={
        "type": "transcribe", "status": "queued", "params": json.dumps({}), "attempts": "0"})
    q.r.xadd(c.stream("transcribe"), {"job_id": job_id})


def test_happy_path(q, cfg):
    FakeHandler.fail = False
    enqueue(q)
    d = q.next_delivery()
    process(q, ModelManager(60), cfg, d)
    job = q.get_job("j1")
    assert job["status"] == "done" and job["result_key"] == "outputs/j1.json"
    assert q.r.xpending("jobs:transcribe", c.CONSUMER_GROUP)["pending"] == 0


def test_retry_then_dead_letter(q, cfg):
    FakeHandler.fail = True
    enqueue(q)
    for _ in range(2):  # max_attempts = 2
        process(q, ModelManager(60), cfg, q.next_delivery())
    job = q.get_job("j1")
    assert job["status"] == "failed" and "boom" in job["error"]
    assert q.r.xlen(c.DEAD_LETTER_STREAM) == 1


def test_cancel_before_start(q, cfg):
    FakeHandler.fail = False
    enqueue(q)
    q.r.hset(c.job_key("j1"), "cancel_requested", "1")
    process(q, ModelManager(60), cfg, q.next_delivery())
    assert q.get_job("j1")["status"] == "cancelled"


def test_crashed_worker_job_is_reclaimed(q, cfg):
    enqueue(q)
    # simulate a worker that read the message and died without ack
    q.r.xreadgroup(c.CONSUMER_GROUP, "dead-worker", {"jobs:transcribe": ">"}, count=1)
    d = q.next_delivery()  # claim_idle_ms=0 in test cfg
    assert d is not None and d.job_id == "j1"


def test_ensure_groups_until_ready_retries_and_recovers(q):
    attempts = 0
    real_ensure = q.ensure_groups

    def flaky_ensure():
        nonlocal attempts
        attempts += 1
        if attempts < 3:
            raise redis.TimeoutError("waiting for tailscale")
        real_ensure()

    q.ensure_groups = flaky_ensure
    stop = threading.Event()
    assert ensure_groups_until_ready(q, stop, retry_s=0.01) is True
    assert attempts == 3


def test_ensure_groups_until_ready_stops_cleanly(q):
    def always_down():
        raise redis.ConnectionError("offline")

    q.ensure_groups = always_down
    stop = threading.Event()
    stop.set()
    assert ensure_groups_until_ready(q, stop, retry_s=0.01) is False
