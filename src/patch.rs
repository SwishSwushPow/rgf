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

// Git reads directory entries, which may spell a path differently from the archive.
fn verify_paths(root: &Path, mut expected: std::collections::BTreeSet<PathBuf>) -> Result<()> {
    let mut pending = vec![root.to_owned()];
    while let Some(dir) = pending.pop() {
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let path = entry.path();
            if entry.file_type()?.is_dir() {
                pending.push(path);
            } else {
                let relative = path.strip_prefix(root)?;
                ensure!(
                    expected.remove(relative),
                    "temporary filesystem changed patch path spelling to {relative:?}"
                );
            }
        }
    }
    ensure!(expected.is_empty(), "temporary filesystem lost patch paths");
    Ok(())
}

pub fn write(path: Option<&Path>, report: &Report, old: &Files, new: &Files) -> Result<PathBuf> {
    let dir = tempfile::tempdir()?;
    for (side, files) in [("a", old), ("b", new)] {
        let root = dir.path().join(side);
        fs::create_dir(&root)?;
        let mut expected = std::collections::BTreeSet::new();
        for f in &report.files {
            if f.status == Status::Matched {
                continue;
            }
            if let Some(data) = files.get(&f.change.path) {
                expected.insert(PathBuf::from(&f.change.path));
                let target = root.join(&f.change.path);
                fs::create_dir_all(target.parent().unwrap())?;
                File::create_new(target)?.write_all(data)?;
            }
        }
        verify_paths(&root, expected)?;
    }
    let temp = patch_file(path, "review-")?;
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
    finish(temp, path)
}

pub fn write_generator(path: Option<&Path>, bytes: &[u8]) -> Result<PathBuf> {
    let mut temp = patch_file(path, "generators-")?;
    temp.write_all(bytes)?;
    finish(temp, path)
}

fn patch_file(path: Option<&Path>, prefix: &str) -> Result<tempfile::NamedTempFile> {
    Ok(match path {
        Some(p) => tempfile::NamedTempFile::new_in(p.parent().unwrap_or(Path::new(".")))?,
        None => tempfile::Builder::new()
            .prefix(prefix)
            .suffix(".patch")
            .tempfile()?,
    })
}

fn finish(temp: tempfile::NamedTempFile, path: Option<&Path>) -> Result<PathBuf> {
    if let Some(path) = path {
        temp.persist(path)?;
        Ok(path.to_owned())
    } else {
        Ok(temp.keep()?.1)
    }
}

pub fn print_command(label: &str, path: &Path) -> Result<()> {
    let path = path
        .to_str()
        .context("patch path must be UTF-8 for display")?;
    ensure!(
        !path.chars().any(char::is_control),
        "cannot display control characters in patch path"
    );
    // Shell redirection also handles filenames beginning with a dash.
    let quoted = path.replace('\'', "'\\''");
    println!("\n{label}\n  less < '{quoted}'");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checks_spelling_of_parent_directories() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir(root.join("src")).unwrap();
        fs::write(root.join("src/a"), "a").unwrap();
        fs::create_dir_all(root.join("SRC")).unwrap();
        fs::write(root.join("SRC/b"), "b").unwrap();
        let expected = [PathBuf::from("src/a"), PathBuf::from("SRC/b")].into();
        assert_eq!(
            verify_paths(root, expected).is_err(),
            root.join("src/b").exists()
        );
    }
}
