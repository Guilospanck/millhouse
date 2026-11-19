//! Process helpers: line cleaning, output pumps, finite commands and managed
//! long-running children (each in its own process group).

use crate::actions::Which;
use crate::status::Status;
use std::io::{BufRead, BufReader, Read};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc::Sender;
use std::sync::{Mutex, MutexGuard, PoisonError};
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
    /// A background stop of a managed child ended; `any`: something was left
    /// to stop.
    Stopped {
        name: &'static str,
        any: bool,
    },
}

pub type Tx = Sender<Msg>;

pub fn say(tx: &Tx, line: impl Into<String>) {
    let _ = tx.send(Msg::Line(redact(&line.into())));
}

/// Replace what follows `marker` (ASCII case-insensitive, lowercase `marker`) up
/// to the next whitespace. With `gap`, the marker must be followed by at least
/// one whitespace character, and the whole run of them is skipped first.
fn hide_after(s: &str, marker: &str, gap: bool) -> String {
    let lower = s.to_ascii_lowercase();
    let mut out = String::new();
    let mut pos = 0;
    while let Some(i) = lower[pos..].find(marker) {
        let mut start = pos + i + marker.len();
        if gap {
            let ws = s[start..]
                .find(|c: char| !c.is_whitespace())
                .unwrap_or(s.len() - start);
            if ws == 0 {
                // `bearerish`: not the scheme.
                out.push_str(&s[pos..start]);
                pos = start;
                continue;
            }
            start += ws;
        }
        out.push_str(&s[pos..start]);
        let end = s[start..]
            .find(char::is_whitespace)
            .map_or(s.len(), |e| start + e);
        if end > start {
            out.push_str("<hidden>");
        }
        pos = end;
    }
    out.push_str(&s[pos..]);
    out
}

/// No line the menu shows may carry the access token: the server prints it in
/// the board URL, and a Bearer header carries it. The scheme is matched in any
/// case (as the server reads it) and with any run of whitespace after it: the
/// server sends one space, but a line written by anything else may differ.
pub fn redact(line: &str) -> String {
    hide_after(&hide_after(line, "#token=", false), "bearer", true)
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
    redact(&out)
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

/// Grace between SIGTERM and SIGKILL.
const GRACE: Duration = Duration::from_secs(3);
const POLL: Duration = Duration::from_millis(20);

// Group ids and reuse: a group id is the pid of its leader, and the OS does not
// hand that number out again while the leader exists, even as a zombie. So the
// leader is never reaped while its group may still be signalled: an exited
// leader is only peeked at (`peek_exit`), and reaped after the last signal.
// Every `kill_group` below runs while its leader is unreaped.

/// How our child `pid` ended, without reaping it (it stays a zombie, its pid
/// reserved). `Ok(None)` while it runs; `Err` when it is not our child.
fn peek_exit(pid: i32) -> std::io::Result<Option<ExitStatus>> {
    use std::os::unix::process::ExitStatusExt;
    loop {
        // SAFETY: an all-zero siginfo_t is valid; waitid(2) only writes into it.
        let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
        let flags = libc::WEXITED | libc::WNOHANG | libc::WNOWAIT;
        // SAFETY: plain integers and a pointer to a live siginfo_t.
        if unsafe { libc::waitid(libc::P_PID, pid as libc::id_t, &mut info, flags) } != 0 {
            let e = std::io::Error::last_os_error();
            if e.kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            return Err(e);
        }
        // SAFETY: waitid filled `info`, or left it zero (no exit yet).
        let (who, status) = unsafe { (info.si_pid(), info.si_status()) };
        if who == 0 {
            return Ok(None);
        }
        // Back to a wait(2) status word, which is what ExitStatus wraps.
        let raw = match info.si_code {
            libc::CLD_EXITED => (status & 0xff) << 8,
            libc::CLD_DUMPED => (status & 0x7f) | 0x80,
            _ => status & 0x7f,
        };
        return Ok(Some(ExitStatus::from_raw(raw)));
    }
}

/// Whether the group has a member that is not a zombie. Only call it while the
/// leader is unreaped (the id is then still this group's).
fn group_alive(pg: i32) -> bool {
    #[cfg(target_os = "linux")]
    if let Some(alive) = live_member_in_proc(Path::new("/proc"), pg) {
        return alive;
    }
    // macOS: kill(2) to a group of zombies only fails (EPERM), so it answers.
    kill_group(pg, 0)
}

/// Linux: kill(2) also reaches zombies, so read each process's state and group
/// from `<root>/<pid>/stat`. `None` when `root` cannot be read.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn live_member_in_proc(root: &Path, pg: i32) -> Option<bool> {
    let dir = std::fs::read_dir(root).ok()?;
    Some(dir.flatten().any(|e| {
        e.file_name()
            .to_str()
            .is_some_and(|n| n.bytes().all(|b| b.is_ascii_digit()))
            && std::fs::read_to_string(e.path().join("stat"))
                .is_ok_and(|s| stat_is_live_member(&s, pg))
    }))
}

