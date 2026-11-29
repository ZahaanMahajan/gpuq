# NAS shared folder (Phase 3)

One folder on the NAS, mounted in two places: the API pods (via the PV in
`deploy/k8s/storage/gpuq-data.yaml`) and your PC (for the Docker worker).

    NAS: /kubernetes/gpuq/{inputs,outputs}
      ├── API pods   -> /data     (uploads write inputs/, downloads read outputs/)
      └── PC worker  -> /data     (reads inputs/, writes outputs/)

## 1. On the NAS
1. Create a folder `gpuq` inside the existing `kubernetes` share.
2. Allow your PC's IP on that share's NFS permissions, with the same rights your k8s nodes have.
3. Make sure files written by the PC and by the pods are accessible to both. Easiest: map all
   users to one NAS user ("all squash" / "map all users to admin"). If you use no-root-squash
   instead, the API pods and the worker both run as uid 1000, so ownership matches.

## 2. On the PC (Fedora)
    sudo dnf install -y nfs-utils
    sudo mkdir -p /mnt/nas/gpuq
    echo '192.168.29.100:/kubernetes/gpuq /mnt/nas/gpuq nfs4 nfsvers=4.1,_netdev,x-systemd.automount,noauto,x-systemd.idle-timeout=600 0 0' | sudo tee -a /etc/fstab
    sudo systemctl daemon-reload && sudo mount /mnt/nas/gpuq
    mount | grep gpuq

Test writes as the same uid the containers use:

    sudo -u '#1000' mkdir -p /mnt/nas/gpuq/inputs /mnt/nas/gpuq/outputs
    sudo -u '#1000' touch /mnt/nas/gpuq/inputs/.write-test && rm /mnt/nas/gpuq/inputs/.write-test && echo OK

## 3. Move existing files, repoint the worker
    rsync -a ~/gpuq-data/ /mnt/nas/gpuq/
    # worker/.env:  DATA_DIR_HOST=/mnt/nas/gpuq
    cd worker && docker compose up -d --force-recreate

If writes work on the host but fail inside the container (SELinux), add this under `worker:` in
`docker-compose.yml` and recreate:

    security_opt: ["label=disable"]

## 4. Kubernetes
    kubectl apply -f deploy/k8s/storage/gpuq-data.yaml
    kubectl -n gpuq get pvc gpuq-data        # STATUS: Bound
    make deploy-api IMAGE=...                # after `make api-push`
    ./scripts/roundtrip.sh speech.wav       # proves the pods can write inputs/ and read outputs/
