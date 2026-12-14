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
    if !interactive {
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
            if !interactive {
                // The child leads its own process group and has not been reaped.
                unsafe {
                    libc::killpg(child.id() as i32, libc::SIGKILL);
                }
            }
            let _ = child.kill();
            let _ = child.wait();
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
    bail!("sendit unavailable")
}