/// `pid (comm) state ppid pgrp ...`; `comm` may hold spaces and parentheses.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn stat_is_live_member(stat: &str, pg: i32) -> bool {
    let Some((_, rest)) = stat.rsplit_once(')') else {
        return false;
    };
    let mut f = rest.split_whitespace();
    let state = f.next();
    let pgrp = f.nth(1).and_then(|p| p.parse::<i32>().ok());
    pgrp == Some(pg) && !matches!(state, Some("Z" | "X" | "x"))
}

/// Stop the group of `leader` (ours, unreaped): SIGTERM, up to `GRACE` for every
/// member to end, then SIGKILL; reap the leader last. False when nothing of the
/// group was left to stop.
fn stop_group(mut leader: Child, exited: bool) -> bool {
    let pg = leader.id() as i32;
    let ended = |exited: bool| exited || !matches!(peek_exit(pg), Ok(None));
    if ended(exited) && !group_alive(pg) {
        let _ = leader.wait();
        return false;
    }
    kill_group(pg, libc::SIGTERM);
    let deadline = Instant::now() + GRACE;
    while !(ended(exited) && !group_alive(pg)) {
        if Instant::now() >= deadline {
            kill_group(pg, libc::SIGKILL);
            break;
        }
        thread::sleep(POLL);
    }
    let _ = leader.wait();
    true
}

#[derive(Default)]
struct Running {
    pgid: i32,
    /// When a stop was asked for.
    stop_at: Option<Instant>,
    /// The menu is quitting: start no new command.
    closed: bool,
}

/// The finite action that is running, shared by its runner thread and the UI.
/// The runner owns the leader and clears `pgid` (under the lock) before it reaps
/// it, and every signal is sent under the lock: so a group is only signalled
/// while its leader is unreaped.
#[derive(Default)]
pub struct Finite(Mutex<Running>);

impl Finite {
    fn lock(&self) -> MutexGuard<'_, Running> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn running(&self) -> bool {
        self.lock().pgid > 0
    }

    #[cfg(test)]
    pub fn pgid(&self) -> i32 {
        self.lock().pgid
    }

    /// Stop the running action: SIGTERM to its group now, and its runner sends
    /// SIGKILL if members are left after `GRACE`. False when nothing runs.
    pub fn cancel(&self) -> bool {
        let mut r = self.lock();
        if r.pgid == 0 {
            return false;
        }
        if r.stop_at.is_none() {
            kill_group(r.pgid, libc::SIGTERM);
            r.stop_at = Some(Instant::now());
        }
        true
    }

    /// For quitting: stop the running command as `cancel` does, and refuse to
    /// start any later one.
    pub fn close(&self) {
        self.lock().closed = true;
        self.cancel();
    }
}

/// Run a finite command, streaming its output to the log. `slot` holds the
/// command's process group while it runs, so the menu can stop it.
pub fn run_command(tx: &Tx, argv: &[String], cwd: &Path, slot: &Finite) -> Result<(), String> {
    say(tx, format!("$ {}", argv.join(" ")));
    // Spawned under the lock, so `close` either sees this command or stops it
    // from starting.
    let mut r = slot.lock();
    if r.closed {
        return Err("cancelled: the menu is quitting".into());
    }
    let mut child = command(argv, cwd)
        .spawn()
        .map_err(|e| format!("{}: {e}", argv[0]))?;
    let pg = child.id() as i32;
    r.pgid = pg;
    r.stop_at = None;
    drop(r);
    let out = pump(child.stdout.take().expect("piped"), tx.clone());
    let err = pump(child.stderr.take().expect("piped"), tx.clone());
    // Leader and, once a stop was asked for, the rest of the group.
    let mut killed = false;
    loop {
        let exited = !matches!(peek_exit(pg), Ok(None));
        let mut r = slot.lock();
        let done = match r.stop_at {
            None => exited,
            Some(t) => {
                if !killed && t.elapsed() >= GRACE {
                    kill_group(pg, libc::SIGKILL);
                    killed = true;
                }
                exited && !group_alive(pg)
            }
        };
        if done {
            // The last signal is sent: let go of the group id, then reap.
            r.pgid = 0;
            r.stop_at = None;
            break;
        }
        drop(r);
        thread::sleep(POLL);
    }
    let status = child.wait();
    // A background process may keep the pipes open: wait for the readers a
    // little, then let them go.
    let deadline = Instant::now() + Duration::from_secs(2);
    while !(out.is_finished() && err.is_finished()) && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(10));
    }
    let status = status.map_err(|e| e.to_string())?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("{status}"))
    }
}

