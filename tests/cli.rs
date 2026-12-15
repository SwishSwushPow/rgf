// End-to-end tests with small local registry, backend and sendit stand-ins.
use flate2::{Compression, write::GzEncoder};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{fs, os::unix::fs::PermissionsExt, path::Path, process::Command};

fn script(path: &Path, body: &str) {
    fs::write(path, format!("#!/bin/sh\nset -eu\n{body}\n")).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

fn fixture() -> tempfile::TempDir {
    registry(false)
}

fn registry(with_vcs: bool) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let mut index = String::new();
    let mut releases = vec![("1.0.0", "deleted"), ("2.0.0", "added")];
    if with_vcs {
        releases.push(("3.0.0", "added"));
    }
    for (v, extra) in releases {
        let vcs = match (with_vcs, v) {
            (false, _) => "{}",
            (true, "3.0.0") => r#"{"git":{"sha1":"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"}}"#,
            _ => r#"{"git":{"sha1":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"}}"#,
        };
        let mut archive = tar::Builder::new(GzEncoder::new(vec![], Compression::fast()));
        for (path, data) in [
            (
                "Cargo.toml",
                "[package]\nrepository='https://example.org/repo'",
            ),
            (".cargo_vcs_info.json", vcs),
            (extra, "file"),
            ("generated.rs", v),
            ("other file", v),
            ("missing", v),
            ("binary", if extra == "added" { "\0new" } else { "\0old" }),
        ] {
            let mut h = tar::Header::new_gnu();
            h.set_mode(0o644);
            h.set_size(data.len() as u64);
            h.set_cksum();
            archive
                .append_data(&mut h, format!("demo-{v}/{path}"), data.as_bytes())
                .unwrap();
        }
        let bytes = archive.into_inner().unwrap().finish().unwrap();
        let hash = Sha256::digest(&bytes)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>();
        fs::write(dir.path().join(format!("demo-{v}.crate")), bytes).unwrap();
        index.push_str(&format!(
            "{}\n",
            json!({"name":"demo","vers":v,"cksum":hash})
        ));
    }
    fs::write(dir.path().join("demo"), index).unwrap();
    script(
        &dir.path().join("curl"),
        "for url do :; done; cat \"${url##*/}\"",
    );
    dir
}

fn cli(d: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_review-generated-files"));
    cmd.current_dir(d)
        .env_remove("RGF_OPENCODE_BASE_URL")
        .env_remove("RGF_OPENCODE_MODEL")
        .env_remove("RGF_OPENCODE_API_KEY")
        .env("XDG_CACHE_HOME", d.join("cache"))
        .env("PATH", format!("{}:/usr/bin:/bin", d.display()))
        .args(["demo", "1.0.0", "--json", "out.json", "--diff", "out.patch"]);
    cmd
}
fn report(d: &Path, cmd: &mut Command, code: i32) -> Value {
    let output = cmd.output().unwrap();
    assert_eq!(output.status.code(), Some(code), "{output:?}");
    serde_json::from_slice(&fs::read(d.join("out.json")).unwrap()).unwrap()
}
fn write_backend(d: &Path, body: &str) {
    fs::write(
        d.join("agent"),
        format!(
            "#!/bin/bash\n# rgf: lifecycle-v1\nset -eu\n[[ $RGF_PHASE == run ]] || exit 0\n{body}\n"
        ),
    )
    .unwrap();
}

