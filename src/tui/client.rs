//! The terminal app's client of the local server: plain calls (`Api`) and two streams that
//! reconnect (`spawn_events`, `spawn_live`).
//!
//! The token is read from `<home>/token` and goes only into one `Authorization` header
//! (marked sensitive); it is in no URL, no argument list, no error text and no `Debug`
//! output. Requests go straight to 127.0.0.1: no proxy, no redirect.

use crate::computers::overview::Summary;
use crate::computers::this_computer;
use crate::live::Event as LiveEvent;
use crate::store::{NewTicket, TicketPatch};
use crate::ticket::{Status, Ticket};
use crate::ticket_id::TicketId;
use crate::transcripts::RunInfo;
use reqwest::header::{ACCEPT, AUTHORIZATION, HOST, HeaderMap, HeaderValue};
use serde::de::DeserializeOwned;
use serde_json::Value;
use std::io;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio_stream::StreamExt;

pub const DEFAULT_PORT: u16 = 7878;
/// A plain call must finish within this.
const CALL_WAIT: Duration = Duration::from_secs(30);
/// A message to the agent: longer than the server's longest wait for it, so the reply
/// (sent or not) is seen rather than a timeout.
pub const MESSAGE_WAIT: Duration = Duration::from_secs(180);
/// Creating a repository runs `gh` on the server, which has its own 60 second limit.
const PROJECT_WAIT: Duration = Duration::from_secs(90);
/// The server allows 1200 s (`agent_sync_secs`) to sync the project's sandbox; 3600 s leaves
/// a margin so the real row message is not lost to a client timeout.
const AGENT_SETUP_WAIT: Duration = Duration::from_secs(3600);
/// A Claude token check (or a store, then a check): the server waits for a check under way,
/// then runs its own, each a sandbox list and the smoke test (osh calls of 120 s at most);
/// the same limit as the board proxy's for it.
const CLAUDE_TOKEN_WAIT: Duration = Duration::from_secs(4 * 120 + 60);
/// A Claude token store: osh's options (120 s), the pre-check (60 s), the update (60 s),
/// the recheck (4 x 120 s) and a store ahead of it (120 s of that) outlast any check, so a
/// stored token never reads as a timeout.
const CLAUDE_TOKEN_STORE_WAIT: Duration =
    Duration::from_secs(120 + crate::claude_precheck::PRECHECK_SECS + 60 + 4 * 120 + 120);
/// A project removal on the server (stopping agents, deleting the sandbox and files).
/// The most a plain reply may hold.
const REPLY_MAX: usize = 32 << 20;
/// The most one SSE line or event may hold before the stream is given up and reopened.
const SSE_MAX: usize = 4 << 20;

/// The port `serve` listens on: `port` in `<home>/config.toml`, else the default. Reads
/// only; a missing file is the default.
pub fn server_port(home: &Path) -> io::Result<u16> {
    let text = match std::fs::read_to_string(home.join("config.toml")) {
        Ok(t) => t,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(DEFAULT_PORT),
        Err(e) => return Err(e),
    };
    let table: toml::Table = text.parse().map_err(io::Error::other)?;
    match table.get("port") {
        None => Ok(DEFAULT_PORT),
        Some(v) => v
            .as_integer()
            .and_then(|n| u16::try_from(n).ok())
            .ok_or_else(|| io::Error::other("config.toml: port is not a valid port")),
    }
}

/// The server token, from `<home>/token`, trimmed.
pub fn server_token(home: &Path) -> io::Result<String> {
    let token = std::fs::read_to_string(home.join("token")).map_err(|e| {
        io::Error::new(
            e.kind(),
            format!("no token at {}: {e}", home.join("token").display()),
        )
    })?;
    let token = token.trim();
    if token.is_empty() || token.chars().any(char::is_control) {
        return Err(io::Error::other("the token file is empty or malformed"));
    }
    Ok(token.to_string())
}

/// The port and token of the server of the millhouse home.
pub fn local() -> io::Result<(u16, String)> {
    let home = crate::config::default_home()?;
    Ok((server_port(&home)?, server_token(&home)?))
}

/// A refused or failed call. `status` is the HTTP status when the server answered;
/// `message` is the server's `error` text or a short word for what went wrong in
/// transport. Never holds the token or the URL.
#[derive(Debug, Clone, PartialEq)]
pub struct ApiErr {
    pub status: Option<u16>,
    pub message: String,
}

