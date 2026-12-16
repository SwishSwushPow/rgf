use crate::{Args, review::Request};
use anyhow::{Context, Result, bail, ensure};
use std::{
    fs,
    io::{self, BufRead, BufReader, IsTerminal, Read, Seek, SeekFrom},
    os::unix::{fs::PermissionsExt, process::CommandExt},
    path::Path,
    process::{Command, Stdio},
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::{Duration, Instant},
};

static INTERRUPTED: AtomicBool = AtomicBool::new(false);

fn elapsed_time(seconds: u64) -> String {
    let minutes = seconds / 60;
    let seconds = seconds % 60;
    if minutes < 60 {
        format!("{minutes:02}:{seconds:02}")
    } else {
        format!("{}:{:02}:{seconds:02}", minutes / 60, minutes % 60)
    }
}

// Only redraw when the child is quiet and stderr is an interactive terminal.
// Finish the line even when a command fails or times out.
struct Progress {
    label: &'static str,
    started: Instant,
    live: bool,
    last: u64,
}

impl Progress {
    fn new(label: &'static str, verbose: bool) -> Self {
        let live = !verbose
            && io::stderr().is_terminal()
            && std::env::var("TERM").as_deref() != Ok("dumb");
        if live {
            eprint!("{label}  00:00");
        } else {
            eprintln!("{label}");
        }
        Self {
            label,
            started: Instant::now(),
            live,
            last: 0,
        }
    }

    fn tick(&mut self) {
        let secs = self.started.elapsed().as_secs();
        if self.live && secs != self.last {
            eprint!("\r{}  {}", self.label, elapsed_time(secs));
            self.last = secs;
        }
    }
}

impl Drop for Progress {
    fn drop(&mut self) {
        if self.live {
            self.tick();
            eprintln!();
        } else {
            eprintln!(
                "  Elapsed  {}",
                elapsed_time(self.started.elapsed().as_secs())
            );
        }
    }
}

enum Phase {
    Login,
    Work(Progress),
    Cleanup,
}

fn run(cmd: &mut Command, deadline: Instant, mut phase: Phase) -> Result<()> {
    let interactive = matches!(phase, Phase::Login);
    let cleanup = matches!(phase, Phase::Cleanup);
    ensure!(
        cleanup || !INTERRUPTED.load(Ordering::Relaxed),
        "review interrupted"
    );
    ensure!(Instant::now() < deadline, "backend timed out");
    // OpenSSH puts the controlling terminal in raw mode during login.
    let mut tty = std::mem::MaybeUninit::<libc::termios>::uninit();
    if interactive {
        // tcgetattr initializes tty on success. Never read it on error.
        if unsafe { libc::tcgetattr(libc::STDIN_FILENO, tty.as_mut_ptr()) } != 0 {
            return Err(std::io::Error::last_os_error().into());
        }
    } else {
        cmd.stdin(Stdio::null()).process_group(0);
    }
    let program = cmd.get_program().to_owned();
    let mut child = cmd
        .spawn()
        .with_context(|| format!("starting {program:?}"))?;
    loop {
        if let Phase::Work(progress) = &mut phase {
            progress.tick();
        }
        if let Some(status) = child.try_wait()? {
            ensure!(status.success(), "{program:?} exited with {status}");
            return Ok(());
        }
        let interrupted = !cleanup && INTERRUPTED.load(Ordering::Relaxed);
        if interrupted || Instant::now() >= deadline {
            if interactive {
                // Let SSH unwind before falling back to a forced kill.
                unsafe {
                    libc::kill(child.id() as i32, libc::SIGTERM);
                }
                for _ in 0..20 {
                    if child.try_wait()?.is_some() {
                        break;
                    }
                    thread::sleep(Duration::from_millis(100));
                }
            } else {
                // The child leads its own process group and has not been reaped.
                unsafe {
                    libc::killpg(child.id() as i32, libc::SIGKILL);
                }
            }
            let _ = child.kill();
            let _ = child.wait();
            if interactive {
                // Saved above before spawning SSH.
                unsafe {
                    libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, tty.as_ptr());
                }
            }
            if interrupted {
                bail!("review interrupted")
            }
            bail!("backend timed out running {program:?}")
        }
        thread::sleep(Duration::from_millis(100));
    }
}

