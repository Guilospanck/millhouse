//! `millhouse tui`: the terminal set-up, the event loop and the streams behind it.
//!
//! The terminal is put back on a normal exit, on an error, on a panic and on SIGTERM /
//! SIGHUP / SIGINT. The pure choices (which tickets get a live stream, how often the board
//! reloads) are separate functions with tests.

use super::actions::{
    Actor, Call, Job, Overlay, RealTmux, Ui, after_reload, apply_mcp, auto_open_claude_token,
    auto_open_image, auto_open_token, called, clean, finish, initial_selection, mcp_tick,
    paste_step, run_api_job, run_call, run_open_job, run_pane_paste, run_tmux_job, sync_panes,
};
use super::client::{
    Api, ApiErr, DoneKind, Msg, server_port, server_token, spawn_events, spawn_live,
    spawn_overview_events,
};
use super::clipboard::MacClipboard;
use super::layout::{Layout, Part};
use super::mcp_panel::{Limits, done_text, run_job_with_calls};
use super::notify::{Notifier, Osascript, announce};
use super::pane;
use super::reader::PAGE;
use super::state::{App, BoardChoice};
use super::view::{self, HitMap, overlay};
use super::voice::Voice;
use crate::computers::{self, Computer, Outcome, Runner, outcome_text};
use crate::ticket::{Status, Ticket};
use crossterm::event::{
    DisableBracketedPaste, DisableFocusChange, DisableMouseCapture, EnableBracketedPaste,
    EnableFocusChange, EnableMouseCapture, Event, EventStream, KeyboardEnhancementFlags,
    PopKeyboardEnhancementFlags, PushKeyboardEnhancementFlags,
};
use crossterm::terminal::{
    Clear, ClearType, EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode,
    enable_raw_mode, supports_keyboard_enhancement,
};
use crossterm::{cursor, execute};
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use serde_json::Value;
use std::collections::BTreeMap;
use std::future::Future;
use std::io::{self, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio_stream::StreamExt;

/// The board reloads at most four times a second.
const RELOAD_EVERY: Duration = Duration::from_millis(250);
/// After a failed reload, wait this long before trying again.
const RETRY_AFTER: Duration = Duration::from_secs(1);
/// The animation step and redraw interval.
const TICK: Duration = Duration::from_millis(100);

/// The tickets that get a live stream: every one that is `working`, `needs_you` or
/// `in_review`, oldest first. There is no cap.
pub fn want_streams(tickets: &[Ticket]) -> Vec<String> {
    let mut v: Vec<&Ticket> = tickets
        .iter()
        .filter(|t| {
            matches!(
                t.status,
                Status::Working | Status::NeedsYou | Status::InReview
            )
        })
        .collect();
    v.sort_by(|a, b| (a.created_at, &a.id).cmp(&(b.created_at, &b.id)));
    v.into_iter().map(|t| t.id.clone()).collect()
}

/// Lets a reload through at most once per interval.
pub struct Debounce {
    every: Duration,
    next: Option<Instant>,
}

impl Debounce {
    pub fn new(every: Duration) -> Debounce {
        Debounce { every, next: None }
    }

    /// True (and the clock restarts) when a reload may run now.
    pub fn take(&mut self, now: Instant) -> bool {
        if self.next.is_some_and(|n| now < n) {
            return false;
        }
        self.next = Some(now + self.every);
        true
    }

    /// Block reloads until `d` after `now`.
    pub fn hold(&mut self, now: Instant, d: Duration) {
        self.next = Some(now + d);
    }
}

// ---- the terminal

static ACTIVE: AtomicBool = AtomicBool::new(false);
static ENHANCED: AtomicBool = AtomicBool::new(false);
static MODIFY_OTHER_KEYS: AtomicBool = AtomicBool::new(false);

/// xterm modifyOtherKeys level 2: tmux (with `extended-keys on`) then sends shift-enter
/// as `CSI 13;2u`, which crossterm reads as Enter with SHIFT.
const MODIFY_OTHER_KEYS_ON: &[u8] = b"\x1b[>4;2m";
/// Resets modifyOtherKeys to the terminal's default.
const MODIFY_OTHER_KEYS_OFF: &[u8] = b"\x1b[>4m";

/// Whether to ask for modifyOtherKeys: only inside tmux, which does not pass the kitty
/// keyboard protocol through, only when the enhancement is not on, and only when tmux
/// will answer in `csi-u` form (`extended-keys` `on` or `always`, `extended-keys-format`
/// `csi-u`): tmux's default `xterm` format sends `CSI 27;m;k~`, which crossterm cannot
/// read, so every modified key (`ctrl-]` too) would be lost. `None`: the query failed.
fn modify_other_keys(
    enhanced: bool,
    in_tmux: bool,
    extended_keys: Option<&str>,
    format: Option<&str>,
) -> bool {
    !enhanced
        && in_tmux
        && matches!(extended_keys.map(str::trim), Some("on" | "always"))
        && format.map(str::trim) == Some("csi-u")
}

/// One tmux server option (`tmux show -sv <name>`), `None` when it cannot be read within
/// a second (no tmux, an older tmux without the option).
fn tmux_option(name: &str) -> Option<String> {
    let args = ["show".to_string(), "-sv".to_string(), name.to_string()];
    let c = crate::exec::run_limited("tmux", &args, std::time::Duration::from_secs(1)).ok()?;
    (c.code == Some(0)).then(|| c.stdout.trim().to_string())
}

/// Put the terminal back. Safe to call twice and from a panic hook.
fn restore() {
    if !ACTIVE.swap(false, Ordering::SeqCst) {
        return;
    }
    let _ = disable_raw_mode();
    restore_modes(
        &mut io::stdout(),
        ENHANCED.swap(false, Ordering::SeqCst),
        MODIFY_OTHER_KEYS.swap(false, Ordering::SeqCst),
    );
}

/// Writes what undoes [`enter`]'s terminal modes (not raw mode).
fn restore_modes(out: &mut impl io::Write, enhanced: bool, modify_other_keys: bool) {
    if enhanced {
        let _ = execute!(out, PopKeyboardEnhancementFlags);
    }
    if modify_other_keys {
        let _ = out.write_all(MODIFY_OTHER_KEYS_OFF);
    }
    let _ = execute!(
        out,
        DisableBracketedPaste,
        DisableMouseCapture,
        DisableFocusChange,
        LeaveAlternateScreen,
        cursor::Show
    );
}

/// Restores the terminal when dropped, so every way out of `run` does it.
pub(crate) struct TermGuard;

impl Drop for TermGuard {
    fn drop(&mut self) {
        restore();
    }
}

/// Where the terminal can tell shift-enter (and Ctrl-j) from enter, ask it to: push the
/// keyboard enhancement (with it, a modified enter arrives with its modifiers). `supported`
/// asks the terminal; it is a parameter so tests need no terminal. True when it was pushed:
/// [`restore`] then pops it, and the hints name `shift-enter` for a new line.
fn push_enhancement(
    out: &mut impl io::Write,
    supported: impl FnOnce() -> io::Result<bool>,
) -> bool {
    supported().unwrap_or(false)
        && execute!(
            out,
            PushKeyboardEnhancementFlags(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES)
        )
        .is_ok()
}

/// Put the terminal in the app's mode; also says whether the keyboard enhancement is on.
pub(crate) fn enter() -> io::Result<(TermGuard, bool)> {
    static HOOK: std::sync::Once = std::sync::Once::new();
    HOOK.call_once(|| {
        // The hook restores first so the panic message lands on the normal screen.
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            restore();
            // `exit` runs no destructors, so any ssh tunnel left is stopped here.
            crate::computers::tunnel::kill_all();
            previous(info);
            // A panic in a background task must not leave the loop running on a restored screen.
            std::process::exit(101);
        }));
    });
    ACTIVE.store(true, Ordering::SeqCst);
    let guard = TermGuard;
    let enhanced = set_modes()?;
    Ok((guard, enhanced))
}

/// Raw mode, the alternate screen and the key protocols; says whether shift-enter can be
/// told from enter. [`enter`] and the return from the editor both use it (the guard and the
/// panic hook are [`enter`]'s alone).
fn set_modes() -> io::Result<bool> {
    enable_raw_mode()?;
    let mut out = io::stdout();
    // A paste comes whole: one event for the session pane and the text boxes.
    execute!(
        out,
        EnterAlternateScreen,
        EnableMouseCapture,
        EnableFocusChange,
        EnableBracketedPaste,
        cursor::Hide
    )?;
    let enhanced = push_enhancement(&mut out, supports_keyboard_enhancement);
    ENHANCED.store(enhanced, Ordering::SeqCst);
    let in_tmux = std::env::var_os("TMUX").is_some_and(|v| !v.is_empty());
    let (keys, format) = if in_tmux && !enhanced {
        (
            tmux_option("extended-keys"),
            tmux_option("extended-keys-format"),
        )
    } else {
        (None, None)
    };
    let mok = modify_other_keys(enhanced, in_tmux, keys.as_deref(), format.as_deref());
    if mok
        && out
            .write_all(MODIFY_OTHER_KEYS_ON)
            .and_then(|()| out.flush())
            .is_ok()
    {
        MODIFY_OTHER_KEYS.store(true, Ordering::SeqCst);
    }
    Ok(enhanced || MODIFY_OTHER_KEYS.load(Ordering::SeqCst))
}

// ---- connections

/// Gives this Mac's server token again (read from the file). The token is kept in memory
/// only.
pub type TokenSource =
    Arc<dyn Fn() -> Pin<Box<dyn Future<Output = Result<String, String>> + Send>> + Send + Sync>;

/// How the app reaches this Mac's server. Every other computer's board is reached through
/// it (see [`Api::for_computer`]).
#[derive(Clone)]
pub struct Connection {
    pub api: Api,
    port: u16,
    token_source: TokenSource,
}

