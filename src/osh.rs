//! Client for osh's MCP server (sandbox lifecycle and job control).

use rmcp::ServiceExt;
use rmcp::model::{CallToolRequestParams, ClientConfig};
use rmcp::service::{RoleClient, RunningService, ServiceError};
use rmcp::transport::StreamableHttpClientTransport;
use rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::fmt;
use std::future::Future;
use std::pin::Pin;

mod sim;
pub use sim::{AutoReply, SessionSim};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// The longest one call waits for osh's reply, `sandbox_apply` aside.
pub const CALL_TIMEOUT: Duration = Duration::from_secs(120);
/// `sandbox_apply` may build the image first (osh: "can take minutes"), then create the
/// sandbox and set up git, so it gets far longer than other calls.
const CREATE_TIMEOUT: Duration = Duration::from_secs(20 * 60);
const EXEC_WAIT_SECS: u64 = 30;
/// `exec_secs` of `sandbox_export` and `sandbox_import`: each of their steps in the
/// sandbox may take this long (osh's default is 600).
pub const TRANSFER_EXEC_SECS: u64 = 3600;
/// The largest offset osh's `job_output` takes (osh `jobs::MAX_OFFSET`). Asked from here,
/// osh answers with no text and the stream's size as the offset.
pub const PROBE_OFFSET: u64 = 1 << 62;
/// Most bytes osh sends of one stream in one `job_output` reply (osh `jobs::CHUNK`).
pub const OUTPUT_CHUNK: u64 = 64 * 1024;

/// Errors never carry the bearer token.
#[derive(Debug, Clone, PartialEq)]
pub enum OshError {
    Unreachable(String),
    /// The request was sent but no answer came in time: osh may still be doing it.
    TimedOut(String),
    Refused(String),
    Bad(String),
}

impl fmt::Display for OshError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            OshError::Unreachable(m) => write!(f, "osh unreachable: {m}"),
            OshError::TimedOut(m) => write!(f, "osh did not answer in time: {m}"),
            OshError::Refused(m) => write!(f, "osh refused: {m}"),
            OshError::Bad(m) => write!(f, "osh bad reply: {m}"),
        }
    }
}

impl std::error::Error for OshError {}

impl OshError {
    /// The kind of error alone, with no text from osh: fit for a history note.
    pub fn kind(&self) -> &'static str {
        match self {
            OshError::Unreachable(_) => "osh unreachable",
            OshError::TimedOut(_) => "osh did not answer in time",
            OshError::Refused(_) => "osh refused",
            OshError::Bad(_) => "osh bad reply",
        }
    }
}

/// Reads a job's output, one `job_output` call at a time: what the transcript saver needs,
/// with the transport's type left out so the runner can hold a client of another type.
pub trait OutputReader: Send + Sync + 'static {
    fn output_from<'a>(
        &'a self,
        job: &'a str,
        stdout_offset: u64,
        stderr_offset: u64,
    ) -> Pin<Box<dyn Future<Output = Result<OutputChunk, OshError>> + Send + 'a>>;
}

impl<T: OshTransport> OutputReader for OshClient<T> {
    fn output_from<'a>(
        &'a self,
        job: &'a str,
        stdout_offset: u64,
        stderr_offset: u64,
    ) -> Pin<Box<dyn Future<Output = Result<OutputChunk, OshError>> + Send + 'a>> {
        Box::pin(self.job_output_from(job, stdout_offset, stderr_offset))
    }
}

pub trait OshTransport: Send + Sync + 'static {
    fn call(&self, tool: &str, args: Value)
    -> impl Future<Output = Result<Value, OshError>> + Send;
}

/// A shared transport, so a caller (a test) can keep a handle to it.
impl<T: OshTransport> OshTransport for Arc<T> {
    fn call(
        &self,
        tool: &str,
        args: Value,
    ) -> impl Future<Output = Result<Value, OshError>> + Send {
        (**self).call(tool, args)
    }
}

type Client = RunningService<RoleClient, ClientConfig>;

pub struct HttpTransport {
    url: String,
    token: String,
    client: tokio::sync::Mutex<Option<Arc<Client>>>,
    connects: std::sync::atomic::AtomicUsize,
    call_timeout: Duration,
    create_timeout: Duration,
}

impl HttpTransport {
    pub fn connect(url: &str, token: &str) -> Result<Self, OshError> {
        if url.is_empty() {
            return Err(OshError::Bad("empty osh url".into()));
        }
        if token.is_empty() {
            return Err(OshError::Bad("empty osh token".into()));
        }
        Ok(Self {
            url: url.to_string(),
            token: token.to_string(),
            client: tokio::sync::Mutex::new(None),
            connects: Default::default(),
            call_timeout: CALL_TIMEOUT,
            create_timeout: CREATE_TIMEOUT,
        })
    }

    /// Other call limits (test support).
    #[doc(hidden)]
    pub fn with_call_timeouts(mut self, call: Duration, create: Duration) -> Self {
        self.call_timeout = call;
        self.create_timeout = create;
        self
    }

    /// How long a call of `tool` may wait for its answer.
    fn call_timeout(&self, tool: &str) -> Duration {
        // Both may build an image first, which takes minutes.
        // `transfer_remove` reads the whole archive (its SHA-256) before it removes it.
        if tool == "sandbox_apply" || tool == "image_build" || tool == "transfer_remove" {
            self.create_timeout
        } else if tool == "sandbox_export" || tool == "sandbox_import" {
            // Each runs two steps in the sandbox (pack and download, or upload and
            // unpack), each up to `exec_secs`: never cut short while osh still works.
            self.create_timeout + Duration::from_secs(2 * TRANSFER_EXEC_SECS)
        } else {
            self.call_timeout
        }
    }

    async fn open(&self) -> Result<Client, OshError> {
        let cfg = StreamableHttpClientTransportConfig::with_uri(self.url.clone())
            .auth_header(self.token.clone());
        let transport = StreamableHttpClientTransport::from_config(cfg);
        tokio::time::timeout(CONNECT_TIMEOUT, ClientConfig::default().serve(transport))
            .await
            .map_err(|_| OshError::Unreachable("connect timed out".into()))?
            .map_err(|e| OshError::Unreachable(e.to_string()))
    }
}

/// A reply from osh that is a JSON-RPC fault means the server answered: the request was bad,
/// not the connection, so the connection is kept. Anything else is a transport failure.
fn map_service_error(e: ServiceError) -> (OshError, bool) {
    match e {
        ServiceError::McpError(m) => (
            OshError::Bad(format!("protocol error: {}", m.message)),
            false,
        ),
        other => (OshError::Unreachable(other.to_string()), true),
    }
}

