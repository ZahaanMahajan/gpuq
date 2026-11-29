"""Redis Streams wrapper: consumer group, crash recovery, retries, job-state hash."""
from __future__ import annotations

import json
import logging
import time
from dataclasses import dataclass
from datetime import datetime, timezone

import redis

from . import contract as c
from .config import Config

log = logging.getLogger(__name__)


def now_iso() -> str:
    return datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")


@dataclass
class Delivery:
    stream: str
    msg_id: str
    job_id: str


class JobQueue:
    def __init__(self, r: redis.Redis, cfg: Config):
        self.r, self.cfg = r, cfg
        self.streams = [c.stream(t) for t in cfg.job_types]

    def ensure_groups(self) -> None:
        for s in self.streams:
            try:
                self.r.xgroup_create(s, c.CONSUMER_GROUP, id="0", mkstream=True)
            except redis.ResponseError as e:
                if "BUSYGROUP" not in str(e):
                    raise

    # --- consuming -------------------------------------------------------
    def next_delivery(self) -> Delivery | None:
        """Stale pending jobs (crashed worker) first, then new messages."""
        for s in self.streams:
            res = self.r.xautoclaim(
                s, c.CONSUMER_GROUP, self.cfg.worker_name,
                min_idle_time=self.cfg.claim_idle_ms, start_id="0-0", count=1,
            )
            msgs = res[1]
            if msgs:
                msg_id, fields = msgs[0]
                log.warning("reclaimed stale job %s", fields.get("job_id"))
                return Delivery(s, msg_id, fields["job_id"])
        res = self.r.xreadgroup(
            c.CONSUMER_GROUP, self.cfg.worker_name,
            {s: ">" for s in self.streams}, count=1, block=self.cfg.block_ms,
        )
        if not res:
            return None
        stream, msgs = res[0]
        msg_id, fields = msgs[0]
        return Delivery(stream, msg_id, fields["job_id"])

    def ack(self, d: Delivery) -> None:
        self.r.xack(d.stream, c.CONSUMER_GROUP, d.msg_id)

    # --- job state -------------------------------------------------------
    def get_job(self, job_id: str) -> dict[str, str]:
        return self.r.hgetall(c.job_key(job_id))

    def update(self, job_id: str, **fields: object) -> None:
        mapping = {k: ("" if v is None else str(v)) for k, v in fields.items()}
        key = c.job_key(job_id)
        self.r.hset(key, mapping=mapping)
        self.r.expire(key, self.cfg.job_ttl_s)
        self.r.publish(c.events_channel(job_id), json.dumps(mapping))

    def is_cancel_requested(self, job_id: str) -> bool:
        return self.r.hget(c.job_key(job_id), "cancel_requested") == "1"

    def retry_or_fail(self, d: Delivery, job: dict[str, str], error: str) -> None:
        attempts = int(job.get("attempts", "0")) + 1
        if attempts < self.cfg.max_attempts:
            self.update(d.job_id, status="queued", attempts=attempts, error=error, progress=0)
            self.r.xadd(d.stream, {"job_id": d.job_id})
        else:
            self.update(d.job_id, status="failed", attempts=attempts, error=error,
                        finished_at=now_iso())
            self.r.xadd(c.DEAD_LETTER_STREAM, {"job_id": d.job_id, "error": error[:500]})
        self.ack(d)

    # --- worker presence -------------------------------------------------
    def heartbeat(self, info: dict) -> None:
        payload = {**info, "ts": int(time.time()), "job_types": list(self.cfg.job_types)}
        self.r.set(c.worker_key(self.cfg.worker_name), json.dumps(payload),
                   ex=self.cfg.heartbeat_s * 3)
