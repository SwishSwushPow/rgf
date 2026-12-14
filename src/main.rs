mod package;
use anyhow::Result;
use clap::Parser;

#[derive(Parser)]
#[command(
    version,
    about = "Compare two crates.io releases and check generated files"
)]
struct Args {
    name: String,
    old: String,
    new: String,
}

fn main() -> Result<()> {
    let args = Args::parse();
    let (a, b) = package::download(&args.name, &args.old, &args.new)?;
    let changes = package::changes(&a, &b);
    println!(
        "{} changed files, source {:?}",
        changes.len(),
        package::source(&b)
    );
    Ok(())
}
