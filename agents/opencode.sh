#!/bin/bash
# rgf: login-v1
# Runs only in the isolated guest. Keep OpenCode's server private to each call.
set -euo pipefail
if [[ $(opencode --version) != 'opencode v2.5.1' ]]; then
    echo 'Expected OpenCode 2.5.1 on the guest PATH' >&2
    exit 1
fi

if [[ $1 == --login ]]; then
    cd "$HOME"
    accounts=$(opencode auth list --standalone --format json | jq -e 'length')
    if [[ $accounts == 0 ]]; then
        read -r -p 'Log in to OpenCode? Choose n to use the guest default model without login. [Y/n] ' answer
        case "$answer" in [nN]|[nN][oO]) exit 0 ;; esac
        exec opencode auth login --standalone
    fi
    exit 0
fi

investigate() {
    # OpenCode emits one tool_use event per finished call. Keep only the
    # call and status fields used by review history, never raw tool results.
    opencode run --standalone --auto --format json "$1" </dev/null |
    jq --unbuffered -Rc '
        fromjson? | objects |
        try (if .type == "tool_use" then
            .part | objects |
            select((.id | type) == "string" and (.tool | type) == "string") |
            select(.state.status == "completed" or .state.status == "error") |
            {id,tool,description:(if .tool == "shell" then
                ((.state.input.description | strings) // null) else null end)},
            {id,failed:(.state.status == "error")}
        elif .type == "text" then {answer:(.part.text | strings)}
        elif .type == "error" then {error:(.error.message | strings)}
        else empty end) catch empty' |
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
