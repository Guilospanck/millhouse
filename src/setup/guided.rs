//! The guided setup's steps, one at a time: `verify` only looks, `act` does the step's
//! work. No drawing and no terminal here; the screen calls these.
//!
//! Every osh call is recorded (`Ran`) for the screen and the state file. A note keeps
//! osh's output only for `osh mcp status` and `osh doctor`, so the osh token that
//! `osh mcp token` prints never reaches a note. The Claude token goes to osh on stdin only,
//! and any osh error after it is redacted before it is kept.

use super::install::{
    OshUpgrade, PaneCommand, claude_install, osh_install_here, osh_upgrade_here, voice_setup,
};
use super::osh_version::{OshAge, osh_age, unknown_note};
use super::{
    Check, CheckState, OptionsSource, Output, RealOptions, RealProbe, ServerProbe, SetupOpts,
    Shell, check_server, check_server_age, check_shares, check_token, could_not_run_osh,
    image_problems, missing_providers, osh_doctor, provider_fix, resolve_program, server_state,
    token_file_good,
};
use crate::config::Config;
use crate::exec::{run_limited, run_limited_stdin};
use crate::github_token::redact;
use crate::mcp_admin::{self, Detached};
use crate::port_holder::{self, Held, PortOps};
use crate::programs::Places;
use crate::runner::shares_dir;
use crate::setup_state::{Ran, StepId};
use std::cell::RefCell;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

/// What every Claude subscription token (`claude setup-token`) starts with.
pub const CLAUDE_TOKEN_PREFIX: &str = "sk-ant-oat01-";

/// Hands a provider's credential to osh: a new provider (`add`) or a new credential for
/// one that exists (`update`).
pub trait ProviderAdd: Send + Sync {
    fn add(&self, name: &str, credential: &str) -> Result<(), String>;
    fn update(&self, name: &str, credential: &str) -> Result<(), String>;
}

/// `osh mcp provider add|update <name>`, with the credential on stdin (never an argument).
/// A bare `program` not on `PATH` is run from where osh's installer put it (osh may have
/// been installed after this was made).
pub struct OshProviderAdd {
    pub program: String,
    pub limit: Duration,
}

impl OshProviderAdd {
    fn run(&self, verb: &str, name: &str, credential: &str) -> Result<(), String> {
        let args: Vec<String> = ["mcp", "provider", verb, name].map(String::from).to_vec();
        let program = Places::real().locate(Path::new(&self.program));
        let program = program.display().to_string();
        let c = run_limited_stdin(&program, &args, credential.as_bytes(), self.limit)
            .map_err(|e| redact_line(&could_not_run_osh(&e), credential))?;
        if c.timed_out {
            return Err(format!(
                "osh mcp provider {verb} did not finish in {}",
                limit_text(self.limit)
            ));
        }
        if c.code == Some(0) {
            return Ok(());
        }
        let code = c.code.map_or("a signal".to_string(), |n| n.to_string());
        let last = c
            .stderr
            .lines()
            .map(str::trim)
            .rfind(|l| !l.is_empty())
            .map(|l| format!(": {}", redact_line(l, credential)))
            .unwrap_or_default();
        Err(format!("osh mcp provider {verb} exited with {code}{last}"))
    }
}

impl ProviderAdd for OshProviderAdd {
    fn add(&self, name: &str, credential: &str) -> Result<(), String> {
        self.run("add", name, credential)
    }
    fn update(&self, name: &str, credential: &str) -> Result<(), String> {
        self.run("update", name, credential)
    }
}

/// `60 s`, or `500 ms` for a limit that is not whole seconds.
fn limit_text(d: Duration) -> String {
    if d.subsec_nanos() == 0 {
        format!("{} s", d.as_secs())
    } else {
        format!("{} ms", d.as_millis())
    }
}

/// [`redact`], and also a token cut off at the end of the line (stderr is kept only up to
/// a length, so its last line can end in the token's first part).
pub(crate) fn redact_line(line: &str, token: &str) -> String {
    let r = redact(line, token);
    if token.is_empty() {
        return r;
    }
    for k in (8..token.len()).rev() {
        if let Some(head) = token.get(..k)
            && let Some(rest) = r.strip_suffix(head)
        {
            return format!("{rest}[token]");
        }
    }
    r
}

