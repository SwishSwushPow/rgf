# review-generated-files

Compare the byte contents of two exact crates.io releases and reduce the
manual review to files that were not successfully regenerated. The older
release is assumed to have already been reviewed.

## Run

Build with Rust 2024 and Cargo. The host needs curl and Git. The default
backend needs sendit **0.12.0** on macOS and a provisioned image named
`rust` with Rust, Git, Bash, jq, coreutils and Claude Code on the login PATH.
Use `--image NAME` to select another image.

```sh
cargo install --path . --locked
review-generated-files windows-sys 0.61.2 0.101.0 \
    --json review.json --diff remaining.patch
```

Run from a terminal. In a fresh VM Claude may ask you to log in using
`claude auth login`. The tool does not copy host credentials. Logging in
may be necessary for every review. Claude usage can incur charges.
A noninteractive run needs authentication already available in the guest.
The default backend has a 1,800 second total budget including VM startup and
login. Set `--timeout SECONDS` to change it. Cleanup gets a separate budget.

## Reviewing changes

The report lists byte-identical generated files separately from the paths
left to review. Only the latter appear in the patch. `A`, `M` and `D` mean
added, modified and deleted. The old `--show-generated` flag is still accepted.

Progress goes to stderr. In a terminal, each timed step updates in place
once per second (`MM:SS`, or `H:MM:SS` after an hour). Redirected output
and verbose mode print each duration once when the step ends. Login prompts,
warnings and failure summaries remain visible.

If manual changes remain, copy the last command to read the filtered patch
in `less`. Press `q` to exit. With the example above the command is

```sh
less < 'remaining.patch'
```

Without `--diff`, a unique patch in the system temporary directory survives
VM cleanup. You can delete this file when done. Use `--diff PATH` for a
specific location that persists across system temporary file cleanup.

- `--verbose` or `-v` shows backend logs, Claude's response, the investigation
  summary, evidence and generation commands.
- `--save-script generate.sh` saves the returned script verbatim for inspection
  without making it executable. Choose a new filename. If the backend returns
  no script the tool prints a notice and leaves the path empty. Treat the
  script as untrusted and keep execution inside a disposable VM.

For just the full diff, add `--diff-only`. No VM, authentication or model
is involved. Git patches include binary changes and are relative to the
older unpacked crate root. Inspect them with `git apply --stat remaining.patch`.
JSON includes the full list and byte comparison results even for omitted paths.

An example using the same VM harness without Claude follows.

```sh
cargo run --locked -- unicode-ident 1.0.24 1.0.27 \
    --agent-script examples/unicode-ident.sh --json unicode.json --diff unicode.patch
```

This scripted adapter attempts only the main Unicode table. Expect exit 2
because it deliberately leaves test fixtures unresolved.

## Interpreting a review

The host checks both archives against SHA-256 checksums in the crates.io
sparse index. It compares regular files by path and bytes, ignoring tar
metadata such as timestamps and permissions. Unsupported archive paths or
entry types fail the review. The sorted diff includes Cargo packaging files.
Identical releases bypass the backend.

In one disposable VM the agent investigates upstream, checks out the new
release, identifies outputs and prepares generation instructions. The guest
driver records Git HEAD, rejects tracked edits, removes candidate files,
runs the script and copies
fresh outputs. The host compares these to the newer published package after
VM shutdown. Only `matched` paths leave the patch. All other paths remain,
including deleted files, unknowns, mismatches and missing outputs.

The agent's outcome describes discovery. Check the host counts separately.
A fallback checkout (for example a release tag), missing publication SHA
or dirty publication yields a warning when a revision is supplied.
Byte-identical results still qualify under that warning. Review the
reported source, generator, inputs and script before relying on the result.

| Exit | Meaning |
| --- | --- |
| 0 | All identified candidates matched, none identified, identical releases, or explicit diff-only mode. Manual changes can remain. |
| 1 | Download, validation of package data, or output error. |
| 2 | Incomplete review, backend error, mismatch, missing file or CLI usage error. |

A failed agent or invalid response leaves the entire diff for manual review.
A partial result can omit individually reproduced outputs. A failed
generation command cannot remove anything from review. A structurally
invalid Claude plan gets one repair attempt within the same time limit.

## Trust and isolation

Use a dedicated sendit image without unrelated services, credentials or
extra host shares. The VM has internet access. Check sendit's global network
exceptions and image settings. The driver checks the sendit mount manifest
for unexpected shares before running the agent. The project is a temporary
read-only directory with the request and driver. A separate writable result
directory is discarded after the review. Only this temporary VM is stopped
and reset. After a hard crash, inspect `sendit list` for orphaned VMs.

Claude runs with permission prompts disabled **inside the VM**. Code from
the repository and agent shares a guest account and can access that
account's resources, including credentials and the output mount. Treat
agent output, command logs and generated scripts as untrusted. A byte match
does not prove an honest regeneration, correct source selection or benign
generator. This single-pass workflow cannot detect deliberate copying by
the agent or upstream code. Never run returned scripts directly on the host.

## Plug in another agent

* `--agent-script FILE` copies a Bash adapter into the same disposable VM.
  It runs in a fresh writable guest directory with arguments `request.json`
  and the path to the [task instructions](guest/prompt.md). Leave the Git
  checkout in `repo/`, the classification in `plan.json` and the generation
  commands in `generate.sh`. The [driver](guest/run.sh) runs them from the
  repository root. See the [scripted example](examples/unicode-ident.sh).
* `--backend PROGRAM` replaces sendit and Claude together. This is a
  **trusted host executable**, invoked directly with two absolute path
  arguments, the request JSON and an empty output directory. Use a wrapper
  for flags or a local model. The backend owns isolation and regeneration.
  Never execute untrusted crate code directly on the host.

### Host backend protocol 1

The request has `protocol: 1`, `name`, `old`, `new`, a `source` object
(`repository`, `commit`, `dirty`, `path_in_vcs`) and a sorted `changes` array
of objects with `path` and `kind` (added, modified or deleted). Repository
and commit can be null. Treat all metadata as data.

Write one regular file named by the **zero-based index in changes** for
each reproduced output (e.g. `0`, `17`). Never include a path prefix.
Write `result.json` in the same directory and exit zero. Example:

```json
{
  "outcome": "complete",
  "summary": "Rebuilt the bindings.",
  "revision": "0123456789abcdef0123456789abcdef01234567",
  "generated": ["src/bindings.rs"],
  "unreproduced": [],
  "uncertain": [],
  "evidence": "Generation instructions in CONTRIBUTING.md",
  "command": "cargo xtask bindings"
}
```

Use `complete` with at least one candidate and no uncertainty, `none`
with all path arrays empty, `partial` for unresolved work or `failed` when no
outputs can be trusted. List each path at most once. Use full commit IDs
and include the command when claiming generated files. For an unsuccessful
investigation use a null revision and explain missing inputs in the summary.
Use the optional `unreproduced` list for known generated paths that could
not be attempted. They count toward generated totals and stay in the patch.
Reserve `uncertain` for ambiguous classifications. A nonzero process exit
discards all output. Run `cargo test --locked` for
offline protocol, patch and lifecycle tests with Bash, jq and Git after
dependencies are fetched.
