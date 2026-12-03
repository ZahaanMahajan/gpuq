data "aws_region" "current" {}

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

    curl -fsSL https://pkgs.tailscale.com/stable/amazon-linux/2023/tailscale.repo \
      -o /etc/yum.repos.d/tailscale.repo
    dnf install -y tailscale

    cat <<'SYSCTL' > /etc/sysctl.d/99-tailscale.conf
    net.ipv4.ip_forward = 1
    net.ipv6.conf.all.forwarding = 1
    SYSCTL
    sysctl -p /etc/sysctl.d/99-tailscale.conf

    cat <<'GRO' > /usr/local/bin/tailscale-ethtool.sh
    #!/bin/bash
    if ! command -v ethtool >/dev/null 2>&1; then
      exit 0
    fi
    NETDEVS=$( (ip -4 -o route get 8.8.8.8; ip -6 -o route get 2001:4860:4860::8888) 2>/dev/null | awk '{for (i = 1; i < NF; i++) if ($i == "dev") print $(i + 1)}' | sort -u )
    for NETDEV in $NETDEVS; do
      ethtool -K "$NETDEV" rx-udp-gro-forwarding on rx-gro-list off || true
    done
    GRO
    chmod +x /usr/local/bin/tailscale-ethtool.sh

    cat <<'UNIT' > /etc/systemd/system/tailscale-ethtool.service
    [Unit]
    Description=Enable UDP GRO forwarding for Tailscale subnet router
    After=network-online.target
    Wants=network-online.target

    [Service]
    Type=oneshot
    ExecStart=/usr/local/bin/tailscale-ethtool.sh
    RemainAfterExit=yes

    [Install]
    WantedBy=multi-user.target
    UNIT
    systemctl daemon-reload
    systemctl enable --now tailscale-ethtool.service

    systemctl enable --now tailscaled
    AUTH_KEY="$(aws ssm get-parameter \
      --region "${data.aws_region.current.region}" \
      --name "${var.tailscale_auth_key_ssm_param}" \
      --with-decryption \
      --query Parameter.Value \
      --output text)"
    tailscale up \
      --authkey="$AUTH_KEY" \
      --advertise-routes="${var.vpc_cidr}" \
      --accept-dns=false \
      --hostname="${var.name_prefix}-bridge"
    unset AUTH_KEY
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

  user_data_base64            = var.bridge_mode == "tailscale" ? base64encode(local.tailscale_user_data) : null
  user_data_replace_on_change = true

  lifecycle {
    precondition {
      condition     = var.bridge_mode != "tailscale" || trimspace(var.tailscale_auth_key_ssm_param) != ""
      error_message = "tailscale_auth_key_ssm_param must be set when bridge_mode = 'tailscale'."
    }
  }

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