/// How long the guided setup waits for one osh check (the plain `setup` waits 300 s).
pub const CHECK_LIMIT: Duration = Duration::from_secs(60);
/// How long it waits for `osh mcp start` or `osh mcp stop` (they install and start the
/// gateway).
pub const START_LIMIT: Duration = Duration::from_secs(180);
/// How many characters of osh's last stderr line are kept.
const STDERR_LINE: usize = 200;

/// The guided setup's [`Shell`]: osh's stderr is captured, never written onto the screen,
/// and its last line is kept (redacted) for the step's error. Each call has a time limit
/// at which the call's whole process group is killed. It never runs a command that needs
/// the terminal (`osh setup` runs in the screen's own pane).
pub struct GuidedShell {
    /// The osh token file: its token is cut out of what osh prints on stderr.
    pub token_file: PathBuf,
    pub check_limit: Duration,
    pub start_limit: Duration,
}

impl GuidedShell {
    pub fn new(token_file: PathBuf) -> Self {
        GuidedShell {
            token_file,
            check_limit: CHECK_LIMIT,
            start_limit: START_LIMIT,
        }
    }
}

impl Shell for GuidedShell {
    fn run(&self, program: &Path, args: &[&str], interactive: bool) -> io::Result<Output> {
        let what = format!("osh {}", args.join(" "));
        if interactive {
            return Err(io::Error::other(format!("{what} needs a terminal")));
        }
        let limit = match args {
            ["mcp", "start" | "stop", ..] => self.start_limit,
            _ => self.check_limit,
        };
        let owned: Vec<String> = args.iter().map(|a| a.to_string()).collect();
        let c = run_limited(&program.display().to_string(), &owned, limit)?;
        if c.timed_out {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                format!("`{what}` did not finish in {}", limit_text(limit)),
            ));
        }
        // `osh mcp token` prints the token: nothing it says is kept but stdout.
        let stderr = if matches!(args, ["mcp", "token"]) {
            String::new()
        } else {
            let token = std::fs::read_to_string(&self.token_file).unwrap_or_default();
            c.stderr
                .lines()
                .map(str::trim)
                .rfind(|l| !l.is_empty())
                .map(|l| redact_line(l, token.trim()))
                .map(|l| l.chars().take(STDERR_LINE).collect())
                .unwrap_or_default()
        };
        Ok(Output {
            code: c.code.unwrap_or(-1),
            stdout: c.stdout,
            stderr,
        })
    }
}

/// The millhouse server in the background.
pub trait ServerStart: Send + Sync {
    fn running(&self, home: &Path) -> bool;
    fn start(&self, home: &Path) -> Result<(), String>;
}

/// `serve --detach`, and the serve lock for "is it running".
pub struct RealServer;

impl ServerStart for RealServer {
    fn running(&self, home: &Path) -> bool {
        crate::config::server_running(home)
    }
    fn start(&self, home: &Path) -> Result<(), String> {
        match mcp_admin::detach(home, None, Duration::from_secs(10)) {
            Ok(Detached::Started { .. } | Detached::AlreadyRunning { .. }) => Ok(()),
            Ok(Detached::Failed(r)) => Err(r),
            Err(e) => Err(e.to_string()),
        }
    }
}

/// The owner's own Claude and its `millhouse` MCP registration.
pub trait ClaudeLink: Send + Sync {
    fn registered(&self, home: &Path) -> Result<bool, String>;
    fn add(&self, home: &Path) -> Result<String, String>;
}

/// The `claude` program, found in `places` at each call (the setup may just have
/// installed it into `~/.local/bin`).
pub struct RealClaude {
    pub places: Places,
}

impl RealClaude {
    fn program(&self) -> String {
        self.places
            .locate(Path::new("claude"))
            .display()
            .to_string()
    }
}

