# gpuq System Architecture

**gpuq** is a modular, cloud-portable GPU job queue for AI inference (`transcribe`, `image`, `tts`, and `music`). It decouples the terminal client, stateless API control plane, Redis Streams queue, object/file storage, and CUDA worker behind open protocols so the same codebase runs on **Hybrid AWS + Local GPU**, **Homelab Kubernetes + NAS NFS**, or **Full Cloud AWS**.

---

## 1. Core Architectural Invariants

1. **Pull-Based Worker ([ADR 0001](docs/adr/0001-worker-pulls-from-redis.md)):** The GPU worker initiates all outbound connections (`XAUTOCLAIM` + `XREADGROUP` in consumer group `gpu-workers`). The workstation requires **zero inbound open ports**, and jobs wait safely in Redis Streams while the GPU host is powered off.
2. **Rust Control Plane + Python ML Worker ([ADR 0002](docs/adr/0002-python-worker-rust-everything-else.md)):** `gpuq-types`, `gpuq-api`, and `gpuq-tui` are written in Rust (`unsafe_code = "forbid"`), while ML inference runs in Python (`gpuq_worker`). Cross-language parity is enforced by [contracts/job.example.json](contracts/job.example.json).
3. **Protocol-Level Portability:**
   - **Queue & Pub/Sub:** `REDIS_URL` (`redis://` in homelab/local dev, `rediss://` TLS in AWS ElastiCache).
   - **Storage (`STORAGE_URL`):** `file:///data` (or unset, using `DATA_DIR`) for NAS NFS/local disk, or `s3://<bucket>` (with optional `AWS_ENDPOINT_URL`/`S3_ENDPOINT_URL`) for Amazon S3 or S3-compatible stores.
   - **Client Endpoint:** `gpuq-tui` reads CLI flags > `GPUQ_*` env vars > `~/.config/gpuq/config.toml` > `~/.config/gpuq/config`.
4. **12 GB VRAM Single-Model Budget:** `ModelManager` keeps at most one handler resident on the RTX 4070 Ti (`12,282 MiB` VRAM), unloading on job type switches or after `IDLE_UNLOAD_S` (default `600s`).

---

## 2. Deployment Topologies

### A. Hybrid AWS + Local RTX 4070 Ti (Verified Production/Dev Cloud Flow)

The control plane, queue, and storage run on AWS (managed via modular Terraform in [infra/terraform/aws/](infra/terraform/aws)), while inference runs on the workstation GPU via [worker/docker-compose.aws.yml](worker/docker-compose.aws.yml) (`network_mode: host`, `chmod 600` [worker/.env.aws](worker/.env.example)).

```mermaid
flowchart LR
  subgraph WS["Workstation (Fedora 45 · RTX 4070 Ti)"]
    TUI["gpuq TUI (~/.config/gpuq/config.toml)"]
    Worker["gpuq-worker (Docker Compose · network_mode: host)"]
    TSClient["tailscaled (--accept-routes)"]
    Worker --> TSClient
  end

  subgraph AWS["AWS VPC (10.20.0.0/16 dev / 10.30.0.0/16 prod)"]
    subgraph Pub["Public Subnets"]
      ALB["ALB (ACM TLS 1.3 · idle_timeout=300s)"]
      NAT["NAT Gateway"]
    end

    subgraph Priv["Private Subnets"]
      API["ECS Fargate: gpuq-api"]
      Redis["ElastiCache Valkey/Redis 7 (rediss://:6379)"]
      Bridge["worker_bridge EC2 (Tailscale Subnet Router)"]
      VPCDNS["VPC DNS Resolver (.0.2:53)"]
      S3EP["S3 VPC Gateway Endpoint ($0 NAT fee)"]
    end

    S3["S3 Bucket (inputs/ · outputs/ · 7d TTL)"]
  end

  TUI -- "HTTPS + Bearer API_TOKEN" --> ALB
  ALB -- "HTTP :8080" --> API
  API -- "rediss:// :6379" --> Redis
  API --> S3EP --> S3
  TSClient -- "WireGuard + Split DNS (cache.amazonaws.com)" --> Bridge
  Bridge -- "DNS :53" --> VPCDNS
  Bridge -- "rediss:// :6379" --> Redis
  Worker -- "HTTPS (scoped S3 IAM)" --> S3
```

