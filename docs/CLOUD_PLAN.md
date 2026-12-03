# gpuq Cloud Architecture & Implementation Plan (AWS + Hybrid RTX 4070 Ti)

> **Status:** Implemented & Verified (`Phases C1–C5` complete in `dev`)  
> **Companion context:** [cloud_context.md](../cloud_context.md) · **System architecture:** [architecture.md](../architecture.md) · **Baseline homelab plan:** [PLAN.md](PLAN.md) · **General guide:** [CLOUD_MIGRATION.md](CLOUD_MIGRATION.md)  
> **Scope:** Cloud-agnostic Object Storage (Option B) + AWS Terraform Infrastructure (`infra/terraform/aws/`) using `modules/` and `environments/`, S3 remote state, ACM TLS, least-privilege IAM, and the local **RTX 4070 Ti** Docker worker in hybrid mode.

---

## 1. Target Architecture Overview

For the initial cloud deployment, **the control plane, queue, and storage move to AWS**, while **ML inference stays on your workstation RTX 4070 Ti (12 GB VRAM)** running `gpuq-worker` in standalone Docker. Later, switching GPU execution to AWS (`ecs_worker`) is a variable toggle.

```text
+------------------------------------------------------------------------+
|  WORKSTATION (Fedora 45 · RTX 4070 Ti 12 GB)                           |
|                                                                        |
|  [ gpuq (Rust TUI) ]                                                   |
|     │  HTTPS (TLS via ACM) + Bearer API_TOKEN                          |
|     ▼                                                                  |
|  (internet)                                                            |
|     │                                                                  |
|  [ gpuq-worker (Docker + CUDA) ]                                       |
|     ├──► AWS S3 API (HTTPS, IAM-scoped to inputs/* RO & outputs/* WO)  |
|     └──► Private Bridge (Tailscale / SSM tunnel) ──► ElastiCache TLS   |
+------------------------------------------------------------------------+
                                  │
                                  ▼
+------------------------------------------------------------------------+
|  AWS VPC (2 AZs, Private + Public Subnets)                             |
|                                                                        |
|  Public Subnets:                                                       |
|   [ ALB ] (ACM TLS 1.3 cert, idle_timeout=300s, HTTP->HTTPS redirect)  |
|     │                                                                  |
|  Private Subnets:                                                      |
|   ├──► [ ECS Fargate: gpuq-api ] ──(S3 VPC Gateway Endpoint, $0 NAT)──► [ S3 Bucket: gpuq-data ]
|   │       │                                                            │  (inputs/, outputs/, 7d TTL)
|   │       │ rediss:// (TLS 6379 + AUTH)                                │
|   │       ▼                                                            │
|   ├──► [ ElastiCache Valkey / Redis 7 ]                                │
|   │       ▲                                                            │
|   └──► [ Worker Bridge (t4g.nano, 0 inbound ports) ]                   |
|                                                                        |
|  (Future optional toggle: enable_aws_gpu_worker = true)                |
|   └──► [ ECS EC2 GPU ASG (g5.xlarge / g6.xlarge) ]                     |
+------------------------------------------------------------------------+
```

### Why This Design Works Without Provider Lock-In
1. **API & Worker speak open protocols:**
   - **Queue/State:** `REDIS_URL` (`redis://` in homelab/local dev, `rediss://` in AWS ElastiCache).
   - **Files:** `STORAGE_URL` (`file:///data` in homelab NFS, `s3://<bucket>` in AWS S3 or homelab MinIO).
   - **TUI:** `GPUQ_API` + `GPUQ_TOKEN` + `GPUQ_NO_PORT_FORWARD=1`.
2. **Pull model preserved ([ADR 0001](adr/0001-worker-pulls-from-redis.md)):**
   - Your workstation needs **no inbound ports**; the local RTX 4070 Ti worker pulls jobs from ElastiCache and streams inputs/outputs directly with S3.
   - Jobs safely sit in Redis Streams (`7-day` TTL) and inputs sit in S3 (`7-day` lifecycle) while your PC is powered off.

---

## 2. Phase C1 — Object Storage Abstraction (Option B)

### Storage Contract
| Env Var | Homelab / Local Default | AWS Cloud / MinIO |
|---|---|---|
| `STORAGE_URL` | Unset or `file:///data` | `s3://<bucket-name>` |
| `DATA_DIR` | `/data` (used when `STORAGE_URL` is `file://` or unset) | Unused by API; worker uses `/tmp` per-job scratch |
| `AWS_REGION` | Unused | e.g. `ap-south-1` |
| `AWS_ENDPOINT_URL` / `S3_ENDPOINT_URL` | Optional (for local MinIO test, e.g. `http://127.0.0.1:9000`) | Unset (uses standard AWS S3) |

