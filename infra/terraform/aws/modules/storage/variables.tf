variable "bucket_name" {
  description = "Globally unique S3 bucket name for gpuq inputs and outputs."
  type        = string
}

variable "job_retention_days" {
  description = "Number of days to retain uploaded inputs and generated outputs before automatic expiration."
  type        = number
  default     = 7
}

variable "force_destroy" {
  description = "Allow destroying non-empty bucket (set true in dev, false in prod)."
  type        = bool
  default     = false
}
