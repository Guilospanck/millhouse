//! The MCP panel: one block per computer, what `millhouse mcp status` says about it, and the
//! keys that change it. The model has no I/O: its keys give [`Job`]s the UI loop runs with
//! [`run_job`], and their answers come back as a `Msg::McpStatus` or a `Msg::Done`.

use super::actions::{Job, clean};
use super::client::{Api, DoneKind, Msg};
use super::view::Hit;
use crate::computers::{Computer, Outcome, Runner, outcome_text};
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use serde_json::Value;
use std::time::{Duration, Instant};
use time::format_description::well_known::Rfc3339;
use time::{OffsetDateTime, UtcOffset};

/// Whether the key `c` can do anything on a computer with this status: `x` needs a
/// registration to remove, `s` osh off, `o` osh on, `S` the server down. The other keys always
/// can.
pub fn key_applies(status: &Value, c: char) -> bool {
    let registered = status["claude"]["registered"].as_bool().unwrap_or(false);
    let claude_err = status["claude"]["error"]
        .as_str()
        .is_some_and(|e| !e.is_empty());
    let osh_on = status["osh"]["on"].as_bool().unwrap_or(false);
    let running = status["server"]["running"].as_bool().unwrap_or(false);
    match c {
        'x' => registered || claude_err,
        's' => !osh_on,
        'o' => osh_on,
        'S' => !running,
        _ => true,
    }
}

/// How long a block waits before its status is read again.
pub const REFRESH_EVERY: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum McpWhat {
    Status,
    Register,
    Remove,
    OshStart,
    OshStop,
    StartServer,
}

