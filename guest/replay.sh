#!/bin/bash
set -euo pipefail
url=$(jq -er '.source.repository' "$1")
commit=$(jq -er '.source.commit' "$1")
git init -q repo
git -C repo remote add origin "$url"
GIT_TERMINAL_PROMPT=0 git -C repo fetch --depth=1 origin "$commit"
git -C repo checkout -q --detach "$commit"
cp "$RGF_INPUT/cached.sh" generate.sh
cp "$RGF_INPUT/cached.json" plan.json
