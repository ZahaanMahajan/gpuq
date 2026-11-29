# Shared helpers for the gpuq scripts. Source this file; do not run it.
#   source "$(dirname "$0")/lib.sh"; trap gpuq_cleanup EXIT

GPUQ_CONFIG_FILE="${GPUQ_CONFIG:-$HOME/.config/gpuq/config}"
PF_PID=""
CURLCFG=""
CURL=()

gpuq_cleanup() {
  [[ -z "$CURLCFG" ]] || rm -f "$CURLCFG"
  [[ -z "$PF_PID" ]] || kill "$PF_PID" 2>/dev/null || true
}

# Reads GPUQ_* lines from the config file (data only, never executed). A variable that is already
# set in your shell wins, and we warn if it differs, because a stale one gives confusing 401s.
gpuq_load_config() {
  [[ -f "$GPUQ_CONFIG_FILE" ]] || return 0
  [[ "$(stat -c %a "$GPUQ_CONFIG_FILE")" == "600" ]] \
    || echo "warning: $GPUQ_CONFIG_FILE should be chmod 600" >&2
  local k v
  while IFS='=' read -r k v; do
    [[ "$k" =~ ^GPUQ_[A-Z_]+$ ]] || continue
    if [[ -z "${!k:-}" ]]; then
      export "$k=$v"
    elif [[ "${!k}" != "$v" ]]; then
      echo "warning: $k from your shell environment overrides $GPUQ_CONFIG_FILE (fix: unset $k)" >&2
    fi
  done < "$GPUQ_CONFIG_FILE"
}

# Sets API and TOKEN, and builds CURL. The token goes into a private temp file, never onto the
# command line (where `ps` could show it).
gpuq_require_credentials() {
  API="${GPUQ_API:-}"
  TOKEN="${GPUQ_TOKEN:-}"
  if [[ -z "$API" || -z "$TOKEN" ]]; then
    echo "no credentials found: run ./scripts/gpuq-login.sh first" >&2
    return 1
  fi
  CURLCFG="$(mktemp)"
  chmod 600 "$CURLCFG"
  printf 'header = "Authorization: Bearer %s"\n' "$TOKEN" > "$CURLCFG"
  CURL=(curl -sS --fail-with-body -K "$CURLCFG" ${GPUQ_CURL_OPTS:-})
}

# For http://localhost:PORT make sure the gpuq API really answers there, starting a kubectl
# port-forward if needed (stopped again by gpuq_cleanup).
gpuq_ensure_api() {
  if [[ "$API" =~ ^http://(localhost|127\.0\.0\.1):([0-9]+)$ ]]; then
    local port="${BASH_REMATCH[2]}"
    API="http://127.0.0.1:$port"   # avoids localhost resolving to IPv6 while the forward listens on IPv4
    if ! curl -sf -m 2 "$API/healthz" >/dev/null 2>&1; then
      if (exec 3<>"/dev/tcp/127.0.0.1/$port") 2>/dev/null; then
        echo "port $port is in use, but not by the gpuq API (a stale port-forward?)." >&2
        echo "free it with:  pkill -f 'kubectl.*port-forward'" >&2
        return 1
      fi
      echo "==> starting port-forward on :$port"
      kubectl -n gpuq port-forward deploy/gpuq-api "$port:8080" >/dev/null 2>&1 &
      PF_PID=$!
      local _
      for _ in $(seq 20); do curl -sf -m 2 "$API/healthz" >/dev/null 2>&1 && return 0; sleep 0.5; done
      echo "port-forward did not become ready (is kubectl pointing at the right cluster?)" >&2
      return 1
    fi
  fi
}
