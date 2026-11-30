# gpuq Project Status & Phase-Wise Completion Plan

> **Last updated:** 2026-11-29
> **Host & GPU target observed:** Fedora Linux 45 (Workstation Edition) · NVIDIA GeForce RTX 4070 Ti (12,282 MiB / 12 GB VRAM)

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
| **Phase 6** — Image / TTS / Music | Phase 5. Image + TTS | `image`, `tts`, `music` handlers, 12 GB VRAM management, API param validation | **Remaining** |
| **Phase 7** — Polish | Phase 6. Realtime + polish | SSE in TUI, cancel keybind, image/audio previews, queue depth stats, UX polish | **Remaining** |
| **Phase 8** — Hardening | Phase 7. Hardening | TLS (`cert-manager`), Traefik SSE/upload tuning, `/metrics`, local Redis PVC, backups, NAS GC | **Remaining** |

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

## 3. Known Gaps in Existing Components

Before/while implementing Phases 5–8, note these specific verified gaps in the current codebase:

1. **No Prometheus `/metrics` endpoint:** `crates/api` exposes `/healthz` and `/readyz`, but not `/metrics` or a `ServiceMonitor`.
2. **No queue depth in `/v1/worker`:** `/v1/worker` reports active worker heartbeats, not Redis stream lengths (`XLEN` / `XPENDING` for `jobs:*` and `jobs:dead`).
3. **Limited parameter validation on `POST /v1/jobs`:** [crates/api/src/routes.rs](../crates/api/src/routes.rs) enforces `input_key` for `transcribe` only; `image`, `tts`, and `music` payloads accept any JSON object today.
4. **Ingress needs real host, TLS, and SSE/upload tuning:** [deploy/k8s/api/api.yaml](../deploy/k8s/api/api.yaml) still has `host: gpuq.home.arpa` (while [docs/OPERATIONS.md](OPERATIONS.md) mentions `gpuq.zahaan.online`), no `tls:`/`cert-manager` section, and no explicit Traefik buffering/timeout/body-size middleware configuration.
5. **Redis AOF on NFS + unfirewalled NodePort:** [deploy/k8s/redis/redis.yaml](../deploy/k8s/redis/redis.yaml) mounts `cocktail-nfs-storage` (NFS) for Redis AOF and exposes `NodePort 30379` without a `NetworkPolicy` or documented host firewall rule restricting access to `192.168.29.146`.
6. **No server-side NAS retention cleanup:** Redis job hashes expire in 7 days (`job_ttl_secs`), but files under `/kubernetes/gpuq/{inputs,outputs}` stay on the NAS forever (`make clean-results` only prunes local `~/gpuq-results/*.json`).
7. **Single handler only:** `worker/` only implements `transcribe` (`faster-whisper`); `worker/Dockerfile` has no PyTorch, `diffusers`, TTS, or audio-generation dependencies.

---

## 4. Phase-Wise Completion Plan (Remaining: Phases 6–8)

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

### Phase 6 — Image, TTS & Music Handlers (RTX 4070 Ti · 12 GB VRAM)

**Goal:** Enable `image`, `tts`, and `music` job types end-to-end across worker, API validation, and TUI forms, fitting reliably within **12 GB VRAM** and switching cleanly without OOM.

#### Hardware-Tailored Model Picks (12 GB VRAM)
| Job Type | Default Model | Alternative / Notes | Expected Peak VRAM |
|---|---|---|---|
| `transcribe` | `faster-whisper` (`large-v3-turbo`, `float16`) | Already implemented | ~3–4 GB |
| `image` | **SDXL** (`stabilityai/stable-diffusion-xl-base-1.0`, `fp16`) or **SD 3.5 Medium** | **FLUX.1-schnell** (4-bit NF4 via `bitsandbytes` + `enable_model_cpu_offload()`) for FLUX quality within 12 GB | ~7–10 GB |
| `tts` | **Kokoro-82M** (lightweight, fast, multi-voice) | **F5-TTS** or **XTTS-v2** when `input_key` reference audio is supplied for voice cloning | ~1–4 GB |
| `music` | **MusicGen-small / medium** (`facebook/musicgen-small` or `medium`, `fp16`) | **Stable Audio Open 1.0** (`diffusers`) for SFX/instrumental clips | ~3–6 GB |