#[derive(Debug, Clone, PartialEq)]
pub enum BlockState {
    Loading,
    /// The JSON of `millhouse mcp status --json`.
    Status(Value),
    Error(String),
    /// The computer has no `millhouse`: nothing to show, nothing wrong.
    NoServer,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Block {
    pub name: String,
    pub ssh: Option<String>,
    pub state: BlockState,
    /// A command of this computer is running: no other starts.
    pub busy: bool,
    /// Recent MCP calls (the board's computer only), newest first.
    pub calls: Vec<Value>,
    read_at: Option<Instant>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Confirm {
    Remove(usize),
    OshStop(usize),
}

// Returned and moved at once, not kept: the size gap (a job) is fine.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq)]
pub enum PanelOut {
    None,
    Close,
    Run(Job),
}

#[derive(Debug, Clone, PartialEq)]
pub struct McpPanel {
    pub blocks: Vec<Block>,
    pub sel: usize,
    pub confirm: Option<Confirm>,
    /// The computer whose board is shown: the only one with recent calls.
    pub board: String,
}

impl McpPanel {
    /// The board's computer first, then the others in file order.
    pub fn new(computers: &[Computer], board: &str) -> McpPanel {
        let mut blocks: Vec<Block> = computers
            .iter()
            .map(|c| Block {
                name: c.name.clone(),
                ssh: c.ssh.clone(),
                state: BlockState::Loading,
                busy: false,
                calls: vec![],
                read_at: None,
            })
            .collect();
        if let Some(i) = blocks.iter().position(|b| b.name == board) {
            let b = blocks.remove(i);
            blocks.insert(0, b);
        }
        McpPanel {
            blocks,
            sel: 0,
            confirm: None,
            board: board.to_string(),
        }
    }

    /// Mark the blocks whose command is still running (from an earlier panel) as busy.
    pub fn seed_busy<'a>(&mut self, running: impl IntoIterator<Item = &'a String>) {
        for n in running {
            if let Some(b) = self.blocks.iter_mut().find(|b| b.name == *n) {
                b.busy = true;
            }
        }
    }

    fn job(&mut self, i: usize, what: McpWhat) -> PanelOut {
        let Some(b) = self.blocks.get_mut(i).filter(|b| !b.busy) else {
            return PanelOut::None;
        };
        b.busy = true;
        PanelOut::Run(Job::Mcp {
            computer: b.name.clone(),
            what,
        })
    }

    fn idle(&self, i: usize) -> bool {
        self.blocks.get(i).is_some_and(|b| !b.busy)
    }

    /// What the key `c` does on block `i`.
    fn act(&mut self, i: usize, c: char) -> PanelOut {
        if !self.idle(i) {
            return PanelOut::None;
        }
        // with the status known, a key that has nothing to do is not run
        if let Some(Block {
            state: BlockState::Status(v),
            ..
        }) = self.blocks.get(i)
            && !key_applies(v, c)
        {
            return PanelOut::None;
        }
        match c {
            'r' => self.job(i, McpWhat::Register),
            'x' => {
                self.confirm = Some(Confirm::Remove(i));
                PanelOut::None
            }
            's' => self.job(i, McpWhat::OshStart),
            'o' => {
                self.confirm = Some(Confirm::OshStop(i));
                PanelOut::None
            }
            'S' => self.job(i, McpWhat::StartServer),
            _ => PanelOut::None,
        }
    }

    pub fn key(&mut self, k: KeyEvent) -> PanelOut {
        if k.kind == KeyEventKind::Release {
            return PanelOut::None;
        }
        if k.modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT | KeyModifiers::SUPER)
        {
            return PanelOut::None;
        }
        if let Some(c) = self.confirm {
            return match k.code {
                KeyCode::Char('y') => {
                    self.confirm = None;
                    match c {
                        Confirm::Remove(i) => self.job(i, McpWhat::Remove),
                        Confirm::OshStop(i) => self.job(i, McpWhat::OshStop),
                    }
                }
                KeyCode::Char('n') | KeyCode::Esc => {
                    self.confirm = None;
                    PanelOut::None
                }
                _ => PanelOut::None,
            };
        }
        match k.code {
            KeyCode::Esc => PanelOut::Close,
            KeyCode::Char('j') | KeyCode::Down => {
                self.sel = (self.sel + 1).min(self.blocks.len().saturating_sub(1));
                PanelOut::None
            }
            KeyCode::Char('k') | KeyCode::Up => {
                self.sel = self.sel.saturating_sub(1);
                PanelOut::None
            }
            KeyCode::Char(c) => self.act(self.sel, c),
            _ => PanelOut::None,
        }
    }

    /// A click on a block selects it; a click on a key label runs that key on its block.
    pub fn click(&mut self, hit: &Hit) -> PanelOut {
        match hit {
            Hit::McpBlock(i) if *i < self.blocks.len() => {
                self.sel = *i;
                self.confirm = None;
                PanelOut::None
            }
            Hit::McpKey(i, c) if *i < self.blocks.len() => {
                self.sel = *i;
                self.confirm = None;
                self.act(*i, *c)
            }
            _ => PanelOut::None,
        }
    }

    /// The blocks whose status should be read now: not busy, and never read or read
    /// [`REFRESH_EVERY`] ago.
    pub fn due(&self, now: Instant) -> Vec<usize> {
        self.blocks
            .iter()
            .enumerate()
            .filter(|(_, b)| {
                !b.busy
                    && b.read_at
                        .is_none_or(|t| now.saturating_duration_since(t) >= REFRESH_EVERY)
            })
            .map(|(i, _)| i)
            .collect()
    }

    /// The status reads that are due, with their blocks marked busy.
    pub fn refresh(&mut self, now: Instant) -> Vec<Job> {
        // A question is waiting for its answer: reading the status now would make the
        // block busy and swallow the `y`.
        if self.confirm.is_some() {
            return vec![];
        }
        self.due(now)
            .into_iter()
            .filter_map(|i| match self.job(i, McpWhat::Status) {
                PanelOut::Run(j) => Some(j),
                _ => None,
            })
            .collect()
    }

