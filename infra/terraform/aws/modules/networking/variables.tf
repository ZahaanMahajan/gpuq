variable "name_prefix" {
  description = "Naming prefix for network resources (e.g. gpuq-dev)."
  type        = string
}

variable "vpc_cidr" {
  description = "IPv4 CIDR block for the VPC."
  type        = string
  default     = "10.20.0.0/16"
}

variable "az_count" {
  description = "Number of Availability Zones to span (minimum 2 for ALB and ElastiCache)."
  type        = number
  default     = 2

  validation {
    condition     = var.az_count >= 2 && var.az_count <= 3
    error_message = "az_count must be 2 or 3."
  }
}

variable "single_nat_gateway" {
  description = "Use one shared NAT Gateway (cost-optimized for dev) instead of one per AZ."
  type        = bool
  default     = true
}

variable "allowed_ingress_cidrs" {
  description = "CIDR blocks allowed to reach the public ALB on ports 80 and 443."
  type        = list(string)
  default     = ["0.0.0.0/0"]
}

variable "enable_ecs_worker" {
  description = "Create security group rules allowing an in-VPC ECS GPU worker to reach ElastiCache."
  type        = bool
  default     = false
}