### C1.1 Rust API (`crates/api`)
- **Crate addition ([crates/api/Cargo.toml](../crates/api/Cargo.toml)):** Add `object_store` (`features = ["aws"]`; `LocalFileSystem` and `InMemory` are built in). Verify ECS Task Role credential support (`AWS_CONTAINER_CREDENTIALS_RELATIVE_URI`).
- **New module (`crates/api/src/storage.rs`):**
  - `Storage` wraps `Arc<dyn object_store::ObjectStore>` plus `is_local: bool`.
  - `put_stream(key, body, max_bytes)`:
    - On `s3://`: streams body chunks through `put_multipart` / `WriteMultipart` with bounded memory, enforcing `max_bytes` (`2 GiB` default) and calling `abort()` on size overflow, empty body, or stream disconnect. Zero temp files on container disk (compatible with `readOnlyRootFilesystem: true`).
    - On `file://`: preserves existing atomic `.tmp-<uuid>` write + `sync_all` + `rename`.
  - `exists(key)`: `store.head(&path).await.is_ok()` (called by `POST /v1/jobs`).
  - `get_stream(key)`: `store.head(&path).await` for `Content-Length` + `store.get(&path).await?.into_stream()` (called by `GET /v1/jobs/{id}/result`).
  - `delete(key)`: `store.delete(&path).await` (called by `remove_job_files`).
- **Startup ([crates/api/src/main.rs](../crates/api/src/main.rs)):** Run `create_dir_all` and `cleanup_stale_uploads` **only** when `storage.is_local` is `true` (S3 aborts stale multipart uploads via bucket lifecycle policy).
- **Config ([crates/api/src/lib.rs](../crates/api/src/lib.rs)):** Make `STORAGE_URL` optional; default to `file://${DATA_DIR}` so all existing tests, Dockerfiles, and k8s manifests remain backwards-compatible.
- **Tests ([crates/api/tests/api.rs](../crates/api/tests/api.rs)):** Test `Storage` against `InMemory` object store (multipart upload, size limit rejection, head, stream download, delete) alongside existing local filesystem tests.

### C1.2 Python ML Worker (`worker/`)
All 4 handlers ([whisper.py](../worker/src/gpuq_worker/handlers/whisper.py), [image.py](../worker/src/gpuq_worker/handlers/image.py), [tts.py](../worker/src/gpuq_worker/handlers/tts.py), [music.py](../worker/src/gpuq_worker/handlers/music.py)) already write to `os.path.join(os.path.dirname(ctx.output_dir), result_key)`. By supplying a per-job scratch directory `<scratch>/outputs` as `ctx.output_dir`, **zero ML handler changes are required**.

- **Dependency ([worker/requirements.txt](../worker/requirements.txt)):** Add `boto3>=1.35`.
- **Config ([worker/src/gpuq_worker/config.py](../worker/src/gpuq_worker/config.py)):** Add `storage_url: str | None` (`STORAGE_URL`) and `s3_endpoint_url: str | None` (`S3_ENDPOINT_URL` / `AWS_ENDPOINT_URL`).
- **New module (`worker/src/gpuq_worker/storage.py`):**
  - `LocalStorage(data_dir)`: existing direct `/data/inputs` and `/data/outputs` behavior.
  - `S3Storage(bucket, endpoint_url)`: context manager `job_workspace(job_id, input_key)` creates `/tmp/gpuq-<job_id>/{inputs,outputs}`, downloads `input_key` from S3 if present, yields `(local_input_path, local_output_dir)`, uploads `result_key` to S3 upon completion, and removes `/tmp/gpuq-<job_id>` in `finally:` even on error/cancellation.
- **Runtime ([worker/src/gpuq_worker/main.py](../worker/src/gpuq_worker/main.py)):**
  - `mount_ok(cfg)`: returns `True` when `STORAGE_URL` starts with `s3://` (since there is no NAS mount or `DATA_MARKER`).
  - `process()` uses `storage.job_workspace(...)`.
- **Tests (`worker/tests/`):** Add unit tests with mocked `boto3` verifying input download, output upload, and guaranteed `/tmp/gpuq-*` cleanup on success, exception, and `Cancelled`.

