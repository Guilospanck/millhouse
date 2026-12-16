//! `millhouse mcp status|add|remove|headers` (and the helpers the other `mcp` commands share).
use crate::exec::{self, Captured};
use crate::setup::mcp_on;
use crate::tui::client::{DEFAULT_PORT, server_port, server_token};
use serde::Serialize;
use std::io;
use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Limit of the `claude` and `osh` probes inside `status` (they run at the same time, so
/// both fit in the 10 s the app allows for the whole command).
const PROBE_LIMIT: Duration = Duration::from_secs(8);
/// Limit of the server probe.
const SERVER_PROBE_LIMIT: Duration = Duration::from_secs(2);
const ERROR_CHARS: usize = 200;

/// One request over plain HTTP to the local server. The token goes in a header, never
/// in the command line. Returns the status code and the body. The whole call (connect,
/// write, read) is limited to `wait`, and the reply to `reply_max` bytes: whatever
/// listens on the port may be another program.
pub async fn api_request(
    port: u16,
    token: &str,
    method: &str,
    path: &str,
    body: Option<&serde_json::Value>,
    wait: Duration,
    reply_max: u64,
) -> io::Result<(u16, String)> {
    tokio::time::timeout(
        wait,
        api_request_unlimited(port, token, method, path, body, reply_max),
    )
    .await
    .map_err(|_| {
        io::Error::other(format!(
            "the server did not answer in {} seconds",
            wait.as_secs()
        ))
    })?
}

async fn api_request_unlimited(
    port: u16,
    token: &str,
    method: &str,
    path: &str,
    body: Option<&serde_json::Value>,
    reply_max: u64,
) -> io::Result<(u16, String)> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut request = format!(
        "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\
         Authorization: Bearer {token}\r\nConnection: close\r\n"
    );
    let body = body.map(serde_json::Value::to_string);
    match &body {
        Some(b) => request.push_str(&format!(
            "Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{b}",
            b.len()
        )),
        None => request.push_str("\r\n"),
    }
    let mut stream = tokio::net::TcpStream::connect((Ipv4Addr::LOCALHOST, port)).await?;
    stream.write_all(request.as_bytes()).await?;
    let mut reply = Vec::new();
    (&mut stream)
        .take(reply_max + 1)
        .read_to_end(&mut reply)
        .await?;
    if reply.len() as u64 > reply_max {
        return Err(io::Error::other("the server's reply is too large"));
    }
    let reply = String::from_utf8_lossy(&reply);
    let (head, body) = reply.split_once("\r\n\r\n").unwrap_or((&reply, ""));
    let code = head
        .split_whitespace()
        .nth(1)
        .and_then(|c| c.parse().ok())
        .ok_or_else(|| io::Error::other("the server sent no HTTP status"))?;
    Ok((code, body.to_string()))
}

/// Whether the server of `home` answers an authenticated `GET /api/computers` with 200
/// within 2 seconds. False when there is no token. Safe to call from async code (the
/// request runs on its own thread).
pub fn probe_server(home: &Path) -> bool {
    probe_server_within(home, SERVER_PROBE_LIMIT)
}

/// `probe_server` with its own limit.
pub fn probe_server_within(home: &Path, limit: Duration) -> bool {
    let (Ok(port), Ok(token)) = (server_port(home), server_token(home)) else {
        return false;
    };
    std::thread::spawn(move || {
        let Ok(rt) = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
        else {
            return false;
        };
        let reply = rt.block_on(api_request(
            port,
            &token,
            "GET",
            "/api/computers",
            None,
            limit,
            4 << 20,
        ));
        matches!(reply, Ok((200, _)))
    })
    .join()
    .unwrap_or(false)
}

/// The one line `claude` runs as `headersHelper`: `{"Authorization":"Bearer <token>"}`
/// (no newline). Only the characters `scripts/mcp-headers.sh` accepts are allowed, so
/// no JSON escaping is needed; any error names the token file, never the token.
pub fn headers(home: &Path) -> io::Result<String> {
    let token = plain_token(home)?;
    Ok(format!("{{\"Authorization\":\"Bearer {token}\"}}"))
}

