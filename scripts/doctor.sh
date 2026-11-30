#!/usr/bin/env bash
# gpuq health check. Follows the path a job takes (your settings -> NAS -> worker -> cluster -> API)
# and, for anything broken, says what to do. Safe to run any time; it changes nothing.
#   ./scripts/doctor.sh        (or: make doctor)
cd "$(dirname "$0")/.." || exit 1
source scripts/lib.sh
trap gpuq_cleanup EXIT

PASS=0; FAIL=0; WARN=0
ok()      { printf '  \033[32m✓\033[0m %s\n' "$1"; PASS=$((PASS+1)); }
bad()     { printf '  \033[31m✗\033[0m %s\n      → %s\n' "$1" "$2"; FAIL=$((FAIL+1)); }
warn()    { printf '  \033[33m!\033[0m %s\n      → %s\n' "$1" "$2"; WARN=$((WARN+1)); }
section() { printf '\n\033[1m%s\033[0m\n' "$1"; }
have()    { command -v "$1" >/dev/null 2>&1; }
envval()  { grep -oP "^$1=\\K.*" worker/.env 2>/dev/null | head -1; }

# ---------------------------------------------------------------------------------------------
section "1. Your settings (this PC)"
gpuq_load_config
if [[ -f "$GPUQ_CONFIG_FILE" ]]; then
  ok "config file found: $GPUQ_CONFIG_FILE"
  [[ "$(stat -c %a "$GPUQ_CONFIG_FILE")" == "600" ]] && ok "config file is private (600)" \
    || bad "config file is readable by others" "chmod 600 $GPUQ_CONFIG_FILE"
else
  bad "no config file" "run ./scripts/gpuq-login.sh"
fi
if [[ -f worker/.env ]]; then ok "worker/.env found"; else bad "worker/.env missing" "copy worker/.env.example to worker/.env and fill it in"; fi

# ---------------------------------------------------------------------------------------------
section "2. The NAS folder (shared storage)"
DIR="$(envval DATA_DIR_HOST)"
MARK="$(envval DATA_MARKER)"
if [[ -z "$DIR" ]]; then
  bad "DATA_DIR_HOST is not set in worker/.env" "set it to the NAS mount, e.g. DATA_DIR_HOST=/mnt/nas/gpuq"
else
  ls "$DIR" >/dev/null 2>&1                      # touching it wakes the automount
  FSTYPE="$(findmnt -n -o FSTYPE --target "$DIR" 2>/dev/null | tail -1)"
  if [[ "$FSTYPE" == nfs* ]]; then
    ok "$DIR is mounted from the NAS ($FSTYPE)"
  else
    bad "$DIR is NOT a NAS mount (type: ${FSTYPE:-unknown})" "is the NAS on? try: sudo mount $DIR   (see /etc/fstab)"
  fi
  if [[ -z "$MARK" ]]; then
    warn "DATA_MARKER is not set" "add DATA_MARKER=.gpuq-mounted to worker/.env so the worker can tell when the NAS is missing"
  elif [[ -e "$DIR/$MARK" ]]; then
    ok "marker file $MARK present"
  else
    bad "marker file $MARK missing in $DIR" "NAS not mounted? (or create it once: touch $DIR/$MARK)"
  fi
  T="$DIR/inputs/.doctor-$$"
  if touch "$T" 2>/dev/null; then rm -f "$T"; ok "can write to $DIR/inputs"; else
    bad "cannot write to $DIR/inputs" "NAS export permissions: user id 1000 must be able to write (docs/OPERATIONS.md)"; fi
  USED="$(df --output=pcent "$DIR" 2>/dev/null | tail -1 | tr -dc 0-9)"
  if [[ -n "$USED" ]]; then
    (( USED >= 90 )) && warn "NAS volume is ${USED}% full" "free space or move old results" || ok "NAS volume is ${USED}% full"
  fi
fi

# ---------------------------------------------------------------------------------------------
section "3. The GPU worker (Docker on this PC)"
if ! have docker; then
  bad "docker not found" "install Docker"
else
  CID="$(docker compose -f worker/docker-compose.yml ps -q worker 2>/dev/null | head -1)"
  if [[ -z "$CID" ]]; then
    bad "worker container does not exist" "make worker-up"
  else
    [[ "$(docker inspect -f '{{.State.Running}}' "$CID" 2>/dev/null)" == "true" ]] \
      && ok "worker container is running" || bad "worker container is not running" "make worker-up, then make worker-logs"
    RESTARTS="$(docker inspect -f '{{.RestartCount}}' "$CID" 2>/dev/null)"
    [[ "${RESTARTS:-0}" -le 2 ]] && ok "worker is stable (restarts: ${RESTARTS:-0})" \
      || bad "worker keeps restarting ($RESTARTS times)" "make worker-logs and read the last error"
    SRC="$(docker inspect -f '{{range .Mounts}}{{if eq .Destination "/data"}}{{.Source}}{{end}}{{end}}' "$CID" 2>/dev/null)"
    if [[ -n "$DIR" && "$SRC" == "$DIR" ]]; then ok "worker sees $DIR as /data"; else
      bad "worker's /data points at '${SRC:-nothing}', expected '$DIR'" "make worker-up (recreates it with the current .env)"; fi
    docker logs --tail 80 "$CID" 2>&1 | grep -q "listening on" && ok "worker is listening for jobs" \
      || bad "worker has not reported 'listening on'" "make worker-logs"
    docker logs --tail 15 "$CID" 2>&1 | grep -qE "Traceback|ERROR" \
      && warn "recent errors in worker log" "make worker-logs" || ok "no recent errors in worker log"
  fi