---

## 3. Phase C2–C4 — AWS Terraform Structure (`infra/terraform/aws/`)

### Folder Layout (Bootstrap + Reusable Modules + Environments)

```text
infra/terraform/aws/
├── bootstrap/                          # Step 0: Creates S3 state bucket (one-time)
│   ├── main.tf
│   ├── variables.tf
│   └── outputs.tf
├── modules/                            # Reusable, provider-best-practice building blocks
│   ├── networking/                     # VPC, public/private subnets, NAT, S3 Gateway Endpoint, SGs
│   ├── storage/                        # S3 data bucket (SSE, public block, 7d lifecycle, multipart abort)
│   ├── ecr/                            # ECR repos (gpuq-api, gpuq-worker) + image retention policy
│   ├── redis/                          # ElastiCache Valkey/Redis 7 (TLS transit + at-rest + auth)
│   ├── secrets/                        # Secrets Manager (API_TOKEN, REDIS_URL)
│   ├── iam/                            # Least-privilege roles/policies (API, ECS Exec, RTX Worker, Bridge)
│   ├── alb/                            # ALB + ACM cert (DNS validation) + HTTPS 443 / HTTP 301 + /readyz TG
│   ├── ecs_api/                        # ECS Cluster + Fargate task def/service for gpuq-api + CloudWatch Logs
│   ├── worker_bridge/                  # Lightweight private bridge (t4g.nano SSM/Tailscale) for RTX 4070 Ti -> ElastiCache
│   └── ecs_worker/                     # Optional cloud GPU ECS EC2 module (disabled while using RTX 4070 Ti)
└── environments/
    ├── dev/                            # Personal / dev environment
    │   ├── backend.tf                  # S3 remote state + native use_lockfile = true
    │   ├── providers.tf                # AWS provider + default_tags
    │   ├── main.tf                     # Wires modules together
    │   ├── variables.tf
    │   ├── outputs.tf
    │   └── terraform.tfvars.example
    └── prod/                           # Hardened prod environment (multi-AZ NAT, stricter sizing)
        ├── backend.tf
        ├── providers.tf
        ├── main.tf
        ├── variables.tf
        ├── outputs.tf
        └── terraform.tfvars.example
```

### Remote State Design (`bootstrap/` + `environments/*/backend.tf`)
- **Terraform Version:** `>= 1.16` (supports native S3 state locking with `use_lockfile = true`, removing the need for a DynamoDB lock table; AWS provider `~> 6.0`, Random provider `~> 3.9`).
- **Bootstrap Bucket (`bootstrap/`):**
  - Bucket versioning enabled (recover previous state versions).
  - Default encryption (`SSE-S3` / `AES256` or KMS).
  - `aws_s3_bucket_public_access_block` with all 4 flags `true`.
  - Bucket policy denying non-TLS (`aws:SecureTransport = false`) access.
  - `prevent_destroy = true` lifecycle guard.
- **State Keys:** `env/dev/terraform.tfstate` and `env/prod/terraform.tfstate`.

### Module-by-Module Specifications

#### 1. `modules/networking`
- VPC CIDR (e.g. `10.20.0.0/16`) across **2 Availability Zones** (required by ALB and ElastiCache subnet group).
- **2 Public Subnets** (ALB + NAT Gateway) and **2 Private Subnets** (ECS Fargate `gpuq-api`, ElastiCache, `worker_bridge`).
- `single_nat_gateway = true` in `dev` (~$32/mo savings vs 2 NAT GWs), `false` in `prod`.
- **S3 VPC Gateway Endpoint (`aws_vpc_endpoint`):** Attached to private route tables so `gpuq-api` ↔ S3 traffic never traverses the NAT Gateway (`$0` NAT data processing fees).
- **Security Groups (least-privilege network rules):**
  - `alb_sg`: ingress TCP `443` and `80` from `var.allowed_ingress_cidrs`; egress to `api_sg:8080`.
  - `api_sg`: ingress TCP `8080` from `alb_sg` **only**; egress TCP `6379` to `redis_sg` + HTTPS `443` (to S3 endpoint / Secrets Manager / ECR).
  - `bridge_sg`: **zero inbound rules** (connects outbound via SSM or Tailscale); egress TCP `6379` to `redis_sg`, TCP/UDP `53` to VPC DNS Resolver (`cidrhost(vpc_cidr, 2)/32`), HTTPS `443`, WireGuard UDP `41641`, and STUN UDP `3478`.
  - `redis_sg`: ingress TCP `6379` from `api_sg` and `bridge_sg` (and `ecs_worker_sg` when enabled) **only**.

