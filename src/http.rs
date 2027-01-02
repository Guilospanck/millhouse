//! HTTP server: the REST API for the board (bearer token required) and the built web
//! client (no token). Every error body is JSON `{"error": "..."}`.

use crate::board::Board;
use crate::computers::file::NewComputer;
use crate::computers::overview::{LinkState, Overview, Summary, summarize};
use crate::computers::remotes::Remotes;
use crate::computers::this_computer;
use crate::follow::seq_of;
use crate::live::Event as LiveEvent;
use crate::mcp::{HostPaths, TicketTools};
use crate::mcp_calls::McpCalls;
use crate::projects::{ExistingProject, NewProject, ProjectError, Projects, RemovalStep};
use crate::runner::{AnswerError, HandBack, HandBackError};
use crate::runner_state::{LiveSource, RunnerStatus, WaitReason};
use crate::store::{Filter, NewTicket, Store, StoreError, TicketPatch};
use crate::terminal::{Bridge, Size, Terminals, size_key};
use crate::ticket::{Attachment, Status};
use crate::transcripts::{RunInfo, Transcripts};
use crate::usage::Usage;
use crate::ws::{self, Message};
use axum::body::{Body, Bytes};
use axum::extract::{
    DefaultBodyLimit, Extension, FromRequest, FromRequestParts, OriginalUri, Request, State,
};
use axum::http::request::Parts;
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post, put as put_route};
use axum::{Json, Router};
use futures_util::SinkExt;
use rmcp::transport::streamable_http_server::session::local::LocalSessionManager;
use rmcp::transport::streamable_http_server::{StreamableHttpServerConfig, StreamableHttpService};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use std::convert::Infallible;
use std::fs::File;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use subtle::ConstantTimeEq;
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::{broadcast, mpsc};
use tokio_stream::wrappers::{BroadcastStream, ReceiverStream, WatchStream};
use tokio_stream::{Stream, StreamExt};
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;
use tokio_util::io::ReaderStream;

/// Every change made through the REST API is recorded as done by the owner.
const ACTOR: &str = "owner";

#[derive(Debug)]
pub struct ApiError {
    status: StatusCode,
    message: String,
}

impl ApiError {
    fn new(status: StatusCode, message: impl Into<String>) -> Self {
        ApiError {
            status,
            message: message.into(),
        }
    }

    fn internal() -> Self {
        Self::new(StatusCode::INTERNAL_SERVER_ERROR, "internal error")
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let mut res = (
            self.status,
            Json(serde_json::json!({ "error": self.message })),
        )
            .into_response();
        if self.status == StatusCode::UNAUTHORIZED {
            res.headers_mut()
                .insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
        }
        res
    }
}

impl From<StoreError> for ApiError {
    fn from(e: StoreError) -> Self {
        match e {
            StoreError::NotFound(_) => Self::new(StatusCode::NOT_FOUND, e.to_string()),
            StoreError::Invalid(m) => Self::new(StatusCode::BAD_REQUEST, m),
            StoreError::TooLarge => Self::new(StatusCode::PAYLOAD_TOO_LARGE, e.to_string()),
            StoreError::Unavailable(m) => Self::new(StatusCode::SERVICE_UNAVAILABLE, m),
            // The detail may name files; log it here, never send it.
            StoreError::Io(m) => {
                eprintln!("millhouse: io error: {m}");
                Self::internal()
            }
        }
    }
}

impl From<ProjectError> for ApiError {
    fn from(e: ProjectError) -> Self {
        match e {
            ProjectError::Invalid(m) => Self::new(StatusCode::BAD_REQUEST, m),
            ProjectError::Exists(m) => Self::new(StatusCode::CONFLICT, m),
            ProjectError::Gh(m) | ProjectError::Osh(m) => Self::new(StatusCode::BAD_GATEWAY, m),
            ProjectError::NotFound(m) => Self::new(StatusCode::NOT_FOUND, m),
            ProjectError::Partial(m) | ProjectError::Unreadable(m) => {
                Self::new(StatusCode::INTERNAL_SERVER_ERROR, m)
            }
            ProjectError::Removing(m) | ProjectError::Busy(m) => Self::new(StatusCode::CONFLICT, m),
            ProjectError::Off(m) => Self::new(StatusCode::SERVICE_UNAVAILABLE, m),
            e @ ProjectError::RemoveFailed { step, .. } => {
                let code = match step {
                    RemovalStep::Sandbox | RemovalStep::Secret => StatusCode::BAD_GATEWAY,
                    RemovalStep::StopRuns | RemovalStep::Files => StatusCode::INTERNAL_SERVER_ERROR,
                };
                Self::new(code, e.to_string())
            }
            // The detail may name files; log it here, never send it.
            ProjectError::Io(m) => {
                eprintln!("millhouse: io error: {m}");
                Self::internal()
            }
        }
    }
}

fn projects_of(s: &AppState) -> Result<&Projects, ApiError> {
    s.projects.as_ref().ok_or_else(|| {
        ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "projects are not available on this server",
        )
    })
}

/// An axum rejection (bad JSON, bad query, body too large, ...) as a JSON error.
fn rejection(status: StatusCode, text: String) -> ApiError {
    if status == StatusCode::PAYLOAD_TOO_LARGE {
        return ApiError::new(status, "request body too large");
    }
    // A body of the wrong shape (unknown or missing field) is a bad request, like the
    // store's own validation errors.
    if status == StatusCode::UNPROCESSABLE_ENTITY {
        return ApiError::new(StatusCode::BAD_REQUEST, text);
    }
    ApiError::new(status, text)
}

/// `Json` with JSON errors.
struct ApiJson<T>(T);

impl<S: Send + Sync, T: DeserializeOwned> FromRequest<S> for ApiJson<T> {
    type Rejection = ApiError;
    async fn from_request(req: Request, state: &S) -> Result<Self, ApiError> {
        Json::<T>::from_request(req, state)
            .await
            .map(|Json(v)| ApiJson(v))
            .map_err(|e| rejection(e.status(), e.body_text()))
    }
}

/// `Query` with JSON errors.
struct ApiQuery<T>(T);

impl<S: Send + Sync, T: DeserializeOwned> FromRequestParts<S> for ApiQuery<T> {
    type Rejection = ApiError;
    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, ApiError> {
        axum::extract::Query::<T>::from_request_parts(parts, state)
            .await
            .map(|axum::extract::Query(v)| ApiQuery(v))
            .map_err(|e| rejection(e.status(), e.body_text()))
    }
}

/// `Path` with JSON errors.
struct ApiPath<T>(T);

impl<S: Send + Sync, T: DeserializeOwned + Send> FromRequestParts<S> for ApiPath<T> {
    type Rejection = ApiError;
    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, ApiError> {
        axum::extract::Path::<T>::from_request_parts(parts, state)
            .await
            .map(|axum::extract::Path(v)| ApiPath(v))
            .map_err(|e| rejection(e.status(), e.body_text()))
    }
}

/// The raw request body, capped by the route's `DefaultBodyLimit` while it is read.
struct ApiBytes(Bytes);

impl<S: Send + Sync> FromRequest<S> for ApiBytes {
    type Rejection = ApiError;
    async fn from_request(req: Request, state: &S) -> Result<Self, ApiError> {
        Bytes::from_request(req, state)
            .await
            .map(ApiBytes)
            .map_err(|e| {
                if e.status() == StatusCode::PAYLOAD_TOO_LARGE {
                    ApiError::from(StoreError::TooLarge)
                } else {
                    rejection(e.status(), e.body_text())
                }
            })
    }
}

#[derive(Clone)]
struct AppState {
    store: Store,
    changes: broadcast::Sender<()>,
    runner: RunnerStatus,
    /// Where saved steps are read back from; none when the server has no home for them.
    transcripts: Option<Transcripts>,
    /// Creating and listing projects; none when the server cannot offer them.
    projects: Option<Projects>,
    /// Claude's rate limit windows; none when the server does not record them.
    usage: Option<Usage>,
    /// The playbook files a ticket's plan is picked from; none when the server has no home.
    playbooks_dir: Option<PathBuf>,
    /// How many runs may work at once.
    max_concurrent: usize,
    /// The last MCP tool calls.
    mcp_calls: McpCalls,
    /// The open and pending ticket terminals.
    terminals: Arc<Terminals>,
    /// The other computers of `computers.toml` and the links to them; none when the
    /// server does not offer them.
    remotes: Option<Remotes>,
    /// The overview of the other computers, built from `remotes`.
    overview: Option<Overview>,
}

/// Run blocking store work off the async threads.
async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> Result<T, StoreError> + Send + 'static,
) -> Result<T, ApiError> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| {
            eprintln!("millhouse: store task failed: {e}");
            ApiError::internal()
        })?
        .map_err(ApiError::from)
}

/// The board API, the SSE stream and the web client. `/api/**` requires
/// `Authorization: Bearer <token>`; everything else is served from `web_dir`, with
/// `index.html` for unknown paths. Wrap the result in [`guard_host`] before serving.
pub fn router(
    store: Store,
    token: String,
    web_dir: impl Into<Board>,
    changes: broadcast::Sender<()>,
    host_paths: HostPaths,
) -> Router {
    router_with_status(
        store,
        token,
        web_dir,
        changes,
        host_paths,
        RunnerStatus::default(),
    )
}

/// [`router`] with the runner status that `GET /api/runner` reports.
pub fn router_with_status(
    store: Store,
    token: String,
    web_dir: impl Into<Board>,
    changes: broadcast::Sender<()>,
    host_paths: HostPaths,
    runner: RunnerStatus,
) -> Router {
    router_with_transcripts(store, token, web_dir, changes, host_paths, runner, None)
}

/// [`router_with_status`] that can also read saved step transcripts back.
pub fn router_with_transcripts(
    store: Store,
    token: String,
    web_dir: impl Into<Board>,
    changes: broadcast::Sender<()>,
    host_paths: HostPaths,
    runner: RunnerStatus,
    transcripts: Option<Transcripts>,
) -> Router {
    router_with_projects(
        store,
        token,
        web_dir,
        changes,
        host_paths,
        runner,
        transcripts,
        None,
    )
}

/// [`router_with_transcripts`] that can also list, create and add projects.
#[allow(clippy::too_many_arguments)]
pub fn router_with_projects(
    store: Store,
    token: String,
    web_dir: impl Into<Board>,
    changes: broadcast::Sender<()>,
    host_paths: HostPaths,
    runner: RunnerStatus,
    transcripts: Option<Transcripts>,
    projects: Option<Projects>,
) -> Router {
    router_with_usage(
        store,
        token,
        web_dir,
        changes,
        host_paths,
        runner,
        transcripts,
        projects,
        None,
    )
}

/// [`router_with_projects`] that can also report Claude's rate limit windows
/// (`GET /api/usage`).
#[allow(clippy::too_many_arguments)]
pub fn router_with_usage(
    store: Store,
    token: String,
    web_dir: impl Into<Board>,
    changes: broadcast::Sender<()>,
    host_paths: HostPaths,
    runner: RunnerStatus,
    transcripts: Option<Transcripts>,
    projects: Option<Projects>,
    usage: Option<Usage>,
) -> Router {
    router_with_plans(
        store,
        token,
        web_dir,
        changes,
        host_paths,
        runner,
        transcripts,
        projects,
        usage,
        None,
        1,
    )
}

/// [`router_with_usage`] that can also show a ticket's plan (`playbooks_dir` holds the
/// playbook files), the machine's run slots (`max_concurrent`) and today's cost.
#[allow(clippy::too_many_arguments)]
pub fn router_with_plans(
    store: Store,
    token: String,
    web_dir: impl Into<Board>,
    changes: broadcast::Sender<()>,
    host_paths: HostPaths,
    runner: RunnerStatus,
    transcripts: Option<Transcripts>,
    projects: Option<Projects>,
    usage: Option<Usage>,
    playbooks_dir: Option<PathBuf>,
    max_concurrent: usize,
) -> Router {
    router_with_calls(
        store,
        token,
        web_dir,
        changes,
        host_paths,
        runner,
        transcripts,
        projects,
        usage,
        playbooks_dir,
        max_concurrent,
        McpCalls::default(),
    )
}

/// [`router_with_plans`] that notes every MCP tool call in `calls` (served at
/// `GET /api/mcp/calls`).
#[allow(clippy::too_many_arguments)]
pub fn router_with_calls(
    store: Store,
    token: String,
    web_dir: impl Into<Board>,
    changes: broadcast::Sender<()>,
    host_paths: HostPaths,
    runner: RunnerStatus,
    transcripts: Option<Transcripts>,
    projects: Option<Projects>,
    usage: Option<Usage>,
    playbooks_dir: Option<PathBuf>,
    max_concurrent: usize,
    calls: McpCalls,
) -> Router {
    router_with_terminals(
        store,
        token,
        web_dir,
        changes,
        host_paths,
        runner,
        transcripts,
        projects,
        usage,
        playbooks_dir,
        max_concurrent,
        calls,
        Terminals::openshell(),
    )
}

/// [`router_with_calls`] whose ticket terminals come from `terminals`:
/// `POST /api/tickets/{project}/{number}/terminal` hands out a one-time path, and
/// `GET /ws/terminal/{nonce}` (outside the bearer token, which a browser cannot set on a
/// websocket) bridges it to the ticket's tmux session.
#[allow(clippy::too_many_arguments)]
pub fn router_with_terminals(
    store: Store,
    token: String,
    web_dir: impl Into<Board>,
    changes: broadcast::Sender<()>,
    host_paths: HostPaths,
    runner: RunnerStatus,
    transcripts: Option<Transcripts>,
    projects: Option<Projects>,
    usage: Option<Usage>,
    playbooks_dir: Option<PathBuf>,
    max_concurrent: usize,
    calls: McpCalls,
    terminals: Arc<Terminals>,
) -> Router {
    router_with_remotes(
        store,
        token,
        web_dir,
        changes,
        host_paths,
        runner,
        transcripts,
        projects,
        usage,
        playbooks_dir,
        max_concurrent,
        calls,
        terminals,
        None,
    )
}

