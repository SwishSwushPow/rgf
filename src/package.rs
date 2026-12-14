use anyhow::{Context, Result, ensure};
use flate2::read::GzDecoder;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::Read,
    process::Command,
};

pub type Files = BTreeMap<String, Vec<u8>>;

#[derive(Default, Debug, Serialize)]
pub struct Source {
    pub repository: Option<String>,
    pub commit: Option<String>,
    pub dirty: bool,
    pub path_in_vcs: String,
}

#[derive(Debug, Serialize)]
pub struct Change {
    pub path: String,
    pub kind: &'static str,
}

pub fn changes(old: &Files, new: &Files) -> Vec<Change> {
    old.keys()
        .chain(new.keys())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .filter_map(|path| {
            let kind = match (old.get(path), new.get(path)) {
                (Some(a), Some(b)) if a == b => return None,
                (Some(_), Some(_)) => "modified",
                (None, _) => "added",
                _ => "deleted",
            };
            Some(Change {
                path: path.clone(),
                kind,
            })
        })
        .collect()
}

pub fn source(files: &Files) -> Source {
    let repository = files
        .get("Cargo.toml")
        .and_then(|b| std::str::from_utf8(b).ok())
        .and_then(|s| toml::from_str::<toml::Value>(s).ok())
        .and_then(|t| Some(t.get("package")?.get("repository")?.as_str()?.to_owned()));
    let vcs: serde_json::Value = files
        .get(".cargo_vcs_info.json")
        .and_then(|b| serde_json::from_slice(b).ok())
        .unwrap_or_default();
    Source {
        repository,
        commit: vcs["git"]["sha1"]
            .as_str()
            .filter(|s| is_sha(s))
            .map(String::from),
        dirty: vcs["git"]["dirty"].as_bool().unwrap_or_default(),
        path_in_vcs: vcs["path_in_vcs"].as_str().unwrap_or_default().into(),
    }
}

pub fn is_sha(s: &str) -> bool {
    s.len() == 40 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

fn index(name: &str) -> Result<String> {
    ensure!(
        (1..=64).contains(&name.len())
            && name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_')),
        "invalid crate name"
    );
    let n = name.to_ascii_lowercase();
    Ok(match n.len() {
        1 | 2 => format!("{}/{n}", n.len()),
        3 => format!("3/{}/{n}", &n[..1]),
        _ => format!("{}/{}/{n}", &n[..2], &n[2..4]),
    })
}

fn get(url: &str) -> Result<Vec<u8>> {
    let out = Command::new("curl")
        .args([
            "-q",
            "--fail",
            "--silent",
            "--show-error",
            "--proto",
            "=https",
            "--max-time",
            "120",
            "--retry",
            "2",
            "--max-filesize",
            "268435456",
            "--user-agent",
            concat!("review-generated-files/", env!("CARGO_PKG_VERSION")),
            url,
        ])
        .output()
        .context("starting curl")?;
    ensure!(
        out.status.success(),
        "GET {url}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    Ok(out.stdout)
}

#[derive(Deserialize)]
struct Entry {
    name: String,
    vers: String,
    cksum: String,
}

pub fn download(name: &str, old: &str, new: &str) -> Result<(Files, Files)> {
    for v in [old, new] {
        semver::Version::parse(v).context("expected exact SemVer version")?;
    }
    let data = get(&format!("https://index.crates.io/{}", index(name)?))?;
    let entries = std::str::from_utf8(&data)?
        .lines()
        .map(serde_json::from_str)
        .collect::<Result<Vec<Entry>, _>>()?;
    let fetch = |v: &str| -> Result<Files> {
        let entry = entries
            .iter()
            .find(|e| e.name.eq_ignore_ascii_case(name) && e.vers == v)
            .with_context(|| format!("{name} {v} not found on crates.io"))?;
        let root = format!("{}-{v}", entry.name);
        let bytes = get(&format!(
            "https://static.crates.io/crates/{}/{root}.crate",
            entry.name
        ))?;
        ensure!(
            Sha256::digest(&bytes)
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>()
                == entry.cksum,
            "checksum mismatch for {root}"
        );
        unpack(&bytes, &root)
    };
    let a = fetch(old)?;
    let b = if old == new { a.clone() } else { fetch(new)? };
    Ok((a, b))
}

fn unpack(bytes: &[u8], root: &str) -> Result<Files> {
    let mut files = Files::new();
    let mut remaining = 1024_u64.pow(3);
    let mut archive = tar::Archive::new(GzDecoder::new(bytes));
    for entry in archive.entries()? {
        let mut entry = entry?;
        if entry.header().entry_type().is_dir() {
            continue;
        }
        ensure!(
            entry.header().entry_type().is_file(),
            "non-regular package entry"
        );
        let raw = entry.path_bytes();
        let path = std::str::from_utf8(&raw)?
            .strip_prefix(root)
            .and_then(|s| s.strip_prefix('/'))
            .context("unexpected archive root")?
            .to_owned();
        ensure!(
            !path.contains(['\\', ':'])
                && !path.chars().any(char::is_control)
                && path
                    .split('/')
                    .all(|c| !matches!(c, "" | "." | "..") && !c.eq_ignore_ascii_case(".git")),
            "unsupported path {path:?}"
        );
        remaining = remaining
            .checked_sub(entry.size())
            .context("package exceeds 1 GiB")?;
        let mut data = Vec::new();
        entry.read_to_end(&mut data)?;
        ensure!(files.insert(path, data).is_none(), "duplicate package path");
    }
    ensure!(files.contains_key("Cargo.toml"), "missing Cargo.toml");
    Ok(files)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn registry_paths() {
        for (n, p) in [
            ("X", "1/x"),
            ("ab", "2/ab"),
            ("abc", "3/a/abc"),
            ("windows-sys", "wi/nd/windows-sys"),
        ] {
            assert_eq!(index(n).unwrap(), p)
        }
        assert!(index("../bad").is_err());
    }
    #[test]
    fn sorted_diff() {
        let a = Files::from([
            ("a".into(), vec![1]),
            ("b".into(), vec![]),
            ("d".into(), vec![]),
        ]);
        let b = Files::from([
            ("a".into(), vec![2]),
            ("c".into(), vec![]),
            ("d".into(), vec![]),
        ]);
        assert_eq!(
            changes(&a, &b).iter().map(|c| c.kind).collect::<Vec<_>>(),
            ["modified", "deleted", "added"]
        );
    }
}
