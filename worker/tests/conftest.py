import fakeredis
import pytest

from gpuq_worker.config import Config
from gpuq_worker.queue import JobQueue


@pytest.fixture
def cfg(tmp_path):
    return Config(redis_url="redis://unused", data_dir=str(tmp_path), worker_name="w1",
                  block_ms=10, claim_idle_ms=0, max_attempts=2)


@pytest.fixture
def q(cfg):
    r = fakeredis.FakeRedis(decode_responses=True)
    queue = JobQueue(r, cfg)
    queue.ensure_groups()
    return queue
