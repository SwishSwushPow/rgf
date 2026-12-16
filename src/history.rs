use crate::{
    cache,
    review::{self, Report, Request},
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

pub fn save(request: &Request, report: &Report, root: &Path) -> Result<PathBuf> {
    let parent = cache::base()
        .context("missing cache directory")?
        .join("rgf/reviews")
        .join(request.name);
    fs::create_dir_all(&parent)?;
    let timestamp = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
    let dir = tempfile::Builder::new()
        .prefix(&format!("{timestamp}-"))
        .permissions(std::os::unix::fs::PermissionsExt::from_mode(0o700))
        .tempdir_in(parent)?;
    fs::write(
        dir.path().join("request.json"),
        serde_json::to_vec_pretty(request)?,
    )?;
    fs::write(
        dir.path().join("report.json"),
        serde_json::to_vec_pretty(report)?,
    )?;
    if !report.finding.command.is_empty() {
        fs::write(dir.path().join("verify.sh"), &report.finding.command)?;
    }
    let dir = dir.keep();
    // Cached attempts use a separate temporary workspace. Their script is
    // already in the validated report. Never traverse guest-controlled links.
    let output = root.join("output");
    if !report.cached_recipe && fs::symlink_metadata(&output).is_ok_and(|m| m.is_dir()) {
        for name in ["agent.jsonl", "verify.sh"] {
            if name == "verify.sh" && !report.finding.command.is_empty() {
                continue;
            }
            if let Err(error) = copy_artifact(&output, &dir, name) {
                eprintln!("Could not retain {name}: {error:#}");
            }
        }
    }
    Ok(dir)
}

// Any guest process can replace the activity file. Accept only the two
// event shapes emitted by the bundled agents, never raw stream payloads.
#[derive(Deserialize, Serialize)]
#[serde(untagged, deny_unknown_fields)]
enum Activity {
    Call {
        id: String,
        tool: String,
        description: Option<String>,
    },
    Result {
        id: String,
        failed: bool,
    },
}

fn copy_artifact(output: &Path, dir: &Path, name: &str) -> Result<()> {
    let limit = 8 * 1024 * 1024;
    if let Some(data) = review::read_file(&output.join(name), limit)? {
        ensure!(data.len() <= limit as usize, "artifact exceeds 8 MiB");
        let destination = dir.join(name);
        if name == "agent.jsonl" {
            let mut filtered = Vec::new();
            for line in data.split(|&byte| byte == b'\n') {
                if let Ok(event) = serde_json::from_slice::<Activity>(line) {
                    serde_json::to_writer(&mut filtered, &event)?;
                    filtered.push(b'\n');
                }
            }
            if !filtered.is_empty() {
                fs::write(destination, filtered)?;
            }
        } else {
            fs::write(destination, data)?;
        }
    }
    Ok(())
}
