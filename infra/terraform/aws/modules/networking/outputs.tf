output "vpc_id" {
  value = aws_vpc.main.id
}

output "vpc_cidr" {
  value = aws_vpc.main.cidr_block
}

output "public_subnet_ids" {
  value = aws_subnet.public[*].id
}

output "private_subnet_ids" {
  value = aws_subnet.private[*].id
}

output "alb_sg_id" {
  value = aws_security_group.alb.id
}

output "api_sg_id" {
  value = aws_security_group.api.id
}

output "bridge_sg_id" {
  value = aws_security_group.bridge.id
}

output "redis_sg_id" {
  value = aws_security_group.redis.id
}

output "ecs_worker_sg_id" {
  value = var.enable_ecs_worker ? aws_security_group.ecs_worker[0].id : null
}

output "s3_endpoint_id" {
  value = aws_vpc_endpoint.s3.id
}
