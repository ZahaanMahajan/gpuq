#!/usr/bin/env bash
# Generate a private (chmod 600) worker/.env.aws from Terraform outputs, Secrets Manager, and
# the least-privilege IAM user for hybrid RTX 4070 Ti execution against AWS (Tailscale + S3).
# Never echoes secrets (REDIS_URL, AWS_SECRET_ACCESS_KEY, HF_TOKEN) to stdout or shell history.
#
# Usage:
#   ./scripts/aws-worker-setup.sh [dev|prod] [--rotate-key] [--up]
#   ./scripts/aws-worker-setup.sh --env dev --out worker/.env.aws
set -euo pipefail

cd "$(dirname "$0")/.."

ENV_NAME="dev"
OUT_FILE="worker/.env.aws"
ROTATE_KEY=0
START_WORKER=0

while [[ $# -gt 0 ]]; do
  case "$1" in
    dev|prod)
      ENV_NAME="$1"
      shift
      ;;
    --env)
      ENV_NAME="${2:?missing value for --env}"
      shift 2
      ;;
    --out)
      OUT_FILE="${2:?missing value for --out}"
      shift 2
      ;;
    --rotate-key)
      ROTATE_KEY=1
      shift
      ;;
    --up)
      START_WORKER=1
      shift
      ;;
    -h|--help)
      sed -n '2,8p' "$0"
      exit 0
      ;;
    *)
      echo "unknown argument: $1" >&2
      sed -n '2,8p' "$0" >&2
      exit 1
      ;;
  esac
done

for cmd in aws terraform python3; do
  command -v "$cmd" >/dev/null 2>&1 || { echo "missing required command: $cmd" >&2; exit 1; }
done

TF_DIR="infra/terraform/aws/environments/$ENV_NAME"
[[ -d "$TF_DIR" ]] || { echo "Terraform environment not found: $TF_DIR" >&2; exit 1; }

# Safe KEY=VALUE reader (data only; never executes files as shell).
read_env_key() {
  local file="$1" key="$2"
  [[ -f "$file" ]] || return 0
  python3 - "$file" "$key" <<'PY'
import sys
path, target = sys.argv[1], sys.argv[2]
with open(path, encoding="utf-8") as f:
    for raw in f:
        line = raw.strip()
        if not line or line.startswith("#") or "=" not in line:
            continue
        k, v = line.split("=", 1)
        if k.strip() != target:
            continue
        val = v.strip()
        if len(val) >= 2 and val[0] == val[-1] and val[0] in ("'", '"'):
            val = val[1:-1]
        print(val)
        break
PY
}

resolve_region() {
  if [[ -n "${AWS_REGION:-}" ]]; then
    printf '%s\n' "$AWS_REGION"
    return
  fi
  if [[ -f "$TF_DIR/terraform.tfvars" ]]; then
    local from_tfvars
    from_tfvars="$(python3 - "$TF_DIR/terraform.tfvars" <<'PY'
import re, sys
with open(sys.argv[1], encoding="utf-8") as f:
    text = f.read()
m = re.search(r'(?m)^\s*aws_region\s*=\s*"([^"]+)"', text)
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

REGION="$(resolve_region)"
echo "==> Reading Terraform outputs from $TF_DIR ($REGION)"
BUCKET="$(terraform -chdir="$TF_DIR" output -raw data_bucket_id)"
REDIS_SECRET_ARN="$(terraform -chdir="$TF_DIR" output -raw redis_url_secret_arn)"
IAM_USER="$(terraform -chdir="$TF_DIR" output -raw local_worker_iam_user_name)"

[[ -n "$BUCKET" && -n "$REDIS_SECRET_ARN" && -n "$IAM_USER" ]] || {
  echo "missing expected Terraform outputs in $TF_DIR (has 'terraform apply' completed?)" >&2
  exit 1
}

echo "==> Fetching REDIS_URL from Secrets Manager"
REDIS_URL="$(aws secretsmanager get-secret-value \
  --region "$REGION" \
  --secret-id "$REDIS_SECRET_ARN" \
  --query SecretString \
  --output text)"
[[ -n "$REDIS_URL" ]] || { echo "empty REDIS_URL returned from Secrets Manager" >&2; exit 1; }

EXISTING_KEY_ID="$(read_env_key "$OUT_FILE" "AWS_ACCESS_KEY_ID")"
EXISTING_SECRET_KEY="$(read_env_key "$OUT_FILE" "AWS_SECRET_ACCESS_KEY")"

KEYS_JSON="$(aws iam list-access-keys --user-name "$IAM_USER" --output json)"
KEY_STATUS="$(python3 - "$KEYS_JSON" "$EXISTING_KEY_ID" <<'PY'
import json, sys
keys = json.loads(sys.argv[1]).get("AccessKeyMetadata", [])
wanted = sys.argv[2]
match = next((k for k in keys if k["AccessKeyId"] == wanted), None)
print(match["Status"] if match else "")
PY
)"

