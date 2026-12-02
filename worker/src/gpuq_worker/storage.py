"""Storage backend abstraction (local/NFS filesystem and S3-compatible object storage)."""
from __future__ import annotations

import os
import shutil
import tempfile
from collections.abc import Iterator
from contextlib import contextmanager
from dataclasses import dataclass
from typing import Any, Protocol
from urllib.parse import urlparse

from .config import Config


class S3ClientProtocol(Protocol):
    def download_file(self, bucket: str, key: str, filename: str) -> Any: ...
    def upload_file(self, filename: str, bucket: str, key: str) -> Any: ...


@dataclass
class JobWorkspace:
    input_path: str | None
    output_dir: str
    _publisher: Any = None

    def publish_result(self, result_key: str) -> None:
        if self._publisher is not None:
            self._publisher(result_key)


class StorageBackend(Protocol):
    is_local: bool

    @contextmanager
    def job_workspace(self, job_id: str, input_key: str | None) -> Iterator[JobWorkspace]: ...


def _validate_rel_key(key: str) -> str:
    if not key or key.startswith("/") or "\\" in key or "\x00" in key:
        raise ValueError(f"unsafe storage key: {key!r}")
    parts = key.split("/")
    if any(p in ("", ".", "..") for p in parts):
        raise ValueError(f"unsafe storage key: {key!r}")
    return key


class LocalStorage:
    is_local = True

    def __init__(self, data_dir: str):
        self.data_dir = data_dir

    @contextmanager
    def job_workspace(self, job_id: str, input_key: str | None) -> Iterator[JobWorkspace]:
        input_path = None
        if input_key:
            safe_key = _validate_rel_key(input_key)
            input_path = os.path.join(self.data_dir, safe_key)
        yield JobWorkspace(
            input_path=input_path,
            output_dir=os.path.join(self.data_dir, "outputs"),
        )


class S3Storage:
    is_local = False

    def __init__(
        self,
        bucket: str,
        prefix: str = "",
        endpoint_url: str | None = None,
        client: S3ClientProtocol | None = None,
    ):
        if not bucket:
            raise ValueError("S3 STORAGE_URL must include a bucket name (s3://<bucket>)")
        self.bucket = bucket
        self.prefix = prefix.strip("/")
        if client is None:
            import boto3

            kwargs: dict[str, Any] = {}
            if endpoint_url:
                kwargs["endpoint_url"] = endpoint_url
            client = boto3.client("s3", **kwargs)
        self.client = client

    def _object_key(self, rel_key: str) -> str:
        safe = _validate_rel_key(rel_key)
        return f"{self.prefix}/{safe}" if self.prefix else safe

    @contextmanager
    def job_workspace(self, job_id: str, input_key: str | None) -> Iterator[JobWorkspace]:
        scratch = tempfile.mkdtemp(prefix=f"gpuq-{job_id}-")
        output_dir = os.path.join(scratch, "outputs")
        os.makedirs(output_dir, exist_ok=True)
        try:
            local_input = None
            if input_key:
                safe_in = _validate_rel_key(input_key)
                local_input = os.path.join(scratch, safe_in)
                os.makedirs(os.path.dirname(local_input), exist_ok=True)
                self.client.download_file(self.bucket, self._object_key(safe_in), local_input)

            def publish(result_key: str) -> None:
                safe_out = _validate_rel_key(result_key)
                local_out = os.path.join(scratch, safe_out)
                if not os.path.isfile(local_out):
                    raise FileNotFoundError(
                        f"handler returned {result_key!r}, but {local_out} does not exist"
                    )
                self.client.upload_file(local_out, self.bucket, self._object_key(safe_out))

            yield JobWorkspace(
                input_path=local_input,
                output_dir=output_dir,
                _publisher=publish,
            )
        finally:
            shutil.rmtree(scratch, ignore_errors=True)


def storage_from_config(cfg: Config) -> StorageBackend:
    if not cfg.storage_url:
        return LocalStorage(cfg.data_dir)
    parsed = urlparse(cfg.storage_url)
    if parsed.scheme == "file":
        if not parsed.path:
            raise ValueError(f"invalid file:// STORAGE_URL: {cfg.storage_url!r}")
        return LocalStorage(parsed.path)
    if parsed.scheme in ("s3", "s3a"):
        return S3Storage(
            bucket=parsed.netloc,
            prefix=parsed.path,
            endpoint_url=cfg.s3_endpoint_url,
        )
    raise ValueError(
        f"unsupported STORAGE_URL scheme {parsed.scheme!r}; expected file:// or s3://"
    )
