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
| API address + token (for you) | `~/.config/gpuq/config` | yes (chmod 600) |
| Worker settings + Redis password | `worker/.env` | yes (git-ignored) |
| Cluster secrets | `deploy/k8s/*/secret.yaml` | yes (git-ignored) |
| NAS folder | NAS `/kubernetes/gpuq`, mounted on this PC at `/mnt/nas/gpuq` | no |
| Downloaded results | `~/gpuq-results/` | no |
| Your image registry setting | `local.mk` | no (git-ignored) |

Fixed addresses: NAS `192.168.29.100`, this PC `192.168.29.146` (the NAS only allows this address), Redis NodePort `30379`, API through Traefik at `gpuq.zahaan.online`.

## Everyday commands
Run `make` to list them all. The ones you will use:

    make doctor        # first thing to run when anything seems wrong
    make worker-logs   # what is the GPU worker doing?
    make api-logs      # what is the API doing?
    make worker-up     # rebuild + restart the worker (after changing worker code or worker/.env)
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
- **The NAS folder** (`gpuq/`): your inputs and results. Include it in your NAS backup.
- **This repository**: in git. Secrets are not in git, so keep your password manager entry for the Redis password and token, or just run `make rotate` to make new ones.
- **Redis**: nothing precious. It only holds the queue and job status, which expire after 7 days.

## Repository map

    crates/types    the job format shared by the API and the TUI (and mirrored in the worker)
    crates/api      the API service
    worker/         the GPU worker (Python, Docker)
    deploy/k8s/     Kubernetes manifests: redis, api, storage
    scripts/        doctor, login, roundtrip, rotate-secrets, verify-*
    contracts/      example job used by tests in both languages
    docs/           this guide and short decision records (adr/)
