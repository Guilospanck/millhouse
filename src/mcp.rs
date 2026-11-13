//! MCP server: the ticket store as tools for the owner's Claude. Every write is
//! recorded as done by `agent`. Tool results are the same JSON as the REST API; every
//! failure is a tool error (`is_error`) carrying the store's message, never a path.

use crate::store::{Filter, NewTicket, Store, StoreError, TicketEntry, TicketPatch};
use crate::ticket::{Context, Priority, Status};
use base64::Engine;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{CallToolResult, ContentBlock};
use rmcp::{tool, tool_router};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::fs::File;
use std::io::{self, Read};
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;

/// Every change made through MCP is recorded as done by the agent.
const ACTOR: &str = "agent";

#[derive(Clone)]
pub struct TicketTools {
    store: Store,
}

impl TicketTools {
    pub fn new(store: Store) -> Self {
        TicketTools { store }
    }
}

#[derive(Deserialize, JsonSchema)]
pub struct CreateParams {
    pub title: String,
    pub project: String,
    pub context: Context,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub description: String,
    pub priority: Option<Priority>,
}

#[derive(Deserialize, JsonSchema)]
pub struct IdParams {
    pub id: String,
}

#[derive(Deserialize, JsonSchema)]
pub struct ListParams {
    pub project: Option<String>,
    pub context: Option<Context>,
    pub tag: Option<String>,
    pub status: Option<Status>,
    pub priority: Option<Priority>,
}

#[derive(Deserialize, JsonSchema)]
pub struct UpdateParams {
    pub id: String,
    pub title: Option<String>,
    pub project: Option<String>,
    pub context: Option<Context>,
    pub tags: Option<Vec<String>>,
    pub description: Option<String>,
    pub priority: Option<Priority>,
}

#[derive(Deserialize, JsonSchema)]
pub struct StatusParams {
    pub id: String,
    pub status: Status,
    /// Why the status changes; recorded in the history (and shown as the reason for
    /// blocked tickets).
    pub note: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
pub struct PriorityParams {
    pub id: String,
    pub priority: Priority,
}

#[derive(Deserialize, JsonSchema)]
pub struct CommentParams {
    pub id: String,
    pub text: String,
}

#[derive(Deserialize, JsonSchema)]
pub struct AddAttachmentParams {
    pub id: String,
    /// File name to store it under. Defaults to the file name of `path`.
    pub name: Option<String>,
    /// Path of a regular file on this machine (symlinks are refused). Give exactly one
    /// of `path` and `content_base64`.
    pub path: Option<String>,
    /// The content, base64 encoded. Give exactly one of `path` and `content_base64`.
    pub content_base64: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
pub struct AttachmentParams {
    pub id: String,
    pub name: String,
}

#[derive(Serialize)]
struct Blocked {
    ticket: crate::ticket::Ticket,
    reason: String,
}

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

/// Read the regular file at `path`, at most `max` bytes. The file is opened without
/// following a symlink (and without blocking on a FIFO), its type and size are checked
/// on the open descriptor before reading, and at most `max + 1` bytes are read.
fn read_host_file(path: &str, max: u64) -> Result<Vec<u8>, StoreError> {
    let refuse =
        || StoreError::Invalid("path must be a readable regular file (not a symlink)".into());
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC)
        .open(path)
        .map_err(|_| refuse())?;
    let meta = file.metadata().map_err(|_| refuse())?;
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
    #[tool(description = "Create a ticket in the backlog. Returns the ticket.")]
    async fn create_ticket(&self, Parameters(p): Parameters<CreateParams>) -> CallToolResult {
        let s = self.store.clone();
        run(move || {
            s.create(
                NewTicket {
                    title: p.title,
                    project: p.project,
                    context: p.context,
                    tags: p.tags,
                    description: p.description,
                    priority: p.priority,
                },
                ACTOR,
            )
        })
        .await
    }

    #[tool(description = "Get one ticket by id, with description, history and attachments.")]
    async fn get_ticket(&self, Parameters(p): Parameters<IdParams>) -> CallToolResult {
        let s = self.store.clone();
        run(move || s.get(&p.id)).await
    }

