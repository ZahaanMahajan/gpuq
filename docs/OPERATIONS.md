# Running gpuq: the owner's guide

## How it works, in 60 seconds
Think of a restaurant.

| In the restaurant | In gpuq | Where it runs |
|---|---|---|
| The **waiter** takes your order | the **API** (Rust) | 2 pods in Kubernetes |
| The **ticket rail** holds orders | **Redis** (a queue of job numbers) | 1 pod in Kubernetes |
| The **cook** makes the dish | the **worker** (Python + your GPU) | Docker on your PC |
| The **pantry** holds ingredients and finished dishes | the **NAS folder** `gpuq/{inputs,outputs}` | the NAS |

A job's life:
1. You send a file. The API puts it in the pantry (`inputs/`) and pins a ticket (just a job number) on the rail.
2. The cook (worker) takes the next ticket whenever it is free, reads the file from the pantry, runs the model on the GPU, and puts the result in the pantry (`outputs/`).
3. You ask the waiter for the result, and the API hands you a copy.

Why this design: the worker only ever *pulls* tickets, so your PC can be off and orders simply wait, and your PC needs no open ports.
The **NAS copy is the master**. Anything saved on your PC (`~/gpuq-results`) is only a convenient take-away copy.

## Where everything lives

| Thing | Location | Secret? |
|---|---|---|
| API address + token (for you) | `~/.config/gpuq/config.toml` (legacy fallback: `~/.config/gpuq/config`) | yes (chmod 600) |
| Homelab worker settings + Redis password | `worker/.env` | yes (git-ignored) |
| AWS hybrid worker settings + S3 keys | `worker/.env.aws` | yes (chmod 600, git-ignored) |
| Cluster secrets | `deploy/k8s/*/secret.yaml` | yes (git-ignored) |
| NAS folder | NAS `/kubernetes/gpuq`, mounted on this PC at `/mnt/nas/gpuq` | no |
| Downloaded results | `~/gpuq-results/` | no |
| Your image registry setting | `local.mk` | no (git-ignored) |

Fixed addresses: NAS `192.168.29.100`, this PC `192.168.29.146` (the NAS only allows this address), Redis NodePort `30379`, API through Traefik at `gpuq.zahaan.online`.

## Everyday commands
Run `make` to list them all. The ones you will use:

    make doctor        # first thing to run when anything seems wrong
    make worker-logs   # what is the homelab GPU worker doing?
    make api-logs      # what is the API doing?
    make worker-up     # rebuild + restart the homelab worker (after changing worker code or worker/.env)
    make aws-worker-setup && make aws-worker-up   # generate worker/.env.aws and start AWS hybrid worker
    make aws-worker-logs                          # follow AWS hybrid worker logs
    make login-aws && make install-tui            # log into AWS API and install `gpuq` CLI
    make api-deploy    # build, push and roll out a new API
    ./scripts/roundtrip.sh file.wav     # upload, transcribe, download to ~/gpuq-results

Never type a token or password into a command. If a script needs one, it reads it from the files above.

## When something is wrong
Start with `make doctor`. It checks the chain in order and prints what to do.

| Symptom | Likely cause | Fix |
|---|---|---|
| Job stays `queued` forever | worker is off, or the NAS is not mounted on the PC | `make doctor`; `make worker-up` |
| `401 missing or invalid bearer token` | stale token in your shell or config | `unset GPUQ_TOKEN`; `make login` |
| `port 8080 is in use ... stale port-forward` | an old `kubectl port-forward` is still running | `pkill -f 'kubectl.*port-forward'` |
| Worker log says `NAS not mounted? taking no jobs` | `/mnt/nas/gpuq` is not mounted | `sudo mount /mnt/nas/gpuq`, then `make doctor` |
| Mount says `access denied` | your PC's IP changed, so the NAS refuses it | check `ip -4 route get 192.168.29.100`; fix `/etc/exports` on the NAS, `sudo exportfs -ra`. Reserve the IP in your router. |
| API pods not ready | NAS volume cannot mount in the cluster, or Redis is down | `kubectl -n gpuq describe pod <name>` |
| Result file is empty or odd | the audio has no clear speech | listen to the file; try another clip |

