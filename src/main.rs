mod backend;
mod package;
mod patch;
mod review;
use anyhow::{Result, ensure};
use clap::Parser;
use review::{Finding, Outcome, Request};
use std::{fs, path::PathBuf, process::ExitCode};

#[derive(Parser)]
#[command(
    version,
    about = "Compare two crates.io releases and check generated files"
)]
struct Args {
    name: String,
    old: String,
    new: String,
    /// Write a machine-readable review including every changed file
    #[arg(long)]
    json: Option<PathBuf>,
    /// Write a binary-capable Git patch for the remaining changes
    #[arg(long)]
    diff: Option<PathBuf>,
    /// Trusted host executable receiving REQUEST_JSON and OUTPUT_DIR
    #[arg(long, conflicts_with = "diff_only")]
    backend: Option<PathBuf>,
    /// Bash adapter to run inside sendit in place of Claude Code
    #[arg(long,conflicts_with_all=["backend","diff_only"])]
    agent_script: Option<PathBuf>,
    /// Provisioned sendit image
    #[arg(long,default_value="rust",conflicts_with_all=["backend","diff_only"])]
    image: String,
    /// Total backend time limit in seconds
    #[arg(long,default_value_t=1800,value_parser=clap::value_parser!(u64).range(1..=86400))]
    timeout: u64,
    /// Compare packages without running an agent
    #[arg(long)]
    diff_only: bool,
}

fn main() -> Result<ExitCode> {
    let args = Args::parse();
    ensure!(
        args.json.is_none() || args.json != args.diff,
        "choose distinct output paths"
    );
    let (a, b) = package::download(&args.name, &args.old, &args.new)?;
    let request = Request {
        protocol: 1,
        name: &args.name,
        old: &args.old,
        new: &args.new,
        source: package::source(&b),
        changes: package::changes(&a, &b),
    };
    let tmp = tempfile::tempdir()?;
    let report = if request.changes.is_empty() || args.diff_only {
        let finding = if request.changes.is_empty() {
            Finding::empty(Outcome::Unchanged, "No changed files")
        } else {
            Finding::empty(Outcome::Skipped, "Generation check skipped")
        };
        review::build(&request, &b, finding, tmp.path())?
    } else {
        eprintln!("Checking {} changed files…", request.changes.len());
        let result = backend::execute(&args, &request, tmp.path())
            .and_then(|_| review::collect(&request, &b, &tmp.path().join("output")));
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
    report.print();
    if let Some(path) = args.json {
        fs::write(path, serde_json::to_vec_pretty(&report)?)?;
    }
    if let Some(path) = args.diff {
        patch::write(&path, &report, &a, &b)?;
    }
    Ok(if report.incomplete() {
        ExitCode::from(2)
    } else {
        ExitCode::SUCCESS
    })
}
