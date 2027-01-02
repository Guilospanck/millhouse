//! `millhouse setup`: check every prerequisite and, where possible, do it.
//!
//! No secret is ever printed, logged or put on a command line: the osh bearer token goes
//! from osh's stdout straight into a 0600 file, and repo secrets are typed into osh's own
//! hidden prompt.

pub mod guided;
pub mod install;
pub mod osh_version;

use crate::config::{self, Config};
use crate::osh::{HttpTransport, OshClient, OshError};
use crate::programs::Places;
use crate::runner::{create_private_dir, shares_dir};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::future::Future;
use std::io::{self, Read, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime};

/// osh may compile its TUI on the first call, so non-interactive commands get a long limit.
const OSH_TIMEOUT: Duration = Duration::from_secs(300);

/// What a command printed on stdout and how it ended. Deliberately not `Debug`: stdout
/// may hold a token.
#[derive(Clone, Default)]
pub struct Output {
    pub code: i32,
    pub stdout: String,
    /// The last line the command printed on stderr, when the shell keeps it (the guided
    /// setup's does; [`RealShell`] passes stderr on to the terminal and leaves this empty).
    pub stderr: String,
}

/// `` `osh <what>` exited with N``, and osh's own last line on stderr when it was kept.
fn exited(what: &str, o: &Output) -> String {
    with_stderr(format!("`osh {what}` exited with {}", o.code), o)
}

/// `text`, and `: <osh's last line on stderr>` when there is one.
fn with_stderr(text: String, o: &Output) -> String {
    if o.stderr.is_empty() {
        text
    } else {
        format!("{text}: {}", o.stderr)
    }
}

pub trait Shell {
    /// Run `program args`. `interactive` inherits the terminal (for osh's hidden prompt)
    /// and leaves `stdout` empty; otherwise stdout is captured and stderr is passed on.
    fn run(&self, program: &Path, args: &[&str], interactive: bool) -> io::Result<Output>;
}

pub struct RealShell;

/// Whether this terminal is an ssh session from another computer.
pub fn over_ssh() -> bool {
    ["SSH_CONNECTION", "SSH_TTY"]
        .iter()
        .any(|v| std::env::var_os(v).is_some_and(|v| !v.is_empty()))
}

impl Shell for RealShell {
    fn run(&self, program: &Path, args: &[&str], interactive: bool) -> io::Result<Output> {
        let mut cmd = Command::new(program);
        cmd.args(args);
        if interactive {
            let status = cmd.status()?;
            return Ok(Output {
                code: status.code().unwrap_or(-1),
                ..Output::default()
            });
        }
        let mut child = cmd
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()?;
        let mut pipe = child.stdout.take().expect("piped stdout");
        let reader = std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = pipe.read_to_end(&mut buf);
            String::from_utf8_lossy(&buf).into_owned()
        });
        let deadline = Instant::now() + OSH_TIMEOUT;
        let status = loop {
            if let Some(st) = child.try_wait()? {
                break st;
            }
            if Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                let _ = reader.join();
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    format!(
                        "{} timed out after {}s",
                        program.display(),
                        OSH_TIMEOUT.as_secs()
                    ),
                ));
            }
            std::thread::sleep(Duration::from_millis(50));
        };
        Ok(Output {
            code: status.code().unwrap_or(-1),
            stdout: reader.join().unwrap_or_default(),
            stderr: String::new(),
        })
    }
}

/// Scripted shell for tests. Scripts are keyed by the arguments joined with spaces; the
/// replies are consumed in order and the last one repeats. `--version` unscripted answers
/// `osh 0.9.0`, the oldest osh millhouse works with.
#[doc(hidden)]
#[derive(Default)]
pub struct FakeShell {
    scripts: Mutex<HashMap<String, Vec<Output>>>,
    calls: Mutex<Vec<(String, bool)>>,
}

#[doc(hidden)]
impl FakeShell {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn script(&self, args: &str, replies: Vec<Output>) {
        self.scripts
            .lock()
            .unwrap()
            .insert(args.to_string(), replies);
    }

    /// `(joined args, interactive)` per call, in order.
    pub fn calls(&self) -> Vec<(String, bool)> {
        self.calls.lock().unwrap().clone()
    }
}

impl Shell for FakeShell {
    fn run(&self, _program: &Path, args: &[&str], interactive: bool) -> io::Result<Output> {
        let key = args.join(" ");
        self.calls.lock().unwrap().push((key.clone(), interactive));
        let mut scripts = self.scripts.lock().unwrap();
        let Some(q) = scripts.get_mut(&key) else {
            if key == "--version" {
                return Ok(Output {
                    stdout: format!("osh {}\n", osh_version::MIN_OSH),
                    ..Output::default()
                });
            }
            return Err(io::Error::other(format!("no script for {key}")));
        };
        Ok(if q.len() > 1 {
            q.remove(0)
        } else {
            q[0].clone()
        })
    }
}

/// How to install osh, for the owner who has none.
pub const INSTALL_OSH: &str = "install it with `brew update && brew install Guilospanck/tap/oh-my-openshell` or `curl -fsSL https://raw.githubusercontent.com/Guilospanck/oh-my-openshell/main/install.sh | sh`, then run `millhouse setup` again";

