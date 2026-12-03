#!/usr/bin/env bash
# Save the API address and bearer token to ~/.config/gpuq/config.toml (chmod 600),
# preserving existing TUI settings (such as `theme`, `results_dir`, `poll_interval_ms`).
#
# Homelab (kubectl):
#   ./scripts/gpuq-login.sh                          # https://gpuq.zahaan.online
#   ./scripts/gpuq-login.sh http://localhost:8080     # local kubectl port-forward
#   ./scripts/gpuq-login.sh https://gpuq.zahaan.online --insecure
#
# AWS (Terraform + Secrets Manager):
#   ./scripts/gpuq-login.sh --aws                    # dev environment (default)
#   ./scripts/gpuq-login.sh --aws prod
#
# Any custom endpoint (prompts silently if --token omitted):
#   ./scripts/gpuq-login.sh --api https://api.example.com [--token TOKEN] [--no-port-forward]
set -euo pipefail

cd "$(dirname "$0")/.."

MODE="k8s"
AWS_ENV="dev"
API=""
TOKEN=""
INSECURE=0
NO_PORT_FORWARD=""

while [[ $# -gt 0 ]]; do
  case "$1" in
    --aws)
      MODE="aws"
      if [[ $# -ge 2 && "$2" != -* ]]; then
        AWS_ENV="$2"
        shift 2
      else
        shift
      fi
      ;;
    --api)
      MODE="custom"
      API="${2:?missing value for --api}"
      shift 2
      ;;
    --token)
      TOKEN="${2:?missing value for --token}"
      shift 2
      ;;
    --insecure|-k)
      INSECURE=1
      shift
      ;;
    --no-port-forward)
      NO_PORT_FORWARD=1
      shift
      ;;
    --port-forward)
      NO_PORT_FORWARD=0
      shift
      ;;
    -h|--help)
      sed -n '2,15p' "$0"
      exit 0
      ;;
    -*)
      echo "unknown option: $1" >&2
      exit 1
      ;;
    *)
      API="$1"
      shift
      ;;
  esac
done

command -v python3 >/dev/null 2>&1 || { echo "missing required command: python3" >&2; exit 1; }

resolve_aws_region() {
  local tf_dir="$1"
  if [[ -n "${AWS_REGION:-}" ]]; then
    printf '%s\n' "$AWS_REGION"
    return
  fi
  if [[ -f "$tf_dir/terraform.tfvars" ]]; then
    local from_tfvars
    from_tfvars="$(python3 - "$tf_dir/terraform.tfvars" <<'PY'
import re, sys
with open(sys.argv[1], encoding="utf-8") as f:
    m = re.search(r'(?m)^\s*aws_region\s*=\s*"([^"]+)"', f.read())
if m:
    print(m.group(1))
PY
)"
    if [[ -n "$from_tfvars" ]]; then
      printf '%s\n' "$from_tfvars"
      return
    fi
  fi
  local from_cli
  from_cli="$(aws configure get region 2>/dev/null || true)"
  printf '%s\n' "${from_cli:-ap-south-1}"
}