impl std::fmt::Display for ApiErr {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ApiErr {}

/// The server's answer to `POST /api/tickets/{id}/pane-image`.
#[derive(serde::Deserialize)]
struct PaneImageReply {
    path: String,
}

/// The server's answer to `POST /api/tickets/{id}/terminal`.
#[derive(serde::Deserialize)]
struct TerminalReply {
    path: String,
}

/// The server's answer to `POST /api/tickets/{id}/next`.
#[derive(serde::Deserialize)]
struct HandBackReply {
    handed_back: String,
}

impl ApiErr {
    fn local(message: impl Into<String>) -> ApiErr {
        ApiErr {
            status: None,
            message: message.into(),
        }
    }
}

/// What a transport error says, without reqwest's text (which names the URL).
const TIMEOUT_TEXT: &str = "the server did not answer in time";

/// A removal call that timed out: the server may still be finishing it.
fn removal_timeout(e: ApiErr, project: &str) -> ApiErr {
    if e.status.is_none() && e.message == TIMEOUT_TEXT {
        ApiErr {
            status: None,
            message: crate::projects::removal_timeout_note(project),
        }
    } else {
        e
    }
}

fn transport_text(e: &reqwest::Error) -> String {
    if e.is_timeout() {
        TIMEOUT_TEXT.into()
    } else if e.is_connect() {
        "server not reachable".into()
    } else if e.is_body() || e.is_decode() {
        "the server's reply could not be read".into()
    } else {
        "the request to the server failed".into()
    }
}

/// The data of a `changed` event after a move.
#[derive(Debug, serde::Deserialize)]
struct TicketMove {
    from: String,
    to: String,
}

/// What reaches the UI loop from the streams.
// A message is moved through the channel and applied, not kept: the size gap (a call's
// ticket in `Called`) is fine.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq)]
pub enum Msg {
    /// The board changed: reload.
    Changed,
    /// A ticket moved to another project and so has a new name.
    Moved { from: String, to: String },
    /// An event of a ticket's run; `job` is the job whose events these are, once known.
    Live {
        ticket: String,
        event: LiveEvent,
        job: Option<String>,
    },
    /// A stream is lost and being reopened. `what` is `events` or `live <ticket>`.
    StreamDown { what: String },
    /// A stream that was down is back.
    StreamUp { what: String },
    /// A slow action (adding a project, opening tmux) finished: `Ok` is a note to show
    /// (possibly empty), `Err` the reason it failed.
    Done {
        kind: DoneKind,
        result: Result<String, String>,
    },
    /// The status of one computer for the MCP panel (`calls`: the board computer's recent
    /// calls, when they could be read).
    McpStatus {
        computer: String,
        state: super::mcp_panel::BlockState,
        calls: Option<Vec<Value>>,
    },
    /// Something happened to a ticket's session pane connection.
    Pane {
        ticket: String,
        /// The connection it comes from (see `Pane::begin`).
        conn: u64,
        ev: super::pane::PaneEv,
    },
    /// A step of pasting the clipboard into a ticket's session (see `actions::PasteStep`).
    PanePaste {
        ticket: String,
        step: super::actions::PasteStep,
    },
    /// The add computer form's check is done: what it found and whether the computer was
    /// saved, or why nothing could be tried (a bad field, the file).
    ComputerCheck {
        name: String,
        result: Result<(crate::computers::check::Check, bool), String>,
    },
    /// A page of the saved step the reader shows: `Ok` is the events and the `after` for
    /// the next page when more remain.
    ReaderPage {
        ticket: String,
        started: String,
        file: String,
        after: u64,
        result: Result<(Vec<LiveEvent>, Option<u64>), String>,
    },
    /// What this Mac's server knows of a computer changed: `Some(name)` for one computer,
    /// `None` for every one of them (the overview stream was (re)connected).
    ComputerChanged { computer: Option<String> },
    /// The overview of every computer, as this Mac's server built it.
    Overview(Vec<Summary>),
    /// A board load (`run::load_board`) ended.
    Loaded(Box<super::run::Loaded>),
    /// A fetch of what the selected ticket's or project's screens need ended.
    Fetched(super::run::Fetched),
    /// A call a key asked for ended (see `actions::called`). `gen` is the board's
    /// generation when the call was made.
    Called {
        r#gen: u64,
        call: super::actions::Call,
        result: Result<super::actions::CallOk, ApiErr>,
    },
}

/// Which slow action a [`Msg::Done`] ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DoneKind {
    Project,
    /// `R`: the Claude setup refresh; its text is what to flash.
    Refresh,
    Tmux,
    /// `serve --detach` on the board's computer.
    Server,
    /// A command of the MCP panel; its text starts with the computer's name and a newline
    /// (see `mcp_panel::done_text`).
    Mcp,
    /// Storing the GitHub token; its text is what to flash.
    Token,
    /// Storing a pasted Claude token, then its check; its text is the server's answer
    /// (JSON).
    ClaudeTokenStored,
    /// A Claude token check (`r`); its text is the server's answer (JSON).
    ClaudeTokenChecked,
    /// A project removal; its text is the project's name.
    Remove,
    /// A computer taken off `computers.toml`; its text is the computer's name.
    ComputerRemoved,
}

pub use crate::backoff::Backoff;

/// The server's API for the terminal app. Cheap to clone.
#[derive(Clone)]
pub struct Api {
    port: u16,
    /// The default headers: the `Authorization` one (sensitive), and `Host` when set.
    headers: HeaderMap,
    http: reqwest::Client,
    /// No total time limit: streams live as long as they live.
    streams: reqwest::Client,
    /// The computer whose server calls go to through this Mac's relay (its name and the
    /// name percent encoded); `None` for this Mac.
    relay: Option<(String, String)>,
    /// How long a plain `get` may take.
    call_wait: Duration,
}

impl std::fmt::Debug for Api {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Api").field("port", &self.port).finish()
    }
}

