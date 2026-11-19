//! `millhouse setup`: check every prerequisite and, where possible, do it.
//!
//! No secret is ever printed, logged or put on a command line: the osh bearer token goes
//! from osh's stdout straight into a 0600 file, and repo secrets are typed into osh's own
//! hidden prompt.

use crate::config::{self, Config};
use crate::osh::{HttpTransport, OshClient, OshError};
use serde_json::Value;
use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::future::Future;
use std::io::{self, Read, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// osh may compile its TUI on the first call, so non-interactive commands get a long limit.
const OSH_TIMEOUT: Duration = Duration::from_secs(300);

/// What a command printed on stdout and how it ended. Deliberately not `Debug`: stdout
/// may hold a token.
#[derive(Clone)]
pub struct Output {
    pub code: i32,
    pub stdout: String,
}

pub trait Shell {
    /// Run `program args`. `interactive` inherits the terminal (for osh's hidden prompt)
    /// and leaves `stdout` empty; otherwise stdout is captured and stderr is passed on.
    fn run(&self, program: &Path, args: &[&str], interactive: bool) -> io::Result<Output>;
}

pub struct RealShell;

impl Shell for RealShell {
    fn run(&self, program: &Path, args: &[&str], interactive: bool) -> io::Result<Output> {
        let mut cmd = Command::new(program);
        cmd.args(args);
        if interactive {
            let status = cmd.status()?;
            return Ok(Output {
                code: status.code().unwrap_or(-1),
                stdout: String::new(),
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
        })
    }
}

/// Scripted shell for tests. Scripts are keyed by the arguments joined with spaces; the
/// replies are consumed in order and the last one repeats.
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
        let q = scripts
            .get_mut(&key)
            .ok_or_else(|| io::Error::other(format!("no script for {key}")))?;
        Ok(if q.len() > 1 {
            q.remove(0)
        } else {
            q[0].clone()
        })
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
    /// What the owner must do, when `state` is `NeedsYou`.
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
            CheckState::Ok => "ok".to_string(),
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
    /// `--attachments`: also allow osh to share the tickets folder.
    pub attachments: bool,
    /// Asks the owner y/N. Must answer `false` when there is nobody to ask.
    pub confirm: Box<dyn Fn(&str) -> bool>,
}

impl SetupOpts {
    fn allowed(&self, question: &str) -> bool {
        self.yes || (self.confirm)(question)
    }
}

fn mcp_on(stdout: &str) -> Option<bool> {
    let line = stdout
        .lines()
        .find_map(|l| l.trim().strip_prefix("MCP server:"))?;
    Some(line.trim_start().starts_with("on"))
}

fn server_state(cfg: &Config, shell: &dyn Shell) -> Result<bool, String> {
    let o = shell
        .run(&cfg.osh.program, &["mcp", "status"], false)
        .map_err(|e| format!("could not run osh: {e}"))?;
    if o.code != 0 {
        return Err(format!("`osh mcp status` exited with {}", o.code));
    }
    mcp_on(&o.stdout).ok_or_else(|| "`osh mcp status` printed an unexpected answer".to_string())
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
    match shell.run(&cfg.osh.program, &["mcp", "start"], false) {
        Err(e) => return Check::failed(N, format!("could not run osh: {e}")),
        Ok(o) if o.code != 0 => {
            return Check::failed(N, format!("`osh mcp start` exited with {}", o.code));
        }
        Ok(_) => {}
    }
    match server_state(cfg, shell) {
        Ok(true) => Check::fixed(N),
        Ok(false) => Check::failed(N, "osh's MCP server is still off after `osh mcp start`"),
        Err(e) => Check::failed(N, e),
    }
}

fn token_file_good(path: &Path) -> bool {
    fs::symlink_metadata(path)
        .map(|m| m.is_file() && m.len() > 0 && m.permissions().mode() & 0o777 == 0o600)
        .unwrap_or(false)
}

/// Write `text` to `path` with mode 0600 set at creation, via a temp file and a rename.
fn write_secret_file(path: &Path, text: &str) -> io::Result<()> {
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
    if token_file_good(&path) {
        return Check::ok(N);
    }
    let o = match shell.run(&cfg.osh.program, &["mcp", "token"], false) {
        Ok(o) => o,
        Err(e) => return Check::failed(N, format!("could not run osh: {e}")),
    };
    let token = o.stdout.trim();
    if o.code != 0 || token.is_empty() {
        return Check::failed(
            N,
            format!("`osh mcp token` gave no token (exit {})", o.code),
        );
    }
    match write_secret_file(&path, &format!("{token}\n")) {
        Ok(()) => Check::fixed(N),
        Err(e) => Check::failed(N, format!("could not write {}: {e}", path.display())),
    }
}

fn check_secrets(cfg: &Config, shell: &dyn Shell) -> Check {
    const N: &str = "repo_secret";
    let needed: BTreeSet<&str> = cfg
        .contexts
        .values()
        .map(|c| c.token_env_var.as_str())
        .collect();
    let listed = match shell.run(&cfg.osh.program, &["mcp", "secret", "list"], false) {
        Ok(o) if o.code == 0 => o.stdout,
        Ok(o) => return Check::failed(N, format!("`osh mcp secret list` exited with {}", o.code)),
        Err(e) => return Check::failed(N, format!("could not run osh: {e}")),
    };
    let have: BTreeSet<&str> = listed.lines().map(str::trim).collect();
    let mut set_any = false;
    for name in needed.difference(&have) {
        match shell.run(&cfg.osh.program, &["mcp", "secret", "set", name], true) {
            Ok(o) if o.code == 0 => set_any = true,
            Ok(_) => return Check::needs_you(N, format!("run: osh mcp secret set {name}")),
            Err(e) => return Check::failed(N, format!("could not run osh: {e}")),
        }
    }
    if set_any {
        Check::fixed(N)
    } else {
        Check::ok(N)
    }
}

/// The provider names osh can use as they are: ones that exist, and profiles that need no
/// credential (osh creates those itself). `sandbox_options` lists them as
/// `providers_existing[].provider` and `providers_to_name[]{provider, needs_credential}`.
fn check_providers(options: &Value, cfg: &Config) -> Check {
    const N: &str = "provider";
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
    let mut steps = Vec::new();
    for p in wanted {
        if existing.contains(p) || free.contains(p) {
            continue;
        }
        steps.push(if known.contains(p) {
            format!(
                "provider {p} needs a credential: run `osh`, open the dashboard, add provider {p} (osh runs `claude setup-token` there)"
            )
        } else {
            format!("osh has no provider or profile named {p}: fix `providers` in the millhouse config or add it in the osh dashboard")
        });
    }
    if steps.is_empty() {
        Check::ok(N)
    } else {
        Check::needs_you(N, steps.join("; "))
    }
}

fn check_shares(cfg: &Config, shell: &dyn Shell, opts: &SetupOpts) -> Check {
    const N: &str = "shares";
    let dir = cfg.tickets_dir.display().to_string();
    let manual =
        format!("run: osh config set mcp.allow_share true && osh config set mcp.share_roots {dir}");
    if !opts.allowed("Let osh share the tickets folder with sandboxes (osh config set mcp.allow_share, mcp.share_roots)?") {
        return Check::needs_you(N, manual);
    }
    for args in [
        ["config", "set", "mcp.allow_share", "true"],
        ["config", "set", "mcp.share_roots", dir.as_str()],
    ] {
        match shell.run(&cfg.osh.program, &args, false) {
            Ok(o) if o.code == 0 => {}
            Ok(_) => return Check::needs_you(N, manual),
            Err(e) => return Check::failed(N, format!("could not run osh: {e}")),
        }
    }
    Check::fixed(N)
}

/// Run every check in order; stop at the first `Failed`, or at a server that is off and
/// not allowed to start (everything after it needs the server).
pub async fn run_setup<O: OptionsSource>(
    cfg: &Config,
    home: &Path,
    shell: &dyn Shell,
    opts: &SetupOpts,
    options: &O,
) -> Vec<Check> {
    let mut out = Vec::new();
    let stop = |c: &Check| matches!(c.state, CheckState::Failed(_));
    let c = check_server(cfg, shell, opts);
    let halt = stop(&c) || c.state == CheckState::NeedsYou;
    out.push(c);
    if halt {
        return out;
    }
    let steps: [&dyn Fn() -> Check; 2] = [&|| check_token(cfg, home, shell), &|| {
        check_secrets(cfg, shell)
    }];
    for step in steps {
        let c = step();
        let failed = stop(&c);
        out.push(c);
        if failed {
            return out;
        }
    }
    let c = match options.sandbox_options().await {
        Ok(v) => check_providers(&v, cfg),
        Err(e) => Check::failed("provider", e.to_string()),
    };
    let failed = stop(&c);
    out.push(c);
    if failed {
        return out;
    }
    if opts.attachments {
        out.push(check_shares(cfg, shell, opts));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::os::unix::fs::PermissionsExt;

    const TOKEN: &str = "s3cr3t-osh-token-value";

    fn cfg(home: &Path) -> Config {
        let mut c = Config::load_or_init(home, Some(home.join("tickets"))).unwrap();
        c.osh.token_file = home.join("osh-token");
        c.osh.program = "osh".into();
        c
    }
    fn on() -> Output {
        Output {
            code: 0,
            stdout: "MCP server: on, listening on 127.0.0.1:17800, 0 clients\n".into(),
        }
    }
    fn off() -> Output {
        Output {
            code: 0,
            stdout: "MCP server: off\n".into(),
        }
    }
    fn out(s: &str) -> Output {
        Output {
            code: 0,
            stdout: s.into(),
        }
    }
    fn good_options() -> FakeOptions {
        FakeOptions(Ok(json!({
            "providers_to_name": [{"provider": "claude-code", "needs_credential": true}],
            "providers_existing": [{"provider": "claude-code", "type": "claude"}],
        })))
    }
    fn opts(yes: bool, attachments: bool, answer: bool) -> SetupOpts {
        SetupOpts {
            yes,
            attachments,
            confirm: Box::new(move |_| answer),
        }
    }
    /// A shell where everything is already fine.
    fn healthy() -> FakeShell {
        let s = FakeShell::new();
        s.script("mcp status", vec![on()]);
        s.script("mcp token", vec![out(&format!("{TOKEN}\n"))]);
        s.script("mcp secret list", vec![out("MILLHOUSE_GITHUB_TOKEN\n")]);
        s
    }
    fn write_token(c: &Config, mode: u32) {
        std::fs::write(&c.osh.token_file, "existing\n").unwrap();
        std::fs::set_permissions(&c.osh.token_file, std::fs::Permissions::from_mode(mode)).unwrap();
    }
    fn state<'a>(cs: &'a [Check], name: &str) -> &'a CheckState {
        &cs.iter()
            .find(|c| c.name == name)
            .unwrap_or_else(|| panic!("no check {name}"))
            .state
    }

    #[tokio::test]
    async fn starts_osh_when_off_and_confirmed() {
        let d = tempfile::tempdir().unwrap();
        let c = cfg(d.path());
        let sh = healthy();
        sh.script("mcp status", vec![off(), on()]);
        sh.script("mcp start", vec![out("")]);
        let cs = run_setup(
            &c,
            d.path(),
            &sh,
            &opts(false, false, true),
            &good_options(),
        )
        .await;
        assert_eq!(state(&cs, "osh_server"), &CheckState::Fixed);
        assert!(sh.calls().iter().any(|(a, _)| a == "mcp start"));
    }

    #[tokio::test]
    async fn starts_osh_with_yes_without_asking() {
        let d = tempfile::tempdir().unwrap();
        let c = cfg(d.path());
        let sh = healthy();
        sh.script("mcp status", vec![off(), on()]);
        sh.script("mcp start", vec![out("")]);
        let cs = run_setup(
            &c,
            d.path(),
            &sh,
            &opts(true, false, false),
            &good_options(),
        )
        .await;
        assert_eq!(state(&cs, "osh_server"), &CheckState::Fixed);
    }

    #[tokio::test]
    async fn does_not_start_osh_without_consent() {
        let d = tempfile::tempdir().unwrap();
        let c = cfg(d.path());
        let sh = healthy();
        sh.script("mcp status", vec![off()]);
        let cs = run_setup(
            &c,
            d.path(),
            &sh,
            &opts(false, false, false),
            &good_options(),
        )
        .await;
        assert_eq!(state(&cs, "osh_server"), &CheckState::NeedsYou);
        assert!(cs[0].fix.contains("osh mcp start"), "{}", cs[0].fix);
        assert!(!sh.calls().iter().any(|(a, _)| a == "mcp start"));
        assert!(!all_clear(&cs));
    }

    #[tokio::test]
    async fn writes_token_file_0600_from_osh_output_and_never_prints_it() {
        let d = tempfile::tempdir().unwrap();
        let c = cfg(d.path());
        let sh = healthy();
        let cs = run_setup(
            &c,
            d.path(),
            &sh,
            &opts(false, false, true),
            &good_options(),
        )
        .await;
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
        let cs = run_setup(
            &c,
            d.path(),
            &sh,
            &opts(false, false, true),
            &good_options(),
        )
        .await;
        assert_eq!(state(&cs, "osh_token"), &CheckState::Fixed);
        let m = std::fs::metadata(&c.osh.token_file).unwrap();
        assert_eq!(m.permissions().mode() & 0o777, 0o600);
    }

    #[tokio::test]
    async fn leaves_good_token_file_alone() {
        let d = tempfile::tempdir().unwrap();
        let c = cfg(d.path());
        write_token(&c, 0o600);
        let sh = healthy();
        let cs = run_setup(
            &c,
            d.path(),
            &sh,
            &opts(false, false, true),
            &good_options(),
        )
        .await;
        assert_eq!(state(&cs, "osh_token"), &CheckState::Ok);
        assert_eq!(
            std::fs::read_to_string(&c.osh.token_file).unwrap(),
            "existing\n"
        );
        assert!(!sh.calls().iter().any(|(a, _)| a == "mcp token"));
    }

    #[tokio::test]
    async fn runs_secret_set_interactively_when_missing() {
        let d = tempfile::tempdir().unwrap();
        let c = cfg(d.path());
        write_token(&c, 0o600);
        let sh = healthy();
        sh.script("mcp secret list", vec![out("")]);
        sh.script("mcp secret set MILLHOUSE_GITHUB_TOKEN", vec![out("")]);
        let cs = run_setup(
            &c,
            d.path(),
            &sh,
            &opts(false, false, true),
            &good_options(),
        )
        .await;
        assert_eq!(state(&cs, "repo_secret"), &CheckState::Fixed);
        assert!(
            sh.calls()
                .contains(&("mcp secret set MILLHOUSE_GITHUB_TOKEN".to_string(), true))
        );
    }

    #[tokio::test]
    async fn secret_set_aborted_needs_you() {
        let d = tempfile::tempdir().unwrap();
        let c = cfg(d.path());
        write_token(&c, 0o600);
        let sh = healthy();
        sh.script("mcp secret list", vec![out("")]);
        sh.script(
            "mcp secret set MILLHOUSE_GITHUB_TOKEN",
            vec![Output {
                code: 1,
                stdout: String::new(),
            }],
        );
        let cs = run_setup(
            &c,
            d.path(),
            &sh,
            &opts(false, false, true),
            &good_options(),
        )
        .await;
        assert_eq!(state(&cs, "repo_secret"), &CheckState::NeedsYou);
        let fix = &cs.iter().find(|x| x.name == "repo_secret").unwrap().fix;
        assert!(
            fix.contains("osh mcp secret set MILLHOUSE_GITHUB_TOKEN"),
            "{fix}"
        );
    }

    #[tokio::test]
    async fn skips_secret_set_when_listed() {
        let d = tempfile::tempdir().unwrap();
        let c = cfg(d.path());
        write_token(&c, 0o600);
        let sh = healthy();
        let cs = run_setup(
            &c,
            d.path(),
            &sh,
            &opts(false, false, true),
            &good_options(),
        )
        .await;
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
        let opt = FakeOptions(Ok(json!({
            "providers_to_name": [{"provider": "claude-code", "needs_credential": true}],
            "providers_existing": [],
        })));
        let cs = run_setup(&c, d.path(), &sh, &opts(false, false, true), &opt).await;
        assert_eq!(state(&cs, "provider"), &CheckState::NeedsYou);
        let fix = &cs.iter().find(|x| x.name == "provider").unwrap().fix;
        assert!(
            fix.contains("claude-code") && fix.contains("dashboard"),
            "{fix}"
        );
        assert!(!all_clear(&cs));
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
        let cs = run_setup(&c, d.path(), &sh, &opts(false, false, true), &opt).await;
        assert_eq!(state(&cs, "provider"), &CheckState::Ok);
    }

    #[tokio::test]
    async fn shares_only_with_flag() {
        let d = tempfile::tempdir().unwrap();
        let c = cfg(d.path());
        write_token(&c, 0o600);
        let sh = healthy();
        let cs = run_setup(
            &c,
            d.path(),
            &sh,
            &opts(false, false, true),
            &good_options(),
        )
        .await;
        assert!(cs.iter().all(|x| x.name != "shares"));
        assert!(!sh.calls().iter().any(|(a, _)| a.starts_with("config set")));

        let sh = healthy();
        sh.script("config set mcp.allow_share true", vec![out("")]);
        let roots = format!("config set mcp.share_roots {}", c.tickets_dir.display());
        sh.script(&roots, vec![out("")]);
        let cs = run_setup(&c, d.path(), &sh, &opts(false, true, true), &good_options()).await;
        assert_eq!(state(&cs, "shares"), &CheckState::Fixed);
        assert!(sh.calls().iter().any(|(a, _)| a == &roots));
    }

    #[tokio::test]
    async fn shares_without_consent_needs_you() {
        let d = tempfile::tempdir().unwrap();
        let c = cfg(d.path());
        write_token(&c, 0o600);
        let sh = healthy();
        let cs = run_setup(
            &c,
            d.path(),
            &sh,
            &opts(false, true, false),
            &good_options(),
        )
        .await;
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
            }],
        );
        let cs = run_setup(
            &c,
            d.path(),
            &sh,
            &opts(false, false, true),
            &good_options(),
        )
        .await;
        assert!(matches!(state(&cs, "osh_token"), CheckState::Failed(_)));
        assert_eq!(cs.len(), 2);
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
}
