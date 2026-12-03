//! The terminal bridge: attaches to a ticket's tmux session in a pseudo-terminal so the
//! terminal app and the web page can show the agent's real screen. Closing a bridge kills
//! only the attach client, never the tmux session or the agent in it.

use std::collections::HashMap;
use std::io::{self, Read, Write};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use portable_pty::{ChildKiller, CommandBuilder, MasterPty, PtySize, native_pty_system};
use serde::Deserialize;
use tokio::sync::{mpsc, oneshot};

use crate::session_ctl::{valid_sandbox, valid_ticket};
use crate::ticket_id::TicketId;

pub const NONCE_TTL: Duration = Duration::from_secs(30);
const CHUNK: usize = 65536;

pub type ArgvFn = Arc<dyn Fn(&str, &str) -> Vec<String> + Send + Sync>;

/// The command that attaches to ticket `ticket`'s tmux session inside `sandbox`. `;` is its
/// own element so tmux runs both commands (no shell); `=` makes tmux match the name exactly.
/// `set-option` takes a pane target, which needs the trailing `:` (`=T-1:`; a bare `=T-1` is
/// "no such window" and the `;` chain stops before `attach`), while `attach` takes a session.
/// `-u`: the sandbox's shell sets no `LANG`/`LC_*`, so without it the tmux client assumes a
/// terminal without UTF-8 and draws lines as DEC graphics (`qqqq` in the pane) and other
/// symbols as `_`.
pub fn attach_argv(sandbox: &str, ticket: &str) -> Vec<String> {
    let t = format!("={ticket}");
    let pane = format!("={ticket}:");
    [
        "openshell",
        "sandbox",
        "exec",
        "-n",
        sandbox,
        "--tty",
        "--",
        "tmux",
        "-u",
        "set-option",
        "-t",
        &pane,
        "mouse",
        "on",
        ";",
        "attach",
        "-t",
        &t,
    ]
    .map(String::from)
    .to_vec()
}

#[derive(Clone, Copy, Debug, PartialEq, Deserialize)]
pub struct Size {
    pub cols: u16,
    pub rows: u16,
}

impl Default for Size {
    fn default() -> Self {
        Size {
            cols: 120,
            rows: 40,
        }
    }
}

impl Size {
    /// cols 2..=500, rows 2..=200.
    pub fn checked(cols: u16, rows: u16) -> Option<Size> {
        ((2..=500).contains(&cols) && (2..=200).contains(&rows)).then_some(Size { cols, rows })
    }

    fn pty(self) -> PtySize {
        PtySize {
            rows: self.rows,
            cols: self.cols,
            pixel_width: 0,
            pixel_height: 0,
        }
    }
}

#[derive(Debug, PartialEq)]
pub enum TerminalError {
    BadName,
    Spawn(String),
}

impl std::fmt::Display for TerminalError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TerminalError::BadName => write!(f, "bad sandbox or ticket name"),
            TerminalError::Spawn(e) => write!(f, "could not start the terminal: {e}"),
        }
    }
}

impl std::error::Error for TerminalError {}

/// An issued, not yet redeemed terminal.
#[derive(Debug)]
pub struct Pending {
    pub ticket: String,
    pub sandbox: String,
    pub tmux: String,
    pub size: Size,
    issued: Instant,
}

#[derive(Default)]
struct State {
    pending: HashMap<String, Pending>,
    open: usize,
}

pub struct Terminals {
    argv: ArgvFn,
    state: Mutex<State>,
}

impl Terminals {
    pub fn new(argv: ArgvFn) -> Arc<Self> {
        Arc::new(Terminals {
            argv,
            state: Mutex::new(State::default()),
        })
    }

    pub fn openshell() -> Arc<Self> {
        Self::new(Arc::new(attach_argv))
    }

    /// Number of bridges open right now.
    pub fn open(&self) -> usize {
        self.state.lock().unwrap().open
    }

    /// A nonce for a bridge to `ticket`'s tmux session `tmux` (its flat name) in
    /// `sandbox`; both names must be fit for tmux and openshell arguments.
    pub fn issue(
        &self,
        ticket: &TicketId,
        sandbox: &str,
        tmux: &str,
        size: Size,
    ) -> Result<String, TerminalError> {
        if !valid_sandbox(sandbox) || !valid_ticket(tmux) {
            return Err(TerminalError::BadName);
        }
        let mut b = [0u8; 32];
        getrandom::fill(&mut b).map_err(|e| TerminalError::Spawn(format!("random: {e}")))?;
        let nonce: String = b.iter().map(|x| format!("{x:02x}")).collect();
        let now = Instant::now();
        let mut st = self.state.lock().unwrap();
        st.pending
            .retain(|_, p| now.duration_since(p.issued) < NONCE_TTL);
        st.pending.insert(
            nonce.clone(),
            Pending {
                ticket: ticket.to_string(),
                sandbox: sandbox.into(),
                tmux: tmux.into(),
                size,
                issued: now,
            },
        );
        Ok(nonce)
    }

