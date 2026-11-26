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
use std::sync::{Arc, Mutex};
use std::time::Duration;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// The longest one call waits for osh's reply, `sandbox_apply` aside.
pub const CALL_TIMEOUT: Duration = Duration::from_secs(120);
/// `sandbox_apply` may build the image first (osh: "can take minutes"), then create the
/// sandbox and set up git, so it gets far longer than other calls.
const CREATE_TIMEOUT: Duration = Duration::from_secs(20 * 60);
const EXEC_WAIT_SECS: u64 = 30;
/// The largest offset osh's `job_output` takes (osh `jobs::MAX_OFFSET`). Asked from here,
/// osh answers with no text and the stream's size as the offset.
pub const PROBE_OFFSET: u64 = 1 << 62;
/// Most bytes osh sends of one stream in one `job_output` reply (osh `jobs::CHUNK`).
pub const OUTPUT_CHUNK: u64 = 64 * 1024;
/// Leading U+FFFD that may stand for the cut-off end of a character when a read starts
/// inside it (one per byte, at most three).
const CUT_CHAR_MAX: usize = 3;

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
        if tool == "sandbox_apply" {
            self.create_timeout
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
            return Err(OshError::Refused(refusal_text(text)));
        }
        serde_json::from_str(&text).map_err(|e| OshError::Bad(format!("reply is not JSON: {e}")))
    }
}

/// osh sends a failed tool call as the text `{"ok":false,"error":"<message>"}`
/// (`ops::envelope`); the message is what the owner needs. Any other text is kept whole.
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

pub struct OshClient<T: OshTransport> {
    transport: T,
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

