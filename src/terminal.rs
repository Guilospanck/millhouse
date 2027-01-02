//! The terminal bridge: attaches to a ticket's tmux session in a pseudo-terminal so the
//! terminal app and the web page can show the agent's real screen. Closing a bridge kills
//! only the attach client, never the tmux session or the agent in it.

use std::collections::HashMap;
use std::io::{self, Read, Write};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use portable_pty::{ChildKiller, CommandBuilder, MasterPty, PtySize, native_pty_system};
use serde::Deserialize;
use tokio::sync::{mpsc, oneshot, watch};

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
///
/// `detach-on-destroy on`, for this session: the sandbox has the owner's tmux config, and with
/// `off` in it the client of a session that ended moves on to another agent's session.
///
/// Before `attach` the chain binds two private keys (see [`IGNORE_SIZE_KEY`]) that flip the
/// typing client's `ignore-size` flag; they must exist before the server types one, or the
/// bytes would reach the agent as text. Flipping the flag alone does not resize the window
/// (tmux waits for the next key or resize), so each binding then re-sets `window-size` to
/// the sessions' `latest`, which makes tmux recompute the size at once. `\;` is one element:
/// it chains the two commands inside the binding, where a bare `;` would end `bind-key`.
pub fn attach_argv(sandbox: &str, ticket: &str) -> Vec<String> {
    let t = format!("={ticket}");
    let pane = format!("={ticket}:");
    let ignore = std::str::from_utf8(IGNORE_SIZE_KEY).expect("ascii");
    let use_ = std::str::from_utf8(USE_SIZE_KEY).expect("ascii");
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
        "set-option",
        "-t",
        &pane,
        "detach-on-destroy",
        "on",
        ";",
        "set-option",
        "-g",
        "user-keys[90]",
        ignore,
        ";",
        "set-option",
        "-g",
        "user-keys[91]",
        use_,
        ";",
        "bind-key",
        "-n",
        "User90",
        "refresh-client",
        "-f",
        "ignore-size",
        "\\;",
        "set-option",
        "-w",
        "window-size",
        "latest",
        ";",
        "bind-key",
        "-n",
        "User91",
        "refresh-client",
        "-f",
        "!ignore-size",
        "\\;",
        "set-option",
        "-w",
        "window-size",
        "latest",
        ";",
        "attach",
        "-t",
        &t,
    ]
    .map(String::from)
    .to_vec()
}

/// Typed into a viewer's tmux client (`user-keys[90]`, bound to `refresh-client -f
/// ignore-size`): its size stops counting for the window.
pub const IGNORE_SIZE_KEY: &[u8] = b"\x1b[9990~";
/// `user-keys[91]`, bound to `refresh-client -f !ignore-size`: its size counts again.
pub const USE_SIZE_KEY: &[u8] = b"\x1b[9991~";

/// The key that makes a viewer the size owner (`true`) or not.
pub fn size_key(owner: bool) -> &'static [u8] {
    if owner { USE_SIZE_KEY } else { IGNORE_SIZE_KEY }
}

/// Which viewer of each ticket owns the tmux window size. Every live bridge of a ticket is
/// a viewer, oldest first; each gets told, through its `watch`, whether it is the owner.
/// A ticket with viewers always has one owner among them. Each viewer is also told the
/// owner's size (its [`View`]): that is the size of the tmux window, so a viewer that does
/// not own it can show the window whole.
#[derive(Default)]
struct Owners {
    next: u64,
    tickets: HashMap<String, Viewers>,
}

struct Viewers {
    /// Oldest first.
    list: Vec<Viewer>,
    owner: u64,
}

struct Viewer {
    id: u64,
    keys: watch::Sender<bool>,
    view: watch::Sender<View>,
    /// The size of this viewer's own pseudo-terminal.
    size: Size,
}

/// What a viewer is told about its ticket's window: whether it owns the size, and the size
/// the owner gave the window.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct View {
    pub owner: bool,
    pub size: Size,
}

impl Viewers {
    /// Tell every viewer its [`View`]; one whose view did not change hears nothing.
    fn tell(&self) {
        let Some(size) = self
            .list
            .iter()
            .find(|v| v.id == self.owner)
            .map(|v| v.size)
        else {
            return;
        };
        for v in &self.list {
            let next = View {
                owner: v.id == self.owner,
                size,
            };
            v.view.send_if_modified(|cur| {
                let changed = *cur != next;
                *cur = next;
                changed
            });
        }
    }
}