impl HttpTransport {
    /// How many times a connection was opened (test support).
    #[doc(hidden)]
    pub fn connects(&self) -> usize {
        self.connects.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Clone the live client out of the lock so a slow call never blocks another one.
    async fn live(&self) -> Result<Arc<Client>, OshError> {
        let mut guard = self.client.lock().await;
        if let Some(c) = guard.as_ref() {
            return Ok(c.clone());
        }
        let c = Arc::new(self.open().await?);
        self.connects
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        *guard = Some(c.clone());
        Ok(c)
    }

    /// Forget `failed` (if it is still the current client) so the next call reconnects.
    async fn drop_client(&self, failed: &Arc<Client>) {
        let mut guard = self.client.lock().await;
        if guard.as_ref().is_some_and(|c| Arc::ptr_eq(c, failed)) {
            *guard = None;
        }
    }
}

impl OshTransport for HttpTransport {
    async fn call(&self, tool: &str, args: Value) -> Result<Value, OshError> {
        let client = self.live().await?;
        let params = CallToolRequestParams::new(tool.to_string())
            .with_arguments(args.as_object().cloned().unwrap_or_default());
        let limit = self.call_timeout(tool);
        let result = match tokio::time::timeout(limit, client.call_tool(params)).await {
            Ok(Ok(r)) => r,
            Ok(Err(e)) => {
                let (err, drop) = map_service_error(e);
                if drop {
                    self.drop_client(&client).await;
                }
                return Err(err);
            }
            Err(_) => {
                self.drop_client(&client).await;
                return Err(OshError::TimedOut(format!(
                    "no answer to {tool} in {} s",
                    limit.as_secs()
                )));
            }
        };
        let v = serde_json::to_value(&result).map_err(|e| OshError::Bad(e.to_string()))?;
        let text = v["content"][0]["text"]
            .as_str()
            .ok_or_else(|| OshError::Bad("reply has no text block".into()))?
            .to_string();
        if result.is_error == Some(true) {
            return Err(tool_error(text));
        }
        serde_json::from_str(&text).map_err(|e| OshError::Bad(format!("reply is not JSON: {e}")))
    }
}

/// Whether `msg` is osh's "no sandbox named <sandbox>" for exactly this sandbox, not a
/// longer name that starts with it.
fn names_missing(msg: &str, sandbox: &str) -> bool {
    let key = format!("no sandbox named {sandbox}");
    msg.match_indices(&key).any(|(i, _)| {
        !msg[i + key.len()..]
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    })
}

/// osh sends a failed tool call as the text `{"ok":false,"error":"<message>"}`
/// (`ops::envelope`); the message is what the owner needs. Any other text is kept whole.
/// What osh's prefix for its own call to OpenShell running past its limit starts with
/// (osh's `ops.rs`: "openshell did not answer within 45s").
const OPENSHELL_TIMEOUT: &str = "openshell did not answer within";

/// The error for the text of an `isError` result: a refusal, except osh's report that
/// OpenShell did not answer in time, which is a timeout and so is retried.
fn tool_error(text: String) -> OshError {
    let m = refusal_text(text);
    if m.starts_with(OPENSHELL_TIMEOUT) {
        OshError::TimedOut(m)
    } else {
        OshError::Refused(m)
    }
}

fn refusal_text(text: String) -> String {
    match serde_json::from_str::<Value>(&text) {
        Ok(v) if v["ok"] == false => match v["error"].as_str() {
            Some(m) => m.to_string(),
            None => text,
        },
        _ => text,
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ExecResult {
    pub exit_code: i64,
    pub stdout: String,
    pub stderr: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobState {
    Running,
    Exited,
    Cancelled,
    Lost,
}

/// One reply of `job_output`: the text since the offsets asked for and where to go on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutputChunk {
    pub stdout: String,
    pub stderr: String,
    pub stdout_offset: u64,
    pub stderr_offset: u64,
    pub more: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct JobInfo {
    pub state: JobState,
    pub exit_code: Option<i64>,
}

/// What `sandbox_delete` found: the sandbox removed, or none by that name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SandboxDeleted {
    Deleted,
    AlreadyGone,
}

pub struct OshClient<T: OshTransport> {
    transport: T,
}

/// What `sandbox_export` made: the archive on this computer and its proof.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Exported {
    /// The archive's absolute path (a file in osh's `transfers/` folder).
    pub archive: String,
    /// The archive's SHA-256 (64 lowercase hex), which `sandbox_import` checks.
    pub manifest: String,
    /// The regular files of the home.
    pub files: u64,
    /// The archive's size.
    pub bytes: u64,
    /// False when osh's workspace is outside the home (and so not in the archive).
    pub workspace_in_home: bool,
    /// osh's note (the stage in the sandbox could not be removed).
    pub note: Option<String>,
}

/// What `sandbox_import` proved: the manifest matched.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Imported {
    pub files: u64,
    pub archive_removed: bool,
    pub note: Option<String>,
}

/// osh's per-sandbox lock refused a transfer: another export or import of it runs (a
/// first call millhouse gave up on may still be going).
pub fn transfer_running(e: &OshError) -> bool {
    matches!(e, OshError::Refused(m)
        if (m.contains("a transfer of ") && m.contains(" is running"))
            || m.contains("an earlier transfer is still running"))
}

fn is_sha256(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn str_field(v: &Value, key: &str) -> Result<String, OshError> {
    v[key]
        .as_str()
        .map(str::to_string)
        .ok_or_else(|| OshError::Bad(format!("missing `{key}` in reply")))
}

/// Keep the last `max` bytes of `s`, on a char boundary.
fn tail_of(s: &str, max: usize) -> &str {
    if s.len() <= max {
        return s;
    }
    let mut start = s.len() - max;
    while !s.is_char_boundary(start) {
        start += 1;
    }
    &s[start..]
}

/// One sandbox of `sandbox_list`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SandboxEntry {
    pub name: String,
    /// osh's phase (`Ready` once it can run commands); `None` when osh gave none.
    pub phase: Option<String>,
}

impl SandboxEntry {
    /// Whether osh lists it as `Ready`; one with no phase is not.
    pub fn ready(&self) -> bool {
        self.phase.as_deref() == Some("Ready")
    }
}

impl<T: OshTransport> OshClient<T> {
    pub fn new(transport: T) -> Self {
        Self { transport }
    }

    /// Cheap read-only reachability check (`sandbox_list`). Any reply, a refusal or a bad
    /// one included, means osh answered; only `Unreachable` and `TimedOut` are errors.
    pub async fn ping(&self) -> Result<(), OshError> {
        match self.transport.call("sandbox_list", json!({})).await {
            Err(e @ (OshError::Unreachable(_) | OshError::TimedOut(_))) => Err(e),
            _ => Ok(()),
        }
    }

    /// `sandbox_list`: the names of the sandboxes that exist (see [`Self::sandboxes`]).
    pub async fn sandbox_names(&self) -> Result<Vec<String>, OshError> {
        Ok(self
            .sandboxes()
            .await?
            .into_iter()
            .map(|s| s.name)
            .collect())
    }

    /// `sandbox_list`: the sandboxes that exist, with their phase. Reads a bare array of
    /// `{"name": ..., "phase": ...}` objects or the same under `"sandboxes"`; an entry
    /// without a name is skipped.
    pub async fn sandboxes(&self) -> Result<Vec<SandboxEntry>, OshError> {
        let r = self.transport.call("sandbox_list", json!({})).await?;
        let list = r.get("sandboxes").unwrap_or(&r);
        let list = list
            .as_array()
            .ok_or_else(|| OshError::Bad("sandbox_list: no list".into()))?;
        Ok(list
            .iter()
            .filter_map(|s| {
                Some(SandboxEntry {
                    name: s["name"].as_str()?.to_string(),
                    phase: s["phase"].as_str().map(String::from),
                })
            })
            .collect())
    }

