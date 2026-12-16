//! MCP server: the ticket store as tools for the owner's Claude. Every write is
//! recorded as done by `agent`. Tool results are the same JSON as the REST API; every
//! failure is a tool error (`is_error`) carrying the store's message, never a path.

use crate::mcp_calls::McpCalls;
use crate::projects::{ExistingProject, NewProject, ProjectError, Projects};
use crate::runner_state::RunnerStatus;
use crate::store::{Filter, NewTicket, Store, StoreError, TicketEntry, TicketPatch};
use crate::ticket::{Context, Priority, Status};
use base64::Engine;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{CallToolResult, ContentBlock};
use rmcp::{tool, tool_router};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::fs::File;
use std::future::Future;
use std::io::{self, Read};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

/// Every change made through MCP is recorded as done by the agent.
const ACTOR: &str = "agent";

#[derive(Clone)]
pub struct TicketTools {
    store: Store,
    host_paths: HostPaths,
    /// Where `answer_ticket` finds the running runner.
    runner: RunnerStatus,
    /// Behind the project tools; none when the server cannot offer them.
    projects: Option<Projects>,
    /// Where every tool call is noted (tool, ticket, outcome; never arguments).
    calls: McpCalls,
}

impl TicketTools {
    /// The tickets folder is always added to `host_paths`' refused folders.
    pub fn new(
        store: Store,
        mut host_paths: HostPaths,
        runner: RunnerStatus,
        projects: Option<Projects>,
        calls: McpCalls,
    ) -> Self {
        host_paths
            .forbidden
            .push(canonical_or_absolute(store.dir()));
        TicketTools {
            store,
            host_paths,
            runner,
            projects,
            calls,
        }
    }

    /// Await `fut`, note the call in the recorder and return the result unchanged.
    async fn tracked(
        &self,
        tool: &'static str,
        ticket: Option<String>,
        fut: impl Future<Output = CallToolResult>,
    ) -> CallToolResult {
        let r = fut.await;
        let outcome = if r.is_error == Some(true) {
            Err(first_text(&r).unwrap_or_default())
        } else {
            Ok(())
        };
        self.calls.record(tool, ticket, outcome);
        r
    }

    fn projects(&self) -> Result<&Projects, CallToolResult> {
        self.projects
            .as_ref()
            .ok_or_else(|| fail("projects are not available on this server"))
    }
}

/// Where `add_attachment` may read a `path` from: inside one of `roots`, never inside
/// one of `forbidden` (the tickets folder, the millhouse home). All canonical.
#[derive(Clone, Debug, Default)]
pub struct HostPaths {
    roots: Vec<PathBuf>,
    forbidden: Vec<PathBuf>,
}

fn canonical_or_absolute(p: &Path) -> PathBuf {
    p.canonicalize()
        .or_else(|_| std::path::absolute(p))
        .unwrap_or_else(|_| p.to_path_buf())
}

impl HostPaths {
    /// Canonicalise `roots`, dropping those that do not exist, and `forbidden`, kept as
    /// absolute paths when they do not exist (yet).
    pub fn new(roots: &[PathBuf], forbidden: &[PathBuf]) -> HostPaths {
        HostPaths {
            roots: roots.iter().filter_map(|r| r.canonicalize().ok()).collect(),
            forbidden: forbidden.iter().map(|f| canonical_or_absolute(f)).collect(),
        }
    }
}