impl Owners {
    /// A new viewer owns the size only when the ticket has no viewer yet, so connecting
    /// never takes the size from the viewer being typed in.
    fn join(
        &mut self,
        ticket: &str,
        keys: watch::Sender<bool>,
        view: watch::Sender<View>,
        size: Size,
    ) -> u64 {
        self.next += 1;
        let id = self.next;
        let v = self.tickets.entry(ticket.to_string()).or_insert(Viewers {
            list: vec![],
            owner: id,
        });
        let _ = keys.send(v.owner == id);
        v.list.push(Viewer {
            id,
            keys,
            view,
            size,
        });
        v.tell();
        id
    }

    /// Focus on makes `id` the owner and tells every viewer; focus off changes nothing.
    fn focus(&mut self, ticket: &str, id: u64, on: bool) {
        let Some(v) = self.tickets.get_mut(ticket) else {
            return;
        };
        // already the owner: nothing to tell (a typing viewer repeats focus on per key)
        if !on || v.owner == id || !v.list.iter().any(|w| w.id == id) {
            return;
        }
        v.owner = id;
        for w in &v.list {
            let _ = w.keys.send(w.id == id);
        }
        v.tell();
    }

    /// Viewer `id`'s pseudo-terminal has a new size; when it owns the window, that is the
    /// window's new size and every viewer hears it.
    fn resize(&mut self, ticket: &str, id: u64, size: Size) {
        let Some(v) = self.tickets.get_mut(ticket) else {
            return;
        };
        if let Some(w) = v.list.iter_mut().find(|w| w.id == id) {
            w.size = size;
            v.tell();
        }
    }

    /// When the owner leaves, the newest remaining viewer owns the size.
    fn leave(&mut self, ticket: &str, id: u64) {
        let Some(v) = self.tickets.get_mut(ticket) else {
            return;
        };
        v.list.retain(|w| w.id != id);
        match v.list.last() {
            None => {
                self.tickets.remove(ticket);
            }
            Some(newest) if v.owner == id => {
                v.owner = newest.id;
                let _ = newest.keys.send(true);
                v.tell();
            }
            Some(_) => {}
        }
    }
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
    owners: Mutex<Owners>,
}

impl Terminals {
    pub fn new(argv: ArgvFn) -> Arc<Self> {
        Arc::new(Terminals {
            argv,
            state: Mutex::new(State::default()),
            owners: Mutex::new(Owners::default()),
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
        let (ktx, keys) = watch::channel(false);
        let (vtx, view) = watch::channel(View {
            owner: false,
            size: p.size,
        });
        let viewer = self
            .owners
            .lock()
            .unwrap()
            .join(&p.ticket, ktx, vtx, p.size);
        let slot = Slot {
            terminals: self.clone(),
            ticket: p.ticket,
            viewer,
        };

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
            keys,
            view,
            master: Mutex::new(pair.master),
            writer: Mutex::new(writer),
            killer: Mutex::new(killer),
            slot,
        })
    }
}

fn spawn_err(e: impl std::fmt::Display) -> TerminalError {
    TerminalError::Spawn(e.to_string())
}

/// Frees the bridge's slot and its place among the ticket's viewers when dropped.
struct Slot {
    terminals: Arc<Terminals>,
    ticket: String,
    viewer: u64,
}
impl Drop for Slot {
    fn drop(&mut self) {
        let t = &self.terminals;
        t.owners.lock().unwrap().leave(&self.ticket, self.viewer);
        let mut st = t.state.lock().unwrap();
        st.open = st.open.saturating_sub(1);
    }
}

pub struct Bridge {
    pub output: mpsc::Receiver<Vec<u8>>,
    pub exit: oneshot::Receiver<Option<i32>>,
    /// Whether this bridge owns the window size; on each change, type [`size_key`] into
    /// the pty. Only the latest value matters.
    pub keys: watch::Receiver<bool>,
    /// This bridge's [`View`] of the window: the first value is there from the start.
    pub view: watch::Receiver<View>,
    master: Mutex<Box<dyn MasterPty + Send>>,
    writer: Mutex<Box<dyn Write + Send>>,
    killer: Mutex<Box<dyn ChildKiller + Send + Sync>>,
    slot: Slot,
}

