#!/bin/bash
# Called before generation, with the original request and the checked-out HEAD.
set -euo pipefail
request=$1
new=$2
old=$(jq -er --arg new "$new" '
    select(.source.commit == $new and (.source.dirty == false) and
           .old_source.dirty == false and .source.repository != null and
           .source.repository == .old_source.repository)
    | .old_source.commit | strings | select(test("^[a-fA-F0-9]{40}\\z"))' "$request")
export GIT_LITERAL_PATHSPECS=1 GIT_TERMINAL_PROMPT=0 GIT_NO_REPLACE_OBJECTS=1
if ! git -C repo cat-file -e "$old^{commit}" 2>/dev/null; then
    git -C repo fetch --depth=1 origin "$old"
fi
jq -er '[.generators[].paths[].path] | unique[]' plan.json > paths
paths=()
while IFS= read -r path; do
    paths+=("$path")
    # A missing path in both trees must never appear unchanged.
    if ! git -C repo cat-file -e "$new:$path" 2>/dev/null; then
        git -C repo cat-file -e "$old:$path"
    fi
done < paths
diff_args=(--no-ext-diff --no-textconv --no-renames "$old" "$new" -- "${paths[@]}")
git -C repo diff --name-status -z "${diff_args[@]}" |
    jq -Rs 'split("\u0000") | map(select(length > 0)) as $a | [range(0; $a|length; 2) |
        {kind:$a[.],path:$a[.+1]}]' > changes.json
git -C repo diff "${diff_args[@]}" > generator.patch