/// Why osh could not be run: a missing program says how to install osh.
fn could_not_run_osh(e: &io::Error) -> String {
    if e.kind() == io::ErrorKind::NotFound {
        format!("osh is not installed (no `osh` program found); {INSTALL_OSH}")
    } else {
        format!("could not run osh: {e}")
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CheckState {
    Ok,
    Fixed,
    NeedsYou,
    Failed(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Check {
    pub name: &'static str,
    pub state: CheckState,
    /// What the owner must do, when `state` is `NeedsYou`; a note, when `Ok`.
    pub fix: String,
}

impl Check {
    fn ok(name: &'static str) -> Self {
        Check {
            name,
            state: CheckState::Ok,
            fix: String::new(),
        }
    }
    fn fixed(name: &'static str) -> Self {
        Check {
            name,
            state: CheckState::Fixed,
            fix: String::new(),
        }
    }
    /// Nothing to do, but worth knowing: rendered as `ok (<note>)`.
    fn ok_note(name: &'static str, note: impl Into<String>) -> Self {
        Check {
            name,
            state: CheckState::Ok,
            fix: note.into(),
        }
    }
    fn needs_you(name: &'static str, fix: impl Into<String>) -> Self {
        Check {
            name,
            state: CheckState::NeedsYou,
            fix: fix.into(),
        }
    }
    fn failed(name: &'static str, why: impl Into<String>) -> Self {
        Check {
            name,
            state: CheckState::Failed(why.into()),
            fix: String::new(),
        }
    }
}

/// True when nothing needs the owner and nothing failed (the exit code is 0).
pub fn all_clear(checks: &[Check]) -> bool {
    checks
        .iter()
        .all(|c| matches!(c.state, CheckState::Ok | CheckState::Fixed))
}

/// One line per check: `name: ok`, `name: fixed`, `name: you: <fix>` or `name: failed: <why>`.
pub fn render(checks: &[Check]) -> String {
    let mut out = String::new();
    for c in checks {
        let what = match &c.state {
            CheckState::Ok if c.fix.is_empty() => "ok".to_string(),
            CheckState::Ok => format!("ok ({})", c.fix),
            CheckState::Fixed => "fixed".to_string(),
            CheckState::NeedsYou => format!("you: {}", c.fix),
            CheckState::Failed(why) => format!("failed: {why}"),
        };
        out.push_str(&format!("{}: {what}\n", c.name));
    }
    out
}

/// Where the provider check gets osh's `sandbox_options` JSON.
pub trait OptionsSource {
    fn sandbox_options(&self) -> impl Future<Output = Result<Value, OshError>>;
}

/// The real thing: osh's MCP endpoint, with the token read from the token file.
pub struct RealOptions {
    pub url: String,
    pub token_file: PathBuf,
}

impl OptionsSource for RealOptions {
    async fn sandbox_options(&self) -> Result<Value, OshError> {
        let token = config::read_osh_token(&self.token_file)
            .map_err(|e| OshError::Bad(format!("osh token file: {e}")))?;
        OshClient::new(HttpTransport::connect(&self.url, &token)?)
            .sandbox_options()
            .await
    }
}

#[doc(hidden)]
pub struct FakeOptions(pub Result<Value, OshError>);

impl OptionsSource for FakeOptions {
    async fn sandbox_options(&self) -> Result<Value, OshError> {
        self.0.clone()
    }
}

pub struct SetupOpts {
    /// `--yes`: no questions.
    pub yes: bool,
    /// Asks the owner y/N. Must answer `false` when there is nobody to ask.
    pub confirm: Box<dyn Fn(&str) -> bool>,
    /// Whether stdin is a terminal. osh's hidden prompt would otherwise read the token
    /// from piped input, so `osh mcp secret set` is only run when this is true.
    pub interactive: bool,
    /// Where setup learns how old the running osh MCP server is.
    pub probe: Box<dyn ServerProbe>,
    /// Where `osh` and `claude` are looked for.
    pub places: Places,
    /// Runs the osh and Claude Code installs, with the terminal.
    pub installer: Box<dyn install::Installer>,
}

/// The two times that tell whether osh's MCP server runs older code than the installed osh.
/// `None` means it could not be told.
pub trait ServerProbe {
    /// When the installed `osh` binary (symlinks followed) was last modified.
    fn binary_modified(&self, program: &Path) -> Option<SystemTime>;
    /// When the running `osh mcp serve` process started.
    fn server_started(&self) -> Option<SystemTime>;
}

/// Reads the file system and `ps`.
pub struct RealProbe;

impl ServerProbe for RealProbe {
    fn binary_modified(&self, program: &Path) -> Option<SystemTime> {
        fs::metadata(resolve_program(program, &Places::real())?)
            .ok()?
            .modified()
            .ok()
    }

    fn server_started(&self) -> Option<SystemTime> {
        let ps = |args: &[&str]| -> Option<String> {
            let o = Command::new("ps")
                .args(args)
                .stdin(Stdio::null())
                .stderr(Stdio::null())
                .output()
                .ok()?;
            o.status
                .success()
                .then(|| String::from_utf8_lossy(&o.stdout).into_owned())
        };
        // Only this user's processes: another user's server says nothing about ours.
        // SAFETY: `getuid` has no preconditions and cannot fail.
        let uid = unsafe { libc::getuid() }.to_string();
        let pid = serve_pid(&ps(&["-U", &uid, "-o", "pid=,command="])?)?;
        let secs = etime_secs(&ps(&["-o", "etime=", "-p", &pid.to_string()])?)?;
        SystemTime::now().checked_sub(Duration::from_secs(secs))
    }
}

#[doc(hidden)]
#[derive(Default)]
pub struct FakeProbe {
    pub binary: Option<SystemTime>,
    pub started: Option<SystemTime>,
}

impl ServerProbe for FakeProbe {
    fn binary_modified(&self, _: &Path) -> Option<SystemTime> {
        self.binary
    }
    fn server_started(&self) -> Option<SystemTime> {
        self.started
    }
}

/// The real file of the `osh` program: found in `places` (a path with a folder part is
/// only itself), with symlinks followed (`/opt/homebrew/bin/osh` points into the Cellar).
pub(crate) fn resolve_program(program: &Path, places: &Places) -> Option<PathBuf> {
    places.find(program).and_then(|p| fs::canonicalize(p).ok())
}

/// The pid of the process whose command is `<...>/osh mcp serve`, from `ps -o pid=,command=`.
/// More than one such process means the age cannot be told: `None`.
fn serve_pid(ps: &str) -> Option<u32> {
    let mut found = ps.lines().filter_map(|l| {
        let (pid, cmd) = l.trim().split_once(char::is_whitespace)?;
        let t: Vec<&str> = cmd.split_whitespace().collect();
        match t.as_slice() {
            [prog, "mcp", "serve"] if Path::new(prog).file_name()? == "osh" => pid.parse().ok(),
            _ => None,
        }
    });
    let pid = found.next()?;
    found.next().is_none().then_some(pid)
}

/// Seconds in `ps -o etime=` (`[[dd-]hh:]mm:ss`).
fn etime_secs(s: &str) -> Option<u64> {
    let s = s.trim();
    let (days, rest) = match s.split_once('-') {
        Some((d, r)) => (d.parse::<u64>().ok()?, r),
        None => (0, s),
    };
    let parts: Vec<u64> = rest
        .split(':')
        .map(|p| p.parse().ok())
        .collect::<Option<_>>()?;
    let (h, m, s) = match parts.as_slice() {
        [m, s] => (0, *m, *s),
        [h, m, s] => (*h, *m, *s),
        _ => return None,
    };
    if m >= 60 || s >= 60 || (days > 0 && h >= 24) {
        return None;
    }
    days.checked_mul(86400)?
        .checked_add(h.checked_mul(3600)?)?
        .checked_add(m * 60 + s)
}

impl SetupOpts {
    fn allowed(&self, question: &str) -> bool {
        self.yes || (self.confirm)(question)
    }
}

/// What `osh mcp status` says about its MCP server.
#[derive(Debug, PartialEq)]
pub(crate) struct McpLine {
    pub on: bool,
    /// The address after `listening on`, when there is one.
    pub listen: Option<String>,
    /// The number before `clients`, when there is one.
    pub clients: Option<u64>,
}

/// Reads the `MCP server: on, listening on <addr>, <n> clients` line.
pub(crate) fn mcp_on(stdout: &str) -> Option<McpLine> {
    let line = stdout
        .lines()
        .find_map(|l| l.trim().strip_prefix("MCP server:"))?
        .trim();
    let parts: Vec<&str> = line.split(',').map(str::trim).collect();
    Some(McpLine {
        on: line.starts_with("on"),
        listen: parts
            .iter()
            .find_map(|p| p.strip_prefix("listening on "))
            .map(|a| a.trim().to_string()),
        clients: parts.iter().find_map(|p| {
            p.strip_suffix(" clients")
                .or_else(|| p.strip_suffix(" client"))
                .and_then(|n| n.trim().parse().ok())
        }),
    })
}

fn server_state(cfg: &Config, shell: &dyn Shell) -> Result<bool, String> {
    let o = shell
        .run(&cfg.osh.program, &["mcp", "status"], false)
        .map_err(|e| could_not_run_osh(&e))?;
    if o.code != 0 {
        return Err(exited("mcp status", &o));
    }
    mcp_on(&o.stdout)
        .map(|m| m.on)
        .ok_or_else(|| "`osh mcp status` printed an unexpected answer".to_string())
}

/// What `osh doctor` reports missing or broken, one line each; `None` when it passes
/// (exit 0: OpenShell, a container runtime where one is needed and ssh are there).
fn osh_doctor(cfg: &Config, shell: &dyn Shell) -> Result<Option<String>, String> {
    let o = shell
        .run(&cfg.osh.program, &["doctor"], false)
        .map_err(|e| could_not_run_osh(&e))?;
    if o.code == 0 {
        return Ok(None);
    }
    let missing: Vec<&str> = o
        .stdout
        .lines()
        .filter(|l| l.starts_with("MISSING") || l.starts_with("BROKEN"))
        .map(str::trim)
        .collect();
    Ok(Some(if missing.is_empty() {
        exited("doctor", &o)
    } else {
        missing.join("; ")
    }))
}

/// osh is at least [`osh_version::MIN_OSH`] (`osh --version`). Older: upgraded the way the
/// guided setup does it, with the owner's yes (`--yes`, or a `y` from a terminal); without
/// one the exact command is said. An osh whose version cannot be read does not block: the
/// note says so.
fn check_osh_version(cfg: &Config, shell: &dyn Shell, opts: &SetupOpts) -> Option<Check> {
    use osh_version::{OshAge, osh_age, unknown_note};
    const N: &str = "osh_version";
    let found = opts
        .places
        .find(&cfg.osh.program)
        .unwrap_or_else(|| cfg.osh.program.clone());
    let version = match osh_age(&cfg.osh.program, shell) {
        OshAge::Current(_) => return None,
        OshAge::Unknown(why) => return Some(Check::ok_note(N, unknown_note(&why))),
        OshAge::Older(v) => v,
    };
    Some(upgrade_osh(cfg, shell, opts, &found, version))
}

/// The upgrade of an osh older than needed (`found` is where it is, `version` its version).
fn upgrade_osh(
    cfg: &Config,
    shell: &dyn Shell,
    opts: &SetupOpts,
    found: &Path,
    version: osh_version::OshVersion,
) -> Check {
    use osh_version::{OshAge, older_text, osh_age};
    const N: &str = "osh_version";
    let up = install::osh_upgrade_here(&opts.places, found);
    let caveat = up
        .caveat
        .as_deref()
        .map(|c| format!("; {c}"))
        .unwrap_or_default();
    let older = older_text(version);
    if !opts.allowed(&format!(
        "{older}. Upgrade it now (`{}`)?",
        up.command.shown
    )) {
        return Check::needs_you(
            N,
            format!(
                "{older}; upgrade it with `{}`{caveat}, then run `millhouse setup` again",
                up.command.shown
            ),
        );
    }
    eprintln!("upgrading osh: {}", up.command.shown);
    match opts.installer.run(&up.command) {
        Err(e) => return Check::failed(N, format!("could not run the osh upgrade: {e}")),
        Ok(Some(0)) => {}
        Ok(Some(code)) => return Check::failed(N, format!("the osh upgrade exited with {code}")),
        Ok(None) => return Check::failed(N, "the osh upgrade was ended by a signal"),
    }
    match osh_age(&opts.places.locate(&cfg.osh.program), shell) {
        OshAge::Older(v) => {
            Check::failed(N, format!("{} after the upgrade{caveat}", older_text(v)))
        }
        _ => Check::fixed(N),
    }
}

/// osh itself is set up (`osh doctor`); when not, offers to run `osh setup`, which asks
/// before each of its own steps. It installs software, so it needs a terminal: `--yes`
/// only skips millhouse's question, never osh's.
fn check_osh_setup(cfg: &Config, shell: &dyn Shell, opts: &SetupOpts) -> Check {
    const N: &str = "osh_setup";
    let missing = match osh_doctor(cfg, shell) {
        Err(e) => return Check::failed(N, e),
        Ok(None) => return Check::ok(N),
        Ok(Some(m)) => m,
    };
    let manual = format!("osh is not set up ({missing}); run: osh setup");
    if !opts.interactive
        || !opts.allowed(&format!(
            "osh is not set up yet ({missing}). Run `osh setup` now (it asks before each step)?"
        ))
    {
        return Check::needs_you(N, manual);
    }
    // Its exit code is not trusted: doctor below says whether osh is set up now.
    if let Err(e) = shell.run(&cfg.osh.program, &["setup"], true) {
        return Check::failed(N, could_not_run_osh(&e));
    }
    match osh_doctor(cfg, shell) {
        Ok(None) => Check::fixed(N),
        Ok(Some(m)) => {
            Check::needs_you(N, format!("osh is still not set up ({m}); run: osh setup"))
        }
        Err(e) => Check::failed(N, e),
    }
}

fn check_server(cfg: &Config, shell: &dyn Shell, opts: &SetupOpts) -> Check {
    const N: &str = "osh_server";
    match server_state(cfg, shell) {
        Err(e) => return Check::failed(N, e),
        Ok(true) => return Check::ok(N),
        Ok(false) => {}
    }
    if !opts.allowed("osh's MCP server is off. Install and start it (`osh mcp start`)?") {
        return Check::needs_you(N, "run: osh mcp start");
    }
    match shell.run(&cfg.osh.program, &["mcp", "start", "--yes"], false) {
        Err(e) => return Check::failed(N, could_not_run_osh(&e)),
        Ok(o) if o.code != 0 => {
            return Check::failed(N, exited("mcp start", &o));
        }
        Ok(_) => {}
    }
    match server_on_soon(cfg, shell) {
        Ok(true) => Check::fixed(N),
        Ok(false) => Check::failed(N, still_off()),
        Err(e) => Check::failed(N, e),
    }
}

/// How often, and how long apart, `osh mcp status` is asked after `osh mcp start`: the
/// service is up a moment before the server has written the state file `status` reads.
const START_TRIES: u32 = 30;
const PAUSE_MS: u64 = 500;
const START_PAUSE: std::time::Duration = if cfg!(test) {
    std::time::Duration::ZERO
} else {
    std::time::Duration::from_millis(PAUSE_MS)
};

/// Whether the server says it is on within `START_TRIES` asks.
fn server_on_soon(cfg: &Config, shell: &dyn Shell) -> Result<bool, String> {
    for i in 0..START_TRIES {
        if i > 0 {
            std::thread::sleep(START_PAUSE);
        }
        if server_state(cfg, shell)? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// The failure after the wait, with where the service's log is.
fn still_off() -> String {
    let secs = u64::from(START_TRIES - 1) * PAUSE_MS / 1000;
    let log = if cfg!(target_os = "linux") {
        "; its log: journalctl --user -u osh-mcp.service -n 30 --no-pager"
    } else {
        ""
    };
    format!("osh's MCP server is still off {secs} s after `osh mcp start`{log}")
}

/// The server is up; is it older than the installed osh? After a `brew upgrade` the old
/// process keeps the old code. Says nothing (`None`) when it is current or cannot be told.
fn check_server_age(cfg: &Config, shell: &dyn Shell, opts: &SetupOpts) -> Option<Check> {
    const N: &str = "osh_server_age";
    const OLDER: &str = "osh's MCP server runs an older osh than the one installed";
    let binary = opts.probe.binary_modified(&cfg.osh.program)?;
    let started = opts.probe.server_started()?;
    if started >= binary {
        return None;
    }
    let manual = format!("{OLDER}: run: osh mcp stop --yes, then osh mcp start --yes");
    if !opts.allowed(&format!(
        "{OLDER}. Restart it (`osh mcp stop`, `osh mcp start`)?"
    )) {
        return Some(Check::needs_you(N, manual));
    }
    for step in ["stop", "start"] {
        match shell.run(&cfg.osh.program, &["mcp", step, "--yes"], false) {
            Err(e) => return Some(Check::failed(N, could_not_run_osh(&e))),
            Ok(o) if o.code != 0 => {
                return Some(Check::failed(N, exited(&format!("mcp {step}"), &o)));
            }
            Ok(_) => {}
        }
    }
    Some(Check::fixed(N))
}

pub(crate) fn token_file_good(path: &Path) -> bool {
    fs::symlink_metadata(path)
        .map(|m| m.is_file() && m.len() > 0 && m.permissions().mode() & 0o777 == 0o600)
        .unwrap_or(false)
}

/// Write `text` to `path` with mode 0600 set at creation, via a temp file and a rename.
pub(crate) fn write_secret_file(path: &Path, text: &str) -> io::Result<()> {
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)?;
    }
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(format!(".tmp-{}", std::process::id()));
    let tmp = PathBuf::from(tmp);
    let _ = fs::remove_file(&tmp);
    let result = (|| {
        let mut f = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp)?;
        f.write_all(text.as_bytes())?;
        f.sync_all()?;
        fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

fn check_token(cfg: &Config, home: &Path, shell: &dyn Shell) -> Check {
    const N: &str = "osh_token";
    let path = home.join(&cfg.osh.token_file);
    let good = token_file_good(&path);
    let o = match shell.run(&cfg.osh.program, &["mcp", "token"], false) {
        Ok(o) => o,
        Err(e) => return Check::failed(N, could_not_run_osh(&e)),
    };
    let token = o.stdout.trim();
    if o.code != 0 || token.is_empty() {
        return Check::failed(
            N,
            with_stderr(
                format!("`osh mcp token` gave no token (exit {})", o.code),
                &o,
            ),
        );
    }
    // A rotated osh token must not leave a stale file behind.
    if good && fs::read_to_string(&path).is_ok_and(|t| t.trim() == token) {
        return Check::ok(N);
    }
    match write_secret_file(&path, &format!("{token}\n")) {
        Ok(()) => Check::fixed(N),
        Err(e) => Check::failed(N, format!("could not write {}: {e}", path.display())),
    }
}

fn secret_names(cfg: &Config, shell: &dyn Shell) -> Result<BTreeSet<String>, String> {
    match shell.run(&cfg.osh.program, &["mcp", "secret", "list"], false) {
        Ok(o) if o.code == 0 => Ok(o.stdout.lines().map(|l| l.trim().to_string()).collect()),
        Ok(o) => Err(exited("mcp secret list", &o)),
        Err(e) => Err(could_not_run_osh(&e)),
    }
}

/// The secret of every registered project whose repository is on github.com. Projects that
/// only tickets mention are not known to setup (it has no ticket store).
fn needed_secrets(cfg: &Config, home: &Path) -> BTreeSet<String> {
    crate::projects::list(
        &home.join(crate::projects::PROJECTS_DIR),
        &[],
        &cfg.contexts,
    )
    .iter()
    .filter_map(|p| p.repo_url.as_deref())
    .filter_map(crate::gh::github_slug)
    .map(|(_, repo)| crate::gh::repo_secret(&repo))
    .collect()
}

fn check_secrets(cfg: &Config, home: &Path, shell: &dyn Shell, opts: &SetupOpts) -> Check {
    const N: &str = "repo_secret";
    let needed = needed_secrets(cfg, home);
    let have = match secret_names(cfg, shell) {
        Ok(h) => h,
        Err(e) => return Check::failed(N, e),
    };
    let mut set_any = false;
    for name in needed.iter().filter(|n| !have.contains(*n)) {
        let manual = format!("run: osh mcp secret set {name}");
        if !opts.interactive {
            return Check::needs_you(N, manual);
        }
        match shell.run(&cfg.osh.program, &["mcp", "secret", "set", name], true) {
            Ok(o) if o.code == 0 => {}
            Ok(_) => return Check::needs_you(N, manual),
            Err(e) => return Check::failed(N, could_not_run_osh(&e)),
        }
        // An aborted prompt can still exit 0: trust the list, not the exit code.
        match secret_names(cfg, shell) {
            Ok(h) if h.contains(name) => set_any = true,
            Ok(_) => return Check::needs_you(N, manual),
            Err(e) => return Check::failed(N, e),
        }
    }
    if set_any {
        Check::fixed(N)
    } else {
        Check::ok(N)
    }
}

/// Wanted providers that osh cannot use yet: `(needs a credential, unknown to osh)`.
/// `sandbox_options` lists them as `providers_existing[].provider` and
/// `providers_to_name[]{provider, needs_credential}`; a provider is usable if it exists or
/// is a profile that needs no credential (osh creates those itself).
fn missing_providers(options: &Value, cfg: &Config) -> (Vec<String>, Vec<String>) {
    let names = |key: &str, only_free: bool| -> BTreeSet<String> {
        options[key]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|p| !only_free || p["needs_credential"] == false)
            .filter_map(|p| p["provider"].as_str().map(str::to_string))
            .collect()
    };
    let existing = names("providers_existing", false);
    let free = names("providers_to_name", true);
    let known = names("providers_to_name", false);
    let wanted: BTreeSet<&str> = cfg
        .contexts
        .values()
        .flat_map(|c| c.providers.iter().map(String::as_str))
        .collect();
    let (mut need, mut unknown) = (Vec::new(), Vec::new());
    for p in wanted {
        if existing.contains(p) || free.contains(p) {
            continue;
        }
        if known.contains(p) {
            need.push(p.to_string());
        } else {
            unknown.push(p.to_string());
        }
    }
    (need, unknown)
}

/// What the owner does about the providers; `claude` is the `claude` program to name.
fn provider_fix(need: &[String], unknown: &[String], claude: &str) -> String {
    let mut steps = Vec::new();
    for p in need {
        let get = if p == "claude-code" {
            format!("run `{claude} setup-token` in a terminal, then ")
        } else {
            String::new()
        };
        steps.push(format!("{get}run: osh mcp provider add {p}"));
    }
    for p in unknown {
        steps.push(format!(
            "osh has no provider or profile named {p}: fix `providers` in the millhouse config"
        ));
    }
    steps.join("; ")
}

async fn check_providers<O: OptionsSource>(
    cfg: &Config,
    shell: &dyn Shell,
    opts: &SetupOpts,
    options: &O,
    claude: &str,
) -> Check {
    const N: &str = "provider";
    let v = match options.sandbox_options().await {
        Ok(v) => v,
        Err(e) => return Check::failed(N, e.to_string()),
    };
    let (need, unknown) = missing_providers(&v, cfg);
    if need.is_empty() && unknown.is_empty() {
        return Check::ok(N);
    }
    if need.is_empty()
        || !opts.interactive
        || !opts.allowed(&format!(
            "Provider(s) {} need a credential. Add them now (osh asks for it, hidden)?",
            need.join(", ")
        ))
    {
        return Check::needs_you(N, provider_fix(&need, &unknown, claude));
    }
    for p in &need {
        if p == "claude-code" {
            eprintln!(
                "osh will ask for the claude-code credential: run `{claude} setup-token` in another terminal and paste the token it prints."
            );
        }
        match shell.run(&cfg.osh.program, &["mcp", "provider", "add", p], true) {
            Ok(o) if o.code == 0 => {}
            Ok(_) => return Check::needs_you(N, provider_fix(&need, &unknown, claude)),
            Err(e) => return Check::failed(N, could_not_run_osh(&e)),
        }
    }
    // An aborted prompt can still exit 0: trust osh's own list, not the exit code.
    match options.sandbox_options().await {
        Ok(v) => {
            let (need, unknown) = missing_providers(&v, cfg);
            if need.is_empty() && unknown.is_empty() {
                Check::fixed(N)
            } else {
                Check::needs_you(N, provider_fix(&need, &unknown, claude))
            }
        }
        Err(e) => Check::failed(N, e.to_string()),
    }
}

/// `image` as osh tags it: a name without a tag means `:latest`.
fn image_tag(image: &str) -> String {
    let name_part = image.rsplit('/').next().unwrap_or(image);
    if name_part.contains(':') {
        image.to_string()
    } else {
        format!("{image}:latest")
    }
}

/// The contexts' images osh does not list, and the listed ones not built yet, from
/// `sandbox_options`' `images[]{image, built}`: `(context, image)` pairs, then tags.
fn image_problems(options: &Value, cfg: &Config) -> (Vec<(String, String)>, Vec<String>) {
    let listed: BTreeMap<&str, bool> = options["images"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|i| Some((i["image"].as_str()?, i["built"] == true)))
        .collect();
    let (mut unknown, mut unbuilt) = (Vec::new(), BTreeSet::new());
    for (name, ctx) in &cfg.contexts {
        let tag = image_tag(&ctx.image);
        match listed.get(tag.as_str()) {
            None => unknown.push((name.clone(), ctx.image.clone())),
            Some(false) => {
                unbuilt.insert(tag);
            }
            Some(true) => {}
        }
    }
    (unknown, unbuilt.into_iter().collect())
}

/// Each context's image must be one of osh's images. One that is listed but not built is
/// fine: osh builds it when the first sandbox is made from it, which the runner waits for.
async fn check_images<O: OptionsSource>(cfg: &Config, options: &O) -> Check {
    const N: &str = "image";
    let v = match options.sandbox_options().await {
        Ok(v) => v,
        Err(e) => return Check::failed(N, e.to_string()),
    };
    let (unknown, unbuilt) = image_problems(&v, cfg);
    if !unknown.is_empty() {
        let steps: Vec<String> = unknown
            .iter()
            .map(|(ctx, image)| {
                format!(
                    "osh has no image {image}: set `image` in [contexts.{ctx}] to one that `osh` lists (the dashboard's Images tab), or have an agent build it with osh's image_build"
                )
            })
            .collect();
        return Check::needs_you(N, steps.join("; "));
    }
    if unbuilt.is_empty() {
        Check::ok(N)
    } else {
        Check::ok_note(
            N,
            format!(
                "{} not built yet; osh builds it on the first run, which then takes several minutes",
                unbuilt.join(", ")
            ),
        )
    }
}

/// Let osh share the runner's shares folder ([`shares_dir`]), where it puts each sandbox's attachments. The
/// folder is made first (mode 0700) so osh finds it.
fn check_shares(cfg: &Config, home: &Path, shell: &dyn Shell, opts: &SetupOpts) -> Check {
    const N: &str = "shares";
    let dir = shares_dir(home).display().to_string();
    if dir.contains(':') {
        // osh reads mcp.share_roots as a PATH-style list, so ':' would split the folder.
        return Check::needs_you(
            N,
            format!(
                "the shares folder {dir} has a ':' in its path, which osh cannot hold in mcp.share_roots; move the millhouse home"
            ),
        );
    }
    let manual = format!(
        "run: osh config set mcp.allow_share true && osh config set mcp.share_roots <your current roots>:{dir}"
    );
    if !opts.allowed("Let osh share the shares folder with sandboxes (osh config set mcp.allow_share, mcp.share_roots)?") {
        return Check::needs_you(N, manual);
    }
    if let Err(e) = create_private_dir(Path::new(&dir)) {
        return Check::failed(N, format!("could not create {dir}: {e}"));
    }
    let current = match shell.run(
        &cfg.osh.program,
        &["config", "get", "mcp.share_roots"],
        false,
    ) {
        Ok(o) if o.code == 0 => o.stdout,
        Ok(o) => return Check::needs_you(N, with_stderr(manual, &o)),
        Err(e) => return Check::failed(N, could_not_run_osh(&e)),
    };
    let mut roots: Vec<&str> = current
        .trim()
        .split(':')
        .filter(|r| !r.is_empty())
        .collect();
    let mut steps: Vec<Vec<String>> = vec![
        ["config", "set", "mcp.allow_share", "true"]
            .map(String::from)
            .to_vec(),
    ];
    if !roots.contains(&dir.as_str()) {
        roots.push(&dir);
        steps.push(vec![
            "config".into(),
            "set".into(),
            "mcp.share_roots".into(),
            roots.join(":"),
        ]);
    }
    for step in &steps {
        let args: Vec<&str> = step.iter().map(String::as_str).collect();
        match shell.run(&cfg.osh.program, &args, false) {
            Ok(o) if o.code == 0 => {}
            Ok(o) => return Check::needs_you(N, with_stderr(manual, &o)),
            Err(e) => return Check::failed(N, could_not_run_osh(&e)),
        }
    }
    Check::fixed(N)
}

/// Install `what` (`name` is what the owner reads) with the owner's yes (`--yes`, or a
/// `y` from a terminal); `found` says whether it is there afterwards. Without a yes it says
/// the exact command.
fn install(
    n: &'static str,
    name: &str,
    what: &install::PaneCommand,
    found: impl Fn() -> bool,
    opts: &SetupOpts,
) -> Check {
    if !opts.allowed(&format!(
        "{name} is not installed. Install it now (`{}`)?",
        what.shown
    )) {
        return Check::needs_you(
            n,
            format!(
                "{name} is not installed; install it with `{}`, then run `millhouse setup` again",
                what.shown
            ),
        );
    }
    eprintln!("installing {name}: {}", what.shown);
    match opts.installer.run(what) {
        Err(e) => Check::failed(n, format!("could not run the {name} install: {e}")),
        Ok(_) if found() => Check::fixed(n),
        Ok(Some(0)) => Check::failed(
            n,
            format!("the {name} install ended, but it is not found on PATH or in ~/.local/bin"),
        ),
        Ok(Some(code)) => Check::failed(n, format!("the {name} install exited with {code}")),
        Ok(None) => Check::failed(n, format!("the {name} install was ended by a signal")),
    }
}

/// osh is there (PATH, `~/.local/bin`, Homebrew's `bin`); `None` when it is. Missing, it
/// is installed as the guided setup does it: with Homebrew when `brew` is on PATH, else
/// with osh's script, which then leaves `osh setup` to the check after this one.
fn check_osh_install(cfg: &Config, opts: &SetupOpts) -> Option<Check> {
    let found = || opts.places.find(&cfg.osh.program).is_some();
    if found() {
        return None;
    }
    let what = install::osh_install_here(&opts.places);
    Some(install("osh_install", "osh", &what, found, opts))
}

/// Claude Code (`claude`, which makes the agents' token with `claude setup-token`) is
/// there; missing, it is installed with its own script. Gives the `claude` to name.
fn check_claude_code(opts: &SetupOpts) -> (Check, String) {
    const N: &str = "claude_code";
    let claude = Path::new("claude");
    let found = || opts.places.find(claude).is_some();
    let c = if found() {
        Check::ok(N)
    } else {
        install(N, "Claude Code", &install::claude_install(), found, opts)
    };
    (c, opts.places.locate(claude).display().to_string())
}

/// Run every check in order and stop at the first `Failed`. A server that is off and not
/// allowed to start does not stop the checks that work without it (token, secrets), so the
/// owner sees everything to fix in one run; only `provider` (needs MCP) is skipped.
pub async fn run_setup<O: OptionsSource>(
    cfg: &Config,
    home: &Path,
    shell: &dyn Shell,
    opts: &SetupOpts,
    options: &O,
) -> Vec<Check> {
    let failed = |c: &Check| matches!(c.state, CheckState::Failed(_));
    let mut out = Vec::new();
    // Everything below runs osh: without osh each of it would fail too.
    if let Some(c) = check_osh_install(cfg, opts) {
        let stop = c.state != CheckState::Fixed;
        out.push(c);
        if stop {
            return out;
        }
    }
    // The osh just installed may be in ~/.local/bin, off PATH.
    let mut found = cfg.clone();
    found.osh.program = opts.places.locate(&cfg.osh.program);
    let cfg = &found;
    if let Some(c) = check_osh_version(cfg, shell, opts) {
        let stop = !matches!(c.state, CheckState::Ok | CheckState::Fixed);
        out.push(c);
        if stop {
            return out;
        }
    }
    // An upgrade may have put osh somewhere else too.
    let mut found = cfg.clone();
    found.osh.program = opts.places.locate(&cfg.osh.program);
    let cfg = &found;
    let c = check_osh_setup(cfg, shell, opts);
    let stop = !matches!(c.state, CheckState::Ok | CheckState::Fixed);
    out.push(c);
    if stop {
        return out;
    }
    let server = check_server(cfg, shell, opts);
    let server_up = server.state != CheckState::NeedsYou;
    let stop = failed(&server);
    let up = server.state != CheckState::NeedsYou && !stop;
    let was_ok = server.state == CheckState::Ok;
    out.push(server);
    if stop {
        return out;
    }
    // a server just started runs the installed code: only one that was already on can be old
    if up
        && was_ok
        && let Some(c) = check_server_age(cfg, shell, opts)
    {
        let stop = failed(&c);
        out.push(c);
        if stop {
            return out;
        }
    }
    let c = check_token(cfg, home, shell);
    let stop = failed(&c);
    out.push(c);
    if stop {
        return out;
    }
    let c = check_secrets(cfg, home, shell, opts);
    let stop = failed(&c);
    out.push(c);
    if stop {
        return out;
    }
    // Before the providers: their fix names `claude setup-token`.
    let (c, claude) = check_claude_code(opts);
    out.push(c);
    let c = if server_up {
        check_providers(cfg, shell, opts, options, &claude).await
    } else {
        Check::needs_you("provider", "start the server first")
    };
    let stop = failed(&c);
    out.push(c);
    if stop {
        return out;
    }
    let c = if server_up {
        check_images(cfg, options).await
    } else {
        Check::needs_you("image", "start the server first")
    };
    let stop = failed(&c);
    out.push(c);
    if stop {
        return out;
    }
    out.push(check_shares(cfg, home, shell, opts));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::os::unix::fs::PermissionsExt;
    use std::rc::Rc;

    #[test]
    fn a_missing_osh_says_how_to_install_it() {
        let missing = io::Error::new(io::ErrorKind::NotFound, "No such file or directory");
        let m = could_not_run_osh(&missing);
        assert!(m.starts_with("osh is not installed"), "{m}");
        assert!(
            m.contains("brew install Guilospanck/tap/oh-my-openshell"),
            "{m}"
        );
        assert!(m.contains("oh-my-openshell/main/install.sh | sh"), "{m}");
        let other = io::Error::new(io::ErrorKind::PermissionDenied, "Permission denied");
        assert_eq!(
            could_not_run_osh(&other),
            "could not run osh: Permission denied"
        );
    }

    const TOKEN: &str = "s3cr3t-osh-token-value";

    fn add_project(home: &Path, name: &str, repo_url: &str) {
        let dir = home.join(crate::projects::PROJECTS_DIR);
        let f = crate::projects::ProjectFile {
            context: crate::ticket::Context::Personal,
            repo_url: Some(repo_url.into()),
            description: None,
            created_at: time::OffsetDateTime::UNIX_EPOCH,
            image: None,
            ignored: vec![],
            toolchains: vec![],
        };
        crate::projects::write_project(&dir, name, &f).unwrap();
    }
    /// A config in `home` with one registered project, `millhouse`.
    fn cfg(home: &Path) -> Config {
        add_project(
            home,
            "millhouse",
            "https://github.com/Guilospanck/millhouse.git",
        );
        let mut c = Config::load_or_init(home, Some(home.join("tickets"))).unwrap();
        c.osh.token_file = home.join("osh-token");
        c.osh.program = "osh".into();
        c
    }
    fn on() -> Output {
        Output {
            code: 0,
            stdout: "MCP server: on, listening on 127.0.0.1:17800, 0 clients\n".into(),
            ..Default::default()
        }
    }
    fn off() -> Output {
        Output {
            code: 0,
            stdout: "MCP server: off\n".into(),
            ..Default::default()
        }
    }
    fn out(s: &str) -> Output {
        Output {
            code: 0,
            stdout: s.into(),
            ..Default::default()
        }
    }
    fn good_options() -> FakeOptions {
        FakeOptions(Ok(json!({
            "providers_to_name": [{"provider": "claude-code", "needs_credential": true}],
            "providers_existing": [{"provider": "claude-code", "type": "claude"}],
            "images": [{"image": "claude-code:latest", "built": true}],
        })))
    }

    fn options_with_images(images: Value) -> FakeOptions {
        let mut v = good_options().0.unwrap();
        v["images"] = images;
        FakeOptions(Ok(v))
    }

    #[tokio::test]
    async fn image_built_is_ok() {
        let d = tempfile::tempdir().unwrap();
        let c = cfg(d.path());
        write_token(&c, 0o600);
        let cs = run_setup(
            &c,
            d.path(),
            &healthy_in(d.path()),
            &opts(false, true),
            &good_options(),
        )
        .await;
        assert_eq!(state(&cs, "image"), &CheckState::Ok);
        assert!(render(&cs).contains("image: ok\n"), "{}", render(&cs));
        assert!(all_clear(&cs));
    }

    /// What `osh doctor` prints and exits with on a machine without OpenShell.
    fn doctor_missing() -> Output {
        Output {
            code: 1,
            stdout: "MISSING  openshell  (osh setup installs it)\nok       ssh\n".into(),
            ..Default::default()
        }
    }

    #[tokio::test]
    async fn osh_not_set_up_without_a_terminal_says_so_and_stops() {
        let d = tempfile::tempdir().unwrap();
        let c = cfg(d.path());
        let sh = healthy_in(d.path());
        sh.script("doctor", vec![doctor_missing()]);
        let mut o = opts(true, true);
        o.interactive = false;
        let cs = run_setup(&c, d.path(), &sh, &o, &good_options()).await;
        assert_eq!(cs.len(), 1, "{}", render(&cs));
        assert_eq!(
            render(&cs),
            "osh_setup: you: osh is not set up (MISSING  openshell  (osh setup installs it)); run: osh setup\n"
        );
        assert!(!sh.calls().iter().any(|(a, _)| a == "setup"));
    }

    #[tokio::test]
    async fn osh_not_set_up_and_declined_runs_nothing() {
        let d = tempfile::tempdir().unwrap();
        let c = cfg(d.path());
        let sh = healthy_in(d.path());
        sh.script("doctor", vec![doctor_missing()]);
        let cs = run_setup(&c, d.path(), &sh, &opts(false, false), &good_options()).await;
        assert_eq!(state(&cs, "osh_setup"), &CheckState::NeedsYou);
        assert_eq!(cs.len(), 1);
        assert!(!sh.calls().iter().any(|(a, _)| a == "setup"));
    }

    #[tokio::test]
    async fn osh_not_set_up_runs_osh_setup_with_the_terminal_then_goes_on() {
        let d = tempfile::tempdir().unwrap();
        let c = cfg(d.path());
        write_token(&c, 0o600);
        let sh = healthy_in(d.path());
        sh.script(
            "doctor",
            vec![doctor_missing(), out("ok       openshell\n")],
        );
        sh.script("setup", vec![out("")]);
        let cs = run_setup(&c, d.path(), &sh, &opts(false, true), &good_options()).await;
        assert_eq!(state(&cs, "osh_setup"), &CheckState::Fixed);
        // osh's own questions need the terminal: interactive, never --yes.
        assert!(
            sh.calls().contains(&("setup".to_string(), true)),
            "{:?}",
            sh.calls()
        );
        assert!(cs.len() > 1, "the other checks ran: {}", render(&cs));
    }

    #[tokio::test]
    async fn osh_still_not_set_up_after_osh_setup_needs_you() {
        let d = tempfile::tempdir().unwrap();
        let c = cfg(d.path());
        let sh = healthy_in(d.path());
        sh.script("doctor", vec![doctor_missing()]);
        sh.script(
            "setup",
            vec![Output {
                code: 1,
                stdout: String::new(),
                ..Default::default()
            }],
        );
        let cs = run_setup(&c, d.path(), &sh, &opts(false, true), &good_options()).await;
        assert_eq!(
            render(&cs),
            "osh_setup: you: osh is still not set up (MISSING  openshell  (osh setup installs it)); run: osh setup\n"
        );
    }

    #[tokio::test]
    async fn image_not_built_is_ok_with_a_note() {
        let d = tempfile::tempdir().unwrap();
        let c = cfg(d.path());
        write_token(&c, 0o600);
        let o = options_with_images(json!([{"image": "claude-code:latest", "built": false}]));
        let cs = run_setup(&c, d.path(), &healthy_in(d.path()), &opts(false, true), &o).await;
        assert_eq!(state(&cs, "image"), &CheckState::Ok);
        assert!(
            render(&cs).contains(
                "image: ok (claude-code:latest not built yet; osh builds it on the first run"
            ),
            "{}",
            render(&cs)
        );
        assert!(all_clear(&cs));
    }

    #[tokio::test]
    async fn image_osh_does_not_list_needs_you_and_names_the_context() {
        let d = tempfile::tempdir().unwrap();
        let mut c = cfg(d.path());
        for ctx in c.contexts.values_mut() {
            ctx.image = "my-own".into();
        }
        write_token(&c, 0o600);
        let cs = run_setup(
            &c,
            d.path(),
            &healthy_in(d.path()),
            &opts(false, true),
            &good_options(),
        )
        .await;
        assert_eq!(state(&cs, "image"), &CheckState::NeedsYou);
        let text = render(&cs);
        assert!(text.contains("osh has no image my-own"), "{text}");
        assert!(text.contains("[contexts.personal]"), "{text}");
        assert!(!all_clear(&cs));
    }

    #[test]
    fn image_tag_adds_latest_only_when_untagged() {
        assert_eq!(image_tag("claude-code"), "claude-code:latest");
        assert_eq!(image_tag("claude-code:v2"), "claude-code:v2");
        assert_eq!(image_tag("localhost:5000/img"), "localhost:5000/img:latest");
    }
    /// A folder with stand-in `osh` and `claude` programs, for the tests' PATH.
    fn programs_dir() -> &'static Path {
        static DIR: std::sync::OnceLock<tempfile::TempDir> = std::sync::OnceLock::new();
        DIR.get_or_init(|| {
            let d = tempfile::tempdir().unwrap();
            for name in ["osh", "claude"] {
                let p = d.path().join(name);
                std::fs::write(&p, "#!/bin/sh\n").unwrap();
                std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
            }
            d
        })
        .path()
    }
    fn opts(yes: bool, answer: bool) -> SetupOpts {
        SetupOpts {
            yes,
            confirm: Box::new(move |_| answer),
            interactive: true,
            probe: Box::new(FakeProbe::default()),
            places: Places {
                path: Some(programs_dir().as_os_str().to_owned()),
                fallbacks: vec![],
            },
            installer: Box::new(install::NoInstaller),
        }
    }
    fn with_probe(mut o: SetupOpts, binary: Option<u64>, started: Option<u64>) -> SetupOpts {
        let at = |s: u64| SystemTime::UNIX_EPOCH + Duration::from_secs(s);
        o.probe = Box::new(FakeProbe {
            binary: binary.map(at),
            started: started.map(at),
        });
        o
    }
    /// A shell where everything is already fine.
    fn healthy() -> FakeShell {
        let s = FakeShell::new();
        s.script("doctor", vec![out("ok       openshell\n")]);
        s.script("mcp status", vec![on()]);
        s.script("mcp token", vec![out(&format!("{TOKEN}\n"))]);
        s.script("mcp secret list", vec![out("MILLHOUSE_GITHUB_TOKEN\n")]);
        s
    }
    /// `healthy`, and osh already shares `<home>/shares`.
    fn healthy_in(home: &Path) -> FakeShell {
        let s = healthy();
        let dir = home.join("shares").display().to_string();
        s.script("config get mcp.share_roots", vec![out(&format!("{dir}\n"))]);
        s.script("config set mcp.allow_share true", vec![out("")]);
        s
    }
    fn write_token(c: &Config, mode: u32) {
        std::fs::write(&c.osh.token_file, format!("{TOKEN}\n")).unwrap();
        std::fs::set_permissions(&c.osh.token_file, std::fs::Permissions::from_mode(mode)).unwrap();
    }
    fn state<'a>(cs: &'a [Check], name: &str) -> &'a CheckState {
        &cs.iter()
            .find(|c| c.name == name)
            .unwrap_or_else(|| panic!("no check {name}"))
            .state
    }

    const STALE: &str = "osh's MCP server runs an older osh than the one installed";

    #[tokio::test]
    async fn a_server_older_than_the_installed_osh_is_offered_a_restart() {
        let d = tempfile::tempdir().unwrap();
        let c = cfg(d.path());
        let sh = healthy();
        sh.script("mcp stop --yes", vec![out("")]);
        sh.script("mcp start --yes", vec![out("")]);
        let asked = std::sync::Arc::new(Mutex::new(Vec::<String>::new()));
        let log = asked.clone();
        let mut o = with_probe(opts(false, true), Some(2000), Some(1000));
        o.confirm = Box::new(move |q| {
            log.lock().unwrap().push(q.to_string());
            true
        });
        let cs = run_setup(&c, d.path(), &sh, &o, &good_options()).await;
        assert!(asked.lock().unwrap()[0].contains(STALE), "{:?}", asked);
        assert_eq!(state(&cs, "osh_server_age"), &CheckState::Fixed);
        let calls: Vec<String> = sh.calls().into_iter().map(|(a, _)| a).collect();
        let at = |a: &str| calls.iter().position(|c| c == a).unwrap();
        assert!(at("mcp stop --yes") < at("mcp start --yes"), "{calls:?}");
    }

    #[tokio::test]
    async fn a_stale_server_is_restarted_with_yes_without_asking() {
        let d = tempfile::tempdir().unwrap();
        let c = cfg(d.path());
        let sh = healthy();
        sh.script("mcp stop --yes", vec![out("")]);
        sh.script("mcp start --yes", vec![out("")]);
        let o = with_probe(opts(true, false), Some(2000), Some(1000));
        let cs = run_setup(&c, d.path(), &sh, &o, &good_options()).await;
        assert_eq!(state(&cs, "osh_server_age"), &CheckState::Fixed);
    }

    #[tokio::test]
    async fn a_stale_server_is_left_alone_without_consent() {
        let d = tempfile::tempdir().unwrap();
        let c = cfg(d.path());
        let sh = healthy();
        let o = with_probe(opts(false, false), Some(2000), Some(1000));
        let cs = run_setup(&c, d.path(), &sh, &o, &good_options()).await;
        assert_eq!(state(&cs, "osh_server_age"), &CheckState::NeedsYou);
        let line = render(&cs);
        assert!(
            line.contains(STALE) && line.contains("osh mcp stop --yes"),
            "{line}"
        );
        assert!(!sh.calls().iter().any(|(a, _)| a.starts_with("mcp stop")));
        assert!(!all_clear(&cs));
    }

    #[tokio::test]
    async fn a_fresh_or_unknown_server_age_says_nothing() {
        for (binary, started) in [
            (Some(1000), Some(2000)),
            (Some(1000), Some(1000)),
            (None, Some(1000)),
            (Some(1000), None),
            (None, None),
        ] {
            let d = tempfile::tempdir().unwrap();
            let c = cfg(d.path());
            let sh = healthy();
            let o = with_probe(opts(true, true), binary, started);
            let cs = run_setup(&c, d.path(), &sh, &o, &good_options()).await;
            assert!(
                cs.iter().all(|x| x.name != "osh_server_age"),
                "{binary:?} {started:?}"
            );
            assert!(!sh.calls().iter().any(|(a, _)| a.starts_with("mcp stop")));
        }
    }

    #[test]
    fn the_server_process_is_found_by_its_command() {
        let ps = "  101 /usr/bin/foo osh mcp serve\n73183 /opt/homebrew/bin/osh mcp serve\n  9 vim osh mcp serve.txt\n";
        assert_eq!(serve_pid(ps), Some(73183));
        assert_eq!(serve_pid("1 /bin/zsh\n"), None);
        // Two servers: which one is "the" server cannot be told.
        let two = "7 /opt/homebrew/bin/osh mcp serve\n8 /usr/local/bin/osh mcp serve\n";
        assert_eq!(serve_pid(two), None);
    }

    #[test]
    fn ps_elapsed_time_is_read_in_seconds() {
        assert_eq!(etime_secs("05"), None);
        assert_eq!(etime_secs("01:05"), Some(65));
        assert_eq!(etime_secs("02:01:05"), Some(7265));
        assert_eq!(etime_secs("5-02:01:05"), Some(5 * 86400 + 7265));
        assert_eq!(etime_secs("x"), None);
        // Out of range fields and huge values: no answer, never a panic.
        assert_eq!(etime_secs("01:75"), None);
        assert_eq!(etime_secs("1-25:00:00"), None);
        assert_eq!(etime_secs("99999999999999999-00:00:00"), None);
        assert_eq!(etime_secs("99999999999999999:00:00"), None);
    }

    #[test]
    fn the_osh_program_is_looked_up_on_the_path_and_symlinks_are_followed() {
        let d = tempfile::tempdir().unwrap();
        let real = d.path().join("cellar").join("osh");
        std::fs::create_dir_all(real.parent().unwrap()).unwrap();
        std::fs::write(&real, "x").unwrap();
        let bin = d.path().join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        std::os::unix::fs::symlink(&real, bin.join("osh")).unwrap();
        let on = |path: &Path| Places {
            path: Some(path.as_os_str().to_owned()),
            fallbacks: vec![],
        };
        let found = resolve_program(Path::new("osh"), &on(&bin)).unwrap();
        assert_eq!(found, real.canonicalize().unwrap());
        assert_eq!(
            resolve_program(&real, &Places::default()).unwrap(),
            real.canonicalize().unwrap()
        );
        assert_eq!(resolve_program(Path::new("osh"), &on(Path::new(""))), None);
        // not on PATH, but in a fallback folder (osh's installer's ~/.local/bin)
        let local = Places {
            path: Some(d.path().join("cellar-not").into_os_string()),
            fallbacks: vec![bin.clone()],
        };
        assert_eq!(
            resolve_program(Path::new("osh"), &local).unwrap(),
            real.canonicalize().unwrap()
        );
    }

    #[tokio::test]
    async fn starts_osh_when_off_and_confirmed() {
        let d = tempfile::tempdir().unwrap();
        let c = cfg(d.path());
        let sh = healthy();
        sh.script("mcp status", vec![off(), on()]);
        sh.script("mcp start --yes", vec![out("")]);
        let cs = run_setup(&c, d.path(), &sh, &opts(false, true), &good_options()).await;
        assert_eq!(state(&cs, "osh_server"), &CheckState::Fixed);
        assert!(sh.calls().iter().any(|(a, _)| a == "mcp start --yes"));
    }

    #[tokio::test]
    async fn starts_osh_with_yes_flag_after_consent() {
        let d = tempfile::tempdir().unwrap();
        let c = cfg(d.path());
        let sh = healthy();
        sh.script("mcp status", vec![off(), on()]);
        sh.script("mcp start --yes", vec![out("")]);
        run_setup(&c, d.path(), &sh, &opts(false, true), &good_options()).await;
        assert!(sh.calls().contains(&("mcp start --yes".to_string(), false)));
        assert!(!sh.calls().iter().any(|(a, _)| a == "mcp start"));
    }

    #[tokio::test]
    async fn starts_osh_with_yes_without_asking() {
        let d = tempfile::tempdir().unwrap();
        let c = cfg(d.path());
        let sh = healthy();
        sh.script("mcp status", vec![off(), on()]);
        sh.script("mcp start --yes", vec![out("")]);
        let cs = run_setup(&c, d.path(), &sh, &opts(true, false), &good_options()).await;
        assert_eq!(state(&cs, "osh_server"), &CheckState::Fixed);
    }

    #[tokio::test]
    async fn does_not_start_osh_without_consent() {
        let d = tempfile::tempdir().unwrap();
        let c = cfg(d.path());
        let sh = healthy();
        sh.script("mcp status", vec![off()]);
        let cs = run_setup(&c, d.path(), &sh, &opts(false, false), &good_options()).await;
        assert_eq!(state(&cs, "osh_server"), &CheckState::NeedsYou);
        assert!(cs[1].fix.contains("osh mcp start"), "{}", cs[1].fix);
        assert!(!sh.calls().iter().any(|(a, _)| a == "mcp start --yes"));
        assert!(!all_clear(&cs));
    }

    #[tokio::test]
    async fn writes_token_file_0600_from_osh_output_and_never_prints_it() {
        let d = tempfile::tempdir().unwrap();
        let c = cfg(d.path());
        let sh = healthy();
        let cs = run_setup(&c, d.path(), &sh, &opts(false, true), &good_options()).await;
        assert_eq!(state(&cs, "osh_token"), &CheckState::Fixed);
        let m = std::fs::metadata(&c.osh.token_file).unwrap();
        assert_eq!(m.permissions().mode() & 0o777, 0o600);
        assert_eq!(
            std::fs::read_to_string(&c.osh.token_file).unwrap().trim(),
            TOKEN
        );
        assert!(!render(&cs).contains(TOKEN));
        assert!(!format!("{cs:?}").contains(TOKEN));
        assert!(sh.calls().iter().all(|(a, _)| !a.contains(TOKEN)));
    }

    #[tokio::test]
    async fn rewrites_token_file_with_loose_mode() {
        let d = tempfile::tempdir().unwrap();
        let c = cfg(d.path());
        write_token(&c, 0o644);
        let sh = healthy();
        let cs = run_setup(&c, d.path(), &sh, &opts(false, true), &good_options()).await;
        assert_eq!(state(&cs, "osh_token"), &CheckState::Fixed);
        let m = std::fs::metadata(&c.osh.token_file).unwrap();
        assert_eq!(m.permissions().mode() & 0o777, 0o600);
    }

    #[tokio::test]
    async fn leaves_good_token_file_alone() {
        let d = tempfile::tempdir().unwrap();
        let c = cfg(d.path());
        write_token(&c, 0o600);
        let before = std::fs::metadata(&c.osh.token_file)
            .unwrap()
            .modified()
            .unwrap();
        let sh = healthy();
        let cs = run_setup(&c, d.path(), &sh, &opts(false, true), &good_options()).await;
        assert_eq!(state(&cs, "osh_token"), &CheckState::Ok);
        assert_eq!(
            std::fs::read_to_string(&c.osh.token_file).unwrap(),
            format!("{TOKEN}\n")
        );
        assert_eq!(
            std::fs::metadata(&c.osh.token_file)
                .unwrap()
                .modified()
                .unwrap(),
            before
        );
    }

    #[tokio::test]
    async fn rotated_token_rewrites_file_and_never_prints_either_token() {
        let d = tempfile::tempdir().unwrap();
        let c = cfg(d.path());
        write_token(&c, 0o600);
        let sh = healthy();
        let new = "rotated-token-value-xyz";
        sh.script("mcp token", vec![out(&format!("{new}\n"))]);
        let cs = run_setup(&c, d.path(), &sh, &opts(false, true), &good_options()).await;
        assert_eq!(state(&cs, "osh_token"), &CheckState::Fixed);
        assert_eq!(
            std::fs::read_to_string(&c.osh.token_file).unwrap().trim(),
            new
        );
        let m = std::fs::metadata(&c.osh.token_file).unwrap();
        assert_eq!(m.permissions().mode() & 0o777, 0o600);
        for text in [render(&cs), format!("{cs:?}")] {
            assert!(!text.contains(new) && !text.contains(TOKEN), "{text}");
        }
    }

    #[tokio::test]
    async fn server_off_still_reports_token_and_secrets_and_skips_provider() {
        let d = tempfile::tempdir().unwrap();
        let c = cfg(d.path());
        let sh = healthy();
        sh.script("mcp status", vec![off()]);
        sh.script(
            "mcp secret list",
            vec![out(""), out("MILLHOUSE_GITHUB_TOKEN\n")],
        );
        sh.script("mcp secret set MILLHOUSE_GITHUB_TOKEN", vec![out("")]);
        let cs = run_setup(&c, d.path(), &sh, &opts(false, false), &good_options()).await;
        let names: Vec<_> = cs.iter().map(|x| x.name).collect();
        assert_eq!(
            names,
            [
                "osh_setup",
                "osh_server",
                "osh_token",
                "repo_secret",
                "claude_code",
                "provider",
                "image",
                "shares"
            ]
        );
        assert_eq!(state(&cs, "osh_server"), &CheckState::NeedsYou);
        assert_eq!(state(&cs, "osh_token"), &CheckState::Fixed);
        let p = cs.iter().find(|x| x.name == "provider").unwrap();
        assert_eq!(
            (&p.state, p.fix.as_str()),
            (&CheckState::NeedsYou, "start the server first")
        );
    }

    #[tokio::test]
    async fn setup_checks_each_projects_secret() {
        let d = tempfile::tempdir().unwrap();
        let c = cfg(d.path());
        add_project(d.path(), "my-app", "https://github.com/acme/my-app.v2.git");
        add_project(d.path(), "other", "https://example.com/other.git");
        write_token(&c, 0o600);
        let sh = healthy();
        sh.script("mcp secret list", vec![out("MILLHOUSE_GITHUB_TOKEN\n")]);
        let mut o = opts(false, false);
        o.interactive = false;
        let cs = run_setup(&c, d.path(), &sh, &o, &good_options()).await;
        assert_eq!(state(&cs, "repo_secret"), &CheckState::NeedsYou);
        let fix = &cs.iter().find(|x| x.name == "repo_secret").unwrap().fix;
        assert_eq!(fix, "run: osh mcp secret set MY_APP_V2_GITHUB_TOKEN");
    }

    #[tokio::test]
    async fn runs_secret_set_interactively_when_missing() {
        let d = tempfile::tempdir().unwrap();
        let c = cfg(d.path());
        write_token(&c, 0o600);
        let sh = healthy();
        sh.script(
            "mcp secret list",
            vec![out(""), out("MILLHOUSE_GITHUB_TOKEN\n")],
        );
        sh.script("mcp secret set MILLHOUSE_GITHUB_TOKEN", vec![out("")]);
        let cs = run_setup(&c, d.path(), &sh, &opts(false, true), &good_options()).await;
        assert_eq!(state(&cs, "repo_secret"), &CheckState::Fixed);
        assert!(
            sh.calls()
                .contains(&("mcp secret set MILLHOUSE_GITHUB_TOKEN".to_string(), true))
        );
    }

    #[tokio::test]
    async fn secret_set_aborted_reports_needs_you() {
        let d = tempfile::tempdir().unwrap();
        let c = cfg(d.path());
        write_token(&c, 0o600);
        let sh = healthy();
        // The prompt exits 0 but the list still lacks the name.
        sh.script("mcp secret list", vec![out("")]);
        sh.script("mcp secret set MILLHOUSE_GITHUB_TOKEN", vec![out("")]);
        let cs = run_setup(&c, d.path(), &sh, &opts(false, true), &good_options()).await;
        assert_eq!(state(&cs, "repo_secret"), &CheckState::NeedsYou);
        let fix = &cs.iter().find(|x| x.name == "repo_secret").unwrap().fix;
        assert!(
            fix.contains("osh mcp secret set MILLHOUSE_GITHUB_TOKEN"),
            "{fix}"
        );
    }

    #[tokio::test]
    async fn secret_set_not_run_without_a_terminal() {
        let d = tempfile::tempdir().unwrap();
        let c = cfg(d.path());
        write_token(&c, 0o600);
        let sh = healthy();
        sh.script("mcp secret list", vec![out("")]);
        let mut o = opts(true, true);
        o.interactive = false;
        let cs = run_setup(&c, d.path(), &sh, &o, &good_options()).await;
        assert_eq!(state(&cs, "repo_secret"), &CheckState::NeedsYou);
        assert!(
            !sh.calls()
                .iter()
                .any(|(a, _)| a.starts_with("mcp secret set"))
        );
    }

    #[tokio::test]
    async fn skips_secret_set_when_listed() {
        let d = tempfile::tempdir().unwrap();
        let c = cfg(d.path());
        write_token(&c, 0o600);
        let sh = healthy();
        let cs = run_setup(&c, d.path(), &sh, &opts(false, true), &good_options()).await;
        assert_eq!(state(&cs, "repo_secret"), &CheckState::Ok);
        assert!(
            !sh.calls()
                .iter()
                .any(|(a, _)| a.starts_with("mcp secret set"))
        );
    }

    #[tokio::test]
    async fn provider_missing_reports_needs_you_with_step() {
        let d = tempfile::tempdir().unwrap();
        let c = cfg(d.path());
        write_token(&c, 0o600);
        let sh = healthy();
        let mut o = opts(true, true);
        o.interactive = false;
        let cs = run_setup(&c, d.path(), &sh, &o, &missing_options()).await;
        assert_eq!(state(&cs, "provider"), &CheckState::NeedsYou);
        let fix = &cs.iter().find(|x| x.name == "provider").unwrap().fix;
        assert!(
            fix.contains("osh mcp provider add claude-code") && fix.contains("claude setup-token"),
            "{fix}"
        );
        assert!(
            !sh.calls()
                .iter()
                .any(|(a, _)| a.starts_with("mcp provider"))
        );
        assert!(!all_clear(&cs));
    }

    fn missing_options() -> FakeOptions {
        FakeOptions(Ok(json!({
            "providers_to_name": [{"provider": "claude-code", "needs_credential": true}],
            "providers_existing": [],
        })))
    }

    struct SeqOptions(Mutex<Vec<Value>>);
    impl OptionsSource for SeqOptions {
        async fn sandbox_options(&self) -> Result<Value, OshError> {
            let mut q = self.0.lock().unwrap();
            Ok(if q.len() > 1 {
                q.remove(0)
            } else {
                q[0].clone()
            })
        }
    }

    #[tokio::test]
    async fn provider_added_interactively_then_rechecked() {
        let d = tempfile::tempdir().unwrap();
        let c = cfg(d.path());
        write_token(&c, 0o600);
        let sh = healthy();
        sh.script("mcp provider add claude-code", vec![out("")]);
        let before = missing_options().0.unwrap();
        let after = good_options().0.unwrap();
        let src = SeqOptions(Mutex::new(vec![before.clone(), after]));
        let cs = run_setup(&c, d.path(), &sh, &opts(false, true), &src).await;
        assert_eq!(state(&cs, "provider"), &CheckState::Fixed);
        assert!(
            sh.calls()
                .contains(&("mcp provider add claude-code".to_string(), true))
        );
        // An aborted prompt (exit 0, still missing) is NeedsYou.
        let sh = healthy();
        sh.script("mcp provider add claude-code", vec![out("")]);
        let src = SeqOptions(Mutex::new(vec![before]));
        let cs = run_setup(&c, d.path(), &sh, &opts(false, true), &src).await;
        assert_eq!(state(&cs, "provider"), &CheckState::NeedsYou);
    }

    #[tokio::test]
    async fn provider_without_credential_need_is_ok() {
        let d = tempfile::tempdir().unwrap();
        let mut c = cfg(d.path());
        for ctx in c.contexts.values_mut() {
            ctx.providers = vec!["rust".into()];
        }
        write_token(&c, 0o600);
        let sh = healthy();
        let opt = FakeOptions(Ok(json!({
            "providers_to_name": [{"provider": "rust", "needs_credential": false}],
            "providers_existing": [],
        })));
        let cs = run_setup(&c, d.path(), &sh, &opts(false, true), &opt).await;
        assert_eq!(state(&cs, "provider"), &CheckState::Ok);
    }

    /// A config written before contexts existed (no `contexts` table at all) still makes
    /// setup check the `personal` context's repo secret and provider.
    #[tokio::test]
    async fn old_config_without_contexts_checks_personal_secret_and_provider() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(
            d.path().join("config.toml"),
            format!(
                "tickets_dir = {:?}\nport = 7878\n",
                d.path().join("tickets").to_str().unwrap()
            ),
        )
        .unwrap();
        add_project(
            d.path(),
            "millhouse",
            "https://github.com/Guilospanck/millhouse.git",
        );
        let mut c = Config::load_or_init(d.path(), None).unwrap();
        c.osh.program = "osh".into();
        write_token(&c, 0o600);
        let sh = healthy();
        sh.script("mcp secret list", vec![out("")]);
        let mut o = opts(true, true);
        o.interactive = false;
        let cs = run_setup(&c, d.path(), &sh, &o, &missing_options()).await;
        assert_eq!(state(&cs, "repo_secret"), &CheckState::NeedsYou);
        let fix = &cs.iter().find(|x| x.name == "repo_secret").unwrap().fix;
        assert!(
            fix.contains("osh mcp secret set MILLHOUSE_GITHUB_TOKEN"),
            "{fix}"
        );
        assert_eq!(state(&cs, "provider"), &CheckState::NeedsYou);
        assert!(!all_clear(&cs));
    }

    #[tokio::test]
    async fn shares_are_always_checked_without_the_flag() {
        let d = tempfile::tempdir().unwrap();
        let c = cfg(d.path());
        write_token(&c, 0o600);
        let dir = d.path().join("shares").display().to_string();
        let sh = healthy();
        sh.script("config get mcp.share_roots", vec![out("\n")]);
        sh.script("config set mcp.allow_share true", vec![out("")]);
        sh.script(&format!("config set mcp.share_roots {dir}"), vec![out("")]);
        let cs = run_setup(&c, d.path(), &sh, &opts(true, true), &good_options()).await;
        assert_eq!(state(&cs, "shares"), &CheckState::Fixed);
        // The folder exists, private, before osh is told to share it.
        let mode = std::fs::metadata(d.path().join("shares"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o700);
    }

    #[tokio::test]
    async fn share_roots_sets_list_when_empty() {
        let d = tempfile::tempdir().unwrap();
        let c = cfg(d.path());
        write_token(&c, 0o600);
        let dir = d.path().join("shares").display().to_string();
        let sh = healthy();
        sh.script("config get mcp.share_roots", vec![out("\n")]);
        sh.script("config set mcp.allow_share true", vec![out("")]);
        sh.script(&format!("config set mcp.share_roots {dir}"), vec![out("")]);
        let cs = run_setup(&c, d.path(), &sh, &opts(false, true), &good_options()).await;
        assert_eq!(state(&cs, "shares"), &CheckState::Fixed);
    }

    #[tokio::test]
    async fn share_roots_appends_to_existing_list_and_keeps_others() {
        let d = tempfile::tempdir().unwrap();
        let c = cfg(d.path());
        write_token(&c, 0o600);
        let dir = d.path().join("shares").display().to_string();
        let sh = healthy();
        sh.script("config get mcp.share_roots", vec![out("/a:/b\n")]);
        sh.script("config set mcp.allow_share true", vec![out("")]);
        let want = format!("config set mcp.share_roots /a:/b:{dir}");
        sh.script(&want, vec![out("")]);
        let cs = run_setup(&c, d.path(), &sh, &opts(false, true), &good_options()).await;
        assert_eq!(state(&cs, "shares"), &CheckState::Fixed);
        assert!(sh.calls().iter().any(|(a, _)| a == &want));
    }

    #[tokio::test]
    async fn share_roots_skipped_when_already_listed() {
        let d = tempfile::tempdir().unwrap();
        let c = cfg(d.path());
        write_token(&c, 0o600);
        let dir = d.path().join("shares").display().to_string();
        let sh = healthy();
        sh.script(
            "config get mcp.share_roots",
            vec![out(&format!("/a:{dir}\n"))],
        );
        sh.script("config set mcp.allow_share true", vec![out("")]);
        let cs = run_setup(&c, d.path(), &sh, &opts(false, true), &good_options()).await;
        assert_eq!(state(&cs, "shares"), &CheckState::Fixed);
        assert!(
            !sh.calls()
                .iter()
                .any(|(a, _)| a.starts_with("config set mcp.share_roots"))
        );
    }

    #[tokio::test]
    async fn share_roots_refuses_path_with_colon() {
        let d = tempfile::tempdir().unwrap();
        let c = cfg(d.path());
        write_token(&c, 0o600);
        let home = d.path().join("a:b");
        let sh = healthy();
        let cs = run_setup(&c, &home, &sh, &opts(true, true), &good_options()).await;
        assert_eq!(state(&cs, "shares"), &CheckState::NeedsYou);
        assert!(!sh.calls().iter().any(|(a, _)| a.starts_with("config ")));
    }

    #[tokio::test]
    async fn shares_without_consent_needs_you() {
        let d = tempfile::tempdir().unwrap();
        let c = cfg(d.path());
        write_token(&c, 0o600);
        let sh = healthy();
        let cs = run_setup(&c, d.path(), &sh, &opts(false, false), &good_options()).await;
        assert_eq!(state(&cs, "shares"), &CheckState::NeedsYou);
        assert!(!sh.calls().iter().any(|(a, _)| a.starts_with("config set")));
    }

    #[tokio::test]
    async fn stops_at_first_failure() {
        let d = tempfile::tempdir().unwrap();
        let c = cfg(d.path());
        let sh = healthy();
        sh.script(
            "mcp token",
            vec![Output {
                code: 2,
                stdout: String::new(),
                ..Default::default()
            }],
        );
        let cs = run_setup(&c, d.path(), &sh, &opts(false, true), &good_options()).await;
        assert!(matches!(state(&cs, "osh_token"), CheckState::Failed(_)));
        // osh_setup, osh_server, osh_token
        assert_eq!(cs.len(), 3);
        assert!(!sh.calls().iter().any(|(a, _)| a.starts_with("mcp secret")));
        assert!(!all_clear(&cs));
    }

    #[tokio::test]
    async fn exit_code_reflects_needs_you() {
        let ok = vec![Check {
            name: "a",
            state: CheckState::Ok,
            fix: String::new(),
        }];
        let fixed = vec![Check {
            name: "a",
            state: CheckState::Fixed,
            fix: String::new(),
        }];
        let needs = vec![Check {
            name: "a",
            state: CheckState::NeedsYou,
            fix: "run x".into(),
        }];
        let failed = vec![Check {
            name: "a",
            state: CheckState::Failed("boom".into()),
            fix: String::new(),
        }];
        assert!(all_clear(&ok) && all_clear(&fixed));
        assert!(!all_clear(&needs) && !all_clear(&failed));
        assert_eq!(render(&needs), "a: you: run x\n");
        assert_eq!(render(&ok), "a: ok\n");
        assert_eq!(render(&fixed), "a: fixed\n");
        assert_eq!(render(&failed), "a: failed: boom\n");
    }

    /// `opts` with an empty PATH and `fallback` as the one other folder (where the
    /// stand-in installs put their program), and `installer`.
    fn opts_without(
        yes: bool,
        answer: bool,
        interactive: bool,
        fallback: &Path,
        installer: Rc<install::FakeInstaller>,
    ) -> SetupOpts {
        let empty = fallback.join("empty-path");
        std::fs::create_dir_all(&empty).unwrap();
        SetupOpts {
            yes,
            confirm: Box::new(move |_| interactive && answer),
            interactive,
            probe: Box::new(FakeProbe::default()),
            places: Places {
                path: Some(empty.into_os_string()),
                fallbacks: vec![fallback.join("local-bin")],
            },
            installer: Box::new(installer),
        }
    }

    /// An install that puts `name` into `<dir>/local-bin`, as osh's and Claude Code's
    /// scripts put theirs into `~/.local/bin`.
    fn installs(dir: &Path, code: Option<i32>) -> Rc<install::FakeInstaller> {
        let bin = dir.join("local-bin");
        Rc::new(install::FakeInstaller::new(code, move |cmd| {
            if code != Some(0) {
                return;
            }
            let name = if cmd.shown.contains("claude.ai") {
                "claude"
            } else {
                "osh"
            };
            std::fs::create_dir_all(&bin).unwrap();
            let p = bin.join(name);
            std::fs::write(&p, "#!/bin/sh\n").unwrap();
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        }))
    }

    /// Consent: `--yes` (with or without a terminal), or a `y` from the terminal.
    #[tokio::test]
    async fn missing_osh_and_claude_are_installed_with_a_yes_then_the_checks_go_on() {
        for (yes, answer, interactive) in [
            (true, false, false),
            (true, false, true),
            (false, true, true),
        ] {
            let d = tempfile::tempdir().unwrap();
            let c = cfg(d.path());
            let sh = healthy_in(d.path());
            let inst = installs(d.path(), Some(0));
            let o = opts_without(yes, answer, interactive, d.path(), inst.clone());
            let cs = run_setup(&c, d.path(), &sh, &o, &good_options()).await;
            let case = format!(
                "yes={yes} answer={answer} tty={interactive}: {}",
                render(&cs)
            );
            assert_eq!(state(&cs, "osh_install"), &CheckState::Fixed, "{case}");
            assert_eq!(state(&cs, "claude_code"), &CheckState::Fixed, "{case}");
            assert_eq!(state(&cs, "osh_setup"), &CheckState::Ok, "{case}");
            assert_eq!(
                inst.shown(),
                [
                    "curl -fsSL https://raw.githubusercontent.com/Guilospanck/oh-my-openshell/main/install.sh | sh",
                    "curl -fsSL https://claude.ai/install.sh | bash",
                ],
                "{case}"
            );
            // osh's script was told to leave `osh setup` to millhouse
            assert_eq!(inst.ran.borrow()[0].env(), [("OSH_NO_SETUP", "1")]);
            // the checks after it ran the osh in ~/.local/bin
            assert!(sh.calls().iter().any(|(a, _)| a == "doctor"), "{case}");
        }
    }

    #[tokio::test]
    async fn without_a_yes_the_exact_install_command_is_said_and_nothing_runs() {
        // a terminal that answers no, and no terminal at all
        for interactive in [true, false] {
            let d = tempfile::tempdir().unwrap();
            let c = cfg(d.path());
            let sh = healthy_in(d.path());
            let inst = installs(d.path(), Some(0));
            let o = opts_without(false, false, interactive, d.path(), inst.clone());
            let cs = run_setup(&c, d.path(), &sh, &o, &good_options()).await;
            assert!(inst.shown().is_empty());
            assert_eq!(cs.len(), 1, "{}", render(&cs));
            assert_eq!(
                render(&cs),
                "osh_install: you: osh is not installed; install it with `curl -fsSL https://raw.githubusercontent.com/Guilospanck/oh-my-openshell/main/install.sh | sh`, then run `millhouse setup` again\n"
            );
            assert!(sh.calls().is_empty());
        }
    }

    #[tokio::test]
    async fn without_a_yes_claude_code_is_named_and_the_rest_goes_on() {
        let d = tempfile::tempdir().unwrap();
        let c = cfg(d.path());
        let sh = healthy_in(d.path());
        let inst = installs(d.path(), Some(0));
        let mut o = opts_without(false, false, false, d.path(), inst.clone());
        // osh is there; only claude is missing
        o.places.path = Some(d.path().join("osh-only").into_os_string());
        std::fs::create_dir_all(d.path().join("osh-only")).unwrap();
        std::fs::write(d.path().join("osh-only/osh"), "").unwrap();
        let cs = run_setup(&c, d.path(), &sh, &o, &good_options()).await;
        let r = render(&cs);
        assert!(
            r.contains("claude_code: you: Claude Code is not installed; install it with `curl -fsSL https://claude.ai/install.sh | bash`, then run `millhouse setup` again\n"),
            "{r}"
        );
        assert!(r.contains("shares:"), "the checks after it ran: {r}");
        assert!(inst.shown().is_empty());
    }

    #[tokio::test]
    async fn a_failed_install_says_its_exit_code_and_stops() {
        let d = tempfile::tempdir().unwrap();
        let c = cfg(d.path());
        let sh = healthy_in(d.path());
        let o = opts_without(true, false, false, d.path(), installs(d.path(), Some(6)));
        let cs = run_setup(&c, d.path(), &sh, &o, &good_options()).await;
        assert_eq!(
            render(&cs),
            "osh_install: failed: the osh install exited with 6\n"
        );
    }

    #[tokio::test]
    async fn brew_on_path_installs_osh_with_brew() {
        let d = tempfile::tempdir().unwrap();
        let c = cfg(d.path());
        let sh = healthy_in(d.path());
        let inst = installs(d.path(), Some(0));
        let mut o = opts_without(true, false, false, d.path(), inst.clone());
        let brew_dir = d.path().join("brew-bin");
        std::fs::create_dir_all(&brew_dir).unwrap();
        std::fs::write(brew_dir.join("brew"), "").unwrap();
        o.places.path = Some(brew_dir.into_os_string());
        run_setup(&c, d.path(), &sh, &o, &good_options()).await;
        assert_eq!(
            inst.shown()[0],
            "brew update && brew install Guilospanck/tap/oh-my-openshell"
        );
    }

    #[tokio::test]
    async fn the_provider_fix_names_the_claude_that_was_found() {
        let d = tempfile::tempdir().unwrap();
        let c = cfg(d.path());
        let sh = healthy_in(d.path());
        let inst = installs(d.path(), Some(0));
        // osh on PATH, claude only in ~/.local/bin
        let mut o = opts_without(false, false, false, d.path(), inst);
        let on = d.path().join("osh-only");
        std::fs::create_dir_all(&on).unwrap();
        std::fs::write(on.join("osh"), "").unwrap();
        o.places.path = Some(on.into_os_string());
        let local = d.path().join("local-bin");
        std::fs::create_dir_all(&local).unwrap();
        std::fs::write(local.join("claude"), "").unwrap();
        let options = FakeOptions(Ok(json!({
            "providers_to_name": [{"provider": "claude-code", "needs_credential": true}],
            "providers_existing": [],
            "images": [{"image": "claude-code:latest", "built": true}],
        })));
        let cs = run_setup(&c, d.path(), &sh, &o, &options).await;
        assert_eq!(state(&cs, "claude_code"), &CheckState::Ok);
        let p = cs.iter().find(|x| x.name == "provider").unwrap();
        assert!(
            p.fix.contains(&format!(
                "run `{} setup-token`",
                local.join("claude").display()
            )),
            "{}",
            p.fix
        );
    }

    #[test]
    fn the_claude_code_check_records_its_step() {
        let d = tempfile::tempdir().unwrap();
        let checks = [
            Check::fixed("osh_install"),
            Check::ok("osh_setup"),
            Check::ok("claude_code"),
        ];
        crate::setup_state::record_checks(d.path(), &checks, time::OffsetDateTime::UNIX_EPOCH)
            .unwrap();
        let st = crate::setup_state::SetupState::load(d.path());
        assert!(st.passed(crate::setup_state::StepId::ClaudeCode));
        assert!(st.passed(crate::setup_state::StepId::OshSandboxes));
    }

    fn version_shell(versions: Vec<&str>) -> FakeShell {
        let sh = healthy();
        sh.script(
            "--version",
            versions
                .iter()
                .map(|v| out(&format!("osh {v}\n")))
                .collect(),
        );
        sh
    }

    #[tokio::test]
    async fn an_old_osh_without_a_yes_says_the_command_and_stops() {
        let d = tempfile::tempdir().unwrap();
        let c = cfg(d.path());
        let sh = version_shell(vec!["0.6.0"]);
        let cs = run_setup(&c, d.path(), &sh, &opts(false, false), &good_options()).await;
        assert_eq!(cs.len(), 1);
        assert_eq!(cs[0].state, CheckState::NeedsYou);
        let text = render(&cs);
        assert!(
            text.starts_with(
                "osh_version: you: osh 0.6.0 is older than millhouse needs (0.9.0); upgrade it with `curl -fsSL "
            ),
            "{text}"
        );
        assert!(text.contains("then run `millhouse setup` again"), "{text}");
        assert!(!sh.calls().iter().any(|(a, _)| a == "doctor"));
    }

    #[tokio::test]
    async fn an_old_osh_is_upgraded_with_a_yes_and_the_checks_go_on() {
        let d = tempfile::tempdir().unwrap();
        let c = cfg(d.path());
        let sh = healthy_in(d.path());
        sh.script("--version", vec![out("osh 0.6.0\n"), out("osh 0.9.0\n")]);
        let inst = Rc::new(install::FakeInstaller::new(Some(0), |_| {}));
        let mut o = opts(true, false);
        o.installer = Box::new(inst.clone());
        let cs = run_setup(&c, d.path(), &sh, &o, &good_options()).await;
        assert_eq!(state(&cs, "osh_version"), &CheckState::Fixed);
        assert_eq!(inst.shown().len(), 1);
        assert!(inst.shown()[0].contains("install.sh"), "{:?}", inst.shown());
        assert_eq!(inst.ran.borrow()[0].env(), [("OSH_NO_SETUP", "1")]);
        assert!(sh.calls().iter().any(|(a, _)| a == "doctor"));
    }

    #[tokio::test]
    async fn an_osh_still_old_after_the_upgrade_fails_and_names_the_path() {
        let d = tempfile::tempdir().unwrap();
        let c = cfg(d.path());
        let sh = version_shell(vec!["0.6.0", "0.6.0"]);
        let inst = Rc::new(install::FakeInstaller::new(Some(0), |_| {}));
        let mut o = opts(true, false);
        o.installer = Box::new(inst.clone());
        let cs = run_setup(&c, d.path(), &sh, &o, &good_options()).await;
        assert_eq!(cs.len(), 1);
        let CheckState::Failed(why) = &cs[0].state else {
            panic!("{cs:?}")
        };
        assert!(
            why.starts_with("osh 0.6.0 is older than millhouse needs (0.9.0) after the upgrade"),
            "{why}"
        );
    }

    #[tokio::test]
    async fn a_failed_osh_upgrade_says_its_exit_code() {
        let d = tempfile::tempdir().unwrap();
        let c = cfg(d.path());
        let sh = version_shell(vec!["0.6.0"]);
        let mut o = opts(true, false);
        o.installer = Box::new(Rc::new(install::FakeInstaller::new(Some(3), |_| {})));
        let cs = run_setup(&c, d.path(), &sh, &o, &good_options()).await;
        assert_eq!(
            render(&cs),
            "osh_version: failed: the osh upgrade exited with 3\n"
        );
    }

    #[tokio::test]
    async fn an_unreadable_osh_version_is_a_note_and_the_checks_go_on() {
        let d = tempfile::tempdir().unwrap();
        let c = cfg(d.path());
        let sh = healthy_in(d.path());
        sh.script("--version", vec![out("what is this\n")]);
        let cs = run_setup(&c, d.path(), &sh, &opts(true, false), &good_options()).await;
        assert_eq!(state(&cs, "osh_version"), &CheckState::Ok);
        assert!(cs[0].fix.contains("version is unknown"), "{}", cs[0].fix);
        assert!(cs.len() > 3);
    }

    #[test]
    fn osh_version_belongs_to_the_osh_step() {
        let d = tempfile::tempdir().unwrap();
        let checks = [Check::needs_you("osh_version", "x")];
        crate::setup_state::record_checks(d.path(), &checks, time::OffsetDateTime::UNIX_EPOCH)
            .unwrap();
        let st = crate::setup_state::SetupState::load(d.path());
        assert!(!st.passed(crate::setup_state::StepId::OshSandboxes));
    }
}