/// A long-running child (the server, Vite). Stopped on `Drop`.
pub struct Managed {
    /// The group leader. Kept unreaped after it exits, until `stop`.
    leader: Option<Child>,
    /// The leader has exited (`poll_exit` saw it).
    exited: bool,
}

impl Managed {
    pub fn new() -> Managed {
        Managed {
            leader: None,
            exited: false,
        }
    }

    pub fn start(&mut self, tx: &Tx, argv: &[String], cwd: &Path) -> Result<u32, String> {
        if self.pid().is_some() {
            return Err("already running".into());
        }
        // An earlier run that exited by itself: finish off what it left.
        self.stop();
        say(tx, format!("$ {}", argv.join(" ")));
        let mut child = command(argv, cwd)
            .spawn()
            .map_err(|e| format!("{}: {e}", argv[0]))?;
        // Detached on purpose: they end when the group's pipes close.
        pump(child.stdout.take().expect("piped"), tx.clone());
        pump(child.stderr.take().expect("piped"), tx.clone());
        let pid = child.id();
        self.leader = Some(child);
        Ok(pid)
    }

    /// The leader's pid while it runs.
    pub fn pid(&self) -> Option<u32> {
        self.leader.as_ref().filter(|_| !self.exited).map(Child::id)
    }

    /// `Some(status)` once, when the child ended by itself. Members it left in
    /// the group are asked to stop; `stop`/`Drop` still escalate for them.
    pub fn poll_exit(&mut self) -> Option<ExitStatus> {
        let pid = self.pid()? as i32;
        let status = peek_exit(pid).ok().flatten()?;
        self.exited = true;
        kill_group(pid, libc::SIGTERM);
        Some(status)
    }

    /// SIGTERM to the whole group, up to 3 s of grace, then SIGKILL. A no-op
    /// (false) when nothing of it is left. Blocks for up to the grace.
    pub fn stop(&mut self) -> bool {
        let exited = std::mem::take(&mut self.exited);
        self.leader
            .take()
            .is_some_and(|leader| stop_group(leader, exited))
    }

