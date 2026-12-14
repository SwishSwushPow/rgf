#!/bin/bash
set -euo pipefail
input=$PWD
output=$1
# sendit can add image- or user-configured shares. Refuse them before
# starting the agent or fetching untrusted code.
if [[ "$output" == /mnt/result ]]; then
    manifest=/run/sendit/meta/mounts
    if [[ $(grep -c '^share ' "$manifest") != 2 ]] ||
       ! grep -Fxq "share project ro $input" "$manifest" ||
       ! grep -Fxq "share m0 rw $output" "$manifest"; then
        echo 'Unexpected sendit shares. Check image and global mounts.' >&2
        exit 1
    fi
fi
if [[ ${2:-} == login ]]; then
    cd "$HOME"
    claude auth status >/dev/null || claude auth login
    exit
fi
work=$(mktemp -d)
cd "$work"
cp "$input/request.json" .
valid_plan() {
    jq -es 'length == 1 and (.[0] | type == "object" and
    (.generated | type == "array") and (.uncertain | type == "array") and
    (.summary | type == "string") and (.evidence | type == "string") and
    (.outcome == "complete" or .outcome == "partial" or .outcome == "none" or .outcome == "failed"))' plan.json >/dev/null
}
if [[ -f "$input/agent.sh" ]]; then
    bash "$input/agent.sh" request.json "$input/prompt.md"
else
    if ! claude auth status >/dev/null; then
        echo "Claude needs authentication. Run in a terminal to log in inside the VM." >&2
        exit 1
    fi
    prompt=$(cat "$input/prompt.md")
    claude -p --dangerously-skip-permissions --max-turns 80 "$prompt" </dev/null
    if ! valid_plan; then
        claude -p --dangerously-skip-permissions --max-turns 10 \
            "$prompt
Prior attempt left missing or invalid plan.json. Repair the plan using existing work." </dev/null
    fi
fi

# Use the immutable request to resolve candidates, never agent-provided paths.
valid_plan
request=$input/request.json
revision=$(git -C repo rev-parse --verify HEAD 2>/dev/null || true)
if [[ -n "$revision" ]] && ! git -C repo diff --quiet HEAD --; then
    jq '.outcome="failed" |
        .summary += "; tracked checkout edits detected before generation"' plan.json > dirty.json
    mv dirty.json plan.json
fi
: > command.txt
if jq -e '.outcome != "failed" and (.generated | length > 0)' plan.json >/dev/null; then
    test -n "$revision"
    test -s generate.sh
    cp generate.sh command.txt
    subdir=$(jq -r '.source.path_in_vcs' "$request")
    root=$(realpath -e repo)
    base=$(realpath -e "$root/$subdir")
    [[ "$root" == "$work/repo" && ("$base" == "$root" || "$base" == "$root/"*) ]]
    jq -r --slurpfile plan plan.json '
        ($plan[0].generated | map({key:.,value:true}) | from_entries) as $paths |
        .changes | to_entries[] | select(.value.kind != "deleted" and $paths[.value.path]) |
        "\(.key)\t\(.value.path)"' "$request" > candidates
    while IFS=$'\t' read -r id path; do
        [[ "$(realpath -m "$base/$path")" == "$base/$path" ]]
        rm -f -- "$base/$path"
    done < candidates
    if (cd repo && bash -eu -o pipefail ../generate.sh) </dev/null; then
        [[ "$revision" == "$(git -C repo rev-parse --verify HEAD)" ]]
        while IFS=$'\t' read -r id path; do
            file="$base/$path"
            if [[ -f "$file" && "$(realpath -e "$file")" == "$file" ]]; then
                cp -- "$file" "$output/$id"
            fi
        done < candidates
    else
        status=$?
        jq --arg code "$status" '.outcome="failed" |
            .summary += ("; generation failed with exit " + $code)' plan.json > failed.json
        mv failed.json plan.json
    fi
fi
jq --arg rev "$revision" --rawfile cmd command.txt \
    '. + {revision:(if $rev=="" then null else $rev end),command:$cmd}' plan.json > "$output/result.json"
