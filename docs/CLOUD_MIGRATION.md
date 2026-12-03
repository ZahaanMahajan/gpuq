# Baremetal to Cloud Migration Guide

This guide explains how to keep `gpuq` **cloud-agnostic** (so the same codebase runs on baremetal, AWS, GCP, Azure, or a hybrid setup without rewriting code per provider) and provides a complete step-by-step migration playbook from the homelab Kubernetes setup to the cloud.

---

## 1. Making the Code 100% Cloud- & Baremetal-Agnostic

To run on any cloud or baremetal without changing code, every external dependency must speak an **open protocol** configured purely via environment variables:

| Component | Protocol / Interface | Baremetal / Homelab | AWS | GCP | Azure |
| :--- | :--- | :--- | :--- | :--- | :--- |
| **TUI** (`gpuq`) | HTTPS + Bearer token | `https://gpuq.example.com` | ALB + ACM | Cloud Load Balancing | App Gateway / Front Door |
| **API** (`gpuq-api`) | Stateless HTTP container | Kubernetes Deployment | ECS Fargate / EKS | Cloud Run / GKE | Container Apps / AKS |
| **Queue & State** | `redis://` or `rediss://` | Redis StatefulSet | ElastiCache (Redis/Valkey) | Memorystore | Azure Cache for Redis |
| **ML Worker** (`gpuq-worker`) | Docker + NVIDIA CUDA | Docker on GPU PC | ECS EC2 (`g5`/`g6`) / EKS | GKE GPU / GCE | AKS GPU / VM |
| **Storage** (`DATA_DIR`) | **Option A:** POSIX FS<br>**Option B:** Object Store | NFS (`/data`)<br>MinIO / RustFS (`s3://`) | Amazon EFS<br>Amazon S3 (`s3://`) | Cloud Filestore<br>GCS (`gs://` or S3-interop) | Azure Files (NFS)<br>Azure Blob (`az://`) |

### Storage: Option A vs. Option B

#### Option A: Shared POSIX Filesystem (Zero Code Changes Today)
Both `gpuq-api` and `gpuq-worker` currently read and write `DATA_DIR` (`/data`) using standard filesystem calls.
- **How it works:** Mount a cloud-managed network filesystem (Amazon EFS, GCP Filestore, or Azure Files NFS) at `/data` in both the API and Worker containers.
- **Pros:** Requires **zero code changes** — your current binaries and Docker images work as-is.
- **Cons:**
  - Managed NFS (EFS/Filestore) is ~10x more expensive per GB than object storage.
  - Both API and Worker must live in the same VPC/network to mount the filesystem (you cannot easily run the API in the cloud and the GPU worker in your homelab).