#### Tasks
1. **Worker Handlers ([worker/src/gpuq_worker/handlers/](../worker/src/gpuq_worker/handlers/)):**
   - `image.py` (`@register` `job_type = "image"`):
     - Load `diffusers` pipeline (`SDXL` / `FLUX` NF4 depending on `params.model`).
     - Validate/clamp `steps`, `width`, `height` (default `1024x1024`), `seed` (`torch.Generator("cuda").manual_seed(seed)`).
     - Use `callback_on_step_end` to call `ctx.check_cancel()` and `ctx.report_progress((step + 1) / total_steps)`.
     - Save PNG to `outputs/{job_id}.png` and return result key.
     - Explicit `unload()`: delete pipeline components, `gc.collect()`, `torch.cuda.empty_cache()`, `torch.cuda.ipc_collect()`.
   - `tts.py` (`@register` `job_type = "tts"`):
     - Generate speech from `params.text` (`voice`, `speed`, `model`; optional `ctx.input_path` for voice-cloning models).
     - Check `ctx.check_cancel()` across text chunks; report chunk progress.
     - Save WAV to `outputs/{job_id}.wav` (using `soundfile` / `scipy.io.wavfile`).
   - `music.py` (`@register` `job_type = "music"`):
     - Generate audio from `params.prompt` (`duration` clamped e.g. `1..30s`, `model`, `seed`).
     - Step/token progress callback + cancellation check.
     - Save WAV to `outputs/{job_id}.wav`.
   - Update [handlers/\_\_init\_\_.py](../worker/src/gpuq_worker/handlers/__init__.py) to lazy-import `image`, `tts`, `music`.
2. **Worker Packaging & Config:**
   - Update [worker/requirements.txt](../worker/requirements.txt), [worker/pyproject.toml](../worker/pyproject.toml), and [worker/Dockerfile](../worker/Dockerfile) to install PyTorch CUDA 12.4 wheels + `diffusers`, `transformers`, `accelerate`, `bitsandbytes`, `safetensors`, `Pillow`, `soundfile`, plus the chosen TTS package (`kokoro` / `espeak-ng` system dep if needed).
   - Update [worker/.env.example](../worker/.env.example) default `JOB_TYPES=transcribe,image,tts,music`.
3. **VRAM & OOM Stress-Testing:**
   - Verify `ModelManager` switching (`transcribe -> image -> tts -> music -> transcribe`) keeps peak VRAM under 12 GB and drops allocated VRAM back down on `unload()`.
   - Verify OOM recovery in [worker/src/gpuq_worker/main.py](../worker/src/gpuq_worker/main.py): ensure `unload()` runs `gc.collect()` + `torch.cuda.empty_cache()` before retry.
4. **API Parameter Validation ([crates/api/src/routes.rs](../crates/api/src/routes.rs)):**
   - Validate per-type required fields (`image`: non-empty `prompt`, sane `steps`/`width`/`height` caps; `tts`: non-empty `text`, bounded length; `music`: non-empty `prompt`, bounded `duration`) and return `400 Bad Request` early instead of failing inside the worker.
5. **TUI Submit Forms:**
   - Extend Phase 5's Submit screen with per-type parameter fields (`prompt`, `steps`, `seed`, `width`/`height`, `text`, `voice`, `duration`).
6. **Tests:**
   - Unit tests for `image`, `tts`, `music` handlers (mocked pipelines) and `ModelManager` switching in `worker/tests/`.
   - API validation tests for `image`, `tts`, `music` in [crates/api/tests/api.rs](../crates/api/tests/api.rs).

