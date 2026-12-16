#!/bin/bash
# Non-LLM adapter for one specific release, executed only inside the guest.
set -euo pipefail
jq -e '.name=="unicode-ident" and .new=="1.0.27" and .source.commit=="c1ac3afb721f3cea6527bc2255340a04d0de3ca0"' "$1" >/dev/null
git init -q repo
git -C repo fetch -q --depth=1 https://github.com/dtolnay/unicode-ident "$(jq -r .source.commit "$1")"
git -C repo checkout -q --detach FETCH_HEAD
cat >plan.json <<'PLAN'
{"outcome":"partial","summary":"Regenerate the Unicode identifier table only. Test fixtures not attempted.","generated":["src/tables.rs"],"uncertain":["tests/fst/xid_continue.fst","tests/fst/xid_start.fst"],"unreproduced":["tests/tables/tables.rs","tests/trie/trie.rs"],"evidence":"Instructions at the top of src/tables.rs for Unicode 18.0.0"}
PLAN
cat >generate.sh <<'SCRIPT'
curl -fsSLO https://www.unicode.org/Public/18.0.0/ucd/UCD.zip
unzip -q UCD.zip -d UCD
cargo run --manifest-path generate/Cargo.toml
SCRIPT