fn file_name_ok(s: &str) -> bool {
    !s.is_empty()
        && !s.starts_with('.')
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

/// A full ticket name, or a local error (a bare `T-0001` says to give the project).
fn check_id(id: &str) -> Result<TicketId, ApiErr> {
    id.parse::<TicketId>()
        .map_err(|e| ApiErr::local(e.to_string()))
}

impl Api {
    pub fn new(port: u16, token: String) -> Api {
        let mut headers = HeaderMap::new();
        // A token with characters a header cannot hold is sent as nothing: the server
        // answers 401, which is the honest result.
        if let Ok(mut v) = HeaderValue::from_str(&format!("Bearer {token}")) {
            v.set_sensitive(true);
            headers.insert(AUTHORIZATION, v);
        }
        Api::with_headers(port, headers)
    }

    fn with_headers(port: u16, headers: HeaderMap) -> Api {
        let build = |timeout: Option<Duration>| {
            let mut b = reqwest::Client::builder()
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .connect_timeout(Duration::from_secs(5))
                .default_headers(headers.clone());
            if let Some(t) = timeout {
                b = b.timeout(t);
            }
            b.build().expect("an HTTP client with these settings")
        };
        Api {
            port,
            http: build(Some(CALL_WAIT)),
            streams: build(None),
            headers,
            relay: None,
            call_wait: CALL_WAIT,
        }
    }

    /// The same, with a plain `get` limited to `wait` (the product limit is `CALL_WAIT`).
    pub fn with_call_wait(mut self, wait: Duration) -> Api {
        self.call_wait = wait;
        self
    }

    /// The same port, token and clients, reaching computer `name` through this Mac's
    /// server. This Mac is a plain copy.
    pub fn for_computer(&self, name: &str) -> Api {
        let mut api = self.clone();
        api.relay = (name != this_computer())
            .then(|| (name.to_string(), crate::computers::remotes::encode(name)));
        api
    }

    /// The computer calls are relayed to; `None` for this Mac.
    pub fn computer(&self) -> Option<&str> {
        self.relay.as_ref().map(|(name, _)| name.as_str())
    }

    /// For a forwarded port: the `Host` header names `host_port` (the port the server
    /// checks) while the URL keeps the real one.
    pub fn with_host_port(self, host_port: u16) -> Api {
        let mut headers = self.headers;
        if let Ok(v) = HeaderValue::from_str(&format!("127.0.0.1:{host_port}")) {
            headers.insert(HOST, v);
        }
        Api::with_headers(self.port, headers)
    }

    /// The URL of `path`. Through the relay `/api/<rest>` becomes
    /// `/api/computers/<name>/proxy/<rest>`, except `/api/computers...` and
    /// `/api/overview...`, which are this Mac's own (the web page's `apiPath` rule).
    fn url(&self, path: &str) -> String {
        let local = path.starts_with("/api/computers") || path.starts_with("/api/overview");
        let path = match (&self.relay, path.strip_prefix("/api/")) {
            (Some((_, enc)), Some(rest)) if !local => {
                format!("/api/computers/{enc}/proxy/{rest}")
            }
            _ => path.to_string(),
        };
        format!("http://127.0.0.1:{}{path}", self.port)
    }

    /// The websocket URL for the terminal path the server gave: only `/ws/terminal/<nonce>`
    /// is taken, and the host and port are always ours.
    pub fn ws_url(&self, path: &str) -> Result<String, ApiErr> {
        let nonce = path
            .strip_prefix("/ws/terminal/")
            .filter(|n| {
                (1..=128).contains(&n.len())
                    && n.bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
            })
            .ok_or_else(|| ApiErr::local("the server answered an unexpected terminal path"))?;
        Ok(match &self.relay {
            Some((_, enc)) => format!(
                "ws://127.0.0.1:{}/ws/computers/{enc}/terminal/{nonce}",
                self.port
            ),
            None => format!("ws://127.0.0.1:{}/ws/terminal/{nonce}", self.port),
        })
    }

    /// The overview of every computer (always this Mac's server's own, never relayed).
    pub async fn overview(&self) -> Result<Vec<Summary>, ApiErr> {
        self.get("/api/overview").await
    }

    async fn call<T: DeserializeOwned>(
        &self,
        method: reqwest::Method,
        path: &str,
        body: Option<&Value>,
        wait: Duration,
    ) -> Result<T, ApiErr> {
        let mut req = self.http.request(method, self.url(path)).timeout(wait);
        if let Some(b) = body {
            req = req.json(b);
        }
        let res = req.send().await.map_err(|e| ApiErr {
            status: None,
            message: transport_text(&e),
        })?;
        let code = res.status().as_u16();
        let mut buf: Vec<u8> = Vec::new();
        let mut body = Box::pin(res.bytes_stream());
        while let Some(chunk) = body.next().await {
            let chunk = chunk.map_err(|e| ApiErr {
                status: Some(code),
                message: transport_text(&e),
            })?;
            if buf.len() + chunk.len() > REPLY_MAX {
                return Err(ApiErr {
                    status: Some(code),
                    message: "the server's reply is too large".into(),
                });
            }
            buf.extend_from_slice(&chunk);
        }
        if (200..300).contains(&code) {
            return serde_json::from_slice(&buf).map_err(|_| ApiErr {
                status: Some(code),
                message: "the server's reply is not what was expected".into(),
            });
        }
        let message = serde_json::from_slice::<Value>(&buf)
            .ok()
            .and_then(|v| v["error"].as_str().map(str::to_string))
            .unwrap_or_else(|| format!("HTTP {code}"));
        Err(ApiErr {
            status: Some(code),
            message,
        })
    }

    async fn get<T: DeserializeOwned>(&self, path: &str) -> Result<T, ApiErr> {
        self.call(reqwest::Method::GET, path, None, self.call_wait)
            .await
    }

    async fn post<T: DeserializeOwned>(
        &self,
        path: &str,
        body: Option<&Value>,
        wait: Duration,
    ) -> Result<T, ApiErr> {
        self.call(reqwest::Method::POST, path, body, wait).await
    }

    /// The tickets that could be read. The server's list also holds entries for broken
    /// ticket files (`kind: broken`); those are left out.
    pub async fn tickets(&self) -> Result<Vec<Ticket>, ApiErr> {
        let entries: Vec<Value> = self.get("/api/tickets").await?;
        let mut out = Vec::new();
        for mut e in entries {
            match e["kind"].as_str() {
                Some("ok") => out.push(serde_json::from_value(e["ticket"].take()).map_err(
                    |_| ApiErr {
                        status: Some(200),
                        message: "the server's reply is not what was expected".into(),
                    },
                )?),
                Some("broken") => {}
                _ => {
                    return Err(ApiErr {
                        status: Some(200),
                        message: "the server's reply is not what was expected".into(),
                    });
                }
            }
        }
        Ok(out)
    }

    pub async fn projects(&self) -> Result<Vec<Value>, ApiErr> {
        self.get("/api/projects").await
    }

    pub async fn runner(&self) -> Result<Value, ApiErr> {
        self.get("/api/runner").await
    }

    pub async fn plan(&self, id: &str) -> Result<Value, ApiErr> {
        let tid = check_id(id)?;
        self.get(&format!("{}/plan", tid.api_path())).await
    }

    /// The server's recent MCP tool calls, newest first.
    pub async fn mcp_calls(&self) -> Result<Vec<Value>, ApiErr> {
        self.get("/api/mcp/calls").await
    }

    pub async fn cost_today(&self) -> Result<Value, ApiErr> {
        self.get("/api/cost/today").await
    }

    pub async fn usage(&self) -> Result<Value, ApiErr> {
        self.get("/api/usage").await
    }

    pub async fn answer(&self, id: &str, text: &str) -> Result<Ticket, ApiErr> {
        let tid = check_id(id)?;
        let body = serde_json::json!({ "text": text });
        self.post(
            &format!("{}/answer", tid.api_path()),
            Some(&body),
            CALL_WAIT,
        )
        .await
    }

    /// Upload a pasted image (its bytes) to the ticket's attachments share; answers its
    /// path in the sandbox.
    pub async fn pane_image(&self, id: &str, image: &[u8]) -> Result<String, ApiErr> {
        use base64::Engine;
        let tid = check_id(id)?;
        let body = serde_json::json!({ "image": {
            "data": base64::engine::general_purpose::STANDARD.encode(image) } });
        let reply: PaneImageReply = self
            .post(
                &format!("{}/pane-image", tid.api_path()),
                Some(&body),
                MESSAGE_WAIT,
            )
            .await?;
        Ok(reply.path)
    }

    /// Ask for a terminal bridge of the ticket's session at `size` (`cols`, `rows`): the
    /// websocket path, good for one connection within 30 s. With `start` false a session
    /// that is not running is not started: the server answers 410 instead.
    pub async fn open_terminal_with(
        &self,
        id: &str,
        size: (u16, u16),
        start: bool,
    ) -> Result<String, ApiErr> {
        let tid = check_id(id)?;
        let body = serde_json::json!({ "cols": size.0, "rows": size.1, "start": start });
        let r: TerminalReply = self
            .post(
                &format!("{}/terminal", tid.api_path()),
                Some(&body),
                CALL_WAIT,
            )
            .await?;
        Ok(r.path)
    }

    /// The `Host` header set for a forwarded port (see `with_host_port`), for a websocket
    /// request that must name the port the server checks.
    pub fn host_header(&self) -> Option<HeaderValue> {
        self.headers.get(HOST).cloned()
    }

    /// Hand the steered session back to the pipeline (`/next`): `typed` when `/next` went
    /// into an idle session, `cleared` when a busy one gets the next step at its stop.
    pub async fn hand_back(&self, id: &str) -> Result<String, ApiErr> {
        let tid = check_id(id)?;
        let r: HandBackReply = self
            .post(&format!("{}/next", tid.api_path()), None, CALL_WAIT)
            .await?;
        Ok(r.handed_back)
    }

    /// Whether the ticket's agent is in the middle of a turn.
    pub async fn turn(&self, id: &str) -> Result<crate::runner_state::Turn, ApiErr> {
        let tid = check_id(id)?;
        self.get(&format!("{}/turn", tid.api_path())).await
    }

    /// Switch the ticket's "ask before each step" on or off.
    pub async fn ask_before(&self, id: &str, on: bool) -> Result<(), ApiErr> {
        let tid = check_id(id)?;
        let body = serde_json::json!({ "on": on });
        let _: Value = self
            .post(
                &format!("{}/ask-before", tid.api_path()),
                Some(&body),
                CALL_WAIT,
            )
            .await?;
        Ok(())
    }

    pub async fn set_status(&self, id: &str, status: Status) -> Result<Ticket, ApiErr> {
        let tid = check_id(id)?;
        let body = serde_json::json!({ "status": status });
        self.post(
            &format!("{}/status", tid.api_path()),
            Some(&body),
            CALL_WAIT,
        )
        .await
    }

    pub async fn queue(&self, id: &str) -> Result<Ticket, ApiErr> {
        let tid = check_id(id)?;
        self.post(&format!("{}/queue", tid.api_path()), None, CALL_WAIT)
            .await
    }

    pub async fn unqueue(&self, id: &str) -> Result<Ticket, ApiErr> {
        let tid = check_id(id)?;
        self.post(&format!("{}/unqueue", tid.api_path()), None, CALL_WAIT)
            .await
    }

    pub async fn patch(&self, id: &str, p: &TicketPatch) -> Result<Ticket, ApiErr> {
        let tid = check_id(id)?;
        let body = serde_json::to_value(p).map_err(|_| ApiErr::local("bad ticket change"))?;
        self.call(
            reqwest::Method::PATCH,
            &tid.api_path(),
            Some(&body),
            CALL_WAIT,
        )
        .await
    }

    pub async fn create(&self, n: &NewTicket) -> Result<Ticket, ApiErr> {
        let body = serde_json::to_value(n).map_err(|_| ApiErr::local("bad new ticket"))?;
        self.post("/api/tickets", Some(&body), CALL_WAIT).await
    }

    /// Make a project with a new repository.
    pub async fn create_project(&self, p: &Value) -> Result<Value, ApiErr> {
        self.post("/api/projects", Some(p), PROJECT_WAIT).await
    }

    /// The project's playbook file as the server shows it.
    pub async fn playbook(&self, project: &str) -> Result<crate::playbooks::PlaybookView, ApiErr> {
        if !file_name_ok(project) {
            return Err(ApiErr::local(format!("not a project name: {project}")));
        }
        self.get(&format!("/api/projects/{project}/playbook")).await
    }

    /// Save the project's playbook text; a text the server's check refuses comes back as the
    /// error, its reason as the message.
    pub async fn save_playbook(
        &self,
        project: &str,
        text: &str,
    ) -> Result<crate::playbooks::PlaybookView, ApiErr> {
        if !file_name_ok(project) {
            return Err(ApiErr::local(format!("not a project name: {project}")));
        }
        let body = serde_json::json!({ "text": text });
        self.call(
            reqwest::Method::PUT,
            &format!("/api/projects/{project}/playbook"),
            Some(&body),
            PROJECT_WAIT,
        )
        .await
    }

    /// Bring the owner's Claude setup up to date in the project's sandbox. The server
    /// answers one row (`sandbox`, `context`, `message`), none when the sandbox does not
    /// exist yet; it can take minutes.
    pub async fn refresh_agent_setup(&self, project: &str) -> Result<Vec<Value>, ApiErr> {
        if !file_name_ok(project) {
            return Err(ApiErr::local(format!("not a project name: {project}")));
        }
        let path = format!("/api/projects/{project}/agent-setup");
        self.post(&path, None, AGENT_SETUP_WAIT).await
    }

    /// Store the project's GitHub token (checked and put in osh by the server) and queue
    /// its blocked tickets. The answer is `{"queued": [...], "not_queued": [...]}`. The
    /// token is only in the request body; no error text of this client carries it.
    pub async fn store_github_token(&self, project: &str, token: &str) -> Result<Value, ApiErr> {
        if !file_name_ok(project) {
            return Err(ApiErr::local(format!("not a project name: {project}")));
        }
        let body = serde_json::json!({ "token": token });
        let path = format!("/api/projects/{project}/github-token");
        self.post(&path, Some(&body), PROJECT_WAIT).await
    }

    /// Store a token pasted for the Claude provider `provider` (osh's credential, set by
    /// the server) once the server's pre-check accepted it (`unchecked`: without the
    /// pre-check, the owner's "store anyway"), then check it; the answer is `{state,
    /// reason, ...}`, a refusal 422, a pre-check that could not tell 424. This Mac's
    /// server only: the board proxy never carries a token. The token is only in the
    /// request body; no error text of this client carries it.
    pub async fn store_claude_token(
        &self,
        provider: &str,
        token: &str,
        unchecked: bool,
    ) -> Result<Value, ApiErr> {
        if self.relay.is_some() {
            return Err(ApiErr::local(
                "a Claude token is pasted on its own computer".to_string(),
            ));
        }
        let body =
            serde_json::json!({ "provider": provider, "token": token, "unchecked": unchecked });
        self.post("/api/claude-token", Some(&body), CLAUDE_TOKEN_STORE_WAIT)
            .await
    }

    /// Check the Claude provider `provider`'s token now; the answer is `{state, reason,
    /// ...}`.
    pub async fn check_claude_token(&self, provider: &str) -> Result<Value, ApiErr> {
        let body = serde_json::json!({ "provider": provider });
        self.post("/api/claude-token/check", Some(&body), CLAUDE_TOKEN_WAIT)
            .await
    }

    /// What removing the project would delete and keep, with the confirm code.
    pub async fn removal_preview(&self, project: &str) -> Result<Value, ApiErr> {
        if !file_name_ok(project) {
            return Err(ApiErr::local(format!("not a project name: {project}")));
        }
        self.get(&format!("/api/projects/{project}/removal")).await
    }

    /// The project's toolchains with their states, and the catalog.
    pub async fn toolchains(&self, project: &str) -> Result<Value, ApiErr> {
        if !file_name_ok(project) {
            return Err(ApiErr::local(format!("not a project name: {project}")));
        }
        self.get(&format!("/api/projects/{project}/toolchains"))
            .await
    }

    /// Set the project's toolchains to `ids`.
    pub async fn set_toolchains(&self, project: &str, ids: &[String]) -> Result<Value, ApiErr> {
        if !file_name_ok(project) {
            return Err(ApiErr::local(format!("not a project name: {project}")));
        }
        let body = serde_json::json!({ "toolchains": ids });
        self.call(
            reqwest::Method::PUT,
            &format!("/api/projects/{project}/toolchains"),
            Some(&body),
            PROJECT_WAIT,
        )
        .await
    }

    /// What building the project's new sandbox image does, with a confirm code.
    pub async fn image_preview(&self, project: &str) -> Result<Value, ApiErr> {
        if !file_name_ok(project) {
            return Err(ApiErr::local(format!("not a project name: {project}")));
        }
        // osh checks the Dockerfile first, which can take up to a minute.
        self.call(
            reqwest::Method::GET,
            &format!("/api/projects/{project}/image"),
            None,
            PROJECT_WAIT,
        )
        .await
    }

    /// The owner's answer in the image box, with the preview's code.
    pub async fn image_confirm(
        &self,
        project: &str,
        code: &str,
        answer: &str,
    ) -> Result<Value, ApiErr> {
        if !file_name_ok(project) {
            return Err(ApiErr::local(format!("not a project name: {project}")));
        }
        let body = serde_json::json!({ "code": code, "answer": answer });
        self.call(
            reqwest::Method::POST,
            &format!("/api/projects/{project}/image"),
            Some(&body),
            PROJECT_WAIT,
        )
        .await
    }

    /// Remove the project (the typed name and the preview's code confirm it).
    pub async fn remove_project(&self, project: &str, code: &str) -> Result<Value, ApiErr> {
        if !file_name_ok(project) {
            return Err(ApiErr::local(format!("not a project name: {project}")));
        }
        let body = serde_json::json!({ "confirm": project, "code": code });
        self.call(
            reqwest::Method::DELETE,
            &format!("/api/projects/{project}"),
            Some(&body),
            crate::projects::removal_wait(),
        )
        .await
        .map_err(|e| removal_timeout(e, project))
    }

    /// Add a comment to a ticket.
    pub async fn add_comment(&self, id: &str, text: &str) -> Result<(), ApiErr> {
        let tid = check_id(id)?;
        let body = serde_json::json!({ "text": text });
        let _: Value = self
            .post(
                &format!("{}/comments", tid.api_path()),
                Some(&body),
                CALL_WAIT,
            )
            .await?;
        Ok(())
    }

    /// This computer's contexts, the ones it could add and the config file.
    pub async fn contexts(&self) -> Result<Value, ApiErr> {
        self.get("/api/contexts").await
    }

    /// Write `[contexts.<name>]` into this computer's config.
    pub async fn add_context(&self, name: &str, template: &str) -> Result<Value, ApiErr> {
        let body = serde_json::json!({"name": name, "repo_url_template": template});
        self.post("/api/contexts", Some(&body), CALL_WAIT).await
    }

    /// One context: its settings, the projects using it and the text of its table.
    pub async fn context(&self, name: &str) -> Result<Value, ApiErr> {
        if !file_name_ok(name) {
            return Err(ApiErr::local(format!("not a context name: {name}")));
        }
        self.get(&format!("/api/contexts/{name}")).await
    }

    /// Set one setting of the context (`field`: a key of its table; `value`: text, a list of
    /// text, a number or null); a value the server's check refuses comes back as the error
    /// (status 422), its reason as the message.
    pub async fn save_context_field(
        &self,
        name: &str,
        field: &str,
        value: &Value,
    ) -> Result<Value, ApiErr> {
        if !file_name_ok(name) {
            return Err(ApiErr::local(format!("not a context name: {name}")));
        }
        let body = serde_json::json!({ "field": field, "value": value });
        self.call(
            reqwest::Method::PUT,
            &format!("/api/contexts/{name}/field"),
            Some(&body),
            CALL_WAIT,
        )
        .await
    }

    /// Replace the context's table with `text`; a text the server's check refuses comes
    /// back as the error (status 422), its reason as the message.
    pub async fn save_context(&self, name: &str, text: &str) -> Result<Value, ApiErr> {
        if !file_name_ok(name) {
            return Err(ApiErr::local(format!("not a context name: {name}")));
        }
        let body = serde_json::json!({ "text": text });
        self.call(
            reqwest::Method::PUT,
            &format!("/api/contexts/{name}"),
            Some(&body),
            CALL_WAIT,
        )
        .await
    }

    /// Remove the context's table (the server refuses while a project uses it).
    pub async fn remove_context(&self, name: &str) -> Result<Value, ApiErr> {
        if !file_name_ok(name) {
            return Err(ApiErr::local(format!("not a context name: {name}")));
        }
        self.call(
            reqwest::Method::DELETE,
            &format!("/api/contexts/{name}"),
            None,
            CALL_WAIT,
        )
        .await
    }

    /// Add a project that already has a repository.
    pub async fn add_project(&self, p: &Value) -> Result<Value, ApiErr> {
        self.post("/api/projects/existing", Some(p), PROJECT_WAIT)
            .await
    }

    pub async fn runs(&self, id: &str) -> Result<Vec<RunInfo>, ApiErr> {
        let tid = check_id(id)?;
        self.get(&format!("{}/runs", tid.api_path())).await
    }

    /// A saved step's events, `limit` at a time after `after`.
    pub async fn saved_page(
        &self,
        id: &str,
        started: &str,
        file: &str,
        after: u64,
        limit: usize,
    ) -> Result<Value, ApiErr> {
        let tid = check_id(id)?;
        if !file_name_ok(started) || !file_name_ok(file) {
            return Err(ApiErr::local("not a saved step name"));
        }
        self.get(&format!(
            "{}/runs/{started}/{file}?after={after}&limit={limit}",
            tid.api_path()
        ))
        .await
    }
}

// ---- Server-sent events -------------------------------------------------------------

/// One event of an SSE stream.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SseEvent {
    pub event: Option<String>,
    pub data: String,
}