impl Connection {
    pub fn new(port: u16, token: String, token_source: TokenSource) -> Connection {
        Connection {
            api: Api::new(port, token),
            port,
            token_source,
        }
    }
}

/// After a 401 the token may have been renewed: ask the token source once and build the
/// same connection with the new token. When the source fails the old connection stays.
pub async fn reconnect_after_401(c: &Connection) -> Connection {
    match (c.token_source)().await {
        Ok(token) => Connection {
            api: Api::new(c.port, token),
            ..c.clone()
        },
        Err(_) => c.clone(),
    }
}

/// Connect to this Mac's server: the port and token of `home`. The error is a short text
/// for the screen; it never holds the token.
pub fn connect(home: &Path) -> Result<Connection, String> {
    let port = server_port(home).map_err(|e| e.to_string())?;
    let token = server_token(home).map_err(|e| e.to_string())?;
    let home = home.to_path_buf();
    let source: TokenSource = Arc::new(move || {
        let home = home.clone();
        Box::pin(async move { server_token(&home).map_err(|e| e.to_string()) })
    });
    Ok(Connection::new(port, token, source))
}

/// `millhouse web` with the running binary: it starts the server when needed and keeps the
/// token off every command line. Its last line says what went wrong.
async fn open_web() -> Result<String, String> {
    const LIMIT: Duration = Duration::from_secs(60);
    let me = std::env::current_exe().map_err(|e| format!("no millhouse to run: {e}"))?;
    let run = tokio::process::Command::new(me)
        .arg("web")
        .stdin(std::process::Stdio::null())
        // it takes its page with the token away at its end, also when the app is closed
        // before: it is not killed with it
        .process_group(0)
        .output();
    let out = tokio::time::timeout(LIMIT, run)
        .await
        .map_err(|_| "the web page did not open in time".to_string())?
        .map_err(|e| format!("the web page did not open: {e}"))?;
    if out.status.success() {
        return Ok(String::new());
    }
    let text = String::from_utf8_lossy(&out.stderr).into_owned();
    let last = text.lines().rfind(|l| !l.trim().is_empty());
    Err(clean(last.unwrap_or("the web page did not open")))
}

/// Remember whether the terminal window is in front, from its focus events.
pub fn note_focus(app: &mut App, ev: &Event) {
    match ev {
        Event::FocusGained => app.focused = Some(true),
        Event::FocusLost => app.focused = Some(false),
        _ => {}
    }
}

// ---- loading

/// What a board load brought back (see [`load_board`]), for the board of generation `gen`.
#[derive(Debug, Clone, PartialEq)]
pub struct Loaded {
    pub r#gen: u64,
    pub tickets: Result<Vec<Ticket>, ApiErr>,
    pub projects: Result<Vec<Value>, ApiErr>,
    pub runner: Result<Value, ApiErr>,
    pub cost: Result<Value, ApiErr>,
    pub usage: Result<Value, ApiErr>,
}

/// Ask for everything the board shows, the calls side by side. Run it in a task (see
/// [`start_reload`]): it waits on the server.
pub async fn load_board(api: Api, r#gen: u64) -> Loaded {
    let (tickets, projects, runner, cost, usage) = tokio::join!(
        api.tickets(),
        api.projects(),
        api.runner(),
        api.cost_today(),
        api.usage()
    );
    Loaded {
        r#gen,
        tickets,
        projects,
        runner,
        cost,
        usage,
    }
}

/// Start a [`load_board`] in a task; its result comes back as a [`Msg::Loaded`]. The loop
/// keeps one at a time (`inflight`).
fn start_reload(api: &Api, r#gen: u64, tx: &mpsc::Sender<Msg>, inflight: &mut bool) {
    *inflight = true;
    let (api, tx) = (api.clone(), tx.clone());
    tokio::spawn(async move {
        let l = load_board(api, r#gen).await;
        let _ = tx.send(Msg::Loaded(Box::new(l))).await;
    });
}

/// Apply a board load. Each part that loaded replaces the old one; on any failure the app
/// is marked unreachable and keeps what it had. Returns whether all loaded and whether the
/// server refused the token (401). A load for another board (`gen`) changes nothing and
/// returns `(false, false)`.
///
/// The loop clears `needs_reload` when it starts a load: a load that did not bring the
/// board asks for another one, and a change seen while the load was out keeps its ask.
pub fn apply_loaded(
    app: &mut App,
    l: Loaded,
    last_flash: &mut Option<String>,
    notifier: &dyn Notifier,
) -> (bool, bool) {
    if l.r#gen != app.board_gen {
        return (false, false);
    }
    let tickets_ok = l.tickets.is_ok();
    // the tickets as they were, for the toasts; nothing is announced for the first list
    let old = app.tickets.clone();
    let first = !app.loaded_once;
    let mut errs: Vec<ApiErr> = Vec::new();
    macro_rules! take {
        ($res:expr, $set:ident) => {
            match $res {
                Ok(v) => app.$set(v),
                Err(e) => errs.push(e),
            }
        };
    }
    take!(l.tickets, set_tickets);
    take!(l.projects, set_projects);
    take!(l.runner, set_runner);
    take!(l.cost, set_cost);
    take!(l.usage, set_usage);
    // Where new toasts are pushed; they are announced as notifications too when the window
    // is not in front.
    let new_toasts = app.note_changes(&old, first || !tickets_ok, Instant::now());
    announce(notifier, app.focused, &new_toasts);
    let v = judge(tickets_ok, &errs);
    if v.unreachable {
        app.reachable = false;
        app.needs_reload = true;
    } else if v.loaded {
        let again = app.needs_reload;
        app.loaded();
        app.needs_reload = again;
    } else {
        app.needs_reload = true;
    }
    if let Some(m) = v.flash {
        // The same message is shown once, not on every retry.
        if last_flash.as_ref() != Some(&m) {
            app.set_flash(m.clone(), Instant::now());
            *last_flash = Some(m);
        }
    } else {
        *last_flash = None;
    }
    (errs.is_empty(), errs.iter().any(|e| e.status == Some(401)))
}

/// What a reload's failures mean.
#[derive(Debug, PartialEq)]
pub struct Verdict {
    /// The server cannot be reached (a transport failure, no HTTP status).
    pub unreachable: bool,
    /// The board loaded: the tickets came and the server answered.
    pub loaded: bool,
    /// The first error's message, to show.
    pub flash: Option<String>,
}

/// An HTTP error from one part leaves the app reachable with its old data; only a
/// failure with no HTTP status marks the server unreachable.
pub fn judge(tickets_ok: bool, errs: &[ApiErr]) -> Verdict {
    let unreachable = errs.iter().any(|e| e.status.is_none());
    Verdict {
        unreachable,
        loaded: tickets_ok && !unreachable,
        flash: errs.first().map(|e| e.message.clone()),
    }
}

/// A ticket's live stream, with the status the ticket had when it was opened.
type Streams = BTreeMap<String, (Status, JoinHandle<()>)>;

/// Whether the finished live stream of ticket `id`, opened while it was `was`, is opened
/// again (after a reload): when its status changed, or while the runner has it (its run
/// goes on). An in-review ticket with no run ends its stream at once; it is not reopened
/// on every reload.
pub fn reopen_stream(app: &App, id: &str, was: Status) -> bool {
    app.find(id).is_some_and(|t| t.status != was) || view::runner_entry(app, id).is_some()
}

/// Open the streams that are wanted, stop the others. A finished stream whose ticket is
/// still wanted is opened again only when `restart` is set (after a reload) and
/// `reopen_stream` says so.
fn sync_streams(
    api: &Api,
    app: &App,
    tx: &mpsc::Sender<Msg>,
    streams: &mut Streams,
    restart: bool,
) {
    let want = want_streams(&app.tickets);
    streams.retain(|id, (_, h)| {
        let keep = want.contains(id);
        if !keep {
            h.abort();
        }
        keep
    });
    for id in want {
        let Some(status) = app.find(&id).map(|t| t.status) else {
            continue;
        };
        let stale = streams
            .get(&id)
            .is_some_and(|(was, h)| h.is_finished() && restart && reopen_stream(app, &id, *was));
        if !streams.contains_key(&id) || stale {
            let h = spawn_live(api.clone(), id.clone(), tx.clone());
            streams.insert(id, (status, h));
        }
    }
}

/// Stop the board's events and live streams.
fn stop_board(events: &JoinHandle<()>, streams: &mut Streams) {
    events.abort();
    for (_, h) in streams.values() {
        h.abort();
    }
    streams.clear();
}

/// The board's computer went off: its events and live streams stop, and the reader closes,
/// so nothing of the off computer stays on screen and none of its pages are asked for.
fn board_went_off(ui: &mut Ui, events: &JoinHandle<()>, streams: &mut Streams) {
    stop_board(events, streams);
    if matches!(ui.overlay, Some(Overlay::Reader(_))) {
        ui.overlay = None;
    }
}

/// Show board `c`: the old board's events and live streams stop, the app forgets the old
/// board, and the open overlay closes (a refused playbook save stays). While `c`'s computer is on, its events are followed.
/// Returns the board's `Api` (reaching `c`'s computer through this Mac's server, `base`),
/// which the keys and the jobs use from then on.
pub fn switch_board(
    c: BoardChoice,
    base: &Api,
    app: &mut App,
    ui: &mut Ui,
    events: &mut JoinHandle<()>,
    streams: &mut Streams,
    tx: &mpsc::Sender<Msg>,
) -> Api {
    stop_board(events, streams);
    app.reset_board(&c);
    // a refused playbook save is kept: its text is the owner's, and it is saved to its own
    // computer (see `api_for`)
    if !matches!(
        ui.overlay,
        Some(Overlay::PlaybookError { .. } | Overlay::ContextError { .. })
    ) {
        ui.overlay = None;
    }
    let api = base.for_computer(&c.computer);
    if !app.off {
        *events = spawn_events(api.clone(), tx.clone());
    }
    api
}

