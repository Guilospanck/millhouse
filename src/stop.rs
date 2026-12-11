//! `millhouse stop`: ask the server to shut down, then make sure it is gone.

use crate::config;
use crate::mcp_admin::api_request;
use crate::tui::client::{server_port, server_token};
use std::io;
use std::path::Path;
use std::time::{Duration, Instant};

/// The note `stop` and `reset` print: stopping the server leaves osh's agents alone.
pub const OSH_NOTE: &str =
    "agents running in osh keep running (their sandboxes and tmux sessions were not stopped)";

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
    /// Time since `stop` began.
    fn elapsed(&self) -> Duration;
    fn sleep(&self, d: Duration);
    fn running(&self) -> bool;
    fn pid(&self) -> Option<i32>;
    /// Ask for a graceful shutdown, giving up after `limit`; a failure is not an error
    /// (the server may be hung).
    fn request_shutdown(&self, limit: Duration);
    fn signal(&self, pid: i32, sig: i32);
    /// Whether `pid` leads its own process group (a detached server does: `setsid`).
    fn leads_group(&self, pid: i32) -> bool;
}

struct Real<'a> {
    home: &'a Path,
    began: Instant,
}

impl Ops for Real<'_> {
    fn elapsed(&self) -> Duration {
        self.began.elapsed()
    }

    fn sleep(&self, d: Duration) {
        std::thread::sleep(d);
    }

    fn running(&self) -> bool {
        config::server_running(self.home)
    }

    fn pid(&self) -> Option<i32> {
        // A server from before the lock held a pid: ask `lsof` who holds the lock file.
        config::serve_pid(self.home)
            .or_else(|| lsof_holder(&self.home.join(config::SERVE_LOCK_FILE)))
    }

    fn request_shutdown(&self, limit: Duration) {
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
                limit,
                4096,
            ));
        })
        .join();
    }

    fn signal(&self, pid: i32, sig: i32) {
        // SAFETY: `kill` takes plain integers; `pid` is above 1 (see `serve_pid`).
        unsafe { libc::kill(pid, sig) };
    }

    fn leads_group(&self, pid: i32) -> bool {
        // SAFETY: `getpgid` reads a plain integer.
        unsafe { libc::getpgid(pid) == pid }
    }
}

/// The pids in `lsof -F pc` output (lines `p<pid>` then `c<command>` per process) whose
/// command is a `millhouse` binary (lsof cuts commands at 9 characters), without `me`.
fn parse_lsof_holders(output: &str, me: i32) -> Vec<i32> {
    let mut found = Vec::new();
    let mut pid = None;
    for line in output.lines() {
        if let Some(p) = line.strip_prefix('p') {
            pid = p.trim().parse::<i32>().ok().filter(|p| *p > 1);
        } else if let Some(c) = line.strip_prefix('c')
            && let Some(p) = pid.take()
            && p != me
            && c.starts_with("millhouse")
        {
            found.push(p);
        }
    }
    found
}

/// The one `millhouse` process that has `lock` open, if `lsof` finds exactly one.
fn lsof_holder(lock: &Path) -> Option<i32> {
    let out = std::process::Command::new("lsof")
        .arg("-F")
        .arg("pc")
        .arg("--")
        .arg(lock)
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    let me = std::process::id() as i32;
    let found = parse_lsof_holders(&String::from_utf8_lossy(&out.stdout), me);
    (found.len() == 1).then(|| found[0])
}

const POLL: Duration = Duration::from_millis(50);
/// The most the shutdown request may take; it counts against `wait`.
const REQUEST_LIMIT: Duration = Duration::from_secs(2);
/// After SIGKILL the kernel needs a moment to drop the lock.
const KILL_SETTLE: Duration = Duration::from_secs(3);

/// Stop the server of `home`. Asks it to shut down and waits until `wait` after the start
/// for the lock to be free; then SIGTERM and wait until `kill_after` more; then SIGKILL.
/// Errors when the server is still there at the end (or its pid is unknown).
pub fn stop(home: &Path, wait: Duration, kill_after: Duration) -> io::Result<Stopped> {
    let ops = Real {
        home,
        began: Instant::now(),
    };
    stop_with(&ops, wait, kill_after, KILL_SETTLE)
}

/// Wait until the lock is free or `ops.elapsed()` reaches `until`.
fn gone(ops: &dyn Ops, until: Duration) -> bool {
    loop {
        if ops.elapsed() >= until {
            return false;
        }
        if !ops.running() {
            return true;
        }
        ops.sleep(POLL);
    }
}