    /// A status read came back.
    pub fn status_in(
        &mut self,
        computer: &str,
        state: BlockState,
        calls: Option<Vec<Value>>,
        now: Instant,
    ) {
        if let Some(b) = self.blocks.iter_mut().find(|b| b.name == computer) {
            b.state = state;
            b.busy = false;
            b.read_at = Some(now);
            if let Some(c) = calls {
                b.calls = c;
            }
        }
    }

    /// An action (register, remove, osh start or stop, server start) finished: the status
    /// is read again, and the block stays busy until it is.
    pub fn action_done(&mut self, computer: &str) -> Option<Job> {
        let b = self.blocks.iter_mut().find(|b| b.name == computer)?;
        b.busy = true;
        Some(Job::Mcp {
            computer: computer.to_string(),
            what: McpWhat::Status,
        })
    }
}

// ---- the jobs

/// The limits of the commands: 10 s to read the status, 20 s for the others.
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub status: Duration,
    pub action: Duration,
}

impl Default for Limits {
    fn default() -> Limits {
        Limits {
            status: Duration::from_secs(10),
            action: Duration::from_secs(20),
        }
    }
}

/// The text of a finished action, with its computer: names hold no control characters.
pub fn done_text(computer: &str, r: Result<String, String>) -> Result<String, String> {
    match r {
        Ok(t) => Ok(format!("{computer}\n{t}")),
        Err(t) => Err(format!("{computer}\n{t}")),
    }
}

/// The computer and the text of [`done_text`].
pub fn split_done(r: &Result<String, String>) -> (&str, Result<&str, &str>) {
    match r {
        Ok(t) => {
            let (c, n) = t.split_once('\n').unwrap_or((t, ""));
            (c, Ok(n))
        }
        Err(t) => {
            let (c, n) = t.split_once('\n').unwrap_or((t, ""));
            (c, Err(n))
        }
    }
}

fn read_status(o: Outcome) -> BlockState {
    match o {
        Outcome::Ok { stdout } => match serde_json::from_str::<Value>(stdout.trim()) {
            Ok(v) if v.get("server").is_some_and(Value::is_object) => BlockState::Status(v),
            _ => BlockState::Error("unexpected answer from mcp status".into()),
        },
        Outcome::NoProgram => BlockState::NoServer,
        Outcome::TimedOut => BlockState::Error("did not answer in time".into()),
        o => BlockState::Error(clean(&outcome_text(&o, "millhouse server"))),
    }
}

/// `c`'s osh program: on this computer a bare name not on PATH is run from where osh's
/// installer put it (`~/.local/bin`); another computer's is left to that computer's shell.
fn local_osh(c: &Computer) -> String {
    match c.ssh {
        None => crate::programs::Places::real()
            .locate(std::path::Path::new(&c.osh))
            .display()
            .to_string(),
        Some(_) => c.osh.clone(),
    }
}

/// Run one job of the panel on `c`. A status gives `Msg::McpStatus` (without calls: the
/// loop adds them for the board's computer); an action gives `Msg::Done`.
pub async fn run_job(c: &Computer, what: McpWhat, limits: &Limits) -> Msg {
    let r = Runner::for_computer(c);
    let done = |res: Result<String, String>| Msg::Done {
        kind: DoneKind::Mcp,
        result: done_text(&c.name, res),
    };
    let note = |o: Outcome, program: &str, ok: &str| match o {
        Outcome::Ok { .. } => Ok(ok.to_string()),
        o => Err(clean(&outcome_text(&o, program))),
    };
    match what {
        McpWhat::Status => {
            let o = r
                .run(
                    &c.millhouse,
                    &[
                        "mcp", "status", "--json", "--claude", &c.claude, "--osh", &c.osh,
                    ],
                    limits.status,
                )
                .await;
            Msg::McpStatus {
                computer: c.name.clone(),
                state: read_status(o),
                calls: None,
            }
        }
        McpWhat::Register => {
            let o = r
                .run(
                    &c.millhouse,
                    &["mcp", "add", "--claude", &c.claude],
                    limits.action,
                )
                .await;
            done(note(o, "millhouse", "registered"))
        }
        McpWhat::Remove => {
            let o = r
                .run(
                    &c.millhouse,
                    &["mcp", "remove", "--claude", &c.claude],
                    limits.action,
                )
                .await;
            done(note(o, "millhouse", "removed"))
        }
        McpWhat::OshStart => {
            let o = r
                .run(&local_osh(c), &["mcp", "start", "--yes"], limits.action)
                .await;
            done(note(o, "osh", "osh mcp started"))
        }
        McpWhat::OshStop => {
            let o = r
                .run(&local_osh(c), &["mcp", "stop", "--yes"], limits.action)
                .await;
            done(note(o, "osh", "osh mcp stopped"))
        }
        McpWhat::StartServer => done(
            super::run::start_server(&r, c)
                .await
                .map(|n| format!("server {n}")),
        ),
    }
}