/// The server `call` goes to: the board's (`board`), except a playbook's or context's save and
/// the contexts the project form asks for, which go to their own computer through this Mac's
/// server (`base`), even when the board moved to another computer meanwhile.
fn api_for(call: &Call, board: &Api, base: &Api) -> Api {
    match call {
        Call::SavePlaybook { computer, .. }
        | Call::SaveContext { computer, .. }
        | Call::Contexts { computer } => base.for_computer(computer),
        _ => board.clone(),
    }
}

/// The server a background job goes to: the board's, except a new project, which is made on
/// the computer the form chose, through this Mac's server (`base`).
fn job_api(job: &Job, board: &Api, base: &Api) -> Api {
    match job {
        Job::Project { computer, .. } => base.for_computer(computer),
        _ => board.clone(),
    }
}

/// Start a fetch of the overview from this Mac's server (`base`) when one is wanted
/// (`dirty`) and none is out; its result comes back as a [`Msg::Overview`]. A change seen
/// while one is out keeps `dirty`, so one more fetch follows it.
fn start_overview(
    base: &Api,
    tx: &mpsc::Sender<Msg>,
    fetch: &mut Option<JoinHandle<()>>,
    dirty: &mut bool,
) {
    if !*dirty || fetch.as_ref().is_some_and(|h| !h.is_finished()) {
        return;
    }
    *dirty = false;
    let (base, tx) = (base.clone(), tx.clone());
    *fetch = Some(tokio::spawn(async move {
        // A failure waits for the next change; the stream says one when it reconnects.
        if let Ok(v) = base.overview().await {
            let _ = tx.send(Msg::Overview(v)).await;
        }
    }));
}

/// Something the selected ticket's or project's screens need.
#[derive(Debug, Clone, PartialEq)]
pub enum Fetch {
    /// A project's playbook.
    Playbook(String),
    /// A ticket's plan.
    Plan(String),
    /// A ticket's saved runs.
    Runs(String),
}

/// A [`Fetch`] that came back, for the board of generation `gen`.
#[derive(Debug, Clone, PartialEq)]
pub struct Fetched {
    pub r#gen: u64,
    pub what: Fetch,
    pub result: Result<Value, ApiErr>,
}

/// What the selected ticket's screens need and the app does not have yet (each once per
/// reload, `tried`). The fetches run in tasks ([`start_fetches`]).
fn fetch_for(app: &mut App, tried: &mut Vec<String>, details: bool) -> Vec<Fetch> {
    let mut v = Vec::new();
    if let Some(p) = playbook_to_fetch(app, tried) {
        v.push(Fetch::Playbook(p));
    }
    let Some(id) = app.ticket.clone() else {
        return v;
    };
    if !app.plans.contains_key(&id) && !tried.contains(&format!("plan {id}")) {
        tried.push(format!("plan {id}"));
        v.push(Fetch::Plan(id.clone()));
    }
    if runs_to_fetch(app, tried, details) {
        v.push(Fetch::Runs(id));
    }
    v
}

/// Run each fetch in a task; each result comes back as a [`Msg::Fetched`].
fn start_fetches(api: &Api, r#gen: u64, what: Vec<Fetch>, tx: &mpsc::Sender<Msg>) {
    fn value<T: serde::Serialize>(r: Result<T, ApiErr>) -> Result<Value, ApiErr> {
        r.and_then(|v| {
            serde_json::to_value(v).map_err(|_| ApiErr {
                status: None,
                message: "the server's reply could not be read".into(),
            })
        })
    }
    for what in what {
        let (api, tx) = (api.clone(), tx.clone());
        tokio::spawn(async move {
            let result = match &what {
                Fetch::Playbook(p) => value(api.playbook(p).await),
                Fetch::Plan(id) => api.plan(id).await,
                Fetch::Runs(id) => value(api.runs(id).await),
            };
            let _ = tx
                .send(Msg::Fetched(Fetched {
                    r#gen,
                    what,
                    result,
                }))
                .await;
        });
    }
}

/// Put a fetch's result in the app, when it is for this board.
fn apply_fetched(app: &mut App, f: Fetched) {
    if f.r#gen != app.board_gen {
        return;
    }
    match (f.what, f.result) {
        (Fetch::Playbook(p), Ok(v)) => match serde_json::from_value(v) {
            Ok(view) => app.set_playbook(&p, view),
            Err(_) => {
                let m = "the server's reply could not be read".to_string();
                app.playbook_errors.insert(p, m);
            }
        },
        (Fetch::Playbook(p), Err(e)) => {
            app.playbook_errors.insert(p, e.to_string());
        }
        (Fetch::Plan(id), Ok(v)) => app.set_plan(&id, v),
        (Fetch::Runs(id), Ok(v)) => {
            if let Ok(r) = serde_json::from_value(v) {
                app.set_runs(&id, r);
            }
        }
        (Fetch::Plan(_) | Fetch::Runs(_), Err(_)) => {}
    }
}

/// The project whose playbook the details part shows and the app does not have yet; once
/// per reload (`tried`).
fn playbook_to_fetch(app: &App, tried: &mut Vec<String>) -> Option<String> {
    let p = app.project.clone().filter(|_| app.details_project)?;
    let key = format!("playbook {p}");
    if app.playbooks.contains_key(&p) || tried.contains(&key) {
        return None;
    }
    tried.push(key);
    Some(p)
}

/// Whether the selected ticket's saved runs are fetched now: when the details show it and
/// it has none cached, and again when its run ended. Once per reload otherwise (`tried`).
fn runs_to_fetch(app: &mut App, tried: &mut Vec<String>, details: bool) -> bool {
    let Some(id) = app.ticket.clone() else {
        return false;
    };
    let stale = app.runs_stale.contains(&id);
    if !details || !app.runs_wanted() || !(stale || !tried.contains(&format!("runs {id}"))) {
        return false;
    }
    tried.push(format!("runs {id}"));
    app.runs_stale.remove(&id);
    true
}

/// The limit of `serve --detach` (it waits at most 10 s for the server itself).
const START_LIMIT: Duration = Duration::from_secs(15);

/// Run `<millhouse> serve --detach` on `c`: `Ok("started")`, `Ok("already running")`, or the
/// reason (a text without control characters, whatever the computer printed).
pub async fn start_server(r: &Runner, c: &Computer) -> Result<String, String> {
    start_server_within(r, c, START_LIMIT).await
}

async fn start_server_within(r: &Runner, c: &Computer, limit: Duration) -> Result<String, String> {
    match r.run(&c.millhouse, &["serve", "--detach"], limit).await {
        Outcome::Ok { stdout } => parse_detached(&stdout),
        o => Err(clean(&outcome_text(&o, "millhouse server"))),
    }
}

/// The last line of `stdout` that is JSON, read as the reply of `serve --detach`.
fn parse_detached(stdout: &str) -> Result<String, String> {
    let v = stdout
        .lines()
        .rev()
        .find_map(|l| serde_json::from_str::<serde_json::Value>(l.trim()).ok())
        .filter(serde_json::Value::is_object)
        .ok_or_else(|| "the start reply is not what was expected".to_string())?;
    if v["started"].as_bool() == Some(true) {
        return Ok("started".into());
    }
    let reason = v["reason"].as_str().map(clean).unwrap_or_default();
    match reason.as_str() {
        "already running" => Ok(reason),
        "" => Err("the server did not start".into()),
        _ => Err(reason.chars().take(200).collect()),
    }
}

/// Start a slow action in the background; its result comes back as a [`Msg::Done`].
fn spawn_job(api: Api, job: Job, tx: mpsc::Sender<Msg>) {
    tokio::spawn(async move {
        let m = match job {
            Job::Project { .. }
            | Job::RefreshAgents { .. }
            | Job::StoreToken { .. }
            | Job::StoreClaudeToken { .. }
            | Job::CheckClaudeToken { .. }
            | Job::RemoveProject { .. } => run_api_job(&api, &job).await,
            Job::OpenLink { .. } | Job::OpenRepo { .. } => {
                tokio::task::spawn_blocking(move || run_open_job(&job))
                    .await
                    .unwrap_or_else(|_| Msg::Done {
                        kind: DoneKind::Tmux,
                        result: Err("the open task failed".into()),
                    })
            }
            _ => tokio::task::spawn_blocking(move || run_tmux_job(&RealTmux, &job))
                .await
                .unwrap_or_else(|_| Msg::Done {
                    kind: DoneKind::Tmux,
                    result: Err("the tmux task failed".into()),
                }),
        };
        let _ = tx.send(m).await;
    });
}

/// Fetch the next page of the saved step the reader shows, when one is wanted.
fn fetch_reader(api: &Api, ui: &mut Ui, tx: &mpsc::Sender<Msg>) {
    let Some(Overlay::Reader(r)) = &mut ui.overlay else {
        return;
    };
    let Some((ticket, started, file, after)) = r.wanted() else {
        return;
    };
    r.started();
    let (api, tx) = (api.clone(), tx.clone());
    tokio::spawn(async move {
        let result = api
            .saved_page(&ticket, &started, &file, after, PAGE)
            .await
            .map_err(|e| e.message)
            .and_then(|v| {
                let events = serde_json::from_value(v.get("events").cloned().unwrap_or_default())
                    .map_err(|_| "the saved step could not be read".to_string())?;
                let next = v.get("next").and_then(serde_json::Value::as_u64);
                Ok((events, next))
            });
        let _ = tx
            .send(Msg::ReaderPage {
                ticket,
                started,
                file,
                after,
                result,
            })
            .await;
    });
}

// ---- the loop