    /// `sandbox_options`: the images, providers and toolchains a sandbox spec may name.
    pub async fn sandbox_options(&self) -> Result<Value, OshError> {
        self.transport.call("sandbox_options", json!({})).await
    }

    /// Whether osh's image `tag` is built (`sandbox_options`' `images[]{image, built}`);
    /// `None` when osh lists no such image (no Dockerfile of it yet).
    pub async fn image_built(&self, tag: &str) -> Result<Option<bool>, OshError> {
        let v = self.sandbox_options().await?;
        Ok(v["images"].as_array().and_then(|list| {
            list.iter()
                .find(|i| i["image"].as_str() == Some(tag))
                .map(|i| i["built"].as_bool() == Some(true))
        }))
    }

    /// `image_build`: builds osh's image `name` from `dockerfile` and runs `verify` in it,
    /// or with `dry_run` only checks the text. A build blocks for as long as it takes (the
    /// long call limit); a repeat of the same name and text resumes one cut short, and
    /// osh refuses a second build of a name while one runs.
    pub async fn image_build(
        &self,
        name: &str,
        dockerfile: &str,
        verify: &[String],
        dry_run: bool,
    ) -> Result<Value, OshError> {
        let args = json!({"name": name, "dockerfile": dockerfile, "verify": verify,
                          "dry_run": dry_run});
        self.transport.call("image_build", args).await
    }

    /// `sandbox_export`: osh packs the home of sandbox `name` strictly into an archive on
    /// this computer (under osh's `transfers/` folder) and proves it (tar `--compare` in the
    /// sandbox, then size and SHA-256 after the download). Blocks for as long as it takes;
    /// each step in the sandbox may take [`TRANSFER_EXEC_SECS`]. A reply without an absolute
    /// archive path and a 64 hex manifest is `Bad`, never an export: nothing may be deleted
    /// on it. osh refuses a second transfer of the sandbox while one runs
    /// ([`transfer_running`]).
    pub async fn sandbox_export(&self, name: &str) -> Result<Exported, OshError> {
        let v = self
            .transport
            .call(
                "sandbox_export",
                json!({"name": name, "exec_secs": TRANSFER_EXEC_SECS}),
            )
            .await?;
        let archive = str_field(&v, "archive")?;
        let manifest = str_field(&v, "manifest")?;
        if !archive.starts_with('/') || !is_sha256(&manifest) {
            return Err(OshError::Bad(
                "sandbox_export: the reply has no archive path or manifest".into(),
            ));
        }
        Ok(Exported {
            archive,
            manifest,
            files: v["files"].as_u64().unwrap_or(0),
            bytes: v["bytes"].as_u64().unwrap_or(0),
            // Not said: not known to be in the archive.
            workspace_in_home: v["workspace_in_home"].as_bool().unwrap_or(false),
            note: v["note"].as_str().map(String::from),
        })
    }

    /// `sandbox_import`: osh unpacks `archive` (from [`Self::sandbox_export`]) over the
    /// home of sandbox `name` and proves every file it holds is there with the same
    /// content; it fails with `manifest differs` (the archive kept) otherwise. With
    /// `remove_archive` osh removes the archive after a match, never before. A reply that
    /// does not say `matched: true` for this manifest is `Bad`.
    pub async fn sandbox_import(
        &self,
        name: &str,
        archive: &str,
        manifest: &str,
        remove_archive: bool,
    ) -> Result<Imported, OshError> {
        let args = json!({"name": name, "archive": archive, "manifest": manifest,
                          "exec_secs": TRANSFER_EXEC_SECS, "remove_archive": remove_archive});
        let v = self.transport.call("sandbox_import", args).await?;
        if v["matched"].as_bool() != Some(true) || v["manifest"].as_str() != Some(manifest) {
            return Err(OshError::Bad(
                "sandbox_import: the reply does not say the manifest matched".into(),
            ));
        }
        Ok(Imported {
            files: v["files"].as_u64().unwrap_or(0),
            archive_removed: v["archive_removed"].as_bool() == Some(true),
            note: v["note"].as_str().map(String::from),
        })
    }

    /// `transfer_remove`: osh removes the archive `archive` (the path
    /// [`Self::sandbox_export`] gave; osh takes its file name) of sandbox `name` on this
    /// computer, when its SHA-256 is `manifest`; no sandbox is touched. `Ok(false)`: it was
    /// gone already. A different SHA-256 is refused with `manifest differs` (kept), and a
    /// transfer of the sandbox under way with [`transfer_running`].
    pub async fn transfer_remove(
        &self,
        name: &str,
        archive: &str,
        manifest: &str,
    ) -> Result<bool, OshError> {
        let file = std::path::Path::new(archive)
            .file_name()
            .and_then(|f| f.to_str())
            .ok_or_else(|| OshError::Bad(format!("transfer_remove: no file name in {archive}")))?;
        let args = json!({"name": name, "archive": file, "manifest": manifest});
        let v = self.transport.call("transfer_remove", args).await?;
        v["removed"].as_bool().ok_or_else(|| {
            OshError::Bad("transfer_remove: the reply does not say whether it removed it".into())
        })
    }

    /// `sandbox_apply`: osh's reply, whose `action` is `created`, or `unchanged` for an
    /// existing sandbox (left as it is, its share included).
    pub async fn create_sandbox(&self, spec: Value) -> Result<Value, OshError> {
        self.transport
            .call("sandbox_apply", json!({ "spec": spec }))
            .await
    }

    /// `sandbox_repo_grant`: gives an existing sandbox access to the repo at `url` with the
    /// token stored under `env_var`. A sandbox that does not exist counts as done: the next
    /// `sandbox_apply` creates it with the secret.
    pub async fn repo_grant(
        &self,
        sandbox: &str,
        url: &str,
        env_var: &str,
    ) -> Result<(), OshError> {
        let args = json!({ "name": sandbox, "repo": { "url": url, "env_var": env_var } });
        match self.transport.call("sandbox_repo_grant", args).await {
            Ok(_) => Ok(()),
            Err(OshError::Refused(m)) if names_missing(&m, sandbox) => Ok(()),
            Err(e) => Err(e),
        }
    }

    /// `sandbox_delete`: removes the sandbox `name`. One that is already gone is not an error.
    pub async fn sandbox_delete(&self, name: &str) -> Result<SandboxDeleted, OshError> {
        let v = self
            .transport
            .call("sandbox_delete", json!({ "name": name }))
            .await?;
        if v["deleted"].as_bool() == Some(true) {
            Ok(SandboxDeleted::Deleted)
        } else if v["already_gone"].as_bool() == Some(true) {
            Ok(SandboxDeleted::AlreadyGone)
        } else {
            Err(OshError::Bad(
                "sandbox_delete: no deleted or already_gone in the reply".into(),
            ))
        }
    }

    pub async fn exec_start(
        &self,
        sandbox: &str,
        argv: &[String],
        max_secs: Option<u64>,
    ) -> Result<String, OshError> {
        let mut args = json!({ "name": sandbox, "argv": argv, "wait_secs": 0 });
        if let Some(m) = max_secs {
            args["max_secs"] = json!(m);
        }
        let r = self.transport.call("sandbox_exec", args).await?;
        str_field(&r, "job")
    }

    pub async fn exec_wait(&self, sandbox: &str, argv: &[String]) -> Result<ExecResult, OshError> {
        let args = json!({ "name": sandbox, "argv": argv, "wait_secs": EXEC_WAIT_SECS });
        self.exec_reply(args).await
    }