ACCESS_KEY_ID=""
SECRET_ACCESS_KEY=""

if [[ "$ROTATE_KEY" -eq 0 && -n "$EXISTING_KEY_ID" && -n "$EXISTING_SECRET_KEY" && "$KEY_STATUS" == "Active" ]]; then
  echo "==> Reusing active scoped IAM access key ($EXISTING_KEY_ID)"
  ACCESS_KEY_ID="$EXISTING_KEY_ID"
  SECRET_ACCESS_KEY="$EXISTING_SECRET_KEY"
else
  KEY_COUNT="$(python3 -c 'import json, sys; print(len(json.loads(sys.argv[1]).get("AccessKeyMetadata", [])))' "$KEYS_JSON")"
  if [[ "$KEY_COUNT" -ge 2 ]]; then
    if [[ "$ROTATE_KEY" -eq 1 ]]; then
      OLD_KEY_ID="$(python3 - "$KEYS_JSON" <<'PY'
import json, sys
keys = json.loads(sys.argv[1]).get("AccessKeyMetadata", [])
inactive = [k for k in keys if k["Status"] != "Active"]
victim = inactive[0] if inactive else sorted(keys, key=lambda k: k["CreateDate"])[0]
print(victim["AccessKeyId"])
PY
)"
      echo "==> Rotating IAM access key: deleting $OLD_KEY_ID on $IAM_USER"
      aws iam delete-access-key --user-name "$IAM_USER" --access-key-id "$OLD_KEY_ID"
    elif [[ -t 0 ]]; then
      echo "IAM user $IAM_USER already has 2 access keys (AWS maximum):"
      python3 - "$KEYS_JSON" <<'PY'
import json, sys
for k in json.loads(sys.argv[1]).get("AccessKeyMetadata", []):
    print(f"  - {k['AccessKeyId']} ({k['Status']}, created {k['CreateDate']})")
PY
      read -r -p "Enter existing key [e] or delete oldest & create a new key [r]? [e/r]: " CHOICE
      case "${CHOICE,,}" in
        e)
          read -r -p "AWS_ACCESS_KEY_ID: " ACCESS_KEY_ID
          read -r -s -p "AWS_SECRET_ACCESS_KEY: " SECRET_ACCESS_KEY
          echo ""
          ;;
        r)
          OLD_KEY_ID="$(python3 - "$KEYS_JSON" <<'PY'
import json, sys
keys = json.loads(sys.argv[1]).get("AccessKeyMetadata", [])
inactive = [k for k in keys if k["Status"] != "Active"]
victim = inactive[0] if inactive else sorted(keys, key=lambda k: k["CreateDate"])[0]
print(victim["AccessKeyId"])
PY
)"
          echo "==> Deleting oldest IAM key $OLD_KEY_ID on $IAM_USER"
          aws iam delete-access-key --user-name "$IAM_USER" --access-key-id "$OLD_KEY_ID"
          ;;
        *)
          echo "aborted." >&2
          exit 1
          ;;
      esac
    else
      echo "IAM user $IAM_USER already has 2 access keys; re-run with --rotate-key or run interactively." >&2
      exit 1
    fi
  fi

  if [[ -z "$ACCESS_KEY_ID" || -z "$SECRET_ACCESS_KEY" ]]; then
    echo "==> Creating scoped IAM access key for $IAM_USER"
    NEW_KEY_JSON="$(aws iam create-access-key --user-name "$IAM_USER" --output json)"
    ACCESS_KEY_ID="$(python3 -c 'import json, sys; print(json.loads(sys.argv[1])["AccessKey"]["AccessKeyId"])' "$NEW_KEY_JSON")"
    SECRET_ACCESS_KEY="$(python3 -c 'import json, sys; print(json.loads(sys.argv[1])["AccessKey"]["SecretAccessKey"])' "$NEW_KEY_JSON")"
  fi
