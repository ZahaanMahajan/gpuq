#!/usr/bin/env bash
# Phase 0 gate: the GPU must be visible from inside a container.
set -euo pipefail
docker run --rm --gpus all nvidia/cuda:12.4.1-base-ubuntu22.04 nvidia-smi
echo "OK: GPU visible in container"