    /// [`Self::exec_wait`] with osh waiting up to `wait_secs` and stopping the command after
    /// `max_secs`. A reply with no exit code (still running) is `Bad`.
    pub async fn exec_wait_for(
        &self,
        sandbox: &str,
        argv: &[String],
        wait_secs: u64,
        max_secs: u64,
    ) -> Result<ExecResult, OshError> {
        let args = json!({
            "name": sandbox, "argv": argv, "wait_secs": wait_secs, "max_secs": max_secs
        });
        self.exec_reply(args).await
    }

    async fn exec_reply(&self, args: Value) -> Result<ExecResult, OshError> {
        let r = self.transport.call("sandbox_exec", args).await?;
        let exit_code = r["exit_code"]
            .as_i64()
            .ok_or_else(|| OshError::Bad("no exit_code (command still running?)".into()))?;
        Ok(ExecResult {
            exit_code,
            stdout: str_field(&r, "stdout")?,
            stderr: str_field(&r, "stderr")?,
        })
    }

    pub async fn job_status(&self, job: &str) -> Result<JobInfo, OshError> {
        let r = self
            .transport
            .call("job_status", json!({ "job": job }))
            .await?;
        let state = match str_field(&r, "state")?.as_str() {
            "running" => JobState::Running,
            "exited" => JobState::Exited,
            "cancelled" => JobState::Cancelled,
            "lost" => JobState::Lost,
            other => return Err(OshError::Bad(format!("unknown job state `{other}`"))),
        };
        Ok(JobInfo {
            state,
            exit_code: r["exit_code"].as_i64(),
        })
    }

    /// One `job_output` call, from the given offsets. The offsets in the chunk are where
    /// to read next (the given ones when the reply names none).
    pub async fn job_output_from(
        &self,
        job: &str,
        stdout_offset: u64,
        stderr_offset: u64,
    ) -> Result<OutputChunk, OshError> {
        let r = self
            .transport
            .call(
                "job_output",
                json!({ "job": job, "stdout_offset": stdout_offset, "stderr_offset": stderr_offset }),
            )
            .await?;
        Ok(OutputChunk {
            stdout: str_field(&r, "stdout")?,
            stderr: str_field(&r, "stderr")?,
            stdout_offset: r["stdout_offset"].as_u64().unwrap_or(stdout_offset),
            stderr_offset: r["stderr_offset"].as_u64().unwrap_or(stderr_offset),
            more: r["more"].as_bool().unwrap_or(false),
        })
    }

    /// The last `max_bytes` of stdout and stderr combined (stdout first).
    pub async fn job_tail(&self, job: &str, max_bytes: usize) -> Result<String, OshError> {
        let (mut out, mut err) = (String::new(), String::new());
        let (mut out_off, mut err_off) = (0u64, 0u64);
        loop {
            let c = self.job_output_from(job, out_off, err_off).await?;
            out.push_str(&c.stdout);
            err.push_str(&c.stderr);
            if !c.more || (c.stdout_offset == out_off && c.stderr_offset == err_off) {
                break;
            }
            (out_off, err_off) = (c.stdout_offset, c.stderr_offset);
            // Bound memory: only the last `max_bytes` of each stream can matter.
            for s in [&mut out, &mut err] {
                if s.len() > max_bytes {
                    *s = tail_of(s, max_bytes).to_string();
                }
            }
        }
        let mut all = out;
        all.push_str(&err);
        Ok(tail_of(&all, max_bytes).to_string())
    }

    /// All of the job's stdout, read from offset 0 following `more` and the offsets.
    /// Over `limit` bytes is an error, so a huge output never fills memory.
    pub async fn job_stdout(&self, job: &str, limit: usize) -> Result<String, OshError> {
        let mut out = String::new();
        let (mut out_off, mut err_off) = (0u64, 0u64);
        loop {
            let c = self.job_output_from(job, out_off, err_off).await?;
            out.push_str(&c.stdout);
            if out.len() > limit {
                return Err(OshError::Bad(format!("output over {limit} bytes")));
            }
            if !c.more || (c.stdout_offset == out_off && c.stderr_offset == err_off) {
                return Ok(out);
            }
            (out_off, err_off) = (c.stdout_offset, c.stderr_offset);
        }
    }

    pub async fn job_cancel(&self, job: &str) -> Result<(), OshError> {
        self.transport
            .call("job_cancel", json!({ "job": job }))
            .await
            .map(|_| ())
    }
}

/// A `job_output` reply the way osh gives one (`jobs::output`) for a job whose stdout is
/// `out` and whose stderr is empty: at most `OUTPUT_CHUNK` bytes from the offset, a
/// character cut by the limit left for the next call, and an offset at or past the end
/// answered with no text and the size. Test support (also used by `tests/`).
#[doc(hidden)]
pub fn osh_output_reply(
    out: &[u8],
    stdout_offset: u64,
    stderr_offset: u64,
) -> Result<Value, OshError> {
    if stdout_offset > PROBE_OFFSET || stderr_offset > PROBE_OFFSET {
        return Err(OshError::Refused(format!(
            "the offset must be at most {PROBE_OFFSET}"
        )));
    }
    let size = out.len() as u64;
    let (text, next) = if stdout_offset >= size {
        (String::new(), size)
    } else {
        let from = stdout_offset as usize;
        let to = out.len().min(from + OUTPUT_CHUNK as usize);
        let data = &out[from..to];
        let mut keep = data.len();
        // A finished job: only a character cut by the limit waits for the next call.
        if let Err(e) = std::str::from_utf8(data)
            && e.error_len().is_none()
            && to < out.len()
        {
            keep = e.valid_up_to();
        }
        (
            String::from_utf8_lossy(&data[..keep]).into_owned(),
            stdout_offset + keep as u64,
        )
    };
    Ok(json!({"stdout": text, "stderr": "", "stdout_offset": next,
        "stderr_offset": 0, "more": next < size}))
}

/// Scripted transport for tests (also used by `tests/`).
#[doc(hidden)]
#[derive(Default)]
pub struct FakeTransport {
    scripts: Mutex<HashMap<String, Vec<Result<Value, OshError>>>>,
    calls: Mutex<Vec<(String, Value)>>,
    /// Jobs whose `job_output` is answered from a whole stdout, as osh would.
    outputs: Mutex<HashMap<String, Arc<[u8]>>>,
    no_screenshots: std::sync::atomic::AtomicBool,
    sim: SessionSim,
    /// The sandboxes the Claude token check ran in, in order.
    smokes: Mutex<Vec<String>>,
}

#[doc(hidden)]
impl FakeTransport {
    pub fn new() -> Self {
        Self::default()
    }

    /// Replies for `tool`, consumed in order; the last one repeats.
    pub fn script(&self, tool: &str, replies: Vec<Result<Value, OshError>>) {
        self.scripts
            .lock()
            .unwrap()
            .insert(tool.to_string(), replies);
    }

    /// Answer the runner's screenshot folder listing with "no files" without recording it
    /// or using up a scripted reply, so tests that are not about screenshots keep their
    /// scripts and call counts.
    pub fn answer_no_screenshots(&self, on: bool) {
        self.no_screenshots
            .store(on, std::sync::atomic::Ordering::SeqCst);
    }

