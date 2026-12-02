variable "name_prefix" {
  description = "Prefix for ECR repository names (e.g. gpuq-dev)."
  type        = string
}

variable "image_retention_count" {
  description = "Number of tagged images to retain per repository."
  type        = number
  default     = 10
}

variable "force_delete" {
  description = "Allow destroying non-empty ECR repositories."
  type        = bool
  default     = false
}
