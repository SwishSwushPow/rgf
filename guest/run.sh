#!/bin/bash
set -euo pipefail
input=$PWD
output=$1
work=$(mktemp -d)
cd "$work"
cp "$input/request.json" .
if [[ -f "$input/history" ]]; then
    RGF_ACTIVITY="$output/agent.jsonl"
else
    unset RGF_ACTIVITY
fi
RGF_ACTIVITY="${RGF_ACTIVITY:-}" RGF_INPUT="$input" bash "$input/agent.sh" request.json "$input/prompt.md"

# Use the immutable request to resolve candidates, never agent-provided paths.
jq --slurpfile request "$input/request.json" -esf "$input/plan.jq" plan.json >/dev/null
request=$input/request.json
revision=$(git -C repo rev-parse --verify HEAD 2>/dev/null || true)
if [[ -n "$revision" ]] && ! git -C repo diff --quiet HEAD --; then
    jq '.outcome="failed" |
        .summary += "; tracked checkout edits detected before verification"' plan.json > dirty.json
    mv dirty.json plan.json
fi
if jq -e 'any(.generators[]?.paths[]?; true)' plan.json >/dev/null; then
    if bash "$input/compare.sh" "$request" "$revision"; then
        cp generator.patch "$output/generator.patch"
        cp changes.json "$output/generator-changes.json"
    else
        echo "Generator comparison unavailable for these revisions or paths" >&2
    fi
fi
resolved=false
: > command.txt
if jq -e '.outcome != "failed" and (.generated + [.vendored[]?.path] | length > 0)' plan.json >/dev/null; then
    test -n "$revision"
    test -s generate.sh
    cp generate.sh command.txt
    if [[ -f "$input/history" ]]; then cp command.txt "$output/verify.sh" || echo "Could not retain script" >&2; fi
    subdir=$(jq -r '.source.path_in_vcs' "$request")
    root=$(realpath -e repo)
    base=$(realpath -e "$root/$subdir")
    [[ "$root" == "$work/repo" && ("$base" == "$root" || "$base" == "$root/"*) ]]
    jq -r --slurpfile plan plan.json '
        ($plan[0] | .generated + [.vendored[]?.path] | map({key:.,value:true}) | from_entries) as $paths |
        .changes | to_entries[] | select(.value.kind != "deleted" and $paths[.value.path]) |
        "\(.key)\t\(.value.path)"' "$request" > candidates
    while IFS=$'\t' read -r id path; do
        # Cargo packages a symlink as the file it points to, so a candidate may
        # be a link upstream. rm removes the link itself; only a linked parent
        # directory could redirect it. The copy below still requires a regular file.
        file="$base/$path"
        [[ "$(realpath -m "${file%/*}")" == "${file%/*}" ]]
        rm -f -- "$file"
    done < candidates
    # Give the script only the selected package paths, never stale source pins.
    jq '[.vendored[]?.path]' plan.json > vendored-paths.json
    provenance=$(mktemp "$work/provenance.XXXXXXXX")
    export RGF_VENDORED_PATHS="$work/vendored-paths.json" RGF_VENDORED_OUT="$provenance"
    # A shared Cargo target directory from the image can hold programs built
    # from other checkouts during the investigation. Cargo may reuse them with
    # their old source paths, so verification always starts with an empty one.
    if [[ -n "${CARGO_TARGET_DIR:-}" ]]; then
        CARGO_TARGET_DIR=$(mktemp -d)
        export CARGO_TARGET_DIR
    fi
    if (cd repo && bash -eu -o pipefail ../generate.sh) </dev/null; then
        [[ "$revision" == "$(git -C repo rev-parse --verify HEAD)" ]]
        if [[ -s "$provenance" ]]; then
            # Keep candidate membership and order fixed. Discovery must agree
            # with the plan. Replay may resolve a different dependency release.
            replay=false
            if [[ -f "$input/cached.json" ]]; then replay=true; fi
            jq -e --slurpfile records "$provenance" --argjson replay "$replay" '
                if ($records | length) != 1 or ($records[0] | type) != "array"
                then error("expected one vendored array") else . end |
                .vendored //= [] |
                ($records[0] | INDEX(.path)) as $by_path |
                (.vendored | map($by_path[.path])) as $current |
                if ($records[0] | length) != (.vendored | length) or
                   ($current | any(. == null)) or (($replay | not) and $current != .vendored)
                then error("vendored records disagree with plan")
                else .vendored = $current end' plan.json > resolved.json
            jq --slurpfile request "$request" -esf "$input/plan.jq" resolved.json >/dev/null
            mv resolved.json plan.json
            resolved=true
        fi
        while IFS=$'\t' read -r id path; do
            file="$base/$path"
            if [[ -f "$file" && "$(realpath -e "$file")" == "$file" ]]; then
                cp -- "$file" "$output/$id"
            fi
        done < candidates
    else
        status=$?
        jq --arg code "$status" '.outcome="failed" |
            .summary += ("; verification script failed with exit " + $code)' plan.json > failed.json
        mv failed.json plan.json
    fi
fi
jq --argjson resolved "$resolved" --arg rev "$revision" --rawfile cmd command.txt \
    '. + {resolved_vendored:$resolved,revision:(if $rev=="" then null else $rev end),command:$cmd}' plan.json > "$output/result.json"