// Login uses the real terminal. Other backend commands are quiet unless
// requested, with a short diagnostic retained on failure.
fn logged_run(cmd: &mut Command, deadline: Instant, verbose: bool, phase: Phase) -> Result<()> {
    if verbose {
        return run(cmd, deadline, phase);
    }
    let mut log = tempfile::tempfile()?;
    cmd.stdout(Stdio::null()).stderr(log.try_clone()?);
    if let Err(e) = run(cmd, deadline, phase) {
        let size = log.metadata()?.len();
        log.seek(SeekFrom::Start(size.saturating_sub(512)))?;
        let mut tail = Vec::new();
        log.take(512).read_to_end(&mut tail)?;
        if !tail.is_empty() {
            bail!("{e:#}: {}", String::from_utf8_lossy(&tail).trim());
        }
        return Err(e);
    }
    Ok(())
}

pub const SENDIT: &[u8] = include_bytes!("../backends/sendit.sh");

#[derive(Clone, clap::ValueEnum)]
pub enum Agent {
    Claude,
    #[value(name = "opencode")]
    OpenCode,
}

impl Agent {
    pub fn script(&self) -> &'static [u8] {
        match self {
            Self::Claude => include_bytes!("../agents/claude.sh"),
            Self::OpenCode => include_bytes!("../agents/opencode.sh"),
        }
    }

    fn resolve(path: &Path) -> Result<Vec<u8>> {
        use clap::ValueEnum;
        if let Some(agent) = path
            .to_str()
            .and_then(|name| Self::from_str(name, false).ok())
        {
            return Ok(agent.script().to_vec());
        }
        fs::read(path).with_context(|| format!("reading agent script {path:?}"))
    }
}

fn declares(reader: impl BufRead, marker: &[u8]) -> io::Result<bool> {
    for line in reader.split(b'\n').take(2) {
        if line?.trim_ascii() == marker {
            return Ok(true);
        }
    }
    Ok(false)
}

// Lifecycle scripts are run with Bash so a redirected export needs no chmod.
fn host_program(name: &Path, state: &Path) -> Result<std::path::PathBuf> {
    let program = if name == Path::new("sendit") {
        let path = state.join("backend.sh");
        fs::write(&path, SENDIT)?;
        path
    } else if name.components().count() > 1 {
        name.to_owned()
    } else {
        // Match Command's PATH lookup. Never implicitly trust a file in cwd.
        std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
            .map(|dir| dir.join(name))
            .find(|p| {
                p.is_file()
                    && p.metadata()
                        .is_ok_and(|m| m.permissions().mode() & 0o111 != 0)
            })
            .with_context(|| {
                format!("backend {name:?} not found on PATH; use ./ for local scripts")
            })?
    };
    ensure!(
        program.is_file(),
        "backend {program:?} is not a regular file"
    );
    let reader = BufReader::new(fs::File::open(&program)?);
    ensure!(
        declares(reader, b"# rgf: lifecycle-v1")?,
        "backend {program:?} must declare # rgf: lifecycle-v1 on line one or two"
    );
    Ok(program)
}

pub fn install_handler() -> Result<()> {
    ctrlc::set_handler(|| INTERRUPTED.store(true, Ordering::Relaxed))?;
    Ok(())
}

pub enum Attempt {
    Finished,
    ReplayFailed,
}