/// [`router_with_terminals`] that can also show other computers' boards (`remotes`):
/// `GET /api/computers` lists them, `POST /api/computers` adds one (after a check over
/// ssh), `DELETE /api/computers/{name}` removes one, `/api/computers/{name}/proxy/...`
/// forwards the web page's requests to that computer's server,
/// `GET /ws/computers/{name}/terminal/{nonce}` its terminal websocket,
/// `GET /api/overview` a summary of this Mac and of every other computer, and
/// `GET /api/overview/events` the stream that names the computers whose summary changed.
#[allow(clippy::too_many_arguments)]
pub fn router_with_remotes(
    store: Store,
    token: String,
    web_dir: impl Into<Board>,
    changes: broadcast::Sender<()>,
    host_paths: HostPaths,
    runner: RunnerStatus,
    transcripts: Option<Transcripts>,
    projects: Option<Projects>,
    usage: Option<Usage>,
    playbooks_dir: Option<PathBuf>,
    max_concurrent: usize,
    calls: McpCalls,
    terminals: Arc<Terminals>,
    remotes: Option<Remotes>,
) -> Router {
    // One byte over the store's own limit, so an oversize body is cut off while it is
    // read and the store's check still sees a body that is too large.
    let upload_limit =
        usize::try_from(store.max_attachment_bytes().saturating_add(1)).unwrap_or(usize::MAX);
    let token: Arc<str> = token.into();
    // A base64 attachment is 4/3 of its size, plus JSON-RPC framing; rmcp's default cap
    // (4 MiB) would otherwise refuse it before the tool runs.
    let mcp_body_limit = usize::try_from(
        store
            .max_attachment_bytes()
            .saturating_add(2)
            .saturating_div(3)
            .saturating_mul(4)
            .saturating_add(64 * 1024),
    )
    .unwrap_or(usize::MAX)
    // a message's images, as `message_agent` takes them
    .max(crate::images::MESSAGE_BODY_BYTES);
    let mcp_store = store.clone();
    let mcp_projects = projects.clone();
    let mcp_calls = calls.clone();
    let api = Router::new()
        .route("/tickets", get(list_tickets).post(create_ticket))
        .route(
            "/tickets/{project}/{number}",
            get(get_ticket).patch(patch_ticket),
        )
        .route("/tickets/{project}/{number}/status", post(set_status))
        .route("/tickets/{project}/{number}/queue", post(queue))
        .route("/tickets/{project}/{number}/unqueue", post(unqueue))
        .route("/tickets/{project}/{number}/comments", post(add_comment))
        .route("/tickets/{project}/{number}/answer", post(answer_ticket))
        .route("/tickets/{project}/{number}/next", post(hand_back))
        .route("/tickets/{project}/{number}/turn", get(ticket_turn))
        .route(
            "/tickets/{project}/{number}/ask-before",
            post(set_ask_before),
        )
        .route("/tickets/{project}/{number}/terminal", post(open_terminal))
        .route(
            "/tickets/{project}/{number}/message",
            post(message_agent).layer(DefaultBodyLimit::max(crate::images::MESSAGE_BODY_BYTES)),
        )
        .route(
            "/tickets/{project}/{number}/pane-image",
            post(pane_image).layer(DefaultBodyLimit::max(crate::images::MESSAGE_BODY_BYTES)),
        )
        .route("/tickets/{project}/{number}/plan", get(ticket_plan))
        .route("/tickets/{project}/{number}/live", get(live_ticket))
        .route("/tickets/{project}/{number}/runs", get(list_runs))
        .route(
            "/tickets/{project}/{number}/runs/{started}/{file}",
            get(read_saved_step),
        )
        .route(
            "/tickets/{project}/{number}/attachments",
            post(upload_attachment).layer(DefaultBodyLimit::max(upload_limit)),
        )
        .route(
            "/tickets/{project}/{number}/attachments/{name}",
            get(download_attachment).delete(remove_attachment),
        )
        .route("/projects", get(list_projects).post(create_project))
        .route("/projects/existing", post(add_project))
        .route(
            "/contexts",
            get(list_contexts)
                .post(add_context)
                .layer(DefaultBodyLimit::max(4096)),
        )
        .route(
            "/contexts/{name}",
            get(get_context)
                .put(put_context)
                .delete(delete_context)
                .layer(DefaultBodyLimit::max(
                    crate::config::MAX_CONTEXT_TEXT_BYTES + 4096,
                )),
        )
        .route(
            "/contexts/{name}/field",
            put_route(put_context_field).layer(DefaultBodyLimit::max(
                crate::config::MAX_CONTEXT_TEXT_BYTES + 4096,
            )),
        )
        .route(
            "/projects/{name}",
            delete(remove_project).layer(DefaultBodyLimit::max(4096)),
        )
        .route("/projects/{name}/removal", get(removal_preview))
        .route(
            "/projects/{name}/toolchains",
            get(get_toolchains)
                .put(put_toolchains)
                .layer(DefaultBodyLimit::max(4096)),
        )
        .route(
            "/projects/{name}/image",
            get(image_preview)
                .post(image_confirm)
                .layer(DefaultBodyLimit::max(4096)),
        )
        .route("/projects/{name}/agent-setup", post(refresh_agent_setup))
        .route(
            "/projects/{name}/github-token",
            post(store_github_token).layer(DefaultBodyLimit::max(4096)),
        )
        .route(
            "/projects/{name}/playbook",
            get(get_playbook)
                .put(put_playbook)
                .layer(DefaultBodyLimit::max(
                    crate::playbooks::MAX_PLAYBOOK_BYTES + 4096,
                )),
        )
        .route("/events", get(events))
        .route("/runner", get(runner_status))
        .route(
            "/claude-token",
            post(store_claude_token).layer(DefaultBodyLimit::max(4096)),
        )
        .route(
            "/claude-token/check",
            post(check_claude_token).layer(DefaultBodyLimit::max(4096)),
        )
        .route("/usage", get(usage_readings))
        .route(
            "/computers",
            get(computers)
                .post(add_computer)
                .layer(DefaultBodyLimit::max(8192)),
        )
        .route(
            "/computers/{name}",
            delete(remove_computer).layer(DefaultBodyLimit::max(4096)),
        )
        .route(
            "/computers/{name}/proxy/{*rest}",
            axum::routing::any(proxy_computer),
        )
        .route("/overview", get(overview_list))
        .route("/overview/events", get(overview_events))
        .route("/mcp/calls", get(mcp_calls_list))
        .route("/cost/today", get(cost_today))
        .fallback(api_not_found)
        .method_not_allowed_fallback(api_method_not_allowed)
        .layer(middleware::from_fn_with_state(token.clone(), require_token))
        .with_state(AppState {
            store,
            changes,
            runner: runner.clone(),
            transcripts,
            projects,
            usage,
            playbooks_dir,
            max_concurrent,
            mcp_calls: calls,
            terminals: terminals.clone(),
            overview: remotes.clone().map(Overview::new),
            remotes: remotes.clone(),
        });
    // Stateless: a fresh handler per request, no sessions kept.
    let mcp = StreamableHttpService::new(
        move || {
            Ok(TicketTools::new(
                mcp_store.clone(),
                host_paths.clone(),
                runner.clone(),
                mcp_projects.clone(),
                mcp_calls.clone(),
            ))
        },
        Arc::new(LocalSessionManager::default()),
        StreamableHttpServerConfig::default()
            .with_legacy_session_mode(false)
            .with_json_response(true)
            .with_max_request_body_bytes(mcp_body_limit),
    );
    let mcp = Router::new()
        .nest_service("/mcp", mcp)
        .layer(middleware::from_fn_with_state(token.clone(), require_token));
    let ws = Router::new()
        .route("/ws/terminal/{nonce}", get(terminal_ws))
        .with_state(terminals)
        .merge(
            Router::new()
                .route(
                    "/ws/computers/{name}/terminal/{nonce}",
                    get(remote_terminal_ws),
                )
                .with_state(remotes),
        );
    web_dir
        .into()
        .fallback(Router::new().nest("/api", api).merge(mcp).merge(ws))
}

/// `POST /api/shutdown` (bearer token, like the rest of `/api`): answers 202 and cancels
/// `shutdown`, which the server's graceful shutdown waits on. Merge it into the router
/// before [`guard_host`].
pub fn shutdown_route(token: String, shutdown: tokio_util::sync::CancellationToken) -> Router {
    let token: Arc<str> = token.into();
    Router::new()
        .route(
            "/api/shutdown",
            post(
                |State(n): State<tokio_util::sync::CancellationToken>| async move {
                    n.cancel();
                    StatusCode::ACCEPTED
                },
            ),
        )
        .layer(middleware::from_fn_with_state(token, require_token))
        .with_state(shutdown)
}

/// The token of an `Authorization: Bearer <token>` value; the scheme is case-insensitive.
fn bearer_token(value: &[u8]) -> Option<&[u8]> {
    let (scheme, rest) = value.split_at_checked(7)?;
    if scheme[..6].eq_ignore_ascii_case(b"bearer") && scheme[6] == b' ' {
        Some(rest)
    } else {
        None
    }
}

async fn require_token(State(token): State<Arc<str>>, req: Request, next: Next) -> Response {
    let ok = req
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|v| bearer_token(v.as_bytes()))
        .is_some_and(|given| bool::from(given.ct_eq(token.as_bytes())));
    if !ok {
        return ApiError::new(StatusCode::UNAUTHORIZED, "missing or wrong bearer token")
            .into_response();
    }
    next.run(req).await
}

/// Refuse any request whose `Host` (or URI authority) is not `127.0.0.1:<port>` or
/// `localhost:<port>`: a page on another site that re-points its DNS name at
/// 127.0.0.1 then cannot reach the server, not even its static files.
pub fn guard_host(app: Router, port: u16) -> Router {
    let allowed: Arc<[String; 2]> =
        Arc::new([format!("127.0.0.1:{port}"), format!("localhost:{port}")]);
    app.layer(middleware::from_fn_with_state(allowed, check_host))
}

fn host_allowed(headers: &HeaderMap, authority: Option<&str>, allowed: &[String; 2]) -> bool {
    let is_allowed = |h: &str| allowed.iter().any(|a| a.eq_ignore_ascii_case(h));
    let hosts: Vec<&HeaderValue> = headers.get_all(header::HOST).iter().collect();
    if hosts.len() > 1 {
        return false;
    }
    let from_header = hosts.first().map(|v| v.to_str().ok());
    match (from_header, authority) {
        (None, None) => false,
        (Some(None), _) => false,
        (Some(Some(h)), Some(a)) => is_allowed(h) && is_allowed(a),
        (Some(Some(h)), None) => is_allowed(h),
        (None, Some(a)) => is_allowed(a),
    }
}

/// The `host:port` forms [`guard_host`] allows, handed to the routes that check `Origin`.
#[derive(Clone)]
pub(crate) struct AllowedHosts(Arc<[String; 2]>);

async fn check_host(
    State(allowed): State<Arc<[String; 2]>>,
    mut req: Request,
    next: Next,
) -> Response {
    let authority = req.uri().authority().map(|a| a.as_str());
    if !host_allowed(req.headers(), authority, &allowed) {
        return ApiError::new(StatusCode::FORBIDDEN, "unexpected Host header").into_response();
    }
    req.extensions_mut().insert(AllowedHosts(allowed));
    next.run(req).await
}

/// A missing `Origin` (a non-browser client) is fine; a present one must be
/// `http://<an allowed host:port>`. Without [`guard_host`] no `Origin` is allowed.
pub(crate) fn origin_allowed(headers: &HeaderMap, allowed: Option<&AllowedHosts>) -> bool {
    let origins: Vec<&HeaderValue> = headers.get_all(header::ORIGIN).iter().collect();
    match origins[..] {
        [] => true,
        [o] => {
            let Some(host) = o.to_str().ok().and_then(|o| o.strip_prefix("http://")) else {
                return false;
            };
            allowed.is_some_and(|a| a.0.iter().any(|h| h.eq_ignore_ascii_case(host)))
        }
        _ => false,
    }
}

async fn api_not_found() -> ApiError {
    ApiError::new(StatusCode::NOT_FOUND, "no such API route")
}

async fn api_method_not_allowed() -> ApiError {
    ApiError::new(StatusCode::METHOD_NOT_ALLOWED, "method not allowed")
}

async fn list_tickets(
    State(s): State<AppState>,
    ApiQuery(f): ApiQuery<Filter>,
) -> Result<Response, ApiError> {
    Ok(Json(tickets_json(&s, f).await?).into_response())
}

/// The tickets of the board that match `f`, as `GET /api/tickets` lists them.
async fn tickets_json(s: &AppState, f: Filter) -> Result<serde_json::Value, ApiError> {
    let store = s.store.clone();
    let entries = blocking(move || Ok(store.list(&f))).await?;
    serde_json::to_value(entries).map_err(|_| ApiError::internal())
}

async fn list_projects(State(s): State<AppState>) -> Result<Response, ApiError> {
    // The route still answers 503 without a store of projects.
    projects_of(&s)?;
    Ok(Json(projects_json(&s).await?).into_response())
}

/// The projects as `GET /api/projects` lists them; none when the server has no store of
/// projects.
async fn projects_json(s: &AppState) -> Result<serde_json::Value, ApiError> {
    match &s.projects {
        Some(p) => serde_json::to_value(p.list().await).map_err(|_| ApiError::internal()),
        None => Ok(serde_json::json!([])),
    }
}