/// [`run_job`], and for a status read of the board's computer (`board` is its API) also the
/// recent MCP calls; a calls request that fails leaves the old ones in place.
pub async fn run_job_with_calls(
    c: &Computer,
    what: McpWhat,
    limits: &Limits,
    board: Option<&Api>,
) -> Msg {
    let mut m = run_job(c, what, limits).await;
    if let (Msg::McpStatus { calls, .. }, Some(api)) = (&mut m, board) {
        *calls = api.mcp_calls().await.ok();
    }
    m
}

// ---- local time

const NO_TIME: &str = "--:--:--";

/// `HH:MM:SS` of `rfc3339` shifted by `offset_secs` from UTC.
pub fn hms_at(rfc3339: &str, offset_secs: i32) -> String {
    let Ok(t) = OffsetDateTime::parse(rfc3339, &Rfc3339) else {
        return NO_TIME.into();
    };
    let off = UtcOffset::from_whole_seconds(offset_secs).unwrap_or(UtcOffset::UTC);
    let t = t.to_offset(off);
    format!("{:02}:{:02}:{:02}", t.hour(), t.minute(), t.second())
}

/// This machine's offset from UTC at `unix` seconds. `localtime_r` is safe to call from
/// any thread; the `time` crate's own local offset is not in a threaded process.
pub fn local_offset_secs(unix: i64) -> i32 {
    // SAFETY: both pointers are to live locals; `localtime_r` keeps no state of its own.
    unsafe {
        let t = unix as libc::time_t;
        let mut tm: libc::tm = std::mem::zeroed();
        if libc::localtime_r(&t, &mut tm).is_null() {
            return 0;
        }
        tm.tm_gmtoff as i32
    }
}