pub fn execute(
    args: &Args,
    request: &Request,
    root: &Path,
    replay: Option<&crate::review::Finding>,
    budget: &mut Duration,
) -> Result<Attempt> {
    let root = root.canonicalize()?;

    let input = root.join("input");
    let output = root.join("output");
    let state = root.join("state");
    for dir in [&input, &output, &state] {
        fs::create_dir(dir)?;
    }
    let program = host_program(&args.backend, &state)?;
    let agent = if let Some(plan) = replay {
        fs::write(input.join("cached.sh"), &plan.command)?;
        let json = serde_json::json!({
            "outcome": plan.outcome, "summary": plan.summary, "evidence": plan.evidence,
            "vendored": plan.vendored, "generators": plan.generators, "generated": plan.generated, "uncertain": [], "unreproduced": [],
        });
        fs::write(input.join("cached.json"), serde_json::to_vec(&json)?)?;
        include_bytes!("../guest/replay.sh").to_vec()
    } else {
        Agent::resolve(&args.agent)?
    };
    let login = declares(agent.as_slice(), b"# rgf: login-v1")?;
    if !args.no_history {
        fs::write(input.join("history"), [])?;
    }
    let manifest = input.join("request.json");
    fs::write(&manifest, serde_json::to_vec_pretty(request)?)?;
    fs::write(
        input.join("compare.sh"),
        include_str!("../guest/compare.sh"),
    )?;
    fs::write(input.join("run.sh"), include_str!("../guest/run.sh"))?;
    fs::write(input.join("prompt.md"), include_str!("../guest/prompt.md"))?;
    fs::write(input.join("plan.jq"), include_str!("../guest/plan.jq"))?;
    fs::write(input.join("agent.sh"), agent)?;

    let command = |phase: &str| {
        let mut cmd = Command::new("bash");
        cmd.arg("--")
            .arg(&program)
            .arg(&manifest)
            .arg(&output)
            .env("RGF_PHASE", phase)
            .env("RGF_INPUT", &input)
            .env("RGF_STATE", &state);
        cmd
    };

    let start = Instant::now();
    let deadline = start
        + if replay.is_some() {
            *budget / 2
        } else {
            *budget
        };
    let work = |action, label| {
        logged_run(
            &mut command(action),
            deadline,
            args.verbose,
            Phase::Work(Progress::new(label, args.verbose)),
        )
    };
    let result = (|| -> Result<()> {
        work("start", "Starting review environment…").context("starting backend")?;
        if login && io::stdin().is_terminal() && io::stdout().is_terminal() {
            run(&mut command("login"), deadline, Phase::Login).context("agent login failed")?;
        }
        work("run", "Investigating and regenerating files…").context("guest review failed")
    })();

    *budget = budget.saturating_sub(start.elapsed());
    // Cleanup gets independent time budgets even on interrupted or failed starts.
    eprintln!("Cleaning up review environment…");
    let cleanup = |phase| {
        logged_run(
            &mut command(phase),
            Instant::now() + Duration::from_secs(60),
            args.verbose,
            Phase::Cleanup,
        )
    };
    let stop = cleanup("stop");
    let reset = cleanup("reset");
    if let Err(e) = reset {
        bail!(
            "backend cleanup failed for {}: {e:#}; stop: {stop:?}; run: {result:?}",
            input.display()
        )
    }
    if let Err(e) = stop {
        bail!(
            "backend stop failed for {}: {e:#}; run: {result:?}",
            input.display()
        )
    }
    eprintln!("✓ Review environment cleaned up");
    ensure!(!INTERRUPTED.load(Ordering::Relaxed), "review interrupted");
    if replay.is_some() && result.is_err() {
        return Ok(Attempt::ReplayFailed);
    }
    result.map(|_| Attempt::Finished)
}

#[cfg(test)]
mod tests {
    #[test]
    fn elapsed_time_rolls_over_at_minutes_and_hours() {
        for (seconds, shown) in [
            (0, "00:00"),
            (59, "00:59"),
            (60, "01:00"),
            (3599, "59:59"),
            (3600, "1:00:00"),
            (3661, "1:01:01"),
        ] {
            assert_eq!(super::elapsed_time(seconds), shown);
        }
    }
}
