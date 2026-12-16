//! The server's links to other computers' servers, for the web page: the server opens an
//! ssh tunnel to a computer on first use, keeps the remote token in memory only, forwards
//! the page's requests (HTTP, event streams and the terminal websocket) and closes a
//! tunnel that has been idle for a while.
//!
//! Where a request may go is fixed here, never chosen by the request:
//! - the computer must be one of `computers.toml` (not this Mac);
//! - the connection is always to `127.0.0.1:<the tunnel's port>`;
//! - the path is `/api/` plus segments that match [`allowed`]: the routes the web page
//!   uses, with no `.`/`..`, no empty segment and no encoded `/` or `\`; the segments are
//!   decoded, checked and encoded again;
//! - only a few request headers pass ([`REQUEST_HEADERS`]); the browser's `Authorization`,
//!   cookies, `Origin`, `Host` and hop-by-hop headers never reach the remote. The remote
//!   gets its own token and the `Host` it expects.
//!
//! The remote token is never sent back, never logged and never put in an error text.
//!
//! The overview ([`super::overview`]) reads the same links with [`Remotes::fetch_json`] and
//! [`Remotes::follow_events`], under the same rules.

use super::overview::{FETCH_LIMIT, REBUILD_EVERY, REPLY_MAX, RESCAN_EVERY, SILENCE};
use super::{Computer, fetch_token, load, open_remote, this_computer};
use crate::backoff::Backoff;
use axum::body::Body;
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use futures_util::{SinkExt, StreamExt};
use std::any::Any;
use std::collections::HashMap;
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tokio_tungstenite::tungstenite::{self as tung, Message};
use tokio_util::sync::CancellationToken;

pub type BoxFut<T> = Pin<Box<dyn Future<Output = T> + Send>>;

/// A way to one computer's server: where this Mac connects, the `Host` that server
/// expects, its token, and what keeps the way open (the tunnel; dropping it closes it).
pub struct Link {
    pub port: u16,
    pub host: String,
    pub token: String,
    pub keep: Option<Box<dyn Any + Send + Sync>>,
}

/// Opens links. The server uses [`SshConnector`]; tests give one that points at a local
/// server, so they never need ssh.
pub trait Connector: Send + Sync + 'static {
    fn connect(&self, c: &Computer) -> BoxFut<Result<Link, String>>;
    /// The token again, after the remote refused the one it had (it was renewed).
    fn token(&self, c: &Computer) -> BoxFut<Result<String, String>>;
}

/// The real way: `mcp status` and `mcp headers` over ssh, then an ssh tunnel.
pub struct SshConnector;

impl Connector for SshConnector {
    fn connect(&self, c: &Computer) -> BoxFut<Result<Link, String>> {
        let c = c.clone();
        Box::pin(async move {
            let o = open_remote(&c).await?;
            if o.running == Some(false) {
                return Err(NOT_RUNNING.into());
            }
            Ok(Link {
                port: o.tunnel.local_port(),
                host: format!("127.0.0.1:{}", o.remote_port),
                token: o.token,
                keep: Some(Box::new(o.tunnel)),
            })
        })
    }

    fn token(&self, c: &Computer) -> BoxFut<Result<String, String>> {
        let c = c.clone();
        Box::pin(async move { fetch_token(&super::Runner::for_computer(&c), &c).await })
    }
}

const NOT_RUNNING: &str =
    "its millhouse server is not running; start it there with `millhouse serve --detach`";

/// The request headers passed on to the remote; every other one is dropped.
pub const REQUEST_HEADERS: [HeaderName; 3] = [
    header::CONTENT_TYPE,
    header::ACCEPT,
    HeaderName::from_static("last-event-id"),
];
/// The response headers passed back to the browser; every other one is dropped.
const RESPONSE_HEADERS: [HeaderName; 5] = [
    header::CONTENT_TYPE,
    header::CONTENT_DISPOSITION,
    header::CACHE_CONTROL,
    header::X_CONTENT_TYPE_OPTIONS,
    header::CONTENT_SECURITY_POLICY,
];

/// One open link.
struct Live {
    computer: Computer,
    port: u16,
    host: HeaderValue,
    token: Mutex<String>,
    used: Mutex<Instant>,
    /// Event streams and websockets going through it now: it is not idle while any runs.
    streams: AtomicUsize,
    /// Cancelled when the link is closed (removed, changed in the file, idle, broken, the
    /// server stops): the streams and websockets still on it end then.
    cancel: CancellationToken,
    /// One token renewal at a time, and when the last one ran.
    renewing: tokio::sync::Mutex<Option<Instant>>,
    _keep: Option<Box<dyn Any + Send + Sync>>,
}

impl Live {
    fn touch(&self) {
        *lock(&self.used) = Instant::now();
    }

    fn bearer(&self) -> HeaderValue {
        let mut v = HeaderValue::from_str(&format!("Bearer {}", lock(&self.token)))
            .unwrap_or_else(|_| HeaderValue::from_static("Bearer -"));
        v.set_sensitive(true);
        v
    }
}

/// Counts a stream on its link while it lives.
struct StreamGuard(Arc<Live>);

