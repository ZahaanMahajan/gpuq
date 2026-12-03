# gpuq

A modular, cloud-portable GPU job queue for AI inference — submit **speech-to-text**, **image generation**, **TTS**, and **music** jobs from a Rust terminal UI, queued through a stateless Rust API + Redis Streams, and executed by a standalone CUDA worker.

Runs identically on **Homelab Kubernetes + NAS NFS**, **AWS (ECS + ElastiCache + S3)** via Terraform, or **Hybrid** (AWS control plane + local RTX 4070 Ti worker).

---

## Terminal UI

![gpuq Terminal UI](assets/gpuq-tui.png)

4-screen Rust TUI (`Queue`, `Submit`, `Result`, `System`) with live SSE progress, inline image previews, WAV audio playback, and 7 switchable color themes (`T` / `Ctrl+T`).

---

## Modular Components

| Part | Stack | Role | Portable Config |
|---|---|---|---|
| **TUI** ([crates/tui](crates/tui)) | Rust · `ratatui` | Submit jobs, stream live SSE progress, preview images & audio | `GPUQ_API`, `GPUQ_TOKEN`, `GPUQ_NO_PORT_FORWARD` |
| **API** ([crates/api](crates/api)) | Rust · `axum` | Auth, validation, streaming uploads/downloads, SSE, `/metrics` | `REDIS_URL` (`redis://`/`rediss://`), `STORAGE_URL` (`file://`/`s3://`) |
| **Queue** ([deploy/k8s/redis](deploy/k8s/redis)) | Redis 7 / Valkey | Streams (`jobs:{type}`), Hashes, Pub/Sub progress, heartbeats | Homelab k8s or AWS ElastiCache (`rediss://`) |
| **Worker** ([worker](worker)) | Python · PyTorch · CUDA | Pulls jobs (`XAUTOCLAIM` → `XREADGROUP`), swaps models in 12 GB VRAM | Standalone Docker (`REDIS_URL`, `STORAGE_URL`) |

**Supported Workloads:** `transcribe` (`faster-whisper`) · `image` (`FLUX.1-schnell` / `SDXL` / `SD3.5`) · `tts` (`Kokoro-82M`) · `music` (`MusicGen` / `Stable Audio`)

---

## Architecture

![GPUQ – Hybrid Cloud Architecture](assets/gpuq_hybrid_architecture.svg)

---

## Quick Start

### Option 1: Homelab (Kubernetes + NAS + PC Worker)
```bash
# 1. Verify GPU and cluster prerequisites
./scripts/verify-gpu.sh && ./scripts/verify-cluster.sh

# 2. Configure local settings & secrets (see docs/nas-setup.md for NFS mount)
cp worker/.env.example worker/.env
cp local.mk.example local.mk

# 3. Deploy Redis, storage, ingress, API, monitoring, worker & login
make redis-apply storage-apply traefik-apply api-deploy monitoring-apply worker-up login

# 4. Verify end-to-end and launch TUI
make doctor && ./scripts/roundtrip.sh some-audio.wav
make tui
```

### Option 2: AWS Cloud + Hybrid Local GPU (Terraform + Tailscale)
Modular Terraform stack (`bootstrap/`, `modules/`, `environments/{dev,prod}/`) with S3 remote state, ACM HTTPS ALB, ElastiCache TLS (`rediss://`), S3 lifecycle storage, least-privilege IAM, and a private Tailscale subnet router (`worker_bridge`) — see **[infra/terraform/aws/README.md](infra/terraform/aws/README.md)** and **[architecture.md](architecture.md)**.

```bash
# 1. Generate chmod 600 worker/.env.aws from Terraform + Secrets Manager and start worker
make aws-worker-setup && make aws-worker-up

# 2. Save AWS API URL + token to ~/.config/gpuq/config.toml (chmod 600) and install `gpuq`
make login-aws && make install-tui

# 3. Launch the TUI (no CLI tokens or port-forward flags needed)
gpuq
```

---

## Status & Docs

**Homelab:** 9/9 phases complete · **Cloud / AWS:** 5/5 phases complete

<details>
<summary>Phase details</summary>

**Homelab**
- [x] 0 Foundation
- [x] 1 Worker
- [x] 2 API
- [x] 3 NAS Storage
- [x] 4 Ops
- [x] 5 TUI
- [x] 6 Image / TTS / Music
- [x] 7 Polish
- [x] 8 Hardening

**Cloud / AWS**
- [x] C1 Object Storage (`STORAGE_URL`)
- [x] C2 TF State Bootstrap
- [x] C3 TF Modules
- [x] C4 TF Environments
- [x] C5 Live AWS Rollout

</details>

| Guide | Purpose |
|---|---|
| [architecture.md](architecture.md) | End-to-end system architecture, topologies, and security boundaries |
| [docs/OPERATIONS.md](docs/OPERATIONS.md) | Everyday commands, troubleshooting, and runbooks |
| [docs/PLAN.md](docs/PLAN.md) | Homelab implementation roadmap |
| [docs/CLOUD_PLAN.md](docs/CLOUD_PLAN.md) | AWS + Hybrid RTX 4070 Ti implementation plan |
| [docs/CLOUD_MIGRATION.md](docs/CLOUD_MIGRATION.md) | Cloud-agnostic baremetal-to-cloud migration guide |
| [infra/terraform/aws/README.md](infra/terraform/aws/README.md) | AWS Terraform bootstrap and deploy walkthrough |
