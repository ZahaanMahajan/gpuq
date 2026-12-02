output "service_name" {
  value = aws_ecs_service.worker.name
}

output "asg_name" {
  value = aws_autoscaling_group.gpu.name
}

output "capacity_provider_name" {
  value = aws_ecs_capacity_provider.gpu.name
}
