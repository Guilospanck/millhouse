//! `millhouse tui`: the terminal set-up, the event loop and the streams behind it.
//!
//! The terminal is put back on a normal exit, on an error, on a panic and on SIGTERM /
//! SIGHUP / SIGINT. The pure choices (which tickets get a live stream, how often the board
//! reloads) are separate functions with tests.

use super::actions::{
    Actor, Job, RealTmux, Ui, finish, initial_selection, run_api_job, run_tmux_job,
};
use super::client::{Api, ApiErr, DoneKind, Msg, local, spawn_events, spawn_live};
use super::layout::Layout;
use super::state::{App, SAVED_PAGE};
use super::view::{self, HitMap, overlay};
use crate::ticket::{Status, Ticket};
use crossterm::event::{
    DisableMouseCapture, EnableMouseCapture, Event, EventStream, KeyboardEnhancementFlags,
    PopKeyboardEnhancementFlags, PushKeyboardEnhancementFlags,
};
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
    supports_keyboard_enhancement,
};
use crossterm::{cursor, execute};
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use std::collections::BTreeMap;
use std::io::{self, IsTerminal};
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio_stream::StreamExt;

/// The most live streams kept open at once.
pub const MAX_STREAMS: usize = 8;
/// The board reloads at most four times a second.
const RELOAD_EVERY: Duration = Duration::from_millis(250);
/// After a failed reload, wait this long before trying again.
const RETRY_AFTER: Duration = Duration::from_secs(1);
/// The animation step and redraw interval.
const TICK: Duration = Duration::from_millis(100);
/// Below this many columns, tmux panes are split below instead of beside.
const NARROW_BELOW: u16 = 100;

/// The tickets that get a live stream: `working` or `needs_you`, the followed one and the
/// selected one first, then the oldest, at most [`MAX_STREAMS`].
pub fn want_streams(
    tickets: &[Ticket],
    followed: Option<&str>,
    selected: Option<&str>,
) -> Vec<String> {
    let mut v: Vec<&Ticket> = tickets
        .iter()
        .filter(|t| matches!(t.status, Status::Working | Status::NeedsYou))
        .collect();
    let rank = |t: &Ticket| {
        if Some(t.id.as_str()) == followed {
            0
        } else if Some(t.id.as_str()) == selected {
            1
        } else {
            2
        }
    };
    v.sort_by(|a, b| (rank(a), a.created_at, &a.id).cmp(&(rank(b), b.created_at, &b.id)));
    v.into_iter()
        .take(MAX_STREAMS)
        .map(|t| t.id.clone())
        .collect()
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

pub fn is_narrow(width: u16) -> bool {
    width < NARROW_BELOW
}

// ---- the terminal

static ACTIVE: AtomicBool = AtomicBool::new(false);
static ENHANCED: AtomicBool = AtomicBool::new(false);

/// Put the terminal back. Safe to call twice and from a panic hook.
fn restore() {
    if !ACTIVE.swap(false, Ordering::SeqCst) {
        return;
    }
    let _ = disable_raw_mode();
    let mut out = io::stdout();
    if ENHANCED.swap(false, Ordering::SeqCst) {
        let _ = execute!(out, PopKeyboardEnhancementFlags);
    }
    let _ = execute!(out, DisableMouseCapture, LeaveAlternateScreen, cursor::Show);
}

/// Restores the terminal when dropped, so every way out of `run` does it.
struct TermGuard;

impl Drop for TermGuard {
    fn drop(&mut self) {
        restore();
    }
}

fn enter() -> io::Result<TermGuard> {
    // The hook restores first so the panic message lands on the normal screen.
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        restore();
        previous(info);
        // A panic in a background task must not leave the loop running on a restored screen.
        std::process::exit(101);
    }));
    ACTIVE.store(true, Ordering::SeqCst);
    let guard = TermGuard;
    enable_raw_mode()?;
    let mut out = io::stdout();
    execute!(out, EnterAlternateScreen, EnableMouseCapture, cursor::Hide)?;
    // Where the terminal can tell Ctrl-j from Enter, ask it to.
    if supports_keyboard_enhancement().unwrap_or(false)
        && execute!(
            out,
            PushKeyboardEnhancementFlags(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES)
        )
        .is_ok()
    {
        ENHANCED.store(true, Ordering::SeqCst);
    }
    Ok(guard)
}

// ---- loading

