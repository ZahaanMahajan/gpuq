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