/// Cuts a byte stream into SSE events, whatever the chunk boundaries. Lines end with
/// LF, CRLF or CR; a blank line ends an event; a line starting with `:` is a comment;
/// `data:` lines of one event are joined with LF; an event with no data is dropped.
#[derive(Default)]
pub struct SseParser {
    buf: Vec<u8>,
    event: Option<String>,
    data: Option<String>,
}

/// The stream held more than `SSE_MAX` bytes of one line or event.
#[derive(Debug, PartialEq)]
pub struct SseTooLong;

impl SseParser {
    pub fn push(&mut self, bytes: &[u8]) -> Result<Vec<SseEvent>, SseTooLong> {
        self.buf.extend_from_slice(bytes);
        let mut out = Vec::new();
        let mut start = 0;
        loop {
            let rest = &self.buf[start..];
            let Some(at) = rest.iter().position(|b| *b == b'\n' || *b == b'\r') else {
                break;
            };
            let mut next = at + 1;
            if rest[at] == b'\r' {
                match rest.get(at + 1) {
                    Some(b'\n') => next += 1,
                    // The LF of a CRLF may come in the next chunk.
                    None => break,
                    Some(_) => {}
                }
            }
            let line = String::from_utf8_lossy(&rest[..at]).into_owned();
            start += next;
            if let Some(e) = self.line(&line) {
                out.push(e);
            }
        }
        self.buf.drain(..start);
        let held = self.buf.len() + self.data.as_ref().map_or(0, String::len);
        if held > SSE_MAX {
            return Err(SseTooLong);
        }
        Ok(out)
    }