/// `GET /api/contexts`: the contexts this computer's config has and could have, its config
/// file, and the clone URL to start a new context from.
async fn list_contexts(State(s): State<AppState>) -> Result<Response, ApiError> {
    let info = projects_of(&s)?.contexts_info().await;
    Ok(Json(info).into_response())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewContextBody {
    name: String,
    repo_url_template: String,
}

/// `POST /api/contexts`: add `[contexts.<name>]` to this computer's config.toml; it is live
/// at once (no restart).
async fn add_context(
    State(s): State<AppState>,
    ApiJson(b): ApiJson<NewContextBody>,
) -> Result<Response, ApiError> {
    let c = projects_of(&s)?.add_context(&b.name, &b.repo_url_template)?;
    Ok((
        StatusCode::CREATED,
        Json(serde_json::json!({"name": b.name, "repo_url_template": c.repo_url_template})),
    )
        .into_response())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ContextBody {
    text: String,
}

/// 400 for a name that cannot be a context's.
fn context_name(name: &str) -> Result<(), ApiError> {
    if name.is_empty()
        || name.len() > 32
        || !name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            format!("not a valid context name: {name}"),
        ));
    }
    Ok(())
}

/// `GET /api/contexts/<name>`: the context's settings, the projects that use it and the
/// text of its `[contexts.<name>]` table. 400 for a bad name, 404 for a context the config
/// lacks.
async fn get_context(
    State(s): State<AppState>,
    ApiPath(name): ApiPath<String>,
) -> Result<Response, ApiError> {
    context_name(&name)?;
    let v = projects_of(&s)?.context_view(&name).await?;
    Ok(Json(v).into_response())
}

/// `PUT /api/contexts/<name>` (body `{"text": "<the table>"}`): check the text and replace
/// that table in config.toml in one atomic write; live at once. 413 for a text over the
/// limit, 422 for one the check refuses (nothing is written).
async fn put_context(
    State(s): State<AppState>,
    ApiPath(name): ApiPath<String>,
    ApiJson(b): ApiJson<ContextBody>,
) -> Result<Response, ApiError> {
    context_name(&name)?;
    if b.text.len() > crate::config::MAX_CONTEXT_TEXT_BYTES {
        return Err(ApiError::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            format!(
                "context text is over {} bytes",
                crate::config::MAX_CONTEXT_TEXT_BYTES
            ),
        ));
    }
    let p = projects_of(&s)?;
    match p.edit_context(&name, &b.text) {
        Ok(_) => {}
        Err(crate::projects::ProjectError::Invalid(m)) => {
            return Err(ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, m));
        }
        Err(e) => return Err(e.into()),
    }
    let v = p.context_view(&name).await?;
    Ok(Json(v).into_response())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ContextFieldBody {
    field: String,
    /// A string (`repo_url_template`, `image`), a list of strings (`providers`,
    /// `toolchains`) or a whole number (`stage_max_secs`); `null` removes the key.
    value: serde_json::Value,
}

/// The TOML value for a JSON one of a context field; `None` for `null`.
fn context_field_value(v: &serde_json::Value) -> Result<Option<toml::Value>, ApiError> {
    use serde_json::Value as J;
    let bad = |m: &str| ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, m.to_string());
    Ok(match v {
        J::Null => None,
        J::String(s) => Some(toml::Value::String(s.clone())),
        J::Number(n) => Some(toml::Value::Integer(
            n.as_u64()
                .and_then(|n| i64::try_from(n).ok())
                .ok_or_else(|| bad("the value is not a whole number of at least 0"))?,
        )),
        J::Array(a) => Some(toml::Value::Array(
            a.iter()
                .map(|x| match x {
                    J::String(s) => Ok(toml::Value::String(s.clone())),
                    _ => Err(bad("a list holds only text")),
                })
                .collect::<Result<_, _>>()?,
        )),
        _ => return Err(bad("the value is text, a list of text, a number or null")),
    })
}

/// `PUT /api/contexts/<name>/field` (body `{"field": "image", "value": "..."}`): set one
/// setting of the table, the rest of the file untouched, through the same checks as a
/// table edit. An empty list of `toolchains` or a null value removes the key. 422 for a
/// value the check refuses (nothing is written).
async fn put_context_field(
    State(s): State<AppState>,
    ApiPath(name): ApiPath<String>,
    ApiJson(b): ApiJson<ContextFieldBody>,
) -> Result<Response, ApiError> {
    context_name(&name)?;
    let mut value = context_field_value(&b.value)?;
    if b.field == "toolchains" && matches!(&value, Some(toml::Value::Array(a)) if a.is_empty()) {
        value = None;
    }
    let p = projects_of(&s)?;
    match p.edit_context_field(&name, &b.field, value.as_ref()) {
        Ok(_) => {}
        Err(crate::projects::ProjectError::Invalid(m)) => {
            return Err(ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, m));
        }
        Err(e) => return Err(e.into()),
    }
    let v = p.context_view(&name).await?;
    Ok(Json(v).into_response())
}

/// `DELETE /api/contexts/<name>`: remove the table when no project uses it (409 names the
/// projects) and it is not the only context.
async fn delete_context(
    State(s): State<AppState>,
    ApiPath(name): ApiPath<String>,
) -> Result<Response, ApiError> {
    context_name(&name)?;
    match projects_of(&s)?.remove_context(&name).await {
        Err(crate::projects::ProjectError::Invalid(m)) => {
            Err(ApiError::new(StatusCode::CONFLICT, m))
        }
        Err(e) => Err(e.into()),
        Ok(()) => Ok(Json(serde_json::json!({ "removed": name })).into_response()),
    }
}

async fn create_project(
    State(s): State<AppState>,
    ApiJson(n): ApiJson<NewProject>,
) -> Result<Response, ApiError> {
    let c = projects_of(&s)?.create(n, ACTOR).await?;
    Ok((StatusCode::CREATED, Json(c)).into_response())
}

async fn add_project(
    State(s): State<AppState>,
    ApiJson(a): ApiJson<ExistingProject>,
) -> Result<Response, ApiError> {
    let a = projects_of(&s)?.add(a).await?;
    Ok((StatusCode::CREATED, Json(a)).into_response())
}

async fn refresh_agent_setup(
    State(s): State<AppState>,
    ApiPath(name): ApiPath<String>,
) -> Result<Response, ApiError> {
    let rows = projects_of(&s)?.refresh_agent_setup_listed(&name).await?;
    Ok(Json(rows).into_response())
}

async fn get_toolchains(
    State(s): State<AppState>,
    ApiPath(name): ApiPath<String>,
) -> Result<Response, ApiError> {
    let info = projects_of(&s)?.toolchains(&name).await?;
    Ok(Json(info).into_response())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ToolchainsBody {
    toolchains: Vec<String>,
}

async fn put_toolchains(
    State(s): State<AppState>,
    ApiPath(name): ApiPath<String>,
    ApiJson(b): ApiJson<ToolchainsBody>,
) -> Result<Response, ApiError> {
    let done = projects_of(&s)?
        .set_toolchains(&name, &b.toolchains)
        .await?;
    Ok(Json(done).into_response())
}

async fn image_preview(
    State(s): State<AppState>,
    ApiPath(name): ApiPath<String>,
) -> Result<Response, ApiError> {
    let p = projects_of(&s)?.image_preview(&name).await?;
    Ok(Json(p).into_response())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ImageBody {
    code: String,
    answer: String,
}

async fn image_confirm(
    State(s): State<AppState>,
    ApiPath(name): ApiPath<String>,
    ApiJson(b): ApiJson<ImageBody>,
) -> Result<Response, ApiError> {
    let done = projects_of(&s)?
        .image_confirm(&name, &b.code, &b.answer)
        .await?;
    Ok(Json(done).into_response())
}

async fn removal_preview(
    State(s): State<AppState>,
    ApiPath(name): ApiPath<String>,
) -> Result<Response, ApiError> {
    let p = projects_of(&s)?.removal_preview(&name).await?;
    Ok(Json(p).into_response())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RemoveBody {
    confirm: String,
    code: String,
}

async fn remove_project(
    State(s): State<AppState>,
    ApiPath(name): ApiPath<String>,
    ApiJson(b): ApiJson<RemoveBody>,
) -> Result<Response, ApiError> {
    let done = projects_of(&s)?.remove(&name, &b.confirm, &b.code).await?;
    Ok(Json(done).into_response())
}

/// The token is in this body only; it is never logged or echoed.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TokenBody {
    token: String,
}

async fn store_github_token(
    State(s): State<AppState>,
    ApiPath(name): ApiPath<String>,
    ApiJson(b): ApiJson<TokenBody>,
) -> Result<Response, ApiError> {
    // Spaces and line breaks from a copy off a wrapped screen are dropped (a token has none).
    let token = crate::claude_login::Pasted::new(crate::claude_login::clean_token(&b.token));
    let done = projects_of(&s)?
        .store_github_token(&name, token.expose())
        .await?;
    Ok(Json(done).into_response())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PlaybookBody {
    text: String,
}

/// The playbooks folder and the registered spelling of `name`: 400 for a bad name, 503
/// with no folder, 404 for an unregistered project.
fn playbook_target(s: &AppState, name: &str) -> Result<(PathBuf, String), ApiError> {
    if !crate::projects::valid_name(name) {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            format!("not a valid project name: {name}"),
        ));
    }
    let dir = s.playbooks_dir.clone().ok_or_else(|| {
        ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "playbooks are not available on this server",
        )
    })?;
    let project = s.store.registered_name(name).ok_or_else(|| {
        ApiError::new(
            StatusCode::NOT_FOUND,
            format!("no project named \"{name}\""),
        )
    })?;
    Ok((dir, project))
}

async fn blocking_plain<T: Send + 'static>(
    f: impl FnOnce() -> T + Send + 'static,
) -> Result<T, ApiError> {
    tokio::task::spawn_blocking(f).await.map_err(|e| {
        eprintln!("millhouse: playbook task failed: {e}");
        ApiError::internal()
    })
}

/// A project's playbook file (or the template and built-in steps when it has none).
async fn get_playbook(
    State(s): State<AppState>,
    ApiPath(name): ApiPath<String>,
) -> Result<Response, ApiError> {
    let (dir, project) = playbook_target(&s, &name)?;
    let view = blocking_plain(move || crate::playbooks::view_project(&dir, &project))
        .await?
        .map_err(|e| {
            eprintln!("millhouse: {e}");
            ApiError::internal()
        })?;
    Ok(Json(view).into_response())
}

/// Check and save a project's playbook; nothing is written when it does not parse.
async fn put_playbook(
    State(s): State<AppState>,
    ApiPath(name): ApiPath<String>,
    ApiJson(b): ApiJson<PlaybookBody>,
) -> Result<Response, ApiError> {
    use crate::playbooks;
    let (dir, project) = playbook_target(&s, &name)?;
    if b.text.len() > playbooks::MAX_PLAYBOOK_BYTES {
        return Err(ApiError::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            format!("playbook is over {} bytes", playbooks::MAX_PLAYBOOK_BYTES),
        ));
    }
    let text = b.text;
    let view = blocking_plain(move || {
        playbooks::parse(&playbooks::file_name(&project), &text)
            .map_err(|e| ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, e))?;
        playbooks::save_project(&dir, &project, &text).map_err(|e| {
            eprintln!("millhouse: {e}");
            ApiError::internal()
        })?;
        playbooks::view_project(&dir, &project).map_err(|e| {
            eprintln!("millhouse: {e}");
            ApiError::internal()
        })
    })
    .await??;
    let _ = s.changes.send(());
    Ok(Json(view).into_response())
}

/// The full ticket name of `/tickets/{project}/{number}`, checked before any path is
/// built from it: 400 for a bad project name, 404 for an unregistered project or a
/// number that is not a canonical `T-<n>`. The project is in its registered spelling.
async fn path_id(s: &AppState, project: &str, number: &str) -> Result<String, ApiError> {
    if !crate::projects::valid_name(project) {
        return Err(ApiError::new(StatusCode::BAD_REQUEST, "bad project name"));
    }
    let (store, name) = (s.store.clone(), project.to_string());
    let registered = blocking_plain(move || store.registered_name(&name))
        .await?
        .ok_or_else(|| {
            ApiError::new(
                StatusCode::NOT_FOUND,
                format!("no project named \"{project}\""),
            )
        })?;
    crate::ticket_id::TicketId::from_parts(&registered, number)
        .map(|t| t.to_string())
        .map_err(|e| ApiError::new(StatusCode::NOT_FOUND, e.to_string()))
}

async fn create_ticket(
    State(s): State<AppState>,
    ApiJson(n): ApiJson<NewTicket>,
) -> Result<Response, ApiError> {
    let t = blocking(move || s.store.create(n, ACTOR)).await?;
    Ok((StatusCode::CREATED, Json(t)).into_response())
}

async fn get_ticket(
    State(s): State<AppState>,
    ApiPath((project, number)): ApiPath<(String, String)>,
) -> Result<Response, ApiError> {
    let id = path_id(&s, &project, &number).await?;
    let t = blocking(move || s.store.get(&id)).await?;
    Ok(Json(t).into_response())
}

