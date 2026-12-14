#!/bin/bash
# rgf: lifecycle-v1
# Host adapter. Each phase gets the same request path and output directory.
set -euo pipefail
input=${1%/*}
output=$2
case "$RGF_PHASE" in
    start)
        if [[ $(sendit --version) != 'sendit 0.12.0' ]]; then
            echo 'Expected sendit 0.12.0' >&2
            exit 1
        fi
        image=${RGF_SENDIT_IMAGE:-rust}
        # A failed boot may already have created a VM.
        : > "$RGF_STATE/boot-requested"
        exec sendit -C "$input" run --detach --image "$image" \
            --read-only --expose-git=false --network internet \
            --mount "$output:/mnt/result:rw"
        ;;
    login|run)
        # Reject any additional user or image shares before login or agent work.
        exec sendit -C "$input" ssh bash -c '
            set -euo pipefail
            manifest=/run/sendit/meta/mounts
            if [[ $(grep -c "^share " "$manifest") != 2 ]] ||
               ! grep -Fxq "share project ro $PWD" "$manifest" ||
               ! grep -Fxq "share m0 rw /mnt/result" "$manifest"; then
                echo "Unexpected sendit shares. Check image and global mounts." >&2
                exit 1
            fi
            if [[ $1 == login ]]; then
                exec bash ./agent.sh --login
            fi
            exec bash ./run.sh /mnt/result
        ' rgf "$RGF_PHASE"
        ;;
    stop|reset)
        [[ -f "$RGF_STATE/boot-requested" ]] || exit 0
        if [[ $RGF_PHASE == stop ]]; then
            exec sendit -C "$input" stop
        fi
        exec sendit -C "$input" reset --yes
        ;;
    *) echo "Unknown backend phase: $RGF_PHASE" >&2; exit 1 ;;
esac