impl Bridge {
    pub fn write(&self, bytes: &[u8]) -> io::Result<()> {
        let mut w = self.writer.lock().unwrap();
        w.write_all(bytes)?;
        w.flush()
    }

    /// The viewer's focus: on makes this bridge the size owner of its ticket.
    pub fn focus(&self, on: bool) {
        let s = &self.slot;
        s.terminals
            .owners
            .lock()
            .unwrap()
            .focus(&s.ticket, s.viewer, on);
    }

    pub fn resize(&self, size: Size) -> io::Result<()> {
        self.master
            .lock()
            .unwrap()
            .resize(size.pty())
            .map_err(|e| io::Error::other(e.to_string()))?;
        let s = &self.slot;
        s.terminals
            .owners
            .lock()
            .unwrap()
            .resize(&s.ticket, s.viewer, size);
        Ok(())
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
                "set-option",
                "-t",
                "=p-T-0001:",
                "detach-on-destroy",
                "on",
                ";",
                "set-option",
                "-g",
                "user-keys[90]",
                "\x1b[9990~",
                ";",
                "set-option",
                "-g",
                "user-keys[91]",
                "\x1b[9991~",
                ";",
                "bind-key",
                "-n",
                "User90",
                "refresh-client",
                "-f",
                "ignore-size",
                "\\;",
                "set-option",
                "-w",
                "window-size",
                "latest",
                ";",
                "bind-key",
                "-n",
                "User91",
                "refresh-client",
                "-f",
                "!ignore-size",
                "\\;",
                "set-option",
                "-w",
                "window-size",
                "latest",
                ";",
                "attach",
                "-t",
                "=p-T-0001"
            ]
        );
    }

    #[test]
    fn attach_argv_sets_size_keys_before_attach() {
        let argv = attach_argv("mh-p-x", "p-T-0001");
        let at = |words: &[&str]| {
            argv.windows(words.len())
                .position(|w| w == words)
                .unwrap_or_else(|| panic!("{words:?} not in {argv:?}"))
        };
        let attach = at(&["attach"]);
        for words in [
            &[";", "set-option", "-g", "user-keys[90]", "\x1b[9990~", ";"][..],
            &[";", "set-option", "-g", "user-keys[91]", "\x1b[9991~", ";"],
            &[
                ";",
                "bind-key",
                "-n",
                "User90",
                "refresh-client",
                "-f",
                "ignore-size",
                "\\;",
                "set-option",
                "-w",
                "window-size",
                "latest",
                ";",
            ],
            &[
                ";",
                "bind-key",
                "-n",
                "User91",
                "refresh-client",
                "-f",
                "!ignore-size",
                "\\;",
                "set-option",
                "-w",
                "window-size",
                "latest",
                ";",
            ],
        ] {
            assert!(at(words) < attach, "{words:?} after attach");
        }
        assert_eq!(IGNORE_SIZE_KEY, b"\x1b[9990~");
        assert_eq!(USE_SIZE_KEY, b"\x1b[9991~");
    }

    /// The key a viewer was last told to type, if any since the last look.
    fn typed(rx: &mut watch::Receiver<bool>) -> Option<&'static [u8]> {
        rx.has_changed()
            .unwrap()
            .then(|| size_key(*rx.borrow_and_update()))
    }

    fn viewer() -> (watch::Sender<bool>, watch::Receiver<bool>) {
        watch::channel(false)
    }

    /// Joins with a view nobody reads and the default size.
    fn join(o: &mut Owners, ticket: &str, keys: watch::Sender<bool>) -> u64 {
        join_sized(o, ticket, keys, Size::default()).0
    }

    fn join_sized(
        o: &mut Owners,
        ticket: &str,
        keys: watch::Sender<bool>,
        size: Size,
    ) -> (u64, watch::Receiver<View>) {
        let (tx, rx) = watch::channel(View { owner: false, size });
        (o.join(ticket, keys, tx, size), rx)
    }

    fn size(cols: u16, rows: u16) -> Size {
        Size { cols, rows }
    }

    /// The view a viewer was last told, if it changed since the last look.
    fn told(rx: &mut watch::Receiver<View>) -> Option<(bool, u16, u16)> {
        rx.has_changed().unwrap().then(|| {
            let v = *rx.borrow_and_update();
            (v.owner, v.size.cols, v.size.rows)
        })
    }

    #[test]
    fn every_viewer_is_told_the_owners_size() {
        let mut o = Owners::default();
        let (a, _ka) = viewer();
        let (ia, mut va) = join_sized(&mut o, "p/T-1", a, size(80, 24));
        assert_eq!(told(&mut va), Some((true, 80, 24)));
        // A second, bigger viewer does not own the window: it hears the owner's size.
        let (b, _kb) = viewer();
        let (ib, mut vb) = join_sized(&mut o, "p/T-1", b, size(200, 50));
        assert_eq!(told(&mut vb), Some((false, 80, 24)));
        assert_eq!(told(&mut va), None);
        // The owner resizes: both hear it. The other viewer resizing changes nothing.
        o.resize("p/T-1", ia, size(90, 30));
        assert_eq!(told(&mut va), Some((true, 90, 30)));
        assert_eq!(told(&mut vb), Some((false, 90, 30)));
        o.resize("p/T-1", ib, size(90, 30));
        o.resize("p/T-1", ib, size(190, 48));
        assert_eq!((told(&mut va), told(&mut vb)), (None, None));
        // Focus moves the window to the other viewer, at that viewer's size.
        o.focus("p/T-1", ib, true);
        assert_eq!(told(&mut va), Some((false, 190, 48)));
        assert_eq!(told(&mut vb), Some((true, 190, 48)));
        // The owner leaves: the one left owns the window at its own size.
        o.leave("p/T-1", ib);
        assert_eq!(told(&mut va), Some((true, 90, 30)));
        // Unknown tickets and viewers are ignored.
        o.resize("p/T-9", ia, size(10, 10));
        o.resize("p/T-1", 999, size(10, 10));
        assert_eq!(told(&mut va), None);
    }

    #[test]
    fn first_viewer_owns_the_size_and_a_new_one_does_not_steal_it() {
        let mut o = Owners::default();
        let (a, mut ra) = viewer();
        let ia = join(&mut o, "p/T-1", a);
        assert_eq!(typed(&mut ra), Some(USE_SIZE_KEY));
        let (b, mut rb) = viewer();
        let ib = join(&mut o, "p/T-1", b);
        assert_ne!(ia, ib);
        assert_eq!(typed(&mut rb), Some(IGNORE_SIZE_KEY));
        assert_eq!(typed(&mut ra), None);
    }

    #[test]
    fn focus_on_moves_the_size_and_focus_off_changes_nothing() {
        let mut o = Owners::default();
        let (a, mut ra) = viewer();
        let ia = join(&mut o, "p/T-1", a);
        let (b, mut rb) = viewer();
        let ib = join(&mut o, "p/T-1", b);
        typed(&mut ra);
        typed(&mut rb);
        o.focus("p/T-1", ib, true);
        assert_eq!(typed(&mut ra), Some(IGNORE_SIZE_KEY));
        assert_eq!(typed(&mut rb), Some(USE_SIZE_KEY));
        o.focus("p/T-1", ib, false);
        o.focus("p/T-1", ia, false);
        assert_eq!((typed(&mut ra), typed(&mut rb)), (None, None));
        o.focus("p/T-1", ia, true);
        assert_eq!(typed(&mut ra), Some(USE_SIZE_KEY));
        assert_eq!(typed(&mut rb), Some(IGNORE_SIZE_KEY));
    }

    #[test]
    fn the_owner_leaving_hands_the_size_to_the_newest_viewer() {
        let mut o = Owners::default();
        let (a, mut ra) = viewer();
        let ia = join(&mut o, "p/T-1", a);
        let (b, mut rb) = viewer();
        let ib = join(&mut o, "p/T-1", b);
        let (c, mut rc) = viewer();
        let ic = join(&mut o, "p/T-1", c);
        for r in [&mut ra, &mut rb, &mut rc] {
            typed(r);
        }
        o.leave("p/T-1", ia);
        assert_eq!(typed(&mut rc), Some(USE_SIZE_KEY));
        assert_eq!(typed(&mut rb), None);
        // A non-owner leaving changes nothing.
        o.leave("p/T-1", ib);
        assert_eq!(typed(&mut rc), None);
        o.leave("p/T-1", ic);
        // The ticket has no viewers: the next one owns the size again.
        let (d, mut rd) = viewer();
        join(&mut o, "p/T-1", d);
        assert_eq!(typed(&mut rd), Some(USE_SIZE_KEY));
    }

    #[test]
    fn viewers_of_another_ticket_get_nothing() {
        let mut o = Owners::default();
        let (a, mut ra) = viewer();
        let ia = join(&mut o, "p/T-1", a);
        typed(&mut ra);
        let (b, mut rb) = viewer();
        let ib = join(&mut o, "p/T-2", b);
        assert_eq!(typed(&mut rb), Some(USE_SIZE_KEY));
        let (c, mut rc) = viewer();
        let ic = join(&mut o, "p/T-2", c);
        typed(&mut rc);
        o.focus("p/T-2", ic, true);
        assert_eq!(typed(&mut rc), Some(USE_SIZE_KEY));
        o.leave("p/T-2", ib);
        assert_eq!(typed(&mut ra), None);
        // An id from another ticket does nothing.
        o.focus("p/T-2", ia, true);
        o.leave("p/T-2", ia);
        assert_eq!((typed(&mut ra), typed(&mut rc)), (None, None));
        o.leave("p/T-1", ia);
        o.leave("p/T-2", ic);
        assert!(o.tickets.is_empty());
    }

    #[tokio::test]
    async fn bridges_type_the_size_keys() {
        let t = sh("stty raw -echo; cat");
        let mut a = t.spawn(pending(&t)).unwrap();
        assert_eq!(typed(&mut a.keys), Some(USE_SIZE_KEY));
        let mut b = t.spawn(pending(&t)).unwrap();
        assert_eq!(typed(&mut b.keys), Some(IGNORE_SIZE_KEY));
        b.focus(true);
        assert_eq!(typed(&mut a.keys), Some(IGNORE_SIZE_KEY));
        assert_eq!(typed(&mut b.keys), Some(USE_SIZE_KEY));
        drop(b);
        assert_eq!(typed(&mut a.keys), Some(USE_SIZE_KEY));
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

    /// The owner's tmux config is in the sandbox too; with `detach-on-destroy off` in it, a
    /// client whose session ends moves on to another one: another agent's screen under this
    /// ticket's name, and what is typed goes to that agent. A real tmux server of the test's own.
    #[tokio::test]
    async fn a_session_that_ends_never_leaves_its_viewer_on_another_ones() {
        if std::process::Command::new("tmux")
            .arg("-V")
            .output()
            .is_err()
        {
            eprintln!("tmux not installed; skipped");
            return;
        }
        struct Server(tempfile::TempDir);
        impl Server {
            fn tmux(&self, args: &[&str]) -> std::process::Output {
                std::process::Command::new("tmux")
                    .args(args)
                    .env("TMUX_TMPDIR", self.0.path())
                    .env_remove("TMUX")
                    .output()
                    .unwrap()
            }
        }
        impl Drop for Server {
            fn drop(&mut self) {
                self.tmux(&["kill-server"]);
            }
        }
        let server = Server(tempfile::tempdir().unwrap());
        for (name, says) in [("p-T-0001", "echo ONE; cat"), ("p-T-0002", "echo TWO; cat")] {
            let new = [
                "new-session",
                "-d",
                "-s",
                name,
                "-x",
                "80",
                "-y",
                "10",
                says,
            ];
            let conf = ["-f", "/dev/null"];
            assert!(server.tmux(&[&conf[..], &new].concat()).status.success());
        }
        let off = ["set-option", "-g", "detach-on-destroy", "off"];
        assert!(server.tmux(&off).status.success());
        let dir = server.0.path().display().to_string();
        let t = Terminals::new(Arc::new(move |sandbox, name| {
            let argv = attach_argv(sandbox, name);
            let i = argv.iter().position(|a| a == "tmux").unwrap();
            let env = ["env", "-u", "TMUX", &format!("TMUX_TMPDIR={dir}")].map(String::from);
            [&env[..], &argv[i..]].concat()
        }));
        let mut b = t.spawn(pending(&t)).unwrap();
        read_until(&mut b, "ONE").await;
        assert!(
            server
                .tmux(&["kill-session", "-t", "=p-T-0001"])
                .status
                .success()
        );
        let mut rest = String::new();
        let ended = tokio::time::timeout(Duration::from_secs(5), async {
            while let Some(c) = b.output.recv().await {
                rest.push_str(&String::from_utf8_lossy(&c));
            }
        })
        .await;
        assert!(ended.is_ok(), "the viewer went on: {rest:?}");
        assert!(!rest.contains("TWO"), "{rest:?}");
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