/// The first of SIGTERM, SIGHUP or SIGINT, as its number.
pub(crate) async fn signalled() -> i32 {
    use tokio::signal::unix::{SignalKind, signal};
    let (Ok(mut a), Ok(mut b), Ok(mut c)) = (
        signal(SignalKind::terminate()),
        signal(SignalKind::hangup()),
        signal(SignalKind::interrupt()),
    ) else {
        return std::future::pending().await;
    };
    tokio::select! {
        _ = a.recv() => libc::SIGTERM,
        _ = b.recv() => libc::SIGHUP,
        _ = c.recv() => libc::SIGINT,
    }
}

/// A message from a stream or a background action.
fn apply_msg(app: &mut App, ui: &mut Ui, m: Msg) {
    match m {
        Msg::Done { kind, result } => finish(app, ui, kind, result, Instant::now()),
        m @ Msg::McpStatus { .. } => apply_mcp(ui, m, Instant::now()),
        Msg::ReaderPage {
            ticket,
            started,
            file,
            after,
            result,
        } => {
            if let Some(Overlay::Reader(r)) = &mut ui.overlay {
                r.apply_page(&ticket, &started, &file, after, result);
            }
        }
        Msg::PanePaste { ticket, step } => paste_step(app, &ticket, step, Instant::now()),
        Msg::ComputerCheck { name, result } => {
            super::actions::computer_checked(app, ui, &name, result, Instant::now())
        }
        Msg::Called {
            r#gen,
            call,
            result,
        } => {
            ui.calls = ui.calls.saturating_sub(1);
            called(app, ui, call, result, r#gen, Instant::now())
        }
        Msg::Fetched(f) => apply_fetched(app, f),
        Msg::Overview(v) => {
            let new = app.note_overview(v, Instant::now());
            announce(&Osascript, app.focused, &new);
        }
        m => app.apply(m),
    }
}

/// Empty the queue when the connection or the board changes: what the old streams sent is
/// dropped, but the results of jobs (`Done`, `McpStatus`, `Called`, `Fetched`, `Overview`)
/// are applied, so no job is left "running". A board load is dropped; true when one for
/// this board was among them (the load in flight ended). An overview change is dropped
/// too: the caller fetches the overview again.
fn keep_results(rx: &mut mpsc::Receiver<Msg>, app: &mut App, ui: &mut Ui) -> bool {
    let mut load_ended = false;
    while let Ok(m) = rx.try_recv() {
        match m {
            Msg::Loaded(l) => load_ended |= l.r#gen == app.board_gen,
            Msg::Done { .. }
            | Msg::McpStatus { .. }
            | Msg::PanePaste { .. }
            | Msg::ComputerCheck { .. }
            | Msg::Called { .. }
            | Msg::Fetched(_)
            | Msg::Overview(_) => apply_msg(app, ui, m),
            _ => {}
        }
    }
    load_ended
}

/// At most one token refresh this often after a 401.
const REAUTH_EVERY: Duration = Duration::from_secs(10);

/// A terminal whose last frame is empty, so the next draw writes every cell (for a screen
/// something else drew over). Keeps the old one if the new one cannot read the size.
fn start_over<B: ratatui::backend::Backend>(terminal: &mut Terminal<B>, backend: B) {
    if let Ok(t) = Terminal::new(backend) {
        *terminal = t;
    }
}

/// `e` on a project: hand its playbook text (fetched by a [`Call::PlaybookText`], or a
/// refused save's text) to the owner's editor on a private temp copy with the terminal given
/// over, then ask for a [`Call::SavePlaybook`] of what came back (a refused save reopens the
/// editor from `called`). This owns the terminal, so it runs inline in the loop, not as a
/// job; it waits on the editor, never on a server. Every decision before and after the
/// suspend is in `exted` and the overlay, which have tests.
async fn run_edit_playbook(
    (computer, project, text): (String, String, String),
    context: bool,
    app: &mut App,
    ui: &mut Ui,
    keys: &mut Option<EventStream>,
    shift_enter: &mut bool,
    terminal: &mut Terminal<CrosstermBackend<io::Stdout>>,
) {
    use super::exted::{EditOutcome, edit_copy, editor_argv, program_on_path};
    let now = Instant::now;
    let Some(argv) = editor_argv(|k| std::env::var(k).ok(), program_on_path) else {
        return app.set_flash("no editor found: set $EDITOR", now());
    };
    // Stop reading stdin, give the terminal back, run the editor, take the terminal again.
    *keys = None;
    restore();
    let (p, t, a) = (project.clone(), text.clone(), argv.clone());
    let ran = tokio::task::spawn_blocking(move || {
        edit_copy(&p, &t, |path| {
            std::process::Command::new(&a[0])
                .args(&a[1..])
                .arg(path)
                .status()
        })
    })
    .await;
    ACTIVE.store(true, Ordering::SeqCst);
    let resumed = set_modes();
    // The editor drew over the screen: blank it and draw every cell again. Before the key
    // reader starts again, and without `Terminal::clear`, which asks the terminal for the
    // cursor position first and, when that read fails, keeps the old frame as the diff base
    // (most of the screen then stays blank).
    let _ = execute!(io::stdout(), Clear(ClearType::All));
    start_over(terminal, CrosstermBackend::new(io::stdout()));
    *keys = Some(EventStream::new());
    match resumed {
        Ok(shift) => {
            *shift_enter = shift;
            app.shift_enter = shift;
        }
        Err(e) => return app.set_flash(format!("the terminal did not come back: {e}"), now()),
    }
    let outcome = match ran {
        Ok(Ok(o)) => o,
        Ok(Err(e)) => {
            let m = format!("editor {} did not start: {e}", argv[0]);
            return app.set_flash(clean(&m), now());
        }
        Err(_) => return app.set_flash("the editor task failed", now()),
    };
    match outcome {
        EditOutcome::Unchanged if context => app.set_flash("context unchanged", now()),
        EditOutcome::Unchanged => app.set_flash("playbook unchanged", now()),
        EditOutcome::Failed(_) => {
            app.set_flash("editor exited with an error; nothing saved", now());
        }
        EditOutcome::Changed(text) => {
            let call = if context {
                Call::SaveContext {
                    computer,
                    name: project,
                    text,
                }
            } else {
                Call::SavePlaybook {
                    computer,
                    project,
                    text,
                }
            };
            ui.jobs.push(Job::Call {
                r#gen: app.board_gen,
                call,
            });
        }
    }
}

async fn event_loop(
    mut conn: Connection,
    mut computers: Vec<Computer>,
    home: std::path::PathBuf,
    start_computer: Option<String>,
    mut shift_enter: bool,
    terminal: &mut Terminal<CrosstermBackend<io::Stdout>>,
) -> io::Result<()> {
    // `base` reaches this Mac's server; `api` is the board's (through it, for another
    // computer). This Mac's board is shown until the first overview chooses one.
    let mut base = conn.api.clone();
    let mut api = base.clone();
    let (tx, mut rx) = mpsc::channel::<Msg>(1024);
    let mut events = spawn_events(api.clone(), tx.clone());
    // Whether `events` follows the board (not while its computer is off).
    let mut board_live = true;
    let mut overview_events = spawn_overview_events(base.clone(), tx.clone());
    let mut overview_fetch: Option<JoinHandle<()>> = None;
    let mut overview_dirty = false;
    let mut streams: Streams = BTreeMap::new();
    let mut app = App::new();
    app.start_computer = start_computer;
    app.computer_names = computers.iter().map(|c| c.name.clone()).collect();
    app.shift_enter = shift_enter;
    app.needs_reload = true;
    // A token refresh after a 401, built in the background.
    let mut reauth: Option<JoinHandle<Connection>> = None;
    let mut last_refresh: Option<Instant> = None;
    let mut layout = Layout::load(&home);
    let mut ui = Ui {
        home: Some(home.clone()),
        computers: computers.clone(),
        ..Ui::default()
    };
    let mut actor = Actor { api: api.clone() };
    // `None` only while an editor owns the terminal (see `run_edit_playbook`).
    let mut keys = Some(EventStream::new());
    let mut tick = tokio::time::interval(TICK);
    let mut debounce = Debounce::new(RELOAD_EVERY);
    let mut hits = HitMap::default();
    let mut tried: Vec<String> = Vec::new();
    let mut last_focus: Option<Part> = None;
    let mut last_flash: Option<String> = None;
    // At most one board load is out; its result comes back as `Msg::Loaded`.
    let mut reload_inflight = false;
    let mut loads: Vec<Loaded> = Vec::new();
    let stop = signalled();
    tokio::pin!(stop);
    // Its own channel: `keep_results` drops what other streams queued, never an answer here.
    let (vtx, mut vrx) = mpsc::unbounded_channel();
    let mut voice = Voice::new(&home, vtx);

    let result = loop {
        tokio::select! {
            ev = async { keys.as_mut().expect("set outside the editor").next().await } => match ev {
                Some(Ok(Event::Key(k))) => {
                    let now = Instant::now();
                    if !voice.key(k, &actor, &mut app, &mut layout, &mut ui, now).await {
                        actor.key(&mut app, &mut layout, &mut ui, k, now).await;
                    }
                }
                Some(Ok(Event::Paste(s))) => {
                    if !voice.taken() {
                        actor.paste(&mut app, &mut layout, &mut ui, &s, Instant::now()).await;
                    }
                }
                Some(Ok(Event::Mouse(m))) => {
                    if !voice.mouse(&m) {
                        actor.mouse(&mut app, &mut layout, &mut ui, m, &hits, Instant::now()).await;
                    }
                }
                Some(Ok(ev)) => note_focus(&mut app, &ev),
                Some(Err(e)) => break Err(e),
                None => break Ok(()),
            },
            m = rx.recv() => {
                if let Some(m) = m {
                    // Take what is already queued before drawing; loads are applied below.
                    let mut next = Some(m);
                    for i in 0..257 {
                        match next.take() {
                            Some(Msg::Loaded(l)) => loads.push(*l),
                            Some(Msg::ComputerChanged { .. }) => overview_dirty = true,
                            Some(m) => apply_msg(&mut app, &mut ui, m),
                            None => break,
                        }
                        // the last turn takes none: nobody would apply it
                        if i < 256 {
                            next = rx.try_recv().ok();
                        }
                    }
                }
            }
            built = async { reauth.as_mut().expect("guarded").await }, if reauth.is_some() => {
                reauth = None;
                if let Ok(c) = built {
                    // Every stream starts again with the new token.
                    stop_board(&events, &mut streams);
                    overview_events.abort();
                    conn = c;
                    base = conn.api.clone();
                    api = base.for_computer(&app.computer);
                    actor = Actor { api: api.clone() };
                    overview_events = spawn_overview_events(base.clone(), tx.clone());
                    board_live = false;
                    if keep_results(&mut rx, &mut app, &mut ui) {
                        reload_inflight = false;
                    }
                    overview_dirty = true;
                    app.needs_reload = true;
                    debounce = Debounce::new(RELOAD_EVERY);
                }
            }
            Some(ev) = vrx.recv() => {
                voice.event(ev, &actor, &mut app, &mut layout, &mut ui, Instant::now()).await;
            }
            _ = tick.tick() => app.tick = app.tick.wrapping_add(1),
            _ = &mut stop => break Ok(()),
        }
        if ui.quit {
            break Ok(());
        }
        if std::mem::take(&mut ui.reload_computers) {
            // Added or removed here: the list, the jump box and the MCP panel follow.
            match computers::load(&home) {
                Ok(mut v) => {
                    use_running_binary(&mut v, std::env::current_exe());
                    computers = v;
                    app.computer_names = computers.iter().map(|c| c.name.clone()).collect();
                    ui.computers = computers.clone();
                }
                Err(e) => app.set_flash(clean(&e), Instant::now()),
            }
        }
        // The board follows the selection: a new board, the same layout. What was asked of
        // the old board is not applied to this one.
        while let Some(c) = app.board_request.take() {
            api = switch_board(c, &base, &mut app, &mut ui, &mut events, &mut streams, &tx);
            actor = Actor { api: api.clone() };
            board_live = !app.off;
            reload_inflight = false;
            // what the old board's streams had queued is dropped
            keep_results(&mut rx, &mut app, &mut ui);
            overview_dirty = true;
            tried.clear();
            last_focus = None;
            last_flash = None;
            hits = HitMap::default();
            debounce = Debounce::new(RELOAD_EVERY);
        }
        // The board's computer went off (nothing of it is followed) or came back.
        if app.off && board_live {
            board_went_off(&mut ui, &events, &mut streams);
            board_live = false;
            reload_inflight = false;
            keep_results(&mut rx, &mut app, &mut ui);
            overview_dirty = true;
        } else if !app.off && !board_live {
            events = spawn_events(api.clone(), tx.clone());
            board_live = true;
        }
        start_overview(&base, &tx, &mut overview_fetch, &mut overview_dirty);
        mcp_tick(&mut ui, Instant::now());
        // a box closed by a call's answer or a click: a refused playbook save may wait on it
        ui.open_pending();
        voice
            .pump(&actor, &mut app, &mut layout, &mut ui, Instant::now())
            .await;
        for job in std::mem::take(&mut ui.jobs) {
            if let Job::Call { r#gen, call } = job {
                ui.calls += 1;
                let (api, tx) = (api_for(&call, &api, &base), tx.clone());
                tokio::spawn(async move {
                    let result = run_call(&api, &call).await;
                    let _ = tx
                        .send(Msg::Called {
                            r#gen,
                            call,
                            result,
                        })
                        .await;
                });
                continue;
            }
            let edit = match &job {
                Job::EditPlaybook {
                    computer,
                    project,
                    text,
                } => Some(((computer.clone(), project.clone(), text.clone()), false)),
                Job::EditContext {
                    computer,
                    name,
                    text,
                } => Some(((computer.clone(), name.clone(), text.clone()), true)),
                _ => None,
            };
            if let Some((target, context)) = edit {
                // the editor has the terminal: no microphone, and nobody to ask
                voice.stop_all(&mut app, &mut ui);
                run_edit_playbook(
                    target,
                    context,
                    &mut app,
                    &mut ui,
                    &mut keys,
                    &mut shift_enter,
                    terminal,
                )
                .await;
                // A ctrl-c meant for the editor (`code --wait`) was buffered by the old
                // future: drop it, so only a signal from now on quits.
                stop.set(signalled());
                continue;
            }
            if let Job::Mcp { computer, what } = &job {
                let c = computers.iter().find(|c| c.name == *computer).cloned();
                let board = (app.computer == *computer).then(|| api.clone());
                let (tx, what, computer) = (tx.clone(), *what, computer.clone());
                tokio::spawn(async move {
                    let m = match c {
                        Some(c) => {
                            run_job_with_calls(&c, what, &Limits::default(), board.as_ref()).await
                        }
                        None => Msg::Done {
                            kind: DoneKind::Mcp,
                            result: done_text(&computer, Err("no such computer".into())),
                        },
                    };
                    let _ = tx.send(m).await;
                });
                continue;
            }
            if matches!(job, Job::OpenWeb) {
                let tx = tx.clone();
                tokio::spawn(async move {
                    let result = open_web().await;
                    let _ = tx
                        .send(Msg::Done {
                            kind: DoneKind::Tmux,
                            result,
                        })
                        .await;
                });
                continue;
            }
            if let Job::StartServer { computer } = &job {
                // The board's computer, not whatever was selected since.
                let c = computers.iter().find(|c| c.name == *computer).cloned();
                let tx = tx.clone();
                tokio::spawn(async move {
                    let result = match c {
                        Some(c) => start_server(&Runner::for_computer(&c), &c).await,
                        None => Err("no such computer".into()),
                    };
                    let _ = tx
                        .send(Msg::Done {
                            kind: DoneKind::Server,
                            result,
                        })
                        .await;
                });
                continue;
            }
            if let Job::AddComputer { new, anyway } = &job {
                let (home, new, anyway, tx) = (home.clone(), new.clone(), *anyway, tx.clone());
                tokio::spawn(async move {
                    let name = new.name.trim().to_string();
                    let result = computers::check::check_and_add(&home, &new, anyway, "ssh")
                        .await
                        .map(|(_, check, saved)| (check, saved));
                    let _ = tx.send(Msg::ComputerCheck { name, result }).await;
                });
                continue;
            }
            if let Job::RemoveComputer { name } = &job {
                let (home, name, tx) = (home.clone(), name.clone(), tx.clone());
                tokio::spawn(async move {
                    let n = name.clone();
                    let result =
                        tokio::task::spawn_blocking(move || computers::file::remove(&home, &n))
                            .await
                            .unwrap_or_else(|_| Err("the removal failed".into()))
                            .map(|()| name);
                    let _ = tx
                        .send(Msg::Done {
                            kind: DoneKind::ComputerRemoved,
                            result,
                        })
                        .await;
                });
                continue;
            }
            if let Job::Copy { text } = &job {
                // between two frames: this loop is the only writer of the terminal
                let _ = crate::tui::copy::write_osc52(terminal.backend_mut(), text);
                if crate::tui::copy::uses_pbcopy() {
                    let text = text.clone();
                    tokio::task::spawn_blocking(move || crate::tui::copy::pbcopy(&text));
                }
                continue;
            }
            if let Job::PanePaste { ticket } = job {
                let (api, tx) = (api.clone(), tx.clone());
                tokio::spawn(async move {
                    run_pane_paste(&api, &MacClipboard, &ticket, &tx).await;
                });
                continue;
            }
            // a new project is made on the computer the form chose
            spawn_job(job_api(&job, &api, &base), job, tx.clone());
        }
        let now = Instant::now();
        let mut reloaded = false;
        for l in std::mem::take(&mut loads) {
            // a load for an older board: the one in flight (if any) is this board's
            if l.r#gen != app.board_gen {
                continue;
            }
            reload_inflight = false;
            let (ok, unauthorized) = apply_loaded(&mut app, l, &mut last_flash, &Osascript);
            if unauthorized
                && reauth.is_none()
                && last_refresh.is_none_or(|t| now.duration_since(t) >= REAUTH_EVERY)
            {
                last_refresh = Some(now);
                let c = conn.clone();
                reauth = Some(tokio::spawn(async move { reconnect_after_401(&c).await }));
            }
            if ok {
                tried.clear();
                app.drop_fetched();
                initial_selection(&mut app);
                after_reload(&mut app);
            } else {
                debounce.hold(now, RETRY_AFTER);
            }
            reloaded = true;
        }
        if app.needs_reload && !app.off && !reload_inflight && debounce.take(now) {
            app.needs_reload = false;
            start_reload(&api, app.board_gen, &tx, &mut reload_inflight);
        }
        sync_streams(&api, &app, &tx, &mut streams, reloaded);
        app.note_run_ends();
        // the reader looks again at where its step's transcript is (and waits for its save)
        let reading = if let Some(Overlay::Reader(r)) = &mut ui.overlay {
            r.refresh(&mut app);
            true
        } else {
            false
        };
        // the runs are asked for again while an ended step's save is on its way
        app.retry_saves(Instant::now());
        if last_focus != Some(layout.focus) {
            last_focus = Some(layout.focus);
            app.focus_changed(layout.focus);
        }
        let details = reading
            || layout.visible(Part::Details) && layout.zoom.is_none_or(|z| z == Part::Details);
        if !app.off {
            let wanted = fetch_for(&mut app, &mut tried, details);
            start_fetches(&api, app.board_gen, wanted, &tx);
        }
        // a box that opens by itself would be in the way of the spoken steps
        if !voice.holds_boxes() {
            auto_open_token(&app, &mut ui);
            auto_open_image(&app, &mut ui);
            auto_open_claude_token(&app, &mut ui);
        }
        fetch_reader(&api, &mut ui, &tx);
        if let Err(e) = terminal.size() {
            break Err(e);
        }
        app.toasts.tick(Instant::now());
        let drawn = terminal.draw(|f| {
            match &ui.overlay {
                // The panel takes over the screen: no board below it, and the mouse reaches it.
                Some(o @ (Overlay::Mcp(_) | Overlay::Reader(_))) => {
                    hits = overlay::draw(f, &app, o)
                }
                Some(o) => {
                    hits = view::draw(f, &app, &layout);
                    overlay::draw(f, &app, o);
                }
                None => hits = view::draw(f, &app, &layout),
            }
            view::voice::draw(f, &voice, &app, Instant::now());
        });
        if let Err(e) = drawn {
            break Err(e);
        }
        for (id, conn_id, size, start) in sync_panes(&mut app, Instant::now()) {
            let input =
                pane::connect_with(api.clone(), id.clone(), conn_id, size, start, tx.clone());
            if let Some(p) = app.panes.get_mut(&id) {
                p.set_input(input);
            }
        }
    };
    voice.stop_all(&mut app, &mut ui);
    stop_board(&events, &mut streams);
    overview_events.abort();
    if let Some(h) = overview_fetch {
        h.abort();
    }
    if let Some(h) = reauth {
        h.abort();
    }
    result
}