#### Done When
- Submitting `transcribe` -> `image` -> `tts` -> `music` back-to-back on the RTX 4070 Ti succeeds without OOM, produces `.json`, `.png`, and `.wav` results on the NAS, and `GET /v1/jobs/{id}/result` downloads each with the right `Content-Type`.

---

### Phase 7 — Realtime UX & Polish

**Goal:** Upgrade the TUI from polling MVP to real-time SSE streaming, inline media previews/playback, job cancellation, and full queue observability.

#### Tasks
1. **API Queue & Worker Telemetry ([crates/api/src/routes.rs](../crates/api/src/routes.rs)):**
   - Extend `GET /v1/worker` (or add `GET /v1/system`) to return per-stream queue depth (`XLEN jobs:{type}`), in-flight pending count (`XPENDING` for `gpu-workers`), and dead-letter count (`XLEN jobs:dead`).
   - Add corresponding typed structs in `gpuq-types`.
2. **Real-Time SSE in TUI (`crates/tui`):**
   - Use `reqwest-eventsource` (or manual SSE line parser over `reqwest` byte stream) against `GET /v1/jobs/{id}/events` for active/selected jobs, falling back cleanly to 2–5s list refresh for new jobs.
   - Display ETA / throughput estimate from elapsed time + progress rate.
3. **Interactive Job Controls in TUI:**
   - Cancel queued/running job (`c` keybind -> confirmation -> `DELETE /v1/jobs/{id}`).
   - Re-submit / clone parameters from an existing job (`r` keybind pre-filling the Submit screen).
   - Upload progress bar during `POST /v1/uploads` for large audio files.
4. **Rich Media Result Viewer in TUI:**
   - **Images (`.png`):** inline terminal preview using `ratatui-image` (Kitty/Sixel/iTerm2 protocol with halfblock fallback) + image dimensions/params metadata + option to open externally (`xdg-open`).
   - **Audio (`.wav` from `tts`/`music` and audio inputs):** inline play/pause/scrub via `rodio` (with fallback to spawning `mpv` / `ffplay` if ALSA/PipeWire device selection requires it).
   - **System Screen:** render queue depth per job type, dead-letter alert badge if `jobs:dead > 0`, and worker GPU/VRAM sparkline or bars.
5. **Optional QoL (Stretch within Phase 7):**
   - Wake-on-LAN trigger (TUI keybind or `POST /v1/worker/wake` from an in-cluster API pod on the LAN) if the PC is asleep.

#### Done When
- Progress updates appear instantaneously via SSE while diffusion steps / Whisper segments run.
- Cancelling a running image or transcription job aborts at the next step/segment and marks it `cancelled`.
- Generated images render directly in the TUI and TTS/music outputs play back from the Result Viewer.

---

### Phase 8 — Hardening, Security, Observability & Backups

**Goal:** Make `gpuq` resilient to reboots, network hiccups, disk growth, and traffic spikes, with proper TLS, metrics, and backups.

#### Tasks
1. **TLS & Traefik Tuning ([deploy/k8s/api/api.yaml](../deploy/k8s/api/api.yaml)):**
   - Replace placeholder `gpuq.home.arpa` with the real hostname (`gpuq.zahaan.online`).
   - Add `cert-manager` TLS (`Certificate` / `ingress.tls`) using Let's Encrypt DNS-01 or cluster CA so `-k` (`GPUQ_CURL_OPTS=-k`) is no longer needed.
   - Add Traefik `Middleware` / Ingress annotations ensuring **SSE streams (`/v1/jobs/*/events`) are never buffered** (`flushInterval: -1` / `ServersTransport` response timeout tuning) and large uploads (up to `2 GiB`) do not hit proxy body limits or idle timeouts.
   - Update [scripts/gpuq-login.sh](../scripts/gpuq-login.sh) and TUI config so valid HTTPS verifies certificates by default.
