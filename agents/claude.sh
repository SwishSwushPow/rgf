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
    echo "Claude needs authentication. Run in a terminal to log in inside the VM." >&2
    exit 1
fi

# The driver placed request.json in the current writable workspace.
prompt=$(cat "$2")
claude -p --dangerously-skip-permissions --max-turns 80 "$prompt" </dev/null
if ! jq --slurpfile request "$RGF_INPUT/request.json" -esf "$RGF_INPUT/plan.jq" plan.json >/dev/null; then
    claude -p --dangerously-skip-permissions --max-turns 10 \
        "$prompt
Prior attempt left missing or invalid plan.json. Repair the plan using existing work." </dev/null
fi
