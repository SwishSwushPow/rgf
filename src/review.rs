use crate::package::{Change, Files, Source, is_sha};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
    fs::{self, OpenOptions},
    io::{ErrorKind, Read},
    os::unix::fs::OpenOptionsExt,
    path::Path,
};

#[derive(Serialize)]
pub struct Request<'a> {
    pub protocol: u8,
    pub name: &'a str,
    pub old: &'a str,
    pub new: &'a str,
    pub old_source: Source,
    pub source: Source,
    pub changes: Vec<Change>,
}

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Complete,
    None,
    Partial,
    Failed,
    Unchanged,
    Skipped,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GeneratorInput {
    pub name: String,
    pub version: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceKind {
    InRepo,
    External,
    Unknown,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Generator {
    pub version: Option<String>,
    pub repository: Option<String>,
    pub directory: Option<String>,
    pub source_kind: Option<SourceKind>,
    #[serde(default)]
    pub inputs: Vec<GeneratorInput>,
    pub name: String,
    pub details: String,
    pub outputs: Vec<String>,
    pub paths: Vec<GeneratorPath>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GeneratorPath {
    pub role: String,
    pub path: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VendoredFile {
    pub path: String,
    pub source: String,
    pub version: String,
    pub upstream_path: String,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Finding {
    pub outcome: Outcome,
    pub summary: String,
    pub revision: Option<String>,
    pub generated: Vec<String>,
    #[serde(default)]
    pub vendored: Vec<VendoredFile>,
    /// The script supplied current provenance for every vendored candidate.
    #[serde(default)]
    pub resolved_vendored: bool,
    #[serde(default)]
    pub unreproduced: Vec<String>,
    pub uncertain: Vec<String>,
    pub evidence: String,
    #[serde(default)]
    pub generators: Vec<Generator>,
    pub command: String,
}

impl Finding {
    pub fn empty(outcome: Outcome, summary: impl Into<String>) -> Self {
        Self {
            outcome,
            summary: summary.into(),
            revision: None,
            generated: vec![],
            vendored: vec![],
            resolved_vendored: false,
            uncertain: vec![],
            unreproduced: vec![],
            generators: vec![],
            command: String::new(),
            evidence: String::new(),
        }
    }
    fn candidates(&self) -> impl Iterator<Item = &String> {
        self.generated
            .iter()
            .chain(self.vendored.iter().map(|v| &v.path))
    }

    fn validate(&self, r: &Request) -> Result<()> {
        use Outcome::*;
        ensure!(!self.summary.trim().is_empty(), "empty agent summary");
        let known: BTreeSet<_> = r
            .changes
            .iter()
            .filter(|c| c.kind != "deleted")
            .map(|c| &c.path)
            .collect();
        let mut seen = BTreeSet::new();
        for v in &self.vendored {
            ensure!(
                v.source.strip_prefix("https://").is_some_and(|url| {
                    !url.is_empty()
                        && !url.starts_with(['/', '?', '#'])
                        && !url.contains(char::is_whitespace)
                        && !url.contains(char::is_control)
                }) && !v.version.trim().is_empty()
                    && !v.version.contains(char::is_control)
                    && !v.upstream_path.trim().is_empty()
                    && !v.upstream_path.contains(char::is_control)
                    && v.upstream_path
                        .split('/')
                        .all(|part| !matches!(part, "" | "." | "..")),
                "invalid vendored source information"
            );
        }
        for p in self
            .candidates()
            .chain(&self.uncertain)
            .chain(&self.unreproduced)
        {
            ensure!(
                known.contains(p) && seen.insert(p),
                "unknown, deleted or duplicate path {p:?}"
            );
        }
        ensure!(
            self.revision.as_deref().is_none_or(is_sha),
            "invalid revision"
        );
        match self.outcome {
            Complete => ensure!(
                self.candidates().next().is_some()
                    && self.uncertain.is_empty()
                    && self.unreproduced.is_empty(),
                "inconsistent complete report"
            ),
            None => ensure!(seen.is_empty(), "inconsistent no-generation report"),
            Partial | Failed => {}
            _ => anyhow::bail!("reserved outcome"),
        }
        if self.outcome != Failed {
            ensure!(!self.evidence.trim().is_empty(), "missing evidence");
            if self.candidates().next().is_some() {
                ensure!(
                    !self.command.trim().is_empty() && self.revision.is_some(),
                    "missing verification command or checkout revision"
                );
            }
        }
        Ok(())
    }
}

#[derive(Serialize, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Matched,
    Mismatch,
    Missing,
    Unreproduced,
    Uncertain,
    Manual,
    Deleted,
    Failed,
}

#[derive(Serialize)]
pub struct FileResult<'a> {
    #[serde(flatten)]
    pub change: &'a Change,
    pub status: Status,
}
#[derive(Deserialize, Serialize)]
pub struct GeneratorChange {
    pub kind: String,
    pub path: String,
}

#[derive(Serialize)]
pub struct GeneratorComparison {
    changes: Vec<GeneratorChange>,
    #[serde(skip)]
    pub patch: Vec<u8>,
}

impl GeneratorComparison {
    fn load(r: &Request, finding: &Finding, out: &Path) -> Option<Self> {
        if r.old_source.dirty
            || r.source.dirty
            || r.old_source.commit.is_none()
            || r.source.repository.is_none()
            || r.old_source.repository != r.source.repository
            || r.source.commit.is_none()
            || r.source.commit != finding.revision
            || !finding.generators.iter().any(|g| !g.paths.is_empty())
        {
            return None;
        }
        let changes: Vec<GeneratorChange> = read_json(&out.join("generator-changes.json")).ok()?;
        let limit = 64 * 1024 * 1024;
        let patch = read_file(&out.join("generator.patch"), limit).ok()??;
        if patch.len() > limit as usize || changes.is_empty() != patch.is_empty() {
            return None;
        }
        Some(Self { changes, patch })
    }
}

#[derive(Serialize)]
pub struct Report<'a> {
    pub name: &'a str,
    pub old: &'a str,
    pub new: &'a str,
    pub old_source: &'a Source,
    pub source: &'a Source,
    pub warning: Option<&'static str>,
    pub finding: Finding,
    pub generator_comparison: Option<GeneratorComparison>,
    pub cached_recipe: bool,
    pub unmapped_outputs: Vec<String>,
    pub changed: usize,
    pub generated: usize,
    pub vendored: usize,
    pub matched: usize,
    pub manual: usize,
    pub mismatched: usize,
    pub missing: usize,
    pub files: Vec<FileResult<'a>>,
}

// Never follow links or block on special files.
pub(crate) fn read_file(path: &Path, limit: u64) -> Result<Option<Vec<u8>>> {
    let f = match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
    {
        Ok(f) => f,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    ensure!(f.metadata()?.is_file(), "non-regular output");
    let mut bytes = Vec::new();
    f.take(limit + 1).read_to_end(&mut bytes)?;
    Ok(Some(bytes))
}

pub(crate) fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T> {
    let limit = 8 * 1024 * 1024;
    let data = read_file(path, limit)?
        .with_context(|| format!("missing {}", path.file_name().unwrap().to_string_lossy()))?;
    ensure!(data.len() <= limit as usize, "oversized JSON file");
    Ok(serde_json::from_slice(&data)?)
}

pub fn collect<'a>(r: &'a Request, new: &Files, out: &Path) -> Result<Report<'a>> {
    ensure!(
        fs::symlink_metadata(out)?.is_dir(),
        "invalid output directory"
    );
    let finding: Finding = read_json(&out.join("result.json")).context("invalid result.json")?;
    finding.validate(r)?;
    build(r, new, finding, out)
}

pub fn build<'a>(r: &'a Request, new: &Files, finding: Finding, out: &Path) -> Result<Report<'a>> {
    let candidates: BTreeSet<_> = finding.candidates().collect();
    let unreproduced: BTreeSet<_> = finding.unreproduced.iter().collect();
    let uncertain: BTreeSet<_> = finding.uncertain.iter().collect();
    let mut files = vec![];
    let mut matched = 0;
    for (id, change) in r.changes.iter().enumerate() {
        let status = if candidates.contains(&change.path) {
            if finding.outcome == Outcome::Failed {
                Status::Failed
            } else {
                let expected = &new[&change.path];
                match read_file(&out.join(id.to_string()), expected.len() as u64)? {
                    Some(bytes) if bytes == *expected => {
                        matched += 1;
                        Status::Matched
                    }
                    Some(_) => Status::Mismatch,
                    None => Status::Missing,
                }
            }
        } else if change.kind == "deleted" {
            Status::Deleted
        } else if unreproduced.contains(&change.path) {
            Status::Unreproduced
        } else if uncertain.contains(&change.path) {
            Status::Uncertain
        } else {
            Status::Manual
        };
        files.push(FileResult { change, status });
    }
    let warning = if finding.revision.is_some()
        && (finding.revision != r.source.commit || r.source.dirty)
    {
        Some(
            "Weaker provenance: checkout differs from the publication commit, the commit is unknown, or the publication was dirty.",
        )
    } else {
        None
    };
    let mapped: BTreeSet<_> = finding.generators.iter().flat_map(|g| &g.outputs).collect();
    let unmapped_outputs = finding
        .generated
        .iter()
        .chain(&finding.unreproduced)
        .filter(|path| !mapped.contains(path))
        .cloned()
        .collect();
    Ok(Report {
        unmapped_outputs,
        name: r.name,
        old: r.old,
        new: r.new,
        old_source: &r.old_source,
        source: &r.source,
        warning,
        vendored: finding.vendored.len(),
        generated: finding.generated.len() + unreproduced.len(),
        generator_comparison: GeneratorComparison::load(r, &finding, out),
        cached_recipe: false,
        finding,
        changed: files.len(),
        manual: files.len() - matched,
        mismatched: files
            .iter()
            .filter(|f| f.status == Status::Mismatch)
            .count(),
        missing: files.iter().filter(|f| f.status == Status::Missing).count(),
        matched,
        files,
    })
}

