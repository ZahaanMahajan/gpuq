# gpuq — Project Context

> Working memory and handoff document for ongoing implementation of `gpuq`.
> Updated alongside work on [docs/PLAN.md](docs/PLAN.md). See [architecture.md](architecture.md) for the full system overview and [cloud_context.md](cloud_context.md) for the AWS + hybrid cloud deployment.

## 1. Project Overview

**gpuq** submits AI jobs (speech-to-text, image generation, TTS, and music) from a terminal UI on the user's workstation to a Kubernetes-hosted API backed by Redis Streams, executed by a GPU worker running in Docker on the workstation.

```
TUI (Rust / ratatui) ──HTTPS/SSE──► Ingress (Traefik) ─► API (Rust / axum, 2 pods) ─► Redis Streams (k8s StatefulSet)
                                                          │                               ▲
                                                      /data (NAS NFS)             pull jobs (NodePort 30379)
                                                          │                               │
                                                          └──────► /mnt/nas/gpuq ◄─── GPU Worker (Python / Docker)
```

### Core Invariants & Decisions
- **Pull model ([ADR 0001](docs/adr/0001-worker-pulls-from-redis.md)):** Worker pulls from Redis (`XAUTOCLAIM` -> `XREADGROUP` in group `gpu-workers`), so the PC needs no inbound open ports and jobs wait safely while the PC is off.
- **Language split ([ADR 0002](docs/adr/0002-python-worker-rust-everything-else.md)):** Rust for `gpuq-types`, `gpuq-api`, and `gpuq-tui`; Python for `gpuq_worker`. Contract parity is enforced via [contracts/job.example.json](contracts/job.example.json) in both Rust and Python tests.
- **Shared storage:** NAS (`192.168.29.100:/kubernetes/gpuq`) mounted via NFS CSI (`nfs.csi.k8s.io`) at `/data` in API pods and at `/mnt/nas/gpuq` on the PC (both `uid 1000`). Worker enforces `DATA_MARKER=.gpuq-mounted` before consuming jobs.
- **Upload + submit flow:** Clients stream raw bytes to `POST /v1/uploads?name=...` (atomic `.tmp-*` write + `sync_all` + rename) to obtain `input_key`, then call `POST /v1/jobs`.
- **Job lifecycle & deletion (`DELETE /v1/jobs/{id}` & `DELETE /v1/jobs`):**
  - Default `DELETE /v1/jobs/{id}` cancels `queued`/`running` jobs (returns `409 Conflict` if already terminal).
  - `?terminate=true` force-terminates `queued`/`running` jobs immediately to `cancelled`.
  - `?purge=true` deletes any job (including `done`/`failed`/`cancelled`) from `job:{id}` and `jobs:index`; `&files=true` also removes `inputs/` + `outputs/` files safely inside `DATA_DIR`.
  - `DELETE /v1/jobs?scope=failed|cancelled|done|terminal&files=...` bulk-clears terminal jobs.
- **Redis LAN exposure:** `NodePort 30379` (`redis-lan` Service) with `requirepass` (MetalLB had no free IP).
- **TUI config compatibility & local port-forward:** `gpuq-tui` reads CLI flags > `GPUQ_*` env vars > `~/.config/gpuq/config.toml` > `~/.config/gpuq/config`. [scripts/gpuq-login.sh](scripts/gpuq-login.sh) writes `chmod 600` `~/.config/gpuq/config.toml` for homelab (`kubectl`), AWS (`--aws dev|prod`), or custom endpoints (`--api`), and [scripts/lib.sh](scripts/lib.sh) loads `config.toml` with fallback to `config`. For `http://localhost:<port>` / `http://127.0.0.1:<port>`, [crates/tui/src/port_forward.rs](crates/tui/src/port_forward.rs) normalizes to `127.0.0.1` and manages `kubectl -n gpuq port-forward` unless `--no-port-forward` (`no_port_forward = true`) is set.
- **TUI media rendering (no native C deps):**
  - Images use `ratatui-image = "11"` with `default-features = false, features = ["crossterm"]` (pure Rust Kitty/Sixel/iTerm2/halfblocks — avoids `libchafa-dev` requirement).
  - Audio playback uses [crates/tui/src/audio.rs](crates/tui/src/audio.rs) (pure-Rust WAV header parsing + external player `mpv`/`ffplay`/`pw-play`/`paplay`/`aplay` — avoids `alsa-lib-devel` requirement).