async fn patch_ticket(
    State(s): State<AppState>,
    ApiPath((project, number)): ApiPath<(String, String)>,
    ApiJson(p): ApiJson<TicketPatch>,
) -> Result<Response, ApiError> {
    let id = path_id(&s, &project, &number).await?;
    let t = blocking(move || s.store.update(&id, p, ACTOR)).await?;
    Ok(Json(t).into_response())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StatusBody {
    status: Status,
    #[serde(default)]
    note: Option<String>,
}

async fn set_status(
    State(s): State<AppState>,
    ApiPath((project, number)): ApiPath<(String, String)>,
    ApiJson(b): ApiJson<StatusBody>,
) -> Result<Response, ApiError> {
    let id = path_id(&s, &project, &number).await?;
    let t = blocking(move || s.store.set_status(&id, b.status, b.note.as_deref(), ACTOR)).await?;
    Ok(Json(t).into_response())
}

async fn queue(
    State(s): State<AppState>,
    ApiPath((project, number)): ApiPath<(String, String)>,
) -> Result<Response, ApiError> {
    let id = path_id(&s, &project, &number).await?;
    let t = blocking(move || s.store.queue(&id, ACTOR)).await?;
    Ok(Json(t).into_response())
}

async fn unqueue(
    State(s): State<AppState>,
    ApiPath((project, number)): ApiPath<(String, String)>,
) -> Result<Response, ApiError> {
    let id = path_id(&s, &project, &number).await?;
    let t = blocking(move || s.store.unqueue(&id, ACTOR)).await?;
    Ok(Json(t).into_response())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CommentBody {
    text: String,
}

async fn add_comment(
    State(s): State<AppState>,
    ApiPath((project, number)): ApiPath<(String, String)>,
    ApiJson(b): ApiJson<CommentBody>,
) -> Result<Response, ApiError> {
    let id = path_id(&s, &project, &number).await?;
    let t = blocking(move || s.store.comment(&id, &b.text, ACTOR)).await?;
    Ok(Json(t).into_response())
}

#[derive(Deserialize)]
struct UploadQuery {
    name: String,
}

async fn upload_attachment(
    State(s): State<AppState>,
    ApiPath((project, number)): ApiPath<(String, String)>,
    ApiQuery(q): ApiQuery<UploadQuery>,
    ApiBytes(body): ApiBytes,
) -> Result<Response, ApiError> {
    let id = path_id(&s, &project, &number).await?;
    let a = blocking(move || s.store.add_attachment(&id, &q.name, &body, ACTOR)).await?;
    Ok((StatusCode::CREATED, Json(a)).into_response())
}

fn not_plain(id: &str, name: &str) -> StoreError {
    StoreError::Invalid(format!("{id} attachment {name:?} is not a plain file"))
}

/// Open `dir/name` for reading without following any symlink: `dir` is opened with
/// `O_NOFOLLOW | O_DIRECTORY`, `name` relative to it with `O_NOFOLLOW` (and
/// `O_NONBLOCK`, so a planted FIFO cannot hang the request), and `fstat` on the open
/// descriptor must say "regular file" (`ErrorKind::InvalidInput` otherwise).
fn open_plain_file(dir: &Path, name: &str) -> io::Result<File> {
    let dir = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_DIRECTORY | libc::O_CLOEXEC)
        .open(dir)?;
    let cname = std::ffi::CString::new(name)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "NUL in name"))?;
    // SAFETY: `dir` stays open for the call and `cname` is NUL-terminated.
    let fd = unsafe {
        libc::openat(
            dir.as_raw_fd(),
            cname.as_ptr(),
            libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC,
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `fd` is a fresh descriptor that nothing else owns.
    let file = unsafe { File::from_raw_fd(fd) };
    if !file.metadata()?.file_type().is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "not a regular file",
        ));
    }
    Ok(file)
}

/// Open a listed attachment. [`Store::attachment_path`] validates id and name and
/// checks the listing; [`open_plain_file`] closes the window between that check and
/// the open, so a symlink swapped in afterwards is still refused.
fn open_attachment(store: &Store, id: &str, name: &str) -> Result<(File, Attachment), StoreError> {
    let path = store.attachment_path(id, name)?;
    let meta = store
        .get(id)?
        .attachments
        .into_iter()
        .find(|a| a.name == name)
        .ok_or_else(|| StoreError::NotFound(format!("{id} attachment {name}")))?;
    let dir = path
        .parent()
        .ok_or_else(|| StoreError::Io("attachment path has no folder".into()))?;
    let file = open_plain_file(dir, name).map_err(|e| match e.raw_os_error() {
        Some(libc::ELOOP) | Some(libc::ENOTDIR) => not_plain(id, name),
        Some(libc::ENOENT) => StoreError::NotFound(format!("{id} attachment {name}")),
        _ if e.kind() == io::ErrorKind::InvalidInput => not_plain(id, name),
        _ => StoreError::Io(e.to_string()),
    })?;
    Ok((file, meta))
}

/// RFC 5987 encoding for `filename*=`: everything but unreserved characters as `%XX`.
fn encode_filename(name: &str) -> String {
    name.bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
                (b as char).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect()
}

async fn download_attachment(
    State(s): State<AppState>,
    ApiPath((project, number, name)): ApiPath<(String, String, String)>,
) -> Result<Response, ApiError> {
    let id = path_id(&s, &project, &number).await?;
    let n = name.clone();
    let (file, meta) = blocking(move || open_attachment(&s.store, &id, &n)).await?;
    let len = file.metadata().map(|m| m.len()).ok();
    let content_type = HeaderValue::from_str(&meta.media_type)
        .unwrap_or_else(|_| HeaderValue::from_static("application/octet-stream"));
    let disposition = HeaderValue::from_str(&format!(
        "attachment; filename*=UTF-8''{}",
        encode_filename(&name)
    ))
    .map_err(|_| ApiError::internal())?;
    let body = Body::from_stream(ReaderStream::new(tokio::fs::File::from_std(file)));
    let mut res = Response::new(body);
    let h = res.headers_mut();
    h.insert(header::CONTENT_TYPE, content_type);
    h.insert(header::CONTENT_DISPOSITION, disposition);
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    // Uploaded content is never run as a page on this origin.
    h.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static("default-src 'none'; sandbox"),
    );
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    if let Some(len) = len {
        h.insert(header::CONTENT_LENGTH, HeaderValue::from(len));
    }
    Ok(res)
}

async fn remove_attachment(
    State(s): State<AppState>,
    ApiPath((project, number, name)): ApiPath<(String, String, String)>,
) -> Result<Response, ApiError> {
    let id = path_id(&s, &project, &number).await?;
    blocking(move || s.store.remove_attachment(&id, &name, ACTOR)).await?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

#[derive(Deserialize)]
struct AnswerBody {
    text: String,
}

/// Hand the owner's answer to the running runner, which checks and writes everything.
async fn answer_ticket(
    State(s): State<AppState>,
    ApiPath((project, number)): ApiPath<(String, String)>,
    ApiJson(body): ApiJson<AnswerBody>,
) -> Result<Json<crate::ticket::Ticket>, ApiError> {
    let id = path_id(&s, &project, &number).await?;
    // An unknown ticket is a 404, as on the other routes.
    let id2 = id.clone();
    let store = s.store.clone();
    blocking(move || store.get(&id2)).await?;
    let answer = s
        .runner
        .answerer()
        .ok_or_else(|| ApiError::new(StatusCode::CONFLICT, "the runner is not running"))?;
    match answer(id, body.text).await {
        Ok(t) => Ok(Json(t)),
        Err(e) => Err(match e {
            AnswerError::NotWaiting | AnswerError::NoRun | AnswerError::Removing(_) => {
                ApiError::new(StatusCode::CONFLICT, e.to_string())
            }
            AnswerError::Empty | AnswerError::TooLong | AnswerError::Reserved => {
                ApiError::new(StatusCode::BAD_REQUEST, e.to_string())
            }
            // The detail may name files; log it here, never send it.
            AnswerError::Store(m) => {
                eprintln!("millhouse: answer failed: {m}");
                ApiError::internal()
            }
        }),
    }
}

/// The owner hands the ticket's steered session back to the pipeline (the web's button
/// for `/next`).
async fn hand_back(
    State(s): State<AppState>,
    ApiPath((project, number)): ApiPath<(String, String)>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let id = path_id(&s, &project, &number).await?;
    let id2 = id.clone();
    let store = s.store.clone();
    blocking(move || store.get(&id2)).await?;
    let hand_back = s
        .runner
        .hand_backer()
        .ok_or_else(|| ApiError::new(StatusCode::CONFLICT, "the runner is not running"))?;
    match hand_back(id).await {
        Ok(h) => {
            let how = match h {
                HandBack::Typed => "typed",
                HandBack::Cleared => "cleared",
            };
            Ok(Json(serde_json::json!({ "handed_back": how })))
        }
        Err(
            e @ (HandBackError::NoSession
            | HandBackError::Done
            | HandBackError::Closed
            | HandBackError::Removing(_)
            | HandBackError::Moving(_)),
        ) => Err(ApiError::new(StatusCode::CONFLICT, e.to_string())),
        Err(HandBackError::Store(m)) => {
            eprintln!("millhouse: hand-back failed: {m}");
            Err(ApiError::internal())
        }
    }
}

/// Whether the ticket's agent is in the middle of a turn (voice control waits for its end).
async fn ticket_turn(
    State(s): State<AppState>,
    ApiPath((project, number)): ApiPath<(String, String)>,
) -> Result<Json<crate::runner_state::Turn>, ApiError> {
    let id = path_id(&s, &project, &number).await?;
    let id2 = id.clone();
    let store = s.store.clone();
    blocking(move || store.get(&id2)).await?;
    let read = s
        .runner
        .turn_reader()
        .ok_or_else(|| ApiError::new(StatusCode::CONFLICT, "the runner is not running"))?;
    match read(id).await {
        Ok(t) => Ok(Json(t)),
        Err(HandBackError::Store(m)) => {
            eprintln!("millhouse: reading the agent's turn failed: {m}");
            Err(ApiError::internal())
        }
        Err(e) => Err(ApiError::new(StatusCode::CONFLICT, e.to_string())),
    }
}

/// The ticket's kept agent session `(sandbox, tmux)`, started if needed and `start` is set
/// (else a gone session is 410 Gone).
async fn session_of(s: &AppState, id: String, start: bool) -> Result<(String, String), ApiError> {
    let id2 = id.clone();
    let store = s.store.clone();
    blocking(move || store.get(&id2)).await?;
    let ensure = s
        .runner
        .sessioner()
        .ok_or_else(|| ApiError::new(StatusCode::CONFLICT, "the runner is not running"))?;
    match ensure(id, start).await {
        Ok(found) => Ok(found),
        Err(e @ HandBackError::Closed) => Err(ApiError::new(StatusCode::GONE, e.to_string())),
        Err(HandBackError::NoSession) => Err(ApiError::new(
            StatusCode::CONFLICT,
            "the ticket has no agent session yet",
        )),
        Err(e @ (HandBackError::Done | HandBackError::Removing(_) | HandBackError::Moving(_))) => {
            Err(ApiError::new(StatusCode::CONFLICT, e.to_string()))
        }
        Err(HandBackError::Store(m)) => {
            eprintln!("millhouse: session start failed: {m}");
            Err(ApiError::internal())
        }
    }
}

/// The body of `POST /api/tickets/{project}/{number}/terminal`.
#[derive(serde::Deserialize)]
struct TerminalBody {
    cols: u16,
    rows: u16,
    /// Whether a session that is not running is started (the default); when false, such a
    /// session is 410 Gone.
    #[serde(default = "yes")]
    start: bool,
}

fn yes() -> bool {
    true
}

/// Hands out a one-time websocket path to the ticket's session. The body, optional, is
/// the starting size `{"cols":…,"rows":…}`, with `"start": false` to not start a session
/// that is not running.
async fn open_terminal(
    State(s): State<AppState>,
    ApiPath((project, number)): ApiPath<(String, String)>,
    ApiBytes(body): ApiBytes,
) -> Result<Json<serde_json::Value>, ApiError> {
    let id = path_id(&s, &project, &number).await?;
    let (size, start) = if body.is_empty() {
        (Size::default(), true)
    } else {
        let TerminalBody { cols, rows, start } = serde_json::from_slice(&body)
            .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e.to_string()))?;
        let size = Size::checked(cols, rows).ok_or_else(|| {
            ApiError::new(
                StatusCode::BAD_REQUEST,
                "cols must be 2..=500 and rows 2..=200",
            )
        })?;
        (size, start)
    };
    // `path_id` gave a full name already.
    let tid: crate::ticket_id::TicketId = id.parse().map_err(|_| ApiError::internal())?;
    let (sandbox, tmux) = session_of(&s, id.clone(), start).await?;
    match s.terminals.issue(&tid, &sandbox, &tmux, size) {
        Ok(nonce) => Ok(Json(
            serde_json::json!({ "path": format!("/ws/terminal/{nonce}") }),
        )),
        Err(e) => {
            eprintln!("millhouse: terminal for {id} refused: {e}");
            Err(ApiError::internal())
        }
    }
}

/// Bridges a redeemed terminal over a websocket (protocol in `crate::terminal`). Outside
/// the bearer token: the one-time nonce is the credential, and `Origin` must be ours.
async fn terminal_ws(
    State(terminals): State<Arc<Terminals>>,
    ApiPath(nonce): ApiPath<String>,
    allowed: Option<Extension<AllowedHosts>>,
    headers: HeaderMap,
    upgrade: ws::Upgrade,
) -> Result<Response, ApiError> {
    if !origin_allowed(&headers, allowed.as_ref().map(|Extension(a)| a)) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "unexpected Origin header",
        ));
    }
    let pending = terminals
        .redeem(&nonce, std::time::Instant::now())
        .ok_or_else(|| ApiError::new(StatusCode::UNAUTHORIZED, "unknown or expired terminal"))?;
    let bridge = terminals
        .spawn(pending)
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    // No frame over twice the input limit is held in memory.
    let config = WebSocketConfig::default()
        .max_frame_size(Some(2 * MAX_INPUT))
        .max_message_size(Some(2 * MAX_INPUT));
    Ok(upgrade.on_upgrade(config, move |ws| bridge_socket(ws, bridge)))
}

/// The largest binary frame a client may send.
const MAX_INPUT: usize = 131072;
/// The close code for a frame over [`MAX_INPUT`] (message too big).
const TOO_BIG: u16 = 1009;

#[derive(Deserialize)]
struct Resize {
    #[serde(rename = "type")]
    kind: String,
    cols: u16,
    rows: u16,
}

/// `{"type":"focus","on":bool}`: the viewer's focus; on makes this bridge own the size.
#[derive(Deserialize)]
struct Focus {
    #[serde(rename = "type")]
    kind: String,
    on: bool,
}

/// `{"type":"size","cols":N,"rows":N,"owner":bool}`: the window's size (its owner's), and
/// whether this viewer is that owner.
fn size_text(v: crate::terminal::View) -> String {
    serde_json::json!({
        "type": "size",
        "cols": v.size.cols,
        "rows": v.size.rows,
        "owner": v.owner,
    })
    .to_string()
}

