#!/bin/bash
# rgf: login-v1
# Runs only in the isolated guest. Keep OpenCode's server private to each call.
set -euo pipefail
if [[ $(opencode --version) != 'opencode v2.5.1' ]]; then
    echo 'Expected OpenCode 2.5.1 on the guest PATH' >&2
    exit 1
fi

if [[ $1 == --login ]]; then
    # Login starts in the input directory. A custom endpoint already has
    # its own optional credentials and needs no OpenCode account.
    if [[ -f rgf-opencode.json ]] && jq -e '.providers.rgf' rgf-opencode.json >/dev/null; then
        exit 0
    fi
    cd "$HOME"
    accounts=$(opencode auth list --standalone --format json | jq -e 'length')
    if [[ $accounts == 0 ]]; then
        read -r -p 'Log in to OpenCode? Choose n to use the guest default model without login. [Y/n] ' answer
        case "$answer" in [nN]|[nN][oO]) exit 0 ;; esac
        exec opencode auth login --standalone
    fi
    exit 0
fi

model=
if [[ -f "$RGF_INPUT/rgf-opencode.json" ]]; then
    export OPENCODE_CONFIG="$RGF_INPUT/rgf-opencode.json"
    # Select explicitly on both attempts so an unavailable model fails.
    model=$(jq -er '.model | strings | select(length > 0)' "$OPENCODE_CONFIG")
fi

# Providers can echo rejected credentials. Filter stderr before the host
# captures its tail, and filter selected event fields before logging them.
keyfile=/dev/null
if [[ -f "$RGF_INPUT/rgf-opencode.key" ]]; then
    keyfile="$RGF_INPUT/rgf-opencode.key"
fi

run_opencode() {
    if [[ $keyfile == /dev/null ]]; then
        opencode "$@"
    else
        # Keep JSON on stdout (fd 3) while piping only stderr through jq.
        {
            opencode "$@" 2>&1 >&3 |
            jq --unbuffered -Rr --rawfile key "$keyfile" 'split($key) | join("[redacted]")' >&2
        } 3>&1
    fi
}

investigate() {
    # OpenCode emits one tool_use event per finished call. Keep only the
    # call and status fields used by review history, never raw tool results.
    run_opencode run --standalone --auto --format json ${model:+--model "$model"} "$1" </dev/null |
    jq --unbuffered -Rc --rawfile key "$keyfile" '
        fromjson? | objects |
        try (if .type == "tool_use" then
            .part | objects |
            select((.id | type) == "string" and (.tool | type) == "string") |
            select(.state.status == "completed" or .state.status == "error") |
            {id,tool,description:(if .tool == "shell" then
                ((.state.input.description | strings) // null) else null end)},
            # A shell call completes even if its command fails. The result
            # then has a nonzero exit code or says how the command was killed.
            {id,failed:(.state.status == "error" or (.tool == "shell" and
                ((.state.metadata.metadata? | objects |
                    (.exit // 0) != 0 or .signal != null or .timeout == true or .killed == true)
                    // false)))}
        elif .type == "text" then {answer:(.part.text | strings)}
        elif .type == "error" then {error:(.error.message | strings)}
        else empty end) catch empty |
        if $key == "" then . else
            map_values(if type == "string" then split($key) | join("[redacted]") else . end)
        end' |
    while IFS= read -r event; do
        case "$event" in
            '{"answer":'*) jq -r '.answer' <<< "$event" ;;
            '{"error":'*) jq -r '.error' <<< "$event" >&2 ;;
            *) if [[ -n "${RGF_ACTIVITY:-}" ]]; then
                printf '%s\n' "$event" >> "$RGF_ACTIVITY" || echo "Could not log agent event" >&2
            fi ;;
        esac
    done
}

prompt=$(cat "$2")
investigate "$prompt"
if ! jq --slurpfile request "$RGF_INPUT/request.json" -esf "$RGF_INPUT/plan.jq" plan.json >/dev/null; then
    investigate "$prompt
Prior attempt left missing or invalid plan.json. Repair the plan using existing work."
fi