    fn line(&mut self, line: &str) -> Option<SseEvent> {
        if line.is_empty() {
            let event = self.event.take();
            return self.data.take().map(|data| SseEvent { event, data });
        }
        if line.starts_with(':') {
            return None;
        }
        let (field, value) = line.split_once(':').unwrap_or((line, ""));
        let value = value.strip_prefix(' ').unwrap_or(value);
        match field {
            "event" => self.event = Some(value.to_string()),
            "data" => match &mut self.data {
                Some(d) => {
                    d.push('\n');
                    d.push_str(value);
                }
                None => self.data = Some(value.to_string()),
            },
            // `id` and `retry` are not used: the live stream resumes by its own fields.
            _ => {}
        }
        None
    }
}

/// What the live stream of one ticket resumes from.
#[derive(Default)]
struct Resume {
    job: Option<String>,
    after: u64,
}

impl Resume {
    /// Note an event; whether it is to be passed on (a repeat of one already seen is not).
    fn take(&mut self, e: &LiveEvent) -> bool {
        if let LiveEvent::Step { job, claude, .. } = e {
            // A step event starts a job's numbering over; a Claude step's job told again
            // (the steering changed) goes on with its numbers.
            if !(*claude && job.is_some() && self.job == *job) {
                self.job = job.clone();
                self.after = 0;
            }
            return true;
        }
        match crate::follow::seq_of(e) {
            Some(n) if n > 0 => {
                if self.job.is_some() && n <= self.after {
                    return false;
                }
                self.after = n;
                true
            }
            _ => true,
        }
    }
}