**Why this topology works cleanly:**
- **Tailscale Subnet Router + Split DNS:** `gpuq-<env>-bridge` advertises the VPC CIDR (`10.20.0.0/16` in `dev`, `10.30.0.0/16` in `prod`) with `--accept-dns=false`. Tailscale Split DNS routes `cache.amazonaws.com` queries to the AWS Route 53 Resolver (`10.20.0.2`), so the workstation resolves ElastiCache private IPs while `rediss://` passes full TLS hostname verification.
- **`network_mode: host` on Worker Compose:** The container shares host `systemd-resolved` (`127.0.0.53`), so `*.cache.amazonaws.com` goes via Tailscale while S3 and Hugging Face resolve directly over normal host DNS.
- **Zero-NAT S3 on AWS:** `gpuq-api` reaches S3 through the VPC Gateway Endpoint (`$0` NAT data fees).

### B. Homelab Kubernetes + NAS NFS

```mermaid
flowchart LR
  TUI["gpuq TUI (K8s Ingress or kubectl port-forward)"] -- "HTTPS / SSE" --> Traefik["Traefik Ingress (gpuq.zahaan.online · cert-manager)"]
  Traefik --> API["gpuq-api (2 K8s pods · readOnlyRootFilesystem)"]
  API -- "redis:// :6379" --> Redis["Redis StatefulSet (AOF · NodePort 30379)"]
  API -- "/data (NFS CSI)" --> NAS["NAS NFS (192.168.29.100:/kubernetes/gpuq)"]
  Worker["gpuq-worker (Docker Compose · worker/.env)"] -- "NodePort 30379" --> Redis
  Worker -- "/mnt/nas/gpuq (.gpuq-mounted)" --> NAS
```

### C. Optional Full-Cloud GPU Toggle

Setting `enable_aws_gpu_worker = true` in Terraform ([infra/terraform/aws/modules/ecs_worker/](infra/terraform/aws/modules/ecs_worker)) provisions an ECS EC2 GPU Auto Scaling Group (`g5.xlarge` / `g6.xlarge`, `min_size = 0`, `100 GB gp3` `/models` EBS) that joins the same `gpu-workers` consumer group.

---

## 3. Component Architecture

### `crates/types` (`gpuq-types`)
Defines the shared `v1` schema ([crates/types/src/lib.rs](crates/types/src/lib.rs)):
- `JobType`: `transcribe`, `image`, `tts`, `music`.
- `JobStatus`: `queued`, `running`, `done`, `failed`, `cancelled`.
- Redis key helpers: `jobs:{type}` streams, `job:{id}` hash, `job:{id}:events` Pub/Sub channel, `jobs:index` ZSET, `jobs:dead` DLQ stream, `worker:{name}` heartbeat JSON, and consumer group `gpu-workers`.
- API/TUI DTOs: `SubmitJobRequest`, `UploadResponse`, `WorkerInfo`, `WorkersResponse`, `StreamStats`, `DeleteJobResponse`, `BulkDeleteResponse`, `ApiErrorBody`, `TranscriptResult`.

### `crates/api` (`gpuq-api`)
Stateless Axum HTTP service ([crates/api/src/](crates/api/src)):
- **Auth ([auth.rs](crates/api/src/auth.rs)):** Constant-time Bearer token check (`subtle`) protecting all `/v1/*` routes; `/healthz`, `/readyz`, and `/metrics` remain unauthenticated for probes/Prometheus.
- **Storage ([storage.rs](crates/api/src/storage.rs)):** `object_store` abstraction supporting `file://` (atomic `.tmp-*` write + `sync_all` + rename) and `s3://` (streaming multipart upload capped at `MAX_UPLOAD_BYTES` = `2 GiB` default, `abort()` on overflow/disconnect, compatible with `readOnlyRootFilesystem = true`).
- **Routes & SSE ([routes.rs](crates/api/src/routes.rs)):** Upload, job submission with per-type parameter validation, recent job listing/pruning, cancel/force-terminate/purge (`?terminate=true`, `?purge=true&files=...`), bulk terminal delete, worker/stream depth inspection, result streaming, and Redis Pub/Sub SSE (`X-Accel-Buffering: no`, `Cache-Control: no-cache, no-transform`).
- **Metrics ([metrics.rs](crates/api/src/metrics.rs)):** Pure-Rust Prometheus exposition at `GET /metrics` covering HTTP latency/counts, stream depths, pending counts, DLQ depth, job states, and worker GPU telemetry.