impl StreamGuard {
    fn new(l: &Arc<Live>) -> StreamGuard {
        l.streams.fetch_add(1, Ordering::SeqCst);
        StreamGuard(l.clone())
    }
}

impl Drop for StreamGuard {
    fn drop(&mut self) {
        self.0.streams.fetch_sub(1, Ordering::SeqCst);
        self.0.touch();
    }
}

#[derive(Default)]
struct Entry {
    live: Option<Arc<Live>>,
    /// The last failure and when: asked again within [`RETRY_AFTER`], it is the answer.
    failed: Option<(String, Instant)>,
}

impl Entry {
    /// Close the link: new requests get a new one, and its streams end.
    fn retire(&mut self) {
        if let Some(l) = self.live.take() {
            l.cancel.cancel();
        }
    }
}

/// Retire the link of `entry` now if its lock is free, else as soon as it is (a connect
/// that is under way then lands in an entry nobody uses any more, and is retired too).
fn retire_soon(entry: Arc<tokio::sync::Mutex<Entry>>) {
    if let Ok(mut e) = entry.try_lock() {
        e.retire();
        return;
    }
    if tokio::runtime::Handle::try_current().is_ok() {
        tokio::spawn(async move { entry.lock().await.retire() });
    }
}

/// A renewal within this long of the last one is not tried again.
const RENEW_EVERY: Duration = Duration::from_secs(5);

/// How long a failure to connect is the answer before a new try.
const RETRY_AFTER: Duration = Duration::from_secs(3);
/// How long a link with no request and no stream stays open.
pub const IDLE: Duration = Duration::from_secs(300);
/// How long a new tunnel gets to start listening.
const READY_WAIT: Duration = Duration::from_secs(8);

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

struct Inner {
    home: PathBuf,
    connector: Arc<dyn Connector>,
    entries: Mutex<HashMap<String, Arc<tokio::sync::Mutex<Entry>>>>,
    times: Times,
    client: reqwest::Client,
    /// The client of the routes that answer late ([`read_timeout`]).
    slow_client: reqwest::Client,
    /// The `ssh` program the check runs (a test points it at a fake).
    ssh_program: Mutex<String>,
    /// How many times the overview's supervisor finished reading `computers.toml`.
    scans: std::sync::atomic::AtomicUsize,
}

/// The waits and limits of the links and of the overview that follows them.
#[derive(Debug, Clone)]
pub struct Times {
    /// How long a link with no request and no stream stays open.
    pub idle: Duration,
    /// The overview rebuilds a computer's summary at most once per this.
    pub rebuild_every: Duration,
    /// The limit of one request the overview makes (the link is opened before, under its
    /// own limits).
    pub fetch_limit: Duration,
    /// How often the overview reads `computers.toml` again.
    pub rescan_every: Duration,
    /// The overview's waits between tries, and how long its event stream may be silent.
    pub backoff: Backoff,
}

impl Default for Times {
    fn default() -> Self {
        let mut backoff = Backoff::default();
        backoff.idle = SILENCE;
        Times {
            idle: IDLE,
            rebuild_every: REBUILD_EVERY,
            fetch_limit: FETCH_LIMIT,
            rescan_every: RESCAN_EVERY,
            backoff,
        }
    }
}

/// Why a link could not be had.
#[derive(Debug, Clone, PartialEq)]
pub enum Fail {
    /// No such computer in `computers.toml`.
    Unknown(String),
    /// `computers.toml` cannot be read.
    Config(String),
    /// The computer could not be reached; the text says why.
    Down(String),
}

impl Fail {
    fn text(self) -> String {
        match self {
            Fail::Config(t) | Fail::Down(t) => t,
            Fail::Unknown(n) => format!("no computer named `{n}`"),
        }
    }

    fn response(&self) -> Response {
        let (code, text) = match self {
            Fail::Unknown(n) => (StatusCode::NOT_FOUND, format!("no computer named `{n}`")),
            Fail::Config(t) => (StatusCode::INTERNAL_SERVER_ERROR, t.clone()),
            Fail::Down(t) => (StatusCode::BAD_GATEWAY, t.clone()),
        };
        error(code, &text)
    }
}

fn error(code: StatusCode, text: &str) -> Response {
    (code, axum::Json(serde_json::json!({ "error": text }))).into_response()
}

/// What `GET /api/computers` says about a computer of the file.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct State {
    pub name: String,
    pub ssh: String,
    /// `connected`, `connecting`, `error` or `idle` (no tunnel now).
    pub state: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// The server's links. Cheap to clone.
#[derive(Clone)]
pub struct Remotes {
    inner: Arc<Inner>,
}

impl Remotes {
    /// Links over ssh for the computers of `<home>/computers.toml`.
    pub fn new(home: PathBuf) -> Remotes {
        Remotes::with_connector(home, Arc::new(SshConnector), IDLE)
    }

    /// Links made by `connector`, closed after `idle` without use. Starts the task that
    /// closes them when called inside a tokio runtime.
    pub fn with_connector(home: PathBuf, connector: Arc<dyn Connector>, idle: Duration) -> Remotes {
        Remotes::with_times(
            home,
            connector,
            Times {
                idle,
                ..Default::default()
            },
        )
    }