- **12 GB VRAM model lineup (RTX 4070 Ti + 31 GiB RAM):**
  - `transcribe`: `faster-whisper` (`large-v3-turbo`, `float16`)
  - `image`: `flux-schnell` default (`FLUX.1-schnell`, gated on HF, 4-bit NF4 `bitsandbytes` on `transformer` & `text_encoder_2` + `enable_model_cpu_offload()` + VAE slicing/tiling), plus ungated `sdxl`, `flux-dev` (`HF_TOKEN`), `sd3.5-medium` (`HF_TOKEN`)
  - `tts`: `kokoro-82m` (`hexgrad/Kokoro-82M`, 24 kHz WAV via `kokoro` + `espeak-ng` + `soundfile`, <1 GB VRAM)
  - `music`: `musicgen-stereo-medium` default (`facebook/musicgen-stereo-medium` `float16` stereo ~4.5 GB VRAM + `BaseStreamer` cancel/progress), plus `musicgen-stereo-small`, `musicgen-stereo-large`, and `stable-audio-open` (`HF_TOKEN`)
- **Rust lints:** `unsafe_code = "forbid"`, `clippy::all` warnings; CI enforces `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`, `ruff check worker`, and `pytest worker`.

## 2. Environment & Hardware Facts (Observed)

- **Workstation OS:** Fedora Linux 45 (Workstation Edition)
- **GPU:** NVIDIA GeForce RTX 4070 Ti (`12,282 MiB` / 12 GB VRAM) · System RAM: `31 GiB`
- **Audio tools present:** `ffplay`, `pw-play`, `paplay`, `aplay`, `xdg-open` (no `alsa-devel`)
- **Rust toolchain:** `rustc 1.100.0` / `cargo 1.100.0` (Fedora)
- **Container & k8s CLI:** Docker `29.10.0`, `kubectl` `v1.36.3`
- **Cluster details (observed):** Talos Linux `v1.36.2` (`talos-controlplane-01`, `talos-worker-01..04`), CNI `kube-flannel`, CSI StorageClasses `cocktail-nfs-storage` / `nfs-storage` (`nfs.csi.k8s.io`, no `local-path`), `cert-manager` `ClusterIssuer` `letsencrypt-production` & `letsencrypt-staging`, Ingress `gpuq.zahaan.online` (`192.168.29.240`, Traefik).
- **Cluster addresses (from [docs/OPERATIONS.md](docs/OPERATIONS.md)):** NAS `192.168.29.100`, PC `192.168.29.146`, Redis NodePort `30379` (`192.168.29.24:30379`).

## 3. Repository Map

| Path | Purpose |
|---|---|
| [crates/types/](crates/types) | Shared `v1` job schema, Redis keys, API/TUI DTOs (`gpuq-types`) |
| [crates/api/](crates/api) | Stateless `axum` API service (validation, cancel/terminate/purge/bulk delete, SSE, stream depths) + tests |
| [crates/tui/](crates/tui) | Rust `ratatui` TUI client (`gpuq`: `theme.rs`, `config.rs`, `client.rs` + SSE, `port_forward.rs`, `picker.rs`, `audio.rs`, `app.rs`, `ui.rs`, `main.rs`) |
| [worker/](worker) | Python GPU worker, `ModelManager`, handlers (`whisper.py`, `image.py`, `tts.py`, `music.py`), `storage.py`, Compose files (`docker-compose.yml`, `docker-compose.aws.yml`), CUDA 12.4 Dockerfile |
| [infra/](infra) | Modular AWS Terraform infrastructure (`infra/terraform/aws/`) |
| [deploy/](deploy) | Kubernetes manifests (`k8s/{redis,api,storage,monitoring}` + `00-namespace.yaml`) & Grafana JSON (`grafana/`) |
| [contracts/](contracts) | Cross-language JSON fixture (`job.example.json`) |
| [scripts/](scripts) | `aws-worker-setup.sh`, `doctor.sh`, `gpuq-login.sh`, `roundtrip.sh`, `dlq.sh`, `rotate-secrets.sh`, `verify-*.sh` |
| [docs/](docs) | [PLAN.md](docs/PLAN.md), [CLOUD_PLAN.md](docs/CLOUD_PLAN.md), [CLOUD_MIGRATION.md](docs/CLOUD_MIGRATION.md), [OPERATIONS.md](docs/OPERATIONS.md), [nas-setup.md](docs/nas-setup.md), [adr/](docs/adr) |

## 4. Phase Progress

- [x] **Phase 0** — Foundation (prereq scripts, workspace, CI, ADRs, shared contract)
- [x] **Phase 1** — GPU Worker MVP (`faster-whisper` `transcribe`, `ModelManager`, Redis Streams, tests)
- [x] **Phase 2** — API & k8s (`axum` endpoints, SSE, auth, integration tests, Redis/API manifests)
- [x] **Phase 3** — Storage (NAS NFS static PV/PVC + PC automount + streaming upload/download)
- [x] **Phase 4** — Cleanup & Operations Tooling (`Makefile`, `doctor.sh`, `roundtrip.sh`, `rotate-secrets.sh`, `OPERATIONS.md`)
- [x] **Phase 5** — TUI MVP (`crates/tui`: Queue, Submit + file picker, Result Viewer, System, auto `port-forward`)
- [x] **Phase 6** — Image, TTS & Music Handlers (`image.py`, `tts.py`, `music.py` sized for 12 GB VRAM + API validation)
- [x] **Phase 7** — Realtime UX & Polish (UI overhaul, SSE, cancel/terminate/purge/bulk delete, `ratatui-image`, audio playback, queue depths)
- [x] **Phase 8** — Hardening (TLS `cert-manager`, Traefik SSE/upload tuning, `/metrics` + `ServiceMonitor`, `nvidia_gpu_exporter`, Redis `NetworkPolicy`, NAS retention `CronJob`, `dlq.sh`, runbooks)

