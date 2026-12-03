# gpuq AWS Terraform Infrastructure

Modular Terraform stack for hosting `gpuq-api` (ECS Fargate), ElastiCache Redis (TLS), S3 object storage, ACM HTTPS ALB, and a private bridge (`worker_bridge`) so your workstation **RTX 4070 Ti** Docker worker can process jobs securely without inbound home ports.

## Prerequisites
- Terraform `>= 1.16` (native S3 state locking via `use_lockfile = true`; `hashicorp/aws ~> 6.0`, `hashicorp/random ~> 3.9`)
- AWS CLI configured with permissions to deploy the stack
- Docker (to build and push `crates/api/Dockerfile` to ECR)
- For `bridge_mode = "ssm"`: AWS Session Manager Plugin installed on the workstation

## Deploy Sequence (`dev` example)

### 1. Bootstrap S3 Remote State (one-time)
```bash
cd infra/terraform/aws/bootstrap
terraform init
terraform apply
terraform output -raw backend_hcl_example > ../environments/dev/backend.hcl
```

### 2. Initialize `dev` and Create ECR Repositories First
*(ECS services cannot stabilize until the `gpuq-api` image exists in ECR.)*
```bash
cd ../environments/dev
cp terraform.tfvars.example terraform.tfvars   # set domain_name (and route53_zone_id if Route53)
terraform init -backend-config=backend.hcl
terraform apply -target=module.ecr
```

### 3. Build & Push `gpuq-api` to ECR
```bash
API_REPO="$(terraform output -raw ecr_api_repository_url)"
aws ecr get-login-password --region ap-south-1 | docker login --username AWS --password-stdin "${API_REPO%%/*}"
# Run from repo root (`--provenance=false` avoids extra untagged attestation manifests):
docker buildx build --platform linux/amd64 --provenance=false -f ../../../../crates/api/Dockerfile -t "${API_REPO}:v1" --push ../../../../
```

### 4. Apply Full Stack & Validate ACM Domain
- Replace `domain_name` in `terraform.tfvars` with a real domain you own (not `*.example.com`).
- If `route53_zone_id` is set, run `terraform apply` directly — ACM DNS validation and the ALB alias record are created automatically.
- If using external DNS (e.g. Cloudflare), request the certificate first so you can add the validation CNAME before `terraform apply` waits:
  ```bash
  terraform apply -target='module.alb.aws_acm_certificate.this[0]'
  terraform output acm_validation_options   # add this CNAME (DNS-only) in Cloudflare/registrar
  terraform apply                           # creates ALB, ECS API, ElastiCache, bridge, etc.
  ```
  Then point your domain's CNAME/A record at `terraform output -raw alb_dns_name`.

### 5. Connect Local RTX 4070 Ti Worker & TUI
1. Create a scoped access key for the least-privilege worker IAM user (allows only `GetObject` on `inputs/*` and `PutObject` on `outputs/*`):
   ```bash
   aws iam create-access-key --user-name "$(terraform output -raw local_worker_iam_user_name)"
   ```
2. Fetch `REDIS_URL` and `API_TOKEN`:
   ```bash
   aws secretsmanager get-secret-value --secret-id "$(terraform output -raw redis_url_secret_arn)" --query SecretString --output text
   aws secretsmanager get-secret-value --secret-id "$(terraform output -raw api_token_secret_arn)" --query SecretString --output text
   ```
3. Start the private ElastiCache tunnel (`ssm` mode) using `terraform output -raw ssm_port_forward_command` (or connect via Tailscale in `tailscale` mode).
4. Put `REDIS_URL`, `STORAGE_URL=s3://<data_bucket_id>`, `AWS_REGION`, and the scoped worker IAM keys in `worker/.env` (`chmod 600`) and run `docker compose up -d worker`.
5. Run the TUI:
   ```bash
   gpuq --api "$(terraform output -raw api_url)" --token "<API_TOKEN>" --no-port-forward
   ```