    /// Links made by `connector`, with these waits and limits. Starts the task that closes
    /// idle links when called inside a tokio runtime.
    pub fn with_times(home: PathBuf, connector: Arc<dyn Connector>, times: Times) -> Remotes {
        let build = |read: Duration| {
            reqwest::Client::builder()
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .connect_timeout(Duration::from_secs(5))
                .read_timeout(read)
                .build()
                .unwrap_or_default()
        };
        let (client, slow_client) = (build(READ_TIMEOUT), build(SLOW_READ_TIMEOUT));
        let inner = Arc::new(Inner {
            home,
            connector,
            entries: Mutex::new(HashMap::new()),
            times,
            client,
            slow_client,
            ssh_program: Mutex::new("ssh".into()),
            scans: std::sync::atomic::AtomicUsize::new(0),
        });
        if tokio::runtime::Handle::try_current().is_ok() {
            tokio::spawn(janitor(Arc::downgrade(&inner)));
        }
        Remotes { inner }
    }

    /// The computers of the file, this Mac left out.
    fn computers(&self) -> Result<Vec<Computer>, Fail> {
        let mut v = load(&self.inner.home).map_err(Fail::Config)?;
        v.retain(|c| c.ssh.is_some());
        Ok(v)
    }

    /// The computers of the file, this Mac left out; the error is a text.
    pub fn listed(&self) -> Result<Vec<Computer>, String> {
        self.computers().map_err(Fail::text)
    }