fn backend(d: &Path, body: &str, code: i32) -> Value {
    write_backend(d, body);
    report(d, cli(d).args(["2.0.0", "--backend", "./agent"]), code)
}
const RESULT: &str = r#"{"outcome":"partial","generated":["added","generated.rs","missing"],"uncertain":["other file"],"summary":"some missing","evidence":"docs","command":"build","revision":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"}"#;
#[test]
fn compares_bytes_and_applies_filtered_binary_patch() {
    let dir = fixture();
    let d = dir.path();
    let r = backend(
        d,
        &format!(
            r#"
test -f "$1"
echo '{RESULT}' > "$2/result.json"
printf file > "$2/0"
printf '2.0.0\n' > "$2/3"
"#
        ),
        2,
    );
    assert_eq!(r["matched"], 1);
    assert_eq!(r["manual"], 5);
    assert!(r["warning"].is_string());
    let statuses = r["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| &v["status"])
        .collect::<Vec<_>>();
    assert_eq!(
        statuses,
        [
            "matched",
            "manual",
            "deleted",
            "mismatch",
            "missing",
            "uncertain"
        ]
    );
    let old = d.join("old");
    fs::create_dir(&old).unwrap();
    for (path, data) in [
        ("deleted", "file"),
        ("other file", "1.0.0"),
        ("generated.rs", "1.0.0"),
        ("missing", "1.0.0"),
        ("binary", "\0old"),
    ] {
        fs::write(old.join(path), data).unwrap();
    }
    assert!(
        Command::new("git")
            .current_dir(&old)
            .args(["apply", "../out.patch"])
            .status()
            .unwrap()
            .success()
    );
    assert!(!old.join("added").exists());
    assert!(!old.join("deleted").exists());
    assert_eq!(fs::read(old.join("binary")).unwrap(), b"\0new");
    assert_eq!(fs::read(old.join("generated.rs")).unwrap(), b"2.0.0");
}

#[test]
fn no_generation_and_no_changes_are_distinct() {
    let dir = fixture();
    let d = dir.path();
    let r = backend(
        d,
        r#"echo '{"outcome":"none","generated":[],"uncertain":[],"summary":"nothing generated","evidence":"docs","command":""}' > "$2/result.json""#,
        0,
    );
    assert_eq!(r["manual"], 6);
    let r = report(d, cli(d).args(["1.0.0", "--backend", "./nonexistent"]), 0);
    assert_eq!(r["finding"]["outcome"], "unchanged");
    assert_eq!(fs::metadata(d.join("out.patch")).unwrap().len(), 0);
}

#[test]
fn invalid_or_failed_backend_never_skips_files() {
    let dir = fixture();
    let d = dir.path();
    for body in [
        "exit 1".into(),
        "echo garbage > \"$2/result.json\"".into(),
        format!("echo '{RESULT}' > \"$2/result.json\"; ln -s /etc/hosts \"$2/0\""),
        format!(
            "echo '{}' > \"$2/result.json\"",
            RESULT.replace("added", "deleted")
        ),
        format!(
            "echo '{}' > \"$2/result.json\"",
            RESULT.replace("added", "missing")
        ),
        format!(
            "echo '{}' > \"$2/result.json\"; printf file > \"$2/0\"",
            RESULT.replace("partial", "failed")
        ),
    ] {
        let r = backend(d, &body, 2);
        assert_eq!(r["finding"]["outcome"], "failed");
        assert_eq!(r["manual"], 6);
    }
}
#[test]
fn timeout_still_stops_and_resets_only_the_temporary_vm() {
    let dir = fixture();
    let d = dir.path();
    script(
        &d.join("sendit"),
        r#"
if [ "$1" = --version ]; then echo 'sendit 0.12.0'; exit; fi
test "$1" = -C
test -f "$2/request.json"
echo "$2 $3" >> calls
if [ "$3" = ssh ]; then sleep 30; fi"#,
    );
    let r = report(d, cli(d).args(["2.0.0", "--timeout", "1"]), 2);
    assert!(
        r["finding"]["summary"]
            .as_str()
            .unwrap()
            .contains("timed out")
    );
    let calls = fs::read_to_string(d.join("calls")).unwrap();
    let root = calls.lines().next().unwrap().strip_suffix(" run").unwrap();
    assert_eq!(
        calls,
        format!("{root} run\n{root} ssh\n{root} stop\n{root} reset\n")
    );
    assert!(!Path::new(root).exists());
}
#[test]
fn checksum_failure_prevents_review() {
    let dir = fixture();
    let d = dir.path();
    fs::write(d.join("demo-2.0.0.crate"), "unexpected").unwrap();
    let o = cli(d).args(["2.0.0", "--diff-only"]).output().unwrap();
    assert!(String::from_utf8_lossy(&o.stderr).contains("checksum mismatch"));
}

#[test]
fn claude_repairs_a_malformed_plan_in_the_same_workspace() {
    let dir = fixture();
    let d = dir.path();
    // Only the no-generation branch runs here. It needs Bash, jq and Git.
    script(
        &d.join("sendit"),
        r#"
if [ "$1" = --version ]; then echo 'sendit 0.12.0'; exit; fi
if [ "$3" = ssh ]; then
    cd "$2"
    exec bash ./run.sh "$2/../output"
fi"#,
    );
    script(
        &d.join("claude"),
        r#"
if [ "$1" = auth ]; then test "$2" = status; exit; fi
test "$1" = -p
test -s request.json
if [ -f plan.json ]; then
    echo '{"outcome":"none","summary":"handwritten","generated":[],"uncertain":[],"evidence":"inspected diff"}' > plan.json
else
    echo "$BAD_PLAN" > plan.json
fi"#,
    );
    for (field, value) in [
        ("source", "https://"),
        ("upstream_path", "../lib.c"),
        ("checksum", "extra"),
    ] {
        let mut plan = json!({"outcome":"complete","generated":[],"uncertain":[],"summary":"ok","evidence":"docs",
            "vendored":[{"path":"added","source":"https://example.org/lib.zip","version":"1","upstream_path":"lib.c"}]});
        plan["vendored"][0][field] = json!(value);
        let repaired = report(
            d,
            cli(d)
                .env("BAD_PLAN", plan.to_string())
                .env("TMPDIR", d)
                .arg("2.0.0"),
            0,
        );
        assert_eq!(repaired["finding"]["outcome"], "none");

        // Custom backends can bypass the guest validator.
        plan["revision"] = json!("a".repeat(40));
        plan["command"] = json!("extract");
        let rejected = backend(
            d,
            &format!(r#"echo '{plan}' > "$2/result.json"; printf file > "$2/0""#),
            2,
        );
        assert_eq!(rejected["manual"], 6);
        assert_eq!(rejected["finding"]["outcome"], "failed");
    }
    for bad in [
        "broken",
        r#"{"outcome":"complete","generated":[],"vendored":[{"path":"added"}],"uncertain":[],"summary":"ok","evidence":"docs"}"#,
        r#"{"outcome":"complete","generated":["added"],"vendored":[{"path":"added","source":"https://example.org/lib.zip","version":"1","upstream_path":"lib.c"}],"uncertain":[],"summary":"ok","evidence":"docs"}"#,
        r#"{"outcome":"complete","generated":[],"uncertain":[],"summary":"ok","evidence":"docs"}"#,
        r#"{"outcome":"none","generated":[],"uncertain":[],"unreproduced":"bad","summary":"ok","evidence":"docs"}"#,
        r#"{"outcome":"partial","generated":[],"uncertain":["deleted"],"summary":"ok","evidence":"docs"}"#,
    ] {
        let r = report(
            d,
            cli(d).env("BAD_PLAN", bad).env("TMPDIR", d).arg("2.0.0"),
            0,
        );
        assert_eq!(r["finding"]["outcome"], "none");
        assert_eq!(r["manual"], 6);
    }
}

#[test]
fn dirty_checkout_fails_before_generation_and_reports_unreproduced() {
    let dir = fixture();
    let d = dir.path();
    script(
        &d.join("sendit"),
        r#"
if [ "$1" = --version ]; then echo 'sendit 0.12.0'; exit; fi
if [ "$3" = ssh ]; then
    cd "$2"
    exec bash ./run.sh "$2/../output"
fi"#,
    );
    script(
        &d.join("adapter"),
        r#"
git init -q repo
echo original > repo/input
git -C repo add input
git -C repo -c user.name=test -c user.email=test@example.org -c commit.gpgsign=false commit -qm initial
echo edited > repo/input
echo '{"outcome":"partial","summary":"incomplete","generated":["added"],"uncertain":[],"unreproduced":["missing"],"evidence":"docs"}' > plan.json
"#,
    );
    let r = report(
        d,
        cli(d)
            .env("TMPDIR", d)
            .args(["2.0.0", "--agent", "adapter"]),
        2,
    );
    assert_eq!(r["finding"]["outcome"], "failed");
    assert!(
        r["finding"]["summary"]
            .as_str()
            .unwrap()
            .contains("tracked checkout edits")
    );
    assert_eq!(r["generated"], 2);
    assert_eq!(r["files"][4]["status"], "unreproduced");
    assert_eq!(r["manual"], 6);
}

#[test]
fn concise_review_and_explicit_details() {
    let dir = fixture();
    let d = dir.path();
    let result = json!({
        "outcome":"complete","revision":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        "generated":["generated.rs"],"uncertain":[],"summary":"agent summary",
        "command":"#!/bin/bash\necho example\n","evidence":"specific evidence"
    });
    write_backend(
        d,
        &format!(
            r#"
echo "agent transcript"
echo "agent stderr" >&2
printf '%s' '{result}' > "$2/result.json"
printf '2.0.0' > "$2/3"
"#
        ),
    );
    let run = |flags: &[&str]| {
        let out = cli(d)
            .args(["2.0.0", "--backend", "./agent"])
            .args(flags)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        (
            String::from_utf8(out.stdout).unwrap(),
            String::from_utf8(out.stderr).unwrap(),
        )
    };
    let (quiet, progress) = run(&["--save-script", "generation.sh"]);
    assert!(quiet.contains("5 of 6 files require manual review"));
    assert!(quiet.contains("WARNING"));
    assert!(quiet.contains("other file"));
    let (generated, manual) = quiet
        .split_once("5 of 6 files require manual review")
        .unwrap();
    assert!(generated.contains("Generated files (byte-identical)"));
    assert!(generated.contains("generated.rs"));
    assert!(!manual.contains("generated.rs"));
    assert!(!quiet.contains("agent transcript"));
    assert!(!quiet.contains("specific evidence"));
    assert!(!quiet.contains("echo example"));
    assert!(!progress.contains("agent stderr"));
    assert!(progress.contains("Investigating and regenerating files"));
    assert_eq!(progress.matches("Elapsed").count(), 2);
    assert!(!progress.contains(['\r', '\x1b']));
    assert!(quiet.trim_end().ends_with("less < 'out.patch'"));
    let saved = d.join("generation.sh");
    assert_eq!(fs::read_to_string(&saved).unwrap(), result["command"]);
    assert_eq!(
        fs::metadata(&saved).unwrap().permissions().mode() & 0o111,
        0
    );
    let (verbose, logs) = run(&["--verbose"]);
    assert!(verbose.contains("agent transcript"));
    assert!(verbose.contains("agent summary"));
    assert!(verbose.contains("specific evidence"));
    assert!(verbose.contains("#!/bin/bash\necho example"));
    assert!(logs.contains("agent stderr"));
    assert!(verbose.contains("generated.rs"));
    assert!(
        !fs::read_to_string(d.join("out.patch"))
            .unwrap()
            .contains("generated.rs")
    );
}

#[test]
fn final_command_reads_surviving_patch_even_with_shell_metacharacters() {
    let dir = fixture();
    let d = dir.path();
    script(&d.join("less"), "cat");
    let path = d.join("Bob's $review");
    fs::create_dir(&path).unwrap();
    for args in [vec![], vec!["--diff", "Bob's $review/changes.patch"]] {
        let out = Command::new(env!("CARGO_BIN_EXE_review-generated-files"))
            .current_dir(d)
            .env("TMPDIR", &path)
            .env("PATH", format!("{}:/usr/bin:/bin", d.display()))
            .args(["demo", "1.0.0", "2.0.0", "--diff-only"])
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        let report = String::from_utf8(out.stdout).unwrap();
        let cmd = report.lines().last().unwrap().trim();
        assert!(cmd.starts_with("less < "));
        let read = Command::new("sh")
            .current_dir(d)
            .env("PATH", format!("{}:/usr/bin:/bin", d.display()))
            .args(["-c", cmd])
            .output()
            .unwrap();
        assert!(read.status.success(), "{read:?}");
        assert!(
            String::from_utf8(read.stdout)
                .unwrap()
                .contains("diff --git a/generated.rs b/generated.rs")
        );
    }
    let unchanged = cli(d)
        .args(["1.0.0", "--save-script", "none.sh"])
        .output()
        .unwrap();
    assert!(unchanged.status.success());
    assert!(!String::from_utf8_lossy(&unchanged.stdout).contains("less <"));
    assert!(!d.join("none.sh").exists());
}

#[test]
fn rejects_aliases_before_starting_the_backend() {
    let dir = fixture();
    let d = dir.path();
    std::os::unix::fs::symlink(d, d.join("alias")).unwrap();
    fs::write(d.join("agent"), "# rgf: lifecycle-v1\ntouch started\n").unwrap();
    for path in ["./out.patch", "alias/out.patch", "./out.json"] {
        let out = cli(d)
            .args(["2.0.0", "--backend", "./agent", "--save-script", path])
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(1));
        assert!(String::from_utf8_lossy(&out.stderr).contains("distinct output paths"));
    }
    std::os::unix::fs::symlink("out.patch", d.join("out.json")).unwrap();
    let out = cli(d)
        .args(["2.0.0", "--backend", "./agent"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("dangling JSON symlink"));
    assert!(!d.join("started").exists());
    assert!(!d.join("out.patch").exists());
}

fn export(d: &Path, kind: &str, name: &str) -> Vec<u8> {
    let out = Command::new(env!("CARGO_BIN_EXE_review-generated-files"))
        .current_dir(d)
        .env("PATH", "")
        .args([kind, name])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    assert!(out.stderr.is_empty());
    out.stdout
}

#[test]
fn default_named_and_exported_scripts_are_interchangeable() {
    let dir = fixture();
    let d = dir.path();
    let backend = export(d, "--export-backend", "sendit");
    let agent = export(d, "--export-agent", "claude");
    assert_eq!(backend, include_bytes!("../backends/sendit.sh"));
    assert_eq!(agent, include_bytes!("../agents/claude.sh"));
    fs::write(d.join("my backend"), backend).unwrap();
    fs::write(d.join("my agent"), agent).unwrap();
    script(
        &d.join("sendit"),
        r#"
if [ "$1" = --version ]; then echo 'sendit 0.12.0'; exit; fi
test "$1" = -C
cmp "$2/agent.sh" 'my agent'
echo "$3" >> phases
case "$3" in
    run) test "$5" = --image; echo "$6" > image ;;
    ssh) cd "$2"; exec bash ./run.sh "$2/../output" ;;
esac"#,
    );
    script(
        &d.join("claude"),
        r#"
if [ "$1" = auth ]; then test "$2" = status; exit; fi
test "$1" = -p
test -f request.json
echo '{"outcome":"none","summary":"handwritten","generated":[],"uncertain":[],"evidence":"docs"}' > plan.json
"#,
    );
    for args in [
        vec![],
        vec!["--backend", "sendit", "--agent", "claude"],
        vec!["--backend", "./my backend", "--agent", "./my agent"],
    ] {
        fs::write(d.join("phases"), "").unwrap();
        let mut cmd = cli(d);
        cmd.env_remove("RGF_SENDIT_IMAGE")
            .env("TMPDIR", d)
            .arg("2.0.0")
            .args(&args);
        let expected = if args.is_empty() {
            "rust"
        } else {
            cmd.env("RGF_SENDIT_IMAGE", "custom");
            "custom"
        };
        let r = report(d, &mut cmd, 0);
        assert_eq!(
            fs::read_to_string(d.join("image")).unwrap().trim(),
            expected
        );
        assert_eq!(r["finding"]["outcome"], "none");
        assert_eq!(
            fs::read_to_string(d.join("phases")).unwrap(),
            "run\nssh\nstop\nreset\n"
        );
    }
}

