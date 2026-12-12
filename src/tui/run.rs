//! `millhouse tui`: the terminal set-up, the event loop and the streams behind it.
//!
//! The terminal is put back on a normal exit, on an error, on a panic and on SIGTERM /
//! SIGHUP / SIGINT. The pure choices (which tickets get a live stream, how often the board
//! reloads) are separate functions with tests.

use super::actions::{
    Actor, Job, Overlay, RealTmux, Ui, after_reload, apply_mcp, auto_open_token, clean, finish,
    initial_selection, mcp_tick, paste_step, run_api_job, run_open_job, run_pane_paste,
    run_tmux_job, sync_panes,
};
use super::client::{
    Api, ApiErr, DoneKind, Msg, server_port, server_token, spawn_events, spawn_live,
};
use super::clipboard::MacClipboard;
use super::layout::{Layout, Part};
use super::mcp_panel::{Limits, done_text, run_job_with_calls};
use super::notify::{Notifier, Osascript, announce};
use super::pane;
use super::reader::PAGE;
use super::state::App;
use super::view::{self, HitMap, overlay};
use crate::computers::tunnel::Tunnel;
use crate::computers::{self, Computer, Outcome, Runner, fetch_token, outcome_text};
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
            // `exit` runs no destructors, so the ssh tunnels are stopped here.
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

/// Gives the server token again (read from the file, or fetched over ssh). The token is
/// kept in memory only.
pub type TokenSource =
    Arc<dyn Fn() -> Pin<Box<dyn Future<Output = Result<String, String>> + Send>> + Send + Sync>;

/// How the app reaches one computer's server.
#[derive(Clone)]
pub struct Connection {
    pub name: String,
    pub api: Api,
    port: u16,
    host_port: Option<u16>,
    /// Shared with the copies made by a reconnect; killed when the last one is dropped.
    _tunnel: Option<Arc<Tunnel>>,
    token_source: TokenSource,
}

fn build_api(port: u16, token: String, host_port: Option<u16>) -> Api {
    let api = Api::new(port, token);
    match host_port {
        Some(h) => api.with_host_port(h),
        None => api,
    }
}

impl Connection {
    pub fn new(
        name: String,
        port: u16,
        host_port: Option<u16>,
        token: String,
        tunnel: Option<Tunnel>,
        token_source: TokenSource,
    ) -> Connection {
        Connection {
            name,
            api: build_api(port, token, host_port),
            port,
            host_port,
            _tunnel: tunnel.map(Arc::new),
            token_source,
        }
    }
}

/// After a 401 the token may have been renewed: ask the token source once and build the
/// same connection with the new token. When the source fails the old connection stays.
pub async fn reconnect_after_401(c: &Connection) -> Connection {
    match (c.token_source)().await {
        Ok(token) => Connection {
            api: build_api(c.port, token, c.host_port),
            ..c.clone()
        },
        Err(_) => c.clone(),
    }
}

/// Connect to `c`. This Mac: the port and token of `home`. Another computer: its server
/// port from `mcp status --json`, its token over ssh, and a tunnel to the port. The error
/// is a short text for the screen; it never holds the token.
pub async fn connect(c: &Computer, home: &Path) -> Result<Connection, String> {
    // Whatever a remote printed is shown, so it never carries a control character.
    connect_raw(c, home).await.map_err(|e| clean(&e))
}