#### 2. `modules/storage`
- S3 bucket `gpuq-<env>-data-<account-id>`:
  - Public access completely blocked (`block_public_acls`, `block_public_policy`, `ignore_public_acls`, `restrict_public_buckets`).
  - Server-side encryption enabled (`AES256` or optional KMS).
  - Bucket policy enforcing TLS (`aws:SecureTransport = true`).
  - **Lifecycle Rules:**
    - Expire `inputs/` and `outputs/` after `7` days (matches `job_ttl_secs = 604800`, replacing [cleanup-cronjob.yaml](../deploy/k8s/storage/cleanup-cronjob.yaml)).
    - Abort incomplete multipart uploads after `1` day.

#### 3. `modules/ecr`
- Repositories: `gpuq-<env>-api` and `gpuq-<env>-worker`.
- Image scanning on push (`scan_on_push = true`), AES256 encryption, and lifecycle policy keeping the newest 10 tagged images and expiring untagged images after 7 days.

#### 4. `modules/redis`
- `aws_elasticache_subnet_group` on private subnets.
- `aws_elasticache_replication_group` (Valkey 8 / Redis OSS 7.x, `cache.t4g.micro` in `dev`):
  - `transit_encryption_enabled = true` (`rediss://`)
  - `at_rest_encryption_enabled = true`
  - `auth_token` generated via `random_password` (hex/alphanumeric only — URL-safe for `REDIS_URL`!).

#### 5. `modules/secrets`
- AWS Secrets Manager secrets (with 7-day recovery window in `prod`, `0` in `dev` for clean teardown):
  - `gpuq/<env>/api-token`: 32-byte random URL-safe token (`API_TOKEN`)
  - `gpuq/<env>/redis-url`: `rediss://:<auth_token>@<primary_endpoint>:6379/0` (`REDIS_URL`)

#### 6. `modules/iam` (Strict Least-Privilege Matrix)

Every role/user is scoped to **exact resource ARNs** and **minimum required actions** — no `AdministratorAccess`, no `*` actions, and no wildcard resource ARNs (except `ecr:GetAuthorizationToken`, where AWS mandates `*`).

| Identity | Trust Principal | Exact Allowed Actions | Exact Resource Scope | Explicit Boundaries |
|---|---|---|---|---|
| **ECS Task Execution Role** (`gpuq-<env>-ecs-exec`) | `ecs-tasks.amazonaws.com` | `ecr:GetAuthorizationToken`<br>`ecr:BatchCheckLayerAvailability`, `ecr:GetDownloadUrlForLayer`, `ecr:BatchGetImage`<br>`logs:CreateLogStream`, `logs:PutLogEvents`<br>`secretsmanager:GetSecretValue` | `*` (AWS required)<br>Specific `gpuq-<env>-api` ECR ARN<br>Specific `/ecs/gpuq-<env>-api:*` log group<br>Exact `api-token` & `redis-url` Secret ARNs | Cannot read S3 data; cannot read other secrets; cannot invoke runtime APIs |
| **API Task Role** (`gpuq-<env>-api-task`) | `ecs-tasks.amazonaws.com` | `s3:ListBucket` (Condition: `s3:prefix` in `inputs/*`, `outputs/*`)<br>`s3:PutObject`, `s3:AbortMultipartUpload`, `s3:ListMultipartUploadParts`<br>`s3:GetObject`, `s3:DeleteObject` | Bucket ARN `<data-bucket>`<br>`<data-bucket>/inputs/*`<br>`<data-bucket>/inputs/*` & `<data-bucket>/outputs/*` | API cannot write to `outputs/*`; cannot modify bucket policies; cannot access Secrets Manager/IAM/EC2 |
| **Local RTX 4070 Ti Worker** (`gpuq-<env>-rtx-worker` IAM User or Roles Anywhere) | Scoped worker identity (Access Key in `worker/.env` or X.509 Roles Anywhere) | `s3:GetObject`<br>`s3:PutObject`, `s3:AbortMultipartUpload` | `<data-bucket>/inputs/*`<br>`<data-bucket>/outputs/*` | **Cannot delete** any S3 objects (`DeleteObject` denied/omitted); cannot overwrite `inputs/*`; cannot list/read `outputs/*`; zero non-S3 permissions |
| **Worker Bridge Instance Role** (`gpuq-<env>-bridge`) | `ec2.amazonaws.com` | `AmazonSSMManagedInstanceCore`<br>Scoped `ssm:GetParameter` (when `bridge_mode = "tailscale"`) | Instance profile + exact `tailscale_auth_key_ssm_param` ARN | Zero S3, zero Secrets Manager, zero ElastiCache API permissions |
| **Optional ECS GPU Worker Task Role** (`gpuq-<env>-ecs-worker`) | `ecs-tasks.amazonaws.com` | Same S3 object scoping as Local RTX Worker | `<data-bucket>/inputs/*` (RO), `<data-bucket>/outputs/*` (WO) | Only created if `enable_aws_gpu_worker = true` |

