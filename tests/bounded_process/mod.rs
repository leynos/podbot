//! Bounded subprocess execution for integration tests.
//!
//! Tests that run the compiled binary must not wait forever on a stalled
//! child. This module drains both output pipes on helper threads and kills
//! the child when its deadline expires.
//!
//! The repository deliberately does not depend on `ortho_config_test_helpers`,
//! so this is the local bounded runner rather than the upstream helper.

use std::io::{self, Read};
use std::process::{Command, Output, Stdio};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Run `command` to completion, failing if it exceeds `timeout`.
///
/// Both streams are drained on helper threads so a verbose child cannot block
/// on a full pipe.
///
/// # Errors
///
/// Returns the spawn, wait or pipe error, or
/// [`io::ErrorKind::TimedOut`] when the deadline expires.
pub(crate) fn run_with_deadline(command: &mut Command, timeout: Duration) -> io::Result<Output> {
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let stdout_pipe = child
        .stdout
        .take()
        .ok_or_else(|| io::Error::other("child stdout pipe is unavailable"))?;
    let stderr_pipe = child
        .stderr
        .take()
        .ok_or_else(|| io::Error::other("child stderr pipe is unavailable"))?;
    let stdout_reader = spawn_reader(stdout_pipe);
    let stderr_reader = spawn_reader(stderr_pipe);

    let deadline = Instant::now() + timeout;
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if Instant::now() >= deadline {
            drop(child.kill());
            drop(child.wait());
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "child process exceeded its deadline",
            ));
        }
        std::thread::sleep(Duration::from_millis(10));
    };

    let stdout = join_reader(stdout_reader)?;
    let stderr = join_reader(stderr_reader)?;
    Ok(Output {
        status,
        stdout,
        stderr,
    })
}

/// Drain `pipe` on a helper thread.
fn spawn_reader(mut pipe: impl Read + Send + 'static) -> JoinHandle<io::Result<Vec<u8>>> {
    std::thread::spawn(move || {
        let mut buffer = Vec::new();
        pipe.read_to_end(&mut buffer)?;
        Ok(buffer)
    })
}

/// Join an output reader, converting a panic into an I/O error.
fn join_reader(reader: JoinHandle<io::Result<Vec<u8>>>) -> io::Result<Vec<u8>> {
    reader
        .join()
        .map_err(|_| io::Error::other("output reader thread panicked"))?
}