impl ClaudeLink for RealClaude {
    fn registered(&self, home: &Path) -> Result<bool, String> {
        let args: Vec<String> = ["mcp", "get", "millhouse"].map(String::from).to_vec();
        let program = self.program();
        let out = run_limited(&program, &args, Duration::from_secs(8))
            .map_err(|e| format!("could not run {program}: {e}"))?;
        let port =
            crate::tui::client::server_port(home).unwrap_or(crate::tui::client::DEFAULT_PORT);
        let s = mcp_admin::claude_state(&out, &format!("http://127.0.0.1:{port}/mcp"));
        match s.error {
            Some(e) => Err(e),
            None => Ok(s.registered && s.points_here),
        }
    }
    fn add(&self, home: &Path) -> Result<String, String> {
        mcp_admin::add(home, &self.program()).map_err(|e| e.to_string())
    }
}

/// Everything the steps work on.
pub struct GuidedEnv<O> {
    pub cfg: Config,
    pub home: PathBuf,
    pub shell: Box<dyn Shell + Send + Sync>,
    pub probe: Arc<dyn ServerProbe + Send + Sync>,
    pub options: O,
    pub provider: Box<dyn ProviderAdd>,
    pub server: Box<dyn ServerStart>,
    pub claude: Box<dyn ClaudeLink>,
    /// Checks a pasted Claude token before it is stored (this computer's `claude -p`).
    pub precheck: Box<dyn crate::claude_precheck::TokenPrecheck>,
    /// Where `osh` and `claude` are looked for (a configured osh path is used as it is).
    pub places: Places,
    /// What the pane runs to install osh, and Claude Code.
    pub osh_install: PaneCommand,
    pub claude_install: PaneCommand,
    /// What the pane runs to set voice control up, and what of it is missing now.
    pub voice_setup: PaneCommand,
    pub voice_missing: Box<dyn Fn() -> Vec<String> + Send + Sync>,
    /// How an osh that is too old is upgraded (given the osh in use).
    pub osh_upgrade: Box<dyn Fn(&Path) -> OshUpgrade + Send + Sync>,
    /// Who holds the server's port.
    pub ports: Box<dyn PortOps>,
}

impl<O> GuidedEnv<O> {
    /// The osh program to run now: osh may have been installed (into `~/.local/bin`, say)
    /// since the config was read.
    pub fn osh_program(&self) -> PathBuf {
        self.places.locate(&self.cfg.osh.program)
    }

    /// The config with [`Self::osh_program`] in it, for the checks that run osh.
    pub fn osh_cfg(&self) -> Config {
        let mut c = self.cfg.clone();
        c.osh.program = self.osh_program();
        c
    }

    /// The `claude` program, when there is one.
    pub fn claude_program(&self) -> Option<PathBuf> {
        self.places.find(Path::new("claude"))
    }
}

impl GuidedEnv<RealOptions> {
    /// The real programs, with the config of `home` (written on first run, as `setup` does).
    pub fn real(home: &Path, tickets_dir: Option<PathBuf>) -> io::Result<Self> {
        let cfg = Config::load_or_init(home, tickets_dir)?;
        let options = RealOptions {
            url: cfg.osh.url.clone(),
            token_file: home.join(&cfg.osh.token_file),
        };
        let provider = OshProviderAdd {
            program: cfg.osh.program.display().to_string(),
            limit: Duration::from_secs(60),
        };
        let shell = GuidedShell::new(home.join(&cfg.osh.token_file));
        let places = Places::real();
        Ok(GuidedEnv {
            cfg,
            home: home.to_path_buf(),
            shell: Box::new(shell),
            probe: Arc::new(RealProbe),
            options,
            provider: Box::new(provider),
            server: Box::new(RealServer),
            claude: Box::new(RealClaude {
                places: places.clone(),
            }),
            precheck: Box::new(crate::claude_precheck::HostClaude {
                places: places.clone(),
                limit: Duration::from_secs(crate::claude_precheck::PRECHECK_SECS),
                temp_in: None,
            }),
            osh_install: osh_install_here(&places),
            claude_install: claude_install(),
            voice_setup: voice_setup(),
            voice_missing: {
                let home = home.to_path_buf();
                Box::new(move || crate::voice::cli::missing(&home))
            },
            ports: Box::new(port_holder::RealPorts::new(home)),
            osh_upgrade: {
                let places = places.clone();
                Box::new(move |osh| osh_upgrade_here(&places, osh))
            },
            places,
        })
    }
}