    #[tool(
        description = "List tickets, optionally filtered. Broken files are listed with their error."
    )]
    async fn list_tickets(&self, Parameters(p): Parameters<ListParams>) -> CallToolResult {
        let s = self.store.clone();
        run(move || {
            Ok(s.list(&Filter {
                project: p.project,
                context: p.context,
                tag: p.tag,
                status: p.status,
                priority: p.priority,
            }))
        })
        .await
    }

    #[tool(
        description = "Change fields of a ticket; omitted fields stay as they are. Returns the ticket."
    )]
    async fn update_ticket(&self, Parameters(p): Parameters<UpdateParams>) -> CallToolResult {
        let s = self.store.clone();
        run(move || {
            s.update(
                &p.id,
                TicketPatch {
                    title: p.title,
                    project: p.project,
                    context: p.context,
                    tags: p.tags,
                    description: p.description,
                    priority: p.priority,
                },
                ACTOR,
            )
        })
        .await
    }

    #[tool(
        description = "Set the status of a ticket (backlog, queued, working, in_review, blocked, done) with an optional note. A ticket with a missing title, project or context cannot be queued."
    )]
    async fn set_status(&self, Parameters(p): Parameters<StatusParams>) -> CallToolResult {
        let s = self.store.clone();
        run(move || s.set_status(&p.id, p.status, p.note.as_deref(), ACTOR)).await
    }

    #[tool(description = "Set the priority of a ticket (urgent, high, normal, low).")]
    async fn set_priority(&self, Parameters(p): Parameters<PriorityParams>) -> CallToolResult {
        let s = self.store.clone();
        run(move || {
            s.update(
                &p.id,
                TicketPatch {
                    priority: Some(p.priority),
                    ..TicketPatch::default()
                },
                ACTOR,
            )
        })
        .await
    }

    #[tool(
        description = "Queue a ticket for work. Fails when the ticket is flagged (missing title, project or context)."
    )]
    async fn queue_ticket(&self, Parameters(p): Parameters<IdParams>) -> CallToolResult {
        let s = self.store.clone();
        run(move || s.queue(&p.id, ACTOR)).await
    }

    #[tool(description = "Take a queued ticket back to the backlog.")]
    async fn unqueue_ticket(&self, Parameters(p): Parameters<IdParams>) -> CallToolResult {
        let s = self.store.clone();
        run(move || s.unqueue(&p.id, ACTOR)).await
    }

    #[tool(description = "Add a comment to a ticket's history.")]
    async fn add_comment(&self, Parameters(p): Parameters<CommentParams>) -> CallToolResult {
        let s = self.store.clone();
        run(move || s.comment(&p.id, &p.text, ACTOR)).await
    }

    #[tool(
        description = "Attach a file to a ticket. Give exactly one of `path` (a regular file on this machine) or `content_base64`. `name` defaults to the file name of `path`. Size is limited."
    )]
    async fn add_attachment(
        &self,
        Parameters(p): Parameters<AddAttachmentParams>,
    ) -> CallToolResult {
        let s = self.store.clone();
        run(move || {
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
                    (name, read_host_file(&path, max)?)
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
        })
        .await
    }

    #[tool(description = "List the attachments of a ticket.")]
    async fn list_attachments(&self, Parameters(p): Parameters<IdParams>) -> CallToolResult {
        let s = self.store.clone();
        run(move || s.get(&p.id).map(|t| t.attachments)).await
    }

    #[tool(description = "Remove an attachment from a ticket.")]
    async fn remove_attachment(
        &self,
        Parameters(p): Parameters<AttachmentParams>,
    ) -> CallToolResult {
        let s = self.store.clone();
        run(move || {
            s.remove_attachment(&p.id, &p.name, ACTOR)?;
            Ok(serde_json::json!({ "removed": p.name }))
        })
        .await
    }

    #[tool(description = "Tickets an agent is working on (status working).")]
    async fn show_agents(&self) -> CallToolResult {
        let s = self.store.clone();
        run(move || Ok(entries_with_status(&s, Status::Working))).await
    }

    #[tool(
        description = "Blocked tickets, each with the reason (text of its latest history entry)."
    )]
    async fn show_blocked(&self) -> CallToolResult {
        let s = self.store.clone();
        run(move || {
            Ok(entries_with_status(&s, Status::Blocked)
                .into_iter()
                .map(|ticket| {
                    let reason = ticket
                        .history
                        .last()
                        .map(|h| h.text.clone())
                        .unwrap_or_default();
                    Blocked { ticket, reason }
                })
                .collect::<Vec<_>>())
        })
        .await
    }
}