async fn connect_raw(c: &Computer, home: &Path) -> Result<Connection, String> {
    let Some(_) = &c.ssh else {
        let port = server_port(home).map_err(|e| e.to_string())?;
        let token = server_token(home).map_err(|e| e.to_string())?;
        let home = home.to_path_buf();
        let source: TokenSource = Arc::new(move || {
            let home = home.clone();
            Box::pin(async move { server_token(&home).map_err(|e| e.to_string()) })
        });
        return Ok(Connection::new(
            c.name.clone(),
            port,
            None,
            token,
            None,
            source,
        ));
    };
    let computers::Opened {
        tunnel,
        remote_port,
        token,
        ..
    } = computers::open_remote(c).await?;
    let local = tunnel.local_port();
    let comp = c.clone();
    let source: TokenSource = Arc::new(move || {
        let (r, comp) = (Runner::for_computer(&comp), comp.clone());
        Box::pin(async move { fetch_token(&r, &comp).await })
    });
    Ok(Connection::new(
        c.name.clone(),
        local,
        Some(remote_port),
        token,
        Some(tunnel),
        source,
    ))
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

/// Load everything the screens show. Each part that loads replaces the old one; on any
/// failure the app is marked unreachable and keeps what it had. Returns whether all
/// loaded and whether the server refused the token (401).
async fn reload(
    api: &Api,
    app: &mut App,
    last_flash: &mut Option<String>,
    notifier: &dyn Notifier,
) -> (bool, bool) {
    let (t, p, r, c, k, u) = tokio::join!(
        api.tickets(),
        api.projects(),
        api.runner(),
        api.computers(),
        api.cost_today(),
        api.usage()
    );
    let tickets_ok = t.is_ok();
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
    take!(t, set_tickets);
    take!(p, set_projects);
    take!(r, set_runner);
    take!(c, set_computers);
    take!(k, set_cost);
    take!(u, set_usage);
    // Where new toasts are pushed; they are announced as notifications too when the window
    // is not in front.
    let new_toasts = app.note_changes(&old, first || !tickets_ok, Instant::now());
    announce(notifier, app.focused, &new_toasts);
    let v = judge(tickets_ok, &errs);
    if v.unreachable {
        app.reachable = false;
    } else if v.loaded {
        app.loaded();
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

/// Fetch what the selected ticket's screens need and the app does not have yet.
async fn fetch_missing(api: &Api, app: &mut App, tried: &mut Vec<String>, details: bool) {
    if let Some(p) = playbook_to_fetch(app, tried) {
        match api.playbook(&p).await {
            Ok(v) => app.set_playbook(&p, v),
            Err(e) => {
                app.playbook_errors.insert(p, e.to_string());
            }
        }
    }
    let Some(id) = app.ticket.clone() else { return };
    if !app.plans.contains_key(&id) && !tried.contains(&format!("plan {id}")) {
        tried.push(format!("plan {id}"));
        if let Ok(p) = api.plan(&id).await {
            app.set_plan(&id, p);
        }
    }
    if runs_to_fetch(app, tried, details)
        && let Ok(r) = api.runs(&id).await
    {
        app.set_runs(&id, r);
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
            | Job::RemoveProject { .. } => run_api_job(&api, &job).await,
            Job::OpenLink { .. } => tokio::task::spawn_blocking(move || run_open_job(&job))
                .await
                .unwrap_or_else(|_| Msg::Done {
                    kind: DoneKind::Tmux,
                    result: Err("the open task failed".into()),
                }),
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
        m => app.apply(m),
    }
}

/// Empty the queue when the connection changes: what the old streams sent is dropped, but
/// the results of jobs (`Done`, `McpStatus`) are applied, so no job is left "running".
fn keep_results(rx: &mut mpsc::Receiver<Msg>, app: &mut App, ui: &mut Ui) {
    while let Ok(m) = rx.try_recv() {
        if matches!(
            m,
            Msg::Done { .. }
                | Msg::McpStatus { .. }
                | Msg::PanePaste { .. }
                | Msg::ComputerCheck { .. }
        ) {
            apply_msg(app, ui, m);
        }
    }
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

/// `e` on a project: fetch its playbook text (unless a refused save's text is given), hand
/// it to the owner's editor on a private temp copy with the terminal given over, then save
/// what came back. This owns the terminal, so it runs inline in the loop, not as a job; every
/// decision before and after the suspend is in `exted` and the overlay, which have tests.
#[allow(clippy::too_many_arguments)]
async fn run_edit_playbook(
    api: &Api,
    project: String,
    text: Option<String>,
    app: &mut App,
    ui: &mut Ui,
    keys: &mut Option<EventStream>,
    shift_enter: &mut bool,
    terminal: &mut Terminal<CrosstermBackend<io::Stdout>>,
) {
    use super::exted::{EditOutcome, edit_copy, editor_argv, program_on_path};
    let now = Instant::now;
    let text = match text {
        Some(t) => t,
        None => match api.playbook(&project).await {
            Ok(v) => v.text,
            Err(e) => return app.set_flash(clean(&e.message), now()),
        },
    };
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
        EditOutcome::Unchanged => app.set_flash("playbook unchanged", now()),
        EditOutcome::Failed(_) => {
            app.set_flash("editor exited with an error; nothing saved", now());
        }
        EditOutcome::Changed(t) => match api.save_playbook(&project, &t).await {
            Ok(view) => {
                app.playbooks.insert(project, view);
                app.set_flash("playbook saved", now());
            }
            Err(e) => {
                // 422 is the parser's reason; any other failure also keeps the text.
                if e.status != Some(422) {
                    app.set_flash(clean(&e.message), now());
                }
                ui.overlay = Some(Overlay::PlaybookError {
                    project,
                    text: t,
                    error: e.message,
                    confirm_discard: false,
                });
            }
        },
    }
}

/// A connection being built in the background: a switch to another computer, or a token
/// refresh after a 401.
struct Pending {
    refresh: bool,
    task: JoinHandle<Result<Connection, String>>,
}

async fn event_loop(
    mut conn: Connection,
    mut computers: Vec<Computer>,
    home: std::path::PathBuf,
    mut shift_enter: bool,
    terminal: &mut Terminal<CrosstermBackend<io::Stdout>>,
) -> io::Result<()> {
    let mut api = conn.api.clone();
    let (tx, mut rx) = mpsc::channel::<Msg>(1024);
    let mut events = spawn_events(api.clone(), tx.clone());
    let mut streams: Streams = BTreeMap::new();
    let mut app = App::new();
    app.computer = conn.name.clone();
    app.computer_names = computers.iter().map(|c| c.name.clone()).collect();
    app.shift_enter = shift_enter;
    app.needs_reload = true;
    let mut pending: Option<Pending> = None;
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
    let stop = signalled();
    tokio::pin!(stop);

    let result = loop {
        tokio::select! {
            ev = async { keys.as_mut().expect("set outside the editor").next().await } => match ev {
                Some(Ok(Event::Key(k))) => {
                    actor.key(&mut app, &mut layout, &mut ui, k, Instant::now()).await;
                }
                Some(Ok(Event::Paste(s))) => {
                    actor.paste(&mut app, &mut layout, &mut ui, &s, Instant::now()).await;
                }
                Some(Ok(Event::Mouse(m))) => {
                    actor.mouse(&mut app, &mut layout, &mut ui, m, &hits, Instant::now()).await;
                }
                Some(Ok(ev)) => note_focus(&mut app, &ev),
                Some(Err(e)) => break Err(e),
                None => break Ok(()),
            },
            m = rx.recv() => {
                if let Some(m) = m {
                    apply_msg(&mut app, &mut ui, m);
                    // Take what is already queued before drawing.
                    for _ in 0..256 {
                        match rx.try_recv() {
                            Ok(m) => apply_msg(&mut app, &mut ui, m),
                            Err(_) => break,
                        }
                    }
                }
            }
            built = async { (&mut pending.as_mut().expect("guarded").task).await },
                if pending.is_some() =>
            {
                let refresh = pending.take().is_some_and(|p| p.refresh);
                match built {
                    Ok(Ok(c)) => {
                        events.abort();
                        for (_, h) in streams.values() {
                            h.abort();
                        }
                        streams.clear();
                        conn = c;
                        api = conn.api.clone();
                        actor = Actor { api: api.clone() };
                        events = spawn_events(api.clone(), tx.clone());
                        if !refresh {
                            // A new computer: a new board, the same layout.
                            app = App::new();
                            app.shift_enter = shift_enter;
                            app.computer = conn.name.clone();
                            app.computer_names = computers.iter().map(|c| c.name.clone()).collect();
                            ui.overlay = None;
                            tried.clear();
                            last_focus = None;
                            last_flash = None;
                            hits = HitMap::default();
                        }
                        // After the reset, so a result that was queued still lands.
                        keep_results(&mut rx, &mut app, &mut ui);
                        app.needs_reload = true;
                        debounce = Debounce::new(RELOAD_EVERY);
                    }
                    Ok(Err(e)) if !refresh => app.set_flash(e, Instant::now()),
                    _ => {}
                }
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
        if let Some(name) = ui.switch.take() {
            match computers.iter().find(|c| c.name == name) {
                Some(_) if name == conn.name => {
                    app.set_flash(format!("already on {name}"), Instant::now());
                }
                Some(c) => {
                    if let Some(p) = pending.take() {
                        p.task.abort();
                    }
                    app.set_flash(format!("connecting to {name}..."), Instant::now());
                    let (c, home) = (c.clone(), home.clone());
                    pending = Some(Pending {
                        refresh: false,
                        task: tokio::spawn(async move { connect(&c, &home).await }),
                    });
                }
                None => app.set_flash(format!("no computer named {name}"), Instant::now()),
            }
        }
        mcp_tick(&mut ui, Instant::now());
        for job in std::mem::take(&mut ui.jobs) {
            if let Job::EditPlaybook { project, text } = job {
                run_edit_playbook(
                    &api,
                    project,
                    text,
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
                let board = (conn.name == *computer).then(|| api.clone());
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
            if let Job::PanePaste { ticket } = job {
                let (api, tx) = (api.clone(), tx.clone());
                tokio::spawn(async move {
                    run_pane_paste(&api, &MacClipboard, &ticket, &tx).await;
                });
                continue;
            }
            spawn_job(api.clone(), job, tx.clone());
        }
        let now = Instant::now();
        let mut reloaded = false;
        if app.needs_reload && debounce.take(now) {
            let (ok, unauthorized) = reload(&api, &mut app, &mut last_flash, &Osascript).await;
            if unauthorized
                && pending.is_none()
                && last_refresh.is_none_or(|t| now.duration_since(t) >= REAUTH_EVERY)
            {
                last_refresh = Some(now);
                let c = conn.clone();
                pending = Some(Pending {
                    refresh: true,
                    task: tokio::spawn(async move { Ok(reconnect_after_401(&c).await) }),
                });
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
        fetch_missing(
            &api,
            &mut app,
            &mut tried,
            reading
                || layout.visible(Part::Details) && layout.zoom.is_none_or(|z| z == Part::Details),
        )
        .await;
        auto_open_token(&app, &mut ui);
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
        });
        if let Err(e) = drawn {
            break Err(e);
        }
        for (id, conn_id, size, start) in sync_panes(&mut app, Instant::now()) {
            let input = pane::connect_with(
                api.clone(),
                conn.port,
                id.clone(),
                conn_id,
                size,
                start,
                tx.clone(),
            );
            if let Some(p) = app.panes.get_mut(&id) {
                p.set_input(input);
            }
        }
    };
    events.abort();
    for (_, h) in streams.values() {
        h.abort();
    }
    if let Some(p) = pending {
        p.task.abort();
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
    let want = computer.unwrap_or_else(|| computers::THIS_MAC.to_string());
    let Some(chosen) = computers.iter().find(|c| c.name == want) else {
        let known: Vec<&str> = computers.iter().map(|c| c.name.as_str()).collect();
        eprintln!(
            "millhouse tui: no computer named {want}; known: {}",
            known.join(", ")
        );
        return Ok(ExitCode::FAILURE);
    };
    let conn = match connect(chosen, &home).await {
        Ok(c) => c,
        Err(e) => {
            eprintln!("millhouse tui: {}", clean(&e));
            return Ok(ExitCode::FAILURE);
        }
    };
    let (_guard, shift_enter) = enter()?;
    let mut terminal = Terminal::new(CrosstermBackend::new(io::stdout()))?;
    event_loop(conn, computers, home, shift_enter, &mut terminal).await?;
    Ok(ExitCode::SUCCESS)
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn the_selected_projects_playbook_is_asked_for_once() {
        let mut app = App::new();
        app.project = Some("x".into());
        let mut tried = vec![];
        assert_eq!(
            playbook_to_fetch(&app, &mut tried),
            None,
            "details show tickets"
        );
        app.details_project = true;
        assert_eq!(playbook_to_fetch(&app, &mut tried).as_deref(), Some("x"));
        assert_eq!(playbook_to_fetch(&app, &mut tried), None, "only once");
        tried.clear();
        app.set_playbook("x", view(true));
        assert_eq!(playbook_to_fetch(&app, &mut tried), None, "cached");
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

    #[test]
    fn runs_are_requested_once_when_details_show_the_ticket_and_again_after_its_run_ends() {
        let mut app = App::new();
        let mut t = ticket("T-1", Status::Working, 0);
        t.id = "T-1".into();
        app.set_tickets(vec![t.clone()]);
        app.ticket = Some("T-1".into());
        app.set_runner(
            serde_json::json!({"tickets": [{"id": "T-1", "step": "a", "index": 1, "total": 2}]}),
        );
        let mut tried = vec![];
        assert!(
            !runs_to_fetch(&mut app, &mut tried, false),
            "details not shown"
        );
        app.note_run_ends();
        assert!(runs_to_fetch(&mut app, &mut tried, true), "shown: asked");
        assert!(
            !runs_to_fetch(&mut app, &mut tried, true),
            "not on the next frame"
        );
        app.set_runs("T-1", vec![]);
        assert!(!runs_to_fetch(&mut app, &mut tried, true));
        // the run ends
        t.status = Status::InReview;
        app.set_tickets(vec![t]);
        app.set_runner(serde_json::json!({"tickets": []}));
        app.note_run_ends();
        assert!(runs_to_fetch(&mut app, &mut tried, true), "asked again");
        assert!(!runs_to_fetch(&mut app, &mut tried, true), "and only once");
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
        let c = Connection::new("mini".into(), 4000, Some(7878), "old".into(), None, source);
        let c = reconnect_after_401(&c).await;
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(
            (c.name.as_str(), c.port, c.host_port),
            ("mini", 4000, Some(7878))
        );
        // a source that fails keeps the connection as it was
        let failing: TokenSource = Arc::new(|| Box::pin(async { Err("down".to_string()) }));
        let c = Connection::new("m".into(), 1, None, "t".into(), None, failing);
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