/// Signal the holder of the lock, but only if the lock is still held right now; the pid
/// is read after that check, so a pid from a lock nobody holds is never signalled.
/// `Ok(false)`: the lock was free, nothing was sent. With `group`, a holder that leads its
/// process group gets the signal for the whole group: its ssh tunnels (and other children)
/// end with it even when it could not run its own handler (SIGKILL runs none).
fn signal_holder(ops: &dyn Ops, sig: i32, group: bool) -> io::Result<bool> {
    if !ops.running() {
        return Ok(false);
    }
    let Some(pid) = ops.pid() else {
        return Err(io::Error::other(
            "the server does not shut down and its pid is unknown (it started before serve.lock held one, and lsof found no single millhouse process holding it); stop it by hand with: pkill -f \"millhouse serve\"",
        ));
    };
    if group && ops.leads_group(pid) {
        ops.signal(-pid, sig);
    } else {
        ops.signal(pid, sig);
    }
    Ok(true)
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
    // Both limits count from here, the request included.
    ops.request_shutdown(REQUEST_LIMIT.min(wait));
    if gone(ops, wait) || !signal_holder(ops, libc::SIGTERM, false)? {
        return Ok(Stopped::Stopped);
    }
    if gone(ops, wait + kill_after) || !signal_holder(ops, libc::SIGKILL, true)? {
        return Ok(Stopped::Forced);
    }
    if gone(ops, wait + kill_after + settle) {
        return Ok(Stopped::Forced);
    }
    Err(io::Error::other(
        "the server is still running after SIGKILL",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};
    use std::process::{Child, Command, Stdio};

    const SHORT: Duration = Duration::from_millis(150);

    const WAIT: Duration = Duration::from_secs(10);
    const KILL: Duration = Duration::from_secs(5);
    const SETTLE: Duration = Duration::from_secs(3);

    /// A server that runs until `dies_on` is received (0: never), on an injected clock:
    /// `sleep` moves it, nothing really waits.
    struct Fake {
        alive: Cell<bool>,
        pid: Option<i32>,
        dies_on: i32,
        dies_on_request: bool,
        /// How long the request hangs (it returns at its limit at the latest).
        request_takes: Duration,
        /// The lock is free from this time on, however it got free.
        free_at: Option<Duration>,
        clock: Cell<Duration>,
        calls: RefCell<Vec<String>>,
        /// When each signal was sent.
        signals: RefCell<Vec<(i32, Duration)>>,
        /// The server leads its process group.
        leader: bool,
    }

    impl Fake {
        fn new(alive: bool, pid: Option<i32>, dies_on: i32, dies_on_request: bool) -> Fake {
            Fake {
                alive: Cell::new(alive),
                pid,
                dies_on,
                dies_on_request,
                request_takes: Duration::ZERO,
                free_at: None,
                clock: Cell::default(),
                calls: RefCell::default(),
                signals: RefCell::default(),
                leader: false,
            }
        }
    }

    impl Ops for Fake {
        fn elapsed(&self) -> Duration {
            self.clock.get()
        }
        fn sleep(&self, d: Duration) {
            self.clock.set(self.clock.get() + d);
        }
        fn running(&self) -> bool {
            self.alive.get() && self.free_at.is_none_or(|t| self.clock.get() < t)
        }
        fn pid(&self) -> Option<i32> {
            self.pid
        }
        fn request_shutdown(&self, limit: Duration) {
            self.calls.borrow_mut().push("request".into());
            self.sleep(self.request_takes.min(limit));
            if self.dies_on_request {
                self.alive.set(false);
            }
        }
        fn signal(&self, pid: i32, sig: i32) {
            self.calls.borrow_mut().push(format!("signal {pid} {sig}"));
            self.signals.borrow_mut().push((sig, self.clock.get()));
            if sig == self.dies_on {
                self.alive.set(false);
            }
        }
        fn leads_group(&self, pid: i32) -> bool {
            self.leader && pid > 1
        }
    }

    fn near(at: Duration, secs: u64) -> bool {
        at >= Duration::from_secs(secs)
            && at < Duration::from_secs(secs) + Duration::from_millis(200)
    }

    #[test]
    fn stop_when_nothing_runs_says_not_running() {
        let f = Fake::new(false, None, 0, false);
        assert_eq!(
            stop_with(&f, WAIT, KILL, SETTLE).unwrap(),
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
        assert_eq!(stop_with(&f, WAIT, KILL, SETTLE).unwrap(), Stopped::Stopped);
        assert_eq!(*f.calls.borrow(), ["request"]);
    }

    #[test]
    fn stop_escalates_to_sigterm_then_sigkill() {
        let term = Fake::new(true, Some(4242), libc::SIGTERM, false);
        assert_eq!(
            stop_with(&term, WAIT, KILL, SETTLE).unwrap(),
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
            stop_with(&kill, WAIT, KILL, SETTLE).unwrap(),
            Stopped::Forced
        );
        assert_eq!(kill.calls.borrow().len(), 3);
        let never = Fake::new(true, Some(4242), 0, false);
        assert!(stop_with(&never, WAIT, KILL, SETTLE).is_err());
    }

    #[test]
    fn sigkill_goes_to_the_whole_group_of_a_detached_server() {
        let mut f = Fake::new(true, Some(4242), libc::SIGKILL, false);
        f.leader = true;
        assert_eq!(stop_with(&f, WAIT, KILL, SETTLE).unwrap(), Stopped::Forced);
        assert_eq!(
            *f.calls.borrow(),
            [
                "request".to_string(),
                // SIGTERM stays the server's own: it kills its tunnels itself.
                format!("signal 4242 {}", libc::SIGTERM),
                format!("signal -4242 {}", libc::SIGKILL),
            ]
        );
    }

    #[test]
    fn a_hung_request_does_not_push_the_signals_later() {
        let mut f = Fake::new(true, Some(4242), libc::SIGKILL, false);
        f.request_takes = Duration::from_secs(60);
        assert_eq!(stop_with(&f, WAIT, KILL, SETTLE).unwrap(), Stopped::Forced);
        let sent = f.signals.borrow();
        assert_eq!(sent.len(), 2);
        assert_eq!(sent[0].0, libc::SIGTERM);
        assert!(near(sent[0].1, 10), "SIGTERM at {:?}", sent[0].1);
        assert_eq!(sent[1].0, libc::SIGKILL);
        assert!(near(sent[1].1, 15), "SIGKILL at {:?}", sent[1].1);
    }

    #[test]
    fn no_signal_goes_to_a_pid_whose_lock_nobody_holds() {
        // The lock frees right at the end of the wait: the server just ended.
        let mut f = Fake::new(true, Some(4242), 0, false);
        f.free_at = Some(WAIT);
        assert_eq!(stop_with(&f, WAIT, KILL, SETTLE).unwrap(), Stopped::Stopped);
        assert_eq!(*f.calls.borrow(), ["request"], "no signal was sent");
        // The same before SIGKILL: SIGTERM went out while it was held.
        let mut g = Fake::new(true, Some(4242), 0, false);
        g.free_at = Some(WAIT + KILL);
        assert_eq!(stop_with(&g, WAIT, KILL, SETTLE).unwrap(), Stopped::Forced);
        assert_eq!(g.signals.borrow().len(), 1);
        assert_eq!(g.signals.borrow()[0].0, libc::SIGTERM);
    }

    #[test]
    fn lsof_output_is_parsed_to_millhouse_pids() {
        let out = "p4242\ncmillhouse\np99\ncvim\np7\ncmillhouse\np1\ncmillhouse\np55\ncmillhouse\n";
        assert_eq!(parse_lsof_holders(out, 55), vec![4242, 7]);
        assert!(parse_lsof_holders("", 1).is_empty());
        assert!(parse_lsof_holders("pabc\ncmillhouse\n", 1).is_empty());
    }

    #[test]
    fn stop_without_a_pid_fails_after_the_request() {
        let f = Fake::new(true, None, 0, false);
        let e = stop_with(&f, WAIT, KILL, SETTLE).unwrap_err();
        assert!(e.to_string().contains("pid is unknown"), "{e}");
        assert!(
            e.to_string().contains("pkill -f \"millhouse serve\""),
            "{e}"
        );
        assert_eq!(*f.calls.borrow(), ["request"]);
    }

    /// Real signals against a private child; "running" is "the child is not reaped yet".
    struct Proc(RefCell<Child>, Instant);

    impl Ops for Proc {
        fn elapsed(&self) -> Duration {
            self.1.elapsed()
        }
        fn sleep(&self, d: Duration) {
            std::thread::sleep(d);
        }
        fn running(&self) -> bool {
            self.0.borrow_mut().try_wait().unwrap().is_none()
        }
        fn pid(&self) -> Option<i32> {
            Some(self.0.borrow().id() as i32)
        }
        fn request_shutdown(&self, _limit: Duration) {}
        fn signal(&self, pid: i32, sig: i32) {
            unsafe { libc::kill(pid, sig) };
        }
        fn leads_group(&self, pid: i32) -> bool {
            unsafe { libc::getpgid(pid) == pid }
        }
    }

    #[test]
    fn a_stuck_group_leader_is_killed_with_its_children() {
        use std::os::unix::process::CommandExt;
        let d = tempfile::tempdir().unwrap();
        let pidfile = d.path().join("child");
        // A "server" that ignores SIGTERM (a stuck runtime) and has a child (its ssh).
        let script = format!(
            "trap '' TERM; sleep 60 & echo $! > '{}'; wait",
            pidfile.display()
        );
        let p = Proc(
            RefCell::new(
                Command::new("sh")
                    .args(["-c", &script])
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .process_group(0)
                    .spawn()
                    .unwrap(),
            ),
            Instant::now(),
        );
        let start = Instant::now();
        let child: i32 = loop {
            if let Some(n) = std::fs::read_to_string(&pidfile)
                .ok()
                .and_then(|t| t.trim().parse().ok())
            {
                break n;
            }
            assert!(start.elapsed() < Duration::from_secs(5), "no child");
            std::thread::sleep(Duration::from_millis(20));
        };
        assert_eq!(
            stop_with(&p, SHORT, SHORT, Duration::from_secs(3)).unwrap(),
            Stopped::Forced
        );
        // The orphaned child is reparented and reaped by init; it must be gone.
        let gone = (0..100).any(|_| {
            std::thread::sleep(Duration::from_millis(20));
            unsafe { libc::kill(child, 0) != 0 }
        });
        assert!(gone, "the child of the killed server survived");
    }

    fn spawn(script: &str) -> Proc {
        Proc(
            RefCell::new(
                Command::new("sh")
                    .args(["-c", script])
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn()
                    .unwrap(),
            ),
            Instant::now(),
        )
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
