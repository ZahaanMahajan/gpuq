locals {
  is_arm64 = can(regex("^(t4g|c6g|c7g|c8g|m6g|m7g|r6g|r7g|a1)\\.", var.instance_type))
  ami_param_name = (
    local.is_arm64
    ? "/aws/service/ami-amazon-linux-latest/al2023-ami-kernel-default-arm64"
    : "/aws/service/ami-amazon-linux-latest/al2023-ami-kernel-default-x86_64"
  )

  tailscale_user_data = <<-EOT
    #!/bin/bash
    set -euo pipefail
    dnf config-manager --add-repo https://pkgs.tailscale.com/stable/amazon-linux/2023/tailscale.repo
    dnf install -y tailscale aws-cli
    echo 'net.ipv4.ip_forward = 1' > /etc/sysctl.d/99-tailscale.conf
    sysctl -p /etc/sysctl.d/99-tailscale.conf
    systemctl enable --now tailscaled
    AUTH_KEY="$(aws ssm get-parameter --name "${var.tailscale_auth_key_ssm_param}" --with-decryption --query Parameter.Value --output text)"
    tailscale up --authkey="$AUTH_KEY" --advertise-routes="${var.vpc_cidr}" --hostname="${var.name_prefix}-bridge"
  EOT
}

data "aws_ssm_parameter" "al2023" {
  name = local.ami_param_name
}

resource "aws_instance" "bridge" {
  ami                         = data.aws_ssm_parameter.al2023.value
  instance_type               = var.instance_type
  subnet_id                   = var.subnet_id
  vpc_security_group_ids      = [var.security_group_id]
  iam_instance_profile        = var.instance_profile_name
  associate_public_ip_address = false

  user_data_base64 = var.bridge_mode == "tailscale" ? base64encode(local.tailscale_user_data) : null

  metadata_options {
    http_endpoint = "enabled"
    http_tokens   = "required" # Enforce IMDSv2
  }

  root_block_device {
    volume_type = "gp3"
    volume_size = 8
    encrypted   = true
  }

  tags = { Name = "${var.name_prefix}-worker-bridge" }
}
