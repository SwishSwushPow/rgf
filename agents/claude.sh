#!/bin/bash
# rgf: login-v1
# Runs only in the isolated guest. The optional login call has a terminal.
set -euo pipefail
if [[ $1 == --login ]]; then
    cd "$HOME"
    claude auth status >/dev/null || exec claude auth login
    exit 0
fi

if ! claude auth status >/dev/null; then
    echo "Claude needs authentication. Run in a terminal to log in inside the guest." >&2
    exit 1
fi

# The driver placed request.json in the current writable workspace.
prompt=$(cat "$2")
# Log only selected observable events. Never pipe login or raw tool results
# into history. Keep the final answer on stdout for verbose reviews.
investigate() {
    if [[ -z "${RGF_ACTIVITY:-}" ]]; then
        claude -p --dangerously-skip-permissions --max-turns "$1" "$2" </dev/null
        return
    fi
    claude -p --dangerously-skip-permissions --max-turns "$1" \
        --verbose --output-format stream-json "$2" </dev/null |
    jq --unbuffered -Rc '
        # Ignore malformed events without interrupting the investigation.
        fromjson? | objects |
        try (if .type == "assistant" then
            .message.content[]? | objects | select(.type == "tool_use") |
            select((.id | type) == "string" and (.name | type) == "string") |
            {id,tool:.name,description:(if .name == "Bash" then
                ((.input.description | strings) // null) else null end)}
        elif .type == "user" then
            .message.content[]? | objects | select(.type == "tool_result") |
            select((.tool_use_id | type) == "string" and
                (has("is_error") == false or (.is_error | type) == "boolean")) |
            {id:.tool_use_id,failed:(.is_error == true)}
        elif .type == "result" then {answer:.result}
        else empty end) catch empty' |
    while IFS= read -r event; do
        case "$event" in
            '{"answer":'*) jq -r '.answer // empty' <<< "$event" ;;
            *) printf '%s\n' "$event" >> "$RGF_ACTIVITY" || echo "Could not log agent event" >&2 ;;
        esac
    done
}
investigate 80 "$prompt"
if ! jq --slurpfile request "$RGF_INPUT/request.json" -esf "$RGF_INPUT/plan.jq" plan.json >/dev/null; then
    investigate 10 \
        "$prompt
Prior attempt left missing or invalid plan.json. Repair the plan using existing work."
fi