/// The server's token, read once, holding only the characters [`headers`] allows (none
/// that needs quoting in JSON or a script). The error names the token file, never the token.
pub fn plain_token(home: &Path) -> io::Result<String> {
    let token = server_token(home)?;
    if !token
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || "._~+/=-".contains(c))
    {
        return Err(io::Error::other(format!(
            "{} does not hold a token",
            home.join("token").display()
        )));
    }
    Ok(token)
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ServerState {
    pub running: bool,
    pub port: u16,
    pub url: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ClaudeState {
    pub registered: bool,
    pub scope: Option<String>,
    pub points_here: bool,
    pub helper_ok: bool,
    /// Why the state is unknown (program missing, unexpected output); `null` otherwise.
    pub error: Option<String>,
}

impl ClaudeState {
    fn unregistered() -> Self {
        Self {
            registered: false,
            scope: None,
            points_here: false,
            helper_ok: false,
            error: None,
        }
    }
    fn failed(error: String) -> Self {
        Self {
            error: Some(error),
            ..Self::unregistered()
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct OshState {
    pub on: bool,
    pub listen: Option<String>,
    pub clients: Option<u64>,
    pub error: Option<String>,
}

impl OshState {
    fn failed(error: String) -> Self {
        Self {
            on: false,
            listen: None,
            clients: None,
            error: Some(error),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Status {
    pub server: ServerState,
    pub claude: ClaudeState,
    pub osh: OshState,
}

/// The first non-empty line, cut to 200 characters. Unknown output is never shown whole.
fn first_line(text: &str) -> Option<String> {
    text.lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .map(|l| l.chars().take(ERROR_CHARS).collect())
}

fn failure_text(program: &str, o: &Captured) -> String {
    first_line(&o.stdout)
        .or_else(|| first_line(&o.stderr))
        .unwrap_or_else(|| match o.code {
            Some(c) => format!("{program} exited with {c}"),
            None => format!("{program} was stopped"),
        })
}

/// Splits like a POSIX shell for the simple cases a helper command has: spaces, single
/// and double quotes, backslash.
fn shell_words(s: &str) -> Vec<String> {
    let (mut words, mut cur, mut open) = (Vec::new(), String::new(), false);
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        match c {
            '\'' => {
                open = true;
                for q in chars.by_ref() {
                    if q == '\'' {
                        break;
                    }
                    cur.push(q);
                }
            }
            '"' => {
                open = true;
                while let Some(q) = chars.next() {
                    match q {
                        '"' => break,
                        '\\' => cur.extend(chars.next()),
                        _ => cur.push(q),
                    }
                }
            }
            '\\' => {
                open = true;
                cur.extend(chars.next());
            }
            c if c.is_whitespace() => {
                if open {
                    words.push(std::mem::take(&mut cur));
                    open = false;
                }
            }
            c => {
                open = true;
                cur.push(c);
            }
        }
    }
    if open {
        words.push(cur);
    }
    words
}

/// The helper still works when the first absolute path in it exists (the program, or
/// the script handed to `bash`).
fn helper_exists(command: &str) -> bool {
    shell_words(command)
        .iter()
        .find(|w| w.starts_with('/'))
        .is_none_or(|p| Path::new(p).exists())
}

/// Reads the output of `claude mcp get millhouse`.
pub fn claude_state(output: &Captured, here_url: &str) -> ClaudeState {
    if output.timed_out {
        return ClaudeState::failed("claude did not answer in time".to_string());
    }
    if output.stdout.contains("No MCP server named")
        || output.stderr.contains("No MCP server named")
    {
        return ClaudeState::unregistered();
    }
    if output.code != Some(0) {
        return ClaudeState::failed(failure_text("claude", output));
    }
    let field = |name: &str| {
        output
            .stdout
            .lines()
            .find_map(|l| l.trim().strip_prefix(name))
            .map(|v| v.trim().to_string())
    };
    let Some(url) = field("URL:") else {
        return ClaudeState::failed(failure_text("claude", output));
    };
    ClaudeState {
        registered: true,
        scope: field("Scope:")
            .filter(|s| s.to_lowercase().starts_with("user"))
            .map(|_| "user".to_string()),
        points_here: url == here_url,
        helper_ok: field("Headers helper:").is_none_or(|h| helper_exists(&h)),
        error: None,
    }
}

/// Reads the output of `osh mcp status`.
pub fn osh_state(output: &Captured) -> OshState {
    if output.timed_out {
        return OshState::failed("osh did not answer in time".to_string());
    }
    if output.code != Some(0) {
        return OshState::failed(failure_text("osh", output));
    }
    match mcp_on(&output.stdout) {
        Some(m) => OshState {
            on: m.on,
            listen: m.listen,
            clients: m.clients,
            error: None,
        },
        None => OshState::failed("osh mcp status printed an unexpected answer".to_string()),
    }
}

/// Runs `program args` within `limit`; a program that cannot run is a short text.
fn run_text(program: &str, args: &[&str], limit: Duration) -> Result<Captured, String> {
    let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
    exec::run_limited(program, &args, limit).map_err(|e| {
        if e.kind() == io::ErrorKind::NotFound {
            format!("cannot run {program}: not found")
        } else {
            format!("cannot run {program}: {}", e.kind())
        }
    })
}

fn probe(program: &str, args: &[&str]) -> Result<Captured, String> {
    run_text(program, args, PROBE_LIMIT)
}

/// Limit of each `claude` call in `add` and `remove`. `add` makes up to three calls in a
/// row, and the terminal app stops a command after 20 s, so three of these fit in that.
const CLAUDE_LIMIT: Duration = Duration::from_secs(6);

/// `'<exe>' mcp headers --home '<home>'`: what claude runs as `headersHelper`. Each path
/// is single-quoted (a `'` inside becomes `'\''`), as claude runs it in a shell.
pub fn helper_command(exe: &Path, home: &Path) -> String {
    let q = |p: &Path| format!("'{}'", p.display().to_string().replace('\'', "'\\''"));
    format!("{} mcp headers --home {}", q(exe), q(home))
}

/// The path of this program to save in claude's registration: the first entry of `path`
/// with the program's name that leads to the same file (`/opt/homebrew/bin/millhouse`,
/// which Homebrew keeps across upgrades), else the real file. The real file under
/// Homebrew is in a folder per version (`.../Cellar/millhouse/0.1.0/bin`), which
/// `brew upgrade` deletes.
pub fn stable_exe(exe: &Path, path: Option<&std::ffi::OsStr>) -> PathBuf {
    let real = exe.canonicalize().unwrap_or_else(|_| exe.to_path_buf());
    let (Some(name), Some(path)) = (exe.file_name(), path) else {
        return real;
    };
    std::env::split_paths(path)
        .filter(|d| d.is_absolute())
        .map(|d| d.join(name))
        .find(|p| p.canonicalize().is_ok_and(|c| c == real))
        .unwrap_or(real)
}

/// Registers the server with claude at user scope. The token is not in the registration:
/// claude runs the helper on each connection. Earlier `user` and `local` registrations
/// are dropped first (not found is fine).
pub fn add(home: &Path, claude: &str) -> io::Result<String> {
    server_token(home).map_err(|_| {
        io::Error::other(format!(
            "no token at {}: start the server once (millhouse serve) to create it",
            home.join("token").display()
        ))
    })?;
    let port = server_port(home)?;
    let exe = stable_exe(
        &std::env::current_exe()?,
        std::env::var_os("PATH").as_deref(),
    );
    let json = serde_json::json!({
        "type": "http",
        "url": format!("http://127.0.0.1:{port}/mcp"),
        "headersHelper": helper_command(&exe, home),
    })
    .to_string();
    for scope in ["user", "local"] {
        run_text(
            claude,
            &["mcp", "remove", "--scope", scope, "millhouse"],
            CLAUDE_LIMIT,
        )
        .map_err(io::Error::other)?;
    }
    let o = run_text(
        claude,
        &["mcp", "add-json", "--scope", "user", "millhouse", &json],
        CLAUDE_LIMIT,
    )
    .map_err(io::Error::other)?;
    if o.timed_out || o.code != Some(0) {
        return Err(io::Error::other(if o.timed_out {
            "claude did not answer in time".to_string()
        } else {
            failure_text("claude", &o)
        }));
    }
    Ok(format!(
        "registered millhouse with claude (user scope), http://127.0.0.1:{port}/mcp"
    ))
}

/// Removes the user-scope registration. Not found is an error carrying claude's message.
pub fn remove(claude: &str) -> io::Result<String> {
    let o = run_text(
        claude,
        &["mcp", "remove", "--scope", "user", "millhouse"],
        CLAUDE_LIMIT,
    )
    .map_err(io::Error::other)?;
    if o.timed_out {
        return Err(io::Error::other("claude did not answer in time"));
    }
    if o.code != Some(0) {
        return Err(io::Error::other(failure_text("claude", &o)));
    }
    Ok("removed the millhouse registration from claude (user scope)".to_string())
}

/// The state of the server, of `claude` and of `osh` on this computer. The two programs
/// run at the same time, each limited to 8 seconds. Never fails.
pub fn status(home: &Path, claude: &str, osh: &str) -> Status {
    let port = server_port(home).unwrap_or(DEFAULT_PORT);
    let url = format!("http://127.0.0.1:{port}/mcp");
    let (claude_program, osh_program, here) = (claude.to_string(), osh.to_string(), url.clone());
    let claude_thread =
        std::thread::spawn(
            move || match probe(&claude_program, &["mcp", "get", "millhouse"]) {
                Ok(o) => claude_state(&o, &here),
                Err(e) => ClaudeState::failed(e),
            },
        );
    let osh_thread = std::thread::spawn(move || match probe(&osh_program, &["mcp", "status"]) {
        Ok(o) => osh_state(&o),
        Err(e) => OshState::failed(e),
    });
    let running = probe_server(home);
    Status {
        server: ServerState { running, port, url },
        claude: claude_thread
            .join()
            .unwrap_or_else(|_| ClaudeState::failed("the claude probe failed".to_string())),
        osh: osh_thread
            .join()
            .unwrap_or_else(|_| OshState::failed("the osh probe failed".to_string())),
    }
}

/// A few lines for a person (`mcp status` without `--json`).
pub fn render(s: &Status) -> String {
    let yn = |b: bool| if b { "yes" } else { "no" };
    let claude = match (&s.claude.error, s.claude.registered) {
        (Some(e), _) => format!("unknown ({e})"),
        (None, false) => "not registered".to_string(),
        (None, true) if !s.claude.points_here => "registered, points elsewhere".to_string(),
        (None, true) if !s.claude.helper_ok => "registered, headers helper is gone".to_string(),
        (None, true) => "registered".to_string(),
    };
    let osh = match (&s.osh.error, s.osh.on) {
        (Some(e), _) => format!("unknown ({e})"),
        (None, false) => "off".to_string(),
        (None, true) => format!(
            "on, listening on {}, {} clients",
            s.osh.listen.as_deref().unwrap_or("?"),
            s.osh.clients.unwrap_or(0)
        ),
    };
    format!(
        "server: running {} ({})\nclaude: {claude}\nosh: {osh}\n",
        yn(s.server.running),
        s.server.url
    )
}

/// What was appended to the log since `start_len`.
fn log_since(path: &Path, start_len: usize) -> String {
    let bytes = std::fs::read(path).unwrap_or_default();
    String::from_utf8_lossy(&bytes[start_len.min(bytes.len())..]).into_owned()
}

/// Why a server that exited did so: its last log line, skipping the warnings its
/// background tasks write (a `usage:` reader that cannot run `claude` may write after the
/// fatal error).
fn exit_reason(log: &str) -> String {
    const BACKGROUND: [&str; 3] = ["usage: ", "warning: ", "millhouse: runner: "];
    let lines = || log.lines().rev().filter(|l| !l.trim().is_empty());
    lines()
        .find(|l| !BACKGROUND.iter().any(|p| l.starts_with(p)))
        .or_else(|| lines().next())
        .unwrap_or("the server exited without a message")
        .to_string()
}

/// Try the `<home>/detach.lock` (0600) without waiting; `None` when another holds it.
fn lock_detach(home: &Path) -> io::Result<Option<std::fs::File>> {
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::OpenOptionsExt;
    let path = home.join("detach.lock");
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(&path)
        .map_err(|e| io::Error::new(e.kind(), format!("{}: {e}", path.display())))?;
    // SAFETY: `file` owns a valid descriptor for the whole call.
    if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
        return Ok(Some(file));
    }
    let e = io::Error::last_os_error();
    if e.kind() == io::ErrorKind::WouldBlock {
        Ok(None)
    } else {
        Err(io::Error::new(e.kind(), format!("{}: {e}", path.display())))
    }
}

/// How `serve --detach` ended.
#[derive(Debug, Clone, PartialEq)]
pub enum Detached {
    Started { pid: u32, port: u16 },
    AlreadyRunning { port: u16 },
    Failed(String),
}

impl Detached {
    pub fn to_json(&self) -> serde_json::Value {
        match self {
            Self::Started { pid, port } => {
                serde_json::json!({"started": true, "pid": pid, "port": port})
            }
            Self::AlreadyRunning { port } => {
                serde_json::json!({"started": false, "reason": "already running", "port": port})
            }
            Self::Failed(reason) => serde_json::json!({"started": false, "reason": reason}),
        }
    }
}

/// Start `current_exe() serve --detached` in a new session, output appended to
/// `<home>/serve.log` (0600), and wait up to `wait` for it to answer. The parent never
/// takes the serve lock: the child does, and a child that loses it says `already serving`
/// in the log, which becomes `AlreadyRunning`.
pub fn detach(home: &Path, tickets_dir: Option<&Path>, wait: Duration) -> io::Result<Detached> {
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    use std::os::unix::process::CommandExt;
    use std::process::{Command, Stdio};

    let port = server_port(home)?;
    let started = std::time::Instant::now();
    // Everything, including waiting for another `detach`, fits in `wait` plus 2 s.
    let total = started + wait + Duration::from_secs(2);
    let left = |t: std::time::Instant| t.saturating_duration_since(std::time::Instant::now());
    crate::config::ensure_home(home)?;
    // One `detach` at a time: a second caller waits here, then finds the server up.
    // `std` opens with close-on-exec, so the server child never inherits this lock.
    let _detach_lock = loop {
        match lock_detach(home) {
            Ok(Some(l)) => break l,
            Ok(None) if std::time::Instant::now() < total => {
                std::thread::sleep(Duration::from_millis(50));
            }
            Ok(None) => {
                return Ok(Detached::Failed(format!(
                    "another serve --detach did not finish in {} seconds; see {}",
                    (wait + Duration::from_secs(2)).as_secs(),
                    home.join("serve.log").display()
                )));
            }
            Err(e) => return Err(e),
        }
    };
    if probe_server_within(home, SERVER_PROBE_LIMIT.min(left(total))) {
        return Ok(Detached::AlreadyRunning { port });
    }
    let log_path = home.join("serve.log");
    let log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(&log_path)
        .map_err(|e| io::Error::new(e.kind(), format!("{}: {e}", log_path.display())))?;
    log.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    // Only what this run appends is read back; older runs' lines mean nothing here.
    let start_len = log.metadata()?.len() as usize;
    let mut cmd = Command::new(std::env::current_exe()?);
    cmd.arg("serve").arg("--detached");
    if let Some(dir) = tickets_dir {
        cmd.arg("--tickets-dir").arg(dir);
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::from(log.try_clone()?))
        .stderr(Stdio::from(log));
    // SAFETY: `setsid` is async-signal-safe and touches no memory of this process.
    unsafe {
        cmd.pre_exec(|| {
            if libc::setsid() == -1 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut child = cmd.spawn()?;
    let deadline = (std::time::Instant::now() + wait).min(total);
    loop {
        // A loser of the lock race exits within milliseconds; pausing first keeps its
        // exit from being mistaken for the winner's answer.
        std::thread::sleep(Duration::from_millis(100));
        if child.try_wait()?.is_some() {
            let text = log_since(&log_path, start_len);
            if text.contains("already serving") {
                return Ok(Detached::AlreadyRunning { port });
            }
            let last = exit_reason(&text);
            // A taken port is said with who holds it (never changes anything).
            let ports = crate::port_holder::RealPorts::new(home);
            return Ok(Detached::Failed(crate::port_holder::explain_failure(
                &ports, home, port, &last,
            )));
        }
        // Started only when the child is alive and has not said it lost the lock. A plain
        // `serve` that wins the lock between our probe and this child's start leaves a
        // window of a few milliseconds in which the child has not yet reported.
        if probe_server_within(home, SERVER_PROBE_LIMIT.min(left(deadline)))
            && child.try_wait()?.is_none()
            && !log_since(&log_path, start_len).contains("already serving")
        {
            return Ok(Detached::Started {
                pid: child.id(),
                port,
            });
        }
        if std::time::Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Ok(Detached::Failed(format!(
                "the server did not answer in {} seconds; see {}",
                wait.as_secs(),
                log_path.display()
            )));
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_exit_reason_skips_background_warnings_written_after_the_fatal_error() {
        let log = "millhouse: Address already in use (os error 48)\n\
                   usage: cannot run claude: No such file or directory (os error 2)\n\n";
        assert_eq!(
            super::exit_reason(log),
            "millhouse: Address already in use (os error 48)"
        );
        // only warnings: the last one is still said
        assert_eq!(super::exit_reason("usage: x\nwarning: y\n"), "warning: y");
        assert_eq!(
            super::exit_reason(""),
            "the server exited without a message"
        );
    }

    #[test]
    fn the_saved_path_is_the_path_entry_not_the_versioned_file() {
        // Homebrew's layout: bin/millhouse -> ../Cellar/millhouse/0.1.0/bin/millhouse.
        let d = tempfile::tempdir().unwrap();
        let root = d.path().canonicalize().unwrap();
        let cellar = root.join("Cellar/millhouse/0.1.0/bin");
        std::fs::create_dir_all(&cellar).unwrap();
        std::fs::write(cellar.join("millhouse"), "x").unwrap();
        let bin = root.join("bin");
        let other = root.join("other");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        // A different program with the same name earlier on PATH is skipped.
        std::fs::write(other.join("millhouse"), "y").unwrap();
        std::os::unix::fs::symlink(cellar.join("millhouse"), bin.join("millhouse")).unwrap();
        let path =
            std::env::join_paths(["relative", other.to_str().unwrap(), bin.to_str().unwrap()])
                .unwrap();
        let exe = cellar.join("millhouse");
        assert_eq!(super::stable_exe(&exe, Some(&path)), bin.join("millhouse"));
        // Not on PATH, or no PATH: the real file, as before.
        let only_other = std::env::join_paths([other.to_str().unwrap()]).unwrap();
        assert_eq!(super::stable_exe(&exe, Some(&only_other)), exe);
        assert_eq!(super::stable_exe(&bin.join("millhouse"), None), exe);
    }

    #[test]
    fn three_claude_calls_fit_in_the_apps_action_limit() {
        let app = crate::tui::mcp_panel::Limits::default().action;
        assert!(super::CLAUDE_LIMIT * 3 < app, "{:?}", super::CLAUDE_LIMIT);
    }

    use super::*;

    fn out(code: i32, stdout: &str) -> Captured {
        Captured {
            code: Some(code),
            stdout: stdout.to_string(),
            stderr: String::new(),
            timed_out: false,
        }
    }
    const HERE: &str = "http://127.0.0.1:7878/mcp";

    fn registered(url: &str, helper: &str) -> String {
        format!(
            "millhouse:\n  Scope: User config (available in all your projects)\n  Status: Connected\n  Type: http\n  URL: {url}\n  Headers helper: {helper}\n"
        )
    }

    #[test]
    fn claude_state_not_registered() {
        let s = claude_state(&out(1, "No MCP server named millhouse found\n"), HERE);
        assert!(!s.registered && !s.points_here && !s.helper_ok);
        assert_eq!(s.scope, None);
        assert_eq!(s.error, None);
    }

    #[test]
    fn claude_state_points_here_when_url_matches() {
        let s = claude_state(&out(0, &registered(HERE, "bash x")), HERE);
        assert!(s.registered && s.points_here);
        assert_eq!(s.scope.as_deref(), Some("user"));
        assert_eq!(s.error, None);
    }

    #[test]
    fn claude_state_other_url_is_registered_but_not_here() {
        let s = claude_state(
            &out(0, &registered("http://127.0.0.1:9999/mcp", "bash x")),
            HERE,
        );
        assert!(s.registered && !s.points_here);
    }

    #[test]
    fn claude_state_unknown_output_is_an_error_text() {
        let s = claude_state(&out(0, "something new\nsecond line\n"), HERE);
        assert!(!s.registered);
        assert_eq!(s.error.as_deref(), Some("something new"));
        let s = claude_state(&out(2, ""), HERE);
        assert!(s.error.is_some());
        let t = Captured {
            code: None,
            stdout: String::new(),
            stderr: String::new(),
            timed_out: true,
        };
        assert!(
            claude_state(&t, HERE)
                .error
                .unwrap()
                .contains("did not answer")
        );
    }

    #[test]
    fn claude_helper_ok_false_when_program_is_gone() {
        let o = registered(HERE, "'/nonexistent/millhouse' mcp headers --home '/h'");
        let s = claude_state(&out(0, &o), HERE);
        assert!(s.registered);
        assert!(!s.helper_ok);
    }

    #[test]
    fn claude_helper_ok_true_for_the_script_registration() {
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("mcp-headers.sh");
        std::fs::write(&script, "#!/bin/sh\n").unwrap();
        let helper = format!("bash '{}' '/h'", script.display());
        let s = claude_state(&out(0, &registered(HERE, &helper)), HERE);
        assert!(s.helper_ok);
    }

    #[test]
    fn osh_state_on_with_clients() {
        let s = osh_state(&out(
            0,
            "MCP server: on, listening on 127.0.0.1:17800, 0 clients\n",
        ));
        assert!(s.on);
        assert_eq!(s.listen.as_deref(), Some("127.0.0.1:17800"));
        assert_eq!(s.clients, Some(0));
        assert_eq!(s.error, None);
    }

    #[test]
    fn osh_state_off() {
        let s = osh_state(&out(0, "MCP server: off\n"));
        assert!(!s.on);
        assert_eq!(s.listen, None);
        assert_eq!(s.clients, None);
        assert_eq!(s.error, None);
    }

    #[test]
    fn osh_state_unexpected_output_is_an_error() {
        assert!(osh_state(&out(0, "hello\n")).error.is_some());
        assert!(osh_state(&out(1, "")).error.is_some());
    }

    #[test]
    fn helper_command_quotes_paths_with_spaces_and_quotes() {
        assert_eq!(
            helper_command(Path::new("/a b/it's/millhouse"), Path::new("/h")),
            "'/a b/it'\\''s/millhouse' mcp headers --home '/h'"
        );
    }

    #[test]
    fn headers_refuse_odd_characters() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("token"), "ab\"cd\n").unwrap();
        let e = headers(dir.path()).unwrap_err().to_string();
        assert!(!e.contains("ab\"cd"), "{e}");
    }
}
