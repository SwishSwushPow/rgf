#!/bin/bash
# rgf: lifecycle-v1
set -euo pipefail
cidfile=$RGF_STATE/container.id
case "$RGF_PHASE" in
    start)
        # Remember ownership even if the client dies before writing the CID.
        token=$(od -An -N16 -tx1 /dev/urandom | tr -d '[:space:]')
        [[ $token =~ ^[0-9a-f]{32}$ ]]
        echo "$token" > "$RGF_STATE/token"
        # Map the invoking user to the image's non-root review account.
        exec podman run --detach --cidfile "$cidfile" --pull=never \
            --label "rgf.review=$token" --http-proxy=false --image-volume=ignore \
            --userns=keep-id:uid=1000,gid=1000 --user 1000:1000 \
            --cap-drop=all --security-opt=no-new-privileges \
            --volume "$RGF_INPUT:/mnt/input:ro,Z" --volume "$2:/mnt/result:rw,Z" \
            --workdir /mnt/input --entrypoint sleep \
            "${RGF_PODMAN_IMAGE:-localhost/rgf:latest}" infinity
        ;;
    reset)
        [[ -s $RGF_STATE/token ]] || exit 0
        token=$(cat "$RGF_STATE/token")
        [[ $token =~ ^[0-9a-f]{32}$ ]] || exit 1
        exec podman rm --force --volumes --filter "label=rgf.review=$token"
        ;;
    login|run|stop)
        # Startup may have failed before Podman assigned a container ID.
        if [[ ! -s $cidfile && $RGF_PHASE == stop ]]; then
            exit 0
        fi
        cid=$(cat "$cidfile")
        [[ $cid =~ ^[0-9a-f]{64}$ ]] || { echo 'Invalid Podman container ID' >&2; exit 1; }
        case "$RGF_PHASE" in
            login) exec podman exec -it "$cid" bash ./agent.sh --login ;;
            run)   exec podman exec "$cid" bash ./run.sh /mnt/result ;;
            stop)  exec podman stop --time 1 "$cid" ;;
        esac
        ;;
    *) echo "Unknown backend phase: $RGF_PHASE" >&2; exit 1 ;;
esac
