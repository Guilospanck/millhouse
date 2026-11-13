//! Process helpers: line cleaning, output pumps, finite commands and managed
//! long-running children (each in its own process group).

use crate::actions::Which;
use crate::status::Status;
use std::io::{BufRead, BufReader, Read};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::mpsc::Sender;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

/// Everything background threads tell the UI thread.
pub enum Msg {
    Line(String),
    Status(Status),
    /// A finite action ended.
    Finished {
        label: String,
        ok: bool,
        detail: String,
    },
    /// A finite action's steps all passed: start this child.
    StartManaged(Which, Vec<String>),
}

pub type Tx = Sender<Msg>;

pub fn say(tx: &Tx, line: impl Into<String>) {
    let _ = tx.send(Msg::Line(line.into()));
}

/// Text without terminal colors, and only what a `\r` left on the line.
pub fn clean(line: &str) -> String {
    // A line ending (`\n` or `\r\n`) is not a carriage return inside the line.
    let line = line.trim_end_matches(['\n', '\r']);
    let mut out = String::new();
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\x1b' => {
                if chars.peek() == Some(&'[') {
                    chars.next();
                    for d in chars.by_ref() {
                        if d.is_ascii_alphabetic() {
                            break;
                        }
                    }
                }
            }
            '\r' => out.clear(),
            '\t' => out.push_str("  "),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}

pub fn pump<R: Read + Send + 'static>(r: R, tx: Tx) -> JoinHandle<()> {
    thread::spawn(move || {
        let mut r = BufReader::new(r);
        let mut buf = Vec::new();
        while matches!(r.read_until(b'\n', &mut buf), Ok(n) if n > 0) {
            say(&tx, clean(&String::from_utf8_lossy(&buf)));
            buf.clear();
        }
    })
}

fn command(argv: &[String], cwd: &Path) -> Command {
    let mut c = Command::new(&argv[0]);
    c.args(&argv[1..])
        .current_dir(cwd)
        .env("NO_COLOR", "1")
        .env("JUST_COLOR", "never")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0);
    c
}

fn kill_group(pgid: i32, sig: i32) -> bool {
    // SAFETY: kill(2) takes plain integers; a negative pid addresses a process group.
    unsafe { libc::kill(-pgid, sig) == 0 }
}

/// SIGTERM the process group stored in `pgid` (0 = none).
pub fn kill_pgid(pgid: i32) {
    if pgid > 0 {
        kill_group(pgid, libc::SIGTERM);
    }
}

/// Run a finite command, streaming its output to the log. `slot` holds the
/// command's process group while it runs, so the menu can kill it on quit.
pub fn run_command(tx: &Tx, argv: &[String], cwd: &Path, slot: &AtomicI32) -> Result<(), String> {
    say(tx, format!("$ {}", argv.join(" ")));
    let mut child = command(argv, cwd)
        .spawn()
        .map_err(|e| format!("{}: {e}", argv[0]))?;
    slot.store(child.id() as i32, Ordering::SeqCst);
    let out = pump(child.stdout.take().expect("piped"), tx.clone());
    let err = pump(child.stderr.take().expect("piped"), tx.clone());
    let status = child.wait();
    slot.store(0, Ordering::SeqCst);
    let _ = out.join();
    let _ = err.join();
    let status = status.map_err(|e| e.to_string())?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("{status}"))
    }
}

/// A long-running child (the server, Vite). Stopped on `Drop`.
pub struct Managed {
    child: Option<Child>,
    pgid: i32,
}

impl Managed {
    pub fn new() -> Managed {
        Managed {
            child: None,
            pgid: 0,
        }
    }

    pub fn start(&mut self, tx: &Tx, argv: &[String], cwd: &Path) -> Result<u32, String> {
        if self.child.is_some() {
            return Err("already running".into());
        }
        say(tx, format!("$ {}", argv.join(" ")));
        let mut child = command(argv, cwd)
            .spawn()
            .map_err(|e| format!("{}: {e}", argv[0]))?;
        // Detached on purpose: they end when the group's pipes close.
        pump(child.stdout.take().expect("piped"), tx.clone());
        pump(child.stderr.take().expect("piped"), tx.clone());
        self.pgid = child.id() as i32;
        let pid = child.id();
        self.child = Some(child);
        Ok(pid)
    }

    pub fn pid(&self) -> Option<u32> {
        self.child.as_ref().map(Child::id)
    }

    /// `Some(status)` once, when the child ended by itself; the leftover group
    /// members (a worker the child started) are asked to stop too.
    pub fn poll_exit(&mut self) -> Option<ExitStatus> {
        let status = self.child.as_mut()?.try_wait().ok().flatten()?;
        self.child = None;
        kill_group(self.pgid, libc::SIGTERM);
        Some(status)
    }

    /// SIGTERM to the whole group, up to 3 s of grace, then SIGKILL. A no-op
    /// (false) when nothing is running.
    pub fn stop(&mut self) -> bool {
        let Some(mut child) = self.child.take() else {
            return false;
        };
        let pg = self.pgid;
        kill_group(pg, libc::SIGTERM);
        let deadline = Instant::now() + Duration::from_secs(3);
        let mut reaped = false;
        loop {
            reaped = reaped || child.try_wait().ok().flatten().is_some();
            // Signal 0: is any member of the group left?
            if reaped && !kill_group(pg, 0) {
                return true;
            }
            if Instant::now() >= deadline {
                break;
            }
            thread::sleep(Duration::from_millis(20));
        }
        kill_group(pg, libc::SIGKILL);
        if !reaped {
            let _ = child.wait();
        }
        true
    }
}

impl Default for Managed {
    fn default() -> Self {
        Managed::new()
    }
}

