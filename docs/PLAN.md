# gpuq Project Status & Phase-Wise Completion Plan

> **Last updated:** 2026-12-03
> **Host & GPU target observed:** Fedora Linux 45 (Workstation Edition) · NVIDIA GeForce RTX 4070 Ti (12,282 MiB / 12 GB VRAM)
> **Cloud / Hybrid extension:** See [architecture.md](../architecture.md), [CLOUD_PLAN.md](CLOUD_PLAN.md), and [cloud_context.md](../cloud_context.md) for the completed AWS + Tailscale hybrid phases (`C1–C5`).

This document records **what has already been built** in the repository, **what differences exist** from the initial architecture notes, **known gaps**, and a **concrete phase-wise plan** to finish the remaining work.

---

## 1. Phase Mapping & Reality Check

The original architectural outline numbered phases `0–7`. During implementation, the repository added an explicit operations/cleanup phase (`Phase 4`) in [README.md](../README.md), shifting subsequent phases by `+1`:

| Repo Phase ([README.md](../README.md)) | Original Plan Equivalent | Scope | Status |
|---|---|---|---|
| **Phase 0** — Foundation | Phase 0. Prereqs | Prerequisites scripts, Rust workspace, CI, ADRs, shared schema contract | **Done** |
| **Phase 1** — Worker | Phase 1. Worker MVP | Python worker, Redis Streams consumer loop, `ModelManager`, `WhisperHandler` | **Done** (`transcribe` only) |
| **Phase 2** — API | Phase 2. API MVP | `gpuq-api` (`axum`), Redis Streams producer/SSE/cancel, k8s manifests | **Done** (core endpoints) |
| **Phase 3** — Storage (NAS) | Phase 3. Storage | Shared NAS NFS PV/PVC + PC `/mnt/nas/gpuq` mount + streaming upload/download | **Done** (retention cron pending) |
| **Phase 4** — Cleanup & Ops Tooling | *(added in repo)* | `Makefile`, `doctor.sh`, `roundtrip.sh`, `gpuq-login.sh`, `rotate-secrets.sh`, runbook | **Done** |
| **Phase 5** — TUI | Phase 4. TUI MVP | `crates/tui` (`ratatui`), submit/queue/result/worker screens (polling MVP) | **Done** |
| **Phase 6** — Image / TTS / Music | Phase 5. Image + TTS | `image`, `tts`, `music` handlers, 12 GB VRAM management, API param validation | **Done** (code & tests; live GPU build/smoke pending) |
| **Phase 7** — Polish | Phase 6. Realtime + polish | SSE in TUI, cancel/terminate/purge/bulk delete, image/audio previews, queue depth stats, UX polish | **Done** |
| **Phase 8** — Hardening | Phase 7. Hardening | TLS (`cert-manager`), Traefik SSE/upload tuning, `/metrics`, local Redis PVC, backups, NAS GC | **Done** |