    /// How many times the overview's supervisor has finished a pass over `computers.toml`
    /// (a test waits on it to know a rescan ran).
    pub fn scans(&self) -> usize {
        self.inner.scans.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// The overview's supervisor finished a pass.
    pub(crate) fn note_scan(&self) {
        self.inner
            .scans
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }

    /// The waits and limits these links were made with.
    pub fn times(&self) -> Times {
        self.inner.times.clone()
    }

    /// Run the check of [`super::check`] with `program` in place of `ssh`.
    pub fn set_ssh_program(&self, program: &str) {
        *lock(&self.inner.ssh_program) = program.into();
    }

    /// The program the add check runs as `ssh`.
    pub fn ssh_program(&self) -> String {
        lock(&self.inner.ssh_program).clone()
    }

    pub fn home(&self) -> &std::path::Path {
        &self.inner.home
    }

    fn entry(&self, name: &str) -> Arc<tokio::sync::Mutex<Entry>> {
        lock(&self.inner.entries)
            .entry(name.to_string())
            .or_default()
            .clone()
    }

    /// The link to `name`, opened if needed.
    async fn get(&self, name: &str) -> Result<Arc<Live>, Fail> {
        if name == this_computer() {
            return Err(Fail::Unknown(name.into()));
        }
        let c = self
            .computers()?
            .into_iter()
            .find(|c| c.name == name)
            .ok_or_else(|| Fail::Unknown(name.into()))?;
        let entry = self.entry(name);
        let mut e = entry.lock().await;
        if let Some(l) = &e.live {
            if l.computer == c {
                l.touch();
                return Ok(l.clone());
            }
            // The entry was changed in the file: a new link for it.
            e.retire();
        }
        if let Some((t, at)) = &e.failed
            && at.elapsed() < RETRY_AFTER
        {
            return Err(Fail::Down(t.clone()));
        }
        match self.open(&c).await {
            Ok(l) => {
                e.failed = None;
                e.live = Some(l.clone());
                Ok(l)
            }
            Err(t) => {
                let t = format!("{name}: {t}");
                e.failed = Some((t.clone(), Instant::now()));
                Err(Fail::Down(t))
            }
        }
    }

    async fn open(&self, c: &Computer) -> Result<Arc<Live>, String> {
        let link = self.inner.connector.connect(c).await?;
        let host = HeaderValue::from_str(&link.host)
            .map_err(|_| "the server's address is not valid".to_string())?;
        // ssh listens a moment after it starts.
        let end = Instant::now() + READY_WAIT;
        loop {
            if tokio::net::TcpStream::connect(("127.0.0.1", link.port))
                .await
                .is_ok()
            {
                break;
            }
            if Instant::now() >= end {
                return Err("the ssh tunnel did not open".into());
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        Ok(Arc::new(Live {
            computer: c.clone(),
            port: link.port,
            host,
            token: Mutex::new(link.token),
            used: Mutex::new(Instant::now()),
            streams: AtomicUsize::new(0),
            cancel: CancellationToken::new(),
            renewing: tokio::sync::Mutex::new(None),
            _keep: link.keep,
        }))
    }

    /// The remote refused `used` (the token a request was sent with): fetch the token
    /// again, one fetch at a time and at most once every [`RENEW_EVERY`]. Whether there is
    /// a newer token than `used` now.
    async fn renew(&self, l: &Live, used: &str) -> bool {
        let mut last = l.renewing.lock().await;
        if *lock(&l.token) != used {
            // Renewed by another request meanwhile.
            return true;
        }
        if last.is_some_and(|t| t.elapsed() < RENEW_EVERY) {
            return false;
        }
        *last = Some(Instant::now());
        match self.inner.connector.token(&l.computer).await {
            Ok(t) => {
                let mut old = lock(&l.token);
                let changed = *old != t;
                *old = t;
                changed
            }
            Err(_) => false,
        }
    }

    /// Close the link to `name`: its tunnel's ssh is killed and its streams end. Does not
    /// wait for a connect that is under way.
    pub async fn close(&self, name: &str) {
        let entry = lock(&self.inner.entries).remove(name);
        if let Some(entry) = entry {
            retire_soon(entry);
        }
    }

    /// Close every link; the server calls it when it stops.
    pub fn close_all(&self) {
        let all: Vec<_> = lock(&self.inner.entries).drain().collect();
        for (_, entry) in all {
            retire_soon(entry);
        }
    }

    /// The computers of the file and their links.
    pub fn states(&self) -> Result<Vec<State>, String> {
        let list = self.listed()?;
        Ok(list
            .into_iter()
            .map(|c| {
                let entry = lock(&self.inner.entries).get(&c.name).cloned();
                let (state, error) = match entry.as_ref().map(|e| e.try_lock()) {
                    None => ("idle", None),
                    Some(Err(_)) => ("connecting", None),
                    Some(Ok(e)) => match (&e.live, &e.failed) {
                        (Some(l), _) if l.computer == c => ("connected", None),
                        (_, Some((t, _))) => ("error", Some(t.clone())),
                        _ => ("idle", None),
                    },
                };
                State {
                    name: c.name.clone(),
                    ssh: c.ssh.clone().unwrap_or_default(),
                    state,
                    error,
                }
            })
            .collect())
    }

    /// How many links are open now (for tests and the idle check).
    pub fn open_count(&self) -> usize {
        lock(&self.inner.entries)
            .values()
            .filter(|e| e.try_lock().map(|e| e.live.is_some()).unwrap_or(true))
            .count()
    }

    /// Forward one request of the web page to `name`'s `/api/<rest>`. `rest` is the raw
    /// (still percent-encoded) path after `/proxy/`.
    pub async fn forward(
        &self,
        name: &str,
        method: Method,
        rest: &str,
        query: Option<&str>,
        headers: &HeaderMap,
        body: Body,
    ) -> Response {
        let Some(path) = upstream_path(&method, rest) else {
            return error(StatusCode::NOT_FOUND, "no such route on another computer");
        };
        let l = match self.get(name).await {
            Ok(l) => l,
            Err(f) => return f.response(),
        };
        let url = match query {
            Some(q) if !q.is_empty() => format!("http://127.0.0.1:{}{path}?{q}", l.port),
            _ => format!("http://127.0.0.1:{}{path}", l.port),
        };
        let mut pass = HeaderMap::new();
        for h in REQUEST_HEADERS {
            for v in headers.get_all(&h) {
                pass.append(h.clone(), v.clone());
            }
        }
        let length = headers
            .get(header::CONTENT_LENGTH)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.parse::<u64>().ok());
        let bodiless = length == Some(0)
            || (length.is_none()
                && !headers.contains_key(header::TRANSFER_ENCODING)
                && matches!(method, Method::GET | Method::HEAD | Method::DELETE));
        if let Some(n) = length {
            pass.insert(header::CONTENT_LENGTH, HeaderValue::from(n));
        }
        let used = lock(&l.token).clone();
        let send = |body: Option<Body>| {
            let mut h = pass.clone();
            h.insert(header::HOST, l.host.clone());
            h.insert(header::AUTHORIZATION, l.bearer());
            let client = if read_timeout(&method, &path) == READ_TIMEOUT {
                &self.inner.client
            } else {
                &self.inner.slow_client
            };
            let mut r = client.request(method.clone(), &url).headers(h);
            if let Some(b) = body {
                r = r.body(reqwest::Body::wrap_stream(b.into_data_stream()));
            }
            r.send()
        };
        let mut res = if bodiless {
            send(None).await
        } else {
            send(Some(body)).await
        };
        if let Ok(r) = &res
            && r.status() == reqwest::StatusCode::UNAUTHORIZED
        {
            // The remote's token was renewed: fetch it; a request without a body is sent
            // again, one with a body (already spent) is answered with a plain error.
            if self.renew(&l, &used).await && bodiless {
                res = send(None).await;
            }
        }
        let res = match res {
            Ok(r) => r,
            Err(e) => {
                let why = if e.is_connect() || e.is_request() {
                    format!(
                        "{name}: its server is not answering through the tunnel; is `millhouse serve` running there?"
                    )
                } else if e.is_timeout() {
                    format!("{name}: no answer in time")
                } else {
                    format!("{name}: the connection broke")
                };
                // The tunnel may be the broken part: a new one next time.
                self.drop_if_same(name, &l).await;
                return error(StatusCode::BAD_GATEWAY, &why);
            }
        };
        l.touch();
        if res.status() == reqwest::StatusCode::UNAUTHORIZED {
            // Never a 401 to the page: it would take it for its own token being wrong.
            return error(
                StatusCode::BAD_GATEWAY,
                &format!("{name} refused its token; try again"),
            );
        }
        let status = StatusCode::from_u16(res.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
        let mut out = HeaderMap::new();
        for h in RESPONSE_HEADERS {
            for v in res.headers().get_all(h.as_str()) {
                if let Ok(v) = HeaderValue::from_bytes(v.as_bytes()) {
                    out.append(h.clone(), v);
                }
            }
        }
        harden(&mut out, &method, &path);
        let guard = StreamGuard::new(&l);
        let stream = res
            .bytes_stream()
            .take_until(l.cancel.clone().cancelled_owned())
            .map(move |c| {
                let _ = &guard;
                c.map_err(std::io::Error::other)
            });
        let mut resp = Response::new(Body::from_stream(stream));
        *resp.status_mut() = status;
        *resp.headers_mut() = out;
        resp
    }

    async fn drop_if_same(&self, name: &str, l: &Arc<Live>) {
        let entry = self.entry(name);
        let mut e = entry.lock().await;
        if e.live.as_ref().is_some_and(|x| Arc::ptr_eq(x, l)) {
            e.retire();
        }
    }

    /// `GET /api/<rest>` of `name` as JSON, for the overview. The link is opened first
    /// (under its own limits); the request and its answer then get `limit`. Any answer but
    /// a 200 is its `error` text. The token stays in the link: no text here holds it.
    pub async fn fetch_json(
        &self,
        name: &str,
        rest: &str,
        limit: Duration,
    ) -> Result<serde_json::Value, String> {
        self.get(name).await.map_err(Fail::text)?;
        let late = || format!("{name}: no answer in time");
        let call = async {
            let res = self
                .forward(
                    name,
                    Method::GET,
                    rest,
                    None,
                    &HeaderMap::new(),
                    Body::empty(),
                )
                .await;
            let status = res.status();
            let body = axum::body::to_bytes(res.into_body(), REPLY_MAX)
                .await
                .map_err(|_| format!("{name}: the answer was cut off or too long"))?;
            if status != StatusCode::OK {
                let said = serde_json::from_slice::<serde_json::Value>(&body)
                    .ok()
                    .and_then(|v| v["error"].as_str().map(String::from));
                return Err(said.unwrap_or_else(|| format!("{name}: answered {status}")));
            }
            serde_json::from_slice(&body).map_err(|_| format!("{name}: the answer is not JSON"))
        };
        tokio::time::timeout(limit, call)
            .await
            .unwrap_or_else(|_| Err(late()))
    }

    /// `name`'s `/api/events` stream, for the overview. It ends when the link is closed and
    /// keeps the link from idling while it is read. Opening the link has its own limits;
    /// the answer then has to come within the fetch limit.
    pub async fn follow_events(&self, name: &str) -> Result<axum::body::BodyDataStream, String> {
        self.get(name).await.map_err(Fail::text)?;
        let mut h = HeaderMap::new();
        h.insert(
            header::ACCEPT,
            HeaderValue::from_static("text/event-stream"),
        );
        let res = tokio::time::timeout(
            self.inner.times.fetch_limit,
            self.forward(name, Method::GET, "events", None, &h, Body::empty()),
        )
        .await
        .map_err(|_| format!("{name}: no answer in time"))?;
        if res.status() != StatusCode::OK {
            let body = axum::body::to_bytes(res.into_body(), 64 << 10)
                .await
                .unwrap_or_default();
            let said = serde_json::from_slice::<serde_json::Value>(&body)
                .ok()
                .and_then(|v| v["error"].as_str().map(String::from));
            return Err(said.unwrap_or_else(|| format!("{name}: its event stream was refused")));
        }
        Ok(res.into_body().into_data_stream())
    }

    /// The link to `name` when one is open now; never opens one.
    async fn existing(&self, name: &str) -> Result<Arc<Live>, Fail> {
        let c = self
            .computers()?
            .into_iter()
            .find(|c| c.name == name && name != this_computer())
            .ok_or_else(|| Fail::Unknown(name.into()))?;
        let entry = lock(&self.inner.entries).get(name).cloned();
        let Some(entry) = entry else {
            return Err(Fail::Down(format!("{name}: not connected")));
        };
        let e = entry.lock().await;
        match &e.live {
            Some(l) if l.computer == c => {
                l.touch();
                Ok(l.clone())
            }
            _ => Err(Fail::Down(format!("{name}: not connected"))),
        }
    }

    /// Open the remote end of a terminal websocket: `nonce` is the one-time path the
    /// remote handed out. The error is a ready answer for the browser.
    pub async fn terminal(&self, name: &str, nonce: &str) -> Result<RemoteSocket, Box<Response>> {
        if !nonce_ok(nonce) {
            return Err(Box::new(error(
                StatusCode::NOT_FOUND,
                "unknown or expired terminal",
            )));
        }
        // Only a link that is open already: a nonce comes from a POST through the proxy,
        // which needs the token and opened it, so a request without the token never makes
        // this server start ssh.
        let l = self
            .existing(name)
            .await
            .map_err(|f| Box::new(f.response()))?;
        let mut req = format!("ws://127.0.0.1:{}/ws/terminal/{nonce}", l.port)
            .into_client_request()
            .map_err(|_| Box::new(error(StatusCode::BAD_GATEWAY, "bad terminal path")))?;
        // The remote checks Host; no Origin is sent (it is not a browser), so its Origin
        // check stays as it is. The nonce is the credential: no token goes with it.
        req.headers_mut().insert(header::HOST, l.host.clone());
        let tcp = tokio::net::TcpStream::connect(("127.0.0.1", l.port))
            .await
            .map_err(|_| {
                Box::new(error(
                    StatusCode::BAD_GATEWAY,
                    &format!("{name}: its server is not answering through the tunnel"),
                ))
            })?;
        let config = WebSocketConfig::default()
            .max_frame_size(Some(16 << 20))
            .max_message_size(Some(16 << 20));
        match tokio_tungstenite::client_async_with_config(req, tcp, Some(config)).await {
            Ok((ws, _)) => Ok(RemoteSocket {
                ws,
                _guard: StreamGuard::new(&l),
            }),
            Err(tung::Error::Http(r)) => {
                let code =
                    StatusCode::from_u16(r.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
                let code = if code == StatusCode::UNAUTHORIZED || code == StatusCode::FORBIDDEN {
                    // Its own nonce check: not this page's token.
                    StatusCode::NOT_FOUND
                } else {
                    StatusCode::BAD_GATEWAY
                };
                Err(Box::new(error(code, "unknown or expired terminal")))
            }
            Err(_) => Err(Box::new(error(
                StatusCode::BAD_GATEWAY,
                &format!("{name}: the terminal could not be opened"),
            ))),
        }
    }
}

/// The remote end of a proxied terminal; keeps its link from closing while it lives.
pub struct RemoteSocket {
    ws: tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>,
    _guard: StreamGuard,
}

impl RemoteSocket {
    /// Pump frames both ways between the browser's socket and the remote's until one
    /// closes. A close from the remote (with its code) reaches the browser.
    pub async fn bridge(self, mut local: crate::ws::Socket, local_max: usize) {
        let RemoteSocket {
            mut ws,
            _guard: guard,
        } = self;
        let cancel = guard.0.cancel.clone();
        loop {
            tokio::select! {
                () = cancel.cancelled() => {
                    let _ = ws
                        .close(Some(tung::protocol::CloseFrame {
                            code: CloseCode::Away,
                            reason: "".into(),
                        }))
                        .await;
                    drop(ws);
                    // The link goes now, not after the browser's close handshake.
                    drop(guard);
                    return crate::ws::close(local, 1001).await;
                }
                m = ws.next() => match m {
                    Some(Ok(Message::Close(f))) => {
                        let code = f.map_or(1000, |f| u16::from(f.code));
                        return crate::ws::close(local, code).await;
                    }
                    Some(Ok(m @ (Message::Binary(_) | Message::Text(_)))) => {
                        if local.send(m).await.is_err() {
                            let _ = ws.close(None).await;
                            return;
                        }
                    }
                    Some(Ok(_)) => {}
                    Some(Err(_)) | None => return crate::ws::close(local, 1011).await,
                },
                m = local.next() => match m {
                    Some(Ok(Message::Close(f))) => {
                        let _ = ws
                            .close(f.map(|f| tung::protocol::CloseFrame {
                                code: f.code,
                                reason: f.reason,
                            }))
                            .await;
                        return;
                    }
                    Some(Ok(m @ (Message::Binary(_) | Message::Text(_)))) => {
                        if m.len() > local_max {
                            let _ = ws.close(None).await;
                            return crate::ws::close(local, 1009).await;
                        }
                        if ws.send(m).await.is_err() {
                            return crate::ws::close(local, 1011).await;
                        }
                    }
                    Some(Ok(_)) => {}
                    Some(Err(tung::Error::Capacity(_))) => {
                        let _ = ws.close(None).await;
                        return crate::ws::close(local, 1009).await;
                    }
                    Some(Err(_)) | None => {
                        let _ = ws
                            .close(Some(tung::protocol::CloseFrame {
                                code: CloseCode::Away,
                                reason: "".into(),
                            }))
                            .await;
                        return;
                    }
                },
            }
        }
    }
}

/// Closes links that have been idle too long; ends with the [`Remotes`].
async fn janitor(inner: Weak<Inner>) {
    let every = {
        let Some(i) = inner.upgrade() else { return };
        (i.times.idle / 4).clamp(Duration::from_millis(10), Duration::from_secs(30))
    };
    loop {
        tokio::time::sleep(every).await;
        let Some(i) = inner.upgrade() else { return };
        // A computer removed or changed by hand, by the CLI or by the terminal app: its link
        // closes too (a file that cannot be read changes nothing).
        let listed = load(&i.home).ok();
        let entries: Vec<_> = lock(&i.entries).values().cloned().collect();
        for entry in entries {
            let Ok(mut e) = entry.try_lock() else {
                continue;
            };
            let stale = e.live.as_ref().is_some_and(|l| {
                let idle = l.streams.load(Ordering::SeqCst) == 0
                    && lock(&l.used).elapsed() >= i.times.idle;
                let gone = listed
                    .as_ref()
                    .is_some_and(|v| !v.iter().any(|c| *c == l.computer));
                idle || gone
            });
            if stale {
                e.retire();
            }
        }
    }
}

/// A terminal nonce as the remote hands it out: a short plain word.
fn nonce_ok(n: &str) -> bool {
    (1..=128).contains(&n.len())
        && n.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
}

/// `%XX` decoded; None for a bad escape or text that is not UTF-8.
fn decode(seg: &str) -> Option<String> {
    let b = seg.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            let hex = std::str::from_utf8(b.get(i + 1..i + 3)?).ok()?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// Every byte but the unreserved ones as `%XX`.
pub(crate) fn encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// The decoded segments of a raw path, or None when any is empty, `.`, `..`, or holds a
/// `/`, a `\` or a control character once decoded.
pub fn segments(raw: &str) -> Option<Vec<String>> {
    raw.split('/')
        .map(|s| {
            let d = decode(s)?;
            let bad = d.is_empty()
                || d == "."
                || d == ".."
                || d.chars().any(|c| c == '/' || c == '\\' || c.is_control());
            (!bad).then_some(d)
        })
        .collect()
}

/// Whether the web page may call `method /api/<segs>` on another computer: the routes of
/// the board it uses. `*` is any one segment.
pub fn allowed(method: &Method, segs: &[String]) -> bool {
    use Method as M;
    const RULES: &[(&[&str], &str)] = &[
        (&["tickets"], "GET POST"),
        (&["tickets", "*", "*"], "GET PATCH"),
        (&["tickets", "*", "*", "status"], "POST"),
        (&["tickets", "*", "*", "queue"], "POST"),
        (&["tickets", "*", "*", "unqueue"], "POST"),
        (&["tickets", "*", "*", "comments"], "POST"),
        (&["tickets", "*", "*", "answer"], "POST"),
        (&["tickets", "*", "*", "next"], "POST"),
        (&["tickets", "*", "*", "ask-before"], "POST"),
        (&["tickets", "*", "*", "terminal"], "POST"),
        (&["tickets", "*", "*", "message"], "POST"),
        (&["tickets", "*", "*", "pane-image"], "POST"),
        (&["tickets", "*", "*", "plan"], "GET"),
        (&["tickets", "*", "*", "live"], "GET"),
        (&["tickets", "*", "*", "runs"], "GET"),
        (&["tickets", "*", "*", "runs", "*", "*"], "GET"),
        (&["tickets", "*", "*", "attachments"], "POST"),
        (&["tickets", "*", "*", "attachments", "*"], "GET DELETE"),
        (&["contexts"], "GET POST"),
        (&["contexts", "*"], "GET PUT DELETE"),
        (&["contexts", "*", "field"], "PUT"),
        (&["projects"], "GET POST"),
        (&["projects", "existing"], "POST"),
        (&["projects", "*"], "DELETE"),
        (&["projects", "*", "removal"], "GET"),
        (&["projects", "*", "agent-setup"], "POST"),
        (&["projects", "*", "github-token"], "POST"),
        (&["projects", "*", "playbook"], "GET PUT"),
        (&["projects", "*", "toolchains"], "GET PUT"),
        (&["projects", "*", "image"], "GET POST"),
        (&["events"], "GET"),
        (&["runner"], "GET"),
        (&["claude-token", "check"], "POST"),
        (&["usage"], "GET"),
        (&["mcp", "calls"], "GET"),
        (&["cost", "today"], "GET"),
    ];
    let m = match *method {
        M::GET => "GET",
        M::POST => "POST",
        M::PATCH => "PATCH",
        M::PUT => "PUT",
        M::DELETE => "DELETE",
        _ => return false,
    };
    RULES.iter().any(|(pat, methods)| {
        pat.len() == segs.len()
            && pat
                .iter()
                .zip(segs)
                .all(|(p, s)| *p == "*" || *p == s.as_str())
            && methods.split(' ').any(|x| x == m)
    })
}

/// Headers set here on every proxied answer, whatever the remote sent: nothing from another
/// computer is ever sniffed or run as a page of this origin, and an attachment is always a
/// download.
fn harden(h: &mut HeaderMap, method: &Method, path: &str) {
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    h.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static("sandbox; default-src 'none'"),
    );
    let segs: Vec<&str> = path.split('/').collect();
    // ["", "api", "tickets", p, n, "attachments", name]
    let attachment = *method == Method::GET && segs.len() == 7 && segs[5] == "attachments";
    if attachment
        && !h
            .get(header::CONTENT_DISPOSITION)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| {
                v.trim_start()
                    .to_ascii_lowercase()
                    .starts_with("attachment")
            })
    {
        h.insert(
            header::CONTENT_DISPOSITION,
            HeaderValue::from_static("attachment"),
        );
    }
}

/// How long a proxied answer may be silent. Event streams send a keep-alive every 15 s.
pub const READ_TIMEOUT: Duration = Duration::from_secs(120);

/// The silence allowed on the Claude token check: an owner's recheck waits for a check
/// under way, then runs its own, each a sandbox list and the smoke test (osh calls of
/// `CALL_TIMEOUT` at most).
const SLOW_READ_TIMEOUT: Duration =
    Duration::from_secs(4 * crate::osh::CALL_TIMEOUT.as_secs() + 60);

/// How long the answer to `method path` (the upstream `/api/...` path) may be silent.
pub fn read_timeout(method: &Method, path: &str) -> Duration {
    if *method == Method::POST && path == "/api/claude-token/check" {
        SLOW_READ_TIMEOUT
    } else {
        READ_TIMEOUT
    }
}

/// `/api/<rest>` with each segment checked and encoded again, when the route is allowed.
pub fn upstream_path(method: &Method, rest: &str) -> Option<String> {
    let segs = segments(rest)?;
    if !allowed(method, &segs) {
        return None;
    }
    Some(format!(
        "/api/{}",
        segs.iter().map(|s| encode(s)).collect::<Vec<_>>().join("/")
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_silent_overview_stream_is_dropped_within_three_keep_alives() {
        // a remote's event stream sends a keep-alive every 15 s (axum's default)
        let keep_alive = Duration::from_secs(15);
        let silence = Times::default().backoff.idle;
        assert!(
            silence > 2 * keep_alive && silence < 3 * keep_alive,
            "{silence:?}"
        );
    }

    #[test]
    fn paths_are_checked_and_encoded_again() {
        let g = Method::GET;
        assert_eq!(
            upstream_path(&g, "tickets").as_deref(),
            Some("/api/tickets")
        );
        assert_eq!(
            upstream_path(&g, "tickets/bob/T-0001/attachments/a%20b.png").as_deref(),
            Some("/api/tickets/bob/T-0001/attachments/a%20b.png")
        );
        assert_eq!(
            upstream_path(&g, "tickets/b%6Fb/T-0001").as_deref(),
            Some("/api/tickets/bob/T-0001")
        );
        for bad in [
            "",
            "/tickets",
            "tickets/",
            "tickets//x",
            "../tickets",
            "tickets/..",
            "tickets/%2e%2e/T-1",
            "tickets/a%2Fb/T-1",
            "tickets/a%5Cb/T-1",
            "tickets/a%00b/T-1",
            "tickets/a%zzb/T-1",
            "tickets/a%2",
            "tickets/%ff/T-1",
            "shutdown",
            "mcp",
            "computers/mini/proxy/tickets",
            "computers",
            "computers/x",
            "tickets/a/b/c/d/e/f/g",
            "http://evil/tickets",
            "@evil/tickets",
        ] {
            assert_eq!(upstream_path(&g, bad), None, "{bad}");
        }
    }

    #[test]
    fn methods_are_part_of_the_rule() {
        assert!(upstream_path(&Method::POST, "tickets/a/T-1/queue").is_some());
        assert!(upstream_path(&Method::GET, "tickets/a/T-1/queue").is_none());
        assert!(upstream_path(&Method::DELETE, "tickets").is_none());
        assert!(upstream_path(&Method::PUT, "projects/a/playbook").is_some());
        assert!(upstream_path(&Method::GET, "contexts").is_some());
        assert!(upstream_path(&Method::GET, "contexts/work").is_some());
        assert!(upstream_path(&Method::PUT, "contexts/work").is_some());
        assert!(upstream_path(&Method::PUT, "contexts/work/field").is_some());
        assert!(upstream_path(&Method::GET, "contexts/work/field").is_none());
        assert!(upstream_path(&Method::DELETE, "contexts/work").is_some());
        assert!(upstream_path(&Method::PUT, "contexts").is_none());
        assert!(upstream_path(&Method::POST, "contexts/work").is_none());
        assert!(upstream_path(&Method::GET, "projects/a/toolchains").is_some());
        assert!(upstream_path(&Method::PUT, "projects/a/toolchains").is_some());
        assert!(upstream_path(&Method::POST, "projects/a/toolchains").is_none());
        assert!(upstream_path(&Method::DELETE, "projects/a/toolchains").is_none());
        assert!(upstream_path(&Method::GET, "projects/a/image").is_some());
        assert!(upstream_path(&Method::POST, "projects/a/image").is_some());
        assert!(upstream_path(&Method::PUT, "projects/a/image").is_none());
        assert!(upstream_path(&Method::DELETE, "projects/a/image").is_none());
        assert!(upstream_path(&Method::POST, "claude-token/check").is_some());
        assert!(upstream_path(&Method::GET, "claude-token/check").is_none());
        assert!(upstream_path(&Method::OPTIONS, "tickets").is_none());
        assert!(upstream_path(&Method::POST, "events").is_none());
    }

    #[test]
    fn the_token_check_route_waits_longer_than_a_check_can_take() {
        // A recheck waits for a check under way (a sandbox list, then the smoke test),
        // then runs its own: four osh calls at most.
        let worst = 4 * crate::osh::CALL_TIMEOUT;
        assert!(read_timeout(&Method::POST, "/api/claude-token/check") > worst);
        assert_eq!(read_timeout(&Method::GET, "/api/tickets"), READ_TIMEOUT);
        assert_eq!(
            read_timeout(&Method::GET, "/api/claude-token/check"),
            READ_TIMEOUT
        );
    }

    #[test]
    fn nonces_are_plain_words() {
        assert!(nonce_ok("abcDEF-012_x"));
        for bad in ["", "a/b", "..", "a b", "a%2Fb", &"x".repeat(129)] {
            assert!(!nonce_ok(bad), "{bad}");
        }
    }

    #[test]
    fn encode_keeps_unreserved_only() {
        assert_eq!(encode("a b/c?d#e%f"), "a%20b%2Fc%3Fd%23e%25f");
        assert_eq!(decode(&encode("ü x")).unwrap(), "ü x");
    }
}
