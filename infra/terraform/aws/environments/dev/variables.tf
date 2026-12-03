variable "aws_region" {
  description = "AWS region for dev infrastructure."
  type        = string
  default     = "ap-south-1"
}

variable "project_name" {
  type    = string
  default = "gpuq"
}

variable "environment" {
  type    = string
  default = "dev"
}

variable "domain_name" {
  description = "HTTPS domain for ALB + ACM (e.g. api-dev.gpuq.zahaan.online)."
  type        = string
  default     = ""
}

variable "route53_zone_id" {
  description = "Optional Route53 hosted zone ID for automated ACM validation & DNS alias."
  type        = string
  default     = ""
}

variable "existing_acm_certificate_arn" {
  description = "Optional pre-existing ACM certificate ARN."
  type        = string
  default     = ""
}

variable "allowed_ingress_cidrs" {
  description = "CIDRs allowed to reach ALB HTTPS/HTTP (tighten to your IP/CIDR in dev if desired)."
  type        = list(string)
  default     = ["0.0.0.0/0"]
}

variable "api_image_tag" {
  description = "Container image tag pushed to ECR for gpuq-api."
  type        = string
  default     = "v1"
}

variable "worker_image_tag" {
  description = "Container image tag pushed to ECR for gpuq-worker (used when enable_aws_gpu_worker = true)."
  type        = string
  default     = "v1"
}

variable "api_cpu_architecture" {
  description = "CPU architecture for ECS Fargate gpuq-api task (X86_64 or ARM64)."
  type        = string
  default     = "X86_64"
}

variable "bridge_mode" {
  description = "Private bridge mode for local RTX 4070 Ti -> ElastiCache ('ssm' or 'tailscale')."
  type        = string
  default     = "ssm"
}

variable "bridge_instance_type" {
  description = "EC2 instance type for the private ElastiCache bridge (t3.micro is Free-Tier eligible; t4g.micro/t4g.nano also supported)."
  type        = string
  default     = "t3.micro"
}

variable "enable_worker_bridge" {
  description = "Provision private bridge instance so local RTX 4070 Ti can reach private ElastiCache."
  type        = bool
  default     = true
}

variable "tailscale_auth_key_ssm_param" {
  description = "SSM parameter name storing Tailscale auth key (only when bridge_mode = 'tailscale')."
  type        = string
  default     = ""
}

variable "create_local_worker_access_key" {
  description = "Create IAM access key in Terraform state (prefer false and create via AWS CLI)."
  type        = bool
  default     = false
}

variable "enable_aws_gpu_worker" {
  description = "Optional: also deploy AWS ECS EC2 GPU worker (false while using local RTX 4070 Ti)."
  type        = bool
  default     = false
}
