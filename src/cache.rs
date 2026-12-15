use crate::{
    Args, backend,
    package::Files,
    review::{self, Finding, Outcome, Report, Request},
};
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::{
    env, fs,
    path::{Path, PathBuf},
    time::Duration,
};

#[derive(Serialize, Deserialize)]
struct Recipe {
    repository: String,
    path_in_vcs: String,
    generated: Vec<String>,
    #[serde(default)]
    vendored: Vec<review::VendoredFile>,
    // Reinvestigate recipes that predate structured generator metadata.
    structured_metadata: bool,
    generators: Vec<review::Generator>,
    command: String,
}

fn location(args: &Args, r: &Request) -> Option<PathBuf> {
    if args.no_cache
        || args.backend != Path::new("sendit")
        || args.agent != Path::new("claude")
        || r.source.dirty
        || r.source.commit.is_none()
        || !r.source.repository.as_ref()?.starts_with("https://")
    {
        return None;
    }
    Some(
        base()?
            .join("rgf/v1")
            .join(format!("{}.json", r.name.to_ascii_lowercase())),
    )
}

pub fn base() -> Option<PathBuf> {
    env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| env::home_dir().map(|p| p.join(".cache")))
}

fn load(path: &Path, r: &Request) -> Option<Finding> {
    let mut recipe: Recipe = review::read_json(path).ok()?;
    if !recipe.structured_metadata
        || &recipe.repository != r.source.repository.as_ref()?
        || recipe.path_in_vcs != r.source.path_in_vcs
        || recipe.command.trim().is_empty()
    {
        return None;
    }
    let changed: std::collections::BTreeSet<_> = r
        .changes
        .iter()
        .filter(|c| c.kind != "deleted")
        .map(|c| &c.path)
        .collect();
    recipe.generated.retain(|p| changed.contains(p));
    recipe.vendored.retain(|v| changed.contains(&v.path));
    if recipe.generated.is_empty() && recipe.vendored.is_empty() {
        return None;
    }
    let mut plan = Finding::empty(
        Outcome::Complete,
        "Replayed cached script for previously identified outputs. Other changes require manual review.",
    );
    recipe.generators.retain_mut(|g| {
        g.outputs.retain(|p| recipe.generated.contains(p));
        !g.outputs.is_empty()
    });
    plan.generators = recipe.generators;
    plan.generated = recipe.generated;
    plan.vendored = recipe.vendored;
    plan.command = recipe.command;
    plan.evidence =
        "Cached output paths, checked against the new release at its recorded commit".into();
    Some(plan)
}

fn save(path: &Path, report: &Report) -> Result<()> {
    let dir = path.parent().unwrap();
    fs::create_dir_all(dir)?;
    let file = tempfile::NamedTempFile::new_in(dir)?;
    serde_json::to_writer(
        &file,
        &Recipe {
            structured_metadata: true,
            repository: report.source.repository.clone().unwrap(),
            path_in_vcs: report.source.path_in_vcs.clone(),
            generated: report.finding.generated.clone(),
            vendored: report.finding.vendored.clone(),
            generators: report.finding.generators.clone(),
            command: report.finding.command.clone(),
        },
    )?;
    file.persist(path)?;
    Ok(())
}

pub fn check<'a>(args: &Args, r: &'a Request, files: &Files, root: &Path) -> Result<Report<'a>> {
    backend::install_handler()?;
    let mut budget = Duration::from_secs(args.timeout);
    let path = location(args, r);
    if let Some(plan) = path.as_deref().and_then(|p| load(p, r)) {
        eprintln!("Trying cached verification script…");
        let attempt = tempfile::tempdir_in(root)?;
        if let backend::Attempt::Finished =
            backend::execute(args, r, attempt.path(), Some(&plan), &mut budget)?
            && let Ok(mut report) = review::collect(r, files, &attempt.path().join("output"))
            && !report.incomplete()
            && report.finding.revision == r.source.commit
            && report.finding.generated == plan.generated
            && report.finding.command == plan.command
            && (plan.vendored.is_empty() || report.finding.resolved_vendored)
            && report
                .finding
                .vendored
                .iter()
                .map(|v| &v.path)
                .eq(plan.vendored.iter().map(|v| &v.path))
        {
            eprintln!("Cached outputs matched. Skipping agent.");
            report.cached_recipe = true;
            return Ok(report);
        }
        eprintln!("Cache replay did not verify. Starting agent…");
    }
    backend::execute(args, r, root, None, &mut budget)?;
    let report = review::collect(r, files, &root.join("output"))?;
    if let Some(path) = path
        && !report.incomplete()
        && report.matched > 0
        && (report.vendored == 0 || report.finding.resolved_vendored)
        && report.finding.revision == r.source.commit
        && let Err(error) = save(&path, &report)
    {
        eprintln!("Could not cache verification script: {error}");
    }
    Ok(report)
}