/// Pumps bytes both ways until the socket goes or the child exits. Dropping the bridge
/// kills only the attach client.
async fn bridge_socket(mut ws: ws::Socket, mut bridge: Bridge) {
    let mut output = std::mem::replace(&mut bridge.output, mpsc::channel(1).1);
    let mut exit = std::mem::replace(&mut bridge.exit, tokio::sync::oneshot::channel().1);
    let mut keys = bridge.keys.clone();
    let mut view = bridge.view.clone();
    // The first view goes out before anything else, so the viewer knows the window's size
    // from the start, and it always precedes an immediate exit (select! picks at random).
    let first = *view.borrow_and_update();
    if ws
        .send(Message::Text(size_text(first).into()))
        .await
        .is_err()
    {
        return;
    }
    let mut view_open = true;
    let bridge = Arc::new(bridge);
    // A pty write blocks while the child is not reading; meanwhile output keeps flowing
    // and no more input is taken.
    let mut writing: Option<tokio::task::JoinHandle<io::Result<()>>> = None;
    let mut output_open = true;
    let mut keys_open = true;
    loop {
        tokio::select! {
            r = async { writing.as_mut().expect("guarded").await }, if writing.is_some() => {
                writing = None;
                if !matches!(r, Ok(Ok(()))) {
                    return;
                }
            }
            chunk = output.recv(), if output_open => match chunk {
                Some(c) => {
                    if ws.send(Message::Binary(c.into())).await.is_err() {
                        return;
                    }
                }
                None => output_open = false,
            },
            code = &mut exit => {
                let code = code.ok().flatten();
                // The last output before the exit, so it is not lost.
                let drain = async {
                    while let Some(c) = output.recv().await {
                        ws.send(Message::Binary(c.into())).await?;
                    }
                    Ok::<_, ws::Error>(())
                };
                if let Ok(Err(_)) = tokio::time::timeout(Duration::from_millis(500), drain).await {
                    return;
                }
                let code = code.map_or("null".to_string(), |c| c.to_string());
                let text = format!(r#"{{"type":"exit","code":{code}}}"#);
                if ws.send(Message::Text(text.into())).await.is_ok() {
                    ws::close(ws, 1000).await;
                }
                return;
            }
            // A size key goes through the same write path as input, between two inputs.
            // Its failure does not end the socket: the child may be gone already, and
            // the exit branch reports that.
            changed = keys.changed(), if writing.is_none() && keys_open => match changed {
                Ok(()) => {
                    let key = size_key(*keys.borrow_and_update());
                    let br = bridge.clone();
                    writing = Some(tokio::task::spawn_blocking(move || {
                        let _ = br.write(key);
                        Ok(())
                    }));
                }
                Err(_) => keys_open = false,
            },
            // `{"type":"size","cols":N,"rows":N,"owner":bool}`: the window's size (its
            // owner's), and whether this viewer is that owner.
            changed = view.changed(), if view_open => match changed {
                Ok(()) => {
                    let text = size_text(*view.borrow_and_update());
                    if ws.send(Message::Text(text.into())).await.is_err() {
                        return;
                    }
                }
                Err(_) => view_open = false,
            },
            msg = ws.next(), if writing.is_none() => match msg {
                Some(Ok(Message::Binary(b))) => {
                    if b.len() > MAX_INPUT {
                        return ws::close(ws, TOO_BIG).await;
                    }
                    let br = bridge.clone();
                    writing = Some(tokio::task::spawn_blocking(move || br.write(&b)));
                }
                Some(Ok(Message::Text(t))) => {
                    if let Ok(r) = serde_json::from_str::<Resize>(t.as_str())
                        && r.kind == "resize"
                        && let Some(size) = Size::checked(r.cols, r.rows)
                    {
                        let _ = bridge.resize(size);
                    } else if let Ok(f) = serde_json::from_str::<Focus>(t.as_str())
                        && f.kind == "focus"
                    {
                        bridge.focus(f.on);
                    }
                }
                // Past the socket's own cap the frame is refused with its payload unread.
                Some(Err(ws::Error::Capacity(_))) => return ws::close(ws, TOO_BIG).await,
                Some(Ok(Message::Close(_))) | Some(Err(_)) | None => return,
                Some(Ok(_)) => {}
            },
        }
    }
}

#[derive(Deserialize)]
struct AskBeforeBody {
    on: bool,
}

/// The ticket's "ask before each step" switch.
async fn set_ask_before(
    State(s): State<AppState>,
    ApiPath((project, number)): ApiPath<(String, String)>,
    ApiJson(body): ApiJson<AskBeforeBody>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let id = path_id(&s, &project, &number).await?;
    let id2 = id.clone();
    let store = s.store.clone();
    blocking(move || store.get(&id2)).await?;
    let set = s
        .runner
        .ask_before_setter()
        .ok_or_else(|| ApiError::new(StatusCode::CONFLICT, "the runner is not running"))?;
    match set(id, body.on).await {
        Ok(()) => Ok(Json(serde_json::json!({ "ask_before": body.on }))),
        Err(e @ (HandBackError::Removing(_) | HandBackError::Moving(_))) => {
            Err(ApiError::new(StatusCode::CONFLICT, e.to_string()))
        }
        Err(m) => {
            eprintln!("millhouse: ask-before switch failed: {m}");
            Err(ApiError::internal())
        }
    }
}

#[derive(Deserialize)]
struct MessageBody {
    text: String,
    /// What a message does when no run is under way: start a follow-up run, or
    /// (`quick`) only be typed into the session.
    #[serde(default)]
    mode: crate::runner_state::Mode,
    /// Refused when set: sub-agents are reached through the session.
    #[serde(default)]
    agent: Option<String>,
    /// Images sent with it, base64 encoded.
    #[serde(default)]
    images: Vec<crate::images::ImageIn>,
}

/// Send a message to the agent of a ticket; the runner checks everything and routes it
/// by the ticket's state. 202 with where it went: `sent` (typed into the session),
/// `held` (typed when the agent stops), `started` (a follow-up run) or `queued`.
async fn message_agent(
    State(s): State<AppState>,
    ApiPath((project, number)): ApiPath<(String, String)>,
    ApiJson(body): ApiJson<MessageBody>,
) -> Result<(StatusCode, Json<serde_json::Value>), ApiError> {
    let id = path_id(&s, &project, &number).await?;
    use crate::images::MessageError;
    let id2 = id.clone();
    let store = s.store.clone();
    blocking(move || store.get(&id2)).await?;
    // Decoding an image is CPU work: off the async threads.
    let given = body.images;
    let images = tokio::task::spawn_blocking(move || crate::images::check_images(&given))
        .await
        .map_err(|_| ApiError::internal())?
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e.to_string()))?;
    let send = s
        .runner
        .messenger()
        .ok_or_else(|| ApiError::new(StatusCode::CONFLICT, "the runner is not running"))?;
    let m = crate::runner_state::Message {
        text: body.text,
        mode: body.mode,
        agent: body.agent,
        images,
    };
    match send(id, m).await {
        Ok(sent) => Ok((
            StatusCode::ACCEPTED,
            Json(serde_json::json!({ "status": sent })),
        )),
        Err(e) => Err(match e {
            MessageError::Empty
            | MessageError::TooLong
            | MessageError::BadAgent
            | MessageError::Reserved
            | MessageError::Image(_) => ApiError::new(StatusCode::BAD_REQUEST, e.to_string()),
            // The detail may name files; log it here, never send it.
            MessageError::Store(m) => {
                eprintln!("millhouse: message failed: {m}");
                ApiError::internal()
            }
            _ => ApiError::new(StatusCode::CONFLICT, e.to_string()),
        }),
    }
}

#[derive(Deserialize)]
struct PaneImageBody {
    image: crate::images::ImageIn,
}

/// Keep an image pasted into the ticket's session in its attachments share; answers
/// `{"path": ...}`, the file as the sandbox sees it.
async fn pane_image(
    State(s): State<AppState>,
    ApiPath((project, number)): ApiPath<(String, String)>,
    ApiJson(body): ApiJson<PaneImageBody>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let id = path_id(&s, &project, &number).await?;
    use crate::images::MessageError;
    let id2 = id.clone();
    let store = s.store.clone();
    blocking(move || store.get(&id2)).await?;
    let given = [body.image];
    let mut images = tokio::task::spawn_blocking(move || crate::images::check_images(&given))
        .await
        .map_err(|_| ApiError::internal())?
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e.to_string()))?;
    let keep = s
        .runner
        .pane_imager()
        .ok_or_else(|| ApiError::new(StatusCode::CONFLICT, "the runner is not running"))?;
    let image = images.pop().ok_or_else(ApiError::internal)?;
    match keep(id, image).await {
        Ok(path) => Ok(Json(serde_json::json!({ "path": path }))),
        Err(MessageError::Store(m)) => {
            eprintln!("millhouse: pane image failed: {m}");
            Err(ApiError::internal())
        }
        Err(e) => Err(ApiError::new(StatusCode::CONFLICT, e.to_string())),
    }
}

fn rfc3339(t: time::OffsetDateTime) -> Option<String> {
    t.format(&time::format_description::well_known::Rfc3339)
        .ok()
}

/// Claude's rate limit windows as the status line last reported them, or `{}`.
async fn usage_readings(State(s): State<AppState>) -> Json<serde_json::Value> {
    let reading = s.usage.and_then(|u| u.current());
    Json(match reading {
        Some(r) => serde_json::to_value(r).unwrap_or_else(|_| serde_json::json!({})),
        None => serde_json::json!({}),
    })
}

/// The steps the runner would run for ticket `id`, from its project's playbook file.
async fn ticket_plan(
    State(s): State<AppState>,
    ApiPath((project, number)): ApiPath<(String, String)>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let id = path_id(&s, &project, &number).await?;
    use crate::playbooks::{self, StepKind};
    let (store, dir) = (s.store.clone(), s.playbooks_dir.clone());
    let sel = blocking(move || {
        let t = store.get(&id)?;
        let project = t.project.as_deref().and_then(|p| store.registered_name(p));
        let file = match (dir, project) {
            (Some(d), Some(p)) => playbooks::load_project(&d, &p).unwrap_or_else(|e| {
                eprintln!("millhouse: {e}");
                None
            }),
            _ => None,
        };
        Ok(playbooks::selection(file.as_ref()))
    })
    .await?;
    let kind = |k: &StepKind| match k {
        StepKind::Run(_) => "run",
        StepKind::Instruction(_) => "instruction",
        StepKind::Skill(_) => "skill",
    };
    let built_in = |name: &str, kind: &str| serde_json::json!({ "name": name, "kind": kind });
    let defs = |v: &[playbooks::StepDef]| -> Vec<serde_json::Value> {
        v.iter().map(|d| built_in(&d.name, kind(&d.kind))).collect()
    };
    // The order of `playbooks::describe`; the on-retry steps are not part of a first try.
    let mut steps = vec![built_in("prepare", "run")];
    steps.extend(defs(&sel.before));
    steps.push(built_in("agent", "instruction"));
    steps.push(built_in("check-result", "run"));
    steps.extend(defs(&sel.after));
    steps.push(built_in(crate::playbook::PULL_REQUEST, "instruction"));
    Ok(Json(serde_json::json!({
        "files": sel.files, "steps": steps,
        "run_max_usd": sel.run_max_usd, "attempts": sel.attempts
    })))
}

/// The last MCP tool calls, newest first.
async fn mcp_calls_list(State(s): State<AppState>) -> Json<Vec<crate::mcp_calls::Call>> {
    Json(s.mcp_calls.recent())
}

/// The machines that run tickets: one today. `in_use` counts the runs that hold a
/// slot, which are all but those waiting for an answer or a usage-limit pause (or for a
/// slot itself).
async fn computers(State(s): State<AppState>) -> Json<serde_json::Value> {
    let in_use = s
        .runner
        .steps()
        .iter()
        .filter(|(_, p)| p.waiting.is_none())
        .count();
    let mut list = vec![serde_json::json!({
        "name": this_computer(), "local": true, "max_concurrent": s.max_concurrent,
        "in_use": in_use, "seen": rfc3339(time::OffsetDateTime::now_utc())
    })];
    if let Some(r) = &s.remotes {
        let r = r.clone();
        match tokio::task::spawn_blocking(move || r.states()).await {
            Ok(Ok(states)) => list.extend(states.into_iter().map(|c| {
                let mut v = serde_json::json!({
                    "name": c.name, "local": false, "ssh": c.ssh, "state": c.state
                });
                if let Some(e) = c.error {
                    v["error"] = e.into();
                }
                v
            })),
            // A broken file is shown on the list; this Mac's board still works.
            Ok(Err(e)) => list[0]["computers_error"] = e.into(),
            Err(_) => {}
        }
    }
    Json(serde_json::Value::Array(list))
}

fn remotes_of(s: &AppState) -> Result<&Remotes, ApiError> {
    s.remotes.as_ref().ok_or_else(|| {
        ApiError::new(
            StatusCode::NOT_FOUND,
            "this server shows no other computers",
        )
    })
}

fn check_origin(
    headers: &HeaderMap,
    allowed: Option<&Extension<AllowedHosts>>,
) -> Result<(), ApiError> {
    if origin_allowed(headers, allowed.map(|Extension(a)| a)) {
        Ok(())
    } else {
        Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "unexpected Origin header",
        ))
    }
}

/// The body of `POST /api/computers`: the entry, and whether to save it when the check
/// fails.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AddComputerBody {
    name: String,
    ssh: String,
    #[serde(default)]
    millhouse: Option<String>,
    #[serde(default)]
    osh: Option<String>,
    #[serde(default)]
    claude: Option<String>,
    #[serde(default)]
    anyway: bool,
}

/// Checks the computer over ssh, then saves it to `computers.toml` when the check passed
/// (or `anyway`). The answer is `{"saved": bool, "check": ...}`; a bad field is 400.
async fn add_computer(
    State(s): State<AppState>,
    allowed: Option<Extension<AllowedHosts>>,
    headers: HeaderMap,
    ApiBytes(body): ApiBytes,
) -> Result<Json<serde_json::Value>, ApiError> {
    check_origin(&headers, allowed.as_ref())?;
    let r = remotes_of(&s)?.clone();
    let b: AddComputerBody = serde_json::from_slice(&body)
        .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e.to_string()))?;
    let anyway = b.anyway;
    let computer = NewComputer {
        name: b.name,
        ssh: b.ssh,
        millhouse: b.millhouse,
        osh: b.osh,
        claude: b.claude,
    };
    let (c, check, saved) =
        crate::computers::check::check_and_add(r.home(), &computer, anyway, &r.ssh_program())
            .await
            .map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, e))?;
    Ok(Json(serde_json::json!({
        "name": c.name, "saved": saved, "check": check
    })))
}