/// `path` with `?key=value&...`, values percent-encoded.
fn with_query(path: &str, query: &[(String, String)]) -> String {
    let mut out = path.to_string();
    for (i, (k, v)) in query.iter().enumerate() {
        out.push(if i == 0 { '?' } else { '&' });
        out.push_str(k);
        out.push('=');
        out.push_str(&crate::computers::remotes::encode(v));
    }
    out
}

/// How one connection ended.
enum End {
    /// The server finished the stream.
    Clean,
    Failed,
    /// Nobody reads the channel any more.
    Gone,
    /// The server says there is nothing here (404): do not try again.
    Missing,
}

struct Stream<P, H> {
    api: Api,
    what: String,
    /// Path and query for the next connection.
    request: P,
    /// Messages for one SSE event.
    handle: H,
    /// The stream is over when the server finishes it (live) or never (events).
    ends: bool,
    tx: mpsc::Sender<Msg>,
    backoff: Backoff,
    /// Sent each time the stream (re)connects, before its events.
    hello: Option<Msg>,
}

impl<P, H> Stream<P, H>
where
    P: FnMut() -> (String, Vec<(String, String)>),
    H: FnMut(SseEvent) -> Vec<Msg>,
{
    async fn run(mut self) {
        let (mut failures, mut down) = (0usize, false);
        loop {
            let gone = self.tx.clone();
            let end = tokio::select! {
                e = self.once(&mut failures, &mut down) => e,
                () = gone.closed() => return,
            };
            match end {
                End::Gone | End::Missing => return,
                End::Clean if self.ends => return,
                End::Clean | End::Failed => {}
            }
            if !down {
                down = true;
                let m = Msg::StreamDown {
                    what: self.what.clone(),
                };
                if self.tx.send(m).await.is_err() {
                    return;
                }
            }
            let wait = self.backoff.delay(failures);
            tokio::select! {
                () = tokio::time::sleep(wait) => {}
                () = gone.closed() => return,
            }
            failures = failures.saturating_add(1);
        }
    }

    async fn once(&mut self, failures: &mut usize, down: &mut bool) -> End {
        let (path, query) = (self.request)();
        // The server must answer with its headers within the idle limit.
        let sent = tokio::time::timeout(
            self.backoff.idle,
            self.api
                .streams
                .get(self.api.url(&with_query(&path, &query)))
                .header(ACCEPT, "text/event-stream")
                .send(),
        )
        .await;
        let res = match sent {
            Ok(Ok(r)) if r.status().is_success() => r,
            Ok(Ok(r)) if r.status().as_u16() == 404 && self.ends => return End::Missing,
            Ok(Ok(_) | Err(_)) | Err(_) => return End::Failed,
        };
        *failures = 0;
        if *down {
            *down = false;
            let m = Msg::StreamUp {
                what: self.what.clone(),
            };
            if self.tx.send(m).await.is_err() {
                return End::Gone;
            }
        }
        if let Some(m) = self.hello.clone()
            && self.tx.send(m).await.is_err()
        {
            return End::Gone;
        }
        let mut body = Box::pin(res.bytes_stream());
        let mut parser = SseParser::default();
        loop {
            let chunk = match tokio::time::timeout(self.backoff.idle, body.next()).await {
                Err(_) | Ok(Some(Err(_))) => return End::Failed,
                Ok(None) => return End::Clean,
                Ok(Some(Ok(c))) => c,
            };
            let Ok(events) = parser.push(&chunk) else {
                return End::Failed;
            };
            for e in events {
                for m in (self.handle)(e) {
                    if self.tx.send(m).await.is_err() {
                        return End::Gone;
                    }
                }
            }
        }
    }
}

