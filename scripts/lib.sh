# Shared helpers for the gpuq scripts. Source this file; do not run it.
#   source "$(dirname "$0")/lib.sh"; trap gpuq_cleanup EXIT

if [[ -n "${GPUQ_CONFIG:-}" ]]; then
  GPUQ_CONFIG_FILE="$GPUQ_CONFIG"
elif [[ -f "$HOME/.config/gpuq/config.toml" ]]; then
  GPUQ_CONFIG_FILE="$HOME/.config/gpuq/config.toml"
else
  GPUQ_CONFIG_FILE="$HOME/.config/gpuq/config"
fi
PF_PID=""
CURLCFG=""
CURL=()

gpuq_cleanup() {
  [[ -z "$CURLCFG" ]] || rm -f "$CURLCFG"
  [[ -z "$PF_PID" ]] || kill "$PF_PID" 2>/dev/null || true
}

_gpuq_apply_pair() {
  local k="$1" v="$2" src="$3"
  [[ "$k" =~ ^GPUQ_[A-Z_]+$ && -n "$v" ]] || return 0
  if [[ -z "${!k:-}" ]]; then
    export "$k=$v"
  elif [[ "${!k}" != "$v" ]]; then
    echo "warning: $k from your shell environment overrides $src (fix: unset $k)" >&2
  fi
}

_gpuq_load_toml_file() {
  local file="$1"
  [[ -f "$file" ]] || return 0
  [[ "$(stat -c %a "$file")" == "600" ]] \
    || echo "warning: $file should be chmod 600" >&2
  local k v
  while IFS=$'\t' read -r k v; do
    _gpuq_apply_pair "$k" "$v" "$file"
  done < <(python3 - "$file" <<'PY'
import os, sys, tomllib
with open(sys.argv[1], "rb") as f:
    data = tomllib.load(f)
api = (data.get("api_url") or data.get("api") or "").strip()
tok = (data.get("api_token") or data.get("token") or "").strip()
if api:
    print(f"GPUQ_API\t{api}")
if tok:
    print(f"GPUQ_TOKEN\t{tok}")
if data.get("insecure_tls") is True:
    print("GPUQ_CURL_OPTS\t-k")
if data.get("no_port_forward") is True:
    print("GPUQ_NO_PORT_FORWARD\t1")
out_dir = (data.get("results_dir") or "").strip()
if out_dir:
    print(f"GPUQ_OUT_DIR\t{os.path.expanduser(out_dir)}")
PY
  )
}

_gpuq_load_kv_file() {
  local file="$1"
  [[ -f "$file" ]] || return 0
  [[ "$(stat -c %a "$file")" == "600" ]] \
    || echo "warning: $file should be chmod 600" >&2
  local k v
  while IFS='=' read -r k v; do
    [[ "$k" =~ ^GPUQ_[A-Z_]+$ ]] || continue
    if [[ ${#v} -ge 2 && ( ( "$v" == \"*\" ) || ( "$v" == \'*\' ) ) ]]; then
      v="${v:1:${#v}-2}"
    fi
    _gpuq_apply_pair "$k" "$v" "$file"
  done < "$file"
}

# Reads GPUQ_* settings from config.toml (with fallback to legacy KV config), data only.
# A variable already set in your shell wins, and we warn if it differs, because a stale one
# gives confusing 401s.
gpuq_load_config() {
  if [[ -n "${GPUQ_CONFIG:-}" ]]; then
    [[ -f "$GPUQ_CONFIG_FILE" ]] || return 0
    if [[ "$GPUQ_CONFIG_FILE" == *.toml ]]; then
      _gpuq_load_toml_file "$GPUQ_CONFIG_FILE"
    else
      _gpuq_load_kv_file "$GPUQ_CONFIG_FILE"
    fi
    return 0
  fi

  _gpuq_load_toml_file "$HOME/.config/gpuq/config.toml"
  # Fill any unset credentials from legacy ~/.config/gpuq/config if config.toml only holds UI prefs.
  if [[ -z "${GPUQ_API:-}" || -z "${GPUQ_TOKEN:-}" ]]; then
    _gpuq_load_kv_file "$HOME/.config/gpuq/config"
  fi
}

# Sets API and TOKEN, and builds CURL. The token goes into a private temp file, never onto the
# command line (where `ps` could show it).
gpuq_require_credentials() {
  API="${GPUQ_API:-}"
  TOKEN="${GPUQ_TOKEN:-}"
  if [[ -z "$API" || -z "$TOKEN" ]]; then
    echo "no credentials found: run ./scripts/gpuq-login.sh (or make login-aws) first" >&2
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
