#!/usr/bin/env bash
# Replaces the Redis password and the API token everywhere, in the right order:
# cluster secrets, local secret.yaml files, Redis + API restart, worker .env + restart, and
# your personal config. Run from the repo root. Nothing is printed except what changed.
set -euo pipefail
cd "$(dirname "$0")/.."

for f in deploy/k8s/redis/secret.yaml deploy/k8s/api/secret.yaml worker/.env; do
  [[ -f "$f" ]] || { echo "missing $f" >&2; exit 1; }
done
read -r -p "Rotate the Redis password and API token now? Redis restarts briefly. [y/N] " ok
[[ "$ok" == [yY] ]] || exit 0

NEW_REDIS="$(openssl rand -hex 24)"   # hex: safe inside a redis:// URL
NEW_TOKEN="$(openssl rand -hex 32)"

sed -i "s/^  password: .*/  password: $NEW_REDIS/" deploy/k8s/redis/secret.yaml
sed -i "s/^  token: .*/  token: $NEW_TOKEN/"       deploy/k8s/api/secret.yaml
sed -i -E "s#^(REDIS_URL=redis://:)[^@]*@#\1$NEW_REDIS@#" worker/.env

kubectl apply -f deploy/k8s/redis/secret.yaml -f deploy/k8s/api/secret.yaml
kubectl -n gpuq rollout restart statefulset/redis
kubectl -n gpuq rollout status statefulset/redis --timeout=180s
kubectl -n gpuq rollout restart deployment/gpuq-api
kubectl -n gpuq rollout status deployment/gpuq-api --timeout=180s

(cd worker && docker compose up -d --force-recreate)
./scripts/gpuq-login.sh "$(grep -oP '^GPUQ_API=\K.*' "${GPUQ_CONFIG:-$HOME/.config/gpuq/config}" 2>/dev/null || echo http://localhost:8080)"
echo "Done. Old secrets no longer work. The new ones are in the files above, never printed."