## Changing things
- **New API code:** edit, `make test`, `make api-deploy`.
- **New worker code or `worker/.env`:** `make worker-up`. (A container only reads `.env` when it is created.)
- **Rotate secrets:** `make rotate`. Do this if a token or password ever appears anywhere it should not.
- **After a reboot:** the NAS mounts itself on first use and Docker restarts the worker. The worker refuses jobs until the NAS is there. Run `make doctor` to confirm.

## What to back up
- **The NAS folder** (`gpuq/`): your inputs and results. Include it in your NAS backup, and keep `gpuq/.gpuq-mounted` intact so the worker and retention CronJob recognize the mount.
  - **Restore drill:** recreate `/kubernetes/gpuq/{inputs,outputs}` on the NAS, recreate `.gpuq-mounted` (`touch /mnt/nas/gpuq/.gpuq-mounted` with `chown 1000:1000`), restore files from NAS snapshot/rsync, and run `make storage-apply doctor`.
- **This repository**: in git. Secrets are not in git, so keep your password manager entry for the Redis password and token, or just run `make rotate` to make new ones.
- **Redis**: queue state (`AOF` on `local-path` PVC, expiring after 7 days via `job_ttl_secs`).

## Phase 8 hardening & production rollout
1. **TLS & Traefik (`gpuq.zahaan.online`):**
   - Point DNS / local split-DNS for `gpuq.zahaan.online` at Traefik (`192.168.29.240`).
   - `deploy/k8s/api/api.yaml` uses `cert-manager.io/cluster-issuer: letsencrypt-production` (verify via `kubectl get clusterissuer`), apply Traefik tuning + API: `make traefik-apply api-deploy`, then refresh credentials with strict TLS verification:
     `./scripts/gpuq-login.sh https://gpuq.zahaan.online`
2. **Redis storage & NodePort firewall:**
   - Uses `cocktail-nfs-storage` on Talos (`kubectl get sc`); if you later install a local-disk CSI (like `local-path`), drain the queue and migrate with `kubectl -n gpuq delete statefulset redis pvc/data-redis-0 && make redis-apply`.
   - Restrict `NodePort 30379` at each cluster node firewall (`nftables`/`firewalld`) to worker PC `192.168.29.146/32` (example `firewalld` rich rule on nodes):
     `sudo firewall-cmd --permanent --add-rich-rule='rule family="ipv4" source address="192.168.29.146/32" port port="30379" protocol="tcp" accept'`
3. **Monitoring, GPU exporter & NAS retention:**
   - `make worker-up` starts `nvidia_gpu_exporter` on `:9835`; `make monitoring-apply` deploys `ServiceMonitor`s (`gpuq-api`, `gpuq-worker-gpu`) and `PrometheusRule` alerts.
   - Import `deploy/grafana/gpuq-dashboard.json` into Grafana.
   - `make storage-apply` schedules `cronjob/gpuq-nas-cleanup` (03:00 UTC daily, prunes files older than 30 days and `.tmp-*` > 1 day).
4. **Dead-letter queue (`jobs:dead`) & survival checks:**
   - Inspect / replay / purge dead jobs: `./scripts/dlq.sh list`, `./scripts/dlq.sh replay <job_id|all>`, `./scripts/dlq.sh purge <job_id|all>`.
   - **Worker crash test:** submit a job, run `docker compose -f worker/docker-compose.yml kill worker` mid-run, restart with `make worker-up`, and verify `XAUTOCLAIM` reclaims and completes the job.
   - **Redis restart test:** enqueue a job, run `kubectl -n gpuq rollout restart statefulset/redis`, wait for Ready, and verify AOF retains queued jobs and history.
   - **Secret rotation test:** run `make rotate` and `make doctor`.

## Repository map

    crates/types    the job format shared by the API, TUI, and mirrored in the worker
    crates/api      the API service (REST, SSE, `/metrics`)
    crates/tui      the Rust terminal UI (`gpuq`)
    worker/         the GPU worker (`docker-compose.yml` for homelab, `docker-compose.aws.yml` for AWS)
    infra/          modular AWS Terraform infrastructure (`infra/terraform/aws/`)
    deploy/         Kubernetes manifests (`k8s/{redis,api,storage,monitoring}`) & Grafana JSON
    scripts/        aws-worker-setup, doctor, login, roundtrip, dlq, rotate-secrets, verify-*
    contracts/      example job used by tests in both languages
    architecture.md end-to-end architecture overview across homelab and AWS hybrid modes
    docs/           this guide, roadmap (PLAN.md, CLOUD_PLAN.md), and decision records (adr/)
