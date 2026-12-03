variable "name_prefix" {
  description = "Naming prefix for the worker bridge instance."
  type        = string
}

variable "subnet_id" {
  description = "Private subnet ID where the bridge instance runs."
  type        = string
}

variable "security_group_id" {
  description = "Security group ID allowing outbound traffic to ElastiCache and HTTPS."
  type        = string
}

variable "instance_profile_name" {
  description = "IAM instance profile with AmazonSSMManagedInstanceCore."
  type        = string
}

variable "instance_type" {
  description = "EC2 instance type for the ElastiCache private bridge (t3.micro is universally Free-Tier eligible; t4g.micro/t4g.nano also work)."
  type        = string
  default     = "t3.micro"
}

variable "bridge_mode" {
  description = "How local RTX 4070 Ti reaches private ElastiCache: 'ssm' (port-forward) or 'tailscale' (subnet router)."
  type        = string
  default     = "ssm"

  validation {
    condition     = contains(["ssm", "tailscale"], var.bridge_mode)
    error_message = "bridge_mode must be 'ssm' or 'tailscale'."
  }
}

variable "vpc_cidr" {
  description = "VPC CIDR advertised when bridge_mode = 'tailscale'."
  type        = string
  default     = "10.20.0.0/16"
}

variable "tailscale_auth_key_ssm_param" {
  description = "SSM Parameter Store name holding Tailscale auth key (used only when bridge_mode = 'tailscale')."
  type        = string
  default     = ""
}

variable "redis_endpoint" {
  description = "ElastiCache primary endpoint used in output helper command."
  type        = string
}
