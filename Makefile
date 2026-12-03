# gpuq: everyday commands. Run `make` (or `make help`) to list them.
.DEFAULT_GOAL := help
-include local.mk          # your personal settings (git-ignored); copy local.mk.example

IMAGE_REPO ?= ghcr.io/CHANGE_ME/gpuq-api
AWS_ENV ?= dev
# Every deploy gets a unique tag, so Kubernetes always rolls out the new build (no stale :latest).
TAG := $(shell date +%Y%m%d-%H%M%S)-$(shell git rev-parse --short HEAD 2>/dev/null || echo nogit)
IMAGE := $(IMAGE_REPO):$(TAG)

.PHONY: help doctor login login-aws install-tui test test-worker lint worker-up worker-down worker-logs \
	aws-worker-setup aws-worker-up aws-worker-down aws-worker-logs api-deploy api-logs \
	redis-apply storage-apply traefik-apply monitoring-apply dlq rotate clean-results tui

help: ## Show this list
	@grep -hE '^[a-zA-Z_-]+:.*## ' $(MAKEFILE_LIST) | awk -F':.*## ' '{printf "  %-18s %s\n", $$1, $$2}'

doctor: ## Check every link of the chain and say what to fix
	./scripts/doctor.sh

login: ## Save homelab API address and token to ~/.config/gpuq/config.toml
	./scripts/gpuq-login.sh

login-aws: ## Save AWS API address and token to ~/.config/gpuq/config.toml
	./scripts/gpuq-login.sh --aws $(AWS_ENV)

install-tui: ## Install the `gpuq` TUI binary into ~/.cargo/bin
	cargo install --path crates/tui --locked

tui: ## Launch the Rust terminal UI
	cargo run -p gpuq-tui

rotate: ## Replace the Redis password and API token everywhere
	./scripts/rotate-secrets.sh

test: ## Run all tests (starts a throwaway Redis in Docker for the API tests)
	@docker run --rm -d --name gpuq-test-redis -p 127.0.0.1:16379:6379 redis:7.4-alpine >/dev/null; \
	trap 'docker stop gpuq-test-redis >/dev/null' EXIT; sleep 1; \
	TEST_REDIS_URL=redis://127.0.0.1:16379/0 cargo test --workspace && $(MAKE) --no-print-directory test-worker

test-worker: ## Python worker tests only
	cd worker && python3 -m venv .venv && .venv/bin/pip install -q -e '.[dev]' && .venv/bin/pytest -q

lint: ## Format and lint check (Rust + Python)
	cargo fmt --all --check && cargo clippy --workspace --all-targets -- -D warnings
	cd worker && .venv/bin/ruff check .

worker-up: ## (Re)build and start the GPU worker on this PC
	cd worker && docker compose up -d --build --force-recreate

worker-down: ## Stop the GPU worker
	cd worker && docker compose down

worker-logs: ## Follow the worker's log
	cd worker && docker compose logs -f worker

aws-worker-setup: ## Generate chmod 600 worker/.env.aws from AWS Terraform & Secrets Manager
	./scripts/aws-worker-setup.sh $(AWS_ENV)

aws-worker-up: ## (Re)build and start the GPU worker against AWS (Tailscale + S3)
	cd worker && docker compose -f docker-compose.aws.yml up -d --build --force-recreate

aws-worker-down: ## Stop the AWS-connected GPU worker
	cd worker && docker compose -f docker-compose.aws.yml down

aws-worker-logs: ## Follow the AWS-connected worker's log
	cd worker && docker compose -f docker-compose.aws.yml logs -f --tail 50 worker

api-deploy: ## Build, push and roll out the API (needs IMAGE_REPO in local.mk)
	@test "$(IMAGE_REPO)" != "ghcr.io/CHANGE_ME/gpuq-api" || { echo "set IMAGE_REPO in local.mk (see local.mk.example)"; exit 1; }
	docker build -f crates/api/Dockerfile -t $(IMAGE) .
	docker push $(IMAGE)
	sed "s#ghcr.io/CHANGE_ME/gpuq-api:latest#$(IMAGE)#" deploy/k8s/api/api.yaml | kubectl apply -f deploy/k8s/api/secret.yaml -f -
	kubectl -n gpuq rollout status deployment/gpuq-api

api-logs: ## Follow the API's log
	kubectl -n gpuq logs deploy/gpuq-api -f --tail 50

redis-apply: ## Apply Redis StatefulSet, NetworkPolicy, and Services (needs deploy/k8s/redis/secret.yaml)
	kubectl apply -f deploy/k8s/00-namespace.yaml -f deploy/k8s/redis/secret.yaml -f deploy/k8s/redis/redis.yaml -f deploy/k8s/redis/networkpolicy.yaml

storage-apply: ## Apply NAS storage PV/PVC and nightly cleanup CronJob
	kubectl apply -f deploy/k8s/storage/gpuq-data.yaml -f deploy/k8s/storage/cleanup-cronjob.yaml

traefik-apply: ## Apply Traefik ServersTransport and Middleware for unbuffered SSE & 2 GiB uploads
	kubectl apply -f deploy/k8s/api/traefik.yaml

monitoring-apply: ## Apply Prometheus ServiceMonitors, GPU exporter Endpoints, and PrometheusRule alerts
	kubectl apply -f deploy/k8s/monitoring/

dlq: ## Inspect dead-letter queue entries (`jobs:dead`)
	./scripts/dlq.sh list

clean-results: ## Delete downloaded results older than 30 days from ~/gpuq-results
	find "$${GPUQ_OUT_DIR:-$$HOME/gpuq-results}" -name '*.json' -mtime +30 -print -delete 2>/dev/null || true