impl Report<'_> {
    pub fn incomplete(&self) -> bool {
        matches!(self.finding.outcome, Outcome::Failed | Outcome::Partial)
            || self.matched != self.generated + self.vendored
    }
    fn print_generators(&self, verbose: bool) {
        println!("\nGenerators");
        if self.cached_recipe {
            println!("  Cached metadata may be stale. Use --no-cache to rediscover inputs.");
        }
        for output in &self.unmapped_outputs {
            println!("  Unknown generator for {}", line(output));
        }
        for g in &self.finding.generators {
            let count = g.outputs.len();
            let name = versioned(&g.name, g.version.as_deref());
            println!(
                "\n  {name:<42} {count} output{}",
                if count == 1 { "" } else { "s" }
            );
            match g.source_kind {
                Some(SourceKind::InRepo) => {
                    let dir = g
                        .directory
                        .as_deref()
                        .map(|d| format!(" ({})", line(d)))
                        .unwrap_or_default();
                    println!("    Source   in-repository{dir}");
                }
                Some(SourceKind::External) => {
                    println!(
                        "    Source   {}",
                        line(g.repository.as_deref().unwrap_or("external"))
                    );
                    println!("    ⚠ External generator changes not verified");
                }
                _ => println!("    Source   unknown"),
            }
            for input in &g.inputs {
                println!(
                    "    Input    {}",
                    versioned(&input.name, input.version.as_deref())
                );
            }
            if g.paths.is_empty() {
                println!("    No upstream paths identified");
            }
            if verbose {
                println!("    {}", safe_text(&g.details));
                for path in &g.paths {
                    println!("    {}  {}", line(&path.role), line(&path.path));
                }
            }
        }
        let paths: Vec<_> = self
            .finding
            .generators
            .iter()
            .flat_map(|g| &g.paths)
            .collect();
        if paths.is_empty() {
            return;
        }
        let Some(comparison) = &self.generator_comparison else {
            println!("\nGenerator changes unknown for identified upstream paths");
            return;
        };
        let count = comparison.changes.len();
        if count == 0 {
            println!("\nNo changes in identified upstream paths");
            return;
        }
        println!(
            "\nGenerator changes ({count} file{})",
            if count == 1 { "" } else { "s" }
        );
        let width = comparison
            .changes
            .iter()
            .map(|c| c.path.chars().count())
            .max()
            .unwrap_or(0)
            .min(72);
        for change in &comparison.changes {
            let roles = paths
                .iter()
                .filter(|p| Path::new(&change.path).starts_with(&p.path))
                .map(|p| line(&p.role))
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect::<Vec<_>>()
                .join(", ");
            println!(
                "  {}  {:width$}  {roles}",
                line(&change.kind),
                line(&change.path)
            );
        }
    }

    pub fn print(&self, verbose: bool) {
        println!("\n{}  {} → {}\n", self.name, self.old, self.new);
        let agent = &self.finding;
        if let Some(rev) = &agent.revision {
            if self.warning.is_none() {
                println!("✓ Checked out publication commit {:.8}", rev);
            } else {
                println!("Checkout  {rev}");
            }
        }
        if let Some(w) = self.warning {
            println!("WARNING  {w}")
        }
        match agent.outcome {
            Outcome::Unchanged => println!("No changed files."),
            Outcome::Skipped => println!("Source checks skipped."),
            Outcome::None => println!("No generated or vendored files identified."),
            Outcome::Partial | Outcome::Failed => {
                println!("{:?} review  {}", agent.outcome, safe_text(&agent.summary))
            }
            Outcome::Complete => {}
        }
        if self.vendored > 0 {
            println!(
                "Byte-identical files  {} of {} ({} generated, {} vendored)",
                self.matched,
                self.generated + self.vendored,
                self.generated,
                self.vendored
            );
            println!("\nVendored sources");
            for v in &agent.vendored {
                println!(
                    "  {} ← {} @ {}  {}",
                    line(&v.path),
                    line(&v.source),
                    line(&v.version),
                    line(&v.upstream_path)
                );
            }
        } else if self.generated > 0 {
            if self.generated == 1 && self.matched == 1 {
                println!("✓ The generated file matches byte-for-byte.");
            } else if self.generated == self.matched {
                println!(
                    "✓ All {} identified generated files match byte-for-byte.",
                    self.generated
                );
            } else {
                println!(
                    "Byte-identical generated files  {} of {}",
                    self.matched, self.generated
                );
                println!(
                    "{} mismatched, {} missing, {} unreproduced, {} failed",
                    self.mismatched,
                    self.missing,
                    agent.unreproduced.len(),
                    agent.generated.len() - self.matched - self.mismatched - self.missing
                );
            }
        }
        if self.generated > 0 {
            self.print_generators(verbose);
        }
        if verbose {
            if !matches!(
                agent.outcome,
                Outcome::Failed | Outcome::Partial | Outcome::Skipped | Outcome::Unchanged
            ) {
                println!("\nAgent summary\n{}", safe_text(&agent.summary));
            }
            for (label, text) in [
                ("Evidence", &agent.evidence),
                ("Verification script", &agent.command),
            ] {
                if !text.is_empty() {
                    println!("\n{label}\n{}", safe_text(text))
                }
            }
        }
        if self.matched > 0 {
            let label = match (self.generated, self.vendored) {
                (0, _) => "Vendored",
                (_, 0) => "Generated",
                _ => "Generated and vendored",
            };
            println!("\n{label} files (byte-identical)");
            self.print_files(true);
        }
        if self.changed > 0 && self.manual == 0 {
            println!("\nNo remaining crate changes. Review the source information above.");
        } else if self.changed == 1 {
            println!("\n1 file requires manual review");
            self.print_files(false);
        } else if self.changed > 0 {
            println!(
                "\n{} of {} files require manual review",
                self.manual, self.changed
            );
            self.print_files(false);
        }
    }

    fn print_files(&self, matched: bool) {
        for f in &self.files {
            if (f.status == Status::Matched) != matched {
                continue;
            }
            let kind = match f.change.kind {
                "added" => "A",
                "deleted" => "D",
                _ => "M",
            };
            print!("  {kind}  {}", f.change.path);
            match f.status {
                Status::Matched | Status::Manual | Status::Deleted => println!(),
                _ => println!("  [{:?}]", f.status),
            }
        }
    }
}

fn line(text: &str) -> String {
    safe_text(text).replace(['\n', '\t'], " ")
}

fn versioned(name: &str, version: Option<&str>) -> String {
    match version {
        Some(v) => format!("{} {}", line(name), line(v)),
        None => line(name),
    }
}

fn safe_text(text: &str) -> String {
    text.chars()
        .map(|c| {
            if c.is_control() && !matches!(c, '\n' | '\t') {
                '�'
            } else {
                c
            }
        })
        .collect()
}
