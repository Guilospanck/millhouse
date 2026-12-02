//! `millhouse stop`: ask the server to shut down, then make sure it is gone.

use crate::config;
use crate::mcp_admin::api_request;
use crate::tui::client::{server_port, server_token};
use std::io;
use std::path::Path;
use std::time::{Duration, Instant};

/// What `stop` found and did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stopped {
    /// No server held the lock; nothing was done.
    NotRunning,
    /// The server shut down after the request.
    Stopped,
    /// The server ignored the request; SIGTERM or SIGKILL ended it.
    Forced,
}

/// The effects `stop` needs, so the escalation can be tested without a real server.
trait Ops {
    fn running(&self) -> bool;
    fn pid(&self) -> Option<i32>;
    /// Ask for a graceful shutdown; a failure is not an error (the server may be hung).
    fn request_shutdown(&self);
    fn signal(&self, pid: i32, sig: i32);
}

struct Real<'a> {
    home: &'a Path,
}

impl Ops for Real<'_> {
    fn running(&self) -> bool {
        config::server_running(self.home)
    }

    fn pid(&self) -> Option<i32> {
        config::serve_pid(self.home)
    }

    fn request_shutdown(&self) {
        let (Ok(port), Ok(token)) = (server_port(self.home), server_token(self.home)) else {
            return;
        };
        // Its own thread and runtime: `stop` is plain blocking code.
        let _ = std::thread::spawn(move || {
            let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            else {
                return;
            };
            let _ = rt.block_on(api_request(
                port,
                &token,
                "POST",
                "/api/shutdown",
                None,
                Duration::from_secs(3),
                4096,
            ));
        })
        .join();
    }

    fn signal(&self, pid: i32, sig: i32) {
        // SAFETY: `kill` takes plain integers; `pid` is above 1 (see `serve_pid`).
        unsafe { libc::kill(pid, sig) };
    }
}

const POLL: Duration = Duration::from_millis(50);
/// After SIGKILL the kernel needs a moment to drop the lock.
const KILL_SETTLE: Duration = Duration::from_secs(3);

/// Stop the server of `home`. Asks it to shut down and waits up to `wait` for the lock to
/// be free; then SIGTERM and `kill_after`; then SIGKILL. Errors when the server is still
/// there at the end (or its pid is unknown).
pub fn stop(home: &Path, wait: Duration, kill_after: Duration) -> io::Result<Stopped> {
    stop_with(&Real { home }, wait, kill_after, KILL_SETTLE)
}