/// Removes the computer from `computers.toml` and closes its link.
async fn remove_computer(
    State(s): State<AppState>,
    allowed: Option<Extension<AllowedHosts>>,
    headers: HeaderMap,
    ApiPath(name): ApiPath<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    check_origin(&headers, allowed.as_ref())?;
    let r = remotes_of(&s)?.clone();
    let home = r.home().to_path_buf();
    let n = name.clone();
    tokio::task::spawn_blocking(move || crate::computers::file::remove(&home, &n))
        .await
        .map_err(|_| ApiError::internal())?
        .map_err(|e| {
            if e.starts_with("no computer") {
                ApiError::new(StatusCode::NOT_FOUND, e)
            } else {
                ApiError::new(StatusCode::BAD_REQUEST, e)
            }
        })?;
    r.close(&name).await;
    // Watchers of the overview hear of it now, not at the next scan.
    if let Some(o) = &s.overview {
        o.rescan();
    }
    Ok(Json(serde_json::json!({ "removed": name })))
}

/// `/api/computers/{name}/proxy/<rest>`: the request, checked, to that computer's
/// `/api/<rest>` (see `crate::computers::remotes`). The raw path is used, so an encoded
/// `/` stays inside its segment and is refused there.
async fn proxy_computer(
    State(s): State<AppState>,
    allowed: Option<Extension<AllowedHosts>>,
    OriginalUri(uri): OriginalUri,
    req: Request,
) -> Result<Response, ApiError> {
    check_origin(req.headers(), allowed.as_ref())?;
    let r = remotes_of(&s)?.clone();
    let not_found = || ApiError::new(StatusCode::NOT_FOUND, "no such API route");
    let rest = uri
        .path()
        .strip_prefix("/api/computers/")
        .ok_or_else(not_found)?;
    let (raw_name, rest) = rest.split_once("/proxy/").ok_or_else(not_found)?;
    let segs = crate::computers::remotes::segments(raw_name).ok_or_else(not_found)?;
    let [name] = &segs[..] else {
        return Err(not_found());
    };
    let (parts, body) = req.into_parts();
    Ok(
        r.forward(name, parts.method, rest, uri.query(), &parts.headers, body)
            .await,
    )
}

/// The terminal websocket of another computer's ticket. Outside the bearer token like
/// [`terminal_ws`]: `Origin` must be ours, and the remote's one-time nonce is the
/// credential (the remote checks it).
async fn remote_terminal_ws(
    State(remotes): State<Option<Remotes>>,
    ApiPath((name, nonce)): ApiPath<(String, String)>,
    allowed: Option<Extension<AllowedHosts>>,
    headers: HeaderMap,
    upgrade: ws::Upgrade,
) -> Result<Response, ApiError> {
    check_origin(&headers, allowed.as_ref())?;
    let remotes = remotes.ok_or_else(|| {
        ApiError::new(
            StatusCode::NOT_FOUND,
            "this server shows no other computers",
        )
    })?;
    let remote = match remotes.terminal(&name, &nonce).await {
        Ok(r) => r,
        Err(resp) => return Ok(*resp),
    };
    let config = WebSocketConfig::default()
        .max_frame_size(Some(2 * MAX_INPUT))
        .max_message_size(Some(2 * MAX_INPUT));
    Ok(upgrade.on_upgrade(config, move |ws| remote.bridge(ws, MAX_INPUT)))
}

/// Dollars per UTC hour today: saved steps by their run's start, plus what the running
/// steps have used so far, in the current hour.
async fn cost_today(State(s): State<AppState>) -> Result<Json<serde_json::Value>, ApiError> {
    Ok(Json(cost_json(&s).await?))
}

async fn cost_json(s: &AppState) -> Result<serde_json::Value, ApiError> {
    let now = time::OffsetDateTime::now_utc();
    let day = format!(
        "{:04}{:02}{:02}",
        now.year(),
        u8::from(now.month()),
        now.day()
    );
    let saved = s.transcripts.clone();
    let mut hours =
        tokio::task::spawn_blocking(move || saved.map(|t| t.cost_on(&day)).unwrap_or([0.0; 24]))
            .await
            .map_err(|_| ApiError::internal())?;
    hours[usize::from(now.hour())] += s
        .runner
        .steps()
        .iter()
        .map(|(_, p)| p.spent_usd)
        .sum::<f64>();
    Ok(serde_json::json!({
        "total_usd": hours.iter().sum::<f64>(), "hours": hours
    }))
}

async fn runner_status(State(s): State<AppState>) -> Json<serde_json::Value> {
    Json(runner_json(&s))
}

fn runner_json(s: &AppState) -> serde_json::Value {
    let (running, reason) = s.runner.snapshot();
    let steps = s.runner.steps();
    // A run waiting before its first step has no step progress: only its id and why.
    let before: Vec<_> = s
        .runner
        .pre_waits()
        .into_iter()
        .filter(|(id, _)| !steps.iter().any(|(s, _)| s == id))
        .map(|(id, why)| (id.clone(), serde_json::json!({ "id": id, "waiting": why })))
        .collect();
    let mut tickets: Vec<(String, serde_json::Value)> = steps
        .into_iter()
        .map(|(id, p)| {
            let mut v = serde_json::json!({
                "id": id, "step": p.step, "index": p.index, "total": p.total, "attempt": p.attempt,
                "spent_usd": p.spent_usd, "waiting_until": p.waiting_until.and_then(rfc3339),
                "job": p.job, "claude": p.claude, "waiting": p.waiting.map(WaitReason::as_str),
                "steering": p.steering, "held": p.held, "ready": p.ready,
                "run_start": p.run_start, "steps": p.times
            });
            // Only while the ticket waits for the owner.
            if let Some(q) = p.question {
                v["question"] = q.into();
            }
            (id, v)
        })
        .chain(before)
        .collect();
    tickets.sort_by(|a, b| a.0.cmp(&b.0));
    let tickets: Vec<_> = tickets.into_iter().map(|(_, v)| v).collect();
    let paused: Vec<_> = s
        .runner
        .pauses()
        .into_iter()
        .map(|(context, until)| serde_json::json!({ "context": context, "until": rfc3339(until) }))
        .collect();
    let chat: serde_json::Map<String, serde_json::Value> = s
        .runner
        .chats()
        .into_iter()
        .map(|(id, c)| (id, serde_json::to_value(c).unwrap_or_default()))
        .collect();
    let claude_tokens: serde_json::Map<String, serde_json::Value> = s
        .runner
        .claude_tokens()
        .into_iter()
        .map(|(name, h)| (name, serde_json::to_value(h).unwrap_or_default()))
        .collect();
    serde_json::json!({
        "running": running, "reason": reason, "tickets": tickets, "paused": paused,
        "chat": chat, "claude_tokens": claude_tokens
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TokenCheckBody {
    #[serde(default)]
    provider: Option<String>,
}

/// A pasted Claude token: only in this body, zeroed when dropped, never logged or echoed.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ClaudeTokenBody {
    #[serde(default)]
    provider: Option<String>,
    token: crate::claude_login::Pasted,
    /// Store it without the pre-check: the owner's "store anyway" after a pre-check that
    /// could not tell.
    #[serde(default)]
    unchecked: bool,
}

/// `POST /api/claude-token`: pre-check a pasted token on this computer, store it as the
/// Claude provider's credential (`osh mcp provider update` on stdin), then check it;
/// answers what the check found. Refused by Claude is 422, a pre-check that could not
/// tell is 424 (nothing stored either way; `unchecked: true` stores it without one).
/// This Mac's own: the board proxy never forwards it (a remote computer's token is
/// pasted on that computer).
async fn store_claude_token(
    State(s): State<AppState>,
    ApiJson(b): ApiJson<ClaudeTokenBody>,
) -> Result<Json<crate::claude_login::TokenHealth>, ApiError> {
    use crate::claude_login::{CLAUDE_PROVIDER, TokenStoreError as E};
    let store = s
        .runner
        .token_storer()
        .ok_or_else(|| ApiError::new(StatusCode::CONFLICT, "the runner is not running"))?;
    let provider = b.provider.unwrap_or_else(|| CLAUDE_PROVIDER.to_string());
    // A copy off a wrapped screen carries spaces and line breaks: dropped before the
    // length check in the store (the body limit bounds the input; cleaning only shrinks it).
    let token =
        crate::claude_login::Pasted::new(crate::claude_login::clean_token(b.token.expose()));
    match store(provider, token, b.unchecked).await {
        Ok(h) => Ok(Json(h)),
        Err(E::Invalid(e)) => Err(ApiError::new(StatusCode::BAD_REQUEST, e)),
        Err(E::Unknown(e)) => Err(ApiError::new(StatusCode::CONFLICT, e)),
        Err(E::Failed(e)) => Err(ApiError::new(StatusCode::BAD_GATEWAY, e)),
        Err(E::Refused(e)) => Err(ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, e)),
        Err(E::Unchecked(e)) => Err(ApiError::new(StatusCode::FAILED_DEPENDENCY, e)),
    }
}

/// `POST /api/claude-token/check`: the smoke test of the agents' Claude token now (the
/// owner's "check again"); answers what it found. Only the Claude provider is checked.
async fn check_claude_token(
    State(s): State<AppState>,
    ApiJson(b): ApiJson<TokenCheckBody>,
) -> Result<Json<crate::claude_login::TokenHealth>, ApiError> {
    use crate::claude_login::CLAUDE_PROVIDER;
    let provider = b.provider.unwrap_or_else(|| CLAUDE_PROVIDER.to_string());
    if provider != CLAUDE_PROVIDER {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            format!("only the provider {CLAUDE_PROVIDER} holds the agents' Claude token"),
        ));
    }
    let check = s
        .runner
        .token_checker()
        .ok_or_else(|| ApiError::new(StatusCode::CONFLICT, "the runner is not running"))?;
    Ok(Json(check(provider).await))
}

/// Server-sent events: one `changed` event per message on the change channel (a
/// lagging client gets one event for everything it missed), and one each time the
/// runner's step state changes (a step starts or ends, a job or session is known), which
/// writes no ticket file, so clients see the current step without waiting for one.
/// A ticket moved to another project is a `changed` event whose data is
/// `{"from":"<old name>","to":"<new name>"}` (a lagging client gets a plain one instead);
/// every other `changed` event has data `changed`.
async fn events(State(s): State<AppState>) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let changed = || "changed".to_string();
    let steps = WatchStream::from_changes(s.runner.step_changes()).map(move |()| changed());
    let moves = BroadcastStream::new(s.store.moves()).map(move |m| {
        m.ok()
            .and_then(|m| serde_json::to_string(&m).ok())
            .unwrap_or_else(changed)
    });
    let stream = BroadcastStream::new(s.changes.subscribe())
        .map(move |_| changed())
        .merge(steps)
        .merge(moves)
        .map(|data| Ok(Event::default().event("changed").data(data)));
    Sse::new(stream).keep_alive(KeepAlive::default())
}

/// This Mac's summary, from the same bodies the routes answer with.
async fn local_summary(s: &AppState) -> Summary {
    let null = serde_json::Value::Null;
    let projects = projects_json(s).await.unwrap_or_else(|_| null.clone());
    let tickets = tickets_json(s, Filter::default())
        .await
        .unwrap_or_else(|_| null.clone());
    let cost = cost_json(s).await.ok();
    let mut sum = summarize(
        this_computer(),
        &projects,
        &tickets,
        &runner_json(s),
        cost.as_ref(),
    );
    sum.state = LinkState::Local;
    sum.seen = rfc3339(time::OffsetDateTime::now_utc());
    sum
}

/// This Mac, then every other computer of `computers.toml` in the file's order.
async fn overview_list(
    State(s): State<AppState>,
    allowed: Option<Extension<AllowedHosts>>,
    headers: HeaderMap,
) -> Result<Json<Vec<Summary>>, ApiError> {
    check_origin(&headers, allowed.as_ref())?;
    let mut all = vec![local_summary(&s).await];
    if let Some(o) = &s.overview {
        all.extend(o.summaries());
    }
    Ok(Json(all))
}

fn computer_event(name: &str) -> Event {
    Event::default()
        .event("computer")
        .data(serde_json::json!({ "computer": name }).to_string())
}

