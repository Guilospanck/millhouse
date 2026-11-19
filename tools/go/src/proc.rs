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

/// SIGTERM the process group stored in `pgid` (0 = none).
pub fn kill_pgid(pgid: i32) {
    if pgid > 0 {
        kill_group(pgid, libc::SIGTERM);
    }
}

/// Stop a finite action: SIGTERM to its group, SIGKILL if members are left after
/// 3 s. Runs on its own thread, so the UI never waits.
pub fn cancel_group(pgid: i32) {
    if pgid <= 0 {
        return;
    }
    thread::spawn(move || {
        kill_group(pgid, libc::SIGTERM);
        let deadline = Instant::now() + Duration::from_secs(3);
        while kill_group(pgid, 0) && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(20));
        }
        if kill_group(pgid, 0) {
            kill_group(pgid, libc::SIGKILL);
        }
    });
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

    /// `Some(status)` once, when the child ended by itself. Members it left in
    /// the group are asked to stop; `stop`/`Drop` still escalate for them.
    pub fn poll_exit(&mut self) -> Option<ExitStatus> {
        let status = self.child.as_mut()?.try_wait().ok().flatten()?;
        self.child = None;
        kill_group(self.pgid, libc::SIGTERM);
        Some(status)
    }

    /// SIGTERM to the whole group, up to 3 s of grace, then SIGKILL. A no-op
    /// (false) when nothing of it is left.
    pub fn stop(&mut self) -> bool {
        let pg = std::mem::take(&mut self.pgid);
        let mut child = self.child.take();
        // Signal 0: is any member of the group left?
        if pg == 0 || (child.is_none() && !kill_group(pg, 0)) {
            return false;
        }
        kill_group(pg, libc::SIGTERM);
        let deadline = Instant::now() + Duration::from_secs(3);
        let mut reaped = child.is_none();
        loop {
            reaped = reaped
                || child
                    .as_mut()
                    .is_some_and(|c| c.try_wait().ok().flatten().is_some());
            if reaped && !kill_group(pg, 0) {
                return true;
            }
            if Instant::now() >= deadline {
                break;
            }
            thread::sleep(Duration::from_millis(20));
        }
        kill_group(pg, libc::SIGKILL);
        if let Some(c) = child.as_mut().filter(|_| !reaped) {
            let _ = c.wait();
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
        let slot = AtomicI32::new(0);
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
        let slot = AtomicI32::new(0);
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
        let slot = std::sync::Arc::new(AtomicI32::new(0));
        let s2 = slot.clone();
        let h = thread::spawn(move || run_command(&tx, &sv(&["sleep", "30"]), Path::new("."), &s2));
        let end = Instant::now() + Duration::from_secs(3);
        while slot.load(Ordering::SeqCst) == 0 {
            assert!(Instant::now() < end);
            thread::sleep(Duration::from_millis(10));
        }
        let pg = slot.load(Ordering::SeqCst);
        cancel_group(pg);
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
