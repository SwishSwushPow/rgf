mod agent;
mod backend;
mod cache;
mod history;
mod package;
mod patch;
mod review;
use anyhow::{Context, Result, ensure};
use clap::Parser;
use review::{Finding, Outcome, Request};
use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    process::ExitCode,
};

#[derive(Parser)]
#[command(
    version,
    about = "Compare two crates.io releases and check generated and vendored files"
)]
struct Args {
    #[arg(required_unless_present_any=["export_backend","export_agent"])]
    name: Option<String>,
    #[arg(required_unless_present_any=["export_backend","export_agent"])]
    old: Option<String>,
    #[arg(required_unless_present_any=["export_backend","export_agent"])]
    new: Option<String>,
    /// Print the bundled host backend script and exit
    #[arg(long, exclusive=true, value_parser=["sendit", "docker", "podman"])]
    export_backend: Option<String>,
    /// Print the bundled guest agent script and exit
    #[arg(long, exclusive = true, value_enum)]
    export_agent: Option<agent::Agent>,
    /// Show backend logs, the agent response, evidence and verification commands
    #[arg(short, long)]
    verbose: bool,
    /// Skip reading and updating the verification script cache
    #[arg(long)]
    no_cache: bool,
    /// Do not keep a local review history for this run
    #[arg(long)]
    no_history: bool,
    /// Save the returned verification script for inspection (new file only)
    #[arg(long, value_name = "FILE", conflicts_with = "diff_only")]
    save_script: Option<PathBuf>,
    /// Write a machine-readable review including every changed file
    #[arg(long)]
    json: Option<PathBuf>,
    /// Save the remaining Git patch here instead of a temporary file
    #[arg(long)]
    diff: Option<PathBuf>,
    /// Save the generator patch here instead of a temporary file
    #[arg(long, value_name = "FILE", conflicts_with = "diff_only")]
    generator_diff: Option<PathBuf>,
    /// Host backend (sendit, docker, podman) or trusted program path
    #[arg(long, default_value = "sendit", conflicts_with = "diff_only")]
    backend: PathBuf,
    /// Guest agent (claude, codex or opencode) or Bash script path
    #[arg(long, default_value = "claude", conflicts_with = "diff_only")]
    agent: PathBuf,
    /// Total backend time limit in seconds
    #[arg(long,default_value_t=1800,value_parser=clap::value_parser!(u64).range(1..=86400))]
    timeout: u64,
    /// Compare packages without running an agent
    #[arg(long)]
    diff_only: bool,
}

fn save_script(path: &Path, script: &str) -> Result<()> {
    if script.trim().is_empty() {
        eprintln!("No verification script was returned. No script saved.");
        return Ok(());
    }
    let mut file = tempfile::NamedTempFile::new_in(path.parent().unwrap_or(Path::new(".")))?;
    file.write_all(script.as_bytes())?;
    file.persist_noclobber(path)
        .with_context(|| format!("saving script to {}", path.display()))?;
    println!(
        "Saved verification script for inspection at {}",
        path.display()
    );
    Ok(())
}

fn validate_outputs(args: &Args) -> Result<()> {
    use std::{
        collections::{BTreeMap, BTreeSet},
        os::unix::fs::MetadataExt,
    };
    let mut directories = BTreeMap::new();
    let mut existing = BTreeSet::new();
    for path in [
        &args.json,
        &args.diff,
        &args.generator_diff,
        &args.save_script,
    ]
    .into_iter()
    .flatten()
    {
        let name = path.file_name().context("expected an output filename")?;
        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let dir = parent
            .metadata()
            .with_context(|| format!("resolving output directory {}", parent.display()))?;
        directories
            .entry((dir.dev(), dir.ino()))
            .or_insert_with(|| (parent, Vec::new()))
            .1
            .push(name);
        if path.try_exists()? {
            let file = path.metadata()?;
            ensure!(
                existing.insert((file.dev(), file.ino())),
                "choose distinct output paths"
            );
        } else if args.json.as_ref() == Some(path)
            && (args.diff.is_some() || args.generator_diff.is_some() || args.save_script.is_some())
        {
            // Writing JSON follows links. A missing target could be another output.
            ensure!(
                !path.is_symlink(),
                "cannot verify distinct output paths for dangling JSON symlink {}",
                path.display()
            );
        }
    }
    // Probe the destination filesystem's case and Unicode rules without touching outputs.
    for (parent, names) in directories.into_values() {
        if names.len() < 2 {
            continue;
        }
        let probe = tempfile::tempdir_in(parent)?;
        for name in names {
            match fs::File::create_new(probe.path().join(name)) {
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                    anyhow::bail!("choose distinct output paths")
                }
                result => {
                    result?;
                }
            }
        }
    }
    if let Some(path) = &args.save_script {
        ensure!(
            !path.try_exists()?,
            "script path already exists: {}",
            path.display()
        );
    }
    Ok(())
}

