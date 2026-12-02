variable "name_prefix" {
  description = "Naming prefix for ECS cluster and API service."
  type        = string
}

variable "aws_region" {
  description = "AWS region for CloudWatch logs and S3 client."
  type        = string
}

variable "private_subnet_ids" {
  description = "Private subnet IDs where ECS Fargate tasks run."
  type        = list(string)
}

variable "api_sg_id" {
  description = "Security group ID for gpuq-api tasks."
  type        = string
}

variable "target_group_arn" {
  description = "ALB target group ARN forwarding to port 8080."
  type        = string
}

variable "https_listener_arn" {
  description = "ALB HTTPS listener ARN (ensures ALB listener exists before ECS service registration)."
  type        = string
}

variable "execution_role_arn" {
  description = "IAM execution role ARN for ECR pull, logs, and secret injection."
  type        = string
}

variable "task_role_arn" {
  description = "IAM runtime task role ARN for scoped S3 access."
  type        = string
}

variable "log_group_name" {
  description = "CloudWatch log group name matching the execution role ARN scope."
  type        = string
}

variable "api_image" {
  description = "Full container image URI (e.g. <account>.dkr.ecr.<region>.amazonaws.com/gpuq-dev-api:v1)."
  type        = string
}

variable "data_bucket_id" {
  description = "S3 bucket name for STORAGE_URL=s3://<bucket>."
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

variable "desired_count" {
  description = "Number of gpuq-api Fargate tasks."
  type        = number
  default     = 1
}

variable "cpu" {
  description = "Fargate task CPU units (256 = 0.25 vCPU)."
  type        = number
  default     = 256
}

variable "memory" {
  description = "Fargate task memory in MiB."
  type        = number
  default     = 512
}

variable "cpu_architecture" {
  description = "Fargate CPU architecture (X86_64 or ARM64) matching the built Docker image."
  type        = string
  default     = "X86_64"
}

variable "container_insights" {
  description = "Enable ECS Container Insights on the cluster."
  type        = bool
  default     = false
}

variable "log_retention_days" {
  description = "CloudWatch log retention in days."
  type        = number
  default     = 14
}