/// What the owner has to do before a step can pass.
#[derive(Debug, Clone, PartialEq)]
pub enum NeedsYou {
    /// `with` is what the setup runs to install it.
    InstallOsh {
        with: String,
    },
    /// The osh in use is older than millhouse needs. `with` is what `y` runs; `caveat`
    /// says when that will not replace the osh in use.
    UpgradeOsh {
        found: String,
        needed: String,
        path: String,
        with: String,
        caveat: Option<String>,
    },
    RunOshSetup {
        missing: String,
    },
    InstallClaude {
        with: String,
    },
    /// No `claude-code` provider: paste a token. `said` is what the pre-check of the last
    /// one pasted found (nothing was stored).
    ClaudeToken {
        said: Option<TokenSaid>,
    },
    OtherProviders {
        fix: String,
    },
    NotConnected {
        why: Option<String>,
    },
    /// Voice control lacks `missing`; `with` is what the setup runs to get it.
    SetUpVoice {
        missing: Vec<String>,
        with: String,
    },
    /// An older millhouse server still holds the port (its lock file may be gone): `y`
    /// stops it, when its pid is known, and starts the new one.
    OldServer {
        port: u16,
        pid: Option<u32>,
    },
    /// Another program holds the port: said as it is, millhouse leaves it alone.
    PortTaken {
        text: String,
    },
}

/// Why a pasted token was not stored: the pre-check's finding, said as it is.
#[derive(Debug, Clone, PartialEq)]
pub enum TokenSaid {
    /// Claude refused it: paste another.
    Refused(String),
    /// The check could not tell: `y` stores it anyway.
    Unchecked(String),
}

/// How a step stands. From `verify`, `Failed("")` means "not done yet".
#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    Passed { note: Option<String> },
    NeedsYou(NeedsYou),
    Failed(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Report {
    pub outcome: Outcome,
    pub ran: Vec<Ran>,
}

impl Report {
    fn bare(outcome: Outcome) -> Self {
        Report {
            outcome,
            ran: Vec::new(),
        }
    }
}

const PASSED: Outcome = Outcome::Passed { note: None };

fn not_yet() -> Outcome {
    Outcome::Failed(String::new())
}

/// A `Shell` that keeps a `Ran` for every call.
struct Recorder<'a> {
    inner: &'a dyn Shell,
    ran: RefCell<Vec<(Ran, u32)>>,
}

impl<'a> Recorder<'a> {
    fn new(inner: &'a dyn Shell) -> Self {
        Recorder {
            inner,
            ran: RefCell::new(Vec::new()),
        }
    }
    fn report(self, outcome: Outcome) -> Report {
        Report {
            outcome,
            ran: self
                .ran
                .into_inner()
                .into_iter()
                .map(|(mut r, n)| {
                    if n > 1 {
                        r.note = format!("{} (asked {n} times)", r.note).trim().to_string();
                    }
                    r
                })
                .collect(),
        }
    }
}

impl Shell for Recorder<'_> {
    fn run(&self, program: &Path, args: &[&str], interactive: bool) -> io::Result<Output> {
        let r = self.inner.run(program, args, interactive);
        // Only these two print nothing secret; `osh mcp token` prints the token.
        let shows_output = matches!(args, ["mcp", "status"] | ["doctor"] | ["--version"]);
        let note = match &r {
            Err(_) => "could not run".to_string(),
            Ok(o) => {
                let first = o
                    .stdout
                    .lines()
                    .map(str::trim)
                    .find(|l| !l.is_empty())
                    .filter(|_| shows_output);
                match first {
                    Some(l) => l.chars().take(80).collect(),
                    None if o.code == 0 => String::new(),
                    None if o.stderr.is_empty() => format!("exit {}", o.code),
                    None => format!("exit {}: {}", o.code, o.stderr),
                }
            }
        };
        let ran = Ran {
            cmd: format!("osh {}", args.join(" ")),
            note,
        };
        // The same ask with the same answer, again and again (the wait for the MCP server),
        // is one entry with a count.
        let mut all = self.ran.borrow_mut();
        match all.last_mut() {
            Some((last, n)) if *last == ran => *n += 1,
            _ => all.push((ran, 1)),
        }
        r
    }
}

