# gpuq — Cloud & Hybrid Context

> Working memory and architecture handoff document for the AWS + hybrid cloud deployment of `gpuq`.
> Updated alongside [docs/CLOUD_PLAN.md](docs/CLOUD_PLAN.md). See [context.md](context.md) for the baseline homelab Kubernetes context.

## 1. Cloud Architecture Overview

**gpuq** runs its control plane, Redis Streams queue, and object storage on **AWS** (managed via modular Terraform with S3 remote state), while executing GPU ML inference (`transcribe`, `image`, `tts`, `music`) on the workstation's **NVIDIA RTX 4070 Ti (12 GB VRAM)** via standalone Docker (`gpuq-worker`), with an optional Terraform toggle to move GPU workers onto AWS ECS later.

```text
TUI (gpuq, workstation) ──HTTPS (ACM TLS)──► ALB ──► ECS Fargate (gpuq-api) ──(S3 VPC Endpoint)──► S3 (inputs/, outputs/)
                                                          │                                              ▲
                                                rediss:// (TLS 6379)                          scoped S3 IAM (Get inputs/*, Put outputs/*)
                                                          ▼                                              │
                                             ElastiCache (Valkey/Redis 7) ◄── Private Bridge ◄── GPU Worker (Docker, RTX 4070 Ti)
```

### Core Cloud Invariants & Decisions
- **Storage Option B (`STORAGE_URL`):** Both `gpuq-api` (`object_store`) and `gpuq-worker` (`boto3` / storage adapter) are decoupled from NAS NFS via `STORAGE_URL`:
  - `STORAGE_URL=file:///data` (or unset) → keeps homelab NFS/local disk compatibility with zero breaking changes.
  - `STORAGE_URL=s3://<bucket>` → uses Amazon S3 in AWS (or MinIO / S3-compatible stores when `AWS_ENDPOINT_URL` is set).
  - Handler isolation: `worker/src/gpuq_worker/handlers/*.py` continue writing to `ctx.output_dir` locally; only `worker/src/gpuq_worker/storage.py` + `main.py` stage S3 inputs/outputs in `/tmp/gpuq-<job_id>/` and clean up after each job.
- **Terraform S3 Remote State:** Managed via a one-time `bootstrap/` stack creating an encrypted, versioned, public-blocked S3 state bucket, consumed by `environments/{dev,prod}/backend.tf` with native S3 state locking (`use_lockfile = true`, Terraform `>= 1.16`, `hashicorp/aws ~> 6.0`, `hashicorp/random ~> 3.9`).
- **Modular Terraform Structure:** `infra/terraform/aws/{bootstrap,modules,environments}` separating reusable modules (`networking`, `storage`, `ecr`, `redis`, `secrets`, `iam`, `alb`, `ecs_api`, `worker_bridge`, optional `ecs_worker`) from environment compositions (`dev`, `prod`).
- **ACM TLS & ALB:** Public HTTPS endpoint uses AWS Certificate Manager (`DNS` validation via Route53 or exported CNAMEs for external DNS), TLS 1.3 security policy on port `443`, HTTP `80 -> 443` redirect, `/readyz` health check, and `idle_timeout = 300` for SSE `/v1/jobs/{id}/events` and large uploads.
- **Least-Privilege IAM Boundaries:**
  - `ecs_exec` role: scoped strictly to `gpuq-<env>-api` ECR pull, `/ecs/gpuq-<env>-api` logs, and exact `api-token` + `redis-url` Secrets Manager ARNs.
  - `api_task` role: scoped to `inputs/*` (Put/Get/Delete/AbortMultipart) and `outputs/*` (Get/Delete) on the single S3 data bucket; no write to `outputs/*`, no Secrets Manager/EC2/IAM access.
  - `rtx_worker` identity: scoped strictly to `s3:GetObject` on `inputs/*` and `s3:PutObject`/`s3:AbortMultipartUpload` on `outputs/*` — **no `s3:DeleteObject`**, no bucket listing/admin rights, no non-S3 AWS permissions.
  - `worker_bridge` role: `AmazonSSMManagedInstanceCore` only (no S3 or Secrets Manager access).
- **Hybrid GPU Execution (RTX 4070 Ti):**
  - ElastiCache has no public IP and lives in private subnets behind `redis_sg` (port `6379`, TLS `rediss://` + auth token).
  - The local RTX 4070 Ti worker reaches ElastiCache through `modules/worker_bridge` (`t4g.nano` with zero inbound ports via SSM Port Forwarding or Tailscale subnet router) and talks directly to S3 over HTTPS.
  - Moving GPU compute to AWS later requires only setting `enable_aws_gpu_worker = true` (`modules/ecs_worker`).
- **Zero-NAT S3 Traffic:** `modules/networking` includes an S3 VPC Gateway Endpoint so ECS Fargate ↔ S3 file transfers pay `$0` NAT Gateway data processing fees.
- **Automatic Retention:** S3 Lifecycle policy expires `inputs/` and `outputs/` after `7` days (matching `job_ttl_secs`) and aborts incomplete multipart uploads after `1` day, replacing the Kubernetes `cleanup-cronjob.yaml`.

