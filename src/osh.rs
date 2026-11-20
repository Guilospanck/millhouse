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
use std::sync::{Arc, Mutex};
use std::time::Duration;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const CALL_TIMEOUT: Duration = Duration::from_secs(120);
/// `sandbox_apply` may build the image first (osh: "can take minutes"), then create the
/// sandbox and set up git, so it gets far longer than other calls.
const CREATE_TIMEOUT: Duration = Duration::from_secs(20 * 60);
const EXEC_WAIT_SECS: u64 = 30;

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

    pub async fn job_cancel(&self, job: &str) -> Result<(), OshError> {
        self.transport
            .call("job_cancel", json!({ "job": job }))
            .await
            .map(|_| ())
    }
}

/// Scripted transport for tests (also used by `tests/`).
#[doc(hidden)]
#[derive(Default)]
pub struct FakeTransport {
    scripts: Mutex<HashMap<String, Vec<Result<Value, OshError>>>>,
    calls: Mutex<Vec<(String, Value)>>,
    no_screenshots: std::sync::atomic::AtomicBool,
    no_question: std::sync::atomic::AtomicBool,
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

    /// Answer the runner's read of the question file (`cat /sandbox/question.json`) with
    /// "no such file" without recording it or using up a scripted reply, so tests that
    /// are not about questions keep their scripts and call counts.
    pub fn answer_no_question(&self, on: bool) {
        self.no_question
            .store(on, std::sync::atomic::Ordering::SeqCst);
    }

    pub fn calls(&self) -> Vec<(String, Value)> {
        self.calls.lock().unwrap().clone()
    }
}

impl OshTransport for FakeTransport {
    async fn call(&self, tool: &str, args: Value) -> Result<Value, OshError> {
        let argv = &args["argv"];
        if tool == "sandbox_exec"
            && argv.as_array().map(Vec::len) == Some(5)
            && argv[4] == "/sandbox/screenshots"
            && self
                .no_screenshots
                .load(std::sync::atomic::Ordering::SeqCst)
        {
            return Ok(json!({"exit_code": 0, "stdout": "", "stderr": ""}));
        }
        if tool == "sandbox_exec"
            && *argv == json!(["cat", crate::playbook::QUESTION_FILE])
            && self.no_question.load(std::sync::atomic::Ordering::SeqCst)
        {
            let e = format!(
                "cat: {}: No such file or directory",
                crate::playbook::QUESTION_FILE
            );
            return Ok(json!({"exit_code": 1, "stdout": "", "stderr": e}));
        }
        self.calls.lock().unwrap().push((tool.to_string(), args));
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