## 5. Verification Log

- **2026-11-30 (Phase 8 Hardening, Observability, TLS & Backups):**
  - `RUSTFLAGS="-D warnings" cargo check --offline --bins && RUSTFLAGS="-D warnings" cargo test --offline --workspace`:
    - `gpuq-types`: 7 passed, 0 failed.
    - `gpuq-api` (`lib` unit tests): 6 passed, 0 failed (`renders_http_and_redis_prometheus_exposition`, `track_http_records_matched_route_template`, `elapsed_job_secs_ignores_invalid_or_missing_timestamps`, `parses_job_status_enum_exhaustively`, `validates_phase6_job_params`, `remove_job_files_respects_boundaries`).
    - `gpuq-api` (`tests/api.rs`): 15 compiled & ran (`TEST_REDIS_URL` unset in sandbox, so `stale_upload_temp_files_are_swept` asserted while the 14 Redis-backed tests including `metrics_and_sse_anti_buffering_headers_work` returned early via `app_or_skip!()`).
    - `gpuq-tui`: 21 passed, 0 failed.
  - `worker/.venv/bin/ruff check worker && worker/.venv/bin/pytest worker -q`: All checks passed, 12 passed.
  - `bash -n scripts/*.sh`, `yaml.safe_load_all` across all `deploy/k8s/**/*.yaml` & `worker/docker-compose.yml`, and `json.load` on `deploy/grafana/gpuq-dashboard.json`: passed.
  - **Cluster rollout status:** `traefik-apply`, `api-deploy`, `storage-apply`, `monitoring-apply`, and `worker-up` applied cleanly; fixed manifest StorageClass (`cocktail-nfs-storage`, since Talos cluster lacks `local-path`) and ClusterIssuer (`letsencrypt-production` instead of `letsencrypt-prod`). Re-apply `redis` and Ingress, then run `make doctor`.

## 6. Active Work Log & Next Actions

- **2026-11-30 (Phase 8 Hardening):**
  - Added pure-Rust Prometheus endpoint `GET /metrics` and `track_http` middleware (`crates/api/src/metrics.rs`), shared cluster snapshot query (`crates/api/src/routes.rs`), and explicit SSE anti-buffering headers (`X-Accel-Buffering: no`, `Cache-Control: no-cache, no-transform`).
  - Hardened Ingress TLS (`gpuq.zahaan.online`, `cert-manager` `letsencrypt-production`, `deploy/k8s/api/api.yaml`), Traefik `ServersTransport` / `Middleware` (`deploy/k8s/api/traefik.yaml`), and HTTPS verification in `scripts/gpuq-login.sh` (`--insecure` opt-in).
  - Updated Redis (`cocktail-nfs-storage` + `exec` liveness probe in `deploy/k8s/redis/redis.yaml`, `deploy/k8s/redis/networkpolicy.yaml`).
  - Added `ServiceMonitor`, GPU endpoint scrape, and `PrometheusRule` alerts (`deploy/k8s/monitoring/`), `nvidia_gpu_exporter` (`worker/docker-compose.yml`), `deploy/grafana/gpuq-dashboard.json`, `deploy/k8s/storage/cleanup-cronjob.yaml`, `scripts/dlq.sh`, and runbooks in `docs/OPERATIONS.md`.
- **2026-11-30 (Themes & Live Picker):** Expanded `crates/tui/src/theme.rs` to 7 themes (**Catppuccin Mocha**, **Catppuccin Latte**, **Tokyo Night**, **Solarized Osaka**, **Dracula**, **Nord**, **Gruvbox Dark**), added live-preview **Theme Picker modal** (`T`), **`Ctrl+T`** quick-cycle, and TOML persistence (`~/.config/gpuq/config.toml`).
- **Next (Cluster Recovery & Verification):**
  1. Delete pending `statefulset/redis` + `pvc/data-redis-0` and re-apply (`make redis-apply`), plus update Ingress ClusterIssuer (`letsencrypt-production`) so `redis-0`, `gpuq-api`, and `gpuq-api-tls` become Ready.
  2. Recreate `worker` (`make worker-up`) or let it reconnect, then run `make doctor`, `make test` (with Docker Redis), `./scripts/dlq.sh list`, and import `deploy/grafana/gpuq-dashboard.json`.
