use crate::{
    package::Files,
    review::{Report, Status},
};
use anyhow::{Context, Result, ensure};
use std::{
    fs::{self, File},
    io::Write,
    path::{Path, PathBuf},
    process::Command,
};

pub fn write(path: Option<&Path>, report: &Report, old: &Files, new: &Files) -> Result<PathBuf> {
    let dir = tempfile::tempdir()?;
    for (side, files) in [("a", old), ("b", new)] {
        let root = dir.path().join(side);
        fs::create_dir(&root)?;
        for f in &report.files {
            if f.status == Status::Matched {
                continue;
            }
            if let Some(data) = files.get(&f.change.path) {
                let target = root.join(&f.change.path);
                fs::create_dir_all(target.parent().unwrap())?;
                File::create_new(target)?.write_all(data)?;
            }
        }
    }
    let temp = match path {
        Some(p) => tempfile::NamedTempFile::new_in(p.parent().unwrap_or(Path::new(".")))?,
        None => tempfile::Builder::new()
            .prefix("review-")
            .suffix(".patch")
            .tempfile()?,
    };
    let status = Command::new("git")
        .current_dir(dir.path())
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .args([
            "diff",
            "--no-index",
            "--no-prefix",
            "--no-renames",
            "--no-ext-diff",
            "--no-textconv",
            "--no-color",
            "--binary",
            "--",
            "a",
            "b",
        ])
        .stdout(temp.reopen()?)
        .status()?;
    ensure!(
        matches!(status.code(), Some(0 | 1)),
        "git diff failed: {status}"
    );
    if let Some(path) = path {
        temp.persist(path)?;
        Ok(path.to_owned())
    } else {
        Ok(temp.keep()?.1)
    }
}

pub fn print_command(path: &Path) -> Result<()> {
    let path = path
        .to_str()
        .context("patch path must be UTF-8 for display")?;
    ensure!(
        !path.chars().any(char::is_control),
        "cannot display control characters in patch path"
    );
    // Shell redirection also handles filenames beginning with a dash.
    let quoted = path.replace('\'', "'\\''");
    println!("\nReview the remaining changes\n  less < '{quoted}'");
    Ok(())
}
