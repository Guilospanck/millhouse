//! The embedded session pane: one live websocket per ticket session to the server's
//! terminal bridge, feeding a `vt100` screen. Drawing and keys are elsewhere.

pub mod keys;
pub mod local;

use super::client::{Api, Msg};
use futures_util::{SinkExt, StreamExt};
use std::time::{Duration, Instant};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

/// What happens to a pane's connection.
#[derive(Debug, Clone, PartialEq)]
pub enum PaneEv {
    Connected,
    Output(Vec<u8>),
    /// The session's attach ended (the child's exit code, when known).
    Exit(Option<i32>),
    /// The connection could not be made or was cut; the reason is for the owner.
    Lost(String),
    /// The session is not running and was not to be started (an in-review session that
    /// closed): nothing is retried until the owner asks to resume it.
    Closed,
}

/// What the pane sends to the server.
#[derive(Debug, Clone, PartialEq)]
pub enum Frame {
    Bytes(Vec<u8>),
    Resize(u16, u16),
    /// Whether this viewer is the one being looked at (it then owns the window size).
    Focus(bool),
}

#[derive(Debug, Clone, PartialEq)]
pub enum PaneState {
    Connecting,
    Live,
    Lost(String),
    Ended,
    /// The session is not running; `enter` resumes it.
    Closed,
}

/// The status the server answers a terminal with when the session is not running and was
/// not to be started (410 Gone).
pub const SESSION_CLOSED: u16 = 410;

/// The sizes the server accepts for a terminal.
pub fn clamp_size(size: (u16, u16)) -> (u16, u16) {
    (size.0.clamp(2, 500), size.1.clamp(2, 200))
}

