#!/usr/bin/env bash
# Phase 0 gate: cluster prerequisites for the gpuq namespace.
set -euo pipefail
kubectl get nodes
kubectl get storageclass
kubectl get pods -A | grep -Ei 'metallb|ingress' || { echo "MetalLB/ingress not found"; exit 1; }
echo "OK: review the output above (default StorageClass, MetalLB, ingress)"
