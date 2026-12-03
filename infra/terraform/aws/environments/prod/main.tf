data "aws_caller_identity" "current" {}

locals {
  name_prefix           = "${var.project_name}-${var.environment}"
  secret_prefix         = "${var.project_name}/${var.environment}"
  api_log_group_name    = "/ecs/${local.name_prefix}-api"
  worker_log_group_name = "/ecs/${local.name_prefix}-worker"
  data_bucket_name      = "${local.name_prefix}-data-${data.aws_caller_identity.current.account_id}-${var.aws_region}"
}

module "networking" {
  source = "../../modules/networking"

  name_prefix           = local.name_prefix
  vpc_cidr              = "10.30.0.0/16"
  az_count              = 2
  single_nat_gateway    = false
  allowed_ingress_cidrs = var.allowed_ingress_cidrs
  enable_ecs_worker     = var.enable_aws_gpu_worker
}

module "storage" {
  source = "../../modules/storage"

  bucket_name        = local.data_bucket_name
  job_retention_days = 7
  force_destroy      = false
}

module "ecr" {
  source = "../../modules/ecr"

  name_prefix           = local.name_prefix
  image_retention_count = 20
  force_delete          = false
}

module "redis" {
  source = "../../modules/redis"

  name_prefix                = local.name_prefix
  subnet_ids                 = module.networking.private_subnet_ids
  security_group_ids         = [module.networking.redis_sg_id]
  node_type                  = "cache.t4g.small"
  num_cache_clusters         = 2
  automatic_failover_enabled = true
  snapshot_retention_limit   = 7
}

module "secrets" {
  source = "../../modules/secrets"

  name_prefix             = local.secret_prefix
  redis_url               = module.redis.redis_url
  recovery_window_in_days = 7
}

module "iam" {
  source = "../../modules/iam"

  name_prefix                    = local.name_prefix
  data_bucket_arn                = module.storage.bucket_arn
  api_ecr_repo_arn               = module.ecr.api_repository_arn
  worker_ecr_repo_arn            = module.ecr.worker_repository_arn
  api_log_group_name             = local.api_log_group_name
  worker_log_group_name          = local.worker_log_group_name
  api_token_secret_arn           = module.secrets.api_token_secret_arn
  redis_url_secret_arn           = module.secrets.redis_url_secret_arn
  create_local_worker_iam_user   = true
  create_local_worker_access_key = var.create_local_worker_access_key
  enable_aws_gpu_worker          = var.enable_aws_gpu_worker
  bridge_mode                    = var.bridge_mode
  tailscale_auth_key_ssm_param   = var.tailscale_auth_key_ssm_param
}

module "alb" {
  source = "../../modules/alb"

  name_prefix                  = local.name_prefix
  vpc_id                       = module.networking.vpc_id
  public_subnet_ids            = module.networking.public_subnet_ids
  alb_sg_id                    = module.networking.alb_sg_id
  domain_name                  = var.domain_name
  route53_zone_id              = var.route53_zone_id
  existing_acm_certificate_arn = var.existing_acm_certificate_arn
  idle_timeout                 = 300
}

module "ecs_api" {
  source = "../../modules/ecs_api"

  name_prefix          = local.name_prefix
  aws_region           = var.aws_region
  private_subnet_ids   = module.networking.private_subnet_ids
  api_sg_id            = module.networking.api_sg_id
  target_group_arn     = module.alb.target_group_arn
  https_listener_arn   = module.alb.https_listener_arn
  execution_role_arn   = module.iam.api_execution_role_arn
  task_role_arn        = module.iam.api_task_role_arn
  log_group_name       = local.api_log_group_name
  api_image            = "${module.ecr.api_repository_url}:${var.api_image_tag}"
  data_bucket_id       = module.storage.bucket_id
  api_token_secret_arn = module.secrets.api_token_secret_arn
  redis_url_secret_arn = module.secrets.redis_url_secret_arn
  desired_count        = 2
  cpu                  = 256
  memory               = 512
  cpu_architecture     = var.api_cpu_architecture
  container_insights   = true
  log_retention_days   = 30
}

module "worker_bridge" {
  count  = var.enable_worker_bridge ? 1 : 0
  source = "../../modules/worker_bridge"

  name_prefix                  = local.name_prefix
  subnet_id                    = module.networking.private_subnet_ids[0]
  security_group_id            = module.networking.bridge_sg_id
  instance_profile_name        = module.iam.bridge_instance_profile_name
  instance_type                = var.bridge_instance_type
  bridge_mode                  = var.bridge_mode
  vpc_cidr                     = module.networking.vpc_cidr
  tailscale_auth_key_ssm_param = var.tailscale_auth_key_ssm_param
  redis_endpoint               = module.redis.primary_endpoint_address
}

module "ecs_worker" {
  count  = var.enable_aws_gpu_worker ? 1 : 0
  source = "../../modules/ecs_worker"

  name_prefix          = local.name_prefix
  aws_region           = var.aws_region
  cluster_id           = module.ecs_api.cluster_id
  cluster_name         = module.ecs_api.cluster_name
  private_subnet_ids   = module.networking.private_subnet_ids
  worker_sg_id         = module.networking.ecs_worker_sg_id
  execution_role_arn   = module.iam.worker_execution_role_arn
  task_role_arn        = module.iam.worker_task_role_arn
  instance_profile_arn = module.iam.ecs_gpu_instance_profile_arn
  log_group_name       = local.worker_log_group_name
  worker_image         = "${module.ecr.worker_repository_url}:${var.worker_image_tag}"
  data_bucket_id       = module.storage.bucket_id
  redis_url_secret_arn = module.secrets.redis_url_secret_arn
  instance_type        = "g5.xlarge"
  use_spot             = false
  min_size             = 0
  max_size             = 1
  desired_count        = 0
  log_retention_days   = 30
}