*(Additionally, `dev`/`prod` can include a documented Terraform deployment policy scoped to `gpuq-<env>-*` resources and the Terraform state bucket key prefix `env/<env>/*`.)*

#### 7. `modules/alb` (with ACM TLS)
- `aws_acm_certificate`:
  - Domain: `var.domain_name` (e.g. `api.gpuq.zahaan.online`), `validation_method = "DNS"`.
  - If `var.route53_zone_id != ""`: creates `aws_route53_record` CNAME validation records + `aws_route53_record` `A` alias pointing `var.domain_name` to the ALB.
  - If using external DNS (e.g. Cloudflare): outputs `acm_validation_records` and `alb_dns_name` so you add the CNAMEs once, and `aws_acm_certificate_validation` completes automatically.
- `aws_lb`: Internet-facing ALB with `idle_timeout = 300` (prevents premature drops on SSE `/v1/jobs/{id}/events` and large uploads) and `drop_invalid_header_fields = true`.
- `aws_lb_target_group`: `target_type = "ip"`, HTTP port `8080`, health check `GET /readyz` (`interval = 15s`, `healthy_threshold = 2`, `unhealthy_threshold = 3`), `deregistration_delay = 15s`.
- Listeners:
  - Port `443` HTTPS (`ssl_policy = "ELBSecurityPolicy-TLS13-1-2-2021-06"`, `certificate_arn = aws_acm_certificate_validation.this.certificate_arn`) → forwards to API Target Group.
  - Port `80` HTTP → `301` redirect to `HTTPS:443`.

#### 8. `modules/ecs_api`
- `aws_ecs_cluster` (`containerInsights` disabled in `dev`, enabled in `prod`).
- `aws_cloudwatch_log_group` (`/ecs/gpuq-<env>-api`, 14-day retention in `dev`, 30-day in `prod`).
- `aws_ecs_task_definition`:
  - `FARGATE` (`cpu = 256`, `memory = 512`, `linux/amd64` or `ARM64` matching built image).
  - `readonlyRootFilesystem = true` (matches existing hardened k8s securityContext!).
  - Env vars: `BIND=0.0.0.0:8080`, `STORAGE_URL=s3://<bucket>`, `AWS_REGION`, `MAX_UPLOAD_BYTES=2147483648`, `RUST_LOG=gpuq_api=info,tower_http=info`.
  - Secrets (injected at launch by ECS Execution Role): `REDIS_URL`, `API_TOKEN`.
- `aws_ecs_service`: `desired_count = 1` (`dev`) / `2` (`prod`), `enable_execute_command = false` in `prod`, attached to ALB Target Group.

#### 9. `modules/worker_bridge` (Hybrid Connectivity for RTX 4070 Ti → ElastiCache)
Because Amazon ElastiCache only exists on private VPC subnets (no public IP), your workstation RTX 4070 Ti Docker worker needs a secure path to ElastiCache (`rediss://`). This module provides a tiny, zero-inbound-port `t3.micro` / `t4g.nano` bridge in the VPC with two clean modes (`var.bridge_mode`, with `user_data_replace_on_change = true`):
- **Option 1 (`tailscale`, active in `dev`):**
  - AL2023 bridge enables IP forwarding + UDP GRO tuning (`tailscale-ethtool.service`), reads `var.tailscale_auth_key_ssm_param` from SSM, and advertises the VPC CIDR (`10.20.0.0/16`) with `--accept-dns=false`.
  - Pair with Tailscale Split DNS (`cache.amazonaws.com` → VPC DNS `10.20.0.2`) and `tailscale up --accept-routes` on the workstation.
  - [worker/docker-compose.aws.yml](../worker/docker-compose.aws.yml) uses `network_mode: host` so the container shares host `systemd-resolved` (`127.0.0.53`) and resolves `rediss://:<auth>@master...cache.amazonaws.com:6379/0` with native TLS verification.
