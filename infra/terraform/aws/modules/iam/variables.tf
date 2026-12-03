variable "name_prefix" {
  description = "Naming prefix for IAM roles and policies (e.g. gpuq-dev)."
  type        = string
}

variable "data_bucket_arn" {
  description = "ARN of the S3 bucket storing inputs/ and outputs/."
  type        = string
}

variable "api_ecr_repo_arn" {
  description = "ARN of the ECR repository for gpuq-api."
  type        = string
}

variable "worker_ecr_repo_arn" {
  description = "ARN of the ECR repository for gpuq-worker."
  type        = string
}

variable "api_log_group_name" {
  description = "CloudWatch log group name for gpuq-api."
  type        = string
}

variable "worker_log_group_name" {
  description = "CloudWatch log group name for gpuq-worker."
  type        = string
}

variable "api_token_secret_arn" {
  description = "Secrets Manager ARN for API_TOKEN."
  type        = string
}

variable "redis_url_secret_arn" {
  description = "Secrets Manager ARN for REDIS_URL."
  type        = string
}

variable "create_local_worker_iam_user" {
  description = "Create a least-privilege IAM user for the local RTX 4070 Ti Docker worker."
  type        = bool
  default     = true
}

variable "create_local_worker_access_key" {
  description = "Also create an IAM access key in Terraform state (leave false to create out-of-band via AWS CLI)."
  type        = bool
  default     = false
}

variable "enable_aws_gpu_worker" {
  description = "Provision ECS EC2 GPU worker roles and instance profile."
  type        = bool
  default     = false
}

variable "bridge_mode" {
  description = "Private bridge mode ('ssm' or 'tailscale')."
  type        = string
  default     = "ssm"

  validation {
    condition     = contains(["ssm", "tailscale"], var.bridge_mode)
    error_message = "bridge_mode must be 'ssm' or 'tailscale'."
  }
}

variable "tailscale_auth_key_ssm_param" {
  description = "SSM Parameter Store name storing Tailscale auth key (used only when bridge_mode = 'tailscale')."
  type        = string
  default     = ""
}
