output "alb_dns_name" {
  value = aws_lb.api.dns_name
}

output "alb_zone_id" {
  value = aws_lb.api.zone_id
}

output "target_group_arn" {
  value = aws_lb_target_group.api.arn
}

output "https_listener_arn" {
  value = aws_lb_listener.https.arn
}

output "certificate_arn" {
  value = local.cert_arn
}

output "acm_validation_options" {
  description = "DNS CNAME records required if managing DNS outside Route53 (e.g. Cloudflare)."
  value       = local.create_cert ? aws_acm_certificate.this[0].domain_validation_options : []
}

output "api_url" {
  value = var.domain_name != "" ? "https://${var.domain_name}" : "https://${aws_lb.api.dns_name}"
}