### `crates/tui` (`gpuq`)
Interactive `ratatui` terminal client ([crates/tui/src/](crates/tui/src)):
- **Screens ([app.rs](crates/tui/src/app.rs), [ui.rs](crates/tui/src/ui.rs)):** Queue table + inspector + live ETA, Submit form + local file picker ([picker.rs](crates/tui/src/picker.rs)), Result Viewer (inline image preview via `ratatui-image` and WAV playback via external players in [audio.rs](crates/tui/src/audio.rs)), and System worker/VRAM/queue telemetry + 7 persisted themes ([theme.rs](crates/tui/src/theme.rs)).
- **Realtime Client ([client.rs](crates/tui/src/client.rs)):** Streaming uploads with progress updates, background polling, and chunked `SseParser` for active jobs.
- **Config & Port-Forward ([config.rs](crates/tui/src/config.rs), [port_forward.rs](crates/tui/src/port_forward.rs)):** Reads `~/.config/gpuq/config.toml` (`chmod 600`, written by `scripts/gpuq-login.sh --aws` or `make login`) over legacy `~/.config/gpuq/config`, automatically managing `kubectl port-forward` only for `http://localhost:<port>` unless `no_port_forward = true`.

### `worker/` (`gpuq_worker`)
Standalone Python CUDA worker ([worker/src/gpuq_worker/](worker/src/gpuq_worker)):
- **Startup & Loop ([main.py](worker/src/gpuq_worker/main.py)):** Retries `ensure_groups_until_ready()` cleanly if Redis/Tailscale is still coming up, runs a 5s `nvidia-smi` heartbeat thread, checks `mount_ok()` (`True` on `s3://`, checks `DATA_MARKER` on `file://`), and handles OOM/cancellation cleanup.
- **Queue ([queue.py](worker/src/gpuq_worker/queue.py)):** Reclaims stale pending deliveries via `XAUTOCLAIM` before reading new jobs with `XREADGROUP`; retries up to `MAX_ATTEMPTS` (default `3`) before moving failures to `jobs:dead`.
- **Storage ([storage.py](worker/src/gpuq_worker/storage.py)):** `LocalStorage` reads/writes `/data`; `S3Storage` stages inputs/outputs in per-job `/tmp/gpuq-<job_id>-*` scratch directories and removes them in `finally:`.
- **Handlers ([handlers/](worker/src/gpuq_worker/handlers)):** Lazy-registered `whisper.py` (`faster-whisper`), `image.py` (`flux-schnell` NF4 default, `sdxl`, `flux-dev`, `sd3.5-medium`), `tts.py` (`kokoro-82m`), and `music.py` (`musicgen-stereo-*`, `stable-audio-open`), sharing the persistent `worker_hf-cache` volume at `/models`.

---

## 4. End-to-End Job Lifecycle

```mermaid
sequenceDiagram
  participant TUI as gpuq TUI
  participant API as gpuq-api
  participant Store as Storage (S3 / NFS)
  participant Redis as Redis / ElastiCache
  participant Worker as gpuq-worker (RTX 4070 Ti)

  opt Job has input file (e.g. transcribe)
    TUI->>API: POST /v1/uploads?name=...
    API->>Store: Stream multipart / atomic write -> inputs/{uuid}-{name}
    API-->>TUI: 201 { input_key }
  end

  TUI->>API: POST /v1/jobs { type, params, input_key }
  API->>Store: Verify input_key exists
  API->>Redis: HSET job:{id} + ZADD jobs:index + XADD jobs:{type}
  API-->>TUI: 202 { id, status: "queued" }

  TUI->>API: GET /v1/jobs/{id}/events (SSE)
  Worker->>Redis: XAUTOCLAIM / XREADGROUP (group: gpu-workers)
  Worker->>Store: Download input_key to /tmp scratch (S3) or read /data (NFS)
  loop Inference & progress
    Worker->>Redis: HSET job:{id} progress + PUBLISH job:{id}:events
    Redis-->>API: Pub/Sub event
    API-->>TUI: SSE update
  end

  Worker->>Store: Upload / write outputs/{id}.ext
  Worker->>Redis: HSET job:{id} status=done, result_key + XACK
  TUI->>API: GET /v1/jobs/{id}/result
  API->>Store: Stream outputs/{id}.ext
  API-->>TUI: Download saved to ~/gpuq-results/
```