/// Lets the checks' `SetupOpts` (which owns a `Box`) use the env's shared probe.
struct SharedProbe(Arc<dyn ServerProbe + Send + Sync>);

impl ServerProbe for SharedProbe {
    fn binary_modified(&self, program: &Path) -> Option<SystemTime> {
        self.0.binary_modified(program)
    }
    fn server_started(&self) -> Option<SystemTime> {
        self.0.server_started()
    }
}

/// The owner's `enter` on the step is the consent: no questions, no terminal.
fn consented<O>(env: &GuidedEnv<O>) -> SetupOpts {
    SetupOpts {
        yes: true,
        interactive: false,
        confirm: Box::new(|_| true),
        probe: Box::new(SharedProbe(env.probe.clone())),
        places: env.places.clone(),
        // The guided setup installs in its own pane, never through the checks.
        installer: Box::new(super::install::NoInstaller),
    }
}

/// A check's outcome: a failure's reason or what the owner must do is the step's failure.
fn outcome_of(c: &Check) -> Outcome {
    match &c.state {
        CheckState::Ok | CheckState::Fixed => PASSED,
        CheckState::NeedsYou => Outcome::Failed(c.fix.clone()),
        CheckState::Failed(why) => Outcome::Failed(why.clone()),
    }
}

/// Only looks: runs nothing that starts, sets or stops anything, and writes no file.
pub async fn verify<O: OptionsSource>(env: &GuidedEnv<O>, step: StepId) -> Report {
    match step {
        StepId::OshSandboxes => osh_sandboxes(env),
        StepId::OshMcp => verify_osh_mcp(env),
        StepId::Attachments => verify_attachments(env),
        StepId::ClaudeCode => claude_code(env),
        StepId::ClaudeAgents => claude_agents(env).await,
        StepId::MillhouseServer => Report::bare(if env.server.running(&env.home) {
            PASSED
        } else {
            match port_blocked(env) {
                Some(n) => Outcome::NeedsYou(n),
                None => not_yet(),
            }
        }),
        StepId::ConnectClaude => Report::bare(match env.claude.registered(&env.home) {
            Ok(true) => PASSED,
            Ok(false) => Outcome::NeedsYou(NeedsYou::NotConnected { why: None }),
            Err(e) => Outcome::NeedsYou(NeedsYou::NotConnected { why: Some(e) }),
        }),
        StepId::Voice => voice(env),
    }
}

/// Does the step's work (the owner said yes by pressing `enter` on it).
pub async fn act<O: OptionsSource>(env: &GuidedEnv<O>, step: StepId) -> Report {
    match step {
        // The screen runs `osh setup` in its pane; here it is only checked.
        StepId::OshSandboxes => osh_sandboxes(env),
        StepId::OshMcp => act_osh_mcp(env),
        StepId::Attachments => {
            let rec = Recorder::new(&*env.shell);
            let c = check_shares(&env.osh_cfg(), &env.home, &rec, &consented(env));
            rec.report(outcome_of(&c))
        }
        // The screen runs the install in its pane; here it is only checked.
        StepId::ClaudeCode => claude_code(env),
        StepId::ClaudeAgents => claude_agents(env).await,
        StepId::MillhouseServer => start_server(env, Vec::new()),
        StepId::ConnectClaude => Report::bare(match env.claude.add(&env.home) {
            Ok(_) => PASSED,
            Err(e) => Outcome::Failed(e),
        }),
        // The screen sets it up in its pane; here it is only checked.
        StepId::Voice => voice(env),
    }
}