/// Follow `GET /api/events`: a `Msg::Changed` for each `changed` event.
pub fn spawn_events(api: Api, tx: mpsc::Sender<Msg>) -> JoinHandle<()> {
    spawn_events_with(api, tx, Backoff::default())
}

/// What one event of `/api/events` tells the UI: a `changed` event whose data names a
/// move also says which ticket got a new name.
fn events_msgs(e: &SseEvent) -> Vec<Msg> {
    match e.event.as_deref() {
        Some("changed") => match serde_json::from_str::<TicketMove>(&e.data) {
            Ok(m) => vec![
                Msg::Moved {
                    from: m.from,
                    to: m.to,
                },
                Msg::Changed,
            ],
            Err(_) => vec![Msg::Changed],
        },
        _ => Vec::new(),
    }
}

pub fn spawn_events_with(api: Api, tx: mpsc::Sender<Msg>, backoff: Backoff) -> JoinHandle<()> {
    let stream = Stream {
        api,
        what: "events".into(),
        request: || ("/api/events".to_string(), Vec::new()),
        handle: |e: SseEvent| events_msgs(&e),
        ends: false,
        tx,
        backoff,
        hello: None,
    };
    tokio::spawn(stream.run())
}

/// Follow `GET /api/overview/events` of this Mac's server: `Msg::ComputerChanged` with
/// the computer's name for each `computer` event, and with `None` (reload them all) each
/// time the stream (re)connects.
pub fn spawn_overview_events(api: Api, tx: mpsc::Sender<Msg>) -> JoinHandle<()> {
    spawn_overview_events_with(api, tx, Backoff::default())
}

pub fn spawn_overview_events_with(
    api: Api,
    tx: mpsc::Sender<Msg>,
    backoff: Backoff,
) -> JoinHandle<()> {
    #[derive(serde::Deserialize)]
    struct Named {
        computer: String,
    }
    let stream = Stream {
        api: api.for_computer(this_computer()),
        what: "overview".into(),
        request: || ("/api/overview/events".to_string(), Vec::new()),
        handle: |e: SseEvent| match (e.event.as_deref(), serde_json::from_str::<Named>(&e.data)) {
            (Some("computer"), Ok(n)) => vec![Msg::ComputerChanged {
                computer: Some(n.computer),
            }],
            _ => Vec::new(),
        },
        ends: false,
        tx,
        backoff,
        hello: Some(Msg::ComputerChanged { computer: None }),
    };
    tokio::spawn(stream.run())
}

/// Follow `GET /api/tickets/{ticket}/live`. After a lost connection it reconnects with
/// the last `job` and `after` seq it has, so no event comes twice. Ends when the server
/// finishes the stream (the run is over) or the ticket is gone.
pub fn spawn_live(api: Api, ticket: String, tx: mpsc::Sender<Msg>) -> JoinHandle<()> {
    spawn_live_with(api, ticket, tx, Backoff::default())
}

