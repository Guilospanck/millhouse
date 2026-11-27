//! Run a program with a hard time limit and capture what it prints.
use std::io::{self, Read, Write};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

/// How much of stdout is kept; the rest is read and dropped.
const STDOUT_MAX: usize = 1 << 20;
/// How many characters of stderr are kept.
const STDERR_CHARS: usize = 400;
/// After the child exited, how long to wait for a grandchild that keeps a pipe open.
const PIPE_GRACE: Duration = Duration::from_millis(500);

/// What a finished (or killed) program printed.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Captured {
    /// `None`: killed by the limit (or by a signal).
    pub code: Option<i32>,
    pub stdout: String,
    /// The first 400 characters.
    pub stderr: String,
    pub timed_out: bool,
}

/// Reads `r` to the end into `buf` (keeping at most `max` bytes), then signals `done`.
fn drain(
    mut r: impl Read + Send + 'static,
    buf: Arc<Mutex<Vec<u8>>>,
    max: usize,
    done: mpsc::Sender<()>,
) {
    std::thread::spawn(move || {
        let mut chunk = [0u8; 8192];
        while let Ok(n) = r.read(&mut chunk) {
            if n == 0 {
                break;
            }
            let mut b = buf.lock().unwrap();
            let room = max.saturating_sub(b.len());
            b.extend_from_slice(&chunk[..n.min(room)]);
        }
        let _ = done.send(());
    });
}

fn text(buf: &Mutex<Vec<u8>>) -> String {
    String::from_utf8_lossy(&buf.lock().unwrap()).into_owned()
}

/// Runs `program args` with stdin `/dev/null`. At `limit` the child (and its process
/// group) is killed and reaped and `timed_out` is set. A program that does not exist is
/// the `io::Error` of `spawn` (`NotFound`).
pub fn run_limited(program: &str, args: &[String], limit: Duration) -> io::Result<Captured> {
    run_limited_in(program, args, limit, None)
}

/// [`run_limited`] with the working directory `cwd` (`None`: this process's).
pub fn run_limited_in(
    program: &str,
    args: &[String],
    limit: Duration,
    cwd: Option<&Path>,
) -> io::Result<Captured> {
    run_inner(program, args, None, limit, cwd)
}

/// [`run_limited`] with `input` written to the child's stdin, which is then closed. The
/// write runs on its own thread, so a child that never reads cannot outlast the limit.
pub fn run_limited_stdin(
    program: &str,
    args: &[String],
    input: &[u8],
    limit: Duration,
) -> io::Result<Captured> {
    run_inner(program, args, Some(input), limit, None)
}

fn run_inner(
    program: &str,
    args: &[String],
    input: Option<&[u8]>,
    limit: Duration,
    cwd: Option<&Path>,
) -> io::Result<Captured> {
    let mut cmd = Command::new(program);
    if let Some(dir) = cwd {
        cmd.current_dir(dir);
    }
    let mut child = cmd
        .args(args)
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        // Own process group, so the limit also kills what the program started.
        .process_group(0)
        .spawn()?;
    if let (Some(input), Some(mut stdin)) = (input, child.stdin.take()) {
        let input = input.to_vec();
        // A broken pipe (the child exited without reading) is the child's business.
        std::thread::spawn(move || {
            let _ = stdin.write_all(&input);
        });
    }
    let out = Arc::new(Mutex::new(Vec::new()));
    let err = Arc::new(Mutex::new(Vec::new()));
    let (done_tx, done_rx) = mpsc::channel();
    drain(
        child.stdout.take().expect("piped"),
        out.clone(),
        STDOUT_MAX,
        done_tx.clone(),
    );
    drain(
        child.stderr.take().expect("piped"),
        err.clone(),
        4 * STDERR_CHARS,
        done_tx,
    );
    let start = Instant::now();
    let (status, timed_out) = loop {
        if let Some(s) = child.try_wait()? {
            break (Some(s), false);
        }
        if start.elapsed() >= limit {
            // SAFETY: plain syscall on the group this function created.
            unsafe { libc::killpg(child.id() as i32, libc::SIGKILL) };
            let _ = child.kill();
            let _ = child.wait();
            break (None, true);
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    // Both readers end when the pipes close; a grandchild may hold them open.
    let grace = Instant::now() + PIPE_GRACE;
    for _ in 0..2 {
        let left = grace.saturating_duration_since(Instant::now());
        if done_rx.recv_timeout(left).is_err() {
            break;
        }
    }
    Ok(Captured {
        code: status.and_then(|s| s.code()),
        stdout: text(&out),
        stderr: text(&err).chars().take(STDERR_CHARS).collect(),
        timed_out,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn run_limited_kills_at_the_limit() {
        let start = Instant::now();
        let c = run_limited(
            "sh",
            &["-c".to_string(), "sleep 30".to_string()],
            Duration::from_millis(300),
        )
        .unwrap();
        assert!(c.timed_out);
        assert_eq!(c.code, None);
        assert!(
            start.elapsed() < Duration::from_secs(2),
            "{:?}",
            start.elapsed()
        );
    }

    #[test]
    fn run_limited_captures_stdout_and_exit_code() {
        let c = run_limited(
            "sh",
            &[
                "-c".to_string(),
                "echo hi; echo oops >&2; exit 3".to_string(),
            ],
            Duration::from_secs(5),
        )
        .unwrap();
        assert_eq!(c.code, Some(3));
        assert_eq!(c.stdout, "hi\n");
        assert_eq!(c.stderr, "oops\n");
        assert!(!c.timed_out);
    }

    #[test]
    fn run_limited_missing_program_is_notfound() {
        let e =
            run_limited("/nonexistent/millhouse-nope", &[], Duration::from_secs(1)).unwrap_err();
        assert_eq!(e.kind(), std::io::ErrorKind::NotFound);
    }

    #[test]
    fn stderr_is_cut_to_400_chars() {
        let c = run_limited(
            "sh",
            &[
                "-c".to_string(),
                "head -c 1000 /dev/zero | tr '\\0' x >&2".to_string(),
            ],
            Duration::from_secs(5),
        )
        .unwrap();
        assert_eq!(c.stderr.chars().count(), 400);
    }
}
