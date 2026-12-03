output "api_url" {
  value = module.alb.api_url
}

output "alb_dns_name" {
  value = module.alb.alb_dns_name
}

output "acm_validation_options" {
  value = module.alb.acm_validation_options
}

output "ecr_api_repository_url" {
  value = module.ecr.api_repository_url
}

output "ecr_worker_repository_url" {
  value = module.ecr.worker_repository_url
}

output "data_bucket_id" {
  value = module.storage.bucket_id
}

output "redis_endpoint" {
  value = module.redis.primary_endpoint_address
}

output "api_token_secret_arn" {
  value = module.secrets.api_token_secret_arn
}

output "redis_url_secret_arn" {
  value = module.secrets.redis_url_secret_arn
}

output "local_worker_iam_user_name" {
  value = module.iam.local_worker_iam_user_name
}

output "ssm_port_forward_command" {
  value = var.enable_worker_bridge ? module.worker_bridge[0].ssm_port_forward_command : null
}

output "tailscale_bridge" {
  description = "Tailscale subnet router and Split DNS settings when bridge_mode = 'tailscale'."
  value = var.enable_worker_bridge && var.bridge_mode == "tailscale" ? {
    hostname         = module.worker_bridge[0].tailscale_bridge_hostname
    advertised_route = module.worker_bridge[0].tailscale_advertised_route
    vpc_dns_server   = module.worker_bridge[0].vpc_dns_server
    split_dns_domain = "cache.amazonaws.com"
  } : null
}
