#!/usr/bin/env bash
# Save the API address and bearer token to ~/.config/gpuq/config (chmod 600).
# Valid HTTPS URLs verify certificates by default; pass --insecure only for self-signed setups.
#   ./scripts/gpuq-login.sh                          # port-forward (http://localhost:8080)
#   ./scripts/gpuq-login.sh https://gpuq.zahaan.online
#   ./scripts/gpuq-login.sh https://gpuq.zahaan.online --insecure
set -euo pipefail

API=""
INSECURE=0
for arg in "$@"; do
  case "$arg" in
    --insecure|-k) INSECURE=1 ;;
    -h|--help)
      sed -n '2,6p' "$0"
      exit 0
      ;;
    *) API="$arg" ;;
  esac
done
API="${API:-https://gpuq.zahaan.online}"
API="${API%/}"

TOKEN="$(kubectl -n gpuq get secret gpuq-api -o jsonpath='{.data.token}' | base64 -d)"
[[ -n "$TOKEN" ]] || { echo "could not read the token from the gpuq-api secret" >&2; exit 1; }

if [[ "$API" == https://* && "$INSECURE" -eq 0 ]]; then
  if ! curl -sf -m 4 "$API/healthz" >/dev/null 2>&1; then
    echo "warning: HTTPS verification check to $API/healthz failed." >&2
    echo "         Ensure cert-manager TLS is ready, or re-run with --insecure if self-signed." >&2
  fi
fi

CONF="${GPUQ_CONFIG:-$HOME/.config/gpuq/config}"
mkdir -p "$(dirname "$CONF")"
umask 077
{
  echo "GPUQ_API=$API"
  echo "GPUQ_TOKEN=$TOKEN"
  if [[ "$INSECURE" -eq 1 ]]; then
    echo "GPUQ_CURL_OPTS=-k"
  fi
} > "$CONF"
chmod 600 "$CONF"
echo "saved $CONF (API: $API, insecure=$INSECURE)"
