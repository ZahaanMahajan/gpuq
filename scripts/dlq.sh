#!/usr/bin/env bash
# Inspect, replay, or purge entries in the gpuq dead-letter stream (`jobs:dead`).
# Uses `kubectl exec` against statefulset/redis so credentials stay inside the cluster pod.
# Usage:
#   ./scripts/dlq.sh list
#   ./scripts/dlq.sh replay <job_id|all>
#   ./scripts/dlq.sh purge  <job_id|all>
set -euo pipefail

CMD="${1:-list}"
TARGET="${2:-}"

parse_and_run() {
  python3 - "$CMD" "$TARGET" <<'PY'
import csv
import io
import json
import subprocess
import sys

cmd = sys.argv[1]
target = sys.argv[2]

def kexec(*args: str, raw: bool = True) -> str:
    flag = "--raw" if raw else "--csv"
    res = subprocess.run(
        [
            "kubectl", "-n", "gpuq", "exec", "-i", "statefulset/redis", "--",
            "sh", "-c", f'REDISCLI_AUTH="$REDIS_PASSWORD" exec redis-cli {flag} "$@"', "--",
            *args,
        ],
        check=True,
        capture_output=True,
        text=True,
    )
    return res.stdout

def parse_csv_row(line: str) -> list[str]:
    return next(csv.reader(io.StringIO(line)), [])

n_str = kexec("XLEN", "jobs:dead").strip()
n = int(n_str or "0")
if cmd == "list":
    print(f"Dead-letter stream jobs:dead ({n} entries)")
    if n == 0:
        sys.exit(0)
    lines = kexec("XRANGE", "jobs:dead", "-", "+", "COUNT", "200", raw=False).splitlines()
    for line in lines:
        fields = parse_csv_row(line)
        if not fields:
            continue
        msg_id = fields[0]
        kv = dict(zip(fields[1::2], fields[2::2]))
        jid = kv.get("job_id", "?")
        err = kv.get("error", "").replace("\n", " ")[:120]
        jtype = kexec("HGET", f"job:{jid}", "type").strip() or "?"
        attempts = kexec("HGET", f"job:{jid}", "attempts").strip() or "?"
        print(f"  {msg_id}  job={jid}  type={jtype}  attempts={attempts}  err={err}")
    sys.exit(0)

if cmd not in ("replay", "purge") or not target:
    print("usage: dlq.sh [list | replay <job_id|all> | purge <job_id|all>]", file=sys.stderr)
    sys.exit(2)

if cmd == "purge" and target == "all":
    kexec("DEL", "jobs:dead")
    print(f"Purged all {n} entries from jobs:dead.")
    sys.exit(0)

lines = kexec("XRANGE", "jobs:dead", "-", "+", "COUNT", "500", raw=False).splitlines()
matched = 0
for line in lines:
    fields = parse_csv_row(line)
    if not fields:
        continue
    msg_id = fields[0]
    kv = dict(zip(fields[1::2], fields[2::2]))
    jid = kv.get("job_id", "")
    if target != "all" and jid != target and msg_id != target:
        continue
    matched += 1
    if cmd == "purge":
        kexec("XDEL", "jobs:dead", msg_id)
        print(f"Purged dead-letter entry {msg_id} (job={jid}).")
        continue

    jtype = kexec("HGET", f"job:{jid}", "type").strip()
    if not jtype:
        print(f"Skip {jid} ({msg_id}): Redis hash expired; run `purge {jid}` instead.",
              file=sys.stderr)
        continue
    kexec(
        "HSET", f"job:{jid}",
        "status", "queued",
        "attempts", "0",
        "progress", "0",
        "error", "",
        "started_at", "",
        "finished_at", "",
    )
    kexec("EXPIRE", f"job:{jid}", "604800")
    kexec("XADD", f"jobs:{jtype}", "*", "job_id", jid)
    kexec("XDEL", "jobs:dead", msg_id)
    print(f"Replayed job={jid} back to stream jobs:{jtype} (removed {msg_id} from jobs:dead).")

if matched == 0:
    print(f"No matching entry for {target!r} in jobs:dead.", file=sys.stderr)
    sys.exit(1)
PY
}

parse_and_run