#[test]
fn accepts_lifecycle_marker_after_a_long_first_line() {
    let dir = fixture();
    let d = dir.path();
    let comment = "#".repeat(2048);
    fs::write(d.join("backend"), format!("{comment}\n# rgf: lifecycle-v1\n[[ $RGF_PHASE == run ]] || exit 0\necho '{RESULT}' > \"$2/result.json\"\n")).unwrap();
    let r = report(d, cli(d).args(["2.0.0", "--backend", "./backend"]), 2);
    assert_eq!(r["finding"]["outcome"], "partial");
}

#[test]
fn rejects_unmarked_backend_without_running_it() {
    let dir = fixture();
    let d = dir.path();
    script(&d.join("backend"), "touch started");
    let out = cli(d)
        .args(["2.0.0", "--backend", "./backend"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stdout).contains("lifecycle-v1"));
    assert!(!d.join("started").exists());
}

#[test]
fn custom_lifecycle_can_use_an_independent_agent_and_always_attempts_cleanup() {
    let dir = fixture();
    let d = dir.path();
    // Simulate the transport only. This fixture uses no external code.
    fs::write(
        d.join("backend"),
        r#"#!/bin/bash
# rgf: lifecycle-v1
set -eu
echo "$RGF_PHASE" >> phases
test "$1" = "$RGF_INPUT/request.json"
case "$RGF_PHASE" in
    start) touch "$RGF_STATE/session"; test -z "${FAIL_START:-}" ;;
    run) cd "$RGF_INPUT"; exec bash run.sh "$2" ;;
    stop) test -f "$RGF_STATE/session" ;;
    reset) test -z "${FAIL_RESET:-}" ;;
esac
"#,
    )
    .unwrap();
    fs::write(d.join("agent.sh"),r#"
test -s "$1" && test -s "$2" || exit 1
echo '{"outcome":"none","summary":"custom agent","generated":[],"uncertain":[],"evidence":"docs"}' > plan.json
"#).unwrap();
    for (flag, code, phases) in [
        ("", 0, "start\nrun\nstop\nreset\n"),
        ("FAIL_START", 2, "start\nstop\nreset\n"),
        ("FAIL_RESET", 2, "start\nrun\nstop\nreset\n"),
    ] {
        fs::write(d.join("phases"), "").unwrap();
        let mut cmd = cli(d);
        cmd.env("TMPDIR", d)
            .args(["2.0.0", "--backend", "./backend", "--agent", "./agent.sh"]);
        if !flag.is_empty() {
            cmd.env(flag, "1");
        }
        let r = report(d, &mut cmd, code);
        assert_eq!(fs::read_to_string(d.join("phases")).unwrap(), phases);
        if code == 0 {
            assert_eq!(r["finding"]["summary"], "custom agent");
        } else {
            assert_eq!(r["finding"]["outcome"], "failed");
        }
    }
}

fn mock_guest(d: &Path) {
    script(
        &d.join("sendit"),
        r#"
if [ "$1" = --version ]; then echo 'sendit 0.12.0'; exit; fi
if [ "$3" = ssh ]; then
    export FIXTURE=$PWD
    cd "$2"
    if test -f cached.json; then
        test ! -e rgf-opencode.json
        test ! -e rgf-opencode.key
    fi
    exec bash ./run.sh "$2/../output"
fi"#,
    );
    script(
        &d.join("git"),
        r#"
case "$*" in
    "init -q repo") mkdir repo; echo replay >> "$FIXTURE/calls" ;;
    "-C repo checkout -q --detach "*) echo "$6" > repo/revision ;;
    "-C repo rev-parse --verify HEAD")
        if test -f repo/revision; then cat repo/revision; else jq -r .source.commit request.json; fi ;;
    "-C repo "*) ;;
    *) exec /usr/bin/git "$@" ;;