/// `HH:MM:SS` of an RFC 3339 time in this machine's local time (`--:--:--` when it does
/// not parse).
pub fn local_hms(rfc3339: &str) -> String {
    match OffsetDateTime::parse(rfc3339, &Rfc3339) {
        Ok(t) => hms_at(rfc3339, local_offset_secs(t.unix_timestamp())),
        Err(_) => NO_TIME.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::computers::Computer;
    use crate::tui::view::Hit;
    use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyEventState, KeyModifiers};
    use serde_json::json;
    use std::time::{Duration, Instant};

    fn comp(name: &str, ssh: Option<&str>) -> Computer {
        Computer {
            name: name.into(),
            ssh: ssh.map(str::to_string),
            millhouse: "millhouse".into(),
            osh: "osh".into(),
            claude: "claude".into(),
        }
    }

    fn three() -> Vec<Computer> {
        vec![
            Computer::this_mac(),
            comp("mini", Some("me@mini")),
            comp("nuc", Some("me@nuc")),
        ]
    }

    fn k(c: char) -> KeyEvent {
        code(KeyCode::Char(c))
    }
    fn code(c: KeyCode) -> KeyEvent {
        KeyEvent {
            code: c,
            modifiers: KeyModifiers::NONE,
            kind: KeyEventKind::Press,
            state: KeyEventState::NONE,
        }
    }
    fn job(c: &str, what: McpWhat) -> PanelOut {
        PanelOut::Run(Job::Mcp {
            computer: c.into(),
            what,
        })
    }

    #[test]
    fn board_computer_is_first() {
        let p = McpPanel::new(&three(), "mini");
        let names: Vec<&str> = p.blocks.iter().map(|b| b.name.as_str()).collect();
        assert_eq!(names, ["mini", crate::computers::this_computer(), "nuc"]);
        assert_eq!(p.blocks[0].ssh.as_deref(), Some("me@mini"));
        assert_eq!(p.blocks[1].ssh, None);
        assert!(p.blocks.iter().all(|b| b.state == BlockState::Loading));
        let p = McpPanel::new(&three(), crate::computers::this_computer());
        assert_eq!(p.blocks[0].name, crate::computers::this_computer());
        assert_eq!(p.blocks[1].name, "mini");
    }

    #[test]
    fn j_and_k_move_between_blocks_and_stop_at_the_ends() {
        let mut p = McpPanel::new(&three(), crate::computers::this_computer());
        assert_eq!(p.key(k('k')), PanelOut::None);
        assert_eq!(p.sel, 0);
        p.key(k('j'));
        p.key(k('j'));
        p.key(k('j'));
        assert_eq!(p.sel, 2);
        p.key(k('k'));
        assert_eq!(p.sel, 1);
    }

    #[test]
    fn r_runs_register_for_the_selected_block() {
        let mut p = McpPanel::new(&three(), crate::computers::this_computer());
        p.key(k('j'));
        assert_eq!(p.key(k('r')), job("mini", McpWhat::Register));
        assert!(p.blocks[1].busy);
    }

    #[test]
    fn x_asks_first_and_y_runs_remove() {
        let mut p = McpPanel::new(&three(), crate::computers::this_computer());
        assert_eq!(p.key(k('x')), PanelOut::None);
        assert_eq!(p.confirm, Some(Confirm::Remove(0)));
        assert!(!p.blocks[0].busy);
        assert_eq!(
            p.key(k('y')),
            job(crate::computers::this_computer(), McpWhat::Remove)
        );
        assert_eq!(p.confirm, None);
        assert!(p.blocks[0].busy);
    }

    #[test]
    fn a_key_with_nothing_to_do_is_not_run_once_the_status_is_known() {
        let mut p = McpPanel::new(&three(), crate::computers::this_computer());
        let on = serde_json::json!({"server": {"running": true},
            "claude": {"registered": false}, "osh": {"on": true}});
        p.blocks[0].state = BlockState::Status(on);
        for c in ['x', 's', 'S'] {
            assert_eq!(p.key(k(c)), PanelOut::None, "{c}");
            assert_eq!(p.confirm, None, "{c}");
            assert!(!p.blocks[0].busy, "{c}");
        }
        assert_eq!(p.key(k('o')), PanelOut::None);
        assert_eq!(p.confirm, Some(Confirm::OshStop(0)));
    }

    #[test]
    fn x_then_n_runs_nothing() {
        let mut p = McpPanel::new(&three(), crate::computers::this_computer());
        p.key(k('x'));
        assert_eq!(p.key(k('n')), PanelOut::None);
        assert_eq!(p.confirm, None);
        assert!(!p.blocks[0].busy);
    }

    #[test]
    fn o_asks_first_then_stops_osh() {
        let mut p = McpPanel::new(&three(), crate::computers::this_computer());
        assert_eq!(p.key(k('o')), PanelOut::None);
        assert_eq!(p.confirm, Some(Confirm::OshStop(0)));
        assert_eq!(
            p.key(k('y')),
            job(crate::computers::this_computer(), McpWhat::OshStop)
        );
    }

    #[test]
    fn s_starts_osh_without_asking() {
        let mut p = McpPanel::new(&three(), crate::computers::this_computer());
        assert_eq!(
            p.key(k('s')),
            job(crate::computers::this_computer(), McpWhat::OshStart)
        );
        assert_eq!(p.confirm, None);
    }

    #[test]
    fn capital_s_starts_that_blocks_server() {
        let mut p = McpPanel::new(&three(), crate::computers::this_computer());
        p.key(k('j'));
        p.key(k('j'));
        assert_eq!(p.key(k('S')), job("nuc", McpWhat::StartServer));
    }

    #[test]
    fn colon_is_not_special() {
        let mut p = McpPanel::new(&three(), crate::computers::this_computer());
        assert_eq!(p.key(k(':')), PanelOut::None);
        assert_eq!(p.key(k('\u{e135}')), PanelOut::None);
    }

    #[test]
    fn esc_closes() {
        let mut p = McpPanel::new(&three(), crate::computers::this_computer());
        assert_eq!(p.key(code(KeyCode::Esc)), PanelOut::Close);
    }

    #[test]
    fn esc_while_asking_cancels_only_the_question() {
        let mut p = McpPanel::new(&three(), crate::computers::this_computer());
        p.key(k('x'));
        assert_eq!(p.key(code(KeyCode::Esc)), PanelOut::None);
        assert_eq!(p.confirm, None);
        assert_eq!(p.key(code(KeyCode::Esc)), PanelOut::Close);
    }

    #[test]
    fn a_busy_block_ignores_keys_and_is_not_refreshed() {
        let t0 = Instant::now();
        let mut p = McpPanel::new(&three(), crate::computers::this_computer());
        p.key(k('r'));
        assert!(p.blocks[0].busy);
        for c in ['r', 'x', 's', 'o', 'S'] {
            assert_eq!(p.key(k(c)), PanelOut::None, "{c}");
        }
        assert_eq!(p.confirm, None);
        // the other blocks are refreshed, the busy one not
        assert_eq!(p.due(t0 + Duration::from_secs(60)), vec![1, 2]);
        // moving still works
        p.key(k('j'));
        assert_eq!(p.sel, 1);
        // another block takes keys
        assert_eq!(p.key(k('r')), job("mini", McpWhat::Register));
    }

    #[test]
    fn due_returns_a_block_every_5_seconds_and_not_before() {
        let t0 = Instant::now();
        let mut p = McpPanel::new(&three(), crate::computers::this_computer());
        // never read: due at once
        assert_eq!(p.due(t0), vec![0, 1, 2]);
        for n in [crate::computers::this_computer(), "mini", "nuc"] {
            p.status_in(n, BlockState::NoServer, None, t0);
        }
        assert!(p.due(t0 + Duration::from_millis(4900)).is_empty());
        assert_eq!(p.due(t0 + Duration::from_secs(5)), vec![0, 1, 2]);
    }

    #[test]
    fn refresh_marks_the_blocks_busy_and_gives_status_jobs() {
        let t0 = Instant::now();
        let mut p = McpPanel::new(&three(), crate::computers::this_computer());
        let jobs = p.refresh(t0);
        assert_eq!(jobs.len(), 3);
        assert_eq!(
            jobs[1],
            Job::Mcp {
                computer: "mini".into(),
                what: McpWhat::Status
            }
        );
        assert!(p.refresh(t0 + Duration::from_secs(60)).is_empty());
    }

    #[test]
    fn no_refresh_while_a_question_waits_for_its_answer() {
        let t0 = Instant::now();
        let mut p = McpPanel::new(&three(), crate::computers::this_computer());
        p.key(k('x'));
        assert!(p.refresh(t0).is_empty());
        assert_eq!(
            p.key(k('y')),
            job(crate::computers::this_computer(), McpWhat::Remove)
        );
    }

    #[test]
    fn seeded_busy_blocks_are_not_refreshed_or_commanded() {
        let mut p = McpPanel::new(&three(), crate::computers::this_computer());
        p.seed_busy(&["mini".to_string()]);
        assert!(p.blocks[1].busy);
        assert_eq!(p.due(Instant::now()), vec![0, 2]);
        p.key(k('j'));
        assert_eq!(p.key(k('r')), PanelOut::None);
    }

    #[test]
    fn after_an_action_the_status_is_read_again() {
        let mut p = McpPanel::new(&three(), crate::computers::this_computer());
        p.key(k('r'));
        let next = p.action_done(crate::computers::this_computer());
        assert_eq!(
            next,
            Some(Job::Mcp {
                computer: crate::computers::this_computer().into(),
                what: McpWhat::Status
            })
        );
        // still busy: the status read is running
        assert!(p.blocks[0].busy);
        p.status_in(
            crate::computers::this_computer(),
            BlockState::Status(json!({})),
            None,
            Instant::now(),
        );
        assert!(!p.blocks[0].busy);
        assert_eq!(p.action_done("nobody"), None);
    }

    #[test]
    fn status_replaces_calls_only_when_given() {
        let mut p = McpPanel::new(&three(), crate::computers::this_computer());
        let t = Instant::now();
        p.status_in(
            crate::computers::this_computer(),
            BlockState::NoServer,
            Some(vec![json!({"tool": "x"})]),
            t,
        );
        assert_eq!(p.blocks[0].calls.len(), 1);
        p.status_in(
            crate::computers::this_computer(),
            BlockState::NoServer,
            None,
            t,
        );
        assert_eq!(p.blocks[0].calls.len(), 1);
    }

    #[test]
    fn clicks_select_and_run_keys() {
        let mut p = McpPanel::new(&three(), crate::computers::this_computer());
        assert_eq!(p.click(&Hit::McpBlock(2)), PanelOut::None);
        assert_eq!(p.sel, 2);
        assert_eq!(
            p.click(&Hit::McpKey(1, 'r')),
            job("mini", McpWhat::Register)
        );
        assert_eq!(p.sel, 1);
        assert_eq!(p.click(&Hit::McpKey(0, 'x')), PanelOut::None);
        assert_eq!(p.confirm, Some(Confirm::Remove(0)));
        // a click on another block drops the question
        p.click(&Hit::McpBlock(2));
        assert_eq!(p.confirm, None);
    }

    #[test]
    fn done_texts_carry_the_computer() {
        let t = done_text("mini", Ok("added".into()));
        assert_eq!(split_done(&t), ("mini", Ok("added")));
        let t = done_text("mini", Err("no way".into()));
        assert_eq!(split_done(&t), ("mini", Err("no way")));
    }

    #[test]
    fn hms_shifts_by_the_offset() {
        assert_eq!(hms_at("2026-11-23T08:35:02Z", 0), "08:35:02");
        assert_eq!(hms_at("2026-11-23T08:35:02Z", 3600), "09:35:02");
        assert_eq!(hms_at("2026-11-23T08:35:02Z", -9 * 3600), "23:35:02");
        assert_eq!(hms_at("2026-11-23T08:35:02+02:00", 0), "06:35:02");
        assert_eq!(hms_at("not a time", 0), "--:--:--");
    }

    #[test]
    fn local_hms_is_some_whole_hour_or_half_hour_shift_of_utc() {
        // No env is touched: the shift is whatever this machine's zone says for that day.
        let s = local_hms("2026-11-23T08:35:02Z");
        assert_eq!(s.len(), 8, "{s}");
        assert!(s.ends_with(":02"), "{s}");
        let m: i32 = s[3..5].parse().unwrap();
        assert!([35, 5, 20, 50].contains(&m), "{s}");
        assert_eq!(local_hms("garbage"), "--:--:--");
    }
}