> **Minor stale comments in repo:**
> - [deploy/k8s/redis/redis.yaml](../deploy/k8s/redis/redis.yaml#L45) comments `# ... (revisit in Phase 7)` (now **Phase 8**).

### Architecture Deviations from Initial Draft (Already Decided)

Several pragmatic choices were made during Phases 0–4 and are now the established baseline:

1. **NAS NFS instead of MinIO/S3:** Shared storage uses a single NAS folder (`192.168.29.100:/kubernetes/gpuq`) mounted into API pods via static CSI PV/PVC (`nfs.csi.k8s.io`) and on the PC at `/mnt/nas/gpuq` (both running as `uid 1000`). See [docs/nas-setup.md](nas-setup.md) and [deploy/k8s/storage/gpuq-data.yaml](../deploy/k8s/storage/gpuq-data.yaml).
2. **Two-step Upload + Submit instead of Multipart:** Files are streamed raw to `POST /v1/uploads?name=...` (atomic `.tmp-*` write + `sync_all` + rename) returning `input_key`, then referenced in JSON on `POST /v1/jobs`. See [crates/api/src/routes.rs](../crates/api/src/routes.rs).
3. **Redis NodePort instead of MetalLB LoadBalancer:** MetalLB's pool had no free IP, so LAN worker access uses `NodePort 30379` (`redis-lan` Service in [deploy/k8s/redis/redis.yaml](../deploy/k8s/redis/redis.yaml)).
4. **Traefik Ingress:** Cluster Ingress uses `ingressClassName: traefik` ([deploy/k8s/api/api.yaml](../deploy/k8s/api/api.yaml)).

---

## 2. What Is Done (Phases 0–4 Inventory)

### Phase 0 — Foundation & Shared Contract
- **Workspace & Toolchain:** [Cargo.toml](../Cargo.toml), [rust-toolchain.toml](../rust-toolchain.toml), [rustfmt.toml](../rustfmt.toml) (`unsafe_code = "forbid"`, `clippy::all` warnings).
- **CI Pipeline:** [.github/workflows/ci.yml](../.github/workflows/ci.yml) runs `cargo fmt --check`, `cargo clippy -- -D warnings`, `cargo test --workspace` (with Redis 7.4 service), `ruff check worker`, and `pytest worker`.
- **Prerequisite Scripts:** [scripts/verify-gpu.sh](../scripts/verify-gpu.sh) and [scripts/verify-cluster.sh](../scripts/verify-cluster.sh).
- **ADRs:** [docs/adr/0001-worker-pulls-from-redis.md](adr/0001-worker-pulls-from-redis.md) and [docs/adr/0002-python-worker-rust-everything-else.md](adr/0002-python-worker-rust-everything-else.md).
- **Shared Contract (`v1`):**
  - Example fixture: [contracts/job.example.json](../contracts/job.example.json).
  - Rust crate `gpuq-types` ([crates/types/src/lib.rs](../crates/types/src/lib.rs)): `SCHEMA_VERSION = 1`, `JobType` (`transcribe`, `image`, `tts`, `music`), `JobStatus` (`queued`, `running`, `done`, `failed`, `cancelled`), `Job` struct, Redis key helpers (`keys::stream`, `keys::job`, `keys::events`, `keys::worker`, `CONSUMER_GROUP = "gpu-workers"`, `DEAD_LETTER_STREAM = "jobs:dead"`), `to_hash()` / `from_hash()`, and round-trip unit tests.
  - Python mirror ([worker/src/gpuq_worker/contract.py](../worker/src/gpuq_worker/contract.py)) verified against `job.example.json` in [worker/tests/test_contract.py](../worker/tests/test_contract.py).

### Phase 1 — GPU Worker MVP (`worker/`)
- **Container & Compose:** [worker/Dockerfile](../worker/Dockerfile) (`nvidia/cuda:12.4.1-cudnn-runtime-ubuntu22.04`, `ffmpeg`, non-root `uid 1000`, `HF_HOME=/models`) and [worker/docker-compose.yml](../worker/docker-compose.yml) (GPU reservation, `restart: unless-stopped`, `hf-cache` volume, NAS bind mount, optional `dev` Redis profile).
- **Queue Engine ([worker/src/gpuq_worker/queue.py](../worker/src/gpuq_worker/queue.py)):**
  - `ensure_groups()` creates consumer groups (`MKSTREAM`).
  - `next_delivery()` runs `XAUTOCLAIM` first (reclaiming crashed pending jobs after `claim_idle_ms`) then `XREADGROUP`.
  - `update()` updates `job:{id}` hash, refreshes 7-day TTL, and `PUBLISH`es updates to `job:{id}:events`.
  - `retry_or_fail()` increments `attempts`, re-queues up to `max_attempts` (default `3`), or moves to `jobs:dead` DLQ.
  - `heartbeat()` writes `worker:{name}` JSON with TTL `heartbeat_s * 3` (`15s`).
- **Model & Handler Framework:**
  - [worker/src/gpuq_worker/model_manager.py](../worker/src/gpuq_worker/model_manager.py): keeps at most one handler resident in VRAM; unloads on `job_type` switch or after `idle_unload_s` (default `600s`).
  - [worker/src/gpuq_worker/handlers/base.py](../worker/src/gpuq_worker/handlers/base.py) & [\_\_init\_\_.py](../worker/src/gpuq_worker/handlers/__init__.py): `Handler`, `JobContext`, `Cancelled`, lazy `@register` registry.
  - [worker/src/gpuq_worker/handlers/whisper.py](../worker/src/gpuq_worker/handlers/whisper.py): `WhisperHandler` (`transcribe`) via `faster-whisper` (`large-v3-turbo` default, `cuda`, `float16`, `vad_filter=True`), segment-level progress & cancellation checks, writes `outputs/{job_id}.json`.
- **Runtime Loop ([worker/src/gpuq_worker/main.py](../worker/src/gpuq_worker/main.py)):**
  - `SIGINT`/`SIGTERM` shutdown, background heartbeat thread with `nvidia-smi` telemetry (`gpu`, `vram_used_mb`, `vram_total_mb`, `gpu_util`), `mount_ok()` guard via `DATA_MARKER`, OOM model unload on failure.
- **Unit Tests:** [worker/tests/test_worker.py](../worker/tests/test_worker.py), [test_contract.py](../worker/tests/test_contract.py), [test_marker.py](../worker/tests/test_marker.py) (using `fakeredis`).

### Phase 2 — API Service & Kubernetes Manifests
- **API Implementation ([crates/api/](../crates/api/)):**
  - `GET /healthz` and `GET /readyz` (pings Redis).
  - Constant-time Bearer token auth middleware ([crates/api/src/auth.rs](../crates/api/src/auth.rs), requires `API_TOKEN` >= 16 chars).
  - `POST /v1/uploads?name=...`: streaming upload capped at `MAX_UPLOAD_BYTES` (default 2 GiB), server-generated filename, `sync_all`, atomic rename.
  - `POST /v1/jobs`: validates `params` object, `input_key` path safety and existence on `/data`, atomically writes hash + TTL + `jobs:index` ZSET + `XADD`.
  - `GET /v1/jobs?limit=...`: returns recent jobs (`1..200`) and prunes expired IDs from `jobs:index`.
  - `GET /v1/jobs/{id}`: reads job state hash.
  - `DELETE /v1/jobs/{id}`: sets `cancel_requested=1`, marks `queued` jobs `cancelled` immediately, publishes to `job:{id}:events`.
  - `GET /v1/jobs/{id}/events`: SSE stream via Redis Pub/Sub + 15s fallback poll; exits on terminal state.
  - `GET /v1/jobs/{id}/result`: validates `outputs/` prefix + traversal, streams file with `Content-Type`, `Content-Length`, `Content-Disposition`.
  - `GET /v1/worker`: scans `worker:*` keys and returns `{ "online": bool, "workers": [...] }`.
  - Background sweeper (`cleanup_stale_uploads`) deletes orphaned `.tmp-*` files older than 1 hour.
  - Multi-stage distroless Docker build ([crates/api/Dockerfile](../crates/api/Dockerfile)).
  - Redis-backed integration test suite ([crates/api/tests/api.rs](../crates/api/tests/api.rs)).
- **Kubernetes Manifests ([deploy/k8s/](../deploy/k8s/)):**
  - Namespace `gpuq` ([00-namespace.yaml](../deploy/k8s/00-namespace.yaml)).
  - Redis StatefulSet (`redis:7.4-alpine`, AOF `--appendonly yes --appendfsync everysec`, `fix-perms` initContainer, ClusterIP + NodePort `30379`) ([redis.yaml](../deploy/k8s/redis/redis.yaml)).
  - API Deployment (2 replicas, `uid 1000`, `readOnlyRootFilesystem`, probes, ClusterIP + Traefik Ingress) ([api.yaml](../deploy/k8s/api/api.yaml)).
  - Example secret templates (`secret.example.yaml`).

### Phase 3 — Shared NAS Storage
- Static NFS PV + PVC `gpuq-data` (`250Gi`, `ReadWriteMany`, `Retain`, `nfsvers=4.1`) in [deploy/k8s/storage/gpuq-data.yaml](../deploy/k8s/storage/gpuq-data.yaml).
- PC automount guide in [docs/nas-setup.md](nas-setup.md).
- Worker `DATA_MARKER` safety check in [worker/src/gpuq_worker/config.py](../worker/src/gpuq_worker/config.py) & [main.py](../worker/src/gpuq_worker/main.py).

### Phase 4 — Operations & Developer Tooling
- [Makefile](../Makefile) targets (`doctor`, `login`, `rotate`, `test`, `test-worker`, `lint`, `worker-up/down/logs`, `api-deploy/logs`, `redis-apply`, `storage-apply`, `clean-results`, `tui`).
- End-to-end health diagnostic ([scripts/doctor.sh](../scripts/doctor.sh)), login helper ([scripts/gpuq-login.sh](../scripts/gpuq-login.sh)), CLI round-trip test ([scripts/roundtrip.sh](../scripts/roundtrip.sh)), secret rotation ([scripts/rotate-secrets.sh](../scripts/rotate-secrets.sh)), shared curl/port-forward helper ([scripts/lib.sh](../scripts/lib.sh)).
- Owner's guide ([docs/OPERATIONS.md](OPERATIONS.md)).

### Phase 5 — TUI MVP (`crates/tui`) *(Implemented)*
- **Shared DTOs ([crates/types/src/lib.rs](../crates/types/src/lib.rs)):** Added `SubmitJobRequest`, `UploadResponse`, `WorkerInfo`, `WorkersResponse`, `ApiErrorBody`, `TranscriptSegment`, `TranscriptResult`, reused in [crates/api/src/routes.rs](../crates/api/src/routes.rs).
- **TUI Crate ([crates/tui/](../crates/tui/)):** `gpuq` binary (`ratatui 0.30` + `crossterm 0.29` + `tokio` + `reqwest 0.12` with `rustls-tls`) added to [Cargo.toml](../Cargo.toml) and `make tui` in [Makefile](../Makefile).
- **Unified Config ([crates/tui/src/config.rs](../crates/tui/src/config.rs)):** Precedence CLI flags > `GPUQ_*` env vars > `~/.config/gpuq/config.toml` > `~/.config/gpuq/config` (`KEY=VALUE` from `make login`).
- **Streaming HTTP Client ([crates/tui/src/client.rs](../crates/tui/src/client.rs)):** Streams uploads to `POST /v1/uploads` with progress updates, submits jobs, polls `/v1/jobs` & `/v1/worker`, and downloads `/v1/jobs/{id}/result`.
- **4-Screen Terminal UI ([app.rs](../crates/tui/src/app.rs), [ui.rs](../crates/tui/src/ui.rs), [picker.rs](../crates/tui/src/picker.rs)):** Queue table + details, Submit form with local audio File Picker modal, Result Viewer (timestamped segments / full text toggle + local save to `~/gpuq-results`), and System worker/GPU/VRAM dashboard.
- **Note:** End-to-end interactive test against the live cluster API (`make tui` after `make login`) should be verified on the user's cluster when ready.

---

## 3. Remaining Infrastructure Gaps (Phase 8 Scope)

1. **No Prometheus `/metrics` endpoint:** `crates/api` exposes `/healthz` and `/readyz`, but not `/metrics` or a `ServiceMonitor`.
2. **Ingress needs real host, TLS, and SSE/upload tuning:** [deploy/k8s/api/api.yaml](../deploy/k8s/api/api.yaml) still has `host: gpuq.home.arpa` (while [docs/OPERATIONS.md](OPERATIONS.md) mentions `gpuq.zahaan.online`), no `tls:`/`cert-manager` section, and no explicit Traefik buffering/timeout/body-size middleware configuration.
3. **Redis AOF on NFS + unfirewalled NodePort:** [deploy/k8s/redis/redis.yaml](../deploy/k8s/redis/redis.yaml) mounts `cocktail-nfs-storage` (NFS) for Redis AOF and exposes `NodePort 30379` without a `NetworkPolicy` or documented host firewall rule restricting access to `192.168.29.146`.
4. **No server-side NAS retention cleanup:** Redis job hashes expire in 7 days (`job_ttl_secs`), but files under `/kubernetes/gpuq/{inputs,outputs}` stay on the NAS forever (`make clean-results` only prunes local `~/gpuq-results/*.json`).

---

## 4. Phase-Wise Completion Plan (Remaining: Phase 8)

### Phase 5 — TUI MVP (`crates/tui`) — *Done (pending live cluster smoke test)*

> Implemented in [crates/tui/](../crates/tui/) and [crates/types/src/lib.rs](../crates/types/src/lib.rs). Next: verify `make tui` interactively against the cluster after `make login`, and proceed to Phase 6.

<details>
<summary>Completed Phase 5 tasks</summary>

1. Shared DTOs in `gpuq-types` (`SubmitJobRequest`, `UploadResponse`, `WorkerInfo`, `WorkersResponse`, `ApiErrorBody`, `TranscriptSegment`, `TranscriptResult`).
2. `crates/tui` (`gpuq` binary) added to workspace `Cargo.toml` and `Makefile` (`make tui`).
3. Unified config loader (`~/.config/gpuq/config.toml` + `~/.config/gpuq/config` from `make login`).
4. Streaming HTTP `ApiClient` (`upload_file` progress, `submit_job`, `list_jobs`, `workers`, `download_result`, `readyz`) with 1s background polling.
5. Four `ratatui` screens: Queue, Submit (with local File Picker modal), Result Viewer (segments/full text toggle + local save), and System (worker + GPU/VRAM gauges).
6. Unit tests covering config resolution, file picker, app state, mock HTTP client round-trip, and `TestBackend` rendering.

</details>

---

### Phase 6 — Image, TTS & Music Handlers (RTX 4070 Ti · 12 GB VRAM) — *Done (live GPU build/smoke pending)*

> Implemented across [worker/](../worker/), [crates/api/src/routes.rs](../crates/api/src/routes.rs), and [crates/tui/](../crates/tui/). Rebuild the worker container (`make worker-up`) and API (`make api-deploy`) and update `JOB_TYPES=transcribe,image,tts,music` in your local `worker/.env` to exercise on the live GPU.

<details>
<summary>Completed Phase 6 tasks & 12 GB VRAM model lineup</summary>

| Job Type | Default Model | Supported Alternatives | 12 GB VRAM Strategy |
|---|---|---|---|
| `transcribe` | `faster-whisper` (`large-v3-turbo`) | `large-v3`, `medium`, `small`, `base`, `tiny` | CTranslate2 `float16` |
| `image` | `flux-schnell` (`FLUX.1-schnell`) | `sdxl`, `flux-dev`*, `sd3.5-medium`* | 4-bit NF4 `bitsandbytes` (`transformer` + `text_encoder_2`) + `enable_model_cpu_offload()` + VAE slicing/tiling |
| `tts` | `kokoro-82m` (`Kokoro-82M`) | Custom HF Kokoro repo | Lightweight ~0.5–1 GB VRAM, 24 kHz WAV |
| `music` | `musicgen-stereo-medium` | `musicgen-stereo-small`, `musicgen-stereo-large`, `stable-audio-open`* | `float16` stereo (~4.5 GB VRAM) + `BaseStreamer` cancel/progress |

\* Gated Hugging Face models (`flux-dev`, `sd3.5-medium`, `stable-audio-open`) require `HF_TOKEN` in `worker/.env`.

1. Added `image.py`, `tts.py`, and `music.py` under [worker/src/gpuq_worker/handlers/](../worker/src/gpuq_worker/handlers/), shared `free_cuda_memory()` / `atomic_write_via_temp()` in `base.py`, lazy registration in `__init__.py`, failed-`load()` cleanup + `type:model` status in `model_manager.py`, and broadened OOM cleanup in `main.py`.
2. Updated [worker/Dockerfile](../worker/Dockerfile) (`espeak-ng`, `libsndfile1`, CUDA 12.4 PyTorch wheels), [worker/requirements.txt](../worker/requirements.txt), [worker/pyproject.toml](../worker/pyproject.toml), and [worker/.env.example](../worker/.env.example).
3. Added per-type `POST /v1/jobs` validation in [crates/api/src/routes.rs](../crates/api/src/routes.rs) and tests in [crates/api/tests/api.rs](../crates/api/tests/api.rs).
4. Updated TUI Submit form fields & validation in [crates/tui/src/app.rs](../crates/tui/src/app.rs) and [ui.rs](../crates/tui/src/ui.rs) (`Steps`, `Size`, `Seed`, `Voice`, `Speed`, `Duration`).
5. Added unit tests in [worker/tests/test_handlers.py](../worker/tests/test_handlers.py) covering registry resolution, `ModelManager` switching/recovery, and mocked `image`/`tts`/`music` run & cancellation flows.

</details>

---

### Phase 7 — Realtime UX, Job Lifecycle & Media Previews — *Done*

> Implemented across [crates/types/](../crates/types/), [crates/api/](../crates/api/), [worker/src/gpuq_worker/main.py](../worker/src/gpuq_worker/main.py), and [crates/tui/](../crates/tui/). Deploy the updated API (`make api-deploy`) and run `make tui` to use all new controls live.

<details>
<summary>Completed Phase 7 tasks</summary>

1. **Cancel, Force-Terminate, Purge & Bulk Delete:**
   - `DELETE /v1/jobs/{id}` supports graceful cancel, `?terminate=true` (immediate termination of `queued`/`running`), and `?purge=true&files=true|false` (removes Redis hash + index entry for `done`/`failed`/`cancelled` or active jobs, plus safe NAS file removal).
   - `DELETE /v1/jobs?scope=failed|cancelled|done|terminal&files=...` for bulk queue cleanup.
   - Worker ([main.py](../worker/src/gpuq_worker/main.py)) checks if a running job was cancelled or purged right before marking `done`.
2. **Queue Depths & DLQ Telemetry:** `GET /v1/worker` returns `streams` (`XLEN` + `XPENDING` per `jobs:{type}`) and `dead_letter_count` (`XLEN jobs:dead`).
3. **Real-Time SSE & ETA in TUI:** Custom chunked `SseParser` + `watch_job_events()` streams `GET /v1/jobs/{id}/events` for active jobs (`⚡ live`) alongside ETA computation.
4. **Rich Media Result Viewer:**
   - Inline terminal image rendering via `ratatui-image` (`v11`, `crossterm` pure Rust — Kitty/Sixel/iTerm2 + halfblocks fallback) + `xdg-open` launch (`o`).
   - Audio WAV header parser + process-based playback controller ([audio.rs](../crates/tui/src/audio.rs) supporting `mpv`/`ffplay`/`pw-play`/`paplay`/`aplay`) with play/pause (`Space`/`p`), stop (`x`), and live progress gauge.
5. **UI Overhaul & Queue Controls:** Rounded borders, queue summary bar + filter (`f`), 2-column detail/submit/system layouts, contextual 12 GB VRAM model guide, rolling GPU util sparkline, job cloning (`R`), and confirmation modals (`c` cancel/terminate, `d` delete, `X` bulk clear).

</details>

---

### Phase 8 — Hardening, Security, Observability & Backups — *Done*

> Implemented across [crates/api/](../crates/api/), [deploy/](../deploy/), [worker/docker-compose.yml](../worker/docker-compose.yml), [scripts/](../scripts/), [Makefile](../Makefile), and [docs/OPERATIONS.md](OPERATIONS.md). Run the rollout steps in [OPERATIONS.md](OPERATIONS.md#phase-8-hardening--production-rollout) to apply them on the live cluster.

<details>
<summary>Completed Phase 8 tasks</summary>

1. **TLS & Traefik Tuning:** Updated [deploy/k8s/api/api.yaml](../deploy/k8s/api/api.yaml) (`gpuq.zahaan.online`, `cert-manager` TLS, Prometheus annotations), added [deploy/k8s/api/traefik.yaml](../deploy/k8s/api/traefik.yaml) (`ServersTransport` `responseHeaderTimeout: 0s` & `Middleware` `X-Accel-Buffering: no`), added SSE `X-Accel-Buffering: no` / `Cache-Control: no-cache, no-transform` headers in [crates/api/src/routes.rs](../crates/api/src/routes.rs), and updated [scripts/gpuq-login.sh](../scripts/gpuq-login.sh) to verify HTTPS certificates by default (`--insecure` opt-in).
2. **Redis Durability & Network Security:** Updated [deploy/k8s/redis/redis.yaml](../deploy/k8s/redis/redis.yaml) (using `cocktail-nfs-storage`, the cluster's available CSI StorageClass, + `exec` liveness probe) and added [deploy/k8s/redis/networkpolicy.yaml](../deploy/k8s/redis/networkpolicy.yaml) limiting Redis port `6379` to `gpuq-api` pods and worker PC `192.168.29.146/32`.
3. **Prometheus Metrics & Grafana:** Added pure-Rust Prometheus exposition (`GET /metrics` + HTTP middleware) in [crates/api/src/metrics.rs](../crates/api/src/metrics.rs), added `ServiceMonitor`, GPU endpoint scrape, and `PrometheusRule` alerts in [deploy/k8s/monitoring/](../deploy/k8s/monitoring/), added `nvidia_gpu_exporter` in [worker/docker-compose.yml](../worker/docker-compose.yml), and committed [deploy/grafana/gpuq-dashboard.json](../deploy/grafana/gpuq-dashboard.json).
4. **Automated NAS Retention & Backups:** Added `gpuq-nas-cleanup` `CronJob` in [deploy/k8s/storage/cleanup-cronjob.yaml](../deploy/k8s/storage/cleanup-cronjob.yaml) (guards on `/data/.gpuq-mounted`, prunes files >30d and `.tmp-*` >1d) and documented backup/restore procedures in [OPERATIONS.md](OPERATIONS.md).
5. **DLQ Tooling, Doctor Checks & Survival Runbooks:** Added [scripts/dlq.sh](../scripts/dlq.sh) (`list` / `replay` / `purge`), hardened [scripts/doctor.sh](../scripts/doctor.sh) & [Makefile](../Makefile), and documented worker-kill, Redis-restart, and secret-rotation survival drills in [OPERATIONS.md](OPERATIONS.md).

</details>

---

## 5. Rollout & Verification Next Steps

All planned Phases 0–8 are implemented in code and manifests. On your workstation + homelab cluster:
1. Run `make traefik-apply api-deploy storage-apply monitoring-apply redis-apply`.
2. Run `make worker-up` (starts `worker` + `nvidia_gpu_exporter`) and `./scripts/gpuq-login.sh https://gpuq.zahaan.online`.
3. Import [deploy/grafana/gpuq-dashboard.json](../deploy/grafana/gpuq-dashboard.json) into Grafana and verify end-to-end health with `make doctor`, `./scripts/roundtrip.sh`, and `make tui`.