    pub fn sim(&self) -> &SessionSim {
        &self.sim
    }

    pub fn calls(&self) -> Vec<(String, Value)> {
        self.calls.lock().unwrap().clone()
    }

    /// The sandboxes the Claude token check (`sandbox_exec` of
    /// [`crate::claude_login::SMOKE_SCRIPT`]) ran in. Those calls stay out of `calls()` and
    /// are answered from the script of the pseudo tool `claude_smoke`; with none, osh
    /// "refuses" (the check's result is `unknown`).
    pub fn smokes(&self) -> Vec<String> {
        self.smokes.lock().unwrap().clone()
    }

    /// Answer `job_output` for `job` from its whole stdout `text` the way osh does (see
    /// [`osh_output_reply`]), offsets past the end included, in place of a script.
    pub fn output(&self, job: &str, text: &str) {
        self.outputs
            .lock()
            .unwrap()
            .insert(job.to_string(), Arc::from(text.as_bytes()));
    }
}

impl OshTransport for FakeTransport {
    async fn call(&self, tool: &str, args: Value) -> Result<Value, OshError> {
        if tool == "sandbox_exec"
            && args["argv"][2].as_str() == Some(crate::claude_login::SMOKE_SCRIPT)
        {
            self.smokes
                .lock()
                .unwrap()
                .push(args["name"].as_str().unwrap_or_default().to_string());
            let mut scripts = self.scripts.lock().unwrap();
            return match scripts.get_mut("claude_smoke") {
                Some(q) if q.len() > 1 => q.remove(0),
                Some(q) if !q.is_empty() => q[0].clone(),
                _ => Err(OshError::Refused("no script for claude_smoke".into())),
            };
        }
        if let Some(r) = self.sim.answer(tool, &args) {
            return r;
        }
        self.sim.observe(tool, &args);
        let argv = &args["argv"];
        if tool == "sandbox_exec"
            && argv.as_array().map(Vec::len) == Some(5)
            && argv[4]
                .as_str()
                .is_some_and(|d| d.ends_with("/screenshots"))
            && self
                .no_screenshots
                .load(std::sync::atomic::Ordering::SeqCst)
        {
            return Ok(json!({"exit_code": 0, "stdout": "", "stderr": ""}));
        }
        self.calls
            .lock()
            .unwrap()
            .push((tool.to_string(), args.clone()));
        if tool == "job_output" {
            let out = args["job"]
                .as_str()
                .and_then(|j| self.outputs.lock().unwrap().get(j).cloned());
            if let Some(out) = out {
                let at = |k: &str| args[k].as_u64().unwrap_or(0);
                return osh_output_reply(&out, at("stdout_offset"), at("stderr_offset"));
            }
        }
        let mut scripts = self.scripts.lock().unwrap();
        let q = scripts
            .get_mut(tool)
            .ok_or_else(|| OshError::Bad(format!("no script for {tool}")))?;
        if q.len() > 1 {
            Ok(q.remove(0)).and_then(|r| r)
        } else {
            q.first()
                .cloned()
                .unwrap_or_else(|| Err(OshError::Bad(format!("empty script for {tool}"))))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn client(t: FakeTransport) -> OshClient<FakeTransport> {
        OshClient::new(t)
    }
    fn argv(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| s.to_string()).collect()
    }

    #[tokio::test]
    async fn sandbox_delete_reads_deleted_and_already_gone() {
        let t = FakeTransport::new();
        t.script(
            "sandbox_delete",
            vec![Ok(json!({"name": "mh-p-bob", "deleted": true}))],
        );
        let c = client(t);
        assert_eq!(
            c.sandbox_delete("mh-p-bob").await.unwrap(),
            SandboxDeleted::Deleted
        );
        let calls = c.transport.calls();
        assert_eq!(calls[0].0, "sandbox_delete");
        assert_eq!(calls[0].1, json!({"name": "mh-p-bob"}));

        let t = FakeTransport::new();
        t.script(
            "sandbox_delete",
            vec![Ok(
                json!({"name": "mh-p-bob", "deleted": false, "already_gone": true}),
            )],
        );
        assert_eq!(
            client(t).sandbox_delete("mh-p-bob").await.unwrap(),
            SandboxDeleted::AlreadyGone
        );

        let t = FakeTransport::new();
        t.script("sandbox_delete", vec![Ok(json!({"ok": true}))]);
        assert!(matches!(
            client(t).sandbox_delete("mh-p-bob").await,
            Err(OshError::Bad(_))
        ));

        let t = FakeTransport::new();
        t.script(
            "sandbox_delete",
            vec![Err(OshError::Refused("busy".into()))],
        );
        assert!(matches!(
            client(t).sandbox_delete("mh-p-bob").await,
            Err(OshError::Refused(m)) if m == "busy"
        ));
    }

    #[tokio::test]
    async fn sim_sandbox_delete_ends_its_projects_sessions() {
        let t = FakeTransport::new();
        t.sim().on();
        t.sim().start_meanwhile("bob/T-0001", "u1");
        t.sim().start_meanwhile("bobby/T-0001", "u2");
        let c = client(t);
        assert_eq!(
            c.sandbox_delete("mh-p-bob").await.unwrap(),
            SandboxDeleted::Deleted
        );
        assert_eq!(c.transport.sim().deleted(), vec!["mh-p-bob".to_string()]);
        let has = |s: &str| argv(&["tmux", "has-session", "-t", s]);
        let r = c.exec_wait("mh-p-bob", &has("=bob-T-0001")).await.unwrap();
        assert_eq!(r.exit_code, 1);
        let r = c
            .exec_wait("mh-p-bobby", &has("=bobby-T-0001"))
            .await
            .unwrap();
        assert_eq!(r.exit_code, 0);
        assert_eq!(
            c.sandbox_delete("mh-p-bob").await.unwrap(),
            SandboxDeleted::AlreadyGone
        );
        c.transport.sim().refuse_delete(Some("busy"));
        assert!(matches!(
            c.sandbox_delete("mh-p-x").await,
            Err(OshError::Refused(m)) if m == "busy"
        ));
    }

    #[tokio::test]
    async fn repo_grant_sends_the_repo_and_treats_a_missing_sandbox_as_done() {
        let t = FakeTransport::new();
        t.script("sandbox_repo_grant", vec![Ok(json!({"ok": true}))]);
        let c = client(t);
        c.repo_grant(
            "mh-p-app",
            "https://github.com/a/app.git",
            "APP_GITHUB_TOKEN",
        )
        .await
        .unwrap();
        let calls = c.transport.calls();
        assert_eq!(
            calls[0].1,
            json!({"name": "mh-p-app", "repo": {"url": "https://github.com/a/app.git", "env_var": "APP_GITHUB_TOKEN"}})
        );
        let t = FakeTransport::new();
        t.script(
            "sandbox_repo_grant",
            vec![Err(OshError::Refused("no sandbox named mh-p-app".into()))],
        );
        client(t).repo_grant("mh-p-app", "u", "V").await.unwrap();
        let t = FakeTransport::new();
        t.script(
            "sandbox_repo_grant",
            vec![Err(OshError::Refused("something else".into()))],
        );
        assert!(client(t).repo_grant("mh-p-app", "u", "V").await.is_err());
        let t = FakeTransport::new();
        t.script(
            "sandbox_repo_grant",
            vec![Err(OshError::Refused("no sandbox named mh-p-app2".into()))],
        );
        assert!(client(t).repo_grant("mh-p-app", "u", "V").await.is_err());
    }

    #[tokio::test]
    async fn sandbox_options_calls_the_tool_and_returns_its_json() {
        let t = FakeTransport::new();
        t.script(
            "sandbox_options",
            vec![Ok(json!({"providers_existing": []}))],
        );
        let c = client(t);
        assert_eq!(
            c.sandbox_options().await.unwrap(),
            json!({"providers_existing": []})
        );
        assert_eq!(
            c.transport.calls(),
            vec![("sandbox_options".into(), json!({}))]
        );
    }

    #[tokio::test]
    async fn image_built_reads_the_images_of_sandbox_options() {
        let t = FakeTransport::new();
        t.script(
            "sandbox_options",
            vec![Ok(json!({"images": [
                {"image": "claude-code:latest", "built": true},
                {"image": "mh-tc-1a2b3c4d:latest", "built": false},
            ]}))],
        );
        let c = client(t);
        assert_eq!(
            c.image_built("claude-code:latest").await.unwrap(),
            Some(true)
        );
        assert_eq!(
            c.image_built("mh-tc-1a2b3c4d:latest").await.unwrap(),
            Some(false)
        );
        assert_eq!(c.image_built("mh-tc-ffffffff:latest").await.unwrap(), None);
    }

    #[tokio::test]
    async fn image_build_sends_name_text_verify_and_dry_run() {
        let t = FakeTransport::new();
        t.script(
            "image_build",
            vec![Ok(json!({"image": "mh-tc-1:latest", "built": true}))],
        );
        let c = client(t);
        let v = c
            .image_build("mh-tc-1", "FROM x\n", &["cc --version".into()], false)
            .await
            .unwrap();
        assert_eq!(v["built"], true);
        assert_eq!(
            c.transport.calls(),
            vec![(
                "image_build".into(),
                json!({"name": "mh-tc-1", "dockerfile": "FROM x\n",
                       "verify": ["cc --version"], "dry_run": false})
            )]
        );
    }

    const SUM: &str = "3f9c1a7e3f9c1a7e3f9c1a7e3f9c1a7e3f9c1a7e3f9c1a7e3f9c1a7e3f9c1a7e";

    #[tokio::test]
    async fn sandbox_export_sends_the_long_exec_limit_and_reads_the_archive_and_manifest() {
        let t = FakeTransport::new();
        t.script(
            "sandbox_export",
            vec![Ok(
                json!({"name": "mh-p-bob", "archive": "/osh/transfers/mh-p-bob-1.tar",
                           "manifest": SUM, "files": 12, "bytes": 4096,
                           "workspace_in_home": true}),
            )],
        );
        let c = client(t);
        let e = c.sandbox_export("mh-p-bob").await.unwrap();
        assert_eq!(e.archive, "/osh/transfers/mh-p-bob-1.tar");
        assert_eq!(e.manifest, SUM);
        assert_eq!((e.files, e.bytes, e.workspace_in_home), (12, 4096, true));
        assert_eq!(e.note, None);
        assert_eq!(
            c.transport.calls(),
            vec![(
                "sandbox_export".into(),
                json!({"name": "mh-p-bob", "exec_secs": TRANSFER_EXEC_SECS})
            )]
        );
    }

    #[tokio::test]
    async fn an_export_that_does_not_say_where_the_workspace_is_is_not_taken_as_whole() {
        let t = FakeTransport::new();
        t.script(
            "sandbox_export",
            vec![Ok(
                json!({"name": "s", "archive": "/a.tar", "manifest": SUM}),
            )],
        );
        assert!(
            !client(t)
                .sandbox_export("s")
                .await
                .unwrap()
                .workspace_in_home
        );
    }

    #[tokio::test]
    async fn an_export_without_a_proof_is_bad_never_ok() {
        for reply in [
            json!({"name": "s", "archive": "/a.tar", "manifest": ""}),
            json!({"name": "s", "archive": "/a.tar", "manifest": "abc"}),
            json!({"name": "s", "archive": "", "manifest": SUM}),
            json!({"name": "s", "manifest": SUM}),
            json!({"name": "s", "archive": "relative.tar", "manifest": SUM}),
        ] {
            let t = FakeTransport::new();
            t.script("sandbox_export", vec![Ok(reply.clone())]);
            let r = client(t).sandbox_export("s").await;
            assert!(matches!(r, Err(OshError::Bad(_))), "{reply}: {r:?}");
        }
    }

    #[tokio::test]
    async fn sandbox_import_sends_the_archive_and_manifest_and_needs_matched() {
        let t = FakeTransport::new();
        t.script(
            "sandbox_import",
            vec![Ok(json!({"name": "s", "manifest": SUM, "matched": true,
                           "files": 12, "archive_removed": true}))],
        );
        let c = client(t);
        let i = c.sandbox_import("s", "/a.tar", SUM, true).await.unwrap();
        assert!(i.archive_removed);
        assert_eq!(i.files, 12);
        assert_eq!(
            c.transport.calls(),
            vec![(
                "sandbox_import".into(),
                json!({"name": "s", "archive": "/a.tar", "manifest": SUM,
                       "exec_secs": TRANSFER_EXEC_SECS, "remove_archive": true})
            )]
        );
        for reply in [
            json!({"name": "s", "manifest": SUM, "matched": false}),
            json!({"name": "s", "manifest": SUM}),
            json!({"name": "s", "manifest": "other", "matched": true}),
        ] {
            let t = FakeTransport::new();
            t.script("sandbox_import", vec![Ok(reply.clone())]);
            let r = client(t).sandbox_import("s", "/a.tar", SUM, true).await;
            assert!(matches!(r, Err(OshError::Bad(_))), "{reply}: {r:?}");
        }
    }

    #[tokio::test]
    async fn transfer_refusals_keep_osh_text() {
        let t = FakeTransport::new();
        t.script(
            "sandbox_import",
            vec![Err(OshError::Refused(
                "import into s failed: manifest differs: x; the archive is kept at /a.tar".into(),
            ))],
        );
        let r = client(t).sandbox_import("s", "/a.tar", SUM, true).await;
        assert!(
            matches!(&r, Err(OshError::Refused(m)) if m.contains("manifest differs")),
            "{r:?}"
        );
        assert!(transfer_running(&OshError::Refused(
            "a transfer of mh-p-bob is running".into()
        )));
        assert!(!transfer_running(&OshError::Refused(
            "manifest differs".into()
        )));
    }

    #[tokio::test]
    async fn transfer_remove_sends_the_archive_file_name_and_reads_removed() {
        let t = FakeTransport::new();
        t.script(
            "transfer_remove",
            vec![
                Ok(json!({"name": "s", "archive": "s-1.tar", "removed": true})),
                Ok(json!({"name": "s", "archive": "s-1.tar", "removed": false,
                          "note": "the archive is already gone"})),
            ],
        );
        let c = client(t);
        assert!(
            c.transfer_remove("s", "/osh/transfers/s-1.tar", SUM)
                .await
                .unwrap()
        );
        assert!(
            !c.transfer_remove("s", "/osh/transfers/s-1.tar", SUM)
                .await
                .unwrap()
        );
        assert_eq!(
            c.transport.calls()[0],
            (
                "transfer_remove".into(),
                json!({"name": "s", "archive": "s-1.tar", "manifest": SUM})
            )
        );
        for reply in [json!({"name": "s"}), json!({"removed": "yes"})] {
            let t = FakeTransport::new();
            t.script("transfer_remove", vec![Ok(reply.clone())]);
            let r = client(t).transfer_remove("s", "/a/s-1.tar", SUM).await;
            assert!(matches!(r, Err(OshError::Bad(_))), "{reply}: {r:?}");
        }
        // No file name: nothing is sent.
        let c = client(FakeTransport::new());
        let r = c.transfer_remove("s", "/", SUM).await;
        assert!(matches!(r, Err(OshError::Bad(_))), "{r:?}");
        assert!(c.transport.calls().is_empty());
    }

    #[test]
    fn transfer_remove_gets_the_create_limit_for_hashing_a_large_archive() {
        let t = HttpTransport::connect("http://127.0.0.1:1/mcp", "tok").unwrap();
        assert_eq!(
            t.call_timeout("transfer_remove"),
            Duration::from_secs(20 * 60)
        );
    }

    #[test]
    fn transfers_get_the_create_limit_plus_two_exec_limits() {
        let t = HttpTransport::connect("http://127.0.0.1:1/mcp", "tok").unwrap();
        for tool in ["sandbox_export", "sandbox_import"] {
            assert_eq!(
                t.call_timeout(tool),
                Duration::from_secs(20 * 60 + 2 * TRANSFER_EXEC_SECS),
                "{tool}"
            );
        }
    }

    #[tokio::test]
    async fn create_sandbox_calls_sandbox_apply_with_spec() {
        let t = FakeTransport::new();
        t.script("sandbox_apply", vec![Ok(json!({"ok": true}))]);
        let c = client(t);
        c.create_sandbox(json!({"name": "s1"})).await.unwrap();
        assert_eq!(
            c.transport.calls(),
            vec![("sandbox_apply".into(), json!({"spec": {"name": "s1"}}))]
        );
    }

    #[tokio::test]
    async fn sandbox_names_reads_a_list_or_a_wrapped_list() {
        let t = FakeTransport::new();
        t.script(
            "sandbox_list",
            vec![
                Ok(json!([{"name": "a", "phase": "Ready"}, {"name": "b"}])),
                Ok(json!({"sandboxes": [{"name": "c"}]})),
                Ok(json!({"x": 1})),
            ],
        );
        let c = client(t);
        assert_eq!(c.sandbox_names().await.unwrap(), ["a", "b"]);
        assert_eq!(c.sandbox_names().await.unwrap(), ["c"]);
        assert!(matches!(c.sandbox_names().await, Err(OshError::Bad(_))));
    }

    #[tokio::test]
    async fn sandboxes_reads_names_and_phases() {
        let t = FakeTransport::new();
        t.script(
            "sandbox_list",
            vec![
                Ok(json!([{"name": "a", "phase": "Ready"}, {"name": "b"}, {"phase": "Ready"}])),
                Ok(json!({"sandboxes": [{"name": "c", "phase": "Provisioning"}]})),
                Ok(json!({"x": 1})),
            ],
        );
        let c = client(t);
        let list = c.sandboxes().await.unwrap();
        assert_eq!(
            list,
            [
                SandboxEntry {
                    name: "a".into(),
                    phase: Some("Ready".into())
                },
                SandboxEntry {
                    name: "b".into(),
                    phase: None
                },
            ]
        );
        assert!(list[0].ready() && !list[1].ready());
        let list = c.sandboxes().await.unwrap();
        assert_eq!(list[0].name, "c");
        assert!(!list[0].ready());
        assert!(matches!(c.sandboxes().await, Err(OshError::Bad(_))));
    }

    #[tokio::test]
    async fn ping_fails_only_when_unreachable() {
        let t = FakeTransport::new();
        t.script(
            "sandbox_list",
            vec![
                Ok(json!({"sandboxes": []})),
                Err(OshError::Refused("no".into())),
                Err(OshError::Bad("x".into())),
                Err(OshError::Unreachable("down".into())),
            ],
        );
        let c = client(t);
        assert!(c.ping().await.is_ok());
        assert!(c.ping().await.is_ok());
        assert!(c.ping().await.is_ok());
        assert!(matches!(c.ping().await, Err(OshError::Unreachable(_))));
        assert_eq!(c.transport.calls()[0], ("sandbox_list".into(), json!({})));
    }

    #[tokio::test]
    async fn ping_fails_when_osh_does_not_answer_in_time() {
        let t = FakeTransport::new();
        t.script(
            "sandbox_list",
            vec![Err(OshError::TimedOut("call timed out".into()))],
        );
        assert!(matches!(client(t).ping().await, Err(OshError::TimedOut(_))));
    }

    #[test]
    fn sandbox_creation_gets_twenty_minutes_other_calls_two() {
        let t = HttpTransport::connect("http://127.0.0.1:1/mcp", "tok").unwrap();
        for tool in ["sandbox_apply", "image_build"] {
            assert_eq!(t.call_timeout(tool), Duration::from_secs(20 * 60), "{tool}");
        }
        for tool in [
            "sandbox_exec",
            "job_status",
            "job_output",
            "job_cancel",
            "sandbox_list",
        ] {
            assert_eq!(t.call_timeout(tool), Duration::from_secs(120), "{tool}");
        }
    }

    #[test]
    fn timed_out_is_its_own_error_and_says_so() {
        let e = OshError::TimedOut("call timed out".into());
        assert_ne!(e, OshError::Unreachable("call timed out".into()));
        assert!(e.to_string().contains("did not answer in time"), "{e}");
    }

    #[tokio::test]
    async fn exec_start_returns_job_id_and_passes_wait_secs_zero() {
        let t = FakeTransport::new();
        t.script(
            "sandbox_exec",
            vec![Ok(json!({"job": "j1", "status": "running"}))],
        );
        let c = client(t);
        let id = c
            .exec_start("s1", &argv(&["ls", "-l"]), Some(99))
            .await
            .unwrap();
        assert_eq!(id, "j1");
        let (tool, args) = &c.transport.calls()[0];
        assert_eq!(tool, "sandbox_exec");
        assert_eq!(args["wait_secs"], 0);
        assert_eq!(args["max_secs"], 99);
        assert_eq!(args["name"], "s1");
        assert_eq!(args["argv"], json!(["ls", "-l"]));
    }

    #[tokio::test]
    async fn exec_wait_parses_exit_code_and_output() {
        let t = FakeTransport::new();
        t.script(
            "sandbox_exec",
            vec![Ok(json!({"exit_code": 3, "stdout": "o", "stderr": "e"}))],
        );
        let c = client(t);
        let r = c.exec_wait("s1", &argv(&["x"])).await.unwrap();
        assert_eq!(
            r,
            ExecResult {
                exit_code: 3,
                stdout: "o".into(),
                stderr: "e".into()
            }
        );
        assert_eq!(c.transport.calls()[0].1["wait_secs"], 30);
    }

    #[tokio::test]
    async fn exec_wait_for_sends_its_wait_and_limit() {
        let t = FakeTransport::new();
        t.script(
            "sandbox_exec",
            vec![Ok(json!({"exit_code": 0, "stdout": "o", "stderr": ""}))],
        );
        let c = client(t);
        let r = c.exec_wait_for("s1", &argv(&["x"]), 90, 110).await.unwrap();
        assert_eq!(r.stdout, "o");
        let args = &c.transport.calls()[0].1;
        assert_eq!(
            (args["wait_secs"].clone(), args["max_secs"].clone()),
            (json!(90), json!(110))
        );
    }

    #[tokio::test]
    async fn exec_wait_rejects_a_job_reply() {
        let t = FakeTransport::new();
        t.script(
            "sandbox_exec",
            vec![Ok(json!({"job": "j1", "status": "running"}))],
        );
        let e = client(t).exec_wait("s1", &argv(&["x"])).await.unwrap_err();
        assert!(matches!(e, OshError::Bad(_)), "{e}");
    }

    #[tokio::test]
    async fn job_status_maps_states() {
        let t = FakeTransport::new();
        t.script(
            "job_status",
            vec![
                Ok(json!({"state": "running"})),
                Ok(json!({"state": "exited", "exit_code": 0})),
                Ok(json!({"state": "cancelled"})),
                Ok(json!({"state": "lost"})),
                Ok(json!({"state": "weird"})),
            ],
        );
        let c = client(t);
        let s = |i: JobInfo| (i.state, i.exit_code);
        assert_eq!(
            s(c.job_status("j").await.unwrap()),
            (JobState::Running, None)
        );
        assert_eq!(
            s(c.job_status("j").await.unwrap()),
            (JobState::Exited, Some(0))
        );
        assert_eq!(
            s(c.job_status("j").await.unwrap()),
            (JobState::Cancelled, None)
        );
        assert_eq!(s(c.job_status("j").await.unwrap()), (JobState::Lost, None));
        assert!(matches!(c.job_status("j").await, Err(OshError::Bad(_))));
    }

    #[tokio::test]
    async fn refused_result_becomes_refused_error() {
        let t = FakeTransport::new();
        t.script(
            "job_cancel",
            vec![Err(OshError::Refused("no such job".into()))],
        );
        let e = client(t).job_cancel("j").await.unwrap_err();
        assert_eq!(e, OshError::Refused("no such job".into()));
        assert!(e.to_string().contains("no such job"));
    }

    #[test]
    fn osh_error_envelope_becomes_its_message() {
        // osh's `ops::envelope` for an error, as the text of an `isError` result.
        let msg = "Sharing /t is refused: sharing host folders is off.\nA. run `osh config set mcp.allow_share true`";
        let text = json!({"ok": false, "error": msg}).to_string();
        assert!(
            text.contains("\\n"),
            "the envelope escapes newlines: {text}"
        );
        assert_eq!(refusal_text(text), msg);
        // Anything else is kept as it came.
        for other in [
            "plain words",
            r#"{"ok":false,"error":42}"#,
            r#"{"error":"no ok field"}"#,
            r#"["ok"]"#,
        ] {
            assert_eq!(refusal_text(other.to_string()), other);
        }
    }

    /// osh reports its own call to OpenShell timing out as an `isError` result; that is a
    /// slow gateway, retried like a timeout, not a refusal.
    #[test]
    fn openshell_timeout_in_an_error_result_is_a_timeout() {
        let msg = "openshell did not answer within 45s";
        for text in [
            msg.to_string(),
            json!({"ok": false, "error": msg}).to_string(),
        ] {
            assert_eq!(tool_error(text), OshError::TimedOut(msg.into()));
        }
        assert_eq!(
            tool_error("no such job".into()),
            OshError::Refused("no such job".into())
        );
    }

    #[tokio::test]
    async fn job_tail_joins_stdout_and_stderr_tails() {
        let t = FakeTransport::new();
        t.script(
            "job_output",
            vec![
                Ok(json!({"stdout": "aaaa", "stderr": "11", "stdout_offset": 4, "stderr_offset": 2, "more": true})),
                Ok(json!({"stdout": "bbbb", "stderr": "22", "stdout_offset": 8, "stderr_offset": 4, "more": false})),
            ],
        );
        let c = client(t);
        assert_eq!(c.job_tail("j", 6).await.unwrap(), "bb1122");
        let calls = c.transport.calls();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].1["stdout_offset"], 0);
        assert_eq!(calls[1].1["stdout_offset"], 4);
        assert_eq!(calls[1].1["stderr_offset"], 2);
    }