---

## 5. Security & Least-Privilege Boundaries

- **AWS Security Groups ([modules/networking/main.tf](infra/terraform/aws/modules/networking/main.tf)):**
  - `alb_sg`: inbound `80`/`443` from `allowed_ingress_cidrs`; egress `8080` to `api_sg`.
  - `api_sg`: inbound `8080` from `alb_sg` only; egress `6379` to `redis_sg` and `443` for S3 Gateway Endpoint / Secrets / ECR.
  - `bridge_sg`: **zero inbound rules**; egress `6379` to `redis_sg`, `53` TCP/UDP to VPC DNS Resolver (`cidrhost(vpc_cidr, 2)`), `443` TCP, `41641` UDP, and `3478` UDP (STUN).
  - `redis_sg`: inbound `6379` from `api_sg`, `bridge_sg`, and optional `ecs_worker_sg` only; TLS (`rediss://`) + auth token required.
- **AWS IAM Scoping ([modules/iam/main.tf](infra/terraform/aws/modules/iam/main.tf)):**
  - `api_execution`: ECR pull for `gpuq-<env>-api`, CloudWatch Logs for `/ecs/gpuq-<env>-api:*`, and `secretsmanager:GetSecretValue` on exact `api-token` + `redis-url` ARNs.
  - `api_task`: S3 `inputs/*` (`PutObject`, `GetObject`, `DeleteObject`, multipart) and `outputs/*` (`GetObject`, `DeleteObject`, prefix-scoped `ListBucket`); cannot write `outputs/*`.
  - `rtx4070ti-worker`: `s3:GetObject` on `inputs/*` and `s3:PutObject`/multipart on `outputs/*` **only** (no `s3:DeleteObject`, no bucket listing, no non-S3 permissions).
  - `bridge`: `AmazonSSMManagedInstanceCore` plus scoped `ssm:GetParameter` on `tailscale_auth_key_ssm_param` when `bridge_mode = "tailscale"`.
- **Workstation Hygiene:** All credentials live in `chmod 600` git-ignored files (`~/.config/gpuq/config.toml`, `worker/.env`, `worker/.env.aws`) generated by [scripts/gpuq-login.sh](scripts/gpuq-login.sh) and [scripts/aws-worker-setup.sh](scripts/aws-worker-setup.sh), never passed as CLI `--token` or `docker run -e` arguments.

---

## 6. Repository Map

| Path | Purpose |
|---|---|
| [crates/types/](crates/types) | Shared `v1` job schema, Redis keys, and API/TUI DTOs |
| [crates/api/](crates/api) | Stateless Axum API, `object_store` storage, SSE, `/metrics` |
| [crates/tui/](crates/tui) | Rust `ratatui` TUI binary (`gpuq`) |
| [worker/](worker) | Python CUDA worker, handlers, [docker-compose.yml](worker/docker-compose.yml), [docker-compose.aws.yml](worker/docker-compose.aws.yml) |
| [infra/terraform/aws/](infra/terraform/aws) | S3 state bootstrap, 10 reusable modules, and `dev`/`prod` environments |
| [deploy/](deploy) | Homelab Kubernetes manifests (`k8s/`) and Grafana dashboard (`grafana/`) |
| [scripts/](scripts) | `aws-worker-setup.sh`, `gpuq-login.sh`, `doctor.sh`, `roundtrip.sh`, `dlq.sh`, `rotate-secrets.sh` |
| [contracts/](contracts) | Cross-language fixture ([job.example.json](contracts/job.example.json)) |
| [docs/](docs) | [PLAN.md](docs/PLAN.md), [CLOUD_PLAN.md](docs/CLOUD_PLAN.md), [CLOUD_MIGRATION.md](docs/CLOUD_MIGRATION.md), [OPERATIONS.md](docs/OPERATIONS.md), [adr/](docs/adr) |