fn gone(ops: &dyn Ops, within: Duration) -> bool {
    let deadline = Instant::now() + within;
    loop {
        if !ops.running() {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(POLL);
    }
}

fn stop_with(
    ops: &dyn Ops,
    wait: Duration,
    kill_after: Duration,
    settle: Duration,
) -> io::Result<Stopped> {
    if !ops.running() {
        return Ok(Stopped::NotRunning);
    }
    ops.request_shutdown();
    if gone(ops, wait) {
        return Ok(Stopped::Stopped);
    }
    let Some(pid) = ops.pid() else {
        return Err(io::Error::other(
            "the server does not shut down and its pid is unknown (serve.lock holds none)",
        ));
    };
    ops.signal(pid, libc::SIGTERM);
    if gone(ops, kill_after) {
        return Ok(Stopped::Forced);
    }
    ops.signal(pid, libc::SIGKILL);
    if gone(ops, settle) {
        return Ok(Stopped::Forced);
    }
    Err(io::Error::other(format!(
        "the server (pid {pid}) is still running after SIGKILL"
    )))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};
    use std::process::{Child, Command, Stdio};

    const SHORT: Duration = Duration::from_millis(150);

    /// Runs until `dies_on` is received (0: never), counting the calls.
    struct Fake {
        alive: Cell<bool>,
        pid: Option<i32>,
        dies_on: i32,
        dies_on_request: bool,
        calls: RefCell<Vec<String>>,
    }

    impl Fake {
        fn new(alive: bool, pid: Option<i32>, dies_on: i32, dies_on_request: bool) -> Fake {
            Fake {
                alive: Cell::new(alive),
                pid,
                dies_on,
                dies_on_request,
                calls: RefCell::default(),
            }
        }
    }

    impl Ops for Fake {
        fn running(&self) -> bool {
            self.alive.get()
        }
        fn pid(&self) -> Option<i32> {
            self.pid
        }
        fn request_shutdown(&self) {
            self.calls.borrow_mut().push("request".into());
            if self.dies_on_request {
                self.alive.set(false);
            }
        }
        fn signal(&self, pid: i32, sig: i32) {
            self.calls.borrow_mut().push(format!("signal {pid} {sig}"));
            if sig == self.dies_on {
                self.alive.set(false);
            }
        }
    }

    #[test]
    fn stop_when_nothing_runs_says_not_running() {
        let f = Fake::new(false, None, 0, false);
        assert_eq!(
            stop_with(&f, SHORT, SHORT, SHORT).unwrap(),
            Stopped::NotRunning
        );
        assert!(f.calls.borrow().is_empty(), "nothing else happens");
        // And the real thing, on an empty home.
        let d = tempfile::tempdir().unwrap();
        assert_eq!(stop(d.path(), SHORT, SHORT).unwrap(), Stopped::NotRunning);
    }

    #[test]
    fn stop_ends_at_the_request_when_the_server_obeys() {
        let f = Fake::new(true, Some(4242), 0, true);
        assert_eq!(
            stop_with(&f, SHORT, SHORT, SHORT).unwrap(),
            Stopped::Stopped
        );
        assert_eq!(*f.calls.borrow(), ["request"]);
    }

    #[test]
    fn stop_escalates_to_sigterm_then_sigkill() {
        let term = Fake::new(true, Some(4242), libc::SIGTERM, false);
        assert_eq!(
            stop_with(&term, SHORT, SHORT, SHORT).unwrap(),
            Stopped::Forced
        );
        assert_eq!(
            *term.calls.borrow(),
            [
                "request".to_string(),
                format!("signal 4242 {}", libc::SIGTERM)
            ]
        );
        let kill = Fake::new(true, Some(4242), libc::SIGKILL, false);
        assert_eq!(
            stop_with(&kill, SHORT, SHORT, SHORT).unwrap(),
            Stopped::Forced
        );
        assert_eq!(kill.calls.borrow().len(), 3);
        let never = Fake::new(true, Some(4242), 0, false);
        assert!(stop_with(&never, SHORT, SHORT, SHORT).is_err());
    }

    #[test]
    fn stop_without_a_pid_fails_after_the_request() {
        let f = Fake::new(true, None, 0, false);
        let e = stop_with(&f, SHORT, SHORT, SHORT).unwrap_err();
        assert!(e.to_string().contains("pid is unknown"), "{e}");
        assert_eq!(*f.calls.borrow(), ["request"]);
    }

    /// Real signals against a private child; "running" is "the child is not reaped yet".
    struct Proc(RefCell<Child>);

    impl Ops for Proc {
        fn running(&self) -> bool {
            self.0.borrow_mut().try_wait().unwrap().is_none()
        }
        fn pid(&self) -> Option<i32> {
            Some(self.0.borrow().id() as i32)
        }
        fn request_shutdown(&self) {}
        fn signal(&self, pid: i32, sig: i32) {
            unsafe { libc::kill(pid, sig) };
        }
    }

    fn spawn(script: &str) -> Proc {
        Proc(RefCell::new(
            Command::new("sh")
                .args(["-c", script])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .unwrap(),
        ))
    }

    impl Drop for Proc {
        fn drop(&mut self) {
            let _ = self.0.get_mut().kill();
            let _ = self.0.get_mut().wait();
        }
    }

    #[test]
    fn stop_sends_a_real_sigterm() {
        // `exec` makes the child `sleep` itself, which dies on SIGTERM.
        let p = spawn("exec sleep 60");
        let r = stop_with(&p, SHORT, Duration::from_secs(5), SHORT).unwrap();
        assert_eq!(r, Stopped::Forced);
    }

    #[test]
    fn stop_kills_a_server_that_ignores_the_request() {
        // Ignores SIGTERM (so do its `sleep` children); only SIGKILL ends it.
        let p = spawn("trap '' TERM; while :; do sleep 1; done");
        // Let the shell install the trap before the first signal.
        std::thread::sleep(Duration::from_millis(300));
        let t = Instant::now();
        let r = stop_with(&p, SHORT, SHORT, Duration::from_secs(5)).unwrap();
        assert_eq!(r, Stopped::Forced);
        assert!(t.elapsed() < Duration::from_secs(6));
        assert!(!p.running());
    }
}