case "$MODE" in
  aws)
    for cmd in aws terraform; do
      command -v "$cmd" >/dev/null 2>&1 || { echo "missing required command: $cmd" >&2; exit 1; }
    done
    TF_DIR="infra/terraform/aws/environments/$AWS_ENV"
    [[ -d "$TF_DIR" ]] || { echo "Terraform environment not found: $TF_DIR" >&2; exit 1; }
    REGION="$(resolve_aws_region "$TF_DIR")"
    API="$(terraform -chdir="$TF_DIR" output -raw api_url)"
    SECRET_ARN="$(terraform -chdir="$TF_DIR" output -raw api_token_secret_arn)"
    [[ -n "$API" && -n "$SECRET_ARN" ]] || {
      echo "missing api_url or api_token_secret_arn outputs in $TF_DIR" >&2
      exit 1
    }
    TOKEN="$(aws secretsmanager get-secret-value \
      --region "$REGION" \
      --secret-id "$SECRET_ARN" \
      --query SecretString \
      --output text)"
    [[ -n "$TOKEN" ]] || { echo "could not read API_TOKEN from Secrets Manager ($SECRET_ARN)" >&2; exit 1; }
    [[ -n "$NO_PORT_FORWARD" ]] || NO_PORT_FORWARD=1
    ;;
  k8s)
    command -v kubectl >/dev/null 2>&1 || { echo "missing required command: kubectl" >&2; exit 1; }
    API="${API:-https://gpuq.zahaan.online}"
    TOKEN="$(kubectl -n gpuq get secret gpuq-api -o jsonpath='{.data.token}' | base64 -d)"
    [[ -n "$TOKEN" ]] || { echo "could not read the token from the gpuq-api secret" >&2; exit 1; }
    [[ -n "$NO_PORT_FORWARD" ]] || NO_PORT_FORWARD=0
    ;;
  custom)
    [[ -n "$API" ]] || { echo "missing --api URL" >&2; exit 1; }
    if [[ -z "$TOKEN" ]]; then
      if [[ -t 0 ]]; then
        read -r -s -p "Bearer token for $API: " TOKEN
        echo ""
      else
        echo "missing --token for non-interactive custom login" >&2
        exit 1
      fi
    fi
    [[ -n "$TOKEN" ]] || { echo "empty API token" >&2; exit 1; }
    if [[ -z "$NO_PORT_FORWARD" ]]; then
      if [[ "$API" =~ ^http://(localhost|127\.0\.0\.1):[0-9]+/?$ ]]; then
        NO_PORT_FORWARD=0
      else
        NO_PORT_FORWARD=1
      fi
    fi
    ;;
esac

API="${API%/}"

if [[ "$API" == https://* && "$INSECURE" -eq 0 ]]; then
  if ! curl -sf -m 4 "$API/healthz" >/dev/null 2>&1; then
    echo "warning: HTTPS verification check to $API/healthz failed." >&2
    echo "         Ensure TLS/endpoint is reachable, or re-run with --insecure if self-signed." >&2
  fi
fi

CONF="${GPUQ_CONFIG:-$HOME/.config/gpuq/config.toml}"
mkdir -p "$(dirname "$CONF")"
umask 077
TMP_CONF="$(mktemp "$(dirname "$CONF")/.config.tmp.XXXXXX")"
trap 'rm -f "$TMP_CONF"' EXIT

if [[ "$CONF" == *.toml ]]; then
  python3 - "$CONF" "$TMP_CONF" "$API" "$TOKEN" "$INSECURE" "$NO_PORT_FORWARD" <<'PY'
import os
import sys

src_path, dst_path, api_url, api_token, insecure, no_pf = sys.argv[1:7]

def toml_str(val: str) -> str:
    escaped = val.replace("\\", "\\\\").replace('"', '\\"')
    return f'"{escaped}"'

updates = {
    "api_url": toml_str(api_url),
    "api_token": toml_str(api_token),
    "insecure_tls": "true" if insecure == "1" else "false",
    "no_port_forward": "true" if no_pf == "1" else "false",
}
aliases = {"api": "api_url", "token": "api_token"}

existing_lines = []
if os.path.exists(src_path):
    with open(src_path, encoding="utf-8") as f:
        existing_lines = f.read().splitlines()

out = []
written = set()
in_top_level = True

for line in existing_lines:
    stripped = line.strip()
    if in_top_level and stripped.startswith("["):
        for k, v in updates.items():
            if k not in written:
                out.append(f"{k} = {v}")
                written.add(k)
        in_top_level = False
    elif in_top_level and stripped and not stripped.startswith("#") and "=" in stripped:
        raw_key = stripped.split("=", 1)[0].strip()
        canonical = aliases.get(raw_key, raw_key)
        if canonical in updates:
            if canonical not in written:
                out.append(f"{canonical} = {updates[canonical]}")
                written.add(canonical)
            continue
    out.append(line)

for k, v in updates.items():
    if k not in written:
        out.append(f"{k} = {v}")

with open(dst_path, "w", encoding="utf-8") as f:
    f.write("\n".join(out) + "\n")
PY
else
  {
    printf 'GPUQ_API=%s\n' "$API"
    printf 'GPUQ_TOKEN=%s\n' "$TOKEN"
    if [[ "$INSECURE" -eq 1 ]]; then
      printf 'GPUQ_CURL_OPTS=-k\n'
    fi
    if [[ "$NO_PORT_FORWARD" -eq 1 ]]; then
      printf 'GPUQ_NO_PORT_FORWARD=1\n'
    fi
  } > "$TMP_CONF"
fi

chmod 600 "$TMP_CONF"
mv -f "$TMP_CONF" "$CONF"
trap - EXIT

echo "saved $CONF (mode: $MODE, API: $API, insecure=$INSECURE, no_port_forward=$NO_PORT_FORWARD)"
