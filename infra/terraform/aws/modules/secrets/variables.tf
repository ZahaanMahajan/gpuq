variable "name_prefix" {
  description = "Secret name prefix (e.g. gpuq/dev)."
  type        = string
}

variable "redis_url" {
  description = "Full rediss:// URL stored in Secrets Manager."
  type        = string
  sensitive   = true
}

variable "recovery_window_in_days" {
  description = "Secrets Manager recovery window on deletion (0 for immediate dev teardown, 7-30 for prod)."
  type        = number
  default     = 0
}
