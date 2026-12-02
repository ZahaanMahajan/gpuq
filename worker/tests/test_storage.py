import json
import os
from dataclasses import replace

import pytest

from gpuq_worker import contract as c
from gpuq_worker.handlers import Handler, register
from gpuq_worker.main import mount_ok, process
from gpuq_worker.model_manager import ModelManager
from gpuq_worker.queue import JobQueue
from gpuq_worker.storage import LocalStorage, S3Storage, storage_from_config


class FakeS3Client:
    def __init__(self):
        self.objects: dict[tuple[str, str], bytes] = {}

    def download_file(self, bucket: str, key: str, filename: str) -> None:
        data = self.objects[(bucket, key)]
        with open(filename, "wb") as f:
            f.write(data)

    def upload_file(self, filename: str, bucket: str, key: str) -> None:
        with open(filename, "rb") as f:
            self.objects[(bucket, key)] = f.read()


@register
class S3DummyHandler(Handler):
    job_type = "tts"
    fail = False

    def load(self, params): ...
    def unload(self): ...

    def run(self, ctx):
        if S3DummyHandler.fail:
            raise RuntimeError("boom")
        assert ctx.input_path is not None
        with open(ctx.input_path, "rb") as f:
            payload = f.read()
        result_key = f"outputs/{ctx.job_id}.wav"
        dest = os.path.join(os.path.dirname(ctx.output_dir), result_key)
        os.makedirs(os.path.dirname(dest), exist_ok=True)
        with open(dest, "wb") as f:
            f.write(payload + b":done")
        return result_key


def test_s3_storage_stages_uploads_and_cleans_temp_dir():
    client = FakeS3Client()
    client.objects[("gpuq-bucket", "inputs/demo.wav")] = b"audio-bytes"
    store = S3Storage("gpuq-bucket", client=client)

    scratch_dir = None
    with store.job_workspace("job1", "inputs/demo.wav") as ws:
        scratch_dir = os.path.dirname(ws.output_dir)
        assert ws.input_path is not None
        assert os.path.isfile(ws.input_path)
        out_file = os.path.join(scratch_dir, "outputs", "job1.wav")
        with open(out_file, "wb") as f:
            f.write(b"result-bytes")
        ws.publish_result("outputs/job1.wav")

    assert not os.path.exists(scratch_dir)
    assert client.objects[("gpuq-bucket", "outputs/job1.wav")] == b"result-bytes"


def test_s3_storage_cleans_up_on_exception_and_rejects_traversal():
    client = FakeS3Client()
    store = S3Storage("gpuq-bucket", prefix="env/dev", client=client)

    with pytest.raises(ValueError, match="unsafe storage key"):
        with store.job_workspace("job2", "../escape.wav"):
            pass

    scratch_dir = None
    with pytest.raises(RuntimeError, match="failed"):
        with store.job_workspace("job3", None) as ws:
            scratch_dir = os.path.dirname(ws.output_dir)
            raise RuntimeError("failed")
    assert scratch_dir is not None and not os.path.exists(scratch_dir)


def test_process_end_to_end_with_s3_storage(q, cfg):
    S3DummyHandler.fail = False
    tts_cfg = replace(cfg, job_types=("transcribe", "tts"))
    tts_q = JobQueue(q.r, tts_cfg)
    tts_q.ensure_groups()
    client = FakeS3Client()
    client.objects[("gpuq-bucket", "inputs/in.wav")] = b"raw"
    store = S3Storage("gpuq-bucket", client=client)

    tts_q.r.hset(
        c.job_key("j-s3"),
        mapping={
            "type": "tts",
            "status": "queued",
            "params": json.dumps({"text": "hi"}),
            "input_key": "inputs/in.wav",
            "attempts": "0",
        },
    )
    tts_q.r.xadd(c.stream("tts"), {"job_id": "j-s3"})
    d = tts_q.next_delivery()
    assert d is not None
    process(tts_q, ModelManager(60), tts_cfg, d, storage=store)

    job = tts_q.get_job("j-s3")
    assert job["status"] == "done"
    assert job["result_key"] == "outputs/j-s3.wav"
    assert client.objects[("gpuq-bucket", "outputs/j-s3.wav")] == b"raw:done"


def test_mount_ok_skips_marker_for_s3_and_checks_file_url(cfg, tmp_path):
    s3_cfg = replace(cfg, storage_url="s3://my-bucket", data_marker=".gpuq-mounted")
    assert mount_ok(s3_cfg)

    file_cfg = replace(cfg, storage_url=f"file://{tmp_path}", data_marker=".gpuq-mounted")
    assert not mount_ok(file_cfg)
    (tmp_path / ".gpuq-mounted").write_text("")
    assert mount_ok(file_cfg)


def test_storage_from_config_handles_local_and_invalid_schemes(cfg, tmp_path):
    assert isinstance(storage_from_config(cfg), LocalStorage)
    file_store = storage_from_config(replace(cfg, storage_url=f"file://{tmp_path}"))
    assert isinstance(file_store, LocalStorage)
    assert file_store.data_dir == str(tmp_path)
    with pytest.raises(ValueError, match="unsupported STORAGE_URL scheme"):
        storage_from_config(replace(cfg, storage_url="ftp://example.com/bucket"))