#[derive(Deserialize, JsonSchema)]
pub struct CreateParams {
    pub title: String,
    /// A registered project (see list_projects); the ticket runs in its context.
    pub project: String,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub description: String,
    pub priority: Option<Priority>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RemoveProjectParams {
    /// The project's name.
    pub name: String,
    /// The project's name again, to confirm. Leave out for a preview.
    #[serde(default)]
    pub confirm: Option<String>,
    /// The confirm_code from the preview. Leave out for a preview.
    #[serde(default)]
    pub code: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RebuildImageParams {
    /// The project's name.
    pub project: String,
    /// The owner's answer, one of the preview's `answers` (build, build and move, delete
    /// and recreate, run without it). Leave out for a preview.
    #[serde(default)]
    pub answer: Option<String>,
    /// The confirm_code from the preview. Leave out for a preview.
    #[serde(default)]
    pub code: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SetToolchainsParams {
    /// The project's name.
    pub project: String,
    /// The toolchain ids the project needs: go, zig, node, python, rust, c. Replaces the
    /// list; an id left out is removed.
    pub toolchains: Vec<String>,
}

#[derive(Deserialize, JsonSchema)]
pub struct ProjectParams {
    /// The project's name.
    pub project: String,
}

#[derive(Deserialize, JsonSchema)]
pub struct TokenStatusParams {
    /// Run the check again now (one cheap `claude -p` request in a sandbox) before answering.
    #[serde(default)]
    pub recheck: bool,
}

/// What `claude_token_status` tells the owner's Claude to do about a bad token.
pub const CLAUDE_TOKEN_HINT: &str = "ask the owner to paste a new token from claude setup-token into the TUI (A) or the web page; never ask for the token in this chat";

#[derive(Deserialize, JsonSchema)]
pub struct IdParams {
    /// the ticket's full name, <project>/T-<n>, e.g. bob/T-0001
    pub id: String,
}

#[derive(Deserialize, JsonSchema)]
pub struct AnswerParams {
    /// the ticket's full name, <project>/T-<n>, e.g. bob/T-0001
    pub id: String,
    pub text: String,
}

#[derive(Deserialize, JsonSchema)]
pub struct MessageParams {
    /// the ticket's full name, <project>/T-<n>, e.g. bob/T-0001
    pub id: String,
    pub text: String,
    /// When no run is under way: "follow_up" (default) starts a follow-up run, "quick"
    /// types the message into the session without a run.
    #[serde(default)]
    pub mode: Option<crate::runner_state::Mode>,
    /// Refused when set: sub-agents are reached through the session.
    #[serde(default)]
    pub agent: Option<String>,
    /// Images for the main agent, each base64 `data` of a PNG, JPEG, GIF or WebP file
    /// (at most 4, each at most 3840 KB), with an optional `name`.
    #[serde(default)]
    pub images: Vec<crate::images::ImageIn>,
}

#[derive(Deserialize, JsonSchema)]
pub struct ListParams {
    pub project: Option<String>,
    pub tag: Option<String>,
    pub status: Option<Status>,
    pub priority: Option<Priority>,
}

#[derive(Deserialize, JsonSchema)]
pub struct UpdateParams {
    /// the ticket's full name, <project>/T-<n>, e.g. bob/T-0001
    pub id: String,
    pub title: Option<String>,
    /// A registered project (see list_projects); another project than the ticket's own
    /// moves the ticket there with a new number (backlog tickets only).
    pub project: Option<String>,
    pub tags: Option<Vec<String>>,
    pub description: Option<String>,
    pub priority: Option<Priority>,
}

#[derive(Deserialize, JsonSchema)]
pub struct StatusParams {
    /// the ticket's full name, <project>/T-<n>, e.g. bob/T-0001
    pub id: String,
    pub status: Status,
    /// Why the status changes; recorded in the history (and shown as the reason for
    /// blocked tickets).
    pub note: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
pub struct PriorityParams {
    /// the ticket's full name, <project>/T-<n>, e.g. bob/T-0001
    pub id: String,
    pub priority: Priority,
}

#[derive(Deserialize, JsonSchema)]
pub struct CommentParams {
    /// the ticket's full name, <project>/T-<n>, e.g. bob/T-0001
    pub id: String,
    pub text: String,
}

#[derive(Deserialize, JsonSchema)]
pub struct AddAttachmentParams {
    /// the ticket's full name, <project>/T-<n>, e.g. bob/T-0001
    pub id: String,
    /// File name to store it under. Defaults to the file name of `path`.
    pub name: Option<String>,
    /// Absolute path of a regular file on this machine, inside the configured
    /// `attachment_roots` (symlinks, hidden files and the tickets folder are refused).
    /// Give exactly one of `path` and `content_base64`; base64 works for any file.
    pub path: Option<String>,
    /// The content, base64 encoded. Give exactly one of `path` and `content_base64`.
    pub content_base64: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
pub struct AttachmentParams {
    /// the ticket's full name, <project>/T-<n>, e.g. bob/T-0001
    pub id: String,
    pub name: String,
}

#[derive(Serialize)]
struct Blocked {
    ticket: crate::ticket::Ticket,
    reason: String,
    /// What kind of block a client can act on (`github_token`).
    #[serde(skip_serializing_if = "Option::is_none")]
    kind: Option<String>,
    /// What to do about a `kind` of block.
    #[serde(skip_serializing_if = "Option::is_none")]
    hint: Option<&'static str>,
    /// The question a `needs_you` ticket waits on.
    #[serde(skip_serializing_if = "Option::is_none")]
    question: Option<String>,
}

/// The line `show_blocked` gives for a block of `kind`.
const TOKEN_HINT: &str =
    "set the GitHub token in millhouse (t on the ticket, or the ticket's page on the web)";

/// A blocked ticket as `show_blocked` lists it.
fn blocked_entry(ticket: crate::ticket::Ticket) -> Blocked {
    let token = ticket.blocked_kind.as_deref() == Some(crate::github_token::GITHUB_TOKEN_KIND);
    Blocked {
        reason: ticket.blocked_reason(),
        kind: ticket.blocked_kind.clone(),
        hint: token.then_some(TOKEN_HINT),
        ticket,
        question: None,
    }
}

/// The first text block of a result.
fn first_text(r: &CallToolResult) -> Option<String> {
    r.content
        .iter()
        .find_map(|c| c.as_text().map(|t| t.text.clone()))
}

/// What `message_agent` answers for a message held while the agent is busy.
pub const HELD_TEXT: &str = "held: it will be typed when the agent stops";

fn ok_json<T: Serialize>(v: &T) -> CallToolResult {
    match serde_json::to_string(v) {
        Ok(s) => CallToolResult::success(vec![ContentBlock::text(s)]),
        Err(_) => fail("internal error"),
    }
}

fn fail(msg: impl Into<String>) -> CallToolResult {
    CallToolResult::error(vec![ContentBlock::text(msg.into())])
}

fn store_fail(e: StoreError) -> CallToolResult {
    match e {
        // The detail may name files; log it here, never send it.
        StoreError::Io(m) => {
            eprintln!("millhouse: io error: {m}");
            fail("internal error")
        }
        e => fail(e.to_string()),
    }
}

/// The context of a new project for an agent: a missing one is added when the agent gives
/// `repo_url_template` (it only ever adds; an existing context is never changed, and the
/// answer says the argument was ignored); without it the agent is told to ask its user.
async fn context_for_agent(
    s: &Projects,
    c: Context,
    template: Option<&str>,
    tool: &str,
) -> Result<Option<String>, CallToolResult> {
    let key = match c {
        Context::Personal => "personal",
        Context::Work => "work",
    };
    match (s.has_context(c), template) {
        (true, None) => Ok(None),
        (true, Some(_)) => Ok(Some(format!(
            "repo_url_template was ignored: this computer already has [contexts.{key}], and it is never changed from here"
        ))),
        (false, None) => Err(fail(s.missing_context_for_agent(c, tool).await)),
        (false, Some(t)) => s
            .add_context(key, t)
            .map(|_| Some(format!("added [contexts.{key}] to this computer's config")))
            .map_err(project_fail),
    }
}

/// `v` as JSON, with `note` in it when there is one.
fn ok_json_noted<T: Serialize>(v: &T, note: Option<String>) -> CallToolResult {
    let mut j = serde_json::to_value(v).unwrap_or_default();
    if let (Some(n), Some(o)) = (note, j.as_object_mut()) {
        let joined = match o.get("note").and_then(|x| x.as_str()) {
            Some(old) => format!("{old}; {n}"),
            None => n,
        };
        o.insert("note".into(), serde_json::Value::String(joined));
    }
    ok_json(&j)
}

fn project_fail(e: ProjectError) -> CallToolResult {
    match e {
        // The detail may name files; log it here, never send it.
        ProjectError::Io(m) => {
            eprintln!("millhouse: io error: {m}");
            fail("internal error")
        }
        e => fail(e.to_string()),
    }
}

/// Run blocking store work off the async threads and turn the outcome into a result.
async fn run<T: Serialize + Send + 'static>(
    f: impl FnOnce() -> Result<T, StoreError> + Send + 'static,
) -> CallToolResult {
    match tokio::task::spawn_blocking(f).await {
        Ok(Ok(v)) => ok_json(&v),
        Ok(Err(e)) => store_fail(e),
        Err(e) => {
            eprintln!("millhouse: store task failed: {e}");
            fail("internal error")
        }
    }
}

fn entries_with_status(store: &Store, status: Status) -> Vec<crate::ticket::Ticket> {
    let f = Filter {
        status: Some(status),
        ..Filter::default()
    };
    store
        .list(&f)
        .into_iter()
        .filter_map(|e| match e {
            TicketEntry::Ok { ticket, .. } => Some(ticket),
            TicketEntry::Broken { .. } => None,
        })
        .collect()
}

/// Largest decoded size of `b64` that is certainly reached: padding removes at most
/// two bytes. Lets an oversize string be refused before any decoding.
fn min_decoded_len(b64_len: usize) -> u64 {
    ((b64_len / 4) as u64 * 3).saturating_sub(2)
}

/// Read the regular file at `path`, at most `max` bytes, if `paths` allows it. `path`
/// must be absolute and not itself a symlink; its canonical form must have no hidden
/// (dot) component, lie in one of the roots and outside every refused folder. The
/// canonical path is opened without following a symlink (and without blocking on a
/// FIFO), and the open file must be the one that was checked (same device and inode).
/// Its type and size are checked on the descriptor; at most `max + 1` bytes are read.
/// Messages never name a path.
fn read_host_file(paths: &HostPaths, path: &str, max: u64) -> Result<Vec<u8>, StoreError> {
    let invalid = |m: &str| StoreError::Invalid(m.into());
    let refuse = || invalid("path must be a readable regular file (not a symlink)");
    if paths.roots.is_empty() {
        return Err(invalid(
            "reading attachments from a path is turned off (attachment_roots is empty); send content_base64",
        ));
    }
    let path = Path::new(path);
    if !path.is_absolute() {
        return Err(invalid("path must be absolute"));
    }
    if std::fs::symlink_metadata(path)
        .map_err(|_| refuse())?
        .file_type()
        .is_symlink()
    {
        return Err(refuse());
    }
    let canon = path.canonicalize().map_err(|_| refuse())?;
    if paths.forbidden.iter().any(|f| canon.starts_with(f)) {
        return Err(invalid(
            "path is inside the tickets folder or the millhouse home; refused",
        ));
    }
    let hidden = canon
        .components()
        .any(|c| c.as_os_str().as_encoded_bytes().starts_with(b"."));
    if hidden {
        return Err(invalid("path has a hidden (dot) component; refused"));
    }
    if !paths.roots.iter().any(|r| canon.starts_with(r)) {
        return Err(invalid(
            "path is outside the allowed attachment_roots; send content_base64 instead",
        ));
    }
    let checked = std::fs::metadata(&canon).map_err(|_| refuse())?;
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC)
        .open(&canon)
        .map_err(|_| refuse())?;
    let meta = file.metadata().map_err(|_| refuse())?;
    if meta.dev() != checked.dev() || meta.ino() != checked.ino() {
        return Err(invalid("path changed while it was opened; refused"));
    }
    if !meta.is_file() {
        return Err(refuse());
    }
    if meta.len() > max {
        return Err(StoreError::TooLarge);
    }
    read_capped(file, max)
}

fn read_capped(file: File, max: u64) -> Result<Vec<u8>, StoreError> {
    let mut buf = Vec::new();
    io::Read::take(file, max.saturating_add(1))
        .read_to_end(&mut buf)
        .map_err(|_| StoreError::Invalid("could not read the file".into()))?;
    if buf.len() as u64 > max {
        return Err(StoreError::TooLarge);
    }
    Ok(buf)
}

#[tool_router(server_handler)]
impl TicketTools {
    #[tool(
        description = "Create a ticket in the backlog. Its project must be a registered one (see list_projects); the ticket runs in that project's context. Returns the ticket."
    )]
    async fn create_ticket(&self, Parameters(p): Parameters<CreateParams>) -> CallToolResult {
        let s = self.store.clone();
        let r = run(move || {
            s.create(
                NewTicket {
                    title: p.title,
                    project: p.project,
                    tags: p.tags,
                    description: p.description,
                    priority: p.priority,
                },
                ACTOR,
            )
        })
        .await;
        let id = first_text(&r)
            .filter(|_| r.is_error != Some(true))
            .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
            .and_then(|v| v["id"].as_str().map(str::to_string));
        self.tracked("create_ticket", id, async { r }).await
    }

    #[tool(description = "Get one ticket by id, with description, history and attachments.")]
    async fn get_ticket(&self, Parameters(p): Parameters<IdParams>) -> CallToolResult {
        let s = self.store.clone();
        let id = p.id.clone();
        self.tracked("get_ticket", Some(id), run(move || s.get(&p.id)))
            .await
    }

    #[tool(
        description = "List tickets, optionally filtered. Broken files are listed with their error."
    )]
    async fn list_tickets(&self, Parameters(p): Parameters<ListParams>) -> CallToolResult {
        let s = self.store.clone();
        let fut = run(move || {
            Ok(s.list(&Filter {
                project: p.project,
                tag: p.tag,
                status: p.status,
                priority: p.priority,
            }))
        });
        self.tracked("list_tickets", None, fut).await
    }

    #[tool(
        description = "Change fields of a ticket; omitted fields stay as they are. A new project moves a backlog ticket there under that project's next number (only a ticket in backlog can move). Returns the ticket, under its new id after a move."
    )]
    async fn update_ticket(&self, Parameters(p): Parameters<UpdateParams>) -> CallToolResult {
        let s = self.store.clone();
        let id = p.id.clone();
        let fut = run(move || {
            s.update(
                &p.id,
                TicketPatch {
                    title: p.title,
                    project: p.project,
                    tags: p.tags,
                    description: p.description,
                    priority: p.priority,
                },
                ACTOR,
            )
        });
        self.tracked("update_ticket", Some(id), fut).await
    }

    #[tool(
        description = "Set the status of a ticket (backlog, queued, working, needs_you, in_review, blocked, done; needs_you cannot be set this way, only an agent question sets it) with an optional note. A ticket with a missing title or project, or whose project is not registered, cannot be queued."
    )]
    async fn set_status(&self, Parameters(p): Parameters<StatusParams>) -> CallToolResult {
        let s = self.store.clone();
        let id = p.id.clone();
        let fut = run(move || s.set_status(&p.id, p.status, p.note.as_deref(), ACTOR));
        self.tracked("set_status", Some(id), fut).await
    }

    #[tool(description = "Set the priority of a ticket (urgent, high, normal, low).")]
    async fn set_priority(&self, Parameters(p): Parameters<PriorityParams>) -> CallToolResult {
        let s = self.store.clone();
        let id = p.id.clone();
        let fut = run(move || {
            s.update(
                &p.id,
                TicketPatch {
                    priority: Some(p.priority),
                    ..TicketPatch::default()
                },
                ACTOR,
            )
        });
        self.tracked("set_priority", Some(id), fut).await
    }

    #[tool(
        description = "Queue a ticket for work. Fails when the ticket is flagged (missing title or project, or a project that is not registered)."
    )]
    async fn queue_ticket(&self, Parameters(p): Parameters<IdParams>) -> CallToolResult {
        let s = self.store.clone();
        let id = p.id.clone();
        let fut = run(move || s.queue(&p.id, ACTOR));
        self.tracked("queue_ticket", Some(id), fut).await
    }

    #[tool(description = "Take a queued ticket back to the backlog.")]
    async fn unqueue_ticket(&self, Parameters(p): Parameters<IdParams>) -> CallToolResult {
        let s = self.store.clone();
        let id = p.id.clone();
        let fut = run(move || s.unqueue(&p.id, ACTOR));
        self.tracked("unqueue_ticket", Some(id), fut).await
    }

    #[tool(description = "Add a comment to a ticket's history.")]
    async fn add_comment(&self, Parameters(p): Parameters<CommentParams>) -> CallToolResult {
        let s = self.store.clone();
        let id = p.id.clone();
        let fut = run(move || s.comment(&p.id, &p.text, ACTOR));
        self.tracked("add_comment", Some(id), fut).await
    }

    #[tool(
        description = "Attach a file to a ticket. Give exactly one of `content_base64` (works for any file) or `path` (an absolute path to a regular file inside the owner's configured attachment folders, by default Downloads, Desktop, Documents and the temp folder). `name` defaults to the file name of `path`. Size is limited."
    )]
    async fn add_attachment(
        &self,
        Parameters(p): Parameters<AddAttachmentParams>,
    ) -> CallToolResult {
        let s = self.store.clone();
        let host_paths = self.host_paths.clone();
        let id = p.id.clone();
        let fut = run(move || {
            let max = s.max_attachment_bytes();
            let (name, bytes) = match (p.path, p.content_base64) {
                (Some(path), None) => {
                    let name = match p.name {
                        Some(n) => n,
                        None => PathBuf::from(&path)
                            .file_name()
                            .and_then(|n| n.to_str())
                            .map(str::to_string)
                            .ok_or_else(|| {
                                StoreError::Invalid(
                                    "cannot derive a name from path; give `name`".into(),
                                )
                            })?,
                    };
                    (name, read_host_file(&host_paths, &path, max)?)
                }
                (None, Some(b64)) => {
                    let name = p.name.ok_or_else(|| {
                        StoreError::Invalid("`name` is required with content_base64".into())
                    })?;
                    if min_decoded_len(b64.len()) > max {
                        return Err(StoreError::TooLarge);
                    }
                    let bytes = base64::engine::general_purpose::STANDARD
                        .decode(b64.as_bytes())
                        .map_err(|_| {
                            StoreError::Invalid("content_base64 is not valid base64".into())
                        })?;
                    (name, bytes)
                }
                _ => {
                    return Err(StoreError::Invalid(
                        "give exactly one of `path` and `content_base64`".into(),
                    ));
                }
            };
            s.add_attachment(&p.id, &name, &bytes, ACTOR)
        });
        self.tracked("add_attachment", Some(id), fut).await
    }

    #[tool(description = "List the attachments of a ticket.")]
    async fn list_attachments(&self, Parameters(p): Parameters<IdParams>) -> CallToolResult {
        let s = self.store.clone();
        let id = p.id.clone();
        let fut = run(move || s.get(&p.id).map(|t| t.attachments));
        self.tracked("list_attachments", Some(id), fut).await
    }

    #[tool(description = "Remove an attachment from a ticket.")]
    async fn remove_attachment(
        &self,
        Parameters(p): Parameters<AttachmentParams>,
    ) -> CallToolResult {
        let s = self.store.clone();
        let id = p.id.clone();
        let fut = run(move || {
            s.remove_attachment(&p.id, &p.name, ACTOR)?;
            Ok(serde_json::json!({ "removed": p.name }))
        });
        self.tracked("remove_attachment", Some(id), fut).await
    }

    #[tool(
        description = "Answer the question of a ticket in status needs_you. The agent that asked resumes with the answer (1 to 4000 characters). Returns the ticket."
    )]
    async fn answer_ticket(&self, Parameters(p): Parameters<AnswerParams>) -> CallToolResult {
        let id = p.id.clone();
        self.tracked("answer_ticket", Some(id), self.answer(p))
            .await
    }

    async fn answer(&self, p: AnswerParams) -> CallToolResult {
        let Some(answer) = self.runner.answerer() else {
            return fail("the runner is not running");
        };
        // An unknown ticket gets the store's own message.
        let (s, id) = (self.store.clone(), p.id.clone());
        match tokio::task::spawn_blocking(move || s.get(&id)).await {
            Ok(Ok(_)) => {}
            Ok(Err(e)) => return store_fail(e),
            Err(_) => return fail("internal error"),
        }
        match answer(p.id, p.text).await {
            Ok(t) => ok_json(&t),
            Err(crate::runner::AnswerError::Store(m)) => {
                // The detail may name files; log it here, never send it.
                eprintln!("millhouse: answer failed: {m}");
                fail("internal error")
            }
            Err(e) => fail(e.to_string()),
        }
    }

    #[tool(
        description = "Send a message to the agent of a ticket at any time before done. While a run is under way it is typed into the ticket's session when the agent is idle (it steers: the next step waits for /next), else held and typed when the agent stops (with a question pending, it is the answer). When no run is under way it starts a follow-up run (mode \"follow_up\", default) or is typed into the session without a run (mode \"quick\"). It may start with /. 1 to 4000 characters (may be empty with images). images: up to 4 PNG, JPEG, GIF or WebP files as base64 `data` (each at most 3840 KB, optional `name`), given to the agent as file paths. Returns {\"status\":\"sent\"|\"queued\"|\"started\"}, \"held: it will be typed when the agent stops\", or why not."
    )]
    async fn message_agent(&self, Parameters(p): Parameters<MessageParams>) -> CallToolResult {
        let id = p.id.clone();
        self.tracked("message_agent", Some(id), self.message(p))
            .await
    }

    async fn message(&self, p: MessageParams) -> CallToolResult {
        use crate::images::MessageError;
        let Some(send) = self.runner.messenger() else {
            return fail("the runner is not running");
        };
        let (s, id) = (self.store.clone(), p.id.clone());
        match tokio::task::spawn_blocking(move || s.get(&id)).await {
            Ok(Ok(_)) => {}
            Ok(Err(e)) => return store_fail(e),
            Err(_) => return fail("internal error"),
        }
        // Decoding an image is CPU work: off the async threads.
        let given = p.images;
        let images =
            match tokio::task::spawn_blocking(move || crate::images::check_images(&given)).await {
                Ok(Ok(i)) => i,
                Ok(Err(e)) => return fail(e.to_string()),
                Err(_) => return fail("internal error"),
            };
        let m = crate::runner_state::Message {
            text: p.text,
            mode: p.mode.unwrap_or_default(),
            agent: p.agent,
            images,
        };
        match send(p.id, m).await {
            Ok(crate::images::Sent::Held) => {
                CallToolResult::success(vec![ContentBlock::text(HELD_TEXT)])
            }
            Ok(sent) => ok_json(&serde_json::json!({ "status": sent })),
            Err(MessageError::Store(m)) => {
                // The detail may name files; log it here, never send it.
                eprintln!("millhouse: message failed: {m}");
                fail("internal error")
            }
            Err(e) => fail(e.to_string()),
        }
    }

    #[tool(
        description = "List the registered projects, each with its context (where its tickets run), repository URL, description, ticket counts per status, its toolchains (each with its state), its image and, while or after its sandbox's image is made, image_work (step, running, error)."
    )]
    async fn list_projects(&self) -> CallToolResult {
        let fut = async {
            match self.projects() {
                Ok(p) => ok_json(&p.list().await),
                Err(e) => e,
            }
        };
        self.tracked("list_projects", None, fut).await
    }

    #[tool(
        description = "Create a project: creates a GitHub repository with the owner's `gh`, registers the project and queues a setup ticket. Optional toolchains (go, zig, node, python, rust, c) say what the project needs. If this computer has no config for the context, the answer says to ask the user for the repository URL pattern; then call again with repo_url_template (ask the user; never guess; it only adds a missing context and is ignored when the context exists). Returns the project, repo_url, the setup ticket_id and the clone_command."
    )]
    async fn create_project(&self, Parameters(p): Parameters<NewProject>) -> CallToolResult {
        let fut = async {
            match self.projects() {
                Ok(s) => {
                    let note = match context_for_agent(
                        s,
                        p.context,
                        p.repo_url_template.as_deref(),
                        "create_project",
                    )
                    .await
                    {
                        Ok(n) => n,
                        Err(r) => return r,
                    };
                    match s.create(p, ACTOR).await {
                        Ok(c) => ok_json_noted(&c, note),
                        Err(e) => project_fail(e),
                    }
                }
                Err(e) => e,
            }
        };
        self.tracked("create_project", None, fut).await
    }

    #[tool(
        description = "Register a project whose repository already exists (checked with `gh` when it is on GitHub). Toolchains are detected from the repository's files unless the optional toolchains list (go, zig, node, python, rust, c) is given. If this computer has no config for the context, the answer says to ask the user for the repository URL pattern; then call again with repo_url_template (ask the user; never guess; it only adds a missing context and is ignored when the context exists). Returns the project and an optional note."
    )]
    async fn add_project(&self, Parameters(p): Parameters<ExistingProject>) -> CallToolResult {
        let fut = async {
            match self.projects() {
                Ok(s) => {
                    let note = match context_for_agent(
                        s,
                        p.context,
                        p.repo_url_template.as_deref(),
                        "add_project",
                    )
                    .await
                    {
                        Ok(n) => n,
                        Err(r) => return r,
                    };
                    match s.add(p).await {
                        Ok(a) => ok_json_noted(&a, note),
                        Err(e) => project_fail(e),
                    }
                }
                Err(e) => e,
            }
        };
        self.tracked("add_project", None, fut).await
    }

    #[tool(
        description = "Set the toolchains a project needs (go, zig, node, python, rust, c); the current list is in list_projects. The list is replaced. A toolchain that lives in $HOME is installed at the project's next run; rust and c need a new image. Nothing running is touched and nothing is uninstalled."
    )]
    async fn set_toolchains(
        &self,
        Parameters(p): Parameters<SetToolchainsParams>,
    ) -> CallToolResult {
        let fut = async {
            match self.projects() {
                Ok(s) => match s.set_toolchains(&p.project, &p.toolchains).await {
                    Ok(r) => ok_json(&r),
                    Err(e) => project_fail(e),
                },
                Err(e) => e,
            }
        };
        self.tracked("set_toolchains", None, fut).await
    }

    #[tool(
        description = "Build the new sandbox image a project's toolchains need (rust, c): the Dockerfile comes from millhouse's catalog. First call it with only project: that changes nothing and returns the preview (the whole Dockerfile, what each answer does and loses, and a confirm_code). Show the whole Dockerfile and the answers to the owner; only with the owner's answer call it again with answer and code (valid 5 minutes, once). build (no sandbox yet), build and move (the sandbox exists: its agents are stopped, its home is archived on this computer, the sandbox is made again from the new image, the home is unpacked and checked, and the agents go on where they were) and delete and recreate (the sandbox's data is lost) start the work and return at once: its progress is image_work in list_projects. A build and move that stopped after the sandbox was deleted keeps its archive and offers only build and move, which goes on from the step it reached. run without it leaves the toolchain out and queues the waiting tickets."
    )]
    async fn rebuild_project_image(
        &self,
        Parameters(p): Parameters<RebuildImageParams>,
    ) -> CallToolResult {
        let fut = async {
            let s = match self.projects() {
                Ok(s) => s,
                Err(e) => return e,
            };
            match (p.answer, p.code) {
                (None, None) => match s.image_preview(&p.project).await {
                    Ok(mut v) => {
                        v["next"] = serde_json::Value::String(
                            "show the whole Dockerfile and the answers to the owner; to go on, call again with the owner's answer and the code"
                                .into(),
                        );
                        ok_json(&v)
                    }
                    Err(e) => project_fail(e),
                },
                (Some(answer), Some(code)) => {
                    match s.image_confirm(&p.project, &code, &answer).await {
                        Ok(v) => ok_json(&v),
                        Err(e) => project_fail(e),
                    }
                }
                _ => fail("give both answer and code from a preview, or neither; nothing changed"),
            }
        };
        self.tracked("rebuild_project_image", None, fut).await
    }

    #[tool(
        description = "Remove a project for good: stops its agents and deletes its tickets, its osh sandbox, saved runs and osh's copy of its GitHub token; the GitHub repo is kept. First call it with only name: that deletes nothing and returns what would be deleted and kept, with a confirm_code. Show that to the owner; only when the owner agrees, call it again with confirm set to the name and code set to the confirm_code (valid 5 minutes, once)."
    )]
    async fn remove_project(
        &self,
        Parameters(p): Parameters<RemoveProjectParams>,
    ) -> CallToolResult {
        let fut = async {
            let s = match self.projects() {
                Ok(s) => s,
                Err(e) => return e,
            };
            match (p.confirm, p.code) {
                (None, None) => match s.removal_preview(&p.name).await {
                    Ok(pre) => {
                        let mut v = match serde_json::to_value(&pre) {
                            Ok(v) => v,
                            Err(_) => return fail("internal error"),
                        };
                        v["next"] = serde_json::Value::String(format!(
                            "show this to the owner; to remove it, call remove_project again with confirm set to \"{}\" and code set to \"{}\"",
                            p.name, pre.confirm_code
                        ));
                        ok_json(&v)
                    }
                    Err(e) => project_fail(e),
                },
                (Some(confirm), Some(code)) => match s.remove(&p.name, &confirm, &code).await {
                    Ok(r) => ok_json(&r),
                    Err(e) => project_fail(e),
                },
                _ => fail(
                    "give both confirm and code from a preview, or neither; nothing was removed",
                ),
            }
        };
        self.tracked("remove_project", None, fut).await
    }

    #[tool(
        description = "Re-run the owner's Claude setup sync (skills, plugins, CLAUDE.md, tmux/git config) into the project's existing sandboxes. Takes minutes. A missing network policy is reported, not changed."
    )]
    async fn refresh_agent_setup(
        &self,
        Parameters(p): Parameters<ProjectParams>,
    ) -> CallToolResult {
        let fut = async {
            match self.projects() {
                Ok(s) => match s.refresh_agent_setup_listed(&p.project).await {
                    Ok(rows) => ok_json(&rows),
                    Err(e) => project_fail(e),
                },
                Err(e) => e,
            }
        };
        self.tracked("refresh_agent_setup", None, fut).await
    }

    #[tool(
        description = "The health of the agents' Claude token (osh provider claude-code): state ok, bad or unknown, when it was checked and why. A bad token pauses new Claude steps. recheck: run the check again now. Never ask for or accept a token in the chat."
    )]
    async fn claude_token_status(
        &self,
        Parameters(p): Parameters<TokenStatusParams>,
    ) -> CallToolResult {
        let fut = async {
            if p.recheck {
                let Some(check) = self.runner.token_checker() else {
                    return fail("the runner is not running");
                };
                check(crate::claude_login::CLAUDE_PROVIDER.to_string()).await;
            }
            let mut providers: serde_json::Map<String, serde_json::Value> = self
                .runner
                .claude_tokens()
                .into_iter()
                .map(|(n, h)| (n, serde_json::to_value(h).unwrap_or_default()))
                .collect();
            providers
                .entry(crate::claude_login::CLAUDE_PROVIDER)
                .or_insert_with(|| {
                    serde_json::to_value(crate::claude_login::TokenHealth {
                        reason: "not checked yet".into(),
                        ..Default::default()
                    })
                    .unwrap_or_default()
                });
            ok_json(&serde_json::json!({ "providers": providers, "hint": CLAUDE_TOKEN_HINT }))
        };
        self.tracked("claude_token_status", None, fut).await
    }

    #[tool(description = "Tickets an agent is working on (status working).")]
    async fn show_agents(&self) -> CallToolResult {
        let s = self.store.clone();
        let fut = run(move || Ok(entries_with_status(&s, Status::Working)));
        self.tracked("show_agents", None, fut).await
    }

    #[tool(
        description = "Tickets that need you: blocked tickets, each with the reason (the history entry that blocked it, with its note), then needs_you tickets, each with the question its agent asked (answer it with answer_ticket)."
    )]
    async fn show_blocked(&self) -> CallToolResult {
        let s = self.store.clone();
        let fut = run(move || {
            let blocked = entries_with_status(&s, Status::Blocked)
                .into_iter()
                .map(blocked_entry);
            let asking = entries_with_status(&s, Status::NeedsYou)
                .into_iter()
                .map(|ticket| Blocked {
                    reason: "waits for your answer".into(),
                    kind: None,
                    hint: None,
                    question: ticket.question.as_ref().map(|q| q.text.clone()),
                    ticket,
                });
            Ok(blocked.chain(asking).collect::<Vec<_>>())
        });
        self.tracked("show_blocked", None, fut).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::HAND_EDIT;
    use crate::ticket::{HistoryEntry, Ticket};
    use std::path::Path;
    use time::OffsetDateTime;

    fn ticket(entries: &[(&str, &str)]) -> Ticket {
        let mut t = Ticket::parse("T-0001", "+++\n+++\n").unwrap();
        t.status = Status::Blocked;
        t.history = entries
            .iter()
            .map(|(actor, text)| HistoryEntry {
                at: OffsetDateTime::UNIX_EPOCH,
                actor: actor.to_string(),
                text: text.to_string(),
            })
            .collect();
        t
    }

    #[tokio::test]
    async fn bare_id_is_refused_with_the_hint() {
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
            1024,
        )
        .unwrap()
        .with_projects_dir(projects);
        let calls = McpCalls::default();
        let tools = TicketTools::new(
            store,
            HostPaths::default(),
            RunnerStatus::default(),
            None,
            calls.clone(),
        );
        let new = CreateParams {
            title: "t".into(),
            project: "bob".into(),
            tags: vec![],
            description: String::new(),
            priority: None,
        };
        assert_ne!(
            tools.create_ticket(Parameters(new)).await.is_error,
            Some(true)
        );

        let id = |s: &str| Parameters(IdParams { id: s.into() });
        let r = tools.get_ticket(id("T-0001")).await;
        assert_eq!(r.is_error, Some(true));
        let text = first_text(&r).unwrap();
        assert!(
            text.contains("give the project too: <project>/T-0001"),
            "{text}"
        );

        let r = tools.get_ticket(id("bob/T-0001")).await;
        assert_ne!(r.is_error, Some(true), "{:?}", first_text(&r));
        assert_eq!(calls.recent()[0].ticket.as_deref(), Some("bob/T-0001"));

        let schema = serde_json::to_value(schemars::schema_for!(IdParams)).unwrap();
        assert_eq!(
            schema["properties"]["id"]["description"],
            "the ticket's full name, <project>/T-<n>, e.g. bob/T-0001"
        );
    }

    #[test]
    fn show_blocked_names_the_kind() {
        let mut t = ticket(&[("runner", "set status working → blocked: GitHub refused")]);
        t.blocked_kind = Some("github_token".into());
        let v = serde_json::to_value(blocked_entry(t)).unwrap();
        assert_eq!(v["kind"], "github_token");
        assert_eq!(v["hint"], TOKEN_HINT);
        let v = serde_json::to_value(blocked_entry(ticket(&[(
            "a",
            "set status working → blocked: x",
        )])))
        .unwrap();
        assert!(v.get("kind").is_none() && v.get("hint").is_none());
    }

    #[test]
    fn blocked_reason_is_the_latest_block_not_a_later_comment() {
        let t = ticket(&[
            ("agent", "set status working → blocked: old"),
            ("agent", "set status blocked → working"),
            ("agent", "set status working → blocked: need key"),
            ("me", "comment: any news?"),
        ]);
        assert_eq!(t.blocked_reason(), "set status working → blocked: need key");
        let t = ticket(&[
            ("me", "created"),
            (
                HAND_EDIT,
                "edited by hand: title, status; unknown front matter key(s): x",
            ),
            ("me", "comment: hi"),
            (HAND_EDIT, "edited by hand: statusy"),
        ]);
        assert_eq!(
            t.blocked_reason(),
            "edited by hand: title, status; unknown front matter key(s): x"
        );
        // Nothing matches: the latest entry.
        let t = ticket(&[("me", "created"), ("me", "comment: hi")]);
        assert_eq!(t.blocked_reason(), "comment: hi");
        assert_eq!(ticket(&[]).blocked_reason(), "");
    }

    /// A temp folder whose path has no dot component (tempfile's default prefix is
    /// `.tmp`), canonicalised.
    fn dir() -> (tempfile::TempDir, PathBuf) {
        let d = tempfile::Builder::new().prefix("mh-").tempdir().unwrap();
        let p = d.path().canonicalize().unwrap();
        (d, p)
    }

    fn read(paths: &HostPaths, p: &Path) -> Result<Vec<u8>, StoreError> {
        read_host_file(paths, p.to_str().unwrap(), 100)
    }

    fn refused(r: Result<Vec<u8>, StoreError>, want: &str, root: &Path) {
        match r {
            Err(StoreError::Invalid(m)) => {
                assert!(m.contains(want), "{m:?} lacks {want:?}");
                assert!(!m.contains(root.to_str().unwrap()), "{m:?} leaks a path");
                assert!(!m.contains('/'), "{m:?} leaks a path");
            }
            other => panic!("expected Invalid({want}), got {other:?}"),
        }
    }

    #[test]
    fn host_path_inside_a_root_is_read() {
        let (_d, root) = dir();
        std::fs::write(root.join("a.txt"), "hi").unwrap();
        let paths = HostPaths::new(std::slice::from_ref(&root), &[]);
        assert_eq!(read(&paths, &root.join("a.txt")).unwrap(), b"hi");
        // A root given through a symlinked path (macOS /var → /private/var) still counts.
        let paths = HostPaths::new(&[std::env::temp_dir()], &[]);
        assert_eq!(read(&paths, &root.join("a.txt")).unwrap(), b"hi");
    }

    #[test]
    fn relative_host_path_is_refused() {
        let (_d, root) = dir();
        let paths = HostPaths::new(std::slice::from_ref(&root), &[]);
        refused(read_host_file(&paths, "a.txt", 100), "absolute", &root);
        refused(read_host_file(&paths, "../a.txt", 100), "absolute", &root);
    }

    #[test]
    fn host_path_under_tickets_or_home_is_refused() {
        let (_d, root) = dir();
        let tickets = root.join("tickets");
        let home = root.join("home");
        for d in [&tickets, &home] {
            std::fs::create_dir(d).unwrap();
            std::fs::write(d.join("f.txt"), "secret").unwrap();
        }
        let paths = HostPaths::new(
            std::slice::from_ref(&root),
            &[tickets.clone(), home.clone()],
        );
        refused(read(&paths, &tickets.join("f.txt")), "refused", &root);
        refused(read(&paths, &home.join("f.txt")), "refused", &root);
        // Also when reached through `..`.
        refused(
            read(&paths, &root.join("home/../tickets/f.txt")),
            "refused",
            &root,
        );
    }

    #[test]
    fn host_path_with_a_dot_component_is_refused() {
        let (_d, root) = dir();
        std::fs::create_dir(root.join(".ssh")).unwrap();
        std::fs::write(root.join(".ssh/id"), "key").unwrap();
        std::fs::write(root.join(".env"), "x").unwrap();
        let paths = HostPaths::new(std::slice::from_ref(&root), &[]);
        refused(read(&paths, &root.join(".ssh/id")), "hidden", &root);
        refused(read(&paths, &root.join(".env")), "hidden", &root);
    }

    #[test]
    fn host_path_outside_every_root_is_refused() {
        let (_d, root) = dir();
        let (_o, outside) = dir();
        std::fs::write(outside.join("f.txt"), "x").unwrap();
        let paths = HostPaths::new(std::slice::from_ref(&root), &[]);
        refused(
            read(&paths, &outside.join("f.txt")),
            "attachment_roots",
            &outside,
        );
        // A root that does not exist is dropped, not matched by prefix.
        let paths = HostPaths::new(&[root.join("missing")], &[]);
        std::fs::write(root.join("g.txt"), "x").unwrap();
        refused(read(&paths, &root.join("g.txt")), "attachment_roots", &root);
    }

    #[test]
    fn empty_roots_turn_path_mode_off() {
        let (_d, root) = dir();
        std::fs::write(root.join("f.txt"), "x").unwrap();
        let paths = HostPaths::new(&[], &[]);
        refused(read(&paths, &root.join("f.txt")), "turned off", &root);
    }

    #[test]
    fn symlink_resolving_outside_the_roots_is_refused() {
        let (_d, root) = dir();
        let (_o, outside) = dir();
        std::fs::write(outside.join("secret"), "secret").unwrap();
        std::os::unix::fs::symlink(&outside, root.join("linked")).unwrap();
        std::os::unix::fs::symlink(outside.join("secret"), root.join("link.txt")).unwrap();
        let paths = HostPaths::new(std::slice::from_ref(&root), &[]);
        refused(
            read(&paths, &root.join("linked/secret")),
            "attachment_roots",
            &root,
        );
        refused(read(&paths, &root.join("link.txt")), "symlink", &root);
    }
}
