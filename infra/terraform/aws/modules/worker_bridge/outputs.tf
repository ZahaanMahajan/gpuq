output "instance_id" {
  value = aws_instance.bridge.id
}

output "bridge_mode" {
  value = var.bridge_mode
}

output "ssm_port_forward_command" {
  description = "Run on your RTX 4070 Ti workstation when bridge_mode = 'ssm' to forward ElastiCache locally."
  value       = "aws ssm start-session --target ${aws_instance.bridge.id} --document-name AWS-StartPortForwardingSessionToRemoteHost --parameters '{\"host\":[\"${var.redis_endpoint}\"],\"portNumber\":[\"6379\"],\"localPortNumber\":[\"6379\"]}'"
}
