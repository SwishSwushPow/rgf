#!/bin/bash
# rgf: lifecycle-v1
set -euo pipefail
cidfile=$RGF_STATE/container.id
case "$RGF_PHASE" in
    start)
        # A cancelled client may leave a container without writing its ID.
        token=$(od -An -N16 -tx1 /dev/urandom | tr -d '[:space:]')
        [[ $token =~ ^[0-9a-f]{32}$ ]]
        echo "$token" > "$RGF_STATE/token"
        # Run as the bind mount owner. Claude requires a non-root account.
        user=$(id -u):$(id -g)
        if [[ $UID == 0 ]]; then
            user=1000:1000
            chmod a+rx "$RGF_INPUT"
            chmod a+r "$RGF_INPUT"/*
            chown "$user" "$2"
        fi
        # Override proxy settings the Docker client may inject from its config.
        exec docker run --detach --cidfile "$cidfile" --pull=never \
            --label "rgf.review=$token" --user "$user" \
            --cap-drop=ALL --security-opt=no-new-privileges \
            --env HTTP_PROXY= --env HTTPS_PROXY= --env ALL_PROXY= --env FTP_PROXY= --env NO_PROXY= \
            --env http_proxy= --env https_proxy= --env all_proxy= --env ftp_proxy= --env no_proxy= \
            --mount "type=bind,src=$RGF_INPUT,dst=/mnt/input,readonly" \
            --mount "type=bind,src=$2,dst=/mnt/result" \
            --workdir /mnt/input --entrypoint sleep -- \
            "${RGF_DOCKER_IMAGE:-rgf:latest}" infinity
        ;;
    login|run|stop|reset)
        if [[ -s $cidfile ]]; then
            cid=$(cat "$cidfile")
        elif [[ $RGF_PHASE == reset && -s $RGF_STATE/token ]]; then
            token=$(cat "$RGF_STATE/token")
            [[ $token =~ ^[0-9a-f]{32}$ ]] || exit 1
            cid=$(docker ps --all --quiet --no-trunc --filter "label=rgf.review=$token")
            [[ -n $cid ]] || exit 0
        elif [[ $RGF_PHASE == stop || $RGF_PHASE == reset ]]; then
            exit 0
        else
            echo 'Missing Docker container ID' >&2
            exit 1
        fi
        [[ $cid =~ ^[0-9a-f]{64}$ ]] || { echo 'Invalid Docker container ID' >&2; exit 1; }
        case "$RGF_PHASE" in
            login) exec docker exec -it "$cid" bash ./agent.sh --login ;;
            run)   exec docker exec "$cid" bash ./run.sh /mnt/result ;;
            stop)  exec docker stop -t 1 "$cid" ;;
            reset) exec docker rm --force --volumes "$cid" ;;
        esac
        ;;
    *) echo "Unknown backend phase: $RGF_PHASE" >&2; exit 1 ;;
esac
