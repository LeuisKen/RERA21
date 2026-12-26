//! Bounded read-only helpers for platform indexes and installation records.
use std::io::Read;
use std::process::{Command, Stdio};
use std::sync::{
    atomic::{AtomicBool, Ordering::Relaxed},
    mpsc,
};
use std::thread;
use std::time::{Duration, Instant};

const MAX_OUTPUT: u64 = 4 * 1024 * 1024;
const TIMEOUT: Duration = Duration::from_secs(5);
const POLL: Duration = Duration::from_millis(20);

fn read_output(stream: impl Read) -> Option<Vec<u8>> {
    let mut bytes = Vec::new();
    stream.take(MAX_OUTPUT + 1).read_to_end(&mut bytes).ok()?;
    (bytes.len() as u64 <= MAX_OUTPUT).then_some(bytes)
}

pub(super) fn output(mut cmd: Command, cancel: &AtomicBool) -> Option<Vec<u8>> {
    if cancel.load(Relaxed) {
        return None;
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 1 << 27;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let start = Instant::now();
    let mut child = cmd
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()
        .ok()?;

    // Drain concurrently so a full pipe cannot block the child. Keep the same
    // deadline for process exit and EOF, even if another handle holds the pipe.
    let (tx, rx) = mpsc::sync_channel(1);
    let pipe = child.stdout.take();
    let reader = thread::Builder::new()
        .name("game-data-query".into())
        .spawn(move || {
            if let Some(bytes) = pipe.and_then(read_output) {
                let _ = tx.send(bytes);
            }
        });
    let mut bytes = None;
    while reader.is_ok() && !cancel.load(Relaxed) && start.elapsed() < TIMEOUT {
        if bytes.is_none() {
            match rx.try_recv() {
                Ok(data) => bytes = Some(data),
                Err(mpsc::TryRecvError::Disconnected) => break,
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
        match child.try_wait() {
            Ok(Some(status)) if !status.success() => return None,
            Ok(Some(_)) if bytes.is_some() => return bytes,
            Err(_) => break,
            _ => thread::sleep(POLL),
        }
    }
    let _ = child.kill();
    let _ = child.wait();
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_full_output_but_never_truncates_to_a_partial_path() {
        let data = std::io::repeat(b'x');
        assert_eq!(
            read_output(data.take(MAX_OUTPUT)).unwrap().len() as u64,
            MAX_OUTPUT
        );
        assert!(read_output(std::io::repeat(0)).is_none());
    }

    #[cfg(unix)]
    #[test]
    fn captures_only_successful_stdout_and_can_cancel_a_blocked_reader() {
        let run = |cmd: &str| {
            let mut child = Command::new("/bin/sh");
            child.args(["-c", cmd]);
            child
        };
        let cancel = AtomicBool::new(false);
        assert_eq!(
            output(run("printf ok; printf warning >&2"), &cancel).as_deref(),
            Some(b"ok".as_slice())
        );
        assert!(output(run("printf result; exit 1"), &cancel).is_none());
        thread::scope(|scope| {
            scope.spawn(|| {
                thread::sleep(Duration::from_millis(50));
                cancel.store(true, Relaxed);
            });
            let start = Instant::now();
            assert!(output(run("exec /bin/sleep 4"), &cancel).is_none());
            assert!(start.elapsed() < Duration::from_secs(3));
        });
    }
}
