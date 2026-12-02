output "api_token_secret_arn" {
  value = aws_secretsmanager_secret.api_token.arn
}

output "redis_url_secret_arn" {
  value = aws_secretsmanager_secret.redis_url.arn
}

output "api_token" {
  sensitive = true
  value     = random_password.api_token.result
}
