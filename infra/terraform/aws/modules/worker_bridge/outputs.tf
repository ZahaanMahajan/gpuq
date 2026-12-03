output "instance_id" {
  value = aws_instance.bridge.id
}

output "bridge_mode" {
  value = var.bridge_mode
}

output "ssm_port_forward_command" {
  description = "Run on your RTX 4070 Ti workstation when bridge_mode = 'ssm' to forward ElastiCache locally."
  value       = var.bridge_mode == "ssm" ? "aws ssm start-session --target ${aws_instance.bridge.id} --document-name AWS-StartPortForwardingSessionToRemoteHost --parameters '{\"host\":[\"${var.redis_endpoint}\"],\"portNumber\":[\"6379\"],\"localPortNumber\":[\"6379\"]}'" : null
}

output "tailscale_bridge_hostname" {
  description = "Tailscale node hostname when bridge_mode = 'tailscale'."
  value       = var.bridge_mode == "tailscale" ? "${var.name_prefix}-bridge" : null
}

output "tailscale_advertised_route" {
  description = "VPC CIDR advertised by the Tailscale subnet router."
  value       = var.bridge_mode == "tailscale" ? var.vpc_cidr : null
}

output "vpc_dns_server" {
  description = "AWS Route 53 VPC Resolver IP (use as Tailscale Split DNS nameserver for cache.amazonaws.com)."
  value       = cidrhost(var.vpc_cidr, 2)
}
