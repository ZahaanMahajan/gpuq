# gpuq

Send AI jobs (speech-to-text now; images and audio later) from a terminal app to a queue in your
Kubernetes homelab, and run them on the GPU in your PC. Files live on your NAS.

    TUI (Phase 5) -> API (k8s) -> Redis queue (k8s) -> GPU worker (Docker on your PC)
                          \_______ NAS folder shared by the API and the worker _______/

**New here? Read [docs/OPERATIONS.md](docs/OPERATIONS.md).** See [docs/PLAN.md](docs/PLAN.md) for the roadmap and status. Run `make` to see the everyday commands,
and `make doctor` when something is wrong.

## Status
- [x] 0 foundation  - [x] 1 worker  - [x] 2 API  - [x] 3 storage (NAS)  - [x] 4 cleanup and operations tooling
- [x] 5 TUI  - [x] 6 image / text-to-speech / music  - [x] 7 polish  - [x] 8 hardening (TLS, metrics, backups)

## First-time setup (summary)
1. `make verify-gpu`-style checks: `scripts/verify-gpu.sh`, `scripts/verify-cluster.sh`
2. NAS folder + PC mount: `docs/nas-setup.md`
3. `cp worker/.env.example worker/.env`, `cp local.mk.example local.mk`, create the two `secret.yaml` files from their `.example`
4. `make redis-apply storage-apply traefik-apply api-deploy monitoring-apply worker-up login`
5. `make doctor`, then `./scripts/roundtrip.sh some-audio.wav` (and `make tui`)