fn main() -> Result<ExitCode> {
    let args = Args::parse();
    if let Some(name) = args.export_backend {
        io::stdout().write_all(backend::bundled(name.as_ref()).expect("validated backend name"))?;
        return Ok(ExitCode::SUCCESS);
    }
    if let Some(agent) = &args.export_agent {
        io::stdout().write_all(agent.script())?;
        return Ok(ExitCode::SUCCESS);
    }
    let (Some(name), Some(old), Some(new)) = (&args.name, &args.old, &args.new) else {
        anyhow::bail!("expected NAME OLD NEW")
    };
    validate_outputs(&args)?;
    eprintln!("Downloading and comparing {} {} → {}…", name, old, new);
    let (a, b) = package::download(name, old, new)?;
    let request = Request {
        protocol: 1,
        name,
        old,
        new,
        old_source: package::source(&a),
        source: package::source(&b),
        changes: package::changes(&a, &b),
    };
    let tmp = tempfile::Builder::new()
        .permissions(std::os::unix::fs::PermissionsExt::from_mode(0o700))
        .tempdir()?;
    let report = if request.changes.is_empty() || args.diff_only {
        let finding = if request.changes.is_empty() {
            Finding::empty(Outcome::Unchanged, "No changed files")
        } else {
            Finding::empty(Outcome::Skipped, "Generation check skipped")
        };
        review::build(&request, &b, finding, tmp.path())?
    } else {
        eprintln!("Checking {} changed files…", request.changes.len());
        let result = cache::check(&args, &request, &b, tmp.path());
        match result {
            Ok(report) => report,
            Err(e) => review::build(
                &request,
                &b,
                Finding::empty(Outcome::Failed, format!("{e:#}")),
                tmp.path(),
            )?,
        }
    };
    if !args.no_history && !args.diff_only && !request.changes.is_empty() {
        match history::save(&request, &report, tmp.path()) {
            Ok(dir) => eprintln!("Review history saved in {}", dir.display()),
            Err(error) => eprintln!("Could not save review history: {error:#}"),
        }
    }
    report.print(args.verbose);
    let generator_patch = match (&report.generator_comparison, args.generator_diff.as_deref()) {
        (Some(comparison), destination) if !comparison.patch.is_empty() => {
            Some(patch::write_generator(destination, &comparison.patch)?)
        }
        (Some(_), Some(path)) => {
            patch::write_generator(Some(path), &[])?;
            None
        }
        (None, Some(path)) => {
            eprintln!(
                "Generator comparison unavailable. Left {} untouched.",
                path.display()
            );
            None
        }
        _ => None,
    };
    if let Some(path) = args.json {
        fs::write(path, serde_json::to_vec_pretty(&report)?)?;
    }
    let patch = if report.manual > 0 || args.diff.is_some() {
        Some(patch::write(args.diff.as_deref(), &report, &a, &b)?)
    } else {
        None
    };
    // Save last with persist_noclobber even on case-insensitive filesystems.
    if let Some(path) = args.save_script {
        save_script(&path, &report.finding.command)?;
    }
    if let Some(path) = generator_patch {
        patch::print_command("Review generator changes", &path)?;
    }
    if report.manual > 0
        && let Some(path) = patch
    {
        patch::print_command("Review remaining crate changes", &path)?;
    }
    Ok(if report.incomplete() {
        ExitCode::from(2)
    } else {
        ExitCode::SUCCESS
    })
}