fi
have nvidia-smi && nvidia-smi -L >/dev/null 2>&1 && ok "GPU visible on this PC" || warn "nvidia-smi did not list a GPU" "driver problem? run nvidia-smi"

# ---------------------------------------------------------------------------------------------
section "4. The Kubernetes side"
if have kubectl && kubectl -n gpuq get pods >/dev/null 2>&1; then
  PODS="$(kubectl -n gpuq get pods -o jsonpath='{range .items[*]}{.metadata.name}{"="}{.status.containerStatuses[0].ready}{"\n"}{end}' 2>/dev/null)"
  BADPODS="$(grep -v '=true$' <<<"$PODS" | grep -c .)"
  TOTAL="$(grep -c . <<<"$PODS")"
  (( BADPODS == 0 && TOTAL > 0 )) && ok "all $TOTAL pods are ready" \
    || bad "$BADPODS of $TOTAL pods not ready" "kubectl -n gpuq get pods; then kubectl -n gpuq describe pod <name>"
  PHASE="$(kubectl -n gpuq get pvc gpuq-data -o jsonpath='{.status.phase}' 2>/dev/null)"
  [[ "$PHASE" == "Bound" ]] && ok "storage claim gpuq-data is Bound" \
    || bad "storage claim gpuq-data is '${PHASE:-missing}'" "make storage-apply; check the NAS export for the nodes"
  REDIS_PVC="$(kubectl -n gpuq get pvc data-redis-0 -o jsonpath='{.status.phase}{" ("}{.spec.storageClassName}{")"}' 2>/dev/null || true)"
  if [[ -z "$REDIS_PVC" ]]; then
    warn "Redis PVC data-redis-0 missing" "run make redis-apply"
  elif [[ "$REDIS_PVC" == Bound* ]]; then
    ok "Redis AOF PVC data-redis-0 is $REDIS_PVC"
  else
    bad "Redis AOF PVC data-redis-0 is $REDIS_PVC" "kubectl -n gpuq describe pvc data-redis-0 (check StorageClass exists)"
  fi
  kubectl -n gpuq get cronjob gpuq-nas-cleanup >/dev/null 2>&1 \
    && ok "NAS retention CronJob gpuq-nas-cleanup present" \
    || warn "NAS retention CronJob gpuq-nas-cleanup missing" "make storage-apply"
else
  bad "kubectl cannot reach the cluster" "check your kubeconfig / that the cluster nodes are up"
fi

# ---------------------------------------------------------------------------------------------
section "5. The API (what the TUI will talk to)"
if gpuq_require_credentials 2>/dev/null && gpuq_ensure_api; then
  [[ "${GPUQ_CURL_OPTS:-}" == *-k* ]] && warn "TLS verification disabled via GPUQ_CURL_OPTS=-k" "once cert-manager TLS is ready, run: make login"
  curl -sf -m 5 ${GPUQ_CURL_OPTS:-} "$API/healthz" >/dev/null && ok "API is alive ($API)" || bad "API does not answer /healthz" "make api-logs"
  curl -sf -m 5 ${GPUQ_CURL_OPTS:-} "$API/readyz" >/dev/null && ok "API can reach Redis" || bad "API cannot reach Redis" "kubectl -n gpuq get pods; make api-logs"
  curl -sf -m 5 ${GPUQ_CURL_OPTS:-} "$API/metrics" | grep -q '^gpuq_' && ok "Prometheus /metrics exposed" \
    || warn "Prometheus /metrics not responding yet" "run make api-deploy to roll out Phase 8 API"
  if ! W="$("${CURL[@]}" -m 8 "$API/v1/worker" 2>/dev/null)"; then
    bad "the API rejected the token (or did not answer /v1/worker)" "run ./scripts/gpuq-login.sh; also check: env | grep ^GPUQ_"
  else
    ok "token accepted"
    read -r ONLINE MOUNT GPU < <(python3 -c '
import sys, json
d = json.load(sys.stdin); w = (d.get("workers") or [{}])[0]
print(str(d.get("online")).lower(), str(w.get("data_mount_ok")).lower(), (w.get("gpu") or "-").replace(" ", "_"))' <<<"$W" 2>/dev/null)
    [[ "$ONLINE" == "true" ]] && ok "GPU worker is online (${GPU//_/ })" \
      || bad "GPU worker is offline" "section 3 above; the worker sends a heartbeat every 5 seconds"
    [[ "$MOUNT" == "true" ]] && ok "worker reports the NAS is mounted" \
      || { [[ "$ONLINE" == "true" ]] && warn "worker reports data_mount_ok=$MOUNT" "set DATA_MARKER in worker/.env, then make worker-up"; }
  fi
else
  bad "cannot reach the API" "see the message above; make login; make api-logs"
fi

printf '\n%s passed, %s warnings, %s failed\n' "$PASS" "$WARN" "$FAIL"
(( FAIL == 0 ))