- **Option 2 (`ssm`, default fallback — zero extra accounts):**
  - Workstation runs `aws ssm start-session --document-name AWS-StartPortForwardingSessionToRemoteHost` mapping `127.0.0.1:6379 -> <elasticache-private-host>:6379`.

#### 10. `modules/ecs_worker` (Optional — `enable_aws_gpu_worker = false` initially)
Kept disabled while using the local RTX 4070 Ti, and ready to turn on anytime via `enable_aws_gpu_worker = true`:
- ECS-Optimized GPU AMI Launch Template (`g5.xlarge` / `g6.xlarge`, Spot toggle, `100 GB gp3` EBS volume bind-mounted at `/var/lib/gpuq/models:/models`).
- ASG (`min_size = 0`, `max_size = 1`) + ECS Capacity Provider.
- ECS Service with `minimum_healthy_percent = 0, maximum_percent = 100` so single-GPU deployments never deadlock.

---

## 4. Phase C5 — Deployment, Cutover & Verification Sequence

1. **Implement & Test Option B Locally:**
   - Rust tests (`cargo test --workspace`) + Python tests (`pytest worker`) + local MinIO roundtrip test (`STORAGE_URL=s3://gpuq-test`, `AWS_ENDPOINT_URL=http://127.0.0.1:9000`).
2. **Bootstrap Terraform State:**
   - Apply `infra/terraform/aws/bootstrap/` once to create the S3 state bucket.
   - Configure `environments/dev/backend.tf` with that bucket name.
3. **Stage 1 Apply (ECR + Core Infra):**
   - `terraform apply -target=module.ecr` (or apply core modules first) so ECR repos exist.
   - Build & push `crates/api/Dockerfile` (`gpuq-api`) to ECR.
4. **Stage 2 Apply (Full `dev` Environment):**
   - `terraform apply` brings up VPC, S3, ElastiCache, Secrets Manager, IAM, ALB + ACM, `worker_bridge`, and ECS Fargate `gpuq-api`.
   - Complete ACM DNS CNAME validation (automated if Route53, or add CNAME in external DNS).
5. **Connect Local RTX 4070 Ti Worker & TUI (Tailscale + Compose):**
   - Store Tailscale auth key in SSM (`/gpuq/<env>/tailscale-auth-key`), approve the VPC CIDR subnet route (`10.20.0.0/16`), and configure Tailscale Split DNS (`cache.amazonaws.com` → `10.20.0.2`).
   - Run `make aws-worker-setup` ([scripts/aws-worker-setup.sh](../scripts/aws-worker-setup.sh)) to generate `chmod 600` `worker/.env.aws` cleanly (fetching `REDIS_URL`, `STORAGE_URL`, and scoped `gpuq-<env>-rtx4070ti-worker` IAM keys without echoing secrets).
   - Start `make aws-worker-up` ([worker/docker-compose.aws.yml](../worker/docker-compose.aws.yml)).
   - Run `make login-aws && make install-tui` to write `~/.config/gpuq/config.toml` (`chmod 600`, `no_port_forward = true`) and install `gpuq`.
6. **Verify End-to-End:**
   - `curl -fsS https://<domain>/readyz` → `ready`
   - Launch `gpuq` (no `--token` CLI flag needed) and run `transcribe` / `image` / `tts` jobs end-to-end.

---

## 5. Rollback & Cost Guardrails
- **Instant Rollback:** Run `make login && make worker-up` to switch `~/.config/gpuq/config.toml` and `worker` back to homelab (`worker/.env` remains untouched).
- **Estimated AWS `dev` Idle Cost (with RTX 4070 Ti local):**
  - Single NAT Gateway: ~$32/mo (0 NAT data fee for S3 thanks to S3 Gateway Endpoint)
  - ALB: ~$16/mo
  - ECS Fargate `gpuq-api` (`0.25 vCPU / 512 MB`): ~$9/mo
  - ElastiCache `cache.t4g.micro`: ~$12/mo
  - `t4g.nano` `worker_bridge`: ~$3/mo
  - S3 + Secrets Manager + CloudWatch: ~$1–3/mo
  - **GPU compute:** **$0/mo** (uses your RTX 4070 Ti)