/// Server-sent events that keep the overview live while they are open: one `computer`
/// event, with data `{"computer":"<name>"}`, for each computer whose summary changed. This
/// Mac's changes (the sources of `events`) are sent at most once per rebuild interval, the
/// last change of a burst at the end of its window. A receiver that lagged gets one event
/// for every computer of the list now.
async fn overview_events(
    State(s): State<AppState>,
    allowed: Option<Extension<AllowedHosts>>,
    headers: HeaderMap,
) -> Result<Sse<impl Stream<Item = Result<Event, Infallible>>>, ApiError> {
    check_origin(&headers, allowed.as_ref())?;
    let every = match &s.remotes {
        Some(r) => r.times().rebuild_every,
        None => crate::computers::overview::REBUILD_EVERY,
    };
    let overview = s.overview.clone();
    // Subscribed before the stream is returned: nothing between is missed.
    let mut theirs = overview.as_ref().map(Overview::changes);
    let watch = overview.as_ref().map(Overview::watch);
    let steps = WatchStream::from_changes(s.runner.step_changes()).map(|()| ());
    let moves = BroadcastStream::new(s.store.moves()).map(|_| ());
    let mut mine = Box::pin(
        BroadcastStream::new(s.changes.subscribe())
            .map(|_| ())
            .merge(steps)
            .merge(moves),
    );
    let (tx, rx) = mpsc::channel::<String>(64);
    // The task holds the watch; it ends, and the watch with it, when the client leaves.
    tokio::spawn(async move {
        let _watch = watch;
        let mut next_allowed = tokio::time::Instant::now();
        let mut pending = false;
        loop {
            let names: Vec<String> = tokio::select! {
                () = tx.closed() => return,
                () = tokio::time::sleep_until(next_allowed), if pending => {
                    pending = false;
                    next_allowed = tokio::time::Instant::now() + every;
                    vec![this_computer().to_string()]
                }
                c = mine.next() => {
                    if c.is_none() {
                        return;
                    }
                    if tokio::time::Instant::now() >= next_allowed {
                        next_allowed = tokio::time::Instant::now() + every;
                        vec![this_computer().to_string()]
                    } else {
                        pending = true;
                        vec![]
                    }
                }
                r = async {
                    match theirs.as_mut() {
                        Some(t) => Some(t.recv().await),
                        None => std::future::pending().await,
                    }
                } => match r {
                    Some(Ok(name)) => vec![name],
                    Some(Err(RecvError::Lagged(_))) => {
                        let mut all = vec![this_computer().to_string()];
                        if let Some(o) = &overview {
                            all.extend(o.summaries().into_iter().map(|s| s.name));
                        }
                        all
                    }
                    Some(Err(RecvError::Closed)) | None => return,
                },
            };
            for n in names {
                if tx.send(n).await.is_err() {
                    return;
                }
            }
        }
    });
    let stream = ReceiverStream::new(rx).map(|n| Ok(computer_event(&n)));
    Ok(Sse::new(stream).keep_alive(KeepAlive::default()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn open_plain_file_follows_no_symlink_and_refuses_non_files() {
        let d = tempfile::tempdir().unwrap();
        let dir = d.path().join("att");
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join("ok.txt"), "ok").unwrap();
        std::fs::write(d.path().join("secret"), "s").unwrap();
        assert!(open_plain_file(&dir, "ok.txt").is_ok());

        symlink(d.path().join("secret"), dir.join("link")).unwrap();
        let e = open_plain_file(&dir, "link").unwrap_err();
        assert_eq!(e.raw_os_error(), Some(libc::ELOOP), "{e}");

        let linked_dir = d.path().join("linked");
        symlink(&dir, &linked_dir).unwrap();
        assert!(open_plain_file(&linked_dir, "ok.txt").is_err());

        std::fs::create_dir(dir.join("sub")).unwrap();
        let e = open_plain_file(&dir, "sub").unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::InvalidInput);

        // A FIFO is refused at once instead of blocking until a writer appears.
        let fifo = std::ffi::CString::new(dir.join("pipe").to_str().unwrap()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) }, 0);
        let e = open_plain_file(&dir, "pipe").unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::InvalidInput);
    }

    const TOKEN: &str = "test-token";

    #[test]
    fn overview_routes_are_not_forwarded() {
        use crate::computers::remotes::upstream_path;
        assert_eq!(upstream_path(&axum::http::Method::GET, "overview"), None);
        assert_eq!(
            upstream_path(&axum::http::Method::GET, "overview/events"),
            None
        );
    }

    /// A router over a store whose only registered project is `bob`.
    fn bob_app() -> (tempfile::TempDir, Router) {
        let d = tempfile::tempdir().unwrap();
        let projects = d.path().join("projects");
        std::fs::create_dir(&projects).unwrap();
        std::fs::write(
            projects.join("bob.toml"),
            "context = \"personal\"\ncreated_at = \"2026-11-21T10:00:00Z\"\n",
        )
        .unwrap();
        let store = Store::open(
            d.path().join("tickets"),
            d.path().join("ticket-numbers.toml"),
            1024 * 1024,
        )
        .unwrap()
        .with_projects_dir(projects);
        let web = d.path().join("web");
        std::fs::create_dir(&web).unwrap();
        let app = router(
            store,
            TOKEN.into(),
            web,
            broadcast::channel(4).0,
            HostPaths::default(),
        );
        (d, app)
    }

    async fn call(app: &Router, method: &str, uri: &str, body: Body) -> (StatusCode, String) {
        use http_body_util::BodyExt;
        use tower::ServiceExt;
        let r = axum::http::Request::builder()
            .method(method)
            .uri(uri)
            .header(header::AUTHORIZATION, format!("Bearer {TOKEN}"))
            .header(header::CONTENT_TYPE, "application/json")
            .body(body)
            .unwrap();
        let res = app.clone().oneshot(r).await.unwrap();
        let status = res.status();
        let b = res.into_body().collect().await.unwrap().to_bytes();
        (status, String::from_utf8_lossy(&b).into_owned())
    }

    fn error_of(body: &str) -> String {
        serde_json::from_str::<serde_json::Value>(body).unwrap()["error"]
            .as_str()
            .unwrap()
            .to_string()
    }

    #[tokio::test]
    async fn two_part_routes_reach_the_ticket() {
        let (_d, app) = bob_app();
        let new = r#"{"title":"t","project":"bob","description":"d"}"#;
        let (st, body) = call(&app, "POST", "/api/tickets", Body::from(new)).await;
        assert_eq!(st, StatusCode::CREATED, "{body}");
        let v: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["id"], "bob/T-0001");

        let (st, body) = call(&app, "GET", "/api/tickets/bob/T-0001", Body::empty()).await;
        assert_eq!(st, StatusCode::OK, "{body}");
        let (st, body) = call(&app, "POST", "/api/tickets/bob/T-0001/queue", Body::empty()).await;
        assert_eq!(st, StatusCode::OK, "{body}");
        let v: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["status"], "queued");

        let base = "/api/tickets/bob/T-0001/attachments";
        let (st, body) = call(&app, "POST", &format!("{base}?name=a.txt"), "hi".into()).await;
        assert_eq!(st, StatusCode::CREATED, "{body}");
        let (st, body) = call(&app, "GET", &format!("{base}/a.txt"), Body::empty()).await;
        assert_eq!((st, body.as_str()), (StatusCode::OK, "hi"));
        let (st, _) = call(&app, "DELETE", &format!("{base}/a.txt"), Body::empty()).await;
        assert_eq!(st, StatusCode::NO_CONTENT);
        let (st, _) = call(&app, "GET", &format!("{base}/a.txt"), Body::empty()).await;
        assert_eq!(st, StatusCode::NOT_FOUND);

        let (st, body) = call(&app, "GET", "/api/tickets/bob/T-0001/runs", Body::empty()).await;
        assert_eq!((st, body.as_str()), (StatusCode::OK, "[]"));
    }

    /// A router over a store whose registered projects are `alice` and `bob`.
    fn alice_bob_app() -> (tempfile::TempDir, Router) {
        let d = tempfile::tempdir().unwrap();
        let projects = d.path().join("projects");
        std::fs::create_dir(&projects).unwrap();
        for name in ["alice", "bob"] {
            std::fs::write(
                projects.join(format!("{name}.toml")),
                "context = \"personal\"\ncreated_at = \"2026-11-21T10:00:00Z\"\n",
            )
            .unwrap();
        }
        let store = Store::open(
            d.path().join("tickets"),
            d.path().join("ticket-numbers.toml"),
            1024 * 1024,
        )
        .unwrap()
        .with_projects_dir(projects);
        let web = d.path().join("web");
        std::fs::create_dir(&web).unwrap();
        let app = router(
            store,
            TOKEN.into(),
            web,
            broadcast::channel(4).0,
            HostPaths::default(),
        );
        (d, app)
    }

    #[tokio::test]
    async fn events_carry_both_names_on_a_move() {
        use http_body_util::BodyExt;
        use tower::ServiceExt;
        let (_d, app) = alice_bob_app();
        let new = r#"{"title":"t","project":"alice","description":"d"}"#;
        let (st, body) = call(&app, "POST", "/api/tickets", Body::from(new)).await;
        assert_eq!(st, StatusCode::CREATED, "{body}");
        let r = axum::http::Request::builder()
            .uri("/api/events")
            .header(header::AUTHORIZATION, format!("Bearer {TOKEN}"))
            .body(Body::empty())
            .unwrap();
        let res = app.clone().oneshot(r).await.unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let (st, body) = call(
            &app,
            "PATCH",
            "/api/tickets/alice/T-0001",
            Body::from(r#"{"project":"bob"}"#),
        )
        .await;
        assert_eq!(st, StatusCode::OK, "{body}");
        let v: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["id"], "bob/T-0001");
        let mut body = res.into_body();
        let frame = tokio::time::timeout(Duration::from_secs(2), body.frame())
            .await
            .expect("no event within 2 s of a move")
            .unwrap()
            .unwrap();
        let text = String::from_utf8(frame.into_data().unwrap().to_vec()).unwrap();
        assert!(text.contains("event: changed"), "{text}");
        assert!(
            text.contains(r#"data: {"from":"alice/T-0001","to":"bob/T-0001"}"#),
            "{text}"
        );
    }

    #[tokio::test]
    async fn moving_a_queued_ticket_is_refused() {
        let (_d, app) = alice_bob_app();
        let new = r#"{"title":"t","project":"alice","description":"d"}"#;
        call(&app, "POST", "/api/tickets", Body::from(new)).await;
        let (st, body) = call(
            &app,
            "POST",
            "/api/tickets/alice/T-0001/queue",
            Body::empty(),
        )
        .await;
        assert_eq!(st, StatusCode::OK, "{body}");
        let (st, body) = call(
            &app,
            "PATCH",
            "/api/tickets/alice/T-0001",
            Body::from(r#"{"project":"bob"}"#),
        )
        .await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{body}");
        assert!(
            error_of(&body).contains(crate::store::MOVE_ONLY_BACKLOG),
            "{body}"
        );
    }

    #[tokio::test]
    async fn bad_ticket_paths_are_refused_before_any_path_is_built() {
        let (_d, app) = bob_app();
        let new = r#"{"title":"t","project":"bob"}"#;
        assert_eq!(
            call(&app, "POST", "/api/tickets", Body::from(new)).await.0,
            StatusCode::CREATED
        );
        let get = |uri: &'static str| {
            let app = app.clone();
            async move { call(&app, "GET", uri, Body::empty()).await }
        };
        for uri in ["/api/tickets/..%2Fx/T-0001", "/api/tickets/.x/T-0001"] {
            let (st, body) = get(uri).await;
            assert!(
                st == StatusCode::BAD_REQUEST || st == StatusCode::NOT_FOUND,
                "{uri}: {st} {body}"
            );
        }
        let (st, body) = get("/api/tickets/.x/T-0001").await;
        assert_eq!(
            (st, error_of(&body)),
            (StatusCode::BAD_REQUEST, "bad project name".into())
        );
        let (st, body) = get("/api/tickets/nope/T-0001").await;
        assert_eq!(
            (st, error_of(&body)),
            (StatusCode::NOT_FOUND, "no project named \"nope\"".into())
        );
        for uri in [
            "/api/tickets/bob/T-1",
            "/api/tickets/bob%2FT-0001",
            "/api/tickets/T-0001",
            "/api/tickets/T-0001/queue",
        ] {
            assert_eq!(get(uri).await.0, StatusCode::NOT_FOUND, "{uri}");
        }
        // A bad project name is refused on a route that writes, too.
        let (st, _) = call(
            &app,
            "POST",
            "/api/tickets/..%2Fx/T-0001/attachments?name=a",
            "x".into(),
        )
        .await;
        assert!(
            st == StatusCode::BAD_REQUEST || st == StatusCode::NOT_FOUND,
            "{st}"
        );
    }

    #[test]
    fn host_check_is_exact() {
        let allowed = ["127.0.0.1:7878".to_string(), "localhost:7878".to_string()];
        let h = |v: &str| {
            let mut m = HeaderMap::new();
            m.insert(header::HOST, v.parse().unwrap());
            m
        };
        assert!(host_allowed(&h("LOCALHOST:7878"), None, &allowed));
        assert!(host_allowed(
            &HeaderMap::new(),
            Some("127.0.0.1:7878"),
            &allowed
        ));
        assert!(!host_allowed(
            &h("127.0.0.1:7878"),
            Some("evil:7878"),
            &allowed
        ));
        let mut two = h("127.0.0.1:7878");
        two.append(header::HOST, "evil:7878".parse().unwrap());
        assert!(!host_allowed(&two, None, &allowed));
    }
}

/// The live route looks at the runner status at least this often, even untold.
const LIVE_LOOK_EVERY: Duration = Duration::from_secs(1);
/// Once a step has moved on, how long the live route waits for the rest of its job's
/// events (the follower sends them within one read interval of the job's end).
const LIVE_DRAIN_MAX: Duration = Duration::from_secs(10);
/// Events waiting to go out to one client; a slower client makes its own receiver lag,
/// never the follower or other clients.
const LIVE_BUFFER: usize = 64;

/// `?job=<id>&after=<seq>`: what a reconnecting client has seen.
#[derive(Deserialize)]
struct LiveQuery {
    job: Option<String>,
    after: Option<u64>,
}

/// What a client is told while its ticket's run has no step to show yet.
const STARTING: &str = "starting";

/// Server-sent events of ticket `id`'s run, step by step (see [`live_feed`]).
async fn live_ticket(
    State(s): State<AppState>,
    ApiPath((project, number)): ApiPath<(String, String)>,
    ApiQuery(q): ApiQuery<LiveQuery>,
) -> Result<Response, ApiError> {
    let id = path_id(&s, &project, &number).await?;
    let id2 = id.clone();
    let store = s.store.clone();
    blocking(move || store.get(&id2)).await?;
    let source = s
        .runner
        .live()
        .ok_or_else(|| ApiError::new(StatusCode::CONFLICT, "the runner is not running"))?;
    let (tx, rx) = mpsc::channel(LIVE_BUFFER);
    let feed = Feed {
        status: s.runner.clone(),
        source,
        store: s.store.clone(),
        store_changes: s.changes.subscribe(),
        id,
    };
    tokio::spawn(feed.run(q, tx));
    let stream = ReceiverStream::new(rx).map(|e: LiveEvent| {
        Ok::<_, Infallible>(Event::default().json_data(&e).unwrap_or_default())
    });
    Ok(Sse::new(stream)
        .keep_alive(KeepAlive::default())
        .into_response())
}