## 2. Target Repository Map (Cloud & Terraform)

| Path | Purpose | Status |
|---|---|---|
| [docs/CLOUD_PLAN.md](docs/CLOUD_PLAN.md) | Detailed phase-wise Option B + AWS Terraform plan | Created |
| [docs/CLOUD_MIGRATION.md](docs/CLOUD_MIGRATION.md) | Cloud-agnostic baremetal-to-cloud migration guide | Created |
| [crates/api/src/storage.rs](crates/api/src/storage.rs) | `object_store` abstraction (`file://` + `s3://` streaming multipart) | Implemented (Phase C1) |
| [worker/src/gpuq_worker/storage.py](worker/src/gpuq_worker/storage.py) | `LocalStorage` / `S3Storage` per-job `/tmp` workspace adapter | Implemented (Phase C1) |
| [infra/terraform/aws/bootstrap/](infra/terraform/aws/bootstrap) | One-time S3 remote state bucket setup | Implemented (Phase C2) |
| [infra/terraform/aws/modules/](infra/terraform/aws/modules) | `networking`, `storage`, `ecr`, `redis`, `secrets`, `iam`, `alb`, `ecs_api`, `worker_bridge`, `ecs_worker` | Implemented (Phase C3) |
| [infra/terraform/aws/environments/](infra/terraform/aws/environments) | `dev` and `prod` compositions with S3 remote state backend | Implemented (Phase C4) |

## 3. Cloud Phase Progress

- [x] **Phase C0** — Planning & Context ([docs/CLOUD_PLAN.md](docs/CLOUD_PLAN.md), [cloud_context.md](cloud_context.md))
- [x] **Phase C1** — Option B Object Storage (`crates/api` `object_store` + `worker/` `boto3` storage adapter + mocked/in-memory tests; live MinIO/Redis roundtrip runs via `make test`)
- [x] **Phase C2** — Terraform State Bootstrap ([infra/terraform/aws/bootstrap/](infra/terraform/aws/bootstrap))
- [x] **Phase C3** — Terraform Modules (`networking`, `storage`, `ecr`, `redis`, `secrets`, `iam`, `alb`, `ecs_api`, `worker_bridge`, `ecs_worker`)
- [x] **Phase C4** — Terraform Environments (`environments/dev`, `environments/prod` + ACM DNS validation)
- [ ] **Phase C5** — AWS Cutover & Hybrid RTX 4070 Ti Worker Verification (run `bootstrap/`, build/push ECR images, apply `dev`/`prod`, connect RTX 4070 Ti worker via bridge + S3, TUI end-to-end test)

## 4. Verification Log

- **Phase C1 (Option B Storage):**
  - `RUSTFLAGS="-D warnings" cargo test --offline --workspace`: `gpuq-api` 8 unit tests passed, 15 `tests/api.rs` integration tests compiled/ran (`TEST_REDIS_URL` unset so Redis-backed tests returned early via `app_or_skip!()`, `stale_upload_temp_files_are_swept` passed); `gpuq-tui` 23 passed; `gpuq-types` 7 passed.
  - `worker/.venv/bin/ruff check worker && worker/.venv/bin/pytest worker -q`: All lint checks passed; 17 passed (including 5 new storage tests in `worker/tests/test_storage.py`).
- **Phases C2–C4 (AWS Terraform):**
  - `terraform fmt -check -recursive infra/terraform/aws`: passed.
  - `terraform init -backend=false && terraform validate` across `bootstrap/`, `environments/dev`, and `environments/prod` against `hashicorp/aws v6.74.0` (`~> 6.0`) and `hashicorp/random v3.9.1` (`~> 3.9`): `Success! The configuration is valid.` with zero deprecation warnings.

## 5. Operator Inputs for Phase C5 Deployment (`terraform.tfvars`)

1. **AWS Region:** Preferred region for low RTT from workstation (e.g. `ap-south-1` Mumbai).
2. **Domain & DNS Provider for ACM:** Exact domain/subdomain (e.g. `api.gpuq.zahaan.online`) and whether DNS is hosted in **Route53** (automated CNAME validation) or external DNS (e.g. Cloudflare — Terraform outputs the CNAMEs to add).
3. **Hybrid ElastiCache Bridge Preference:**
   - **`ssm` (`t4g.nano`):** AWS SSM Session Manager port-forwarding tunnel (no external VPN account needed).
   - **`tailscale` (`t4g.nano`):** Tailscale subnet router advertising the VPC private CIDR (always-on direct private IP routing for `gpuq-worker`).
4. **RTX 4070 Ti AWS Auth Preference:** Scoped IAM User access key in `worker/.env` (`chmod 600`) vs. AWS IAM Roles Anywhere (short-lived X.509 certificate credentials).