/// This Mac runs the binary that is running now, not whatever `millhouse` is on PATH (that
/// may be missing or a stale copy). It is spawned directly, no shell, so any path is fine.
fn use_running_binary(computers: &mut [Computer], exe: io::Result<PathBuf>) {
    let exe = exe.and_then(|p| p.canonicalize());
    if let (Some(mac), Ok(p)) = (computers.first_mut(), exe)
        && mac.ssh.is_none()
    {
        mac.millhouse = p.to_string_lossy().into_owned();
    }
}

/// `millhouse tui [--computer NAME]`.
pub async fn run(computer: Option<String>) -> io::Result<ExitCode> {
    if !io::stdout().is_terminal() || !io::stdin().is_terminal() {
        eprintln!("millhouse tui needs a terminal");
        return Ok(ExitCode::FAILURE);
    }
    let home: PathBuf = crate::config::default_home()?;
    let mut computers = match computers::load(&home) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("millhouse tui: {e}");
            return Ok(ExitCode::FAILURE);
        }
    };
    use_running_binary(&mut computers, std::env::current_exe());
    if let Some(want) = &computer
        && !computers.iter().any(|c| c.name == *want)
    {
        let known: Vec<&str> = computers.iter().map(|c| c.name.as_str()).collect();
        eprintln!(
            "millhouse tui: no computer named {want}; known: {}",
            known.join(", ")
        );
        return Ok(ExitCode::FAILURE);
    }
    // Every board is reached through this Mac's server; `--computer` only says which
    // computer's first project is selected at start.
    let conn = match connect(&home) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("millhouse tui: {}", clean(&e));
            return Ok(ExitCode::FAILURE);
        }
    };
    let (_guard, shift_enter) = enter()?;
    let mut terminal = Terminal::new(CrosstermBackend::new(io::stdout()))?;
    event_loop(conn, computers, home, computer, shift_enter, &mut terminal).await?;
    Ok(ExitCode::SUCCESS)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::computers::this_computer;

    #[test]
    fn after_the_editor_the_whole_frame_is_drawn_again() {
        use ratatui::backend::TestBackend;
        use ratatui::widgets::Paragraph;
        let frame = |f: &mut ratatui::Frame| f.render_widget(Paragraph::new("hello"), f.area());
        let mut t = Terminal::new(TestBackend::new(8, 1)).unwrap();
        t.draw(frame).unwrap();
        // the editor left a blank screen; the same frame must be written again in full
        start_over(&mut t, TestBackend::new(8, 1));
        t.draw(frame).unwrap();
        t.backend().assert_buffer_lines(["hello   "]);
    }

    #[test]
    fn fetch_for_keeps_the_tried_rules() {
        // the selected project's playbook is asked for once
        let mut app = App::new();
        app.project = Some("x".into());
        let mut tried = vec![];
        assert_eq!(
            fetch_for(&mut app, &mut tried, true),
            [],
            "details show tickets"
        );
        app.details_project = true;
        let playbook = Fetch::Playbook("x".into());
        assert_eq!(fetch_for(&mut app, &mut tried, true), [playbook]);
        assert_eq!(fetch_for(&mut app, &mut tried, true), [], "only once");
        tried.clear();
        app.set_playbook("x", view(true));
        assert_eq!(fetch_for(&mut app, &mut tried, true), [], "cached");

        // runs are asked for once when the details show the ticket, again after its run ends
        let mut app = App::new();
        let mut t = ticket("T-1", Status::Working, 0);
        t.id = "T-1".into();
        app.set_tickets(vec![t.clone()]);
        app.ticket = Some("T-1".into());
        app.set_runner(
            serde_json::json!({"tickets": [{"id": "T-1", "step": "a", "index": 1, "total": 2}]}),
        );
        let mut tried = vec![];
        let runs = |v: Vec<Fetch>| v.contains(&Fetch::Runs("T-1".into()));
        let first = fetch_for(&mut app, &mut tried, false);
        assert_eq!(first, [Fetch::Plan("T-1".into())], "details not shown");
        app.note_run_ends();
        assert!(runs(fetch_for(&mut app, &mut tried, true)), "shown: asked");
        assert!(
            !runs(fetch_for(&mut app, &mut tried, true)),
            "not on the next frame"
        );
        app.set_runs("T-1", vec![]);
        assert!(!runs(fetch_for(&mut app, &mut tried, true)));
        // the run ends
        t.status = Status::InReview;
        app.set_tickets(vec![t]);
        app.set_runner(serde_json::json!({"tickets": []}));
        app.note_run_ends();
        assert!(runs(fetch_for(&mut app, &mut tried, true)), "asked again");
        assert!(
            !runs(fetch_for(&mut app, &mut tried, true)),
            "and only once"
        );
        // the plan was asked for once only
        assert_eq!(tried.iter().filter(|k| *k == "plan T-1").count(), 1);
    }

    #[test]
    fn a_fetch_for_an_old_board_is_dropped() {
        let mut app = App::new();
        app.board_gen = 1;
        let plan = |r#gen| Fetched {
            r#gen,
            what: Fetch::Plan("T-1".into()),
            result: Ok(serde_json::json!({"steps": []})),
        };
        apply_fetched(&mut app, plan(0));
        assert!(app.plans.is_empty());
        apply_fetched(&mut app, plan(1));
        assert!(app.plans.contains_key("T-1"));
    }

    fn loaded(r#gen: u64) -> Loaded {
        Loaded {
            r#gen,
            tickets: Ok(vec![]),
            projects: Ok(vec![]),
            runner: Ok(serde_json::json!({})),
            cost: Ok(serde_json::json!({})),
            usage: Ok(serde_json::json!({})),
        }
    }

    struct Quiet;
    impl Notifier for Quiet {
        fn post(&self, _: &str, _: &str) {}
    }

    #[test]
    fn apply_loaded_drops_an_old_generation() {
        let mut app = App::new();
        app.board_gen = 2;
        let l = Loaded {
            tickets: Ok(vec![ticket("T-1", Status::Backlog, 0)]),
            ..loaded(1)
        };
        let mut last = None;
        assert_eq!(apply_loaded(&mut app, l, &mut last, &Quiet), (false, false));
        assert!(app.tickets.is_empty() && !app.loaded_once);
        let l = Loaded {
            tickets: Ok(vec![ticket("T-1", Status::Backlog, 0)]),
            ..loaded(2)
        };
        assert_eq!(apply_loaded(&mut app, l, &mut last, &Quiet), (true, false));
        assert_eq!(app.tickets.len(), 1);
    }

    #[test]
    fn apply_loaded_keeps_todays_verdicts() {
        let mut app = App::new();
        let mut last = None;
        // one HTTP error: still reachable, the board loaded, the message flashed once
        let l = || Loaded {
            projects: Err(err(Some(500))),
            ..loaded(0)
        };
        assert_eq!(
            apply_loaded(&mut app, l(), &mut last, &Quiet),
            (false, false)
        );
        assert!(app.reachable && app.loaded_once && !app.needs_reload);
        assert_eq!(app.flash.as_ref().map(|f| f.0.as_str()), Some("m"));
        app.flash = None;
        apply_loaded(&mut app, l(), &mut last, &Quiet);
        assert!(app.flash.is_none(), "the same message is not flashed again");
        // a transport error: unreachable, and another load is wanted
        let l = Loaded {
            runner: Err(err(None)),
            ..loaded(0)
        };
        apply_loaded(&mut app, l, &mut last, &Quiet);
        assert!(!app.reachable && app.needs_reload);
        // a 401 says so
        let l = Loaded {
            tickets: Err(err(Some(401))),
            ..loaded(0)
        };
        assert_eq!(apply_loaded(&mut app, l, &mut last, &Quiet), (false, true));
        // a change seen while the load was out keeps its ask
        app.needs_reload = true;
        apply_loaded(&mut app, loaded(0), &mut last, &Quiet);
        assert!(app.reachable && app.needs_reload);
    }

    /// A server that accepts connections and never answers; its port.
    async fn hung_server() -> u16 {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        tokio::spawn(async move {
            let mut held = vec![];
            while let Ok((s, _)) = l.accept().await {
                held.push(s);
            }
        });
        port
    }

    fn mini_choice() -> BoardChoice {
        BoardChoice {
            computer: "mini".into(),
            project: Some("api".into()),
            ticket: None,
        }
    }

    #[tokio::test]
    async fn switch_board_points_the_api_at_the_relay() {
        let base = Api::new(hung_server().await, "t".into());
        let (tx, _rx) = mpsc::channel::<Msg>(16);
        let mut app = App::new();
        let mut ui = Ui {
            overlay: Some(Overlay::Keys),
            ..Ui::default()
        };
        let mut events = spawn_events(base.clone(), tx.clone());
        let old = events.abort_handle();
        let mut streams: Streams = BTreeMap::new();
        let live = tokio::spawn(std::future::pending::<()>());
        let live_abort = live.abort_handle();
        streams.insert("p/T-1".into(), (Status::Working, live));
        let api = switch_board(
            mini_choice(),
            &base,
            &mut app,
            &mut ui,
            &mut events,
            &mut streams,
            &tx,
        );
        assert_eq!(api.computer(), Some("mini"));
        assert_eq!(app.computer, "mini");
        assert_eq!(app.project.as_deref(), Some("api"));
        assert!(ui.overlay.is_none() && streams.is_empty());
        let gone = tokio::time::timeout(Duration::from_secs(5), async {
            while !(old.is_finished() && live_abort.is_finished()) {
                tokio::task::yield_now().await;
            }
        })
        .await;
        assert!(gone.is_ok(), "the old board's streams were stopped");
        assert!(!events.is_finished(), "mini's events follow");
        events.abort();
    }

    #[test]
    fn a_playbook_save_goes_to_its_own_computer() {
        let base = Api::new(1, "t".into());
        let board = base.for_computer(this_computer());
        let save = |computer: &str| Call::SavePlaybook {
            computer: computer.into(),
            project: "x".into(),
            text: "t".into(),
        };
        assert_eq!(
            api_for(&save("mini"), &board, &base).computer(),
            Some("mini")
        );
        assert_eq!(
            api_for(&save(this_computer()), &board, &base).computer(),
            None
        );
        let other = Call::PlaybookText {
            project: "x".into(),
        };
        let on_mini = base.for_computer("mini");
        assert_eq!(api_for(&other, &on_mini, &base).computer(), Some("mini"));
    }

    #[test]
    fn a_new_project_is_made_on_the_chosen_computer() {
        let base = Api::new(1, "t".into());
        let on_mini = base.for_computer("mini");
        let make = |computer: &str| Job::Project {
            existing: false,
            body: serde_json::json!({}),
            name: "app".into(),
            context: None,
            computer: computer.into(),
        };
        // the board shows mini; the form chose this Mac, and the other way round
        assert_eq!(
            job_api(&make(this_computer()), &on_mini, &base).computer(),
            None
        );
        let board = base.for_computer(this_computer());
        assert_eq!(
            job_api(&make("mini"), &board, &base).computer(),
            Some("mini")
        );
        let other = Job::RemoveProject {
            project: "x".into(),
            code: "c".into(),
        };
        assert_eq!(job_api(&other, &on_mini, &base).computer(), Some("mini"));
    }

    #[test]
    fn a_context_save_goes_to_its_own_computer() {
        let base = Api::new(1, "t".into());
        let board = base.for_computer(this_computer());
        let save = Call::SaveContext {
            computer: "mini".into(),
            name: "work".into(),
            text: "t".into(),
        };
        assert_eq!(api_for(&save, &board, &base).computer(), Some("mini"));
        let read = Call::ContextText {
            name: "work".into(),
        };
        let on_mini = base.for_computer("mini");
        assert_eq!(api_for(&read, &on_mini, &base).computer(), Some("mini"));
    }

    #[tokio::test]
    async fn a_switch_keeps_a_refused_playbook_open() {
        let base = Api::new(hung_server().await, "t".into());
        let (tx, _rx) = mpsc::channel::<Msg>(16);
        let mut app = App::new();
        let mut ui = Ui {
            overlay: Some(Overlay::PlaybookError {
                computer: this_computer().into(),
                project: "x".into(),
                text: "T2".into(),
                error: "line 3: bad".into(),
                confirm_discard: false,
            }),
            ..Ui::default()
        };
        let mut events = spawn_events(base.clone(), tx.clone());
        let mut streams: Streams = BTreeMap::new();
        switch_board(
            mini_choice(),
            &base,
            &mut app,
            &mut ui,
            &mut events,
            &mut streams,
            &tx,
        );
        events.abort();
        assert!(
            matches!(&ui.overlay, Some(Overlay::PlaybookError { text, .. }) if text == "T2"),
            "the edited playbook is kept"
        );
    }

    #[tokio::test]
    async fn one_overview_fetch_is_out_and_a_change_meanwhile_asks_for_one_more() {
        let base = Api::new(hung_server().await, "t".into());
        let (tx, _rx) = mpsc::channel::<Msg>(4);
        let (mut fetch, mut dirty) = (None, false);
        start_overview(&base, &tx, &mut fetch, &mut dirty);
        assert!(fetch.is_none(), "nothing changed");
        dirty = true;
        start_overview(&base, &tx, &mut fetch, &mut dirty);
        assert!(!dirty && fetch.is_some());
        let first = fetch.as_ref().unwrap().abort_handle();
        // a change while it is out: kept for later
        dirty = true;
        start_overview(&base, &tx, &mut fetch, &mut dirty);
        assert!(dirty);
        first.abort();
        let ended = tokio::time::timeout(Duration::from_secs(5), async {
            while !first.is_finished() {
                tokio::task::yield_now().await;
            }
        })
        .await;
        assert!(ended.is_ok());
        start_overview(&base, &tx, &mut fetch, &mut dirty);
        assert!(!dirty, "the one more fetch started");
        fetch.unwrap().abort();
    }

    #[tokio::test]
    async fn going_off_closes_the_reader_and_stops_the_board() {
        let a = crate::tui::reader::tests::app();
        let mut ui = Ui {
            overlay: Some(Overlay::Reader(Box::new(crate::tui::reader::tests::saved(
                &a,
            )))),
            ..Ui::default()
        };
        let events = tokio::spawn(std::future::pending::<()>());
        let mut streams: Streams = BTreeMap::new();
        let live = tokio::spawn(std::future::pending::<()>());
        let live_abort = live.abort_handle();
        streams.insert("p/T-1".into(), (Status::Working, live));
        board_went_off(&mut ui, &events, &mut streams);
        assert!(
            ui.overlay.is_none(),
            "the off computer's transcript is not shown"
        );
        assert!(streams.is_empty());
        let gone = tokio::time::timeout(Duration::from_secs(5), async {
            while !(events.is_finished() && live_abort.is_finished()) {
                tokio::task::yield_now().await;
            }
        })
        .await;
        assert!(gone.is_ok(), "the board's streams were stopped");
        // another overlay (not the board's data) stays
        let mut ui = Ui {
            overlay: Some(Overlay::Keys),
            ..Ui::default()
        };
        board_went_off(&mut ui, &events, &mut streams);
        assert!(matches!(ui.overlay, Some(Overlay::Keys)));
    }

    #[tokio::test]
    async fn a_late_reload_of_an_old_board_is_dropped() {
        let base = Api::new(hung_server().await, "t".into());
        let (tx, _rx) = mpsc::channel::<Msg>(16);
        let mut app = App::new();
        let mut ui = Ui::default();
        let mut events = tokio::spawn(async {});
        let mut streams: Streams = BTreeMap::new();
        let before = app.board_gen;
        switch_board(
            mini_choice(),
            &base,
            &mut app,
            &mut ui,
            &mut events,
            &mut streams,
            &tx,
        );
        events.abort();
        let l = Loaded {
            tickets: Ok(vec![ticket("T-1", Status::Backlog, 0)]),
            ..loaded(before)
        };
        let mut last = None;
        apply_loaded(&mut app, l, &mut last, &Quiet);
        assert!(app.tickets.is_empty() && !app.loaded_once);
    }

    #[tokio::test]
    async fn reload_runs_in_a_task() {
        let api = Api::new(hung_server().await, "t".into());
        let (tx, mut rx) = mpsc::channel::<Msg>(4);
        let mut inflight = false;
        let started = tokio::time::timeout(Duration::from_secs(1), async {
            start_reload(&api, 0, &tx, &mut inflight)
        })
        .await;
        assert!(started.is_ok(), "the reload waited on the server");
        assert!(inflight);
        // the load is out in its task: while the server hangs, no result comes back
        let none = tokio::time::timeout(Duration::from_millis(300), rx.recv()).await;
        assert!(none.is_err(), "a result came back from a hung server");
        assert!(inflight);
    }

    fn view(exists: bool) -> crate::playbooks::PlaybookView {
        crate::playbooks::PlaybookView {
            exists,
            text: String::new(),
            steps: None,
            error: None,
        }
    }

    #[test]
    fn a_start_on_the_projects_part_shows_the_project() {
        let mut app = App::new();
        let mut last: Option<Part> = None;
        let layout = Layout {
            focus: Part::Left,
            ..Layout::default()
        };
        if last != Some(layout.focus) {
            last = Some(layout.focus);
            app.focus_changed(layout.focus);
        }
        assert!(app.details_project && last == Some(Part::Left));
    }

    #[test]
    fn reload_drops_cached_playbooks() {
        let mut app = App::new();
        app.set_playbook("x", view(true));
        app.playbook_errors.insert("x".into(), "e".into());
        app.drop_fetched();
        assert!(app.playbooks.is_empty() && app.playbook_errors.is_empty());
    }

    fn ticket(id: &str, status: Status, age_secs: i64) -> Ticket {
        let dir = tempfile::tempdir().unwrap();
        let store = crate::store::Store::open(
            dir.path().join("t"),
            dir.path().join("ticket-numbers.toml"),
            1 << 20,
        )
        .unwrap();
        let mut t = store
            .create(
                crate::store::NewTicket {
                    title: "x".into(),
                    project: "p".into(),
                    tags: vec![],
                    description: String::new(),
                    priority: None,
                },
                "test",
            )
            .unwrap();
        t.id = id.into();
        t.status = status;
        t.created_at = time::OffsetDateTime::UNIX_EPOCH + time::Duration::seconds(age_secs);
        t
    }

    #[test]
    fn an_ended_stream_is_reopened_only_when_its_status_changed_or_it_runs() {
        let mut app = App::new();
        app.set_tickets(vec![ticket("R-1", Status::InReview, 0)]);
        app.set_runner(serde_json::json!({"tickets": []}));
        let id = app.tickets[0].id.clone();
        assert!(
            !reopen_stream(&app, &id, Status::InReview),
            "same status, no run: not reopened"
        );
        assert!(reopen_stream(&app, &id, Status::Working), "status changed");
        app.set_runner(serde_json::json!({"tickets": [{"id": id, "step": "a"}]}));
        assert!(
            reopen_stream(&app, &id, Status::InReview),
            "its run goes on"
        );
    }

    #[test]
    fn streams_follow_every_active_ticket() {
        let mut v = vec![
            ticket("T-b", Status::Backlog, 0),
            ticket("T-q", Status::Queued, 0),
            ticket("T-d", Status::Done, 0),
        ];
        for i in 0..10 {
            v.push(ticket(&format!("T-w{i}"), Status::Working, 10 + i));
        }
        for i in 0..3 {
            v.push(ticket(&format!("T-n{i}"), Status::NeedsYou, 30 + i));
        }
        for i in 0..2 {
            v.push(ticket(&format!("T-r{i}"), Status::InReview, 40 + i));
        }
        let w = want_streams(&v);
        assert_eq!(w.len(), 15);
        assert_eq!(w[0], "T-w0");
        assert!(!w.contains(&"T-b".to_string()));
        assert!(!w.contains(&"T-q".to_string()));
        assert!(!w.contains(&"T-d".to_string()));
    }

    #[test]
    fn reloads_pass_at_most_four_a_second() {
        let t0 = Instant::now();
        let mut d = Debounce::new(RELOAD_EVERY);
        assert!(d.take(t0));
        assert!(!d.take(t0 + Duration::from_millis(100)));
        assert!(!d.take(t0 + Duration::from_millis(249)));
        assert!(d.take(t0 + Duration::from_millis(250)));
        d.hold(t0, Duration::from_secs(1));
        assert!(!d.take(t0 + Duration::from_millis(900)));
        assert!(d.take(t0 + Duration::from_secs(1)));
    }

    fn err(status: Option<u16>) -> ApiErr {
        ApiErr {
            status,
            message: "m".into(),
        }
    }

    #[test]
    fn one_http_error_keeps_the_server_reachable() {
        let v = judge(true, &[err(Some(500))]);
        assert!(!v.unreachable && v.loaded);
        assert_eq!(v.flash.as_deref(), Some("m"));
        // The tickets themselves refused: not loaded, still reachable.
        let v = judge(false, &[err(Some(500))]);
        assert!(!v.unreachable && !v.loaded);
    }

    #[test]
    fn a_transport_error_is_unreachable() {
        let v = judge(false, &[err(None)]);
        assert!(v.unreachable && !v.loaded);
        assert!(judge(true, &[err(Some(500)), err(None)]).unreachable);
        assert_eq!(
            judge(true, &[]),
            Verdict {
                unreachable: false,
                loaded: true,
                flash: None
            }
        );
    }

    #[test]
    fn the_enhancement_is_pushed_only_where_the_terminal_reports_it() {
        let mut out = Vec::new();
        assert!(push_enhancement(&mut out, || Ok(true)));
        assert_eq!(out, b"\x1b[>1u");
        for probe in [Ok(false), Err(io::Error::other("no answer"))] {
            let mut out = Vec::new();
            assert!(!push_enhancement(&mut out, || probe));
            assert!(out.is_empty());
        }
    }

    #[test]
    fn modify_other_keys_is_written_only_in_tmux_without_enhancement() {
        let m = modify_other_keys;
        assert!(m(false, true, Some("on"), Some("csi-u")));
        assert!(m(false, true, Some("always"), Some("csi-u\n")));
        assert!(!m(false, true, Some("on"), Some("xterm")));
        assert!(!m(false, true, Some("off"), Some("csi-u")));
        assert!(!m(false, true, None, None));
        assert!(!m(false, true, Some("on"), None));
        assert!(!m(false, true, None, Some("csi-u")));
        assert!(!m(true, true, Some("on"), Some("csi-u")));
        assert!(!m(false, false, Some("on"), Some("csi-u")));
    }

    #[test]
    fn restore_resets_modify_other_keys() {
        let mut out = Vec::new();
        restore_modes(&mut out, false, true);
        assert!(out.starts_with(b"\x1b[>4m"), "{out:?}");
        let mut out = Vec::new();
        restore_modes(&mut out, false, false);
        assert!(!out.windows(5).any(|w| w == b"\x1b[>4m"));
    }

    #[tokio::test]
    async fn after_a_401_the_token_is_read_again() {
        use std::sync::atomic::AtomicUsize;
        let calls = Arc::new(AtomicUsize::new(0));
        let c2 = calls.clone();
        let source: TokenSource = Arc::new(move || {
            let n = c2.fetch_add(1, Ordering::SeqCst);
            Box::pin(async move { Ok(format!("token-{n}")) })
        });
        let c = Connection::new(4000, "old".into(), source);
        let c = reconnect_after_401(&c).await;
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(c.port, 4000);
        // a source that fails keeps the connection as it was
        let failing: TokenSource = Arc::new(|| Box::pin(async { Err("down".to_string()) }));
        let c = Connection::new(1, "t".into(), failing);
        assert_eq!(reconnect_after_401(&c).await.port, 1);
    }

    fn fake_millhouse(dir: &Path, body: &str) -> Computer {
        use std::os::unix::fs::PermissionsExt;
        let p = dir.join("millhouse");
        std::fs::write(&p, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        Computer {
            millhouse: p.to_string_lossy().into_owned(),
            ..Computer::this_mac()
        }
    }

    #[tokio::test]
    async fn this_mac_runs_the_running_binary_even_with_odd_characters_in_its_path() {
        let d = tempfile::tempdir().unwrap();
        let odd = d.path().join("it's a dir");
        std::fs::create_dir(&odd).unwrap();
        let c = fake_millhouse(&odd, r#"echo '{"started":true}'"#);
        let mut v = vec![Computer::this_mac()];
        assert_eq!(v[0].millhouse, "millhouse");
        use_running_binary(&mut v, Ok(PathBuf::from(&c.millhouse)));
        assert_eq!(
            v[0].millhouse,
            std::fs::canonicalize(&c.millhouse)
                .unwrap()
                .to_string_lossy()
        );
        assert_eq!(
            start_server(&Runner::for_computer(&v[0]), &v[0]).await,
            Ok("started".into())
        );
        // no usable path keeps the PATH lookup; a remote entry is never touched
        let mut v = vec![Computer::this_mac()];
        use_running_binary(&mut v, Err(io::Error::other("x")));
        assert_eq!(v[0].millhouse, "millhouse");
    }

    #[tokio::test]
    async fn a_reconnect_keeps_job_results_and_drops_stream_messages() {
        let (tx, mut rx) = mpsc::channel::<Msg>(16);
        let mut app = App::new();
        let mut ui = Ui::default();
        app.starting = true;
        ui.mcp_running.insert("mini".into());
        tx.send(Msg::Changed).await.unwrap();
        tx.send(Msg::Done {
            kind: DoneKind::Mcp,
            result: Ok("mini\nregistered".into()),
        })
        .await
        .unwrap();
        tx.send(Msg::StreamDown {
            what: "events".into(),
        })
        .await
        .unwrap();
        tx.send(Msg::Done {
            kind: DoneKind::Server,
            result: Ok("started".into()),
        })
        .await
        .unwrap();
        keep_results(&mut rx, &mut app, &mut ui);
        assert!(ui.mcp_running.is_empty());
        assert!(!app.starting);
        assert!(rx.try_recv().is_err());
    }

    #[tokio::test]
    async fn start_server_parses_started_already_running_and_failure() {
        let d = tempfile::tempdir().unwrap();
        let go = |body: &'static str| {
            let c = fake_millhouse(d.path(), body);
            async move { start_server(&Runner::for_computer(&c), &c).await }
        };
        assert_eq!(
            go(r#"[ "$1 $2" = "serve --detach" ] && echo '{"started":true,"pid":9,"port":7878}'"#)
                .await,
            Ok("started".into())
        );
        assert_eq!(
            go(r#"echo '{"started":false,"reason":"already running","port":7878}'"#).await,
            Ok("already running".into())
        );
        assert_eq!(
            go(r#"echo '{"started":false,"reason":"port 7878 is in use"}'"#).await,
            Err("port 7878 is in use".into())
        );
        // a reason from a remote never carries terminal escapes
        assert_eq!(
            go(r#"printf '{"started":false,"reason":"bad\\u001b[31m x"}\n'"#).await,
            Err("bad[31m x".into())
        );
        assert!(go("echo not json").await.is_err());
        // a failed `serve --detach` exits 1 with the JSON on stdout and the reason on stderr
        assert_eq!(
            go(r#"echo '{"started":false,"reason":"port 7878 is in use"}'; echo 'port 7878 is in use' >&2; exit 1"#)
                .await,
            Err("port 7878 is in use".into())
        );
        let gone = Computer {
            millhouse: "/nonexistent/millhouse".into(),
            ..Computer::this_mac()
        };
        assert_eq!(
            start_server(&Runner::for_computer(&gone), &gone).await,
            Err("no millhouse server".into())
        );
    }

    #[tokio::test]
    async fn start_server_on_a_hung_host_gives_up_at_15s_limit() {
        assert_eq!(START_LIMIT, Duration::from_secs(15));
        let d = tempfile::tempdir().unwrap();
        let c = fake_millhouse(d.path(), "sleep 30");
        let t = Instant::now();
        let r =
            start_server_within(&Runner::for_computer(&c), &c, Duration::from_millis(400)).await;
        assert_eq!(r, Err("no answer in time".into()));
        assert!(t.elapsed() < Duration::from_secs(5));
    }
}