    /// Single use: the entry is removed; `None` when unknown or older than `NONCE_TTL`.
    pub fn redeem(&self, nonce: &str, now: Instant) -> Option<Pending> {
        let p = self.state.lock().unwrap().pending.remove(nonce)?;
        (now.saturating_duration_since(p.issued) < NONCE_TTL).then_some(p)
    }

    pub fn spawn(self: &Arc<Self>, p: Pending) -> Result<Bridge, TerminalError> {
        let argv = (self.argv)(&p.sandbox, &p.tmux);
        let (prog, args) = argv
            .split_first()
            .ok_or_else(|| TerminalError::Spawn("empty command".into()))?;
        let pair = native_pty_system()
            .openpty(p.size.pty())
            .map_err(spawn_err)?;
        let mut cmd = CommandBuilder::new(prog);
        cmd.args(args);
        cmd.env("TERM", "xterm-256color");
        let mut child = pair.slave.spawn_command(cmd).map_err(spawn_err)?;
        drop(pair.slave);
        let mut reader = pair.master.try_clone_reader().map_err(spawn_err)?;
        let writer = pair.master.take_writer().map_err(spawn_err)?;
        let killer = child.clone_killer();

        self.state.lock().unwrap().open += 1;
        let slot = Slot(self.clone());

        let (otx, output) = mpsc::channel::<Vec<u8>>(64);
        std::thread::spawn(move || {
            let mut buf = vec![0u8; CHUNK];
            loop {
                match reader.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if otx.blocking_send(buf[..n].to_vec()).is_err() {
                            break;
                        }
                    }
                }
            }
        });
        let (etx, exit) = oneshot::channel();
        std::thread::spawn(move || {
            let code = child.wait().ok().map(|s| s.exit_code() as i32);
            let _ = etx.send(code);
        });
        Ok(Bridge {
            output,
            exit,
            master: Mutex::new(pair.master),
            writer: Mutex::new(writer),
            killer: Mutex::new(killer),
            _slot: slot,
        })
    }
}

fn spawn_err(e: impl std::fmt::Display) -> TerminalError {
    TerminalError::Spawn(e.to_string())
}

/// Frees the bridge's slot when dropped.
struct Slot(Arc<Terminals>);
impl Drop for Slot {
    fn drop(&mut self) {
        let mut st = self.0.state.lock().unwrap();
        st.open = st.open.saturating_sub(1);
    }
}

pub struct Bridge {
    pub output: mpsc::Receiver<Vec<u8>>,
    pub exit: oneshot::Receiver<Option<i32>>,
    master: Mutex<Box<dyn MasterPty + Send>>,
    writer: Mutex<Box<dyn Write + Send>>,
    killer: Mutex<Box<dyn ChildKiller + Send + Sync>>,
    _slot: Slot,
}

impl Bridge {
    pub fn write(&self, bytes: &[u8]) -> io::Result<()> {
        let mut w = self.writer.lock().unwrap();
        w.write_all(bytes)?;
        w.flush()
    }

    pub fn resize(&self, size: Size) -> io::Result<()> {
        self.master
            .lock()
            .unwrap()
            .resize(size.pty())
            .map_err(|e| io::Error::other(e.to_string()))
    }
}