    #[tokio::test]
    async fn job_stdout_follows_offsets_and_caps() {
        let t = FakeTransport::new();
        t.script(
            "job_output",
            vec![
                Ok(json!({"stdout": "aaaa", "stderr": "e", "stdout_offset": 4, "stderr_offset": 1, "more": true})),
                Ok(json!({"stdout": "bbbb", "stderr": "", "stdout_offset": 8, "stderr_offset": 1, "more": false})),
            ],
        );
        let c = client(t);
        assert_eq!(c.job_stdout("j", 100).await.unwrap(), "aaaabbbb");
        let calls = c.transport.calls();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].1["stdout_offset"], 0);
        assert_eq!(calls[1].1["stdout_offset"], 4);
        assert_eq!(calls[1].1["stderr_offset"], 1);

        let t = FakeTransport::new();
        t.script(
            "job_output",
            vec![
                Ok(json!({"stdout": "aaaa", "stderr": "", "stdout_offset": 4, "stderr_offset": 0, "more": true})),
                Ok(json!({"stdout": "bbbb", "stderr": "", "stdout_offset": 8, "stderr_offset": 0, "more": false})),
            ],
        );
        let err = client(t).job_stdout("j", 6).await.unwrap_err();
        assert_eq!(err, OshError::Bad("output over 6 bytes".into()));
    }

    #[test]
    fn the_fake_answers_like_osh_at_and_past_the_end_and_inside_a_character() {
        let out = "aé".as_bytes();
        let r = osh_output_reply(out, 3, 0).unwrap();
        assert_eq!(
            (r["stdout"].as_str(), r["stdout_offset"].as_u64()),
            (Some(""), Some(3))
        );
        let r = osh_output_reply(out, PROBE_OFFSET, PROBE_OFFSET).unwrap();
        assert_eq!(r["stdout_offset"], 3);
        assert!(osh_output_reply(out, PROBE_OFFSET + 1, 0).is_err());
        // From inside `é`: one U+FFFD for its last byte.
        let r = osh_output_reply(out, 2, 0).unwrap();
        assert_eq!(
            (r["stdout"].as_str(), r["stdout_offset"].as_u64()),
            (Some("\u{FFFD}"), Some(3))
        );
    }

    /// Read-only; needs osh's MCP server running. `MILLHOUSE_OSH_TOKEN_FILE` names the token file.
    #[tokio::test]
    #[ignore]
    async fn live_sandbox_list() {
        let path = std::env::var("MILLHOUSE_OSH_TOKEN_FILE").expect("MILLHOUSE_OSH_TOKEN_FILE");
        let token = std::fs::read_to_string(path).unwrap();
        let t = HttpTransport::connect("http://127.0.0.1:17800/mcp", token.trim()).unwrap();
        match t.call("sandbox_list", json!({})).await {
            Ok(v) => println!("sandbox_list: {v}"),
            Err(e @ OshError::Unreachable(_)) => panic!("osh unreachable: {e}"),
            Err(e) => panic!("{e}"),
        }
    }
}