/// Load everything the screens show. Each part that loads replaces the old one; on any
/// failure the app is marked unreachable and keeps what it had. Returns true when all
/// loaded.
async fn reload(api: &Api, app: &mut App, last_flash: &mut Option<String>) -> bool {
    let (t, p, r, c, k, u) = tokio::join!(
        api.tickets(),
        api.projects(),
        api.runner(),
        api.computers(),
        api.cost_today(),
        api.usage()
    );
    let tickets_ok = t.is_ok();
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
    errs.is_empty()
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

/// Open the streams that are wanted, stop the others. A finished stream whose ticket is
/// still wanted is opened again only when `restart` is set (after a reload).
fn sync_streams(
    api: &Api,
    app: &App,
    tx: &mpsc::Sender<Msg>,
    streams: &mut BTreeMap<String, JoinHandle<()>>,
    restart: bool,
) {
    let want = want_streams(&app.tickets, app.followed.as_deref(), app.ticket.as_deref());
    streams.retain(|id, h| {
        let keep = want.contains(id);
        if !keep {
            h.abort();
        }
        keep
    });
    for id in want {
        let stale = streams.get(&id).is_some_and(|h| h.is_finished());
        if stale && !restart {
            continue;
        }
        if !streams.contains_key(&id) || stale {
            streams.insert(id.clone(), spawn_live(api.clone(), id, tx.clone()));
        }
    }
}

/// Fetch what the selected ticket's screens need and the app does not have yet.
async fn fetch_missing(api: &Api, app: &mut App, tried: &mut Vec<String>, zoomed: bool) {
    let Some(id) = app.ticket.clone() else { return };
    if !app.plans.contains_key(&id) && !tried.contains(&format!("plan {id}")) {
        tried.push(format!("plan {id}"));
        if let Ok(p) = api.plan(&id).await {
            app.set_plan(&id, p);
        }
    }
    if zoomed && !app.runs.contains_key(&id) && !tried.contains(&format!("runs {id}")) {
        tried.push(format!("runs {id}"));
        if let Ok(r) = api.runs(&id).await {
            app.set_runs(&id, r);
        }
    }
}

/// Start a slow action in the background; its result comes back as a [`Msg::Done`].
fn spawn_job(api: Api, job: Job, tx: mpsc::Sender<Msg>) {
    tokio::spawn(async move {
        let m = match job {
            Job::Project { .. } => run_api_job(&api, &job).await,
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

/// Fetch the next page of the saved step the zoomed details show, when one is wanted.
fn fetch_saved(api: &Api, app: &mut App, tx: &mpsc::Sender<Msg>) {
    let Some((ticket, run, step, after)) = app.saved_wanted() else {
        return;
    };
    let Some(s) = app
        .runs
        .get(&ticket)
        .and_then(|r| r.get(run))
        .and_then(|r| {
            r.steps
                .get(step)
                .map(|s| (r.started.clone(), s.file.clone()))
        })
    else {
        return;
    };
    app.saved_started();
    let (api, tx) = (api.clone(), tx.clone());
    tokio::spawn(async move {
        let result = api
            .saved_page(&ticket, &s.0, &s.1, after, SAVED_PAGE)
            .await
            .map_err(|e| e.message)
            .and_then(|v| {
                let events = serde_json::from_value(v.get("events").cloned().unwrap_or_default())
                    .map_err(|_| "the saved step could not be read".to_string())?;
                let next = v.get("next").and_then(serde_json::Value::as_u64);
                Ok((events, next))
            });
        let _ = tx
            .send(Msg::SavedPage {
                ticket,
                run,
                step,
                after,
                result,
            })
            .await;
    });
}

// ---- the loop

async fn signalled() {
    use tokio::signal::unix::{SignalKind, signal};
    let (Ok(mut a), Ok(mut b), Ok(mut c)) = (
        signal(SignalKind::terminate()),
        signal(SignalKind::hangup()),
        signal(SignalKind::interrupt()),
    ) else {
        return std::future::pending().await;
    };
    tokio::select! { _ = a.recv() => {}, _ = b.recv() => {}, _ = c.recv() => {} }
}

/// A message from a stream or a background action.
fn apply_msg(app: &mut App, ui: &mut Ui, m: Msg) {
    match m {
        Msg::Done { kind, result } => finish(app, ui, kind, result, Instant::now()),
        m => app.apply(m),
    }
}

async fn event_loop(
    api: Api,
    home: std::path::PathBuf,
    terminal: &mut Terminal<CrosstermBackend<io::Stdout>>,
) -> io::Result<()> {
    let (tx, mut rx) = mpsc::channel::<Msg>(1024);
    let events = spawn_events(api.clone(), tx.clone());
    let mut streams: BTreeMap<String, JoinHandle<()>> = BTreeMap::new();
    let mut app = App::new();
    app.needs_reload = true;
    let mut layout = Layout::load(&home);
    let mut ui = Ui {
        home: Some(home),
        ..Ui::default()
    };
    let actor = Actor {
        api: api.clone(),
        tmux: RealTmux,
    };
    let mut keys = EventStream::new();
    let mut tick = tokio::time::interval(TICK);
    let mut debounce = Debounce::new(RELOAD_EVERY);
    let mut hits = HitMap::default();
    let mut tried: Vec<String> = Vec::new();
    let mut last_flash: Option<String> = None;
    let stop = signalled();
    tokio::pin!(stop);

    let result = loop {
        tokio::select! {
            ev = keys.next() => match ev {
                Some(Ok(Event::Key(k))) => {
                    actor.key(&mut app, &mut layout, &mut ui, k, Instant::now()).await;
                }
                Some(Ok(Event::Mouse(m))) => {
                    actor.mouse(&mut app, &mut layout, &mut ui, m, &hits, Instant::now()).await;
                }
                Some(Ok(_)) => {}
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
            _ = tick.tick() => app.tick = app.tick.wrapping_add(1),
            () = &mut stop => break Ok(()),
        }
        if ui.quit {
            break Ok(());
        }
        for job in ui.jobs.drain(..) {
            spawn_job(api.clone(), job, tx.clone());
        }
        let now = Instant::now();
        let mut reloaded = false;
        if app.needs_reload && debounce.take(now) {
            if reload(&api, &mut app, &mut last_flash).await {
                tried.clear();
                if let Some(id) = &app.ticket {
                    app.plans.remove(id);
                }
                initial_selection(&mut app);
            } else {
                debounce.hold(now, RETRY_AFTER);
            }
            reloaded = true;
        }
        sync_streams(&api, &app, &tx, &mut streams, reloaded);
        fetch_missing(&api, &mut app, &mut tried, layout.zoom.is_some()).await;
        fetch_saved(&api, &mut app, &tx);
        match terminal.size() {
            Ok(size) => ui.narrow = is_narrow(size.width),
            Err(e) => break Err(e),
        }
        let drawn = terminal.draw(|f| {
            hits = view::draw(f, &app, &layout);
            if let Some(o) = &ui.overlay {
                overlay::draw(f, &app, o);
            }
        });
        if let Err(e) = drawn {
            break Err(e);
        }
    };
    events.abort();
    for h in streams.values() {
        h.abort();
    }
    result
}

/// `millhouse tui`.
pub async fn run() -> io::Result<ExitCode> {
    if !io::stdout().is_terminal() || !io::stdin().is_terminal() {
        eprintln!("millhouse tui needs a terminal");
        return Ok(ExitCode::FAILURE);
    }
    let (port, token) = match local() {
        Ok(v) => v,
        Err(e) => {
            eprintln!("millhouse tui: {e}");
            return Ok(ExitCode::FAILURE);
        }
    };
    let home = crate::config::default_home()?;
    let api = Api::new(port, token);
    let _guard = enter()?;
    let mut terminal = Terminal::new(CrosstermBackend::new(io::stdout()))?;
    event_loop(api, home, &mut terminal).await?;
    Ok(ExitCode::SUCCESS)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ticket::Context;

    fn ticket(id: &str, status: Status, age_secs: i64) -> Ticket {
        let dir = tempfile::tempdir().unwrap();
        let store = crate::store::Store::open(dir.path().join("t"), 1 << 20).unwrap();
        let mut t = store
            .create(
                crate::store::NewTicket {
                    title: "x".into(),
                    project: "p".into(),
                    context: Context::Work,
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
    fn streams_for_working_and_needs_you_oldest_first_at_most_eight() {
        let mut v = vec![
            ticket("T-100", Status::Backlog, 0),
            ticket("T-101", Status::Done, 1),
            ticket("T-102", Status::NeedsYou, 5),
            ticket("T-103", Status::Working, 3),
        ];
        assert_eq!(want_streams(&v, None, None), ["T-103", "T-102"]);
        for i in 0..12 {
            v.push(ticket(&format!("T-{}", 200 + i), Status::Working, 10 + i));
        }
        let w = want_streams(&v, None, None);
        assert_eq!(w.len(), 8);
        assert_eq!(w[0], "T-103");
        assert_eq!(w[1], "T-102");
        assert_eq!(w[2], "T-200");
        // The followed and the selected ticket come first, even when they are young.
        let w = want_streams(&v, Some("T-211"), Some("T-210"));
        assert_eq!(&w[..2], ["T-211", "T-210"]);
        assert_eq!(w.len(), 8);
        // ...but only while they are working or asking.
        assert!(!want_streams(&v, Some("T-101"), None).contains(&"T-101".to_string()));
        // A ticket that left the statuses drops out.
        v[3].status = Status::InReview;
        assert!(!want_streams(&v, None, None).contains(&"T-103".to_string()));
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
    fn narrow_is_under_a_hundred_columns() {
        assert!(is_narrow(99));
        assert!(!is_narrow(100));
    }
}
