# gpuq — Project Context

> Working memory and handoff document for ongoing implementation of `gpuq`.
> Updated alongside work on [docs/PLAN.md](docs/PLAN.md).

## 1. Project Overview

**gpuq** submits AI jobs (speech-to-text now; image generation, TTS, and music next) from a terminal UI on the user's workstation to a Kubernetes-hosted API backed by Redis Streams, executed by a GPU worker running in Docker on the workstation.

```
TUI (Rust / ratatui) ──HTTPS──► Ingress (Traefik) ─► API (Rust / axum, 2 pods) ─► Redis Streams (k8s StatefulSet)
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
- **Redis LAN exposure:** `NodePort 30379` (`redis-lan` Service) with `requirepass` (MetalLB had no free IP).
- **TUI config compatibility:** `gpuq-tui` reads CLI flags > `GPUQ_*` env vars > `~/.config/gpuq/config.toml` > `~/.config/gpuq/config` (`KEY=VALUE` written by `scripts/gpuq-login.sh`), so `make login` works for both shell scripts and the TUI.
- **Rust lints:** `unsafe_code = "forbid"`, `clippy::all` warnings; CI enforces `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`, `ruff check worker`, and `pytest worker`. (Note: Fedora's local system cargo package does not include `rustfmt`/`clippy` components in this environment.)

## 2. Environment & Hardware Facts (Observed)

- **Workstation OS:** Fedora Linux 45 (Workstation Edition)
- **GPU:** NVIDIA GeForce RTX 4070 Ti (`12,282 MiB` / 12 GB VRAM)
- **Rust toolchain:** `rustc 1.100.0` / `cargo 1.100.0` (Fedora)
- **Container & k8s CLI:** Docker `29.10.0`, `kubectl` `v1.36.3`
- **Cluster addresses (from [docs/OPERATIONS.md](docs/OPERATIONS.md)):** NAS `192.168.29.100`, PC `192.168.29.146`, Redis NodePort `30379`, Ingress `gpuq.zahaan.online` (Traefik).
- **Credentials location:** `~/.config/gpuq/config` (written by `scripts/gpuq-login.sh`, `chmod 600`); TUI also supports `~/.config/gpuq/config.toml`.

## 3. Repository Map

| Path | Purpose |
|---|---|
| [crates/types/](crates/types) | Shared `v1` job schema, Redis keys, API/TUI DTOs (`gpuq-types`) |
| [crates/api/](crates/api) | Stateless `axum` API service + Redis integration tests + Dockerfile |
| [crates/tui/](crates/tui) | Rust `ratatui` TUI client (`gpuq` binary: `config.rs`, `client.rs`, `picker.rs`, `app.rs`, `ui.rs`, `main.rs`) |
| [worker/](worker) | Python GPU worker, `ModelManager`, handlers (`whisper.py`), Docker Compose |
| [deploy/k8s/](deploy/k8s) | Kubernetes manifests (`redis/`, `api/`, `storage/`, `00-namespace.yaml`) |
| [contracts/](contracts) | Cross-language JSON fixture (`job.example.json`) |
| [scripts/](scripts) | `doctor.sh`, `gpuq-login.sh`, `roundtrip.sh`, `rotate-secrets.sh`, `verify-*.sh` |
| [docs/](docs) | [PLAN.md](docs/PLAN.md), [OPERATIONS.md](docs/OPERATIONS.md), [nas-setup.md](docs/nas-setup.md), [adr/](docs/adr) |

## 4. Phase Progress

- [x] **Phase 0** — Foundation (prereq scripts, workspace, CI, ADRs, shared contract)
- [x] **Phase 1** — GPU Worker MVP (`faster-whisper` `transcribe`, `ModelManager`, Redis Streams, tests)
- [x] **Phase 2** — API & k8s (`axum` endpoints, SSE, auth, integration tests, Redis/API manifests)
- [x] **Phase 3** — Storage (NAS NFS static PV/PVC + PC automount + streaming upload/download)
- [x] **Phase 4** — Cleanup & Operations Tooling (`Makefile`, `doctor.sh`, `roundtrip.sh`, `rotate-secrets.sh`, `OPERATIONS.md`)
- [x] **Phase 5** — TUI MVP (`crates/tui`: Queue, Submit + file picker, Result Viewer, System screens; 1s polling)
- [ ] **Phase 6** — Image, TTS & Music Handlers (`image.py`, `tts.py`, `music.py` sized for 12 GB VRAM + API validation) **← NEXT**
- [ ] **Phase 7** — Realtime UX & Polish (SSE in TUI, cancel keybind, `ratatui-image`, audio playback, queue depths)
- [ ] **Phase 8** — Hardening (TLS `cert-manager`, Traefik SSE/upload tuning, `/metrics`, local Redis PVC, NAS retention `CronJob`, backups)

## 5. Verification Log

- **2026-11-29 (Phase 5):**
  - `RUSTFLAGS="-D warnings" cargo test --offline --workspace`:
    - `gpuq-types`: 7 passed, 0 failed.
    - `gpuq-tui`: 10 passed, 0 failed (`config`, `picker`, `app`, `client` mock HTTP server, `ui` `TestBackend`).
    - `gpuq-api`: `tests/api.rs` compiled and ran 13 tests (note: `TEST_REDIS_URL` was not set in the offline sandbox, so only `stale_upload_temp_files_are_swept` exercised full assertions while the 12 Redis-backed tests returned early via `app_or_skip!()`).
  - `cargo build --offline -p gpuq-tui`: succeeded with 0 warnings.
  - `cargo run --offline -p gpuq-tui -- --help`: verified CLI flags and defaults.
  - **Not yet run on live hardware/cluster:** `make test` (with Redis Docker container), `make tui` against the live cluster API, and `rustfmt`/`clippy` (not installed in local system cargo).

## 6. Active Work Log & Next Actions

- **2026-11-29:** Completed Phase 5 TUI MVP (`crates/types` shared DTOs, `crates/api` DTO reuse, `crates/tui` 4-screen `ratatui` client, `Makefile` `tui` target, [docs/PLAN.md](docs/PLAN.md), [README.md](README.md)).
- **Next (Phase 6):**
  1. Confirm 12 GB VRAM model selections with the user:
     - `image`: `SDXL` fp16 / `SD 3.5 Medium` vs 4-bit NF4 `FLUX.1-schnell`
     - `tts`: `Kokoro-82M` vs `F5-TTS` / `XTTS-v2`
     - `music`: `MusicGen-small/medium` vs `Stable Audio Open 1.0`
  2. Implement `worker/src/gpuq_worker/handlers/{image,tts,music}.py`, update `worker/Dockerfile` & `worker/requirements.txt`, add per-type API validation in `crates/api/src/routes.rs`, and extend `crates/tui` Submit form fields.