pub fn spawn_live_with(
    api: Api,
    ticket: String,
    tx: mpsc::Sender<Msg>,
    backoff: Backoff,
) -> JoinHandle<()> {
    let Ok(tid) = ticket.parse::<TicketId>() else {
        return tokio::spawn(async {});
    };
    let resume = Arc::new(Mutex::new(Resume::default()));
    let (r1, r2, t1, t2) = (resume.clone(), resume, tid, ticket.clone());
    let stream = Stream {
        api,
        what: format!("live {ticket}"),
        request: move || {
            let r = r1.lock().unwrap_or_else(|e| e.into_inner());
            let query = match &r.job {
                Some(j) => vec![
                    ("job".to_string(), j.clone()),
                    ("after".to_string(), r.after.to_string()),
                ],
                None => Vec::new(),
            };
            (format!("{}/live", t1.api_path()), query)
        },
        handle: move |e: SseEvent| {
            let Ok(event) = serde_json::from_str::<LiveEvent>(&e.data) else {
                return Vec::new();
            };
            let mut r = r2.lock().unwrap_or_else(|e| e.into_inner());
            if !r.take(&event) {
                return Vec::new();
            }
            vec![Msg::Live {
                ticket: t2.clone(),
                event,
                job: r.job.clone(),
            }]
        },
        ends: true,
        tx,
        backoff,
        hello: None,
    };
    tokio::spawn(stream.run())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_timed_out_removal_says_it_may_still_be_finishing() {
        let e = removal_timeout(
            ApiErr {
                status: None,
                message: TIMEOUT_TEXT.into(),
            },
            "bob",
        );
        assert!(e.message.contains("may still be finishing"), "{e}");
        let other = removal_timeout(
            ApiErr {
                status: Some(502),
                message: "osh refused".into(),
            },
            "bob",
        );
        assert_eq!(other.message, "osh refused");
    }

    #[test]
    fn a_message_waits_longer_than_the_server_may_take() {
        assert!(MESSAGE_WAIT > crate::runner::MESSAGE_MAX_WAIT);
        assert!(MESSAGE_WAIT > CALL_WAIT);
    }

    fn ev(event: Option<&str>, data: &str) -> SseEvent {
        SseEvent {
            event: event.map(str::to_string),
            data: data.to_string(),
        }
    }

    fn feed(chunks: &[&[u8]]) -> Vec<SseEvent> {
        let mut p = SseParser::default();
        chunks.iter().flat_map(|c| p.push(c).unwrap()).collect()
    }

    #[test]
    fn parses_one_event() {
        assert_eq!(
            feed(&[b"event: changed\ndata: changed\n\n"]),
            vec![ev(Some("changed"), "changed")]
        );
    }

    #[test]
    fn changed_with_move_data_follows_the_ticket() {
        let moved = SseEvent {
            event: Some("changed".into()),
            data: r#"{"from":"a/T-0003","to":"b/T-0001"}"#.into(),
        };
        assert_eq!(
            events_msgs(&moved),
            vec![
                Msg::Moved {
                    from: "a/T-0003".into(),
                    to: "b/T-0001".into()
                },
                Msg::Changed
            ]
        );
        assert_eq!(
            events_msgs(&ev(Some("changed"), "changed")),
            vec![Msg::Changed]
        );
    }

    #[tokio::test]
    async fn a_bare_id_is_a_local_error() {
        let api = Api::new(1, "t".into());
        let e = api.runs("T-0001").await.unwrap_err();
        assert_eq!(e.message, "give the project too: <project>/T-0001");
        assert!(e.status.is_none());
    }

    #[test]
    fn chunks_split_anywhere_give_the_same_events() {
        let whole = b": hi\r\nevent: a\r\ndata: x\r\ndata: y\r\n\r\ndata:z\n\n";
        let want = feed(&[whole]);
        assert_eq!(want, vec![ev(Some("a"), "x\ny"), ev(None, "z")]);
        for cut in 0..whole.len() {
            assert_eq!(feed(&[&whole[..cut], &whole[cut..]]), want, "cut {cut}");
        }
        let bytes: Vec<&[u8]> = whole.chunks(1).collect();
        assert_eq!(feed(&bytes), want);
    }

    #[test]
    fn comments_blank_runs_and_empty_events_are_skipped() {
        assert_eq!(
            feed(&[b":keep-alive\n\n\n\nevent: x\n\ndata: ok\n\n"]),
            vec![ev(None, "ok")]
        );
    }

    #[test]
    fn multi_line_data_and_lone_cr_lines() {
        assert_eq!(feed(&[b"data: a\rdata: b\r\r:\n"]), vec![ev(None, "a\nb")]);
        // Only one leading space is dropped; a field with no colon has an empty value.
        assert_eq!(feed(&[b"data:  two\ndata\n\n"]), vec![ev(None, " two\n")]);
    }

    #[test]
    fn utf8_split_between_chunks_is_kept() {
        let s = "data: h\u{e9}llo \u{1f600}\n\n".as_bytes();
        let cut = s.iter().position(|b| *b == 0xc3).unwrap() + 1;
        assert_eq!(
            feed(&[&s[..cut], &s[cut..]]),
            vec![ev(None, "h\u{e9}llo \u{1f600}")]
        );
    }

    #[test]
    fn an_endless_line_is_refused() {
        let mut p = SseParser::default();
        let chunk = vec![b'a'; 1 << 20];
        let mut res = Ok(Vec::new());
        for _ in 0..6 {
            res = p.push(&chunk);
            if res.is_err() {
                break;
            }
        }
        assert_eq!(res, Err(SseTooLong));
    }

    #[test]
    fn resume_drops_repeats_and_restarts_on_step() {
        let text = |seq| LiveEvent::Text {
            seq,
            parent: None,
            text: String::new(),
        };
        let step = |job: &str| LiveEvent::Step {
            index: 1,
            total: 1,
            name: "a".into(),
            attempt: 1,
            job: Some(job.into()),
            claude: false,
            first_line: Default::default(),
            steering: false,
            held: false,
            ready: None,
        };
        let mut r = Resume::default();
        assert!(r.take(&step("j1")));
        assert!(r.take(&text(1)));
        assert!(r.take(&text(2)));
        assert!(!r.take(&text(2)));
        assert!(!r.take(&text(1)));
        assert!(r.take(&LiveEvent::Note {
            seq: 0,
            text: "n".into()
        }));
        assert_eq!((r.job.as_deref(), r.after), (Some("j1"), 2));
        assert!(r.take(&step("j2")));
        assert_eq!((r.job.as_deref(), r.after), (Some("j2"), 0));
        assert!(r.take(&text(1)));
    }

    #[test]
    fn a_claude_step_told_again_keeps_the_numbers_of_its_job() {
        let step = |steering| LiveEvent::Step {
            index: 1,
            total: 1,
            name: "a".into(),
            attempt: 1,
            job: Some("j1".into()),
            claude: true,
            first_line: Default::default(),
            steering,
            held: false,
            ready: None,
        };
        let mut r = Resume::default();
        assert!(r.take(&step(false)));
        r.after = 7;
        // The owner steers: the same job is announced again, its numbers go on.
        assert!(r.take(&step(true)));
        assert_eq!((r.job.as_deref(), r.after), (Some("j1"), 7));
    }

    #[test]
    fn query_values_are_encoded() {
        let q = vec![
            ("job".to_string(), "a b&c/\u{e9}".to_string()),
            ("after".into(), "3".into()),
        ];
        assert_eq!(with_query("/p", &q), "/p?job=a%20b%26c%2F%C3%A9&after=3");
    }

    #[test]
    fn backoff_steps_then_stays() {
        let b = Backoff::default();
        let secs: Vec<u64> = (0..7).map(|n| b.delay(n).as_secs()).collect();
        assert_eq!(secs, vec![1, 2, 4, 8, 10, 10, 10]);
    }

    #[test]
    fn relay_paths_follow_the_web_rule() {
        let a = Api::new(1, "t".into()).for_computer("my mini");
        assert_eq!(
            a.url("/api/tickets/web/T-0001/plan"),
            "http://127.0.0.1:1/api/computers/my%20mini/proxy/tickets/web/T-0001/plan"
        );
        assert_eq!(a.url("/api/overview"), "http://127.0.0.1:1/api/overview");
        assert_eq!(a.url("/api/computers"), "http://127.0.0.1:1/api/computers");
        assert_eq!(a.computer(), Some("my mini"));
        let mac = Api::new(1, "t".into()).for_computer(crate::computers::this_computer());
        assert_eq!(mac.url("/api/tickets"), "http://127.0.0.1:1/api/tickets");
        assert_eq!(mac.computer(), None);
    }

    #[test]
    fn ws_url_builds_the_relay_path_from_the_nonce_only() {
        let base = Api::new(1, "t".into());
        assert_eq!(
            base.for_computer("mini")
                .ws_url("/ws/terminal/ab-1_C")
                .unwrap(),
            "ws://127.0.0.1:1/ws/computers/mini/terminal/ab-1_C"
        );
        assert_eq!(
            base.for_computer("my mini")
                .ws_url("/ws/terminal/ab")
                .unwrap(),
            "ws://127.0.0.1:1/ws/computers/my%20mini/terminal/ab"
        );
        assert_eq!(
            base.ws_url("/ws/terminal/ab-1_C").unwrap(),
            "ws://127.0.0.1:1/ws/terminal/ab-1_C"
        );
    }

    #[test]
    fn ws_url_refuses_a_foreign_path() {
        let a = Api::new(1, "t".into()).for_computer("mini");
        let long = format!("/ws/terminal/{}", "x".repeat(129));
        let ok_long = format!("/ws/terminal/{}", "x".repeat(128));
        for bad in [
            "/ws/x/abc",
            "ws://evil/ws/terminal/a",
            "/ws/terminal/a/b",
            "/ws/terminal/",
            "/ws/terminal/a?b=1",
            long.as_str(),
        ] {
            let e = a.ws_url(bad).unwrap_err();
            assert_eq!(e.message, "the server answered an unexpected terminal path");
        }
        assert!(a.ws_url(&ok_long).is_ok());
    }

    #[test]
    fn api_debug_hides_the_token() {
        let api = Api::new(1, "secret-token-value".into());
        assert!(!format!("{api:?}").contains("secret-token-value"));
    }
}
