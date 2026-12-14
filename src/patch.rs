use crate::{
    package::Files,
    review::{Report, Status},
};
use anyhow::{Result, ensure};
use std::{
    fs::{self, File},
    io::Write,
    path::Path,
    process::Command,
};

pub fn write(path: &Path, report: &Report, old: &Files, new: &Files) -> Result<()> {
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
    let temp = tempfile::NamedTempFile::new_in(path.parent().unwrap_or(Path::new(".")))?;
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
    temp.persist(path)?;
    Ok(())
}
