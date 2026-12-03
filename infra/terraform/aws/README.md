# gpuq AWS Terraform Infrastructure

Modular Terraform stack for hosting `gpuq-api` (ECS Fargate), ElastiCache Redis (TLS), S3 object storage, ACM HTTPS ALB, and a private bridge (`worker_bridge`) so your workstation **RTX 4070 Ti** Docker worker can process jobs securely without inbound home ports.

## Prerequisites
- Terraform `>= 1.16` (native S3 state locking via `use_lockfile = true`; `hashicorp/aws ~> 6.0`, `hashicorp/random ~> 3.9`)
- AWS CLI configured with permissions to deploy the stack
- Docker (to build and push `crates/api/Dockerfile` to ECR)
- For `bridge_mode = "tailscale"` (recommended): Tailscale account + `tailscale` installed on the workstation (`sudo tailscale up --accept-routes`)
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
- If using `bridge_mode = "tailscale"`, store your Tailscale auth key in SSM Parameter Store first:
  ```bash
  aws ssm put-parameter --region ap-south-1 \
    --name "/gpuq/dev/tailscale-auth-key" \
    --type SecureString \
    --value "<TAILSCALE_AUTH_KEY>" \
    --overwrite
  ```
- If `route53_zone_id` is set, run `terraform apply` directly — ACM DNS validation and the ALB alias record are created automatically.
- If using external DNS (e.g. Cloudflare), request the certificate first so you can add the validation CNAME before `terraform apply` waits:
  ```bash
  terraform apply -target='module.alb.aws_acm_certificate.this[0]'
  terraform output acm_validation_options   # add this CNAME (DNS-only) in Cloudflare/registrar
  terraform apply                           # creates ALB, ECS API, ElastiCache, bridge, etc.
  ```
  Then point your domain's CNAME/A record at `terraform output -raw alb_dns_name`.

### 5. Connect Local RTX 4070 Ti Worker & TUI
1. **Approve Tailscale subnet route & Split DNS** (when `bridge_mode = "tailscale"`):
   - Run `terraform output tailscale_bridge` to inspect `advertised_route` (`10.20.0.0/16`), `vpc_dns_server` (`10.20.0.2`), and `split_dns_domain` (`cache.amazonaws.com`).
   - In the Tailscale Admin Console, approve the `10.20.0.0/16` subnet route on `gpuq-dev-bridge`, and under **DNS → Nameservers → Add custom**, add `10.20.0.2` restricted to `cache.amazonaws.com`.
   - On the workstation, run `sudo tailscale up --accept-routes`.
   *(If using `bridge_mode = "ssm"` instead, start the tunnel with `terraform output -raw ssm_port_forward_command`.)*
2. **Configure & start the GPU worker cleanly** (from repo root; creates `chmod 600` `worker/.env.aws` without printing secrets and leaves homelab `worker/.env` intact):
   ```bash
   make aws-worker-setup
   make aws-worker-up
   make aws-worker-logs
   ```
3. **Save TUI credentials cleanly & install `gpuq`:**
   ```bash
   make login-aws      # writes chmod 600 ~/.config/gpuq/config.toml (no_port_forward = true)
   make install-tui    # installs `gpuq` to ~/.cargo/bin/gpuq
   gpuq
   ```
