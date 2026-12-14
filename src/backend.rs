use crate::{Args, review::Request};
use anyhow::{Context, Result, bail, ensure};
use std::{
    fs,
    io::{self, IsTerminal, Read, Seek, SeekFrom},
    os::unix::process::CommandExt,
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
    Version,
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

pub fn execute(args: &Args, request: &Request, root: &Path) -> Result<()> {
    ctrlc::set_handler(|| INTERRUPTED.store(true, Ordering::Relaxed))?;
    let input = root.join("input");
    let output = root.join("output");
    fs::create_dir(&input)?;
    fs::create_dir(&output)?;
    fs::write(
        input.join("request.json"),
        serde_json::to_vec_pretty(request)?,
    )?;
    let deadline = Instant::now() + Duration::from_secs(args.timeout);
    if let Some(program) = &args.backend {
        return logged_run(
            Command::new(program)
                .arg(input.join("request.json"))
                .arg(output),
            deadline,
            args.verbose,
            Phase::Work(Progress::new("Running review backend…", args.verbose)),
        );
    }
    fs::write(input.join("run.sh"), include_str!("../guest/run.sh"))?;
    fs::write(input.join("prompt.md"), include_str!("../guest/prompt.md"))?;
    if let Some(script) = &args.agent_script {
        fs::copy(script, input.join("agent.sh"))?;
    }
    sendit(args, &input, &output, deadline)
}

fn sendit(args: &Args, input: &Path, output: &Path, deadline: Instant) -> Result<()> {
    let version = tempfile::NamedTempFile::new()?;
    run(
        Command::new("sendit")
            .arg("--version")
            .stdout(version.reopen()?),
        deadline,
        Phase::Version,
    )
    .context("checking sendit 0.12.0")?;
    ensure!(
        fs::read(version.path())?.trim_ascii() == b"sendit 0.12.0",
        "expected sendit 0.12.0"
    );
    let vm = || {
        let mut cmd = Command::new("sendit");
        cmd.arg("-C").arg(input);
        cmd
    };
    let mount = format!(
        "{}:/mnt/result:rw",
        output.to_str().context("non-UTF8 temporary directory")?
    );
    let result = (|| -> Result<()> {
        logged_run(
            vm().args([
                "run",
                "--detach",
                "--image",
                &args.image,
                "--read-only",
                "--expose-git=false",
                "--network",
                "internet",
                "--mount",
                &mount,
            ]),
            deadline,
            args.verbose,
            Phase::Work(Progress::new(
                "Starting disposable sendit VM…",
                args.verbose,
            )),
        )
        .context("booting sendit")?;
        let interactive =
            args.agent_script.is_none() && io::stdin().is_terminal() && io::stdout().is_terminal();
        if interactive {
            run(
                vm().args(["ssh", "bash", "./run.sh", "/mnt/result", "login"]),
                deadline,
                Phase::Login,
            )
            .context("Claude login in guest failed")?;
        }
        logged_run(
            vm().args(["ssh", "bash", "./run.sh", "/mnt/result"]),
            deadline,
            args.verbose,
            Phase::Work(Progress::new(
                "Investigating and regenerating files in the VM…",
                args.verbose,
            )),
        )
        .context("guest review failed")
    })();

    // Only the fresh temporary project owns this VM. Stop before reading
    // untrusted guest outputs, even if the SSH session or agent failed.
    eprintln!("Cleaning up VM…");
    let cleanup = |cmd: &mut Command| {
        logged_run(
            cmd,
            Instant::now() + Duration::from_secs(60),
            args.verbose,
            Phase::Cleanup,
        )
    };
    let stop = cleanup(vm().arg("stop"));
    let reset = cleanup(vm().args(["reset", "--yes"]));
    if let Err(e) = reset {
        bail!(
            "VM cleanup failed for {}: {e:#}; stop: {stop:?}; run: {result:?}",
            input.display()
        )
    }
    eprintln!("✓ VM cleaned up");
    result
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