static NEXT_CONN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// A fresh id for one connection attempt of a pane.
pub fn next_conn() -> u64 {
    NEXT_CONN.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

/// The first retry waits this long; each next one twice as long, up to `RETRY_MAX`.
const RETRY_FIRST: Duration = Duration::from_secs(1);
const RETRY_MAX: Duration = Duration::from_secs(10);

pub struct Pane {
    pub parser: vt100::Parser,
    pub state: PaneState,
    input: Option<mpsc::Sender<Frame>>,
    retry_at: Option<Instant>,
    /// Failed attempts since the last good connection.
    attempts: u32,
    /// The focus last handed to the current connection; `None` until it has been told.
    focus: Option<bool>,
    /// The connection whose events count; others are late and ignored.
    conn: u64,
}

/// Whether typing in the pane sends focus on first. Only a terminal that reported losing
/// focus does not: one that reports focus events can still have lost the size to a viewer
/// elsewhere (a web page, a second terminal app), so typing here takes it back; the server
/// ignores the repeat when this viewer already owns the size.
pub fn claims_size(focused: Option<bool>) -> bool {
    focused != Some(false)
}

impl Pane {
    /// A pane that is connecting; `size` is `(cols, rows)`. No scrollback: tmux keeps it.
    pub fn new(size: (u16, u16)) -> Pane {
        let size = clamp_size(size);
        Pane {
            conn: 0,
            parser: vt100::Parser::new(size.1, size.0, 0),
            state: PaneState::Connecting,
            input: None,
            retry_at: None,
            attempts: 0,
            focus: None,
        }
    }

    /// The channel of the connection just spawned by [`connect`].
    pub fn set_input(&mut self, input: mpsc::Sender<Frame>) {
        self.input = Some(input);
        self.focus = None;
    }

    /// Start a new connection: its events are the only ones taken from now on.
    pub fn begin(&mut self, conn: u64) {
        self.conn = conn;
    }

    pub fn conn(&self) -> u64 {
        self.conn
    }

    /// A lost pane whose retry time has come.
    pub fn due(&self, now: Instant) -> bool {
        matches!(self.state, PaneState::Lost(_)) && self.retry_at.is_some_and(|t| t <= now)
    }

    pub fn retry_at(&self) -> Option<Instant> {
        self.retry_at
    }

    pub fn apply(&mut self, ev: PaneEv) {
        self.apply_at(ev, Instant::now());
    }

    /// `apply` with the time given (for tests). A lost pane keeps its screen.
    pub fn apply_at(&mut self, ev: PaneEv, now: Instant) {
        match ev {
            PaneEv::Connected => {
                self.state = PaneState::Live;
                self.attempts = 0;
                self.retry_at = None;
            }
            PaneEv::Output(b) => self.parser.process(&b),
            PaneEv::Closed => {
                self.state = PaneState::Closed;
                self.input = None;
                self.retry_at = None;
            }
            PaneEv::Exit(_) => {
                self.state = PaneState::Ended;
                self.input = None;
                self.retry_at = None;
            }
            PaneEv::Lost(why) => {
                let wait = (RETRY_FIRST * 2u32.saturating_pow(self.attempts)).min(RETRY_MAX);
                self.attempts = self.attempts.saturating_add(1);
                self.state = PaneState::Lost(why);
                self.input = None;
                self.retry_at = Some(now + wait);
            }
        }
    }

    /// Bytes for the session; dropped when there is no connection.
    pub fn send(&self, bytes: Vec<u8>) {
        if let Some(i) = &self.input {
            let _ = i.try_send(Frame::Bytes(bytes));
        }
    }

    /// Bytes the owner typed here. With `claim`, focus on goes first, so typing takes the
    /// size back from another viewer (see `claims_size`).
    pub fn send_typed(&self, bytes: Vec<u8>, claim: bool) {
        if let Some(i) = &self.input {
            if claim {
                let _ = i.try_send(Frame::Focus(true));
            }
            let _ = i.try_send(Frame::Bytes(bytes));
        }
    }

    /// [`Pane::send_typed`] that says whether the session took all of it.
    pub fn try_send_typed(&self, bytes: Vec<u8>, claim: bool) -> bool {
        let Some(i) = self
            .input
            .as_ref()
            .filter(|_| self.state == PaneState::Live)
        else {
            return false;
        };
        (!claim || i.try_send(Frame::Focus(true)).is_ok())
            && i.try_send(Frame::Bytes(bytes)).is_ok()
    }

    /// Resize the screen, and tell the server when the size changed.
    pub fn resize(&mut self, cols: u16, rows: u16) {
        let (cols, rows) = clamp_size((cols, rows));
        let (r, c) = self.parser.screen().size();
        if (c, r) == (cols, rows) {
            return;
        }
        self.parser.screen_mut().set_size(rows, cols);
        if let Some(i) = &self.input {
            let _ = i.try_send(Frame::Resize(cols, rows));
        }
    }

    /// Tell the server whether this pane has focus: on a new connection and on each change.
    pub fn set_focus(&mut self, on: bool) {
        if self.focus == Some(on) {
            return;
        }
        if let Some(i) = &self.input
            && i.try_send(Frame::Focus(on)).is_ok()
        {
            self.focus = Some(on);
        }
    }

    pub fn modes(&self) -> keys::Modes {
        let s = self.parser.screen();
        keys::Modes {
            app_cursor: s.application_cursor(),
            bracketed_paste: s.bracketed_paste(),
            mouse: s.mouse_protocol_mode(),
            mouse_enc: s.mouse_protocol_encoding(),
        }
    }
}

/// Open a bridge for `ticket` at `size` (`cols`, `rows`) and keep it until the returned
/// channel is dropped, the server ends it or it breaks (then `PaneEv::Lost`). The
/// websocket goes where `api` goes (`Api::ws_url`), so a forwarded server and a relayed
/// computer work.
pub fn connect(
    api: Api,
    ticket: String,
    conn: u64,
    size: (u16, u16),
    tx: mpsc::Sender<Msg>,
) -> mpsc::Sender<Frame> {
    connect_with(api, ticket, conn, size, true, tx)
}

/// [`connect`], where `start` says whether the server may start the session when it is not
/// running; when not, such a session ends the attempt with `PaneEv::Closed`.
pub fn connect_with(
    api: Api,
    ticket: String,
    conn: u64,
    size: (u16, u16),
    start: bool,
    tx: mpsc::Sender<Msg>,
) -> mpsc::Sender<Frame> {
    let size = clamp_size(size);
    let (input, rx) = mpsc::channel(256);
    tokio::spawn(async move {
        let send = |ev| {
            let (tx, ticket) = (tx.clone(), ticket.clone());
            async move { tx.send(Msg::Pane { ticket, conn, ev }).await.is_ok() }
        };
        match run(&api, &ticket, size, start, rx, &send).await {
            Ok(Some(ev)) => {
                send(ev).await;
            }
            Ok(None) => {}
            Err(why) => {
                send(PaneEv::Lost(why)).await;
            }
        }
    });
    input
}

/// The connection's life. `Ok(Some(ev))` is an ending to report, `Ok(None)` the pane
/// letting go (or the UI gone), `Err` a loss.
async fn run<F, Fut>(
    api: &Api,
    ticket: &str,
    size: (u16, u16),
    start: bool,
    mut rx: mpsc::Receiver<Frame>,
    send: &F,
) -> Result<Option<PaneEv>, String>
where
    F: Fn(PaneEv) -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    let path = match api.open_terminal_with(ticket, size, start).await {
        Ok(p) => p,
        Err(e) if e.status == Some(SESSION_CLOSED) => return Ok(Some(PaneEv::Closed)),
        Err(e) => return Err(e.message),
    };
    let mut req = api
        .ws_url(&path)
        .map_err(|e| e.message)?
        .into_client_request()
        .map_err(|e| e.to_string())?;
    if let Some(h) = api.host_header() {
        req.headers_mut().insert("host", h);
    }
    let (mut ws, _) = tokio_tungstenite::connect_async(req)
        .await
        .map_err(|e| e.to_string())?;
    if !send(PaneEv::Connected).await {
        return Ok(None);
    }
    loop {
        tokio::select! {
            m = ws.next() => match m {
                Some(Ok(Message::Binary(b))) => {
                    if !send(PaneEv::Output(b.to_vec())).await {
                        return Ok(None);
                    }
                }
                Some(Ok(Message::Text(t))) => {
                    let v: serde_json::Value = serde_json::from_str(t.as_str()).unwrap_or_default();
                    if v["type"] == "exit" {
                        let code = v["code"].as_i64().and_then(|c| i32::try_from(c).ok());
                        return Ok(Some(PaneEv::Exit(code)));
                    }
                }
                Some(Ok(Message::Close(_))) | None => return Err("connection closed".into()),
                Some(Ok(_)) => {}
                Some(Err(e)) => return Err(e.to_string()),
            },
            f = rx.recv() => {
                let Some(f) = f else {
                    let _ = ws.close(None).await;
                    return Ok(None);
                };
                let m = match f {
                    Frame::Bytes(b) => Message::binary(b),
                    Frame::Resize(cols, rows) => Message::text(
                        serde_json::json!({"type": "resize", "cols": cols, "rows": rows}).to_string(),
                    ),
                    Frame::Focus(on) => {
                        Message::text(serde_json::json!({"type": "focus", "on": on}).to_string())
                    }
                };
                ws.send(m).await.map_err(|e| e.to_string())?;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pane() -> Pane {
        Pane::new((80, 24))
    }

    #[test]
    fn output_updates_the_screen() {
        let mut p = pane();
        p.apply(PaneEv::Output(b"hello".to_vec()));
        assert!(p.parser.screen().contents().contains("hello"));
    }

    #[test]
    fn size_is_clamped_to_what_the_server_accepts() {
        assert_eq!(clamp_size((600, 250)), (500, 200));
        assert_eq!(clamp_size((0, 1)), (2, 2));
        let p = Pane::new((600, 250));
        assert_eq!(p.parser.screen().size(), (200, 500));
    }

    #[test]
    fn resize_sends_only_on_change() {
        let mut p = pane();
        let (tx, mut rx) = mpsc::channel(8);
        p.set_input(tx);
        p.resize(80, 24);
        assert!(rx.try_recv().is_err());
        p.resize(100, 30);
        assert_eq!(rx.try_recv().unwrap(), Frame::Resize(100, 30));
        assert_eq!(p.parser.screen().size(), (30, 100));
        p.resize(100, 30);
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn focus_is_sent_on_a_new_connection_and_on_change() {
        let mut p = pane();
        let (tx, mut rx) = mpsc::channel(8);
        p.set_input(tx);
        p.set_focus(false);
        assert_eq!(rx.try_recv().unwrap(), Frame::Focus(false));
        p.set_focus(false);
        assert!(rx.try_recv().is_err());
        p.set_focus(true);
        assert_eq!(rx.try_recv().unwrap(), Frame::Focus(true));
        let (tx, mut rx) = mpsc::channel(8);
        p.set_input(tx);
        p.set_focus(true);
        assert_eq!(rx.try_recv().unwrap(), Frame::Focus(true));
    }

    #[test]
    fn typing_with_claim_sends_focus_on_before_the_bytes() {
        let mut p = pane();
        let (tx, mut rx) = mpsc::channel(8);
        p.set_input(tx);
        p.send_typed(b"a".to_vec(), true);
        assert_eq!(rx.try_recv().unwrap(), Frame::Focus(true));
        assert_eq!(rx.try_recv().unwrap(), Frame::Bytes(b"a".to_vec()));
        p.send_typed(b"b".to_vec(), false);
        assert_eq!(rx.try_recv().unwrap(), Frame::Bytes(b"b".to_vec()));
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn typing_claims_the_size_unless_the_window_lost_focus() {
        assert!(claims_size(None));
        assert!(claims_size(Some(true)));
        assert!(!claims_size(Some(false)));
    }

    #[test]
    fn lost_keeps_the_screen_and_schedules_a_retry() {
        let mut p = pane();
        let t0 = Instant::now();
        p.apply_at(PaneEv::Output(b"hello".to_vec()), t0);
        p.apply_at(PaneEv::Lost("gone".into()), t0);
        assert!(p.parser.screen().contents().contains("hello"));
        assert_eq!(p.state, PaneState::Lost("gone".into()));
        assert_eq!(p.retry_at(), Some(t0 + Duration::from_secs(1)));
        assert!(!p.due(t0) && p.due(t0 + Duration::from_secs(1)));
        p.apply_at(PaneEv::Lost("gone".into()), t0);
        assert_eq!(p.retry_at(), Some(t0 + Duration::from_secs(2)));
        for _ in 0..6 {
            p.apply_at(PaneEv::Lost("gone".into()), t0);
        }
        assert_eq!(p.retry_at(), Some(t0 + Duration::from_secs(10)));
        p.apply_at(PaneEv::Connected, t0);
        p.apply_at(PaneEv::Lost("gone".into()), t0);
        assert_eq!(p.retry_at(), Some(t0 + Duration::from_secs(1)));
    }
}