/// The runs of ticket `id` that have saved steps, newest first.
async fn list_runs(
    State(s): State<AppState>,
    ApiPath((project, number)): ApiPath<(String, String)>,
) -> Result<Json<Vec<RunInfo>>, ApiError> {
    let id = path_id(&s, &project, &number).await?;
    let id2 = id.clone();
    let store = s.store.clone();
    blocking(move || store.get(&id2)).await?;
    let Some(t) = s.transcripts else {
        return Ok(Json(Vec::new()));
    };
    let runs = tokio::task::spawn_blocking(move || t.runs(&id))
        .await
        .map_err(|_| ApiError::internal())?;
    Ok(Json(runs))
}

/// Most events one read-back call returns (and the default).
const READ_PAGE_MAX: usize = 500;

#[derive(Deserialize)]
struct PageQuery {
    after: Option<u64>,
    limit: Option<usize>,
}

/// The one answer for every refused read-back: no path, no name, no file text in it.
fn no_such_step() -> ApiError {
    ApiError::new(StatusCode::NOT_FOUND, "no such saved step")
}

/// A saved step's events, `limit` at a time after `after`. `next` is the last `seq`
/// returned when more remain, else null.
async fn read_saved_step(
    State(s): State<AppState>,
    ApiPath((project, number, started, file)): ApiPath<(String, String, String, String)>,
    ApiQuery(q): ApiQuery<PageQuery>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let id = path_id(&s, &project, &number).await?;
    let t = s.transcripts.ok_or_else(no_such_step)?;
    let after = q.after.unwrap_or(0);
    let limit = q.limit.unwrap_or(READ_PAGE_MAX).clamp(1, READ_PAGE_MAX);
    let page = tokio::task::spawn_blocking(move || t.read_page(&id, &started, &file, after, limit))
        .await
        .map_err(|_| ApiError::internal())?
        .ok_or_else(no_such_step)?;
    Ok(Json(
        serde_json::json!({ "events": page.0, "next": page.1 }),
    ))
}

/// The client has gone.
struct Gone;

async fn put(tx: &mpsc::Sender<LiveEvent>, e: LiveEvent) -> Result<(), Gone> {
    tx.send(e).await.map_err(|_| Gone)
}

/// An event of the followed job the client has not seen: after `skip` (notes the
/// follower makes itself have seq 0 and always go).
fn unseen(e: &LiveEvent, skip: u64) -> bool {
    seq_of(e).is_none_or(|s| s == 0 || s > skip)
}

/// What a lagging receiver sends in place of what it missed.
fn lag_note(n: u64) -> LiveEvent {
    LiveEvent::Note {
        seq: 0,
        text: format!("this viewer fell behind: {n} events were skipped"),
    }
}

/// Send what `rx` still has (until its follower ends, at most `LIVE_DRAIN_MAX`).
async fn drain(
    mut rx: broadcast::Receiver<LiveEvent>,
    tx: &mpsc::Sender<LiveEvent>,
    skip: u64,
) -> Result<(), Gone> {
    let deadline = tokio::time::sleep(LIVE_DRAIN_MAX);
    tokio::pin!(deadline);
    loop {
        tokio::select! {
            r = rx.recv() => match r {
                Ok(e) if unseen(&e, skip) => put(tx, e).await?,
                Ok(_) => {}
                Err(RecvError::Lagged(n)) => put(tx, lag_note(n)).await?,
                Err(RecvError::Closed) => return Ok(()),
            },
            _ = &mut deadline => return Ok(()),
            _ = tx.closed() => return Err(Gone),
        }
    }
}

async fn recv_from(
    rx: &mut Option<broadcast::Receiver<LiveEvent>>,
) -> Result<LiveEvent, RecvError> {
    match rx {
        Some(r) => r.recv().await,
        None => std::future::pending().await,
    }
}

fn step_event(p: &crate::runner_state::StepProgress) -> LiveEvent {
    LiveEvent::Step {
        index: u32::try_from(p.index).unwrap_or(u32::MAX),
        total: u32::try_from(p.total).unwrap_or(u32::MAX),
        name: p.step.clone(),
        attempt: p.attempt,
        job: p.job.clone(),
        claude: p.claude,
        first_line: p.first_line,
        steering: p.steering,
        held: p.held,
        ready: p.ready.clone(),
    }
}

/// What a step event says of the session's steering: (steering, held, ready).
type Steer = (bool, bool, Option<String>);

fn steer_of(p: &crate::runner_state::StepProgress) -> Steer {
    (p.steering, p.held, p.ready.clone())
}

/// What one live client's feed reads from.
struct Feed {
    status: RunnerStatus,
    source: LiveSource,
    store: Store,
    /// The board's change feed: the ticket's status is looked at again on each message.
    store_changes: broadcast::Receiver<()>,
    id: String,
}

impl Feed {
    /// Feed one live client until its ticket has no run (or the client leaves).
    async fn run(mut self, q: LiveQuery, tx: mpsc::Sender<LiveEvent>) {
        let _ = self.follow(q, &tx).await;
    }

    /// Whether the ticket still has a run that may show a step: one is active (a follow-up
    /// run on a ticket not yet moved to `working`), or it is `working` or `needs_you` (an unreadable
    /// store counts as yes, and is looked at again).
    async fn ticket_runs(&self) -> bool {
        if self.status.is_active(&self.id) {
            return true;
        }
        let (store, id) = (self.store.clone(), self.id.clone());
        match tokio::task::spawn_blocking(move || store.get(&id)).await {
            Ok(Ok(t)) => matches!(t.status, Status::Working | Status::NeedsYou),
            Ok(Err(StoreError::Io(_))) => true,
            Ok(Err(_)) | Err(_) => false,
        }
    }

    /// The ticket's run, step by step. Each step starts with a `step` event naming its
    /// job once known, then that job's events from the first; a new job for the same
    /// step (after an answer, a usage-limit pause or a retry) gets a `step` event again,
    /// since its events count from 1. While the ticket waits with no job, a `waiting`
    /// event; before its run shows a first step, `waiting` with why `starting`, or with the run's
    /// reason while it waits before that step (for its sandbox to be created). Ends
    /// once the ticket has no step progress and is neither `working` nor `needs_you`.
    ///
    /// A reconnecting client passes `job` and `after`: when `job` is the job being
    /// followed at connect time and its step is a Claude step, no `step` event is sent
    /// and only that job's events after `after` are. A `run` step's job is always sent
    /// from its start: its numbers depend on where the follower's reads fell, so they
    /// may differ after its follower restarts.
    ///
    /// Only reads the runner status, the ticket and the job's events; it changes nothing.
    async fn follow(&mut self, q: LiveQuery, tx: &mpsc::Sender<LiveEvent>) -> Result<(), Gone> {
        let mut changes = self.status.step_changes();
        let (mut changes_open, mut store_open) = (true, true);
        let mut look = tokio::time::interval(LIVE_LOOK_EVERY);
        look.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut w = Shown::default();
        let mut resume = Some((q.job, q.after.unwrap_or(0)));
        let mut seen_step = false;
        // The last `waiting` sent before the first step: `starting`, or the run's own
        // reason while it waits before its first step.
        let mut told_before: Option<String> = None;
        // Since when the ticket is `working` with no step and no run of the runner's.
        let mut no_run_since: Option<tokio::time::Instant> = None;
        loop {
            // One snapshot for this whole look.
            let p = self.status.step_of(&self.id);
            let key = p.as_ref().map(|p| (p.index, p.attempt, p.step.clone()));
            let job = p.as_ref().and_then(|p| p.job.clone());
            // The followed job is no longer the step's: send the rest of its events first.
            if w.rx.is_some() && (key != w.step || job != w.followed) {
                if let Some(old) = w.rx.take() {
                    drain(old, tx, w.skip).await?;
                }
                continue;
            }
            match &p {
                // Before the first step: the sandbox is being made, or a slot awaited.
                None if !self.ticket_runs().await => return Ok(()),
                None => {
                    // Queued, admitted or running, a ticket may still show a step.
                    if self.status.is_active(&self.id) {
                        no_run_since = None;
                    } else {
                        let since = *no_run_since.get_or_insert_with(tokio::time::Instant::now);
                        if since.elapsed() >= self.status.no_run_limit() {
                            let text = "no run for this ticket".to_string();
                            put(tx, LiveEvent::Note { seq: 0, text }).await?;
                            return Ok(());
                        }
                    }
                    let why = self
                        .status
                        .pre_wait_of(&self.id)
                        .unwrap_or_else(|| STARTING.into());
                    if !seen_step && told_before.as_ref() != Some(&why) {
                        told_before = Some(why.clone());
                        put(tx, LiveEvent::Waiting { why }).await?;
                    }
                }
                Some(p) => {
                    seen_step = true;
                    no_run_since = None;
                    // Only at connect: the client already has this Claude job up to `after`.
                    if let Some((Some(qj), after)) = resume.take()
                        && p.claude
                        && p.job.as_ref() == Some(&qj)
                    {
                        w.step = key.clone();
                        w.announced = Some(qj);
                        w.skip_next = Some(after);
                    }
                    if key != w.step {
                        put(tx, step_event(p)).await?;
                        w.step = key;
                        w.announced = p.job.clone();
                        w.followed = None;
                        w.again_at = None;
                        w.told_wait = None;
                        w.steer = steer_of(p);
                    } else if w.steer != steer_of(p) {
                        // The owner took the session or handed it back: the same step,
                        // announced again with the new banner.
                        put(tx, step_event(p)).await?;
                        w.steer = steer_of(p);
                    }
                    self.show_job(&mut w, p, tx).await?;
                }
            }
            resume = None;
            tokio::select! {
                r = recv_from(&mut w.rx) => match r {
                    Ok(e) if unseen(&e, w.skip) => w.send(tx, e).await?,
                    Ok(_) => {}
                    Err(RecvError::Lagged(n)) => put(tx, lag_note(n)).await?,
                    // The follower has stopped. After the job's end the step moves on
                    // soon; with no end seen it may have crashed while the job runs, so
                    // the same job is subscribed to again at the next look.
                    Err(RecvError::Closed) => {
                        w.rx = None;
                        if !w.ended && !w.retry_idle {
                            w.again_at = Some(tokio::time::Instant::now() + LIVE_LOOK_EVERY);
                        }
                    }
                },
                r = changes.changed(), if changes_open => changes_open = r.is_ok(),
                r = self.store_changes.recv(), if store_open => {
                    store_open = !matches!(r, Err(RecvError::Closed));
                }
                _ = look.tick() => {}
                _ = tx.closed() => return Err(Gone),
            }
        }
    }

    /// Follow the step's job if it is a new one, or again if its follower stopped
    /// before the job's end; or tell the client why it waits.
    async fn show_job(
        &self,
        w: &mut Shown,
        p: &crate::runner_state::StepProgress,
        tx: &mpsc::Sender<LiveEvent>,
    ) -> Result<(), Gone> {
        match &p.job {
            Some(j) => {
                let again = w.followed.as_ref() == Some(j);
                let now = tokio::time::Instant::now();
                if again && w.again_at.is_none_or(|t| now < t) {
                    return Ok(());
                }
                w.again_at = None;
                w.retry_idle = again;
                if again && p.claude {
                    // Same numbers on every read: only what the client has not had.
                    w.skip = w.sent;
                } else {
                    // A `run` step's numbers may differ on a new read: from its start.
                    if again || w.announced.as_ref() != Some(j) {
                        put(tx, step_event(p)).await?;
                        w.announced = Some(j.clone());
                        w.steer = steer_of(p);
                    }
                    w.skip = w.skip_next.take().unwrap_or(0);
                }
                w.sent = w.skip;
                w.ended = false;
                let sub = (self.source)(j.clone()).since(w.skip);
                for e in sub.past {
                    if unseen(&e, w.skip) {
                        w.send(tx, e).await?;
                    }
                }
                w.rx = Some(sub.rx);
                w.followed = Some(j.clone());
                w.told_wait = None;
            }
            None => match p.waiting {
                Some(why) if w.told_wait != Some(why) => {
                    let text = why.as_str().into();
                    put(tx, LiveEvent::Waiting { why: text }).await?;
                    w.told_wait = Some(why);
                }
                Some(_) => {}
                None => w.told_wait = None,
            },
        }
        Ok(())
    }
}

/// What one live client has been told so far.
#[derive(Default)]
struct Shown {
    /// The step it was last told of: (index, attempt, name).
    step: Option<(usize, u32, String)>,
    /// The job the last `step` event named.
    announced: Option<String>,
    /// The job last followed for that step, and its events while they still come.
    followed: Option<String>,
    rx: Option<broadcast::Receiver<LiveEvent>>,
    /// Events of the followed job up to this seq are not sent (the client has them).
    skip: u64,
    /// `skip` for the next job followed (set once, by a resuming client).
    skip_next: Option<u64>,
    /// The highest `seq` of the followed job the client has (sent, or had at connect).
    sent: u64,
    /// The followed job's `end` event was sent.
    ended: bool,
    /// The followed job's follower stopped before its end: subscribe again from then.
    again_at: Option<tokio::time::Instant>,
    /// Subscribed again and nothing new sent since: a job that ended with no `end`
    /// event is not read again and again (one extra read at most).
    retry_idle: bool,
    told_wait: Option<WaitReason>,
    /// The steering the last `step` event told.
    steer: Steer,
}

impl Shown {
    /// Send an event of the followed job, noting its `seq` and whether it is the end.
    async fn send(&mut self, tx: &mpsc::Sender<LiveEvent>, e: LiveEvent) -> Result<(), Gone> {
        if let Some(n) = seq_of(&e)
            && n > self.sent
        {
            self.sent = n;
            self.retry_idle = false;
        }
        self.ended |= matches!(e, LiveEvent::End { .. });
        put(tx, e).await
    }
}