impl Drop for Bridge {
    /// Kills the attach client; the waiter thread reaps it.
    fn drop(&mut self) {
        let _ = self.killer.lock().unwrap().kill();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sh(script: &'static str) -> Arc<Terminals> {
        Terminals::new(Arc::new(move |_, _| {
            ["sh", "-c", script].map(String::from).to_vec()
        }))
    }

    fn t1() -> TicketId {
        "p/T-0001".parse().unwrap()
    }

    fn pending(t: &Terminals) -> Pending {
        let n = t
            .issue(&t1(), "mh-p-x", "p-T-0001", Size::default())
            .unwrap();
        t.redeem(&n, Instant::now()).unwrap()
    }

    async fn read_until(b: &mut Bridge, needle: &str) -> String {
        let mut got = String::new();
        let r = tokio::time::timeout(Duration::from_secs(10), async {
            while let Some(c) = b.output.recv().await {
                got.push_str(&String::from_utf8_lossy(&c));
                if got.contains(needle) {
                    return;
                }
            }
        })
        .await;
        assert!(
            r.is_ok() && got.contains(needle),
            "wanted {needle:?}, got {got:?}"
        );
        got
    }

    #[test]
    fn attach_argv_is_exact() {
        assert_eq!(
            attach_argv("mh-p-x", "p-T-0001"),
            [
                "openshell",
                "sandbox",
                "exec",
                "-n",
                "mh-p-x",
                "--tty",
                "--",
                "tmux",
                "-u",
                "set-option",
                "-t",
                "=p-T-0001:",
                "mouse",
                "on",
                ";",
                "attach",
                "-t",
                "=p-T-0001"
            ]
        );
    }

    #[test]
    fn nonce_is_single_use_and_expires() {
        let t = Terminals::openshell();
        let n = t
            .issue(&t1(), "mh-p-x", "p-T-0001", Size::default())
            .unwrap();
        assert_eq!(n.len(), 64);
        assert!(
            n.bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        );
        let p = t.redeem(&n, Instant::now()).unwrap();
        assert_eq!(
            (p.ticket.as_str(), p.sandbox.as_str(), p.tmux.as_str()),
            ("p/T-0001", "mh-p-x", "p-T-0001")
        );
        assert!(t.redeem(&n, Instant::now()).is_none());
        let n = t
            .issue(&t1(), "mh-p-x", "p-T-0001", Size::default())
            .unwrap();
        assert!(
            t.redeem(&n, Instant::now() + Duration::from_secs(31))
                .is_none()
        );
        assert!(
            t.redeem(&n, Instant::now()).is_none(),
            "expired nonce is removed"
        );
    }

    #[test]
    fn issue_refuses_bad_names_and_has_no_cap() {
        let t = Terminals::openshell();
        let s = Size::default();
        assert_eq!(
            t.issue(&t1(), "-x", "p-T-0001", s),
            Err(TerminalError::BadName)
        );
        for tmux in ["p-T-0001;rm", "-T", "p/T-0001", ""] {
            assert_eq!(
                t.issue(&t1(), "mh-p-x", tmux, s),
                Err(TerminalError::BadName),
                "{tmux:?}"
            );
        }
        for _ in 0..40 {
            t.issue(&t1(), "mh-p-x", "p-T-0001", s).unwrap();
        }
    }

    #[test]
    fn size_bounds() {
        assert_eq!(Size::checked(1, 40), None);
        assert!(Size::checked(2, 2).is_some());
        assert_eq!(Size::checked(501, 40), None);
        assert_eq!(Size::checked(500, 201), None);
        assert!(Size::checked(500, 200).is_some());
    }

    #[tokio::test]
    async fn bridge_echoes_and_resizes() {
        let t = sh("stty raw -echo; read x; stty size; cat");
        let mut b = t.spawn(pending(&t)).unwrap();
        b.resize(Size {
            cols: 100,
            rows: 30,
        })
        .unwrap();
        b.write(b"go\n").unwrap();
        read_until(&mut b, "30 100").await;
        b.write(b"ping").unwrap();
        read_until(&mut b, "ping").await;
    }

    #[tokio::test]
    async fn drop_kills_the_child_and_frees_the_slot() {
        let t = sh("echo pid=$$; exec sleep 60");
        let mut b = t.spawn(pending(&t)).unwrap();
        assert_eq!(t.open(), 1);
        let got = read_until(&mut b, "pid=").await;
        let pid: i32 = got
            .split("pid=")
            .nth(1)
            .unwrap()
            .split_whitespace()
            .next()
            .unwrap()
            .parse()
            .unwrap();
        drop(b);
        let r = tokio::time::timeout(Duration::from_secs(2), async {
            while t.open() != 0 || unsafe { libc::kill(pid, 0) } == 0 {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await;
        assert!(r.is_ok(), "child {pid} still alive or slot not freed");
    }

    #[tokio::test]
    async fn spawn_passes_the_tmux_name_to_argv() {
        let t = Terminals::new(Arc::new(|sandbox, name| {
            ["echo", &format!("{sandbox}/{name}")]
                .map(String::from)
                .to_vec()
        }));
        let n = t
            .issue(&t1(), "mh-p-x", "tmux-name", Size::default())
            .unwrap();
        let mut b = t.spawn(t.redeem(&n, Instant::now()).unwrap()).unwrap();
        read_until(&mut b, "mh-p-x/tmux-name").await;
    }

    #[tokio::test]
    async fn exit_reports_the_code() {
        let t = sh("exit 3");
        let mut b = t.spawn(pending(&t)).unwrap();
        let code = tokio::time::timeout(Duration::from_secs(5), &mut b.exit)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(code, Some(3));
    }
}
