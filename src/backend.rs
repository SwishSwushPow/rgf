use crate::{Args, review::Request};
use anyhow::{Context, Result, bail, ensure};
use std::{
    fs,
    os::unix::process::CommandExt,
    path::Path,
    process::{Command, Stdio},
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::{Duration, Instant},
};

static INTERRUPTED: AtomicBool = AtomicBool::new(false);

fn run(cmd: &mut Command, deadline: Instant, interactive: bool, cleanup: bool) -> Result<()> {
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
        return run(
            Command::new(program)
                .arg(input.join("request.json"))
                .arg(output),
            deadline,
            false,
            false,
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
    use std::io::{self, IsTerminal};
    let version = tempfile::NamedTempFile::new()?;
    run(
        Command::new("sendit")
            .arg("--version")
            .stdout(version.reopen()?),
        deadline,
        false,
        false,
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
        run(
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
            false,
            false,
        )
        .context("booting sendit")?;
        let interactive =
            args.agent_script.is_none() && io::stdin().is_terminal() && io::stdout().is_terminal();
        if interactive {
            run(
                vm().args(["ssh", "bash", "./run.sh", "/mnt/result", "login"]),
                deadline,
                true,
                false,
            )
            .context("Claude login in guest failed")?;
        }
        run(
            vm().args(["ssh", "bash", "./run.sh", "/mnt/result"]),
            deadline,
            false,
            false,
        )
        .context("guest review failed")
    })();

    // Only the fresh temporary project owns this VM. Stop before reading
    // untrusted guest outputs, even if the SSH session or agent failed.
    let cleanup =
        |cmd: &mut Command| run(cmd, Instant::now() + Duration::from_secs(60), false, true);
    let stop = cleanup(vm().arg("stop"));
    let reset = cleanup(vm().args(["reset", "--yes"]));
    if let Err(e) = reset {
        bail!(
            "VM cleanup failed for {}: {e:#}; stop: {stop:?}; run: {result:?}",
            input.display()
        )
    }
    result
}