    /// `stop` on a thread of its own, so the caller does not wait: `pid` is
    /// `None` at once, and `done` gets what `stop` would return. `None` (and no
    /// thread) when there was never a child or it was already stopped.
    pub fn stop_in_background(
        &mut self,
        done: impl FnOnce(bool) + Send + 'static,
    ) -> Option<JoinHandle<()>> {
        let exited = std::mem::take(&mut self.exited);
        let leader = self.leader.take()?;
        Some(thread::spawn(move || done(stop_group(leader, exited))))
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
        let slot = Finite::default();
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
        assert!(!slot.running());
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
    fn stop_in_background_returns_at_once_and_still_kills_a_stubborn_child() {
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
        let end = Instant::now() + Duration::from_secs(5);
        while !lines(&rx).iter().any(|l| l == "ready") {
            assert!(Instant::now() < end);
            thread::sleep(Duration::from_millis(20));
        }
        let (dtx, drx) = channel();
        let t = Instant::now();
        let h = m
            .stop_in_background(move |any| dtx.send(any).unwrap())
            .unwrap();
        assert!(t.elapsed() < Duration::from_millis(500), "stop waited");
        assert_eq!(m.pid(), None);
        assert!(m.stop_in_background(|_| {}).is_none());
        h.join().unwrap();
        assert!(drx.recv().unwrap());
        assert!(!alive(pid));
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

    #[test]
    fn secrets_are_redacted_in_every_line() {
        assert_eq!(
            clean("board: http://127.0.0.1:7878/#token=abcDEF123\n"),
            "board: http://127.0.0.1:7878/#token=<hidden>"
        );
        assert_eq!(
            clean("Authorization: Bearer abc.def"),
            "Authorization: Bearer <hidden>"
        );
        assert_eq!(
            clean("authorization: bEaReR xyz and more"),
            "authorization: bEaReR <hidden> and more"
        );
        assert_eq!(
            clean("a #token=1 b #token=2"),
            "a #token=<hidden> b #token=<hidden>"
        );
        assert_eq!(clean("nothing here"), "nothing here");
    }

    #[test]
    fn bearer_is_redacted_after_any_run_of_whitespace() {
        assert_eq!(
            redact("Authorization: Bearer  two.spaces"),
            "Authorization: Bearer  <hidden>"
        );
        assert_eq!(redact("BEARER \t mixed rest"), "BEARER \t <hidden> rest");
        assert_eq!(redact("x bearer\tTAB"), "x bearer\t<hidden>");
        assert_eq!(
            redact("a Bearer s1 b Bearer   s2"),
            "a Bearer <hidden> b Bearer   <hidden>"
        );
        // Not the scheme, and nothing to hide at the end of a line.
        assert_eq!(redact("bearerish word"), "bearerish word");
        assert_eq!(redact("ends with Bearer   "), "ends with Bearer   ");
        assert_eq!(redact("Bearer"), "Bearer");
    }

    #[test]
    fn a_managed_child_printing_the_board_line_never_leaks_the_token() {
        let (tx, rx) = channel();
        let mut m = Managed::new();
        m.start(
            &tx,
            &sv(&[
                "sh",
                "-c",
                "echo 'board: http://127.0.0.1:7878/#token=SECRET123'",
            ]),
            Path::new("."),
        )
        .unwrap();
        thread::sleep(Duration::from_millis(500));
        let all = lines(&rx).join("\n");
        assert!(all.contains("#token=<hidden>"), "{all}");
        assert!(!all.contains("SECRET123"), "{all}");
    }

    #[test]
    fn a_finite_action_and_its_echoed_command_never_leak_secrets() {
        let (tx, rx) = channel();
        let slot = Finite::default();
        let argv = sv(&[
            "sh",
            "-c",
            "echo \"Authorization: Bearer SECRET456\"; echo '#token=SECRET789' >&2",
            "x",
            "Bearer SECRET000",
        ]);
        run_command(&tx, &argv, Path::new("."), &slot).unwrap();
        let all = lines(&rx).join("\n");
        for s in ["SECRET456", "SECRET789", "SECRET000"] {
            assert!(!all.contains(s), "{s} leaked: {all}");
        }
        assert!(all.contains("Bearer <hidden>") && all.contains("#token=<hidden>"));
    }

    #[test]
    fn a_background_process_holding_the_pipes_does_not_hang_a_finite_action() {
        let (tx, rx) = channel();
        let slot = Finite::default();
        let t = Instant::now();
        run_command(
            &tx,
            &sv(&["sh", "-c", "sleep 30 & echo gc=$!"]),
            Path::new("."),
            &slot,
        )
        .unwrap();
        let took = t.elapsed();
        // Do not leave the sleep behind.
        for l in lines(&rx) {
            if let Some(n) = l.strip_prefix("gc=") {
                // SAFETY: plain kill(2) of the pid the test just started.
                unsafe { libc::kill(n.parse().unwrap(), libc::SIGKILL) };
            }
        }
        assert!(took < Duration::from_secs(5), "took {took:?}");
    }

    #[test]
    fn cancel_ends_a_running_finite_action() {
        let (tx, _rx) = channel();
        let slot = std::sync::Arc::new(Finite::default());
        let s2 = slot.clone();
        let h = thread::spawn(move || run_command(&tx, &sv(&["sleep", "30"]), Path::new("."), &s2));
        let end = Instant::now() + Duration::from_secs(3);
        while !slot.running() {
            assert!(Instant::now() < end);
            thread::sleep(Duration::from_millis(10));
        }
        let pg = slot.pgid();
        assert!(slot.cancel());
        let t = Instant::now();
        while !h.is_finished() {
            assert!(
                t.elapsed() < Duration::from_secs(6),
                "cancel did not end the action"
            );
            thread::sleep(Duration::from_millis(20));
        }
        assert!(h.join().unwrap().is_err());
        assert!(wait_dead(pg));
    }

    #[test]
    fn an_exited_leader_keeps_its_group_id_until_stop() {
        let (tx, _rx) = channel();
        let mut m = Managed::new();
        let pid = m.start(&tx, &sv(&["true"]), Path::new(".")).unwrap() as i32;
        let end = Instant::now() + Duration::from_secs(3);
        while m.poll_exit().is_none() {
            assert!(Instant::now() < end, "leader did not exit");
            thread::sleep(Duration::from_millis(20));
        }
        // Unreaped (a zombie): no other process or group can get this id yet,
        // so a later stop cannot signal someone else's group.
        assert!(
            alive(pid),
            "the leader was reaped while its group id is kept"
        );
        assert!(!m.stop());
        assert!(!alive(pid), "stop reaps the leader");
    }

    #[test]
    fn peek_exit_reports_without_reaping() {
        for (script, want) in [("exit 4", "exit status: 4"), ("kill -9 $$", "signal: 9")] {
            let mut c = Command::new("sh").args(["-c", script]).spawn().unwrap();
            let pid = c.id() as i32;
            let end = Instant::now() + Duration::from_secs(3);
            let st = loop {
                if let Some(st) = peek_exit(pid).unwrap() {
                    break st;
                }
                assert!(Instant::now() < end);
                thread::sleep(Duration::from_millis(10));
            };
            assert!(st.to_string().contains(want), "{st}");
            assert!(alive(pid), "peek_exit reaped");
            assert_eq!(c.wait().unwrap(), st);
        }
    }

    #[test]
    fn proc_stat_lines_name_live_members_only() {
        assert!(stat_is_live_member("12 (sleep) S 1 77 77 0", 77));
        assert!(stat_is_live_member("12 (a b) c)) R 1 77 77 0", 77));
        assert!(!stat_is_live_member("12 (sleep) Z 1 77 77 0", 77));
        assert!(!stat_is_live_member("12 (sleep) S 1 78 78 0", 77));
        assert!(!stat_is_live_member("garbage", 77));
        let dir = std::env::temp_dir().join(format!("millhouse-go-proc-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for (pid, stat) in [
            ("10", "10 (z) Z 1 77 77"),
            ("11", "11 (o) S 1 5 5"),
            ("self", "1 (x) S 1 77 77"),
        ] {
            std::fs::create_dir_all(dir.join(pid)).unwrap();
            std::fs::write(dir.join(pid).join("stat"), stat).unwrap();
        }
        assert_eq!(live_member_in_proc(&dir, 77), Some(false));
        std::fs::create_dir_all(dir.join("12")).unwrap();
        std::fs::write(dir.join("12/stat"), "12 (live) S 1 77 77").unwrap();
        assert_eq!(live_member_in_proc(&dir, 77), Some(true));
        assert_eq!(live_member_in_proc(&dir.join("missing"), 77), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A leader that ends by itself while a grandchild ignores SIGTERM.
    fn start_orphaning(m: &mut Managed) -> i32 {
        let (tx, rx) = channel();
        m.start(
            &tx,
            &sv(&[
                "sh",
                "-c",
                "sh -c 'trap \"\" TERM; echo gc=$$; while :; do sleep 1; done' & sleep 1",
            ]),
            Path::new("."),
        )
        .unwrap();
        let end = Instant::now() + Duration::from_secs(5);
        let gc = loop {
            if let Ok(Msg::Line(l)) = rx.recv_timeout(Duration::from_millis(100))
                && let Some(n) = l.strip_prefix("gc=")
            {
                break n.parse::<i32>().unwrap();
            }
            assert!(Instant::now() < end, "no grandchild pid");
        };
        while m.poll_exit().is_none() {
            assert!(Instant::now() < end, "leader did not exit");
            thread::sleep(Duration::from_millis(20));
        }
        assert!(alive(gc), "grandchild should outlive the leader");
        gc
    }

    #[test]
    fn stop_kills_a_stubborn_grandchild_after_the_leader_exited() {
        let mut m = Managed::new();
        let gc = start_orphaning(&mut m);
        assert!(m.stop());
        assert!(wait_dead(gc), "grandchild survived stop");
    }

    #[test]
    fn drop_kills_a_stubborn_grandchild_after_the_leader_exited() {
        let mut m = Managed::new();
        let gc = start_orphaning(&mut m);
        drop(m);
        assert!(wait_dead(gc), "grandchild survived drop");
    }
}