/// What holds the server's port, when something does (a server of ours that holds the
/// serve lock is not asked about).
fn port_blocked<O>(env: &GuidedEnv<O>) -> Option<NeedsYou> {
    let port = env.cfg.port;
    match port_holder::inspect(&*env.ports, port) {
        Held::Free => None,
        Held::Millhouse { pid } => Some(NeedsYou::OldServer { port, pid }),
        held => Some(NeedsYou::PortTaken {
            text: port_holder::describe(&held, port, &env.home.join(crate::config::CONFIG_FILE))
                .unwrap_or_default(),
        }),
    }
}

/// Starts the server in the background, unless its port is held (then that is the
/// outcome, and nothing is started or stopped). `ran` is what was done before.
fn start_server<O>(env: &GuidedEnv<O>, mut ran: Vec<Ran>) -> Report {
    let serving = env.server.running(&env.home);
    if !serving && let Some(n) = port_blocked(env) {
        return Report {
            outcome: Outcome::NeedsYou(n),
            ran,
        };
    }
    let (outcome, note) = match env.server.start(&env.home) {
        Ok(()) => (PASSED, String::new()),
        // The start lost a race for the port: say who holds it.
        Err(r) => {
            let held = port_holder::address_in_use(&r)
                .then(|| port_blocked(env))
                .flatten();
            match held {
                Some(n) => (Outcome::NeedsYou(n), r),
                None => (Outcome::Failed(r.clone()), r),
            }
        }
    };
    ran.push(Ran {
        cmd: "millhouse serve --detach".into(),
        note,
    });
    Report { outcome, ran }
}

/// The owner's `y` on an older server: stops it (only a verified millhouse server is
/// signalled) and starts the new one.
pub async fn replace_old_server<O>(env: &GuidedEnv<O>) -> Report {
    use std::time::Duration;
    let stopped = port_holder::stop_old(
        &*env.ports,
        env.cfg.port,
        Duration::from_secs(10),
        Duration::from_secs(15),
        Duration::from_millis(100),
    );
    match stopped {
        Err(e) => Report {
            outcome: Outcome::Failed(e.clone()),
            ran: vec![Ran {
                cmd: "stop the older millhouse server".into(),
                note: e,
            }],
        },
        Ok(said) => start_server(
            env,
            vec![Ran {
                cmd: "stop the older millhouse server".into(),
                note: said,
            }],
        ),
    }
}

/// Pre-checks the pasted Claude token (this computer's `claude -p`, the token on a pipe;
/// skipped when `unchecked`, the owner's `y` after a check that could not tell), sends it
/// to osh (stdin only), then checks the step again. A provider that exists already gets
/// the token as its new credential (`provider update`). Refused, or a check that could not
/// tell, stores nothing and says why (`NeedsYou::ClaudeToken`'s `said`).
pub async fn store_claude_token<O: OptionsSource>(
    env: &GuidedEnv<O>,
    token: &str,
    unchecked: bool,
) -> Report {
    use crate::claude_precheck::Precheck;
    // osh trims what it reads, so osh's errors hold the trimmed token: redact that one.
    let token = token.trim();
    let mut ran = vec![];
    const PRE: &str = "claude -p (the pasted token's check)";
    let said = if unchecked {
        ran.push(Ran {
            cmd: PRE.into(),
            note: "skipped: you chose to store it anyway".into(),
        });
        None
    } else {
        match env.precheck.precheck(token).await {
            Precheck::Works => {
                ran.push(Ran {
                    cmd: PRE.into(),
                    note: "Claude accepted the token".into(),
                });
                None
            }
            Precheck::Refused(why) => Some(TokenSaid::Refused(format!(
                "this token was refused by Claude: {}",
                redact_line(&why, token)
            ))),
            Precheck::Unchecked(why) => Some(TokenSaid::Unchecked(format!(
                "could not check the token: {}",
                redact_line(&why, token)
            ))),
        }
    };
    if let Some(said) = said {
        let note = match &said {
            TokenSaid::Refused(s) | TokenSaid::Unchecked(s) => format!("{s}; nothing stored"),
        };
        ran.push(Ran {
            cmd: PRE.into(),
            note,
        });
        return Report {
            outcome: Outcome::NeedsYou(NeedsYou::ClaudeToken { said: Some(said) }),
            ran,
        };
    }
    let failure = match env.provider.add("claude-code", token) {
        Ok(()) => {
            ran.push(sent("add"));
            None
        }
        Err(e) => {
            let e = redact_line(&e, token);
            let exists = e.contains("already exists");
            ran.push(Ran {
                cmd: "osh mcp provider add claude-code".into(),
                note: e.clone(),
            });
            if exists {
                match env.provider.update("claude-code", token) {
                    Ok(()) => {
                        ran.push(sent("update"));
                        None
                    }
                    Err(e) => {
                        let e = redact_line(&e, token);
                        ran.push(Ran {
                            cmd: "osh mcp provider update claude-code".into(),
                            note: e.clone(),
                        });
                        Some(e)
                    }
                }
            } else {
                Some(e)
            }
        }
    };
    if let Some(why) = failure {
        return Report {
            outcome: Outcome::Failed(why),
            ran,
        };
    }
    let mut r = verify(env, StepId::ClaudeAgents).await;
    r.ran.splice(0..0, ran);
    r
}

