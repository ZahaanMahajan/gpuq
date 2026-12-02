variable "aws_region" {
  description = "AWS region hosting the Terraform remote state S3 bucket."
  type        = string
  default     = "ap-south-1"
}

variable "project_name" {
  description = "Project prefix used for resource naming and tags."
  type        = string
  default     = "gpuq"
}

variable "state_bucket_name" {
  description = "Optional globally unique S3 bucket name for Terraform state. Auto-generated when empty."
  type        = string
  default     = ""
}
