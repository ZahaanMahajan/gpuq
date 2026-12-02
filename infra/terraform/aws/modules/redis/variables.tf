variable "name_prefix" {
  description = "Naming prefix for ElastiCache resources (e.g. gpuq-dev)."
  type        = string
}

variable "subnet_ids" {
  description = "Private subnet IDs for the ElastiCache subnet group."
  type        = list(string)
}

variable "security_group_ids" {
  description = "Security group IDs attached to ElastiCache."
  type        = list(string)
}

variable "engine" {
  description = "ElastiCache engine (redis or valkey)."
  type        = string
  default     = "redis"
}

variable "engine_version" {
  description = "ElastiCache engine version."
  type        = string
  default     = "7.1"
}

variable "node_type" {
  description = "ElastiCache node type."
  type        = string
  default     = "cache.t4g.micro"
}

variable "num_cache_clusters" {
  description = "Number of cache nodes (1 for dev, >= 2 for prod failover)."
  type        = number
  default     = 1
}

variable "automatic_failover_enabled" {
  description = "Enable automatic failover and Multi-AZ (requires num_cache_clusters >= 2)."
  type        = bool
  default     = false
}

variable "snapshot_retention_limit" {
  description = "Number of days to retain automated snapshots (0 disables)."
  type        = number
  default     = 0
}