#### Option B: Unified Object Storage Abstraction (One-Time Refactor, True Multi-Cloud)
Instead of importing an AWS-only SDK directly into your routes and handlers, put a single **storage interface** behind a `STORAGE_URL` environment variable:
- **In Rust (`crates/api`):** Use [`object_store`](https://crates.io/crates/object_store) or [`opendal`](https://crates.io/crates/opendal), which share one trait for local disk, S3, GCS, Azure Blob, and MinIO:
  - `STORAGE_URL=file:///data` → Baremetal / NFS (current behavior)
  - `STORAGE_URL=s3://gpuq-data` → Amazon S3 (or MinIO / Cloudflare R2 / GCS S3-interop when `S3_ENDPOINT` is set)
  - `STORAGE_URL=gs://gpuq-data` → Google Cloud Storage
  - `STORAGE_URL=az://gpuq-data` → Azure Blob Storage
- **In Python (`worker/`):** Wrap `input_key` download and `outputs/` upload in `worker/src/gpuq_worker/main.py` using `obstore` or `fsspec` (or S3-compatible `boto3` with `S3_ENDPOINT_URL`). The ML handlers (`whisper.py`, `image.py`, `tts.py`, `music.py`) continue reading/writing local scratch paths and need **zero** cloud-specific code.
- **Pros:** Cheapest storage, built-in 7-day lifecycle expiration (replaces `cleanup-cronjob.yaml`), and enables **hybrid mode** (e.g., API + Redis + S3 in the cloud, GPU worker on your homelab PC).

---

## 2. What Is Already Cloud-Ready

Before migrating, verify the pieces already decoupled in this repository:
1. **Rust API Redis TLS:** `crates/api/Cargo.toml` enables `tokio-rustls-comp` on `redis`, so `REDIS_URL=rediss://...` works out of the box against managed cloud Redis.
2. **External Redis in k8s:** `deploy/k8s/api/api.yaml` and `deploy/k8s/api/secret.example.yaml` document how to inject an external `REDIS_URL` Secret instead of the in-cluster `redis` service.
3. **Standalone Worker:** `worker/Dockerfile` and `worker/.env.example` run the ML worker standalone with just `REDIS_URL` and storage config.
4. **Endpoint-Agnostic TUI:** `crates/tui` accepts `--api` / `GPUQ_API`, `--token` / `GPUQ_TOKEN`, and `--no-port-forward` / `GPUQ_NO_PORT_FORWARD=1` to target any API endpoint without `kubectl`.

---

## 3. Step-by-Step Migration Guide (Baremetal → Cloud)

### Step 1: Decide Your Storage Path
- **Fastest lift-and-shift (no code changes):** Use **Option A** (EFS on AWS, Filestore on GCP, Azure Files on Azure) mounted at `/data`.
- **Recommended long-term (any cloud + hybrid):** Implement **Option B** (`STORAGE_URL` abstraction) and test it locally first against `file:///data` and a local MinIO container (`s3://gpuq-data` with `S3_ENDPOINT=http://localhost:9000`).

### Step 2: Provision Cloud Networking & State
1. **Network (VPC / VNet):**
   - **Public subnets:** Load Balancer / Ingress only.
   - **Private subnets:** API containers, Worker containers, and Managed Redis.
2. **Managed Redis (`rediss://`):**
   - Provision **AWS ElastiCache (Valkey / Redis OSS 7.x)**, **GCP Memorystore**, or **Azure Cache for Redis**.
   - Enable **in-transit TLS** and **AUTH** (password/token).
   - Restrict port `6379` (or `6380` on Azure) via Security Group / Firewall to only the API and Worker security groups (plus VPN/Tailscale CIDR if using a hybrid homelab worker).
3. **Storage + Auto-Cleanup:**
   - **If Option A:** Create EFS/Filestore/Azure Files and an access point/volume with UID/GID `1000:1000` (matching `crates/api` k8s and `worker/Dockerfile`).
   - **If Option B:** Create an S3/GCS/Blob bucket and add a **Lifecycle Rule** to delete `inputs/` and `outputs/` objects after **7 days** (matching `job_ttl_secs`) and abort incomplete multipart uploads after 1 day.

### Step 3: Push Container Images
Build and push both images to your cloud registry (AWS ECR, GCP Artifact Registry, or Azure ACR):
```bash
# 1. Rust API (build from repo root)
docker build -f crates/api/Dockerfile -t <REGISTRY>/gpuq-api:v1 .
docker push <REGISTRY>/gpuq-api:v1

# 2. Python ML Worker (build from worker/)
docker build -f worker/Dockerfile -t <REGISTRY>/gpuq-worker:v1 worker/
docker push <REGISTRY>/gpuq-worker:v1
```

### Step 4: Deploy `gpuq-api`
Deploy `gpuq-api` on your container runtime (ECS Fargate, Cloud Run, Container Apps, or managed Kubernetes):
- **Port:** `8080`
- **Health checks:**
  - Liveness: `GET /healthz`
  - Readiness: `GET /readyz` (verifies Redis `PING`)
- **Environment variables / Secrets:**
  - `REDIS_URL=rediss://:<PASSWORD>@<REDIS_HOST>:<PORT>/0` (from Secrets Manager / Key Vault)
  - `API_TOKEN=<random-32-byte-hex>` (from Secrets Manager / Key Vault)
  - `BIND=0.0.0.0:8080`
  - `MAX_UPLOAD_BYTES=2147483648`
  - Storage env (`DATA_DIR=/data` for Option A, or `STORAGE_URL=s3://...` for Option B)
- **Load Balancer / Ingress:**
  - Terminate HTTPS TLS at the Load Balancer (ACM / managed cert).
  - Increase the **idle timeout** (e.g., `300s`+) so long-running `GET /v1/jobs/{id}/events` SSE streams and large `POST /v1/uploads` requests are not closed early.

### Step 5: Deploy `gpuq-worker`
Deploy `gpuq-worker` on a GPU-enabled node (e.g., AWS ECS on EC2 `g5.xlarge`/`g6.xlarge`, GKE GPU pool, or Azure GPU VM):
- **GPU requirement:** Request `1` NVIDIA GPU (`nvidia-container-runtime` / ECS `GPU=1`).
- **Model cache volume:** Mount a persistent disk (EBS / Persistent Disk, ~100 GB) to `/models` (`HF_HOME=/models`) so HuggingFace model weights survive container restarts.
- **Environment variables / Secrets:**
  - `REDIS_URL=rediss://:<PASSWORD>@<REDIS_HOST>:<PORT>/0`
  - `JOB_TYPES=transcribe,tts,music,image`
  - `IDLE_UNLOAD_S=600`
  - Storage env (`DATA_DIR=/data` for Option A, or `STORAGE_URL=s3://...` for Option B)
- **Cost optimization:** For bursty workloads, configure the GPU Auto Scaling Group with `min=0` and scale to `1` when jobs are queued (or run the worker on your homelab GPU PC in hybrid mode).

### Step 6: Verify & Cut Over the TUI
1. Verify API health and Redis connectivity:
   ```bash
   curl -fsS https://api.yourdomain.com/readyz
   ```
2. Save credentials cleanly to `chmod 600` `~/.config/gpuq/config.toml` (no rebuild or CLI `--token` required):
   ```bash
   # For AWS Terraform environments:
   ./scripts/gpuq-login.sh --aws dev
   # Or for any custom/GCP/Azure endpoint (prompts silently for bearer token):
   ./scripts/gpuq-login.sh --api https://api.yourdomain.com --no-port-forward
   ```
   Then launch `gpuq` (or `make install-tui && gpuq`).
3. Run a test job (e.g., `tts` or `image` which needs no upload, then `transcribe` with an upload) and confirm live SSE progress and result download.

### Step 7: Rollback Plan
Because the TUI, API, Redis, and Worker are decoupled:
- **Instant rollback:** Run `make login && make worker-up` to switch `~/.config/gpuq/config.toml` and `worker` back to homelab (`worker/.env` stays untouched while AWS settings live in `worker/.env.aws`).
- **Hybrid fallback:** While `gpuq-api` and `Redis` run in the cloud, you can start or stop `gpuq-worker` on your homelab GPU PC at any time using `make aws-worker-setup && make aws-worker-up` ([worker/docker-compose.aws.yml](../worker/docker-compose.aws.yml), over Tailscale + Split DNS) — Redis Streams consumer groups (`gpu-workers`) will balance jobs across any connected workers automatically.