fn sent(verb: &str) -> Ran {
    Ran {
        cmd: format!("osh mcp provider {verb} claude-code"),
        note: "token sent on stdin".into(),
    }
}

fn install_osh<O>(env: &GuidedEnv<O>) -> Outcome {
    Outcome::NeedsYou(NeedsYou::InstallOsh {
        with: env.osh_install.shown.clone(),
    })
}

/// The osh in use is `found`, older than millhouse needs.
fn upgrade_osh<O>(env: &GuidedEnv<O>, found: crate::setup::osh_version::OshVersion) -> NeedsYou {
    let osh = env
        .places
        .find(&env.cfg.osh.program)
        .unwrap_or_else(|| env.osh_program());
    let up = (env.osh_upgrade)(&osh);
    NeedsYou::UpgradeOsh {
        found: found.to_string(),
        needed: crate::setup::osh_version::MIN_OSH.to_string(),
        path: osh.display().to_string(),
        with: up.command.shown,
        caveat: up.caveat,
    }
}

fn osh_sandboxes<O>(env: &GuidedEnv<O>) -> Report {
    if resolve_program(&env.cfg.osh.program, &env.places).is_none() {
        return Report::bare(install_osh(env));
    }
    let rec = Recorder::new(&*env.shell);
    let mut note = None;
    match osh_age(&env.osh_program(), &rec) {
        OshAge::Older(v) => return rec.report(Outcome::NeedsYou(upgrade_osh(env, v))),
        OshAge::Unknown(why) => note = Some(unknown_note(&why)),
        OshAge::Current(_) => {}
    }
    let outcome = match osh_doctor(&env.osh_cfg(), &rec) {
        Ok(None) => Outcome::Passed { note },
        Ok(Some(missing)) => Outcome::NeedsYou(NeedsYou::RunOshSetup { missing }),
        // Gone between the lookup and the call.
        Err(e) if e.starts_with("osh is not installed") => install_osh(env),
        Err(e) => Outcome::Failed(e),
    };
    rec.report(outcome)
}

/// `claude` is on `PATH` or where its installer puts it (`~/.local/bin`).
fn claude_code<O>(env: &GuidedEnv<O>) -> Report {
    Report::bare(match env.claude_program() {
        Some(_) => PASSED,
        None => Outcome::NeedsYou(NeedsYou::InstallClaude {
            with: env.claude_install.shown.clone(),
        }),
    })
}

fn voice<O>(env: &GuidedEnv<O>) -> Report {
    let missing = (env.voice_missing)();
    Report::bare(if missing.is_empty() {
        PASSED
    } else {
        Outcome::NeedsYou(NeedsYou::SetUpVoice {
            missing,
            with: env.voice_setup.shown.clone(),
        })
    })
}

