use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

/// The program of a tools image that readies a workspace.
const PROGRAM: &str = "fournil-prepare";
/// How much of the end of its output is kept.
const KEPT: usize = 8 * 1024;
/// How long its output is read once it ended: what it left in the background may hold it open.
const DRAIN: Duration = Duration::from_millis(500);

/// Runs the image's `fournil-prepare` in `workspace`, once found on the `PATH`; an image without
/// one needs no preparation. The end of its output is in the error when it fails.
///
/// # Errors
///
/// It cannot start, or fails.
pub fn prepare(workspace: &Path) -> io::Result<()> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let Some(program) = find(&path, PROGRAM) else {
        return Ok(());
    };
    let (mut output, writer) = io::pipe()?;
    let mut command = Command::new(program);
    command
        .current_dir(workspace)
        .env_remove("BASH_ENV")
        .stdin(std::process::Stdio::null())
        .stdout(writer.try_clone()?)
        .stderr(writer);
    let mut child = command.spawn()?;
    // It holds the pipe's writers.
    drop(command);
    let kept = Arc::new(Mutex::new(Vec::new()));
    let into = Arc::clone(&kept);
    let reading = std::thread::spawn(move || {
        let mut chunk = [0; 8192];
        while let Ok(read @ 1..) = output.read(&mut chunk) {
            let mut kept = into.lock().unwrap_or_else(PoisonError::into_inner);
            kept.extend_from_slice(&chunk[..read]);
            let excess = kept.len().saturating_sub(KEPT);
            kept.drain(..excess);
        }
    });
    let status = child.wait()?;
    if status.success() {
        return Ok(());
    }
    let since = std::time::Instant::now();
    while !reading.is_finished() && since.elapsed() < DRAIN {
        std::thread::sleep(Duration::from_millis(10));
    }
    let kept = kept.lock().unwrap_or_else(PoisonError::into_inner);
    let output = String::from_utf8_lossy(&kept);
    Err(io::Error::other(format!(
        "{PROGRAM} failed ({status}): {}",
        output.trim()
    )))
}

fn find(path: &std::ffi::OsStr, program: &str) -> Option<PathBuf> {
    std::env::split_paths(path)
        .map(|dir| dir.join(program))
        .find(|candidate| candidate.is_file())
}
