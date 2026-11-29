#!/usr/bin/env bash
# One-time setup: reads the API token from the cluster and stores it, with the API address,
# in ~/.config/gpuq/config (readable only by you). Run again after rotating secrets.
#   ./scripts/gpuq-login.sh                          # uses an automatic port-forward (http://localhost:8080)
#   ./scripts/gpuq-login.sh https://gpuq.example.com # uses the ingress instead (adds -k for self-signed TLS)
set -euo pipefail
API="${1:-http://localhost:8080}"
TOKEN="$(kubectl -n gpuq get secret gpuq-api -o jsonpath='{.data.token}' | base64 -d)"
[[ -n "$TOKEN" ]] || { echo "could not read the token from the gpuq-api secret" >&2; exit 1; }

CONF="${GPUQ_CONFIG:-$HOME/.config/gpuq/config}"
mkdir -p "$(dirname "$CONF")"
umask 077
{
  echo "GPUQ_API=$API"
  echo "GPUQ_TOKEN=$TOKEN"
  [[ "$API" == https://* ]] && echo "GPUQ_CURL_OPTS=-k"
} > "$CONF"
chmod 600 "$CONF"
echo "saved $CONF (API: $API)"