/// On, not older than the installed osh, and its token saved in a good file. Off, older
/// (osh was upgraded since it started) or no good token file is "not yet": `act` starts
/// or restarts it and saves the token. An osh error is the failure, shown as it is.
fn verify_osh_mcp<O>(env: &GuidedEnv<O>) -> Report {
    let rec = Recorder::new(&*env.shell);
    let outcome = match server_state(&env.osh_cfg(), &rec) {
        Err(e) => Outcome::Failed(e),
        Ok(true) if server_older_than_osh(env) => not_yet(),
        Ok(true) if token_file_good(&env.home.join(&env.cfg.osh.token_file)) => PASSED,
        Ok(_) => not_yet(),
    };
    rec.report(outcome)
}

/// The running osh MCP server started before the installed osh binary was written (the
/// test `check_server_age` makes, without restarting anything). Unknown is not older.
fn server_older_than_osh<O>(env: &GuidedEnv<O>) -> bool {
    match (
        env.probe.binary_modified(&env.osh_program()),
        env.probe.server_started(),
    ) {
        (Some(binary), Some(started)) => started < binary,
        _ => false,
    }
}

/// Today's `osh_server`, `osh_server_age` and `osh_token` checks; the first that is not
/// fine is the step's failure.
fn act_osh_mcp<O>(env: &GuidedEnv<O>) -> Report {
    let rec = Recorder::new(&*env.shell);
    let opts = consented(env);
    let cfg = env.osh_cfg();
    let server = check_server(&cfg, &rec, &opts);
    if outcome_of(&server) != PASSED {
        return rec.report(outcome_of(&server));
    }
    // A server just started runs the installed osh: only one already on can be old.
    if server.state == CheckState::Ok
        && let Some(age) = check_server_age(&cfg, &rec, &opts)
        && outcome_of(&age) != PASSED
    {
        return rec.report(outcome_of(&age));
    }
    let token = check_token(&cfg, &env.home, &rec);
    rec.report(outcome_of(&token))
}

/// osh may share, and the shares folder is one of its roots.
fn verify_attachments<O>(env: &GuidedEnv<O>) -> Report {
    let rec = Recorder::new(&*env.shell);
    let osh = env.osh_program();
    let get = |key: &str| -> Option<String> {
        rec.run(&osh, &["config", "get", key], false)
            .ok()
            .filter(|o| o.code == 0)
            .map(|o| o.stdout)
    };
    let dir = shares_dir(&env.home).display().to_string();
    let done = get("mcp.allow_share").is_some_and(|s| s.trim() == "true")
        && get("mcp.share_roots").is_some_and(|s| s.trim().split(':').any(|r| r == dir));
    rec.report(if done { PASSED } else { not_yet() })
}

/// The providers the contexts want, from osh's own list. An image not built yet is a
/// note: osh builds it on the first run.
async fn claude_agents<O: OptionsSource>(env: &GuidedEnv<O>) -> Report {
    let v = match env.options.sandbox_options().await {
        Ok(v) => v,
        Err(e) => return Report::bare(Outcome::Failed(e.to_string())),
    };
    let (need, unknown) = missing_providers(&v, &env.cfg);
    if need.iter().any(|p| p == "claude-code") {
        return Report::bare(Outcome::NeedsYou(NeedsYou::ClaudeToken { said: None }));
    }
    if !need.is_empty() || !unknown.is_empty() {
        return Report::bare(Outcome::NeedsYou(NeedsYou::OtherProviders {
            fix: provider_fix(
                &need,
                &unknown,
                &env.places.locate(Path::new("claude")).display().to_string(),
            ),
        }));
    }
    let (_, unbuilt) = image_problems(&v, &env.cfg);
    let note = (!unbuilt.is_empty()).then(|| {
        format!(
            "{} not built yet: osh builds it on the first run",
            unbuilt.join(", ")
        )
    });
    Report::bare(Outcome::Passed { note })
}

#[cfg(test)]
mod tests;
