variable "name_prefix" {
  description = "Naming prefix for ALB and ACM resources (e.g. gpuq-dev)."
  type        = string
}

variable "vpc_id" {
  description = "VPC ID containing the ALB target group."
  type        = string
}

variable "public_subnet_ids" {
  description = "Public subnet IDs across >= 2 AZs for the ALB."
  type        = list(string)
}

variable "alb_sg_id" {
  description = "Security group ID attached to the ALB."
  type        = string
}

variable "domain_name" {
  description = "HTTPS domain name served by the ALB (e.g. api.gpuq.zahaan.online)."
  type        = string
  default     = ""
}

variable "route53_zone_id" {
  description = "Optional Route53 hosted zone ID for automated ACM validation & ALB DNS alias. Leave empty if using external DNS."
  type        = string
  default     = ""
}

variable "existing_acm_certificate_arn" {
  description = "Optional pre-existing ACM certificate ARN. When empty, a DNS-validated ACM cert is created for domain_name."
  type        = string
  default     = ""
}

variable "idle_timeout" {
  description = "ALB idle timeout in seconds (keep >= 300 for SSE event streams and large uploads)."
  type        = number
  default     = 300
}