    /// `sandbox_apply`: osh's reply, whose `action` is `created`, or `unchanged` for an
    /// existing sandbox (left as it is, its share included).
    pub async fn create_sandbox(&self, spec: Value) -> Result<Value, OshError> {
        self.transport
            .call("sandbox_apply", json!({ "spec": spec }))
            .await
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

    /// The size of the job's stdout, from one `job_output` call at `PROBE_OFFSET`. An osh
    /// that does not answer such a call with no text and an offset below it is `Bad`.
    pub async fn job_stdout_size(&self, job: &str) -> Result<u64, OshError> {
        let c = self
            .job_output_from(job, PROBE_OFFSET, PROBE_OFFSET)
            .await?;
        if !c.stdout.is_empty() || c.stdout_offset >= PROBE_OFFSET {
            return Err(OshError::Bad("no output size in the reply".into()));
        }
        Ok(c.stdout_offset)
    }

    /// The last line of the job's stdout that `pred` takes, looked for at most about
    /// `max_back` bytes back from `size` (see [`last_line_matching`]).
    pub async fn job_last_line_matching(
        &self,
        job: &str,
        size: u64,
        max_back: u64,
        pred: impl Fn(&str) -> bool,
    ) -> Result<Option<String>, OshError> {
        last_line_matching(
            |off| self.job_output_from(job, off, PROBE_OFFSET),
            size,
            max_back,
            pred,
        )
        .await
    }

    pub async fn job_cancel(&self, job: &str) -> Result<(), OshError> {
        self.transport
            .call("job_cancel", json!({ "job": job }))
            .await
            .map(|_| ())
    }
}

/// The last line of a finished job's stdout (`size` bytes) that `pred` takes, read
/// backwards from the end in `OUTPUT_CHUNK` pieces. `read(offset)` is one `job_output`
/// call for stdout from `offset`. A line counts only once it is whole: it starts at the
/// start of the output or after a newline, and ends at a newline or at the end of the
/// output. Lines that start more than about `max_back` bytes (one piece more at most)
/// before the end are not looked at: `None`.
///
/// osh answers a read that starts inside a character with one U+FFFD per byte of it; that
/// head is dropped and its place found from the end of the reply, so the text pieced
/// together is exactly the stream's. A reply that does not fit (no progress, past the end
/// asked for) is `Bad`.
pub async fn last_line_matching<R, Fut>(
    read: R,
    size: u64,
    max_back: u64,
    pred: impl Fn(&str) -> bool,
) -> Result<Option<String>, OshError>
where
    R: FnMut(u64) -> Fut,
    Fut: Future<Output = Result<OutputChunk, OshError>>,
{
    let mut read = read;
    let bad = |what: &str| Err(OshError::Bad(format!("job output read backwards: {what}")));
    // `tail` is exactly the stream's bytes from `b` to the end.
    let (mut tail, mut b) = (String::new(), size);
    let floor = size.saturating_sub(max_back);
    // The end (in `tail`) of the newest line not yet looked at: lines ending after it
    // were looked at already.
    let mut next_end = 0;
    loop {
        // Look at the lines now whole, newest first.
        loop {
            let start = tail[..next_end].rfind('\n').map_or(0, |i| i + 1);
            if start == 0 && b > 0 {
                // This line may begin before `b`: read further back first.
                break;
            }
            let line = &tail[start..next_end];
            if pred(line) {
                return Ok(Some(line.to_string()));
            }
            if start == 0 {
                return Ok(None);
            }
            next_end = start - 1;
        }
        if b <= floor {
            return Ok(None);
        }
        // One piece back: `[from, b)`. osh never sends more than a piece, so a reply
        // from inside the stream ends at `b` at the latest; one that ends short of it (a
        // character cut) is read on from where it ended. Only a read from 0 can go past.
        let from = b.saturating_sub(OUTPUT_CHUNK);
        let c = read(from).await?;
        if c.stdout_offset <= from || (from > 0 && c.stdout_offset > b) {
            return bad("a reply out of place");
        }
        let mut text = c.stdout.as_str();
        let mut at = c.stdout_offset;
        let start = if from == 0 {
            if text.len() as u64 != at {
                return bad("text that does not fit its offsets");
            }
            if at > b {
                let want = b as usize;
                if !text.is_char_boundary(want) {
                    return bad("a piece that does not end on a character");
                }
                text = &text[..want];
                at = b;
            }
            0
        } else {
            for _ in 0..CUT_CHAR_MAX {
                match text.strip_prefix('\u{FFFD}') {
                    Some(rest) => text = rest,
                    None => break,
                }
            }
            // Where the text kept starts, counted from the end of the reply.
            match at.checked_sub(text.len() as u64) {
                Some(s) if s >= from => s,
                _ => return bad("text that does not fit its offsets"),
            }
        };
        let mut piece = text.to_string();
        while at < b {
            let d = read(at).await?;
            if d.stdout_offset <= at {
                return bad("no progress");
            }
            let want = (b - at) as usize;
            if d.stdout.len() >= want {
                if !d.stdout.is_char_boundary(want) {
                    return bad("a piece that does not end on a character");
                }
                piece.push_str(&d.stdout[..want]);
                at = b;
            } else {
                if d.stdout.len() as u64 != d.stdout_offset - at {
                    return bad("text that does not fit its offsets");
                }
                piece.push_str(&d.stdout);
                at = d.stdout_offset;
            }
        }
        next_end += piece.len();
        piece.push_str(&tail);
        tail = piece;
        b = start;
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
    no_question: std::sync::atomic::AtomicBool,
    sim: SessionSim,
}

/// What the simulated session does when it is handed a step: the report it makes.
#[doc(hidden)]
#[derive(Debug, Clone, PartialEq)]
pub enum AutoReply {
    /// `step_done` with `result: pass` (and the pull request, when given).
    Done(Option<String>),
    /// `step_done` with `result: fail` and this summary.
    Fail(String),
    /// `step_stuck` with this reason.
    Stuck(String),
    /// `ask_owner` with this question.
    Ask(String),
    /// No report: only the stop.
    Silent,
}

#[derive(Default)]
struct SimTicket {
    alive: bool,
    events: Vec<u8>,
    /// Where the tail job's output starts in `events`.
    tail_from: usize,
    auto: Option<AutoReply>,
    typed: Vec<String>,
    controls: Vec<Value>,
    /// The step of the waiting `next.json`.
    next: Option<String>,
    session: Vec<u8>,
}

/// A simulation of the tickets' Claude sessions in the sandbox, for tests. While `on`, it
/// answers the session scripts (`START_SCRIPT`, `TYPE_SCRIPT`, `CONTROL_SCRIPT`), the
/// `tmux has-session` probe, `mh.py slice` and the event tail job (`events-<ticket>`);
/// those calls are not recorded in [`FakeTransport::calls`]. A waiting step
/// (`Control::Next`) is given when `NEXT_COMMAND` (or the plugin form) is typed or is the
/// first prompt of a start: the sim then emits `given`, the ticket's [`AutoReply`] and a
/// `stop` (`reported` true after a `step_done` or `step_stuck`).
#[doc(hidden)]
#[derive(Default)]
pub struct SessionSim {
    on: std::sync::atomic::AtomicBool,
    tickets: Mutex<HashMap<String, SimTicket>>,
}

fn sim_line(mut line: Value) -> Vec<u8> {
    use time::format_description::well_known::Rfc3339;
    let at = time::OffsetDateTime::now_utc()
        .replace_nanosecond(0)
        .ok()
        .and_then(|t| t.format(&Rfc3339).ok())
        .unwrap_or_default();
    line["v"] = json!(1);
    line["at"] = json!(at);
    let mut b = serde_json::to_vec(&line).unwrap_or_default();
    b.push(b'\n');
    b
}

fn exec_reply(code: i64, stdout: &str, stderr: &str) -> Result<Value, OshError> {
    Ok(json!({"exit_code": code, "stdout": stdout, "stderr": stderr}))
}

fn is_next_command(s: &str) -> bool {
    let s = s.trim();
    s == crate::session_ctl::NEXT_COMMAND || s == crate::session_ctl::NEXT_COMMAND_PLUGIN
}

#[doc(hidden)]
impl SessionSim {
    pub fn on(&self) {
        self.on.store(true, std::sync::atomic::Ordering::SeqCst);
    }

    fn with<R>(&self, ticket: &str, f: impl FnOnce(&mut SimTicket) -> R) -> R {
        f(self
            .tickets
            .lock()
            .unwrap()
            .entry(ticket.to_string())
            .or_default())
    }

    /// Appends `line` as given (one line, a newline added) to the ticket's event file.
    pub fn emit(&self, ticket: &str, line: Value) {
        self.with(ticket, |t| {
            t.events
                .extend(serde_json::to_vec(&line).unwrap_or_default());
            t.events.push(b'\n');
        });
    }

    /// The report the ticket's session makes for every step given from now on.
    pub fn auto(&self, ticket: &str, reply: AutoReply) {
        self.with(ticket, |t| t.auto = Some(reply));
    }

    /// Every text typed into the ticket's session, in order.
    pub fn typed(&self, ticket: &str) -> Vec<String> {
        self.with(ticket, |t| t.typed.clone())
    }

    /// Every control change, in order: `{"op": "next", "step", "kind", "prompt"}`,
    /// `{"op": "hold" | "release" | "steer" | "unsteer" | "reset"}`.
    pub fn controls(&self, ticket: &str) -> Vec<Value> {
        self.with(ticket, |t| t.controls.clone())
    }

    /// The ticket's tmux session goes away (a sandbox restart).
    pub fn kill(&self, ticket: &str) {
        self.with(ticket, |t| t.alive = false);
    }

    /// The ticket's main session file (under `-sandbox-tickets-<id>-repo/`) is `lines`.
    pub fn session_file(&self, ticket: &str, lines: &[&str]) {
        self.with(ticket, |t| {
            t.session = lines
                .iter()
                .flat_map(|l| format!("{l}\n").into_bytes())
                .collect();
        });
    }

    fn give(t: &mut SimTicket) {
        let Some(step) = t.next.take() else {
            return;
        };
        t.events
            .extend(sim_line(json!({"kind": "given", "step": step})));
        let reply = t.auto.clone().unwrap_or(AutoReply::Silent);
        let report = match &reply {
            AutoReply::Done(pr) => {
                let mut v =
                    json!({"kind": "step_done", "step": step, "result": "pass", "summary": "done"});
                if let Some(u) = pr {
                    v["pr_url"] = json!(u);
                }
                Some(v)
            }
            AutoReply::Fail(s) => {
                Some(json!({"kind": "step_done", "step": step, "result": "fail", "summary": s}))
            }
            AutoReply::Stuck(r) => Some(json!({"kind": "step_stuck", "step": step, "reason": r})),
            AutoReply::Ask(q) => Some(json!({"kind": "ask_owner", "step": step, "question": q})),
            AutoReply::Silent => None,
        };
        if let Some(r) = report {
            t.events.extend(sim_line(r));
        }
        let reported = matches!(
            reply,
            AutoReply::Done(_) | AutoReply::Fail(_) | AutoReply::Stuck(_)
        );
        t.events.extend(sim_line(
            json!({"kind": "stop", "reported": reported, "nudged": false, "blocked": false}),
        ));
    }

    /// The sim's answer to a call it handles, `None` for any other call.
    fn answer(&self, tool: &str, args: &Value) -> Option<Result<Value, OshError>> {
        use crate::session_ctl::{CONTROL_SCRIPT, MH_PATH, START_SCRIPT, TYPE_SCRIPT};
        if !self.on.load(std::sync::atomic::Ordering::SeqCst) {
            return None;
        }
        let events_job = |a: &Value| {
            a["job"]
                .as_str()
                .and_then(|j| j.strip_prefix("events-"))
                .map(String::from)
        };
        match tool {
            "job_output" => {
                let ticket = events_job(args)?;
                let at = |k: &str| args[k].as_u64().unwrap_or(0);
                let out = self.with(&ticket, |t| {
                    t.events[t.tail_from.min(t.events.len())..].to_vec()
                });
                return Some(osh_output_reply(
                    &out,
                    at("stdout_offset"),
                    at("stderr_offset"),
                ));
            }
            "job_status" => {
                events_job(args)?;
                return Some(Ok(json!({"state": "running"})));
            }
            "job_cancel" => {
                events_job(args)?;
                return Some(Ok(json!({})));
            }
            "sandbox_exec" => {}
            _ => return None,
        }
        let argv: Vec<&str> = args["argv"]
            .as_array()?
            .iter()
            .map(|v| v.as_str().unwrap_or(""))
            .collect();
        match argv.as_slice() {
            ["tmux", "has-session", "-t", target] => {
                let ticket = target.strip_prefix('=')?;
                let alive = self.with(ticket, |t| t.alive);
                Some(exec_reply(if alive { 0 } else { 1 }, "", ""))
            }
            ["tail", "-c", from, "-F", "--", path] => {
                let ticket = path
                    .strip_prefix("/sandbox/tickets/")?
                    .strip_suffix("/events.jsonl")?;
                let from: usize = from.strip_prefix('+')?.parse().ok()?;
                self.with(ticket, |t| t.tail_from = from.saturating_sub(1));
                Some(Ok(json!({"job": format!("events-{ticket}")})))
            }
            ["python3", mh, "slice", path, offset, max] if *mh == MH_PATH => {
                let (offset, max): (usize, usize) = (offset.parse().ok()?, max.parse().ok()?);
                let tickets = self.tickets.lock().unwrap();
                let data = tickets
                    .iter()
                    .find(|(id, _)| {
                        let dir = format!("/-sandbox-tickets-{id}-repo/");
                        path.find(&dir)
                            .is_some_and(|i| !path[i + dir.len()..].contains('/'))
                    })
                    .map(|(_, t)| t.session.clone())
                    .unwrap_or_default();
                let (mut out, mut next) = (String::new(), offset.min(data.len()));
                for line in data[next..].split_inclusive(|b| *b == b'\n') {
                    if !line.ends_with(b"\n") || (!out.is_empty() && out.len() + line.len() > max) {
                        break;
                    }
                    out.push_str(&String::from_utf8_lossy(line));
                    next += line.len();
                }
                out.push_str(&format!(
                    "{}\n",
                    json!({"type": "millhouse_slice", "next": next, "size": data.len()})
                ));
                Some(exec_reply(0, &out, ""))
            }
            ["sh", "-c", script, "sh", rest @ ..] if *script == START_SCRIPT => {
                let ticket = rest.first()?;
                let mut extra = rest.get(5..).unwrap_or_default();
                let mut first = None;
                while let Some((head, tail)) = extra.split_first() {
                    if matches!(*head, "--model" | "--effort") && !tail.is_empty() {
                        extra = &tail[1..];
                    } else {
                        first = Some(*head);
                        extra = tail;
                    }
                }
                Some(self.with(ticket, |t| {
                    if t.alive {
                        return exec_reply(0, "alive\n", "");
                    }
                    t.alive = true;
                    if first.is_some_and(is_next_command) {
                        Self::give(t);
                    }
                    exec_reply(0, "started\n", "")
                }))
            }
            ["sh", "-c", script, "sh", ticket, _dir, text] if *script == TYPE_SCRIPT => {
                Some(self.with(ticket, |t| {
                    if !t.alive {
                        return exec_reply(1, "", &format!("can't find session: {ticket}"));
                    }
                    t.typed.push(text.to_string());
                    if is_next_command(text) {
                        Self::give(t);
                    }
                    exec_reply(0, "", "")
                }))
            }
            ["sh", "-c", script, "sh", dir, op, data @ ..] if *script == CONTROL_SCRIPT => {
                let ticket = dir.strip_prefix("/sandbox/tickets/")?;
                Some(self.with(ticket, |t| {
                    let mut rec = json!({"op": op});
                    match *op {
                        "next" => {
                            let v: Value = data
                                .first()
                                .and_then(|d| serde_json::from_str(d).ok())
                                .unwrap_or_default();
                            t.next = v["step"].as_str().map(String::from);
                            for k in ["step", "kind", "prompt"] {
                                rec[k] = v[k].clone();
                            }
                        }
                        "reset" => t.next = None,
                        _ => {}
                    }
                    t.controls.push(rec);
                    exec_reply(0, "", "")
                }))
            }
            _ => None,
        }
    }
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

    /// Answer the runner's read of the question file (`cat <ticket folder>/question.json`) with
    /// "no such file" without recording it or using up a scripted reply, so tests that
    /// are not about questions keep their scripts and call counts.
    pub fn answer_no_question(&self, on: bool) {
        self.no_question
            .store(on, std::sync::atomic::Ordering::SeqCst);
    }

    pub fn sim(&self) -> &SessionSim {
        &self.sim
    }

    pub fn calls(&self) -> Vec<(String, Value)> {
        self.calls.lock().unwrap().clone()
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
        if let Some(r) = self.sim.answer(tool, &args) {
            return r;
        }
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
        if tool == "sandbox_exec"
            && argv.as_array().map(Vec::len) == Some(2)
            && argv[0] == "cat"
            && argv[1]
                .as_str()
                .is_some_and(|p| p.starts_with("/sandbox/") && p.ends_with("/question.json"))
            && self.no_question.load(std::sync::atomic::Ordering::SeqCst)
        {
            let e = format!(
                "cat: {}: No such file or directory",
                argv[1].as_str().unwrap()
            );
            return Ok(json!({"exit_code": 1, "stdout": "", "stderr": e}));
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
        assert_eq!(
            t.call_timeout("sandbox_apply"),
            Duration::from_secs(20 * 60)
        );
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

    #[tokio::test]
    async fn the_size_probe_asks_past_the_end_and_reads_the_size() {
        let t = FakeTransport::new();
        t.output("j", "abc\né\n");
        let c = client(t);
        assert_eq!(c.job_stdout_size("j").await.unwrap(), 7);
        let calls = c.transport.calls();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].1["stdout_offset"], json!(PROBE_OFFSET));
        assert_eq!(calls[0].1["stderr_offset"], json!(PROBE_OFFSET));
        // An osh that sends text, or no offset, gave no size.
        for reply in [
            json!({"stdout": "abc", "stderr": "", "stdout_offset": 3, "more": false}),
            json!({"stdout": "", "stderr": "", "more": false}),
        ] {
            let t = FakeTransport::new();
            t.script("job_output", vec![Ok(reply)]);
            let e = client(t).job_stdout_size("j").await.unwrap_err();
            assert!(matches!(e, OshError::Bad(_)), "{e}");
        }
        // A refusal (an older osh) stays a refusal.
        let t = FakeTransport::new();
        t.script("job_output", vec![Err(OshError::Refused("offset".into()))]);
        let e = client(t).job_stdout_size("j").await.unwrap_err();
        assert_eq!(e, OshError::Refused("offset".into()));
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

    const R: &str = "{\"type\":\"result\"";

    fn is_r(line: &str) -> bool {
        line.starts_with(R)
    }

    /// The last line `is_r` takes, from a plain split.
    fn last_r(out: &str) -> Option<String> {
        out.split('\n').rev().find(|l| is_r(l)).map(str::to_string)
    }

    async fn scan(out: &str, max_back: u64) -> (Result<Option<String>, OshError>, usize) {
        let t = FakeTransport::new();
        t.output("j", out);
        let c = client(t);
        let size = out.len() as u64;
        let r = c.job_last_line_matching("j", size, max_back, is_r).await;
        (r, c.transport.calls().len())
    }

    /// Lines of `len` bytes (newline included) with a multibyte character now and then.
    fn filler(total: usize, len: usize, seed: usize) -> String {
        let chars = ["é", "€", "𝄞", "x"];
        let mut s = String::new();
        let mut n = seed;
        while s.len() < total {
            let mut line = String::from("{\"type\":\"assistant\",\"t\":\"");
            while line.len() + 3 < len {
                line.push_str(chars[n % chars.len()]);
                n = n.wrapping_mul(31).wrapping_add(7);
            }
            line.push_str("\"}\n");
            s.push_str(&line);
        }
        s
    }

    #[tokio::test]
    async fn a_result_at_the_end_of_3_mb_takes_one_read() {
        let mut out = filler(3 << 20, 120, 1);
        let r = format!("{R},\"n\":1}}");
        out.push_str(&r);
        out.push('\n');
        let (found, calls) = scan(&out, 4 << 20).await;
        assert_eq!(found.unwrap(), Some(r));
        assert!(calls <= 2, "{calls} reads");
    }

    #[tokio::test]
    async fn the_tail_scan_agrees_with_a_plain_split() {
        let chunk = OUTPUT_CHUNK as usize;
        let mut cases = Vec::new();
        for (seed, line_len) in [(1, 100), (2, 333), (3, 70_000), (4, 200_000)] {
            for back in [
                0,
                1,
                2,
                3,
                99,
                100,
                101,
                chunk - 1,
                chunk,
                chunk + 1,
                chunk + 100,
                3 * chunk + 5,
            ] {
                for trailing in ["\n", "", "\n{\"type\":\"sys", "\nnoise\n\n"] {
                    let r = format!(
                        "{R},\"seed\":{seed},\"back\":{back},\"pad\":\"{}\"}}",
                        "é".repeat(seed * 40)
                    );
                    let mut out = filler(5 * chunk, line_len, seed);
                    out.push_str(&r);
                    out.push_str(trailing);
                    // `back` bytes of more lines after the result line.
                    if back > 0 {
                        if !out.ends_with('\n') {
                            out.push('\n');
                        }
                        out.push_str(&filler(back, 50, seed + back));
                    }
                    cases.push(out);
                }
            }
        }
        // No match at all, a match that is the whole output, an empty output.
        cases.push(filler(3 * chunk, 90, 9));
        cases.push(format!("{R}}}"));
        cases.push(String::new());
        cases.push(format!("{R},\"a\":1}}\n{}", filler(2 * chunk + 7, 64, 5)));
        for out in cases {
            let (found, _) = scan(&out, 64 << 20).await;
            let found = found.unwrap();
            assert!(
                found == last_r(&out),
                "len {}: {:?}",
                out.len(),
                found.map(|f| f.len())
            );
        }
    }

    #[tokio::test]
    async fn a_result_line_straddling_a_read_comes_back_whole() {
        let r = format!("{R},\"x\":\"{}\"}}", "é€".repeat(30));
        // Lines after the result, `want` bytes in all, so the result line starts 100 bytes
        // before the 64 KB mark counted from the end.
        let want = OUTPUT_CHUNK as usize + 100 - r.len() - 1;
        let line = "{\"type\":\"assistant\"}\n";
        let mut after = line.repeat(want / line.len() - 1);
        after.push_str(&"z".repeat(want - after.len() - 1));
        after.push('\n');
        let mut out = filler(4 * OUTPUT_CHUNK as usize, 77, 2);
        out.push_str(&r);
        out.push('\n');
        let start = out.len() - r.len() - 1;
        out.push_str(&after);
        assert_eq!(out.len() - start, OUTPUT_CHUNK as usize + 100);
        let (found, _) = scan(&out, 4 << 20).await;
        assert_eq!(found.unwrap(), Some(r));
    }

    #[tokio::test]
    async fn a_result_further_back_than_the_limit_is_not_looked_at() {
        let r = format!("{R}}}");
        let mut out = format!("{r}\n");
        out.push_str(&filler(5 << 20, 1000, 4));
        let (found, calls) = scan(&out, 4 << 20).await;
        assert_eq!(found.unwrap(), None);
        // About 4 MB of reads, not 5.
        assert!(
            calls <= (4 << 20) / OUTPUT_CHUNK as usize + 2,
            "{calls} reads"
        );
    }

    #[tokio::test]
    async fn a_reply_past_the_offset_asked_for_is_bad() {
        let t = FakeTransport::new();
        // Always the whole text from 0, whatever was asked.
        t.script(
            "job_output",
            vec![Ok(
                json!({"stdout": "abc\n", "stderr": "", "stdout_offset": 200_000, "more": false}),
            )],
        );
        let c = client(t);
        let e = c
            .job_last_line_matching("j", 100_000, 4 << 20, is_r)
            .await
            .unwrap_err();
        assert!(matches!(e, OshError::Bad(_)), "{e}");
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
