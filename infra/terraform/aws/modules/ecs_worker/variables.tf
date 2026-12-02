variable "name_prefix" {
  description = "Naming prefix for optional ECS GPU worker resources."
  type        = string
}

variable "aws_region" {
  description = "AWS region for CloudWatch logs and S3 client."
  type        = string
}

variable "cluster_id" {
  description = "ECS cluster ID."
  type        = string
}

variable "cluster_name" {
  description = "ECS cluster name."
  type        = string
}

variable "private_subnet_ids" {
  description = "Private subnet IDs for GPU EC2 instances and ECS tasks."
  type        = list(string)
}

variable "worker_sg_id" {
  description = "Security group ID for ECS GPU worker tasks."
  type        = string
}

variable "execution_role_arn" {
  description = "IAM execution role ARN for gpuq-worker."
  type        = string
}

variable "task_role_arn" {
  description = "IAM task role ARN for gpuq-worker (scoped S3)."
  type        = string
}

variable "instance_profile_arn" {
  description = "EC2 instance profile ARN for ECS GPU hosts."
  type        = string
}

variable "log_group_name" {
  description = "CloudWatch log group name matching the worker execution role scope."
  type        = string
}

variable "worker_image" {
  description = "ECR image URI for gpuq-worker."
  type        = string
}

variable "data_bucket_id" {
  description = "S3 bucket name for STORAGE_URL=s3://<bucket>."
  type        = string
}

variable "redis_url_secret_arn" {
  description = "Secrets Manager ARN for REDIS_URL."
  type        = string
}

variable "instance_type" {
  description = "AWS GPU instance type (e.g. g5.xlarge or g6.xlarge)."
  type        = string
  default     = "g5.xlarge"
}

variable "use_spot" {
  description = "Use Spot capacity for GPU instances."
  type        = bool
  default     = false
}

variable "min_size" {
  description = "Minimum GPU EC2 instances in ASG (0 enables scale-to-zero)."
  type        = number
  default     = 0
}

variable "max_size" {
  description = "Maximum GPU EC2 instances in ASG."
  type        = number
  default     = 1
}

variable "desired_count" {
  description = "Desired gpuq-worker ECS tasks."
  type        = number
  default     = 0
}

variable "log_retention_days" {
  description = "CloudWatch log retention in days."
  type        = number
  default     = 14
}
