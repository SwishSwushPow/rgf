#!/bin/bash
# rgf: login-v1
# Runs only in the isolated guest. The VM provides the sandbox.
set -euo pipefail
if [[ $1 == --login ]]; then
    cd "$HOME"
    # Status can print account details. Device login needs no browser in the VM.
    if [[ -z "${CODEX_API_KEY:-}" ]] && ! codex login status >/dev/null 2>&1; then
        exec codex login --device-auth
    fi
    exit 0
fi

investigate() {
    # The driver starts outside Git. Codex will clone upstream into ./repo.
    # Item IDs restart on each invocation, so include the attempt in history.
    codex exec --model gpt-6.3-astra -c 'model_reasoning_effort="high"' \
        --skip-git-repo-check --ephemeral --dangerously-bypass-approvals-and-sandbox \
        --json - <<< "$2" |
    jq --unbuffered -Rc --arg attempt "$1" '
        fromjson? | objects |
        try (if .type == "error" then {error:(.message | strings)}
        elif .type == "turn.failed" then {error:(.error.message | strings)}
        elif .type == "item.completed" then
            .item | objects |
            if .type == "agent_message" then {answer:(.text | strings)}
            elif .type | IN("command_execution","file_change","mcp_tool_call","collab_tool_call","web_search","tool_call") then
                ($attempt + ":" + (.id | strings)) as $id |
                {id:$id,tool:.type,description:null},
                (select(.status | IN("completed","failed","declined","interrupted")) |
                    {id:$id,failed:(.status != "completed" or (.exit_code // 0) != 0)})
            else empty end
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
investigate 1 "$prompt"
if ! jq --slurpfile request "$RGF_INPUT/request.json" -esf "$RGF_INPUT/plan.jq" plan.json >/dev/null; then
    investigate 2 "$prompt
Prior attempt left missing or invalid plan.json. Repair the plan using existing work."
fi