impl Drop for Managed {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::{Receiver, channel};

    fn sv(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| s.to_string()).collect()
    }

    fn alive(pid: i32) -> bool {
        // SAFETY: signal 0 only checks that the process exists.
        unsafe { libc::kill(pid, 0) == 0 }
    }

    fn wait_dead(pid: i32) -> bool {
        let end = Instant::now() + Duration::from_secs(3);
        while Instant::now() < end {
            if !alive(pid) {
                return true;
            }
            thread::sleep(Duration::from_millis(20));
        }
        false
    }

    fn lines(rx: &Receiver<Msg>) -> Vec<String> {
        rx.try_iter()
            .filter_map(|m| match m {
                Msg::Line(l) => Some(l),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn clean_drops_colors_cr_and_tabs() {
        assert_eq!(clean("\x1b[31mred\x1b[0m\n"), "red");
        assert_eq!(clean("10%\r50%\r100%\n"), "100%");
        assert_eq!(clean("a\tb\r\n"), "a  b");
        assert_eq!(clean("\x1b[1;32mok\x1b[0m done"), "ok done");
        assert_eq!(clean("bell\x07"), "bell");
    }

    #[test]
    fn finite_command_streams_both_pipes_and_reports_failure() {
        let (tx, rx) = channel();
        let slot = AtomicI32::new(0);
        let cwd = std::env::current_dir().unwrap();
        let ok = run_command(
            &tx,
            &sv(&["sh", "-c", "echo out; echo err >&2"]),
            &cwd,
            &slot,
        );
        assert!(ok.is_ok());
        let l = lines(&rx);
        assert!(
            l.contains(&"out".to_string()) && l.contains(&"err".to_string()),
            "{l:?}"
        );
        assert_eq!(slot.load(Ordering::SeqCst), 0);
        let bad = run_command(&tx, &sv(&["sh", "-c", "exit 3"]), &cwd, &slot);
        assert!(bad.unwrap_err().contains('3'));
        let missing = run_command(&tx, &sv(&["no-such-program-xyz"]), &cwd, &slot);
        assert!(missing.is_err());
    }

    #[test]
    fn stop_kills_a_child() {
        let (tx, _rx) = channel();
        let mut m = Managed::new();
        let pid = m.start(&tx, &sv(&["sleep", "30"]), Path::new(".")).unwrap() as i32;
        assert!(alive(pid));
        assert!(m.stop());
        assert!(wait_dead(pid));
        assert_eq!(m.pid(), None);
    }

    /// Start a shell that backgrounds `sleep 30` and prints its pid.
    fn start_with_grandchild(m: &mut Managed) -> (i32, i32) {
        let (tx, rx) = channel();
        let pid = m
            .start(
                &tx,
                &sv(&["sh", "-c", "sleep 30 & echo gc=$!; wait"]),
                Path::new("."),
            )
            .unwrap() as i32;
        let end = Instant::now() + Duration::from_secs(5);
        loop {
            if let Ok(Msg::Line(l)) = rx.recv_timeout(Duration::from_millis(100))
                && let Some(n) = l.strip_prefix("gc=")
            {
                let gc: i32 = n.parse().unwrap();
                assert!(alive(gc));
                return (pid, gc);
            }
            assert!(Instant::now() < end, "no grandchild pid");
        }
    }

    #[test]
    fn stop_kills_the_whole_group() {
        let mut m = Managed::new();
        let (pid, gc) = start_with_grandchild(&mut m);
        assert!(m.stop());
        assert!(wait_dead(pid));
        assert!(wait_dead(gc), "grandchild survived stop");
    }

    #[test]
    fn drop_kills_the_whole_group() {
        let mut m = Managed::new();
        let (pid, gc) = start_with_grandchild(&mut m);
        drop(m);
        assert!(wait_dead(pid));
        assert!(wait_dead(gc), "grandchild survived drop");
    }

    #[test]
    fn stubborn_child_is_killed_after_grace() {
        let (tx, rx) = channel();
        let mut m = Managed::new();
        let pid = m
            .start(
                &tx,
                &sv(&[
                    "sh",
                    "-c",
                    "trap '' TERM; echo ready; while :; do sleep 1; done",
                ]),
                Path::new("."),
            )
            .unwrap() as i32;
        // Wait until the trap is installed.
        let end = Instant::now() + Duration::from_secs(5);
        while !lines(&rx).iter().any(|l| l == "ready") {
            assert!(Instant::now() < end);
            thread::sleep(Duration::from_millis(20));
        }
        let t = Instant::now();
        assert!(m.stop());
        assert!(
            t.elapsed() >= Duration::from_secs(2),
            "SIGKILL came too early"
        );
        assert!(wait_dead(pid));
    }

    #[test]
    fn stopping_an_exited_child_is_a_noop() {
        let (tx, _rx) = channel();
        let mut m = Managed::new();
        m.start(&tx, &sv(&["true"]), Path::new(".")).unwrap();
        let end = Instant::now() + Duration::from_secs(3);
        let mut status = None;
        while status.is_none() && Instant::now() < end {
            status = m.poll_exit();
            thread::sleep(Duration::from_millis(20));
        }
        assert!(status.unwrap().success());
        assert_eq!(m.pid(), None);
        assert!(!m.stop());
        assert!(!m.stop());
        assert!(m.poll_exit().is_none());
    }

    #[test]
    fn start_reports_a_missing_program() {
        let (tx, _rx) = channel();
        let mut m = Managed::new();
        assert!(
            m.start(&tx, &sv(&["no-such-program-xyz"]), Path::new("."))
                .is_err()
        );
        assert_eq!(m.pid(), None);
    }
}