2. **Redis Durability & Network Security ([deploy/k8s/redis/redis.yaml](../deploy/k8s/redis/redis.yaml)):**
   - Migrate Redis AOF PVC from `cocktail-nfs-storage` (NFS) to a local SSD/NVMe StorageClass (e.g., `local-path`) so `appendfsync everysec` never stalls on NFS.
   - Restrict Redis `NodePort 30379` to the worker PC's IP (`192.168.29.146`) using cluster firewall / `NetworkPolicy` (or route worker-to-Redis over Tailscale/WireGuard).
3. **Prometheus Metrics & Grafana:**
   - Add `GET /metrics` to `crates/api` (using `metrics` + `metrics-exporter-prometheus` or `prometheus-client`):
     - `gpuq_http_requests_total` / duration histogram
     - `gpuq_queue_depth{type}` & `gpuq_dlq_depth`
     - `gpuq_jobs_total{type,status}` & `gpuq_job_duration_seconds{type}`
     - `gpuq_worker_online` & `gpuq_worker_vram_used_bytes` (from heartbeat / Redis)
   - Add `deploy/k8s/monitoring/servicemonitor.yaml` for `kube-prometheus-stack`.
   - Add `nvidia_gpu_exporter` (or `dcgm-exporter`) to [worker/docker-compose.yml](../worker/docker-compose.yml) and commit a Grafana dashboard JSON under `deploy/grafana/`.
4. **Automated NAS Retention & Backups:**
   - Add a Kubernetes `CronJob` (`deploy/k8s/storage/cleanup-cronjob.yaml`) mounting `gpuq-data` to delete files in `/data/inputs` and `/data/outputs` older than a configurable retention window (e.g. `14` or `30` days, aligned with Redis `job_ttl_secs` or longer if outputs are kept as master archive).
   - Document and verify NAS backup + restore procedure for `/kubernetes/gpuq` in [docs/OPERATIONS.md](OPERATIONS.md).
5. **Dead-Letter Queue Tooling & Chaos Drill:**
   - Add `scripts/dlq.sh` (or TUI DLQ view + retry button) to inspect and replay/purge entries in `jobs:dead`.
   - Run and document survival checks:
     - Kill worker mid-job (`docker compose kill worker`) -> verify `XAUTOCLAIM` re-delivers and finishes after restart.
     - Restart Redis pod (`kubectl -n gpuq rollout restart statefulset/redis`) -> verify AOF preserves queued jobs and job history.
     - Test secret rotation (`make rotate`) with API + worker + TUI.

#### Done When
- API is reachable over valid HTTPS (`https://gpuq.zahaan.online`) with unbuffered SSE and 2 GiB streaming uploads.
- Redis runs AOF on local fast storage with IP-restricted access.
- Prometheus scrapes `gpuq-api` (`/metrics`) and PC GPU metrics; NAS cleanup `CronJob` runs on schedule; PC reboot + Redis restart recovery tests pass.

---

## 5. Immediate Next Step

Start **Phase 6 (Image, TTS & Music Handlers)**:
1. Confirm model selections for the 12 GB RTX 4070 Ti (`SDXL` vs 4-bit NF4 `FLUX.1-schnell` for `image`; `Kokoro-82M` vs `XTTS-v2`/`F5-TTS` for `tts`; `MusicGen` vs `Stable Audio Open` for `music`).
2. Add `image.py`, `tts.py`, and `music.py` under [worker/src/gpuq_worker/handlers/](../worker/src/gpuq_worker/handlers/) and update [worker/Dockerfile](../worker/Dockerfile) & [worker/requirements.txt](../worker/requirements.txt).
3. Add per-type parameter validation in [crates/api/src/routes.rs](../crates/api/src/routes.rs) and extend the TUI Submit form fields in [crates/tui/src/app.rs](../crates/tui/src/app.rs).
