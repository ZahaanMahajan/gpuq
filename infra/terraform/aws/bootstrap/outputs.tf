output "state_bucket_name" {
  description = "S3 bucket name for environment backend.hcl configs."
  value       = aws_s3_bucket.tfstate.id
}

output "state_bucket_arn" {
  description = "ARN of the Terraform remote state S3 bucket."
  value       = aws_s3_bucket.tfstate.arn
}

output "aws_region" {
  description = "Region of the Terraform remote state bucket."
  value       = var.aws_region
}

output "backend_hcl_example" {
  description = "Copy into environments/<env>/backend.hcl before running terraform init."
  value       = <<-EOT
    bucket       = "${aws_s3_bucket.tfstate.id}"
    region       = "${var.aws_region}"
    encrypt      = true
    use_lockfile = true
  EOT
}