fi

# Preserve non-secret tuning and HF_TOKEN from existing .env.aws first, else homelab worker/.env.
pick_pref() {
  local key="$1" fallback="$2" v=""
  v="$(read_env_key "$OUT_FILE" "$key")"
  [[ -n "$v" ]] || v="$(read_env_key "worker/.env" "$key")"
  printf '%s\n' "${v:-$fallback}"
}

WORKER_NAME="$(pick_pref "WORKER_NAME" "$(hostname -s)")"
JOB_TYPES="$(pick_pref "JOB_TYPES" "transcribe,image,tts,music")"
IDLE_UNLOAD_S="$(pick_pref "IDLE_UNLOAD_S" "600")"
LOG_LEVEL="$(pick_pref "LOG_LEVEL" "INFO")"
HF_TOKEN_VAL="$(pick_pref "HF_TOKEN" "")"

mkdir -p "$(dirname "$OUT_FILE")"
umask 077
TMP_FILE="$(mktemp "$(dirname "$OUT_FILE")/.env.aws.tmp.XXXXXX")"
trap 'rm -f "$TMP_FILE"' EXIT

{
  printf '# Generated by scripts/aws-worker-setup.sh (%s) — do not commit\n' "$ENV_NAME"
  printf 'REDIS_URL=%s\n' "$REDIS_URL"
  printf 'STORAGE_URL=s3://%s\n' "$BUCKET"
  printf 'AWS_REGION=%s\n' "$REGION"
  printf 'AWS_ACCESS_KEY_ID=%s\n' "$ACCESS_KEY_ID"
  printf 'AWS_SECRET_ACCESS_KEY=%s\n' "$SECRET_ACCESS_KEY"
  printf 'WORKER_NAME=%s\n' "$WORKER_NAME"
  printf 'JOB_TYPES=%s\n' "$JOB_TYPES"
  printf 'IDLE_UNLOAD_S=%s\n' "$IDLE_UNLOAD_S"
  printf 'LOG_LEVEL=%s\n' "$LOG_LEVEL"
  if [[ -n "$HF_TOKEN_VAL" ]]; then
    printf 'HF_TOKEN=%s\n' "$HF_TOKEN_VAL"
  fi
} > "$TMP_FILE"
chmod 600 "$TMP_FILE"
mv -f "$TMP_FILE" "$OUT_FILE"
trap - EXIT

echo "==> Wrote $OUT_FILE (chmod 600, IAM key: $ACCESS_KEY_ID, bucket: s3://$BUCKET)"

# Non-fatal Tailscale Split DNS + ElastiCache reachability check (never prints REDIS_URL).
read -r REDIS_HOST REDIS_PORT < <(python3 - "$REDIS_URL" <<'PY'
import sys
from urllib.parse import urlparse
u = urlparse(sys.argv[1])
print(u.hostname or "", u.port or 6379)
PY
)
if [[ -n "$REDIS_HOST" ]]; then
  RESOLVED_IP="$(getent ahostsv4 "$REDIS_HOST" 2>/dev/null | awk 'NR==1 {print $1}' || true)"
  if [[ -n "$RESOLVED_IP" ]]; then
    if timeout 3 bash -c "exec 3<>/dev/tcp/$RESOLVED_IP/$REDIS_PORT" 2>/dev/null; then
      echo "✓ Tailscale Split DNS + ElastiCache reachable ($REDIS_HOST -> $RESOLVED_IP:$REDIS_PORT)"
    else
      echo "warning: $REDIS_HOST resolved to $RESOLVED_IP, but TCP:$REDIS_PORT did not answer (is subnet route approved in Tailscale?)" >&2
    fi
  else
    echo "warning: could not resolve $REDIS_HOST (ensure Tailscale is running with --accept-routes and Split DNS cache.amazonaws.com -> VPC DNS)" >&2
  fi
fi

if [[ "$START_WORKER" -eq 1 ]]; then
  echo "==> Building and starting AWS GPU worker via Docker Compose"
  docker compose -f worker/docker-compose.aws.yml up -d --build --force-recreate
else
  echo "Next: make aws-worker-up   (or: docker compose -f worker/docker-compose.aws.yml up -d --build --force-recreate)"
fi
