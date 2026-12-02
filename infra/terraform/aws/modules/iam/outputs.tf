output "api_execution_role_arn" {
  value = aws_iam_role.api_execution.arn
}

output "api_task_role_arn" {
  value = aws_iam_role.api_task.arn
}

output "bridge_instance_profile_name" {
  value = aws_iam_instance_profile.bridge.name
}

output "local_worker_iam_user_name" {
  value = var.create_local_worker_iam_user ? aws_iam_user.local_worker[0].name : null
}

output "local_worker_access_key_id" {
  value = var.create_local_worker_iam_user && var.create_local_worker_access_key ? aws_iam_access_key.local_worker[0].id : null
}

output "local_worker_secret_access_key" {
  sensitive = true
  value     = var.create_local_worker_iam_user && var.create_local_worker_access_key ? aws_iam_access_key.local_worker[0].secret : null
}

output "worker_execution_role_arn" {
  value = var.enable_aws_gpu_worker ? aws_iam_role.worker_execution[0].arn : null
}

output "worker_task_role_arn" {
  value = var.enable_aws_gpu_worker ? aws_iam_role.worker_task[0].arn : null
}

output "ecs_gpu_instance_profile_arn" {
  value = var.enable_aws_gpu_worker ? aws_iam_instance_profile.ecs_gpu_instance[0].arn : null
}
