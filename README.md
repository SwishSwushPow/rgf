# review-generated-files

Compare the byte contents of two exact crates.io releases and reduce the
manual review to files that could not be reproduced or matched to an upstream dependency. The older
release is assumed to have already been reviewed.

## Run

Build with Rust 2024 and Cargo. The host needs curl and Git. The default
backend needs sendit **0.12.0** on macOS and a provisioned image named
`rust` with Rust, Git, Bash, jq, coreutils and the selected agent CLI on
the login PATH. Claude Code is the default.
Set `RGF_SENDIT_IMAGE` to select another sendit image.

```sh
cargo install --path . --locked
review-generated-files windows-sys 0.61.2 0.101.0 \
    --json review.json --diff remaining.patch --generator-diff generator.patch
```

To use Codex, install the [Codex CLI](https://developers.openai.com/codex/cli/)
in the **guest image** (`npm install -g @openai/codex` if using npm).
The adapter uses `gpt-6.3-astra` with `high` reasoning effort for both the
initial investigation and any plan repair.

```sh
review-generated-files windows-sys 0.61.2 0.101.0 --agent codex
```

To use OpenCode, provision the **guest image** with the
[OpenCode 2.5.1 CLI](https://github.com/anomalyco/opencode/releases/tag/v2.5.1)
(`npm install -g @opencode/cli@2.5.1` if using npm). The adapter checks this
version and uses the guest's [default model](https://opencode.ai/docs/models/#defaults)
unless you [select a model](#opencode-settings).

```sh
review-generated-files windows-sys 0.61.2 0.101.0 --agent opencode
```

Run from a terminal. In a fresh guest the selected agent may ask you to log in.

- Claude uses `claude auth login`.
- Codex uses [device login](https://developers.openai.com/codex/auth/#login-on-headless-devices)
  (`codex login --device-auth`). Open the displayed link in your browser and
  enter the code. Your account or workspace must allow device login. The
  adapter skips login if the guest is signed in or has `CODEX_API_KEY` set.
- OpenCode offers `opencode auth login` if it lists no accounts. Choose
  `n` to use the guest's default model without logging in. Check the guest's
  model configuration before using this option.

Host credentials stay on the host unless you supply `RGF_OPENCODE_API_KEY`.
Logging in may be necessary for every review. Model usage can incur
charges. A noninteractive run needs a usable model and any
required authentication already available in the guest.
Each review has a 1,800 second total budget including guest startup and
login. Set `--timeout SECONDS` to change it. Cleanup gets a separate budget.

### OpenCode settings

Set these variables on the host for the bundled `--agent opencode` adapter.
Leave them unset to use the guest's normal OpenCode configuration.

| Variable | Meaning |
|---|---|
| `RGF_OPENCODE_MODEL` | OpenCode's `provider/model` selector, or the server's exact model ID when a base URL is set. |
| `RGF_OPENCODE_BASE_URL` | Optional [OpenAI-compatible endpoint](https://opencode.ai/docs/models/#compatible), including the API path. Requires a model. |
| `RGF_OPENCODE_API_KEY` | Optional key for that endpoint only. A nonempty key requires a base URL. |

For example, to use a tool-capable model on an OpenAI-compatible server
reachable from the guest, replace the example URL and model ID below.

```sh
RGF_OPENCODE_BASE_URL=https://inference.example.org/v1 \
RGF_OPENCODE_MODEL=org/my-model \
review-generated-files windows-sys 0.61.2 0.101.0 --agent opencode
```

A custom endpoint skips interactive provider login. The guest's `localhost`
refers to the guest. The default sendit network blocks access to the Mac
and LAN, so these variables alone cannot reach oMLX on the host.

Only a fresh OpenCode investigation receives the settings. Claude, Codex,
custom scripts and cache replays ignore them. Use `--no-cache` to force a new run.
The host puts the key in a separate temporary input file. The adapter
redacts exact copies in OpenCode diagnostics and activity events. Guest
code can read the key and include it in other artifacts, so treat review
history as sensitive. Use a short-lived, limited key and HTTPS for
authenticated requests.

### Docker

Use `--backend docker` with a local Docker Engine running Linux containers.
The [review image](backends/Dockerfile) includes Claude Code, Codex and
OpenCode 2.5.1. Build it from the repository root.
Passing the Dockerfile on stdin keeps your checkout out of the build context.

```sh
docker build --build-arg REVIEW_UID="$(id -u)" -t rgf:latest - < backends/Dockerfile
review-generated-files windows-sys 0.61.2 0.101.0 --backend docker
```

Set `RGF_DOCKER_IMAGE` to use another local image. Reviews never pull images.
Provide the tools listed above on PATH and a writable home for the invoking
UID and GID (1000:1000 when invoked as root). The daemon must see the
temporary directories at the same paths and preserve bind mount ownership.
For Docker Desktop, set `TMPDIR` to a shared directory if necessary.
Remote daemons and user namespace remapping are unsupported.

To try Docker without agent login, add `--backend docker` to the
[scripted example](#reviewing-changes) below.

### Podman

Use `--backend podman` with rootless Podman to run each attempt in a
disposable container. On macOS, start your Podman machine and choose a
shared temporary directory such as `TMPDIR="$HOME"` for the review.

Build the same [review image](backends/Dockerfile) from the repository
root with Podman. Leave `REVIEW_UID` at its default of 1000 because the
backend maps the invoking user to UID/GID 1000 inside the container.

```sh
podman build -t localhost/rgf:latest backends
review-generated-files windows-sys 0.61.2 0.101.0 --backend podman
```

Set `RGF_PODMAN_IMAGE` to use another local image. Reviews never pull
images. Provide the tools listed above on PATH and a writable home for
UID/GID 1000.

## Inspecting a past review

After a backend run, the CLI prints the path to a private directory under
`$XDG_CACHE_HOME/rgf/reviews/<crate>/` (default `~/.cache/rgf/reviews/<crate>/`).
Each run gets its own directory, including partial reviews and cache hits.
Identical releases and `--diff-only` skip history.

- `request.json` records the release pair, source revisions and changed paths.
- `report.json` contains the findings, evidence and per-file results. Check
  `finding.evidence` for attempted setup commands and errors.
- `verify.sh`, when available, contains the verification script. Inspect
  it as text. Never run it on the host.
- `agent.jsonl` records tool calls from bundled agents when available.
  Match calls to results by ID. Codex records tool types and available
  failure flags without command text. Login, full arguments, raw tool
  output and the conversation are excluded from this event stream.

The agent may fetch official tools and historical inputs and extract
dependencies locally in the guest without sudo. It should include setup
in the script for fresh guests. An unpinned tool version can be tried and
reported as tested. The host still requires an exact byte match.

History is best effort. A failure may leave only some artifacts. Guest
files over 8 MiB are skipped. Treat these files as untrusted and potentially
sensitive, including agent descriptions and backend errors. Inspect them
before sharing. Delete old run directories when no longer needed.
`--no-history` disables this recording independently of the recipe cache.
Use both `--no-history` and `--no-cache` to disable both.

## Reviewing vendored code

Each bundled agent also checks added or modified third-party files, such as
SQLite C sources and headers bundled in a Rust crate. It identifies the
dependency release or commit and writes a script to fetch the original
files inside the guest. Only byte-identical copies leave the manual patch.
Local edits, including line ending changes, stay visible. An unresolved
origin is reported as uncertain and requires manual review.

Check the reported URL, version and original path under **Vendored sources**.
Use `--verbose` to inspect the evidence and script. The host verifies byte
equality, while the agent selects the source and checks available digests.
The comparison covers the new release only. It does not audit changes
between dependency releases.

Vendored and generated files can share a [cached recipe](#reusing-verification-scripts).
Use `--no-cache` to force discovery of newly added files.

## Reviewing generators

Review the generator summary even when every output matches. The agent maps
outputs to upstream sources, inputs, templates, configuration, dependencies
and instructions. The guest compares those literal files or directories
between both publication commits, including paths outside the packaged crate.
It may fetch the older commit from origin. External tool versions and gaps
are described by the agent, without independently comparing external repos.

The summary shows generator and input versions when known. Shared paths
appear once with all relevant roles. Use `--verbose` for investigation notes
and the paths associated with each generator. JSON retains these details.

When upstream changes are found, the CLI saves a separate temporary patch
and prints a `less` command before the crate review command. This patch
survives guest cleanup. Use `--generator-diff FILE` to choose its destination.
Paths are relative to the upstream repository root. Binary changes
are marked without embedding their contents. An empty patch means the listed
paths were unchanged. Missing paths in both trees, dirty or unavailable
revisions, different repository URLs, failed comparisons and patches over
64 MiB can leave the comparison unknown. In that case the destination is
left untouched. Check the message before opening a previous patch.

JSON includes `old_source`, `finding.generators` (see [the prompt](guest/prompt.md)),
`unmapped_outputs` (outputs with unknown generators), `cached_recipe` and `generator_comparison` (null when unavailable, otherwise
`changes` with Git status letters and repository paths). Cached details and
paths reflect the original investigation. Use `--no-cache` to rediscover them.
Discovery can miss inputs. If outputs change without corresponding upstream
changes, check the toolchain and untracked inputs. Generator findings are
advisory and do not affect the crate patch or exit status.

## Reusing verification scripts

With any bundled backend, all agents share the same verification
cache, including custom scripts selected with `--agent FILE`. A complete investigation
that reproduces every candidate byte for byte saves one recipe per crate in
`$XDG_CACHE_HOME/rgf/v1/<crate>.json` (default `~/.cache/rgf/v1/`). This
requires an HTTPS repository and a clean checkout at the recorded commit.
The recipe contains generator metadata, original vendored source records,
the Bash script, repository, crate directory and output paths. Treat the
script as untrusted.

For vendored files, the script must resolve the dependency from the current
checkout and fetch original bytes on each run. The harness passes a JSON
array of selected package paths in the file named by `RGF_VENDORED_PATHS`.
The script writes the corresponding array of source records to the file
named by `RGF_VENDORED_OUT` using the [plan format](guest/prompt.md).
The first run must agree with the investigation. A one-off script that
omits this output can still verify files but cannot seed a recipe.

On replay, `finding.vendored` reports the freshly returned URLs, versions
and paths. The original records stay in the cache. Missing or invalid
records, changed candidate sets within the script, and byte mismatches
trigger a fresh investigation. As on the first run, inspect the script
to check how it selects releases and verifies downloads. The host checks
the records and file bytes but cannot independently attest to their origin.

Recipes predating structured generator metadata trigger a fresh investigation once.
On later reviews with the same repository and crate directory, the tool
tries the script in a disposable guest at the new release's commit before
agent login. Only previously identified outputs that changed and still
exist are candidates. If at least one qualifies and all match byte for byte,
the selected agent is skipped. **New output paths stay in the manual diff.** Use
`--no-cache` to investigate from scratch without reading or updating the
cache. Delete the crate's JSON file to let the next review learn a new recipe.

Replay gets up to half the total timeout. If it fails or any output differs,
the agent starts in a fresh guest with the remaining time. Interrupts and guest
cleanup failures stop the review.

## Reviewing changes

The report lists byte-identical generated and vendored files separately from the paths
left to review. Only the latter appear in the patch. `A`, `M` and `D` mean
added, modified and deleted.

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
guest cleanup. You can delete this file when done. Use `--diff PATH` for a
specific location that persists across system temporary file cleanup.

- `--verbose` or `-v` shows backend logs, the agent's response, the investigation
  summary, evidence and generation commands.
- `--save-script generate.sh` saves the returned script verbatim for inspection
  without making it executable. Choose a new filename. If the backend returns
  no script the tool prints a notice and leaves the path empty. Treat the
  script as untrusted and keep execution inside a disposable guest.

For just the full diff, add `--diff-only`. No guest, authentication or model
is involved. Crate patches include binary changes and are relative to the
older unpacked crate root. Inspect them with `git apply --stat remaining.patch`.
JSON includes the full list and byte comparison results even for omitted paths.

To try a scripted agent without a model, run

```sh
cargo run --locked -- unicode-ident 1.0.24 1.0.27 \
    --agent examples/unicode-ident.sh --no-cache --json unicode.json --diff unicode.patch
```

This scripted adapter attempts only the main Unicode table. Expect exit 2
because it deliberately leaves test fixtures unresolved.

## Interpreting a review

The host checks both archives against SHA-256 checksums in the crates.io
sparse index. It compares regular files by path and bytes, ignoring tar
metadata such as timestamps and permissions. Unsupported archive paths or
entry types fail the review. The sorted diff includes Cargo packaging files.
Identical releases bypass the backend.

In one disposable guest the agent investigates upstream, checks out the new
release, identifies outputs and prepares generation and retrieval instructions. The guest
driver records Git HEAD, rejects tracked edits, removes candidate files,
runs the script and copies
fresh outputs. The host compares these to the newer published package after
guest shutdown. Only `matched` paths leave the patch. All other paths remain,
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
invalid plan from a bundled agent gets one repair attempt within the
same time limit.

## Trust and isolation

Use a dedicated sendit image without unrelated services, credentials or
extra host shares. The VM has internet access. Check sendit's global network
exceptions and image settings. The backend checks the sendit mount manifest
for unexpected shares before running the agent. The project is a temporary
read-only directory with the request and driver. A separate writable result
directory is discarded after the review. Only this temporary VM is stopped
and reset. After a hard crash, inspect `sendit list` for orphaned VMs.

Docker and Podman use a fresh container per attempt. Each backend mounts
only the temporary input directory (read-only) and result directory
(writable). The container shares its Linux host's kernel and uses the
runtime's default network, which can reach host and LAN services. Use a
dedicated environment for untrusted code. Check the image and runtime
configuration for secrets or extra mounts. After a hard crash, inspect
`docker ps -a --filter label=rgf.review` or `podman ps -a --filter label=rgf.review`
for leftover containers.

All bundled agents run without interactive permission prompts **inside
the guest**. Codex uses `exec --dangerously-bypass-approvals-and-sandbox`
and relies on the backend for isolation. OpenCode uses `run --standalone --auto`. Code from
the repository and agent shares a guest account and can access that
account's resources, including credentials and the output mount. Treat
agent output, command logs and generated scripts as untrusted. A byte match
does not prove an honest regeneration, correct source selection or benign
generator. This single-pass workflow cannot detect deliberate copying by
the agent or upstream code. Never run returned scripts directly on the host.

## Choosing and exporting integrations

The binary embeds the [sendit](backends/sendit.sh), [Docker](backends/docker.sh) and
[Podman](backends/podman.sh) backends and the
[Claude Code](agents/claude.sh), [Codex](agents/codex.sh) and
[OpenCode](agents/opencode.sh) agents.
Installation needs no separate script files. These commands select the same
integrations, with the third using local files from this repository.

```sh
review-generated-files unicode-ident 1.0.24 1.0.27
review-generated-files unicode-ident 1.0.24 1.0.27 --backend sendit --agent claude
review-generated-files unicode-ident 1.0.24 1.0.27 \
    --backend ./backends/sendit.sh --agent ./agents/claude.sh
```

Export any script to customize it. Export writes just the script to
stdout and requires no network, guest or authentication. The exported scripts
run with Bash, so they need no executable bit. Keep the header comments.

```sh
review-generated-files --export-backend sendit > my-backend.sh
review-generated-files --export-agent claude > my-agent.sh
review-generated-files --export-agent codex > my-codex.sh
review-generated-files --export-agent opencode > my-opencode.sh
review-generated-files unicode-ident 1.0.24 1.0.27 \
    --backend ./my-backend.sh --agent ./my-agent.sh
```

You can replace just one side. For a different model inside sendit, change
the guest agent. For another runtime, change the host backend. A local
model must be reachable from the environment you select. The sendit
backend uses internet-only networking by default.

### Guest agents

`--agent FILE` selects a Bash script copied to the input directory as
`agent.sh`.
The [guest driver](guest/run.sh) invokes the script in a fresh writable
directory with two arguments, `request.json` and the absolute path to the
[task instructions](guest/prompt.md). The guest variable `RGF_INPUT` points
to the read-only input directory. Leave the Git checkout in `repo/`, the
classification in `plan.json` and any generation commands in `generate.sh`.
The driver validates the [plan shape](guest/plan.jq), clears target paths
and runs the script from the repository root. See the [scripted
example](examples/unicode-ident.sh).

If the agent needs interactive login, include `# rgf: login-v1` on line
one or two. When stdin and stdout are terminals a lifecycle backend first
runs `bash ./agent.sh --login` in the guest with terminal access. Normal
investigation runs without interactive input. Omit the marker for
noninteractive agents.

### Host backends

**Only use trusted host programs.** Never run the agent, generated script
or upstream code directly on the host. Use `./` for local backend paths.
Bare names other than `sendit`, `docker` and `podman` use executable lookup on PATH.

Each invocation gets two absolute path arguments, the request JSON and the
output directory. Put `# rgf: lifecycle-v1` on line one or two of
a Bash script. The Rust harness calls it with the same arguments and
environment paths for every phase. Keep state in files across calls.

| Variable | Meaning |
| --- | --- |
| `RGF_INPUT` | Host directory with `request.json`, `agent.sh`, `run.sh`, `compare.sh`, `plan.jq` and `prompt.md`. Share read-only. |
| `RGF_STATE` | Private temporary host directory for backend state. Keep outside guest shares. |
| `RGF_PHASE` | Current action, as listed below |

1. `start` creates the isolated environment and exposes the input directory
   read-only and the output directory writable.
2. `login` runs the optional guest login command above. Use `exec` for the
   terminal client so it receives cancellation signals.
3. `run` invokes `bash ./run.sh /guest/output/path` from the guest input
   directory. Use the guest mount path for the output directory. The shared
   driver requires Bash, Git, jq and GNU coreutils.
4. `stop` shuts down the environment. `reset` removes its disposable state.
   Both are attempted even after failed startup, interruption or timeout.
   Each gets a separate 60-second limit. Handle resources that were never
   created. Only clean up resources belonging to this review.

The harness enforces a shared deadline for startup, login and investigation.
All required phases must succeed for the host to compare outputs.

### Host backend protocol 1

The request has `protocol: 1`, `name`, `old`, `new`, `old_source` and `source` objects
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

The optional `vendored` array contains one object per comparison, e.g.
`{"path":"vendor/lib.c","source":"https://example.org/lib-1.zip","version":"1","upstream_path":"src/lib.c"}`.
Return original bytes using the same change indices as generated files.
The report counts `vendored` separately from `generated`. Both contribute
to `matched`, `mismatched` and `missing`.

The optional `generators` array uses the guest plan format. For a successful
comparison also return `generator-changes.json` (an array of objects like
`{"kind":"M","path":"tools/build.rs"}`) and `generator.patch`.

Use `complete` with at least one candidate and no uncertainty, `none`
with all path arrays empty, `partial` for unresolved work or `failed` when no
outputs can be trusted. List each path at most once. Use full commit IDs
and include the command when claiming generated or vendored files. For an unsuccessful
investigation use a null revision and explain missing inputs in the summary.
Use the optional `unreproduced` list for known generated paths that could
not be attempted. They count toward generated totals and stay in the patch.
Reserve `uncertain` for ambiguous classifications. A nonzero process exit
discards all output. Run `cargo test --locked` for
offline protocol, patch and lifecycle tests with Bash, jq and Git after
dependencies are fetched.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or
[MIT license](LICENSE-MIT), at your option.

Unless you explicitly state otherwise, any contribution intentionally
submitted for inclusion in this project by you, as defined in the Apache-2.0
license, shall be dual licensed as above, without any additional terms or
conditions.