esac"#,
    );
    // The guest uses GNU realpath. These fixture paths contain no links.
    script(
        &d.join("realpath"),
        r#"
case "$2" in
    /*) echo "${2%/}" ;;
    *) echo "$PWD/$2" ;;
esac"#,
    );
}

#[test]
fn one_off_vendored_checks_do_not_seed_recipes() {
    let dir = registry(true);
    let d = dir.path();
    mock_guest(d);
    script(
        &d.join("claude"),
        r#"
if [ "$1" = auth ]; then exit; fi
mkdir repo
printf file > repo/added
echo '{"outcome":"complete","generated":[],"vendored":[{"path":"added","source":"https://example.org/lib.zip","version":"1","upstream_path":"lib.c"}],"uncertain":[],"summary":"bundled library","evidence":"version in build script"}' > plan.json
if test "$MIXED" = yes; then
    jq '.generated = ["generated.rs"]' plan.json > mixed.json
    mv mixed.json plan.json
fi
echo 'test ! -e added
if test "$MIXED" = yes; then printf 2.0.0 > generated.rs; fi
printf "%s" "$ORIGINAL" > added' > generate.sh"#,
    );
    for (original, mixed, code, status) in [
        ("file", false, 0, "matched"),
        ("file", true, 0, "matched"),
        ("different", true, 2, "mismatch"),
    ] {
        let r = report(
            d,
            cli(d)
                .env("TMPDIR", d)
                .env("ORIGINAL", original)
                .env("MIXED", if mixed { "yes" } else { "no" })
                .arg("2.0.0"),
            code,
        );
        assert_eq!(r["generated"], usize::from(mixed));
        assert_eq!(r["matched"], usize::from(mixed) + usize::from(code == 0));
        assert_eq!(
            fs::read_to_string(d.join("out.patch"))
                .unwrap()
                .contains("b/generated.rs"),
            !mixed
        );
        assert_eq!(r["vendored"], 1);
        assert_eq!(r["files"][0]["status"], status);
        assert_eq!(
            fs::read_to_string(d.join("out.patch"))
                .unwrap()
                .contains("b/added"),
            code == 2
        );
        assert!(!d.join("cache/rgf/v1/demo.json").exists());
    }
}

fn agent_activity(d: &Path) -> Vec<Value> {
    let history = fs::read_dir(d.join("cache/rgf/reviews/demo"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let log = fs::read_to_string(history.join("agent.jsonl")).unwrap();
    log.lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

#[test]
fn exported_codex_uses_device_login_only_when_needed() {
    let dir = fixture();
    let d = dir.path();
    let agent = export(d, "--export-agent", "codex");
    assert_eq!(agent, include_bytes!("../agents/codex.sh"));
    fs::write(d.join("agent.sh"), agent).unwrap();
    script(
        &d.join("codex"),
        r#"
case "$*" in
    "login status") echo private >&2; test -f configured ;;
    "login --device-auth") echo login >> calls; touch configured ;;
    *) exit 1 ;;
esac"#,
    );
    for key in ["guest-key", "", ""] {
        let out = Command::new("bash")
            .current_dir(d)
            .env("HOME", d)
            .env("PATH", format!("{}:/usr/bin:/bin", d.display()))
            .env("CODEX_API_KEY", key)
            .args(["agent.sh", "--login"])
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        assert!(out.stdout.is_empty() && out.stderr.is_empty());
        if !key.is_empty() {
            assert!(!d.join("calls").exists());
        }
    }
    assert_eq!(fs::read_to_string(d.join("calls")).unwrap(), "login\n");
}

#[test]
fn codex_repairs_in_place_and_filters_activity_across_attempts() {
    let dir = registry(true);
    let d = dir.path();
    mock_guest(d);
    script(
        &d.join("codex"),
        r#"
test "$1 $2 $3" = "exec --model gpt-6.3-astra"
test "$4" = "-c"
test "$5" = 'model_reasoning_effort="high"'
shift 5
test "$*" = "--skip-git-repo-check --ephemeral --dangerously-bypass-approvals-and-sandbox --json -"
test -s request.json
prompt=$(cat)
if [ ! -f plan.json ]; then
    test "$prompt" = "$(cat "$RGF_INPUT/prompt.md")"
    mkdir repo
    echo '{}' > plan.json
    cat <<'EVENTS'
invalid line
{"type":"item.started","item":{"id":"item_0","type":"command_execution","command":"secret"}}
{"type":"item.completed","item":{"id":"item_0","type":"command_execution","command":"secret","aggregated_output":"secret","exit_code":1,"status":"failed"}}
{"type":"item.completed","item":{"id":"item_1","type":"reasoning","text":"secret"}}
EVENTS
    exit
fi
case "$prompt" in *"Repair the plan"*) ;; *) exit 1 ;; esac
test -d repo
echo '{"outcome":"complete","summary":"generated","generated":["generated.rs"],"uncertain":[],"evidence":"docs"}' > plan.json
echo 'printf 2.0.0 > generated.rs' > generate.sh
cat <<'EVENTS'
{"type":"item.completed","item":{"id":"item_0","type":"file_change","changes":[{"path":"secret"}],"status":"completed"}}
{"type":"item.completed","item":{"id":"item_1","type":"agent_message","text":"Codex finished"}}
EVENTS"#,
    );
    let out = cli(d)
        .env("TMPDIR", d)
        .args(["2.0.0", "--agent", "codex", "-v"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("Codex finished") && !stdout.contains("secret"));
    assert_eq!(
        agent_activity(d),
        vec![
            json!({"id":"1:item_0","tool":"command_execution","description":null}),
            json!({"id":"1:item_0","failed":true}),
            json!({"id":"2:item_0","tool":"file_change","description":null}),
            json!({"id":"2:item_0","failed":false}),
        ]
    );
    let replay = report(d, cli(d).env("TMPDIR", d).arg("2.0.0"), 0);
    assert_eq!(replay["cached_recipe"], true);
    assert_eq!(replay["matched"], 1);
}

#[test]
fn codex_failure_keeps_the_diff_even_with_a_valid_plan() {
    let dir = registry(true);
    let d = dir.path();
    mock_guest(d);
    script(
        &d.join("codex"),
        r#"
test "$1" = exec
test -z "$RGF_ACTIVITY"
echo '{"outcome":"none","summary":"none","generated":[],"uncertain":[],"evidence":"docs"}' > plan.json
echo '{"type":"turn.failed","error":{"message":"Model unavailable"}}'
exit 1"#,
    );
    let r = report(
        d,
        cli(d)
            .env("TMPDIR", d)
            .args(["2.0.0", "--agent", "codex", "--no-history"]),
        2,
    );
    assert!(
        r["finding"]["summary"]
            .as_str()
            .unwrap()
            .contains("Model unavailable")
    );
    assert_eq!(r["manual"], r["files"].as_array().unwrap().len());
    assert!(!d.join("cache/rgf").exists());
}

#[test]
fn exported_opencode_checks_guest_version_and_logs_in_only_when_needed() {
    let dir = fixture();
    let d = dir.path();
    let agent = export(d, "--export-agent", "opencode");
    assert_eq!(agent, include_bytes!("../agents/opencode.sh"));
    fs::write(d.join("agent.sh"), agent).unwrap();
    script(
        &d.join("opencode"),
        r#"
case "$*" in
    --version) echo "opencode v$VERSION" ;;
    "auth list --standalone --format json") echo "$ACCOUNTS" ;;
    "auth login --standalone") echo login >> calls ;;
    *) exit 1 ;;
esac"#,
    );
    let login = |version: &str, accounts: &str, answer: &str| {
        Command::new("bash")
            .current_dir(d)
            .env("HOME", d)
            .env("PATH", format!("{}:/usr/bin:/bin", d.display()))
            .env("VERSION", version)
            .env("ACCOUNTS", accounts)
            .env("ANSWER", answer)
            .args(["-c", r#"bash agent.sh --login <<< "$ANSWER""#])
            .output()
            .unwrap()
    };
    assert!(!login("1.0.0", "[]", "y").status.success());
    assert!(login("2.5.1", "[]", "n").status.success());
    assert!(!d.join("calls").exists());
    assert!(login("2.5.1", "[]", "y").status.success());
    let configured = login("2.5.1", r#"[{"name":"private"}]"#, "y");
    assert!(configured.status.success());
    assert!(configured.stdout.is_empty() && configured.stderr.is_empty());
    assert_eq!(fs::read_to_string(d.join("calls")).unwrap(), "login\n");
}

#[test]
fn opencode_uses_explicit_models_and_optional_endpoint_credentials() {
    let dir = registry(true);
    let d = dir.path();
    mock_guest(d);
    script(
        &d.join("opencode"),
        r#"
if [ "$1" = --version ]; then echo 'opencode v2.5.1'; exit; fi
test "$1" = run
test "$6" = --model
test "$7" = "$(jq -er .model "$OPENCODE_CONFIG")"
test "$OPENCODE_CONFIG" = "$RGF_INPUT/rgf-opencode.json"
test -z "${RGF_OPENCODE_BASE_URL-}${RGF_OPENCODE_MODEL-}${RGF_OPENCODE_API_KEY-}"
key="$RGF_INPUT/rgf-opencode.key"
if [ "$CASE" = native ]; then
    test "$7" = 'provider/org/coder'
    jq -e 'has("providers") | not' "$OPENCODE_CONFIG"
    test ! -e "$key"
else
    test "$7" = rgf/review
    jq -e '.providers.rgf |
        .package == "@opencode/ai/providers/openai-compatible" and
        .settings.baseURL == "https://example.org/v1" and
        .models.review.modelID == "org/my-model" and
        .models.review.capabilities.tools' "$OPENCODE_CONFIG"
    if [ "$CASE" = keyed ]; then
        jq -e '.providers.rgf.settings.apiKey == "{file:./rgf-opencode.key}"' "$OPENCODE_CONFIG"
        test "$(cat "$key")" = 'private-test-key'
        if grep -q private-test-key "$OPENCODE_CONFIG" request.json; then exit 1; fi
    else
        jq -e '.providers.rgf.settings | has("apiKey") | not' "$OPENCODE_CONFIG"
        test ! -e "$key"
    fi
    # The login phase runs from the input directory and must skip auth.
    (cd "$RGF_INPUT" && bash ./agent.sh --login)
fi
case "$8" in
    *"Repair the plan"*) echo '{"outcome":"none","summary":"ok","generated":[],"uncertain":[],"evidence":"docs"}' > plan.json ;;
    *) echo '{}' > plan.json ;;
esac"#,
    );
    for mode in ["native", "keyed", "anonymous"] {
        let mut cmd = cli(d);
        cmd.env("TMPDIR", d)
            .env("CASE", mode)
            .args(["2.0.0", "--agent", "opencode"]);
        if mode == "native" {
            cmd.env("RGF_OPENCODE_MODEL", "provider/org/coder");
        } else {
            cmd.env("RGF_OPENCODE_BASE_URL", "https://example.org/v1/")
                .env("RGF_OPENCODE_MODEL", "org/my-model");
        }
        if mode == "keyed" {
            cmd.env("RGF_OPENCODE_API_KEY", "private-test-key");
        }
        let r = report(d, &mut cmd, 0);
        assert_eq!(r["finding"]["outcome"], "none");
        assert!(!r.to_string().contains("private-test-key"));
    }
}

#[test]
fn invalid_opencode_settings_fail_before_startup_and_only_for_opencode() {
    let dir = registry(true);
    let d = dir.path();
    script(&d.join("sendit"), "touch started; exit 1");
    for (name, value) in [
        ("RGF_OPENCODE_API_KEY", "private-test-key"),
        ("RGF_OPENCODE_BASE_URL", "https://example.org/v1"),
        ("RGF_OPENCODE_MODEL", "{file:/etc/hosts}"),
    ] {
        let r = report(
            d,
            cli(d)
                .env(name, value)
                .args(["2.0.0", "--agent", "opencode"]),
            2,
        );
        assert!(r["finding"]["summary"].as_str().unwrap().contains(name));
        assert!(!r.to_string().contains("private-test-key"));
        assert!(!d.join("started").exists());
    }
    mock_guest(d);
    let body = r#"
test -z "${RGF_OPENCODE_API_KEY-}"
test ! -e "$RGF_INPUT/rgf-opencode.key"
test ! -e "$RGF_INPUT/rgf-opencode.json"
echo '{"outcome":"none","summary":"ok","generated":[],"uncertain":[],"evidence":"docs"}' > plan.json"#;
    script(
        &d.join("claude"),
        &format!("if [ \"$1\" = auth ]; then exit; fi\n{body}"),
    );
    script(&d.join("codex"), body);
    fs::write(d.join("custom.sh"), format!("set -eu\n{body}")).unwrap();
    for agent in ["claude", "codex", "./custom.sh"] {
        report(
            d,
            cli(d)
                .env("TMPDIR", d)
                .env("RGF_OPENCODE_API_KEY", "private-test-key")
                .args(["2.0.0", "--agent", agent]),
            0,
        );
    }
}

#[test]
fn opencode_redacts_keys_echoed_by_a_failing_provider() {
    let dir = registry(true);
    let d = dir.path();
    mock_guest(d);
    script(
        &d.join("opencode"),
        r#"
if [ "$1" = --version ]; then echo 'opencode v2.5.1'; exit; fi
echo 'rejected private-test-key' >&2
echo '{"type":"text","part":{"text":"response private-test-key"}}'
echo '{"type":"tool_use","part":{"id":"a","tool":"shell","state":{"status":"error","input":{"description":"test private-test-key"}}}}'
echo '{"type":"error","error":{"message":"invalid private-test-key"}}'
exit 1"#,
    );
    for verbose in [false, true] {
        let mut cmd = cli(d);
        cmd.env("TMPDIR", d)
            .env("RGF_OPENCODE_MODEL", "coder")
            .env("RGF_OPENCODE_BASE_URL", "https://example.org/v1")
            .env("RGF_OPENCODE_API_KEY", "private-test-key")
            .args(["2.0.0", "--agent", "opencode"]);
        if verbose {
            cmd.arg("-v");
        }
        let output = cmd.output().unwrap();
        assert_eq!(output.status.code(), Some(2));
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!stdout.contains("private-test-key") && !stderr.contains("private-test-key"));
        let json = fs::read_to_string(d.join("out.json")).unwrap();
        assert!(!json.contains("private-test-key"));
        if verbose {
            assert!(stdout.contains("response [redacted]"));
            assert!(stderr.contains("rejected [redacted]"));
        } else {
            assert!(json.contains("invalid [redacted]"), "{json}");
        }
    }
    for run in fs::read_dir(d.join("cache/rgf/reviews/demo")).unwrap() {
        let path = run.unwrap().path();
        let events = fs::read_to_string(path.join("agent.jsonl")).unwrap();
        assert!(events.contains("test [redacted]"));
        for file in ["request.json", "report.json", "agent.jsonl"] {
            assert!(
                !fs::read_to_string(path.join(file))
                    .unwrap()
                    .contains("private-test-key")
            );
        }
    }
}

#[test]
fn opencode_failure_keeps_the_diff_and_does_not_seed_the_cache() {
    let dir = registry(true);
    let d = dir.path();
    mock_guest(d);
    script(
        &d.join("opencode"),
        r#"
if [ "$1" = --version ]; then echo 'opencode v2.5.1'; exit; fi
test -z "$RGF_ACTIVITY"
echo '{"type":"error","error":{"message":"Model unavailable"}}'
exit 1"#,
    );
    let r = report(
        d,
        cli(d)
            .env("TMPDIR", d)
            .args(["2.0.0", "--agent", "opencode", "--no-history"]),
        2,
    );
    assert!(
        r["finding"]["summary"]
            .as_str()
            .unwrap()
            .contains("Model unavailable")
    );
    assert_eq!(r["manual"], r["files"].as_array().unwrap().len());
    assert!(!d.join("cache/rgf").exists());
}

#[test]
fn opencode_repairs_plans_filters_history_and_shares_recipes_with_other_agents() {
    let dir = registry(true);
    let d = dir.path();
    mock_guest(d);
    script(
        &d.join("opencode"),
        r#"
if [ "$1" = --version ]; then echo 'opencode v2.5.1'; exit; fi
test "$1 $2 $3 $4 $5" = "run --standalone --auto --format json"
test -s request.json
echo opencode >> "$FIXTURE/calls"
if [ ! -f plan.json ]; then
    test "$6" = "$(cat "$RGF_INPUT/prompt.md")"
    echo '{}' > plan.json
    echo '{"type":"tool_use","part":{"id":"a","tool":"shell","state":{"status":"error","input":{"description":"Check tool","command":"secret"},"error":"secret"}}}'
    exit
fi
case "$6" in *"Repair the plan"*) ;; *) exit 1 ;; esac
mkdir repo
echo '{"outcome":"complete","summary":"generated","generated":["generated.rs"],"uncertain":[],"evidence":"docs"}' > plan.json
echo 'printf 2.0.0 > generated.rs' > generate.sh
cat <<'EVENTS'
invalid line
{"type":"tool_use","part":{"id":"b","tool":"read","state":{"status":"completed","output":"secret"}}}
{"type":"tool_use","part":{"id":"c","tool":"shell","state":{"status":"completed","output":"secret","metadata":{"metadata":{"status":"completed","truncated":false,"exit":0}}}}}
{"type":"tool_use","part":{"id":"d","tool":"shell","state":{"status":"completed","output":"secret","metadata":{"metadata":{"status":"completed","truncated":false,"exit":3}}}}}
{"type":"tool_use","part":{"id":"e","tool":"shell","state":{"status":"completed","output":"secret","metadata":{"metadata":{"status":"completed","truncated":false,"signal":"SIGKILL"}}}}}
{"type":"tool_use","part":{"id":"f","tool":"shell","state":{"status":"completed","output":"secret","metadata":{"metadata":{"status":"running","truncated":false,"shellID":"secret"}}}}}
{"type":"text","part":{"text":"OpenCode finished"}}
EVENTS"#,
    );
    let output = cli(d)
        .env("TMPDIR", d)
        .args(["2.0.0", "--agent", "opencode", "-v"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("OpenCode finished") && !stdout.contains("secret"));
    assert_eq!(
        agent_activity(d),
        vec![
            json!({"id":"a","tool":"shell","description":"Check tool"}),
            json!({"id":"a","failed":true}),
            json!({"id":"b","tool":"read","description":null}),
            json!({"id":"b","failed":false}),
            json!({"id":"c","tool":"shell","description":null}),
            json!({"id":"c","failed":false}),
            json!({"id":"d","tool":"shell","description":null}),
            json!({"id":"d","failed":true}),
            json!({"id":"e","tool":"shell","description":null}),
            json!({"id":"e","failed":true}),
            json!({"id":"f","tool":"shell","description":null}),
            json!({"id":"f","failed":false}),
        ]
    );

    // OpenCode's script only reproduces 2.0.0. A mismatch on 3.0.0 must
    // invoke the selected custom agent and cache its replacement script.
    fs::write(d.join("custom.sh"), r#"
echo custom >> "$FIXTURE/calls"
mkdir repo
echo '{"outcome":"complete","summary":"generated","generated":["generated.rs"],"uncertain":[],"evidence":"docs"}' > plan.json
echo 'jq -jr .new ../request.json > generated.rs' > generate.sh
"#).unwrap();
    for (version, agent, cached) in [
        ("2.0.0", "./custom.sh", true),
        ("3.0.0", "./custom.sh", false),
        ("3.0.0", "opencode", true),
        ("3.0.0", "claude", true),
    ] {
        let r = report(
            d,
            cli(d)
                .env("TMPDIR", d)
                .env("RGF_OPENCODE_API_KEY", "unused-on-replay")
                .args([version, "--agent", agent]),
            0,
        );
        assert_eq!(r["cached_recipe"], cached);
        assert_eq!(r["matched"], 1);
    }
    assert_eq!(
        fs::read_to_string(d.join("calls")).unwrap(),
        "opencode\nopencode\nreplay\nreplay\ncustom\nreplay\nreplay\n"
    );
}

#[test]
fn cached_script_skips_claude_only_after_byte_verification() {
    let dir = registry(true);
    let d = dir.path();
    mock_guest(d);
    script(
        &d.join("claude"),
        r#"
if [ "$1" = auth ]; then exit; fi
echo agent >> "$FIXTURE/calls"
mkdir repo
echo '{"outcome":"complete","summary":"generated","generators":[{"name":"tool","version":"2","source_kind":"external","repository":"https://example.org/tool","inputs":[{"name":"Unicode","version":"18"}],"details":"local","paths":[{"role":"source","path":"tool"}],"outputs":["generated.rs"]}],"generated":["generated.rs"],"uncertain":[],"evidence":"docs"}' > plan.json
echo 'jq -jr .new ../request.json > generated.rs' > generate.sh"#,
    );
    let run = |version: &str, extra: &[&str]| {
        let r = report(d, cli(d).arg(version).args(extra), 0);
        assert_eq!(r["matched"], 1);
        assert_eq!(r["finding"]["generators"][0]["name"], "tool");
        assert_eq!(r["finding"]["generators"][0]["inputs"][0]["version"], "18");
        assert_eq!(r["generator_comparison"]["changes"], json!([]));
        assert!(r["manual"].as_u64().unwrap() > 0);
    };
    run("2.0.0", &[]);
    run("3.0.0", &[]);
    let path = d.join("cache/rgf/v1/demo.json");
    let original = fs::read_to_string(&path).unwrap();
    // A mixed recipe can also run when only its generated output changed.
    let mut mixed: Value = serde_json::from_str(&original).unwrap();
    mixed["vendored"] = json!([{"path":"Cargo.toml","source":"https://example.org/lib.zip","version":"1","upstream_path":"lib.c"}]);
    let command = mixed["command"].as_str().unwrap().to_owned();
    for records in ["[]", &mixed["vendored"].to_string()] {
        mixed["command"] = json!(format!(
            "{command}\njq -e 'length == 0' \"$RGF_VENDORED_PATHS\"\necho '{records}' > \"$RGF_VENDORED_OUT\""
        ));
        fs::write(&path, mixed.to_string()).unwrap();
        run("3.0.0", &[]);
    }
    assert_eq!(fs::read_to_string(&path).unwrap(), original);
    let mut legacy: Value = serde_json::from_str(&original).unwrap();
    legacy
        .as_object_mut()
        .unwrap()
        .remove("structured_metadata");
    fs::write(&path, legacy.to_string()).unwrap();
    run("2.0.0", &[]);
    assert_eq!(fs::read_to_string(&path).unwrap(), original);
    fs::write(
        &path,
        original.replace("jq -jr .new ../request.json", "printf stale"),
    )
    .unwrap();
    run("3.0.0", &[]);
    assert_eq!(fs::read_to_string(&path).unwrap(), original);
    run("3.0.0", &["--no-cache"]);
    assert_eq!(
        fs::read_to_string(d.join("calls")).unwrap(),
        "agent\nreplay\nreplay\nreplay\nagent\nagent\nreplay\nagent\nagent\n"
    );
}

#[test]
fn interrupt_during_cleanup_still_resets_and_fails_review() {
    let dir = fixture();
    let d = dir.path();
    fs::write(d.join("agent"), r#"# rgf: lifecycle-v1
case "$RGF_PHASE" in
run) echo '{"outcome":"none","summary":"ok","generated":[],"uncertain":[],"evidence":"docs","command":""}' > "$2/result.json";;
stop) kill -INT "$PPID";;
reset) touch reset-done;;
esac"#).unwrap();
    let r = report(d, cli(d).args(["2.0.0", "--backend", "./agent"]), 2);
    assert!(d.join("reset-done").exists());
    assert_eq!(r["finding"]["summary"], "review interrupted");
}

#[test]
fn output_names_follow_filesystem_case_rules() {
    let dir = fixture();
    let d = dir.path();
    fs::write(d.join("probe"), "").unwrap();
    let insensitive = d.join("PROBE").exists();
    let out = Command::new(env!("CARGO_BIN_EXE_review-generated-files"))
        .current_dir(d)
        .env("PATH", format!("{}:/usr/bin:/bin", d.display()))
        .args([
            "demo",
            "1.0.0",
            "2.0.0",
            "--diff-only",
            "--json",
            "result",
            "--diff",
            "RESULT",
        ])
        .output()
        .unwrap();
    if insensitive {
        assert!(String::from_utf8_lossy(&out.stderr).contains("distinct output paths"));
        assert!(!d.join("result").exists());
    } else {
        assert!(out.status.success());
        assert!(
            fs::read_to_string(d.join("result"))
                .unwrap()
                .starts_with('{')
        );
        assert!(
            fs::read_to_string(d.join("RESULT"))
                .unwrap()
                .starts_with("diff")
        );
    }
}

#[test]
fn generator_diff_uses_literal_paths_and_release_trees() {
    let dir = tempfile::tempdir().unwrap();
    let result = Command::new("bash")
        .current_dir(dir.path())
        .env("GUEST", concat!(env!("CARGO_MANIFEST_DIR"), "/guest"))
        .arg("-ec")
        .arg(r#"
git init -q repo
cd repo
git config user.name test
git config user.email test@example.org
mkdir 'tools [a]'
echo old > 'tools [a]/generate'
echo old > unrelated
git add .
git commit -qm old
old=$(git rev-parse HEAD)
echo new > 'tools [a]/generate'
echo new > unrelated
git commit -qam new
new=$(git rev-parse HEAD)
cd ..
jq -n --arg old "$old" --arg new "$new" '
{old_source:{commit:$old,repository:"local",dirty:false},
 source:{commit:$new,repository:"local",dirty:false},
 changes:[{path:"out",kind:"modified"}]}' > request.json
echo '{"outcome":"complete","summary":"ok","generated":["out"],"uncertain":[],"evidence":"docs","generators":[{"name":"tool","details":"local","outputs":["out"],"paths":[{"role":"source","path":"tools [a]"}]}]}' > plan.json
jq --slurpfile request request.json -esf "$GUEST/plan.jq" plan.json
for field in '.generators[0].inputs' '.generators'; do
    for invalid in null false; do
        jq "$field = $invalid" plan.json > invalid.json
        if jq --slurpfile request request.json -esf "$GUEST/plan.jq" invalid.json; then exit 1; fi
    done
done
bash "$GUEST/compare.sh" request.json "$new"
jq -e '. == [{"kind":"M","path":"tools [a]/generate"}]' changes.json
grep -q '^+new' generator.patch
! grep -q unrelated generator.patch
if bash "$GUEST/compare.sh" request.json "$old"; then exit 1; fi
"#).output().unwrap();
    assert!(result.status.success(), "{result:?}");
}

#[test]
fn exports_generator_patch_separately_and_preserves_unknown() {
    let dir = registry(true);
    let d = dir.path();
    let mut finding: Value = serde_json::from_str(RESULT).unwrap();
    finding["generators"] = json!([{"name":"tool","details":"local","outputs":["generated.rs"],"paths":[{"role":"source","path":"tools"}]}]);
    write_backend(
        d,
        &format!(
            r#"
echo '{finding}' > "$2/result.json"
echo '[{{"kind":"M","path":"tools/build"}}]' > "$2/generator-changes.json"
echo upstream > "$2/generator.patch"
"#
        ),
    );
    for (version, known) in [("2.0.0", true), ("3.0.0", false)] {
        let r = report(
            d,
            cli(d).args([
                version,
                "--backend",
                "./agent",
                "--generator-diff",
                "generator.patch",
            ]),
            2,
        );
        assert_eq!(r["unmapped_outputs"], json!(["added", "missing"]));
        assert_eq!(r["generator_comparison"].is_object(), known);
        assert_eq!(
            fs::read_to_string(d.join("generator.patch")).unwrap(),
            "upstream\n"
        );
    }
}

#[test]
fn concise_generator_summary_and_automatic_patch() {
    let dir = registry(true);
    let d = dir.path();
    let mut finding: Value = serde_json::from_str(RESULT).unwrap();
    finding["generators"] = json!([
        {"name":"builder","source_kind":"in_repo","directory":"tools","details":"long explanation",
         "outputs":["generated.rs"],"paths":[{"role":"source","path":"tools"}]},
        {"name":"external-tool","source_kind":"external","version":"1.2","repository":"https://example.org/tool",
         "inputs":[{"name":"Unicode","version":"18"}],"details":"external notes",
         "outputs":["added","missing"],"paths":[{"role":"instructions","path":"tools/build"}]}
    ]);
    write_backend(
        d,
        &format!(
            r#"
echo '{finding}' > "$2/result.json"
echo '[{{"kind":"M","path":"tools/build"}}]' > "$2/generator-changes.json"
echo upstream > "$2/generator.patch"
"#
        ),
    );
    for verbose in [false, true] {
        let mut cmd = cli(d);
        cmd.env("TMPDIR", d).args(["2.0.0", "--backend", "./agent"]);
        if verbose {
            cmd.arg("--verbose");
        }
        let result = cmd.output().unwrap();
        assert_eq!(result.status.code(), Some(2), "{result:?}");
        let stdout = String::from_utf8(result.stdout).unwrap();
        assert_eq!(stdout.contains("long explanation"), verbose);
        assert!(stdout.contains("in-repository (tools)"));
        assert!(stdout.contains("external-tool 1.2"));
        assert!(stdout.contains("Unicode 18"));
        assert!(stdout.contains("External generator changes not verified"));
        assert!(stdout.contains("1 output\n"));
        assert!(stdout.contains("2 outputs\n"));
        assert!(stdout.contains("Generator changes (1 file)"));
        assert!(stdout.contains("tools/build  instructions, source"));
        if !verbose {
            assert_eq!(stdout.matches("tools/build").count(), 1);
        }
        let (_, commands) = stdout.split_once("Review generator changes\n").unwrap();
        let (command, _) = commands
            .split_once("Review remaining crate changes")
            .unwrap();
        let read = Command::new("bash")
            .arg("-c")
            .arg(format!("less() {{ cat; }}\n{command}"))
            .output()
            .unwrap();
        assert!(read.status.success());
        assert_eq!(read.stdout, b"upstream\n");
    }
}

#[test]
fn vendored_replay_resolves_current_sources_and_falls_back_on_failure() {
    for mixed in [false, true] {
        let dir = registry(true);
        let d = dir.path();
        mock_guest(d);
        fs::write(d.join("lib-1.c"), "2.0.0").unwrap();
        fs::write(d.join("lib-2.c"), "3.0.0").unwrap();
        script(
            &d.join("claude"),
            r#"
if [ "$1" = auth ]; then exit; fi
echo agent >> "$FIXTURE/calls"
mkdir repo
jq -r .source.commit request.json > repo/revision
cat > generate.sh <<'SCRIPT'
case "$(cat revision)" in
    a*) version=1 ;;
    b*) version=2 ;;
    *) exit 1 ;;
esac
jq --arg v "$version" 'map({path:.,source:("https://example.org/lib-"+$v+".zip"),version:$v,upstream_path:("lib-"+$v+"/lib.c")})' "$RGF_VENDORED_PATHS" > "$RGF_VENDORED_OUT"
cp "$FIXTURE/lib-$version.c" "other file"
if test "$MIXED" = yes; then jq -jr .new ../request.json > generated.rs; fi
if test -f ../is-agent; then exit 0; fi
case "$FAULT" in
    missing) : > "$RGF_VENDORED_OUT" ;;
    invalid) echo '[]' > "$RGF_VENDORED_OUT" ;;
    mismatch) printf changed > "other file" ;;
esac
SCRIPT
touch is-agent
echo '["other file"]' > paths
(cd repo && RGF_VENDORED_PATHS=../paths RGF_VENDORED_OUT=../records bash -eu ../generate.sh)
jq -n --slurpfile records records --arg mixed "$MIXED" '{outcome:"complete",summary:"library",evidence:"checkout pin",generated:(if $mixed=="yes" then ["generated.rs"] else [] end),vendored:$records[0],uncertain:[]}' > plan.json
if test "$FAULT" = conflict; then
    jq '.vendored[0].version = "wrong"' plan.json > conflict.json
    mv conflict.json plan.json
fi
"#,
        );
        let run = |release: &str, fault: &str, cached: bool| {
            let r = report(
                d,
                cli(d)
                    .env("TMPDIR", d)
                    .env("MIXED", if mixed { "yes" } else { "no" })
                    .env("FAULT", fault)
                    .arg(release),
                0,
            );
            let v = if release == "2.0.0" { "1" } else { "2" };
            assert_eq!(r["cached_recipe"], cached);
            assert_eq!(r["matched"], 1 + usize::from(mixed));
            assert_eq!(r["finding"]["resolved_vendored"], true);
            assert_eq!(
                r["finding"]["vendored"][0],
                json!({"path":"other file","version":v,"source":format!("https://example.org/lib-{v}.zip"),"upstream_path":format!("lib-{v}/lib.c")})
            );
        };
        if !mixed {
            let r = report(
                d,
                cli(d)
                    .env("TMPDIR", d)
                    .env("MIXED", "no")
                    .env("FAULT", "conflict")
                    .arg("2.0.0"),
                2,
            );
            assert_eq!(r["finding"]["outcome"], "failed");
            assert!(!d.join("cache/rgf/v1/demo.json").exists());
            fs::write(d.join("calls"), "").unwrap();
        }
        run("2.0.0", "", false);
        run("3.0.0", "", true);
        assert_eq!(
            fs::read_to_string(d.join("calls")).unwrap(),
            "agent\nreplay\n"
        );
        if mixed {
            for fault in ["missing", "invalid", "mismatch"] {
                run("3.0.0", fault, false);
            }
            assert_eq!(
                fs::read_to_string(d.join("calls")).unwrap(),
                "agent\nreplay\nreplay\nagent\nreplay\nagent\nreplay\nagent\n"
            );
        }
    }
}

#[test]
fn review_history_keeps_script_and_filtered_activity_with_opt_out() {
    let dir = registry(true);
    let d = dir.path();
    mock_guest(d);
    script(
        &d.join("claude"),
        r#"
if [ "$1" = auth ]; then echo secret-auth; exit; fi
mkdir repo
echo '{"outcome":"partial","generated":["added"],"unreproduced":["missing"],"uncertain":[],"summary":"partial","evidence":"missing header"}' > plan.json
echo 'printf file > added' > generate.sh
case "$*" in
    *stream-json*) cat <<'EVENTS'
{"type":"system","session_id":"secret-session"}
{"type":"assistant","message":{"content":[{"type":"tool_use","id":"bad","name":"Bash","input":"secret-invalid"}]}}
{"type":"assistant","message":{"content":[{"type":"text","text":"secret-text"},{"type":"tool_use","id":"a","name":"Bash","input":{"description":"Locate libclang","command":"secret-command"}}]}}
{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"a","is_error":true,"content":"secret-output"}]}}
{"type":"assistant","message":{"content":[{"type":"tool_use","id":"b","name":"Bash","input":{"description":"Extract local library"}}]}}
{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"b","content":"secret-output"}]}}
{"type":"result","result":"agent finished"}
EVENTS
    ;;
esac
"#,
    );
    let parent = d.join("cache/rgf/reviews/demo");
    report(
        d,
        cli(d).env("TMPDIR", d).args(["2.0.0", "--no-history"]),
        2,
    );
    assert!(!parent.exists());
    let out = cli(d)
        .env("TMPDIR", d)
        .args(["2.0.0", "--verbose", "--no-cache"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    assert!(String::from_utf8_lossy(&out.stdout).contains("agent finished"));
    let history = fs::read_dir(&parent)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    assert!(String::from_utf8_lossy(&out.stderr).contains(&*history.to_string_lossy()));
    assert_eq!(
        fs::metadata(&history).unwrap().permissions().mode() & 0o777,
        0o700
    );
    assert_eq!(
        fs::read(history.join("report.json")).unwrap(),
        fs::read(d.join("out.json")).unwrap()
    );
    assert_eq!(
        fs::read_to_string(history.join("verify.sh")).unwrap(),
        "printf file > added\n"
    );
    assert!(history.join("request.json").is_file());
    let log = fs::read_to_string(history.join("agent.jsonl")).unwrap();
    let events: Vec<Value> = log
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(events.len(), 4);
    assert_eq!(events[0]["description"], "Locate libclang");
    assert_eq!(events[1]["failed"], true);
    assert_eq!(events[2]["description"], "Extract local library");
    assert_eq!(events[3]["failed"], false);
    assert!(!log.contains("secret"));
}

#[test]
fn failed_review_preserves_available_artifacts_without_following_links() {
    let dir = fixture();
    let d = dir.path();
    backend(
        d,
        r#"echo 'exit 1' > "$2/verify.sh"
ln -s /etc/hosts "$2/agent.jsonl"
exit 1"#,
        2,
    );
    let history = fs::read_dir(d.join("cache/rgf/reviews/demo"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    assert_eq!(
        fs::read_to_string(history.join("verify.sh")).unwrap(),
        "exit 1\n"
    );
    assert!(!history.join("agent.jsonl").exists());
    assert!(history.join("report.json").is_file());
}

#[test]
fn history_rejects_raw_events_in_replaced_guest_log() {
    let dir = fixture();
    let d = dir.path();
    backend(
        d,
        r#"cat > "$2/agent.jsonl" <<'EVENTS'
{"type":"user","message":"secret"}
{"id":"a","tool":"Bash","description":"Lookup","command":"secret"}
{"id":"a","failed":{"content":"secret"}}
{"id":"b","tool":"Read","description":null}
invalid-secret
{"id":"b","failed":true}
EVENTS
exit 1"#,
        2,
    );
    let history = fs::read_dir(d.join("cache/rgf/reviews/demo"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let log = fs::read_to_string(history.join("agent.jsonl")).unwrap();
    assert_eq!(
        log,
        concat!(
            r#"{"id":"b","tool":"Read","description":null}"#,
            "\n",
            r#"{"id":"b","failed":true}"#,
            "\n"
        )
    );
}

#[test]
fn verification_never_reuses_the_investigation_cargo_target() {
    let dir = registry(true);
    let d = dir.path();
    mock_guest(d);
    fs::write(
        d.join("build.sh"),
        r#"mkdir repo
echo stale > "$CARGO_TARGET_DIR/program"
echo '{"outcome":"partial","generated":["added"],"uncertain":["missing"],"summary":"built","evidence":"docs"}' > plan.json
echo 'test -d "$CARGO_TARGET_DIR"; test ! -e "$CARGO_TARGET_DIR/program"; printf file > added' > generate.sh
"#,
    )
    .unwrap();
    fs::create_dir(d.join("shared")).unwrap();
    let mut cmd = cli(d);
    cmd.env("TMPDIR", d)
        .env("CARGO_TARGET_DIR", d.join("shared"))
        .args(["2.0.0", "--agent", "./build.sh"]);
    let r = report(d, &mut cmd, 2);
    assert_eq!(r["finding"]["outcome"], "partial", "{r}");
    assert_eq!(r["matched"], 1);
    assert!(d.join("shared/program").exists());
}

#[test]
fn docker_uses_one_container_and_recovers_after_failed_start() {
    let dir = fixture();
    let d = dir.path();
    let backend = export(d, "--export-backend", "docker");
    assert_eq!(backend, include_bytes!("../backends/docker.sh"));
    fs::write(d.join("exported"), backend).unwrap();
    script(
        &d.join("docker"),
        r#"
cid=0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef
echo "$1" >> phases
case "$1" in
    run)
        test "$3" = --cidfile
        test "$4" = "$RGF_STATE/container.id"
        test "$5" = --pull=never
        test "$6" = --label
        test "$7" = "rgf.review=$(cat "$RGF_STATE/token")"
        echo "$7" > label
        case "$*" in
            *"--mount type=bind,src=$RGF_INPUT,dst=/mnt/input,readonly --mount type=bind,src=${RGF_INPUT%/*}/output,dst=/mnt/result --workdir /mnt/input --entrypoint sleep -- $EXPECTED_IMAGE infinity") ;;
            *) exit 1 ;;
        esac
        test "$FAIL" != early || exit 1
        echo "$cid" > "$4"
        test "$FAIL" != late ;;
    exec)
        test "$*" = "exec $cid bash ./run.sh /mnt/result"
        cd "$RGF_INPUT"
        exec bash ./run.sh "$RGF_INPUT/../output" ;;
    ps)
        test "$*" = "ps --all --quiet --no-trunc --filter label=$(cat label)"
        echo "$cid" ;;
    stop) test "$*" = "stop -t 1 $cid" ;;
    rm) test "$*" = "rm --force --volumes $cid" ;;
    *) exit 1 ;;
esac"#,
    );
    fs::write(
        d.join("guest"),
        r#"echo '{"outcome":"none","summary":"handwritten","generated":[],"uncertain":[],"evidence":"docs"}' > plan.json"#,
    )
    .unwrap();
    for (name, image, fail, code, phases) in [
        ("docker", "", "no", 0, "run\nexec\nstop\nrm\n"),
        ("./exported", "custom", "no", 0, "run\nexec\nstop\nrm\n"),
        ("docker", "custom", "early", 2, "run\nps\nrm\n"),
        ("docker", "custom", "late", 2, "run\nstop\nrm\n"),
    ] {
        fs::write(d.join("phases"), "").unwrap();
        let result = report(
            d,
            cli(d)
                .env("RGF_DOCKER_IMAGE", image)
                .env(
                    "EXPECTED_IMAGE",
                    if image.is_empty() {
                        "rgf:latest"
                    } else {
                        image
                    },
                )
                .env("FAIL", fail)
                .args(["2.0.0", "--backend", name, "--agent", "./guest"]),
            code,
        );
        assert_eq!(fs::read_to_string(d.join("phases")).unwrap(), phases);
        if code == 2 {
            assert!(
                result["finding"]["summary"]
                    .as_str()
                    .unwrap()
                    .starts_with("starting backend"),
                "{result}"
            );
        }
    }
}

#[test]
fn podman_uses_private_container_id_and_cleans_up_after_failed_start() {
    let dir = fixture();
    let d = dir.path();
    let backend = export(d, "--export-backend", "podman");
    assert_eq!(backend, include_bytes!("../backends/podman.sh"));
    fs::write(d.join("exported"), backend).unwrap();
    script(
        &d.join("podman"),
        r#"
cid=0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef
echo "$1" >> phases
case "$1" in
    run)
        test "$3" = --cidfile
        test "$4" = "$RGF_STATE/container.id"
        test "$6" = --label
        echo "$7" > label
        test "$8" = --http-proxy=false
        test "$9" = --image-volume=ignore
        case "$*" in
            *"$RGF_INPUT:/mnt/input:ro,Z"*"${RGF_INPUT%/*}/output:/mnt/result:rw,Z"*"custom infinity") ;;
            *) exit 1 ;;
        esac
        test "$FAIL" != early || exit 1
        echo "$cid" > "$4"
        test "$FAIL" = no ;;
    exec)
        test "$*" = "exec $cid bash ./run.sh /mnt/result"
        cd "$RGF_INPUT"
        exec bash ./run.sh "$RGF_INPUT/../output" ;;
    stop) test "$*" = "stop --time 1 $cid" ;;
    rm) test "$*" = "rm --force --volumes --filter label=$(cat label)" ;;
    *) exit 1 ;;
esac"#,
    );
    fs::write(
        d.join("guest"),
        r#"echo '{"outcome":"none","summary":"handwritten","generated":[],"uncertain":[],"evidence":"docs"}' > plan.json"#,
    )
    .unwrap();
    for (name, fail, code, phases) in [
        ("podman", "no", 0, "run\nexec\nstop\nrm\n"),
        ("podman", "early", 2, "run\nrm\n"),
        ("./exported", "yes", 2, "run\nstop\nrm\n"),
    ] {
        fs::write(d.join("phases"), "").unwrap();
        report(
            d,
            cli(d)
                .env("RGF_PODMAN_IMAGE", "custom")
                .env("FAIL", fail)
                .args(["2.0.0", "--backend", name, "--agent", "./guest"]),
            code,
        );
        assert_eq!(fs::read_to_string(d.join("phases")).unwrap(), phases);
    }
}
