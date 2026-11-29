#!/usr/bin/env bash
# Upload a file, run a job on the GPU worker, download the result.
#   ./scripts/roundtrip.sh speech.wav [model]
# Credentials come from ~/.config/gpuq/config (create it with scripts/gpuq-login.sh); you never
# need to type the token. The downloaded result goes to ~/gpuq-results (override: GPUQ_OUT_DIR).
# The master copy of every result stays on the NAS in outputs/.
set -euo pipefail

FILE="${1:?usage: roundtrip.sh <audio-file> [model]}"
MODEL="${2:-large-v3-turbo}"

source "$(dirname "$0")/lib.sh"
trap gpuq_cleanup EXIT
gpuq_load_config
gpuq_require_credentials || exit 1
gpuq_ensure_api || exit 1

# Reads JSON on stdin, prints the field given as $1, e.g. json '["id"]'. API errors become a
# one-line message instead of a stack trace.
json() {
  python3 -c '
import sys, json
raw = sys.stdin.read()
try:
    d = json.loads(raw)
except ValueError:
    sys.exit("unexpected response from the API: " + raw[:200])
if isinstance(d, dict) and set(d) == {"error"}:
    msg = "API error: " + str(d["error"])
    if "bearer token" in msg:
        msg += "\nhint: the token was rejected. Run ./scripts/gpuq-login.sh, and check for a stale one with: env | grep ^GPUQ_"
    sys.exit(msg)
print(eval("d" + sys.argv[1]))
' "$1"
}

echo "==> uploading $FILE ($(du -h "$FILE" | cut -f1))"
KEY=$("${CURL[@]}" -X POST -T "$FILE" -H 'Content-Type: application/octet-stream' \
      "$API/v1/uploads?name=$(basename "$FILE")" | json '["input_key"]')
echo "    stored as $KEY"

echo "==> submitting job"
ID=$("${CURL[@]}" -H 'Content-Type: application/json' \
     -d "{\"type\":\"transcribe\",\"params\":{\"model\":\"$MODEL\"},\"input_key\":\"$KEY\"}" \
     "$API/v1/jobs" | json '["id"]')
echo "    job $ID"

echo "==> waiting"
while :; do
  JOB=$("${CURL[@]}" "$API/v1/jobs/$ID")
  STATUS=$(json '["status"]' <<<"$JOB")
  PROGRESS=$(python3 -c 'import sys,json; print(round(json.load(sys.stdin)["progress"]*100))' <<<"$JOB")
  printf '\r    %-10s %3s%%' "$STATUS" "$PROGRESS"
  case "$STATUS" in
    done) echo; break ;;
    failed|cancelled) echo; echo "job $STATUS: $(json '["error"]' <<<"$JOB")" >&2; exit 1 ;;
  esac
  sleep 1
done

OUT_DIR="${GPUQ_OUT_DIR:-$HOME/gpuq-results}"
mkdir -p "$OUT_DIR"
BASE="$(basename "$FILE")"
OUT="$OUT_DIR/${BASE%.*}-${ID:0:8}.json"
"${CURL[@]}" -o "$OUT" "$API/v1/jobs/$ID/result"
echo "==> result saved to $OUT"
python3 - "$OUT" <<'PY'
import json, sys
d = json.load(open(sys.argv[1]))
print(f'    language={d.get("language")} duration={d.get("duration")}s')
print("    " + d.get("text", "")[:300])
PY
