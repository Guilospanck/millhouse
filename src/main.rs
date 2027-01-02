use clap::{Parser, Subcommand};
use millhouse::config::{self, Config};
use millhouse::http;
use millhouse::mcp::HostPaths;
use millhouse::mcp_admin::{self, api_request};
use millhouse::playbooks;
use millhouse::projects::PROJECTS_DIR;
use millhouse::runner;
use millhouse::runner_state::RunnerStatus;
use millhouse::server_check::{self, RealServerOps};
use millhouse::setup::{
    RealOptions, RealProbe, RealShell, SetupOpts, all_clear, render, run_setup,
};
use millhouse::setup_state::{
    Missing, Need, SetupState, StepId, StepResult, finish_question, moved_aside_text,
    not_finished_line, not_finished_text, quick_check, record, record_checks,
};
use millhouse::stop::OSH_NOTE;
use millhouse::store::Store;
use millhouse::ticket_id::TicketId;
use millhouse::tui::client::{server_port, server_token};
use millhouse::tui::setup::model::Then;
use millhouse::tui::setup::run::{GuidedEnd, run_guided};
use millhouse::watch;
use std::io::{IsTerminal, Write};
use std::net::{Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::time::Duration;
use tokio::sync::broadcast;

#[derive(Parser)]
#[command(
    name = "millhouse",
    version,
    about = "Agent-first ticketing: Markdown tickets, MCP, board"
)]
struct Cli {
    /// Without one: the guided setup when it is not finished, then the terminal app.
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum VoiceCmd {
    /// Install what voice control needs: whisper.cpp and the speech model.
    Setup {
        /// Do not ask before installing and downloading.
        #[arg(long)]
        yes: bool,
    },
    /// Show what is there and what is missing.
    Status,
    /// Listen once and print what would be done. Nothing is run.
    Try {
        /// Read this WAV file (16 kHz) in place of the microphone.
        #[arg(long, value_name = "PATH", conflicts_with = "text")]
        file: Option<PathBuf>,
        /// Take this text in place of speech.
        #[arg(long)]
        text: Option<String>,
    },
}

#[derive(Subcommand)]
enum Command {
    /// Serve the board, its API and the MCP endpoint on 127.0.0.1.
    Serve {
        /// Folder holding the ticket files (required on first run, then saved).
        #[arg(long, value_name = "PATH")]
        tickets_dir: Option<PathBuf>,
        /// Start the server in the background (log in `<home>/serve.log`) and print JSON.
        #[arg(long, conflicts_with = "detached")]
        detach: bool,
        /// With `--detach`: first stop an older millhouse server that holds the port
        /// without its lock file (only a process whose command is a millhouse server is
        /// stopped; another program on the port is named and left alone).
        #[arg(long, requires = "detach")]
        replace: bool,
        /// What `--detach` runs: like `serve`, but the `board:` line has no token.
        #[arg(long, hide = true)]
        detached: bool,
    },
    /// Check the prerequisites (osh, tokens, providers) and fix what can be fixed.
    Setup {
        /// Do not ask before starting osh's MCP server or changing osh settings.
        #[arg(long)]
        yes: bool,
        /// Folder holding the ticket files (required on first run, then saved).
        #[arg(long, value_name = "PATH")]
        tickets_dir: Option<PathBuf>,
    },
    /// Answer the question of a ticket that waits in needs_you (asks the running server).
    Answer {
        /// Full ticket name, e.g. bob/T-0007.
        ticket_id: String,
        /// The answer, 1 to 4000 characters.
        text: String,
    },
    /// Move a backlog ticket to another project, where it gets that project's next
    /// number (asks the running server).
    Move {
        /// Full ticket name, e.g. bob/T-0007.
        ticket_id: String,
        /// The registered project to move it to.
        project: String,
    },
    /// List, create or add projects (asks the running server).
    Project {
        #[command(subcommand)]
        command: ProjectCmd,
    },
    /// Add a context to this computer's config (asks the running server; no restart).
    Context {
        #[command(subcommand)]
        command: ContextCmd,
    },
    /// Open the terminal app (asks the running server).
    Tui {
        /// Show the board of this computer from `computers.toml` (default: this computer).
        #[arg(long, value_name = "NAME")]
        computer: Option<String>,
    },
    /// Open the board in the browser (the link carries the token); --print prints the link instead.
    Web {
        #[arg(long)]
        print: bool,
    },
    /// Print the live feed of a ticket (asks the running server).
    Follow {
        /// Full ticket name, e.g. bob/T-0007.
        ticket_id: String,
        /// Show only this agent: 0 is the main agent, 1 the first sub-agent, and so on.
        #[arg(long)]
        agent: Option<usize>,
    },
    /// Voice control of the terminal app: set it up, or try what it understands.
    Voice {
        #[command(subcommand)]
        command: VoiceCmd,
    },
    /// Registration and state of the MCP server (`status`, `add`, `remove`, `headers`).
    Mcp {
        /// The `claude` program to run (default: found on PATH).
        #[arg(long, global = true, value_name = "PROGRAM", default_value = "claude")]
        claude: String,
        /// The `osh` program to run (default: found on PATH).
        #[arg(long, global = true, value_name = "PROGRAM", default_value = "osh")]
        osh: String,
        #[command(subcommand)]
        command: McpCmd,
    },
    /// Stop the running server: asks it to shut down, then SIGTERM after 10 s, SIGKILL 5 s later.
    ///
    /// Prints `not running` when no server holds the lock. After a stop it prints:
    /// agents running in osh keep running (their sandboxes and tmux sessions were not stopped)
    Stop,
    /// Stop the server, delete millhouse's data and start the server again (an empty board).
    ///
    /// Deletes the ticket files and attachment folders in `tickets_dir` (nothing else there)
    /// and, in the config folder, `projects/`, `runs/`, `runner-state.json`, `usage.json`,
    /// `tui.toml`, `github-tokens.toml` and `serve.log`. Keeps `config.toml`, `token`,
    /// `playbooks/`, `osh-token`, `osh-sync-cwd/`, `shares/`, `setup-state.json` and the ticket id counter.
    /// Asks you to type `reset` first. Agents running in osh keep running (their sandboxes
    /// and tmux sessions are not stopped).
    Reset {
        /// Do not ask (needed when stdin is not a terminal).
        #[arg(long)]
        yes: bool,
    },
    /// Inspect playbooks.
    Playbook {
        #[command(subcommand)]
        command: PlaybookCmd,
    },
    /// Show what is active and where (read-only): version, folders, server, osh, claude and
    /// the other computers. Each outside call has a short limit and a failure is that
    /// line's state. Tokens are never shown, only where their files are.
    Info {
        /// Print one JSON object instead of lines.
        #[arg(long)]
        json: bool,
    },
    /// List, add or remove the other computers whose board can be shown
    /// (`<home>/computers.toml`).
    Computers {
        #[command(subcommand)]
        command: ComputersCmd,
    },
}

#[derive(Subcommand)]
enum ComputersCmd {
    /// List the computers: this computer first, then those of computers.toml.
    List,
    /// Check a computer over ssh (key login, `millhouse` there, its token), then add it.
    /// A failed check saves nothing unless `--anyway` is given.
    Add {
        /// The name shown in the app: 1 to 64 letters, digits, spaces, . _ or -.
        name: String,
        /// The ssh target: user@host, host, or a Host from ~/.ssh/config.
        ssh: String,
        /// The `millhouse` program there (default: found on its PATH).
        #[arg(long, value_name = "PATH")]
        millhouse: Option<String>,
        /// The `osh` program there (default: found on its PATH).
        #[arg(long, value_name = "PATH")]
        osh: Option<String>,
        /// The `claude` program there (default: found on its PATH).
        #[arg(long, value_name = "PATH")]
        claude: Option<String>,
        /// Save the computer even when the check fails.
        #[arg(long)]
        anyway: bool,
    },
    /// Remove a computer from computers.toml (its tickets and server there are untouched).
    Remove { name: String },
}

#[derive(Subcommand)]
enum ContextCmd {
    /// Write `[contexts.<name>]` into config.toml, keeping the rest of the file.
    Add {
        #[arg(value_parser = ["personal", "work"])]
        name: String,
        /// The clone URL with {project} where the project name goes, for example
        /// https://github.com/<owner>/{project}.git.
        #[arg(long, value_name = "URL")]
        repo_url_template: String,
    },
}

#[derive(Subcommand)]
enum ProjectCmd {
    /// List the projects with their ticket counts.
    List,
    /// Create a GitHub repository and a project, and queue its first ticket.
    New {
        /// Project name: 1 to 100 of A-Z a-z 0-9 . _ -, not starting with . or -.
        name: String,
        #[arg(long, value_parser = ["personal", "work"])]
        context: String,
        /// What the project is, 1 to 4000 characters.
        #[arg(long)]
        description: String,
        /// Make the repository public (default: private).
        #[arg(long)]
        public: bool,
    },
    /// Register a repository that already exists.
    Add {
        name: String,
        #[arg(long, value_parser = ["personal", "work"])]
        context: String,
        #[arg(long)]
        repo_url: Option<String>,
        #[arg(long)]
        description: Option<String>,
    },
    /// Remove a project: stops its agents and deletes its tickets, its osh sandbox, saved
    /// runs and osh's copy of its GitHub token (the GitHub repo is kept). Asks you to type
    /// the name first.
    Remove {
        name: String,
        /// Do not ask (needed when stdin is not a terminal).
        #[arg(long)]
        yes: bool,
    },
}

#[derive(Subcommand)]
enum McpCmd {
    /// State of the millhouse server, of its registration with claude, and of osh's MCP server.
    Status {
        /// Print one JSON object (the only format a program should read).
        #[arg(long)]
        json: bool,
    },
    /// Register the server with claude (user scope; claude gets a helper, not the token).
    Add,
    /// Remove the registration (user scope) from claude.
    Remove,
    /// Print `{"Authorization":"Bearer <token>"}`; what claude runs as `headersHelper`.
    Headers {
        /// The millhouse home (default: the usual one).
        #[arg(long, value_name = "PATH")]
        home: Option<PathBuf>,
    },
}

#[derive(Subcommand)]
enum PlaybookCmd {
    /// Print a project's playbook file and the steps the runner would run: give a ticket
    /// (its project is used) or `--project`.
    #[command(group(clap::ArgGroup::new("target").required(true).args(["ticket_id", "project"])))]
    Show {
        /// Full ticket name, e.g. bob/T-0007.
        ticket_id: Option<String>,
        /// Project name, instead of a ticket.
        #[arg(long, value_name = "NAME")]
        project: Option<String>,
        /// Folder holding the ticket files (only needed when there is no config yet).
        #[arg(long, value_name = "PATH")]
        tickets_dir: Option<PathBuf>,
    },
}

/// Ask y/N on the terminal; "no" when stdin is not one.
fn ask(question: &str) -> bool {
    if !std::io::stdin().is_terminal() {
        return false;
    }
    print!("{question} [y/N] ");
    let _ = std::io::stdout().flush();
    let mut line = String::new();
    std::io::stdin().read_line(&mut line).is_ok() && matches!(line.trim(), "y" | "Y" | "yes")
}

/// Which setup steps a command needs done before it runs; `None`: it runs regardless.
/// `serve` needs only the steps before the server step (that step is starting it), so
/// the guided setup's own `serve --detach` never loops.
fn need_of(c: Option<&Command>) -> Option<Need> {
    match c {
        None
        | Some(
            Command::Tui { .. }
            | Command::Web { .. }
            | Command::Answer { .. }
            | Command::Move { .. }
            | Command::Project { .. }
            | Command::Context { .. }
            | Command::Follow { .. }
            | Command::Computers { .. }
            | Command::Mcp {
                command: McpCmd::Add,
                ..
            },
        ) => Some(Need::All),
        Some(Command::Serve {
            detached: false, ..
        }) => Some(Need::BeforeServer),
        Some(
            Command::Serve { detached: true, .. }
            | Command::Setup { .. }
            | Command::Voice { .. }
            | Command::Stop
            | Command::Reset { .. }
            | Command::Playbook { .. }
            | Command::Info { .. }
            | Command::Mcp {
                command: McpCmd::Status { .. } | McpCmd::Remove | McpCmd::Headers { .. },
                ..
            },
        ) => None,
    }
}

/// What the guided setup's done screen leads to for this command.
fn then_of(c: Option<&Command>) -> Then {
    match c {
        None | Some(Command::Tui { .. } | Command::Web { .. }) => Then::OpenBoard,
        Some(_) => Then::Continue,
    }
}

/// Both stdin and stdout are terminals.
fn interactive() -> bool {
    std::io::stdin().is_terminal() && std::io::stdout().is_terminal()
}

/// Ask `question` (it carries its own `[Y/n]`); empty, `y` and `yes` are yes.
fn ask_yes(question: &str) -> bool {
    print!("{question}");
    let _ = std::io::stdout().flush();
    let mut line = String::new();
    if std::io::stdin().read_line(&mut line).unwrap_or(0) == 0 {
        // End of input is no answer.
        return false;
    }
    matches!(line.trim().to_ascii_lowercase().as_str(), "" | "y" | "yes")
}

/// What the gate needs from the world; tests script it.
trait GateIo {
    /// The quick check, now.
    fn check(&self, need: Need) -> Option<Missing>;
    fn interactive(&self) -> bool;
    /// Ask a `[Y/n]` question.
    fn ask(&mut self, question: &str) -> bool;
    /// No step was ever recorded (a first run).
    fn fresh(&self) -> bool;
    async fn guided(&mut self, start: Option<StepId>, then: Then) -> std::io::Result<GuidedEnd>;
}

/// The gate on the real terminal and home.
struct RealGate<'a> {
    home: &'a Path,
    /// For a command with no signal handling of its own: started before the guided setup.
    exit_on_signal: Option<ExitOnSignal>,
}

impl GateIo for RealGate<'_> {
    fn check(&self, need: Need) -> Option<Missing> {
        quick_check(self.home, need, &millhouse::programs::Places::real())
    }
    fn interactive(&self) -> bool {
        interactive()
    }
    fn ask(&mut self, question: &str) -> bool {
        ask_yes(question)
    }
    fn fresh(&self) -> bool {
        SetupState::load(self.home).steps.is_empty()
    }
    async fn guided(&mut self, start: Option<StepId>, then: Then) -> std::io::Result<GuidedEnd> {
        if let Some(e) = &mut self.exit_on_signal {
            e.listen();
        }
        run_guided(self.home, None, start, then).await
    }
}

/// How a command got past the gate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Gated {
    /// Setup was already done.
    Passed,
    /// The guided setup ran (and setup is done now).
    AfterGuided,
}

/// The quick check before a command. Missing a step, in a terminal, the owner may finish
/// setup now: plain `millhouse` (`plain`) opens the guided setup at once (on its welcome
/// screen on a first run), every other command asks first. Any other way it says what is
/// missing and fails.
///
/// A signal during the guided setup ends the command with 128 + the signal, before
/// anything is checked again. Without a terminal the missing step is said with
/// `headless` (one line for `serve --detach`, which another computer's board runs over ssh).
async fn gate<G: GateIo>(
    io: &mut G,
    need: Need,
    then: Then,
    plain: bool,
    headless: fn(&Missing) -> String,
) -> Result<Gated, ExitCode> {
    let Some(mut m) = io.check(need) else {
        return Ok(Gated::Passed);
    };
    if !io.interactive() {
        eprintln!("{}", headless(&m));
        return Err(ExitCode::FAILURE);
    }
    if plain || io.ask(&finish_question(&m)) {
        let start = if plain && io.fresh() {
            None
        } else {
            Some(m.step)
        };
        match io.guided(start, then).await {
            Ok(GuidedEnd::Done) => return Ok(Gated::AfterGuided),
            Ok(GuidedEnd::Signalled(sig)) => return Err(signal_exit(sig)),
            Ok(GuidedEnd::Quit) => {}
            Err(e) => eprintln!("millhouse: {e}"),
        }
        // Quitting runs nothing; it says what is missing now, not before the setup. Quit
        // with every needed step done (on the optional last one, say) is done.
        match io.check(need) {
            None => return Ok(Gated::AfterGuided),
            Some(now) => m = now,
        }
    }
    eprintln!("{}", not_finished_text(&m));
    Err(ExitCode::FAILURE)
}

/// Whether plain `millhouse` offers voice control now: once, to an owner whose setup was
/// done before there was such a step (an upgrade). Not over ssh, where the microphone is
/// another computer's. Voice control that is there already is only noted.
fn offers_voice(home: &Path, ssh: bool, missing: impl FnOnce() -> Vec<String>) -> bool {
    if ssh || SetupState::load(home).steps.contains_key(&StepId::Voice) {
        return false;
    }
    if !missing().is_empty() {
        return true;
    }
    let done = StepResult::Passed {
        at: time::OffsetDateTime::now_utc(),
    };
    if let Err(e) = record(home, StepId::Voice, Some(done)) {
        eprintln!("millhouse: could not save the setup state: {e}");
    }
    false
}

/// A foreground `serve` whose gate ran the guided setup finds the server already running:
/// the setup's last step started it in the background. Says so instead of failing on the
/// serve lock. `running` (the server's port, when it runs) is asked only for that command.
fn serving_in_background(
    c: Option<&Command>,
    gated: Gated,
    running: impl FnOnce() -> Option<Option<u16>>,
) -> Option<String> {
    let foreground = matches!(
        c,
        Some(Command::Serve {
            detach: false,
            detached: false,
            ..
        })
    );
    if !foreground || gated != Gated::AfterGuided {
        return None;
    }
    let port = running()?;
    let at = port.map(|p| format!(" (port {p})")).unwrap_or_default();
    Some(format!(
        "the millhouse server is already running in the background{at}; \
         to run it in this terminal: millhouse stop, then millhouse serve"
    ))
}

/// Commands that take SIGINT/SIGTERM/SIGHUP themselves: the board (it restores the
/// terminal first), the server (it kills its tunnels first) and `computers` (`add` drops
/// its ssh check on SIGINT, which kills the ssh process group).
fn own_signals(c: Option<&Command>) -> bool {
    matches!(
        c,
        None | Some(Command::Tui { .. } | Command::Serve { .. } | Command::Computers { .. })
    )
}

/// The exit code a shell gives a process ended by `signal`.
fn signal_exit_code(signal: i32) -> i32 {
    128 + signal
}

/// [`signal_exit_code`] as this process's exit.
fn signal_exit(signal: i32) -> ExitCode {
    ExitCode::from(u8::try_from(signal_exit_code(signal)).unwrap_or(u8::MAX))
}

/// What a command whose gate cannot ask says about the missing step: `serve --detach`
/// gives one line with the exact command (another computer's board shows only the first
/// line of what it printed), the others today's text.
fn headless_text(c: Option<&Command>) -> fn(&Missing) -> String {
    match c {
        Some(Command::Serve { detach: true, .. }) => not_finished_line,
        _ => not_finished_text,
    }
}

/// The guided setup takes SIGINT, SIGTERM and SIGHUP with tokio, which never gives them
/// back their default (ending the process). For a command that goes on after it and has no
/// handling of its own (`follow` streams until stopped), this ends the process on them as
/// the default would, from a thread with its own small runtime.
///
/// It listens from before the guided setup starts, so no signal falls between the setup's
/// handlers and this one; until [`ExitOnSignal::arm`] it only notes the signal (the setup
/// quits on it itself), and `arm` ends the process on a noted one.
struct ExitOnSignal {
    armed: Arc<AtomicBool>,
    /// The first signal seen, 0 for none.
    seen: Arc<AtomicI32>,
    listening: bool,
    /// Ends the process with the code it is given (tests put a recorder here).
    exit: Arc<dyn Fn(i32) + Send + Sync>,
}

impl Default for ExitOnSignal {
    fn default() -> Self {
        ExitOnSignal {
            armed: Arc::default(),
            seen: Arc::default(),
            listening: false,
            exit: Arc::new(|code| std::process::exit(code)),
        }
    }
}

impl ExitOnSignal {
    fn listen(&mut self) {
        self.listen_to(&[libc::SIGINT, libc::SIGTERM, libc::SIGHUP]);
    }

    /// [`Self::listen`] for the signals `signals` (tests use one nobody else sends).
    fn listen_to(&mut self, signals: &[i32]) {
        if self.listening {
            return;
        }
        self.listening = true;
        let (armed, seen, exit) = (self.armed.clone(), self.seen.clone(), self.exit.clone());
        let signals = signals.to_vec();
        let (ready_tx, ready) = std::sync::mpsc::channel::<()>();
        let _ = std::thread::Builder::new()
            .name("signals".into())
            .spawn(move || {
                let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                else {
                    return;
                };
                rt.block_on(async {
                    use tokio::signal::unix::{SignalKind, signal};
                    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<i32>();
                    for sig in signals {
                        let Ok(mut s) = signal(SignalKind::from_raw(sig)) else {
                            return;
                        };
                        let tx = tx.clone();
                        tokio::spawn(async move {
                            while s.recv().await.is_some() {
                                if tx.send(sig).is_err() {
                                    break;
                                }
                            }
                        });
                    }
                    drop(ready_tx);
                    while let Some(sig) = rx.recv().await {
                        let _ = seen.compare_exchange(0, sig, Ordering::SeqCst, Ordering::SeqCst);
                        if armed.load(Ordering::SeqCst) {
                            exit(signal_exit_code(sig));
                        }
                    }
                });
            });
        // Registered before the setup's own handlers (the thread drops `ready_tx` then, or
        // on its way out when it could not register).
        let _ = ready.recv();
    }

    /// From now on a signal ends the process; one seen before ends it now. (A signal
    /// during the guided setup already ended the command at the gate; this covers one
    /// that came between the setup's end and here.)
    fn arm(&self) {
        self.armed.store(true, Ordering::SeqCst);
        let sig = self.seen.load(Ordering::SeqCst);
        if sig != 0 {
            (self.exit)(signal_exit_code(sig));
        }
    }
}

/// Start the server in the background when it is not running, restart it when it is an
/// older build without `/api/overview`, and say so.
fn ensure_server(home: &Path) -> Result<(), String> {
    if let Some(line) = server_check::ensure_current(&RealServerOps { home })? {
        eprintln!("{line}");
    }
    Ok(())
}

/// The board's link with the token in its `#token=` part (never sent to the server).
fn board_link(port: u16, token: &str) -> String {
    format!("http://127.0.0.1:{port}/#token={token}")
}

/// The AppleScript that opens `link` in the default browser.
fn open_script(link: &str) -> String {
    format!("open location \"{link}\"\n")
}

const NO_BROWSER: &str = "could not open a browser without putting the token on a command line; run: millhouse web --print";

/// Open `link` in the default browser. The link carries the board token, so it never is an
/// argument (other users can read command lines): on macOS it goes to `osascript` on stdin,
/// elsewhere into a page only the owner can read, which `xdg-open` opens and which leads on.
fn open_in_browser(link: &str) -> Result<(), String> {
    if !cfg!(target_os = "macos") {
        // not in a hidden folder: a browser installed as a snap cannot read those
        let dir = std::env::var_os("HOME").ok_or(NO_BROWSER)?;
        return open_page(link, Path::new(&dir), "xdg-open", PAGE_STAYS);
    }
    match millhouse::exec::run_limited_stdin(
        "osascript",
        &["-".to_string()],
        open_script(link).as_bytes(),
        Duration::from_secs(10),
    ) {
        Ok(c) if c.code == Some(0) && !c.timed_out => Ok(()),
        _ => Err(NO_BROWSER.into()),
    }
}

/// How long the page that leads to the board is there for the browser to read.
const PAGE_STAYS: Duration = Duration::from_secs(10);

/// Write a page in `dir` that leads to `link`, open it with `opener`, and take it away again.
fn open_page(link: &str, dir: &Path, opener: &str, stays: Duration) -> Result<(), String> {
    use std::io::Write;
    use std::process::{Command, Stdio};
    // readable by the owner only, and gone when this returns
    let mut page = tempfile::Builder::new()
        .prefix("millhouse-board-")
        .suffix(".html")
        .tempfile_in(dir)
        .map_err(|e| format!("{NO_BROWSER} ({e})"))?;
    writeln!(
        page,
        "<!doctype html><meta charset=utf-8><title>millhouse</title><script>location.replace(\"{link}\")</script>"
    )
    .and_then(|()| page.flush())
    .map_err(|e| format!("{NO_BROWSER} ({e})"))?;
    let mut child = Command::new(opener)
        .arg(page.path())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| format!("{opener} was not found; run: millhouse web --print"))?;
    let end = std::time::Instant::now() + stays;
    while std::time::Instant::now() < end {
        // some openers stay until the browser is closed: only a failure ends this early
        if let Ok(Some(st)) = child.try_wait()
            && !st.success()
        {
            return Err(NO_BROWSER.into());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    Ok(())
}

/// Start the server when needed (a failure is printed; the board shows the server off and
/// `S` starts it), then open the terminal app.
async fn open_board(home: &Path) -> std::io::Result<ExitCode> {
    if let Err(e) = ensure_server(home) {
        eprintln!("millhouse: {e}");
    }
    millhouse::tui::run::run(None).await
}

async fn web(home: &Path, print: bool) -> std::io::Result<ExitCode> {
    if let Err(e) = ensure_server(home) {
        eprintln!("millhouse: {e}");
        return Ok(ExitCode::FAILURE);
    }
    let port = server_port(home)?;
    // The same characters `mcp headers` allows: nothing that could break out of the
    // script's quotes. The error names the token file, never the token.
    let token = mcp_admin::plain_token(home)?;
    let link = board_link(port, &token);
    if print {
        println!("{link}");
        return Ok(ExitCode::SUCCESS);
    }
    match open_in_browser(&link) {
        Ok(()) => {
            println!("opened the board: http://127.0.0.1:{port}/");
            Ok(ExitCode::SUCCESS)
        }
        Err(e) => {
            eprintln!("millhouse: {e}");
            Ok(ExitCode::FAILURE)
        }
    }
}

async fn setup(yes: bool, tickets_dir: Option<PathBuf>) -> std::io::Result<ExitCode> {
    let home = config::default_home()?;
    if !yes && interactive() {
        return match run_guided(&home, tickets_dir, None, Then::OpenBoard).await? {
            GuidedEnd::Done => open_board(&home).await,
            GuidedEnd::Signalled(sig) => Ok(signal_exit(sig)),
            GuidedEnd::Quit => Ok(
                if quick_check(&home, Need::All, &millhouse::programs::Places::real()).is_none() {
                    ExitCode::SUCCESS
                } else {
                    ExitCode::FAILURE
                },
            ),
        };
    }
    let cfg = Config::load_or_init(&home, tickets_dir)?;
    let opts = SetupOpts {
        yes,
        confirm: Box::new(ask),
        interactive: std::io::stdin().is_terminal(),
        probe: Box::new(RealProbe),
        places: millhouse::programs::Places::real(),
        installer: Box::new(millhouse::setup::install::RealInstaller),
    };
    let options = RealOptions {
        url: cfg.osh.url.clone(),
        token_file: home.join(&cfg.osh.token_file),
    };
    let checks = run_setup(&cfg, &home, &RealShell, &opts, &options).await;
    print!("{}", render(&checks));
    match record_checks(&home, &checks, time::OffsetDateTime::now_utc()) {
        Ok(None) => {}
        Ok(Some(aside)) => eprintln!("millhouse: {}", moved_aside_text(&aside)),
        Err(e) => eprintln!("millhouse: could not save the setup state: {e}"),
    }
    // Not got here: a server has no use for the download.
    if !millhouse::voice::cli::missing(&home).is_empty() {
        println!("voice control (optional): not set up; run: millhouse voice setup");
    }
    Ok(if all_clear(&checks) {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

/// Read-only: writes nothing, creates nothing. Reads `config.toml` when there is one
/// (`load_or_init` only writes when it is missing); without it, defaults apply and the
/// tickets folder is the given one or `<home>/tickets`.
fn playbook_show(
    id: Option<&str>,
    project: Option<&str>,
    tickets_dir: Option<PathBuf>,
) -> std::io::Result<ExitCode> {
    let home = config::default_home()?;
    let projects = millhouse::projects::project_names(&home.join(PROJECTS_DIR))?;
    let configured = home.join("config.toml").exists();
    let registered = |p: &str| projects.iter().find(|n| n.eq_ignore_ascii_case(p)).cloned();
    let no_project = |p: &str| std::io::Error::other(format!("no project named {p:?}"));
    let project = match (id, project) {
        (_, Some(p)) => Some(registered(p).ok_or_else(|| no_project(p))?),
        (Some(id), None) => {
            let (dir, max_bytes) = if configured {
                let cfg = Config::load_or_init(&home, tickets_dir)?;
                (cfg.tickets_dir.clone(), cfg.max_attachment_bytes())
            } else {
                let dir = tickets_dir.unwrap_or_else(|| home.join(config::DEFAULT_TICKETS_DIR));
                (std::path::absolute(dir)?, 25 * 1024 * 1024)
            };
            // `Store::open` creates a missing folder; showing must not.
            if !dir.is_dir() {
                return Err(std::io::Error::other(format!(
                    "tickets folder {} does not exist",
                    dir.display()
                )));
            }
            let store = Store::open(dir, home.join(config::TICKET_NUMBERS_FILE), max_bytes)?
                .with_projects_dir(home.join(PROJECTS_DIR));
            let ticket_project = store
                .get(id)
                .map_err(|e| std::io::Error::other(e.to_string()))?
                .project;
            match ticket_project {
                // With a config, the project must be registered; the registered
                // spelling names the file. Without one, only a valid name is needed.
                Some(p) if configured => Some(registered(&p).ok_or_else(|| no_project(&p))?),
                p => p,
            }
        }
        (None, None) => None,
    };
    let pb_dir = home.join(runner::PLAYBOOKS_DIR);
    let file = match &project {
        Some(p) => playbooks::load_project(&pb_dir, p).map_err(std::io::Error::other)?,
        None => None,
    };
    print!(
        "{}",
        playbooks::describe(&playbooks::selection(file.as_ref()))
    );
    // A file for a name that is no registered project is never read; say so.
    let mut ignored: Vec<String> = std::fs::read_dir(&pb_dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| e.file_name().to_str().map(String::from))
        .filter(|n| {
            n.strip_suffix(".toml")
                .is_some_and(|stem| !projects.iter().any(|p| p == stem))
        })
        .collect();
    ignored.sort();
    for n in ignored {
        println!("ignored (no such project): {n}");
    }
    Ok(ExitCode::SUCCESS)
}

/// One request over plain HTTP to the local server. The token goes in a header, never
/// in the command line. Returns the status code and the body. The whole call (connect,
/// write, read) is limited to `wait`, and the reply to `reply_max` bytes: whatever
/// listens on the port may be another program.
const ANSWER_WAIT: Duration = Duration::from_secs(30);
const ANSWER_REPLY_MAX: u64 = 1 << 20;
/// Above `gh`'s own 60 second limit on the server.
const PROJECT_WAIT: Duration = Duration::from_secs(90);

/// Sends one request to the running server; a non 2xx reply becomes the server's `error`
/// text. Returns the parsed JSON body.
async fn call_server(
    method: &str,
    path: &str,
    body: Option<&serde_json::Value>,
    wait: Duration,
) -> std::io::Result<serde_json::Value> {
    let home = config::default_home()?;
    let port = server_port(&home)?;
    let token = server_token(&home)?;
    let (code, text) = api_request(port, &token, method, path, body, wait, ANSWER_REPLY_MAX)
        .await
        .map_err(|e| {
            std::io::Error::other(format!("cannot reach the server on port {port}: {e}"))
        })?;
    let json = serde_json::from_str::<serde_json::Value>(&text).ok();
    if (200..300).contains(&code) {
        return Ok(json.unwrap_or(serde_json::Value::Null));
    }
    let message = json
        .and_then(|v| v["error"].as_str().map(str::to_string))
        .unwrap_or_else(|| format!("HTTP {code}"));
    Err(std::io::Error::other(message))
}

async fn voice(command: VoiceCmd) -> std::io::Result<ExitCode> {
    use millhouse::voice::cli;
    let home = config::default_home()?;
    match command {
        VoiceCmd::Setup { yes } => {
            cli::setup(&home, |q| yes || ask_yes(&format!("{q} [Y/n] "))).await
        }
        VoiceCmd::Status => cli::status(&home),
        VoiceCmd::Try { file, text } => cli::try_it(&home, file.as_deref(), text).await,
    }
}

fn mcp(claude: &str, osh: &str, command: McpCmd) -> std::io::Result<ExitCode> {
    match command {
        McpCmd::Headers { home } => {
            let home = match home {
                Some(h) => h,
                None => config::default_home()?,
            };
            println!("{}", mcp_admin::headers(&home)?);
        }
        McpCmd::Add => println!("{}", mcp_admin::add(&config::default_home()?, claude)?),
        McpCmd::Remove => println!("{}", mcp_admin::remove(claude)?),
        McpCmd::Status { json } => {
            let status = mcp_admin::status(&config::default_home()?, claude, osh);
            if json {
                println!(
                    "{}",
                    serde_json::to_string(&status).map_err(std::io::Error::other)?
                );
            } else {
                print!("{}", mcp_admin::render(&status));
            }
        }
    }
    Ok(ExitCode::SUCCESS)
}

async fn answer(id: &str, text: &str) -> std::io::Result<ExitCode> {
    // The id goes into the request path: only a full ticket name.
    let id: TicketId = id.parse().map_err(std::io::Error::other)?;
    let body = serde_json::json!({ "text": text });
    call_server(
        "POST",
        &format!("{}/answer", id.api_path()),
        Some(&body),
        ANSWER_WAIT,
    )
    .await?;
    println!("answered {id}");
    Ok(ExitCode::SUCCESS)
}

/// The path and body of the request that moves ticket `id` to `project`.
fn move_request(id: &str, project: &str) -> std::io::Result<(String, serde_json::Value)> {
    // The id goes into the request path: only a full ticket name.
    let id: TicketId = id.parse().map_err(std::io::Error::other)?;
    Ok((id.api_path(), serde_json::json!({ "project": project })))
}

/// What `move` prints, given the server's reply (the ticket under its new id).
fn moved_line(old: &str, reply: &serde_json::Value) -> String {
    format!("moved {old} to {}", reply["id"].as_str().unwrap_or("?"))
}

async fn move_ticket(id: &str, project: &str) -> std::io::Result<ExitCode> {
    let (path, body) = move_request(id, project)?;
    let reply = call_server("PATCH", &path, Some(&body), ANSWER_WAIT).await?;
    println!("{}", moved_line(id, &reply));
    Ok(ExitCode::SUCCESS)
}

/// One line per project: `name  context  counts  problem`.
fn render_projects(entries: &[serde_json::Value]) -> String {
    const STATUSES: [&str; 7] = [
        "backlog",
        "queued",
        "working",
        "needs_you",
        "in_review",
        "blocked",
        "done",
    ];
    let mut out = String::new();
    for e in entries {
        let mut parts = vec![
            e["name"].as_str().unwrap_or("?").to_string(),
            e["context"].as_str().unwrap_or("-").to_string(),
        ];
        let counts: Vec<String> = STATUSES
            .iter()
            .filter_map(|s| {
                let n = e["counts"][*s].as_u64().unwrap_or(0);
                (n > 0).then(|| format!("{s} {n}"))
            })
            .collect();
        if !counts.is_empty() {
            parts.push(counts.join(", "));
        }
        if let Some(p) = e["problem"].as_str() {
            parts.push(format!("problem: {p}"));
        }
        out.push_str(&parts.join("  "));
        out.push('\n');
    }
    out
}

/// The server's removal preview as lines: its `deletes` and `keeps`, never our own.
fn removal_text(v: &serde_json::Value) -> String {
    let lines = |key: &str| -> String {
        v[key]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|l| l.as_str())
            .map(|l| format!("  - {l}\n"))
            .collect()
    };
    let mut out = format!(
        "remove project {} ({})\n",
        v["project"].as_str().unwrap_or("-"),
        v["context"].as_str().unwrap_or("-")
    );
    if let Some(u) = v["unfinished"].as_str() {
        out.push_str(u);
        out.push('\n');
    }
    out.push_str("deletes:\n");
    out.push_str(&lines("deletes"));
    out.push_str("keeps:\n");
    out.push_str(&lines("keeps"));
    out
}

/// The error of a removal call; when we stopped waiting, the server may still be at it.
fn remove_failure_text(name: &str, error: &str) -> String {
    if error.contains("did not answer in") {
        format!(
            "{error}\n{}",
            millhouse::projects::removal_timeout_note(name)
        )
    } else {
        error.to_string()
    }
}

/// Without a terminal and without `--yes` a removal is refused.
fn remove_refusal(yes: bool, interactive: bool) -> Option<&'static str> {
    (!yes && !interactive)
        .then_some("refusing: stdin is not a terminal; pass --yes to remove without asking")
}

async fn remove_project(name: &str, yes: bool) -> std::io::Result<ExitCode> {
    if let Some(r) = remove_refusal(yes, std::io::stdin().is_terminal()) {
        eprintln!("{r}");
        return Ok(ExitCode::from(2));
    }
    if !millhouse::projects::valid_name(name) {
        return Err(std::io::Error::other(format!(
            "invalid project name: {name}"
        )));
    }
    let v = call_server(
        "GET",
        &format!("/api/projects/{name}/removal"),
        None,
        ANSWER_WAIT,
    )
    .await?;
    print!("{}", removal_text(&v));
    if !yes {
        let mut out = std::io::stdout();
        if !millhouse::reset::ask_typed(name, &mut std::io::stdin().lock(), &mut out)? {
            println!("aborted; nothing was done");
            return Ok(ExitCode::FAILURE);
        }
    }
    let body = serde_json::json!({"confirm": name, "code": v["confirm_code"]});
    match call_server(
        "DELETE",
        &format!("/api/projects/{name}"),
        Some(&body),
        millhouse::projects::removal_wait(),
    )
    .await
    {
        Ok(_) => {
            println!("removed {name}");
            Ok(ExitCode::SUCCESS)
        }
        Err(e) => {
            eprintln!("{}", remove_failure_text(name, &e.to_string()));
            Ok(ExitCode::FAILURE)
        }
    }
}

/// What a project command says when this computer has no `name` context and cannot ask.
fn context_command_text(name: &str, default_template: &str) -> String {
    format!(
        "this computer's config has no [contexts.{name}]; add it with: millhouse context add {name} --repo-url-template '{default_template}'"
    )
}

/// Asks for the clone URL of a context the config lacks; an empty answer takes `default`
/// unless it still holds the `<owner>` placeholder.
fn ask_template(
    name: &str,
    default: &str,
    input: &mut dyn std::io::BufRead,
    out: &mut dyn Write,
) -> std::io::Result<String> {
    writeln!(
        out,
        "this computer's config has no [contexts.{name}]; it needs a clone URL."
    )?;
    write!(
        out,
        "repo_url_template, {{project}} is the project name [{default}]: "
    )?;
    out.flush()?;
    let mut line = String::new();
    input.read_line(&mut line)?;
    let line = line.trim();
    Ok(if line.is_empty() {
        default.to_string()
    } else {
        line.to_string()
    })
}

/// Makes sure this computer has context `name`: asks for its URL in a terminal and writes it;
/// without a terminal fails with the command to run.
async fn ensure_context(name: &str) -> std::io::Result<()> {
    let v = call_server("GET", "/api/contexts", None, ANSWER_WAIT).await?;
    if v["contexts"]
        .as_array()
        .is_some_and(|c| c.iter().any(|n| n == name))
    {
        return Ok(());
    }
    let default = v["default_template"]
        .as_str()
        .unwrap_or("https://github.com/<owner>/{project}.git");
    if !std::io::stdin().is_terminal() {
        return Err(std::io::Error::other(context_command_text(name, default)));
    }
    let t = ask_template(
        name,
        default,
        &mut std::io::stdin().lock(),
        &mut std::io::stdout(),
    )?;
    call_server(
        "POST",
        "/api/contexts",
        Some(&serde_json::json!({"name": name, "repo_url_template": t})),
        ANSWER_WAIT,
    )
    .await?;
    println!("added [contexts.{name}] to this computer's config");
    Ok(())
}

/// Why `millhouse context add <name>` does not go on: the config has that context already
/// (`have` lists the ones it has), or the name is not one a context takes.
fn context_add_refusal(name: &str, have: &[String]) -> Option<String> {
    if have.iter().any(|h| h == name) {
        let missing: Vec<&str> = config::CONTEXT_NAMES
            .into_iter()
            .filter(|n| !have.iter().any(|h| h == n))
            .collect();
        return Some(if missing.is_empty() {
            format!(
                "this computer's config has [contexts.{name}] already, and both personal and work exist: nothing to add (edit one with the contexts view)"
            )
        } else {
            format!(
                "this computer's config has [contexts.{name}] already: only {} can be added",
                missing.join(" and ")
            )
        });
    }
    if !config::CONTEXT_NAMES.contains(&name) {
        return Some(format!("the context is personal or work, not {name:?}"));
    }
    None
}

async fn context(command: ContextCmd) -> std::io::Result<ExitCode> {
    let ContextCmd::Add {
        name,
        repo_url_template,
    } = command;
    let have = call_server("GET", "/api/contexts", None, ANSWER_WAIT).await?;
    let have: Vec<String> = have["contexts"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default();
    if let Some(why) = context_add_refusal(&name, &have) {
        return Err(std::io::Error::other(why));
    }
    call_server(
        "POST",
        "/api/contexts",
        Some(&serde_json::json!({"name": name, "repo_url_template": repo_url_template})),
        ANSWER_WAIT,
    )
    .await?;
    println!("added [contexts.{name}] to this computer's config");
    Ok(ExitCode::SUCCESS)
}

async fn project(command: ProjectCmd) -> std::io::Result<ExitCode> {
    match command {
        ProjectCmd::Remove { name, yes } => return remove_project(&name, yes).await,
        ProjectCmd::List => {
            let v = call_server("GET", "/api/projects", None, ANSWER_WAIT).await?;
            print!(
                "{}",
                render_projects(v.as_array().map_or(&[], Vec::as_slice))
            );
        }
        ProjectCmd::New {
            name,
            context,
            description,
            public,
        } => {
            ensure_context(&context).await?;
            let body = serde_json::json!({
                "name": name,
                "context": context,
                "description": description,
                "visibility": if public { "public" } else { "private" },
            });
            let v = call_server("POST", "/api/projects", Some(&body), PROJECT_WAIT).await?;
            println!("created {name}");
            println!("repository: {}", v["repo_url"].as_str().unwrap_or("-"));
            println!("first ticket: {}", v["ticket_id"].as_str().unwrap_or("-"));
            println!("clone: {}", v["clone_command"].as_str().unwrap_or("-"));
        }
        ProjectCmd::Add {
            name,
            context,
            repo_url,
            description,
        } => {
            ensure_context(&context).await?;
            let body = serde_json::json!({
                "name": name,
                "context": context,
                "repo_url": repo_url,
                "description": description,
            });
            let v =
                call_server("POST", "/api/projects/existing", Some(&body), PROJECT_WAIT).await?;
            println!("added {name}");
            if let Some(url) = v["project"]["repo_url"].as_str() {
                println!("repository: {url}");
            }
            if let Some(note) = v["note"].as_str() {
                println!("note: {note}");
            }
        }
    }
    Ok(ExitCode::SUCCESS)
}

/// `serve --detach`: waits at most 10 s, prints one JSON line, exit 1 when it failed.
fn serve_detach(tickets_dir: Option<&std::path::Path>, replace: bool) -> std::io::Result<ExitCode> {
    let home = config::default_home()?;
    if replace {
        let port = millhouse::tui::client::server_port(&home)?;
        let ports = millhouse::port_holder::RealPorts::new(&home);
        match millhouse::port_holder::stop_old(
            &ports,
            port,
            Duration::from_secs(10),
            Duration::from_secs(15),
            Duration::from_millis(100),
        ) {
            Ok(said) => eprintln!("{said}"),
            Err(e) => {
                eprintln!("{e}");
                return Ok(ExitCode::FAILURE);
            }
        }
    }
    let outcome = mcp_admin::detach(&home, tickets_dir, Duration::from_secs(10))?;
    println!("{}", outcome.to_json());
    Ok(match outcome {
        mcp_admin::Detached::Failed(reason) => {
            // The caller of a failed run sees only stderr, so the reason goes there too.
            eprintln!("{reason}");
            ExitCode::FAILURE
        }
        _ => ExitCode::SUCCESS,
    })
}

/// `millhouse info`: read-only, never fails because a program or the server does not answer.
fn info(json: bool) -> std::io::Result<ExitCode> {
    let home = config::default_home()?;
    let facts = millhouse::info::collect(&home, &millhouse::programs::Places::real());
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&facts).map_err(std::io::Error::other)?
        );
    } else {
        print!("{}", millhouse::info::render(&facts));
    }
    Ok(ExitCode::SUCCESS)
}

/// How long a shutdown waits for open requests before it ends the process.
const SHUTDOWN_GRACE: Duration = Duration::from_secs(3);

fn stop() -> std::io::Result<ExitCode> {
    let home = config::default_home()?;
    let stopped =
        match millhouse::stop::stop(&home, Duration::from_secs(10), Duration::from_secs(5)) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("{e}\n{OSH_NOTE}");
                return Ok(ExitCode::FAILURE);
            }
        };
    match stopped {
        millhouse::stop::Stopped::NotRunning => println!("not running\n{OSH_NOTE}"),
        millhouse::stop::Stopped::Stopped => println!("stopped\n{OSH_NOTE}"),
        millhouse::stop::Stopped::Forced => println!("stopped (forced)\n{OSH_NOTE}"),
    }
    Ok(ExitCode::SUCCESS)
}

fn reset(yes: bool) -> std::io::Result<ExitCode> {
    let home = config::default_home()?;
    let cfg = Config::load(&home)?;
    let tickets_dir = cfg.tickets_dir.clone();
    let user_home = std::env::var_os("HOME")
        .filter(|h| !h.is_empty())
        .map(PathBuf::from);
    if let Err(e) = millhouse::reset::check_tickets_dir(&tickets_dir, user_home.as_deref()) {
        eprintln!("{e}\n{OSH_NOTE}");
        return Ok(ExitCode::from(millhouse::reset::EXIT_REFUSED));
    }
    // The new server inherits this directory and finds a relative `web_dir` from it.
    if let Err(e) = millhouse::reset::check_web_dir(&cfg.web_dir) {
        eprintln!("{e}");
        return Ok(ExitCode::from(millhouse::reset::EXIT_REFUSED));
    }
    let code = millhouse::reset::run(
        &home,
        &tickets_dir,
        yes,
        std::io::stdin().is_terminal(),
        &mut std::io::stdin().lock(),
        &mut std::io::stdout(),
        &mut std::io::stderr(),
        || millhouse::stop::stop(&home, Duration::from_secs(10), Duration::from_secs(5)),
        || match mcp_admin::detach(&home, None, Duration::from_secs(10))? {
            mcp_admin::Detached::Failed(reason) => Err(std::io::Error::other(reason)),
            started => Ok(started.to_json().to_string()),
        },
    )?;
    Ok(ExitCode::from(code))
}

/// `millhouse computers ...`: the same library code the server's routes and the terminal
/// app use, straight on `<home>/computers.toml` (no server needed).
async fn computers(command: ComputersCmd) -> std::io::Result<ExitCode> {
    use millhouse::computers::{self as comp, file};
    let home = config::default_home()?;
    match command {
        ComputersCmd::List => {
            let list = comp::load(&home).map_err(std::io::Error::other)?;
            for c in list {
                match &c.ssh {
                    None => println!("{}  (this computer)", c.name),
                    Some(t) => {
                        let mut extra = vec![];
                        let d = comp::Computer::this_mac();
                        for (k, v, def) in [
                            ("millhouse", &c.millhouse, &d.millhouse),
                            ("osh", &c.osh, &d.osh),
                            ("claude", &c.claude, &d.claude),
                        ] {
                            if v != def {
                                extra.push(format!("{k}={v}"));
                            }
                        }
                        let extra = if extra.is_empty() {
                            String::new()
                        } else {
                            format!("  {}", extra.join(" "))
                        };
                        println!("{}  ssh {t}{extra}", c.name);
                    }
                }
            }
            Ok(ExitCode::SUCCESS)
        }
        ComputersCmd::Add {
            name,
            ssh,
            millhouse,
            osh,
            claude,
            anyway,
        } => {
            let n = file::NewComputer {
                name,
                ssh,
                millhouse,
                osh,
                claude,
            };
            let existing = comp::load(&home).map_err(std::io::Error::other)?;
            let shown = n.validate(&existing).map_err(std::io::Error::other)?;
            println!("checking {} ...", shown.name);
            // ctrl-c drops the check, which kills its ssh (and what that started).
            let (c, check, saved) = tokio::select! {
                r = comp::check::check_and_add(&home, &n, anyway, "ssh") => {
                    r.map_err(std::io::Error::other)?
                }
                _ = tokio::signal::ctrl_c() => {
                    eprintln!("stopped; nothing was saved");
                    return Ok(ExitCode::from(130));
                }
            };
            for l in check.lines() {
                println!("{l}");
            }
            if !saved {
                println!();
                println!("not saved (use --anyway to save it all the same)");
                return Ok(ExitCode::FAILURE);
            }
            println!("saved {} to {}", c.name, file::path(&home).display());
            Ok(ExitCode::SUCCESS)
        }
        ComputersCmd::Remove { name } => {
            file::remove(&home, &name).map_err(std::io::Error::other)?;
            println!("removed {name}");
            Ok(ExitCode::SUCCESS)
        }
    }
}

/// On SIGTERM, SIGINT or SIGHUP the process ends at once, as it would without a handler, but
/// first kills the ssh tunnels it started (an ended process runs no destructors, and
/// the children of a detached server are in no terminal's process group). The signals are
/// taken on a thread of their own with its own small runtime, so a stuck main runtime
/// cannot hold them up. (When even that fails, `millhouse stop` ends with SIGKILL to the
/// server's whole process group, tunnels included.)
///
/// SIGHUP is left alone when this process started with it ignored (`nohup millhouse
/// serve`): a handler would replace that, and the server would end with its terminal.
fn kill_tunnels_on_signal() {
    let mut signals = vec![libc::SIGTERM, libc::SIGINT];
    if !HANGUP_IGNORED.load(Ordering::SeqCst) {
        // SIGHUP too: the guided setup before a foreground `serve` took it with tokio,
        // which never gives a signal back its default.
        signals.push(libc::SIGHUP);
    }
    let _ = std::thread::Builder::new()
        .name("signals".into())
        .spawn(move || {
            let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            else {
                return;
            };
            rt.block_on(async {
                use tokio::signal::unix::{SignalKind, signal};
                let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<i32>();
                for sig in signals {
                    let Ok(mut s) = signal(SignalKind::from_raw(sig)) else {
                        return;
                    };
                    let tx = tx.clone();
                    tokio::spawn(async move {
                        if s.recv().await.is_some() {
                            let _ = tx.send(sig);
                        }
                    });
                }
                let Some(sig) = rx.recv().await else { return };
                millhouse::computers::tunnel::kill_all();
                std::process::exit(signal_exit_code(sig));
            });
        });
}

/// This process started with SIGHUP ignored (under `nohup`), read in `main` before any
/// handler is set.
static HANGUP_IGNORED: AtomicBool = AtomicBool::new(false);

/// SIGHUP's disposition is "ignore" now.
fn hangup_ignored() -> bool {
    // SAFETY: reads the disposition only (a null new action changes nothing).
    unsafe {
        let mut old: libc::sigaction = std::mem::zeroed();
        libc::sigaction(libc::SIGHUP, std::ptr::null(), &mut old) == 0
            && old.sa_sigaction == libc::SIG_IGN
    }
}

async fn serve(tickets_dir: Option<PathBuf>, detached: bool) -> std::io::Result<()> {
    let home = config::default_home()?;
    // One instance only, held until the process ends: a second one would block or cancel
    // the first one's runs. Taken before the tickets or the runner are touched.
    let _lock = config::lock_serve(&home)?;
    let cfg = Config::load_or_init(&home, tickets_dir)?;
    let token = config::load_or_create_token(&home)?;
    // A ticket names a registered project, whose file gives its context.
    let store = Store::open(
        cfg.tickets_dir.clone(),
        home.join(config::TICKET_NUMBERS_FILE),
        cfg.max_attachment_bytes(),
    )?
    .with_projects_dir(home.join(PROJECTS_DIR));
    let old = store.old_layout_files();
    if !old.is_empty() {
        eprintln!(
            "warning: tickets_dir has ticket files in the old layout, which are not read: {}; tickets now live in {}/<project>/",
            old.join(", "),
            cfg.tickets_dir.display()
        );
    }
    let web_dir = config::resolve_web_dir(&cfg.web_dir)?;
    let (changes, _) = broadcast::channel(64);
    // Held until the process ends: dropping it would stop the folder watch.
    let _watcher = watch::watch(store.clone(), changes.clone()).map_err(std::io::Error::other)?;
    // The tickets folder is refused by the MCP tools themselves.
    let host_paths = HostPaths::new(&cfg.attachment_roots(), std::slice::from_ref(&home));
    // One status shared by the board (`/api/runner`) and the runner that sets it.
    let status = RunnerStatus::default();
    // Claude's rate limit windows: read every 5 minutes with `claude -p /usage`, served by the board.
    let usage = millhouse::usage::Usage::open(&home);
    millhouse::usage::spawn_poller(usage.clone(), home.clone());
    let usage = Some(usage);
    // The owner's agent setup, installed into each sandbox; off when `agent_sync` is false.
    // Kept whole so `Projects` can take a clone too.
    let agent_setup = cfg.osh.agent_sync.then(|| {
        millhouse::agent_setup::AgentSetup::new(
            cfg.osh.program.clone(),
            Duration::from_secs(cfg.osh.agent_sync_secs),
            home.join(millhouse::agent_setup::WORK_DIR),
        )
    });
    let mut projects = millhouse::projects::Projects::new(
        &home,
        store.clone(),
        &cfg,
        millhouse::gh::Gh::new(cfg.gh.program.clone()),
        changes.clone(),
    )
    .with_runner(status.clone());
    if let Some(setup) = &agent_setup {
        // One connection per refresh: it is a rare, slow action.
        let url = cfg.osh.url.clone();
        let token_path = home.join(&cfg.osh.token_file);
        projects = projects
            .with_agent_setup(setup.clone())
            .with_sandbox_lister(std::sync::Arc::new(move || {
                let url = url.clone();
                let token_path = token_path.clone();
                Box::pin(async move {
                    let token = config::read_osh_token(&token_path)
                        .map_err(|e| format!("osh token file {}: {e}", token_path.display()))?;
                    let transport = millhouse::osh::HttpTransport::connect(&url, &token)
                        .map_err(|e| e.to_string())?;
                    millhouse::osh::OshClient::new(transport)
                        .sandbox_names()
                        .await
                        .map_err(|e| e.to_string())
                })
            }));
    }
    {
        // The owner's GitHub token: stored through `osh mcp secret set`, granted over MCP.
        let url = cfg.osh.url.clone();
        let token_path = home.join(&cfg.osh.token_file);
        projects = projects.with_github_tokens(millhouse::github_token::GithubTokens {
            store: std::sync::Arc::new(millhouse::github_token::OshSecrets::new(
                cfg.osh.program.to_string_lossy().into_owned(),
            )),
            check: std::sync::Arc::new(millhouse::github_token::GithubCheck::default()),
            grant: std::sync::Arc::new(move |sandbox, repo_url, env_var| {
                let url = url.clone();
                let token_path = token_path.clone();
                Box::pin(async move {
                    let token = config::read_osh_token(&token_path)
                        .map_err(|e| format!("osh token file {}: {e}", token_path.display()))?;
                    let transport = millhouse::osh::HttpTransport::connect(&url, &token)
                        .map_err(|e| e.to_string())?;
                    millhouse::osh::OshClient::new(transport)
                        .repo_grant(&sandbox, &repo_url, &env_var)
                        .await
                        .map_err(|e| e.to_string())
                })
            }),
        });
    }
    let projects = projects.with_runtime_probe(millhouse::runtime_hint::RuntimeProbe::osh(
        cfg.osh.program.clone(),
    ));
    // The runner reads the contexts the projects add to while the server runs.
    let live_contexts = projects.live_contexts();
    let shutdown = tokio_util::sync::CancellationToken::new();
    // The other computers' boards, for the web page: tunnels opened on first use.
    let remotes = millhouse::computers::remotes::Remotes::new(home.clone());
    kill_tunnels_on_signal();
    let app = http::guard_host(
        http::router_with_remotes(
            store.clone(),
            token.clone(),
            web_dir,
            changes.clone(),
            host_paths,
            status.clone(),
            Some(millhouse::transcripts::Transcripts::new(&home)),
            Some(projects),
            usage.clone(),
            Some(home.join(runner::PLAYBOOKS_DIR)),
            cfg.runner.max_concurrent,
            millhouse::mcp_calls::McpCalls::default(),
            millhouse::terminal::Terminals::openshell(),
            Some(remotes.clone()),
        )
        .merge(http::shutdown_route(token.clone(), shutdown.clone())),
        cfg.port,
    );
    // Localhost only: never reachable from another machine. Bound before the runner
    // starts, so a port in use stops the process before it claims any ticket.
    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, cfg.port));
    let listener = tokio::net::TcpListener::bind(addr).await?;
    // Step 5 of the setup is a server that started; failing to note it stops nothing.
    match record(
        &home,
        StepId::MillhouseServer,
        Some(StepResult::Passed {
            at: time::OffsetDateTime::now_utc(),
        }),
    ) {
        Ok(None) => {}
        Ok(Some(aside)) => eprintln!("warning: {}", moved_aside_text(&aside)),
        Err(e) => eprintln!("warning: could not record the server step in the setup state: {e}"),
    }
    // Keep the handle alive for the whole process; a runner that cannot start leaves
    // the board and MCP running.
    let _runner = match runner::start(
        store,
        &cfg,
        &home,
        changes,
        status.clone(),
        agent_setup,
        live_contexts,
        shutdown.clone(),
    )
    .await
    {
        Ok(h) => Some(h),
        Err(reason) => {
            eprintln!("runner off: {reason}");
            status.set_stopped(reason);
            None
        }
    };
    // Old saved transcripts: removed at start, then once a day.
    let _cleanup = tokio::spawn(millhouse::transcripts::prune_every(
        millhouse::transcripts::Transcripts::new(&home),
        cfg.runner.keep_transcripts_days,
        Duration::from_secs(24 * 3600),
    ));
    println!("millhouse serving {}", cfg.tickets_dir.display());
    // A detached server's output goes to `serve.log`: the token must not.
    if detached {
        println!("board: http://127.0.0.1:{}/", cfg.port);
    } else {
        println!("board: http://127.0.0.1:{}/#token={token}", cfg.port);
    }
    println!("MCP:   http://127.0.0.1:{}/mcp", cfg.port);
    // `POST /api/shutdown` stops accepting and lets requests finish. Event streams never
    // finish by themselves, so after a grace period the process ends anyway (the kernel
    // then drops `serve.lock`, which `_lock` holds until here).
    let stop = shutdown.clone();
    let served =
        axum::serve(listener, app).with_graceful_shutdown(async move { stop.cancelled().await });
    let r = tokio::select! {
        r = served => r,
        () = async {
            shutdown.cancelled().await;
            tokio::time::sleep(SHUTDOWN_GRACE).await;
        } => Ok(()),
    };
    // The tunnels' ssh children end with the server.
    remotes.close_all();
    millhouse::computers::tunnel::kill_all();
    r
}

fn main() -> ExitCode {
    // Both before the runtime starts its threads and before any signal handler is set.
    millhouse::tui::setup::model::read_local_offset();
    HANGUP_IGNORED.store(hangup_ignored(), Ordering::SeqCst);
    match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt.block_on(run_main()),
        Err(e) => {
            eprintln!("millhouse: could not start the runtime: {e}");
            ExitCode::FAILURE
        }
    }
}

async fn run_main() -> ExitCode {
    let cli = Cli::parse();
    if let Some(need) = need_of(cli.command.as_ref()) {
        let home = match config::default_home() {
            Ok(h) => h,
            Err(e) => {
                eprintln!("millhouse: {e}");
                return ExitCode::FAILURE;
            }
        };
        let then = then_of(cli.command.as_ref());
        let plain = cli.command.is_none();
        let mut io = RealGate {
            home: &home,
            exit_on_signal: (!own_signals(cli.command.as_ref())).then(ExitOnSignal::default),
        };
        let headless = headless_text(cli.command.as_ref());
        let gated = match gate(&mut io, need, then, plain, headless).await {
            Ok(g) => g,
            Err(code) => return code,
        };
        if let Some(text) = serving_in_background(cli.command.as_ref(), gated, || {
            config::server_running(&home).then(|| server_port(&home).ok())
        }) {
            println!("{text}");
            return ExitCode::SUCCESS;
        }
        if gated == Gated::AfterGuided
            && let Some(e) = &io.exit_on_signal
        {
            e.arm();
        }
        let ssh = millhouse::setup::over_ssh();
        if plain
            && gated == Gated::Passed
            && interactive()
            && offers_voice(&home, ssh, || millhouse::voice::cli::missing(&home))
        {
            match run_guided(&home, None, Some(StepId::Voice), then).await {
                Ok(GuidedEnd::Done) => {}
                Ok(GuidedEnd::Quit) => return ExitCode::SUCCESS,
                Ok(GuidedEnd::Signalled(sig)) => return signal_exit(sig),
                // the board does not need it
                Err(e) => eprintln!("millhouse: {e}"),
            }
        }
    }
    let Some(command) = cli.command else {
        // Without a terminal nothing is opened and no server is started.
        if !interactive() {
            eprintln!("millhouse tui needs a terminal");
            return ExitCode::FAILURE;
        }
        return match config::default_home() {
            Ok(home) => open_board(&home).await,
            Err(e) => Err(e),
        }
        .unwrap_or_else(|e| {
            eprintln!("millhouse: {e}");
            ExitCode::FAILURE
        });
    };
    let r = match command {
        Command::Serve {
            tickets_dir,
            detach: true,
            replace,
            ..
        } => serve_detach(tickets_dir.as_deref(), replace),
        Command::Serve {
            tickets_dir,
            detached,
            ..
        } => serve(tickets_dir, detached)
            .await
            .map(|()| ExitCode::SUCCESS),
        Command::Stop => stop(),
        Command::Reset { yes } => reset(yes),
        Command::Setup { yes, tickets_dir } => setup(yes, tickets_dir).await,
        Command::Answer { ticket_id, text } => answer(&ticket_id, &text).await,
        Command::Move { ticket_id, project } => move_ticket(&ticket_id, &project).await,
        Command::Project { command } => project(command).await,
        Command::Context { command } => context(command).await,
        Command::Tui { computer } => {
            // Without a terminal `run` says so; no server is started for that.
            if interactive()
                && let Ok(home) = config::default_home()
                && let Err(e) = ensure_server(&home)
            {
                eprintln!("millhouse: {e}");
            }
            millhouse::tui::run::run(computer).await
        }
        Command::Web { print } => match config::default_home() {
            Ok(home) => web(&home, print).await,
            Err(e) => Err(e),
        },
        Command::Follow { ticket_id, agent } => match ticket_id.parse::<TicketId>() {
            Ok(id) => millhouse::tui::follow::run(&id.to_string(), agent).await,
            Err(e) => Err(std::io::Error::other(e)),
        },
        Command::Voice { command } => voice(command).await,
        Command::Mcp {
            claude,
            osh,
            command,
        } => {
            // A bare name not on PATH runs from where its installer put it (`~/.local/bin`).
            let places = millhouse::programs::Places::real();
            let claude = places.locate(Path::new(&claude)).display().to_string();
            let osh = places.locate(Path::new(&osh)).display().to_string();
            mcp(&claude, &osh, command)
        }
        Command::Playbook {
            command:
                PlaybookCmd::Show {
                    ticket_id,
                    project,
                    tickets_dir,
                },
        } => playbook_show(ticket_id.as_deref(), project.as_deref(), tickets_dir),
        Command::Computers { command } => computers(command).await,
        Command::Info { json } => info(json),
    };
    match r {
        Ok(code) => code,
        Err(e) => {
            eprintln!("millhouse: {e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    /// The token goes into a page only the owner can read, never onto a command line.
    #[test]
    fn the_board_opens_through_a_private_page() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        let opener = d.path().join("opener");
        let seen = d.path().join("seen");
        let script = |end: &str| {
            let s = format!(
                "#!/bin/sh\n{{ ls -l \"$1\"; cat \"$1\"; echo \"arg=$1\"; }} > '{}'\n{end}\n",
                seen.display()
            );
            std::fs::write(&opener, s).unwrap();
            std::fs::set_permissions(&opener, std::fs::Permissions::from_mode(0o700)).unwrap();
        };
        let open = || {
            super::open_page(
                "http://127.0.0.1:1/#token=abc",
                d.path(),
                opener.to_str().unwrap(),
                std::time::Duration::from_secs(1),
            )
        };
        script("exit 0");
        open().unwrap();
        let s = std::fs::read_to_string(&seen).unwrap();
        assert!(s.starts_with("-rw-------"), "{s}");
        assert!(s.contains("location.replace(\"http://127.0.0.1:1/#token=abc\")"));
        let arg = s.lines().last().unwrap().strip_prefix("arg=").unwrap();
        assert!(!arg.contains("abc"), "{arg}");
        assert!(!std::path::Path::new(arg).exists(), "the page is gone");
        script("exit 3");
        assert!(open().unwrap_err().contains("--print"));
    }

    #[test]
    fn context_add_refuses_a_name_the_config_has_and_names_the_missing_one() {
        let have = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let m = super::context_add_refusal("personal", &have(&["personal"])).unwrap();
        assert!(m.contains("already") && m.contains("only work"), "{m}");
        let m = super::context_add_refusal("work", &have(&["personal", "work"])).unwrap();
        assert!(m.contains("nothing to add"), "{m}");
        assert!(super::context_add_refusal("play", &have(&["personal"])).is_some());
        assert_eq!(
            super::context_add_refusal("work", &have(&["personal"])),
            None
        );
    }

    #[test]
    fn the_context_prompt_takes_the_default_or_what_was_typed() {
        let d = "https://github.com/octo/{project}.git";
        let mut out = Vec::new();
        assert_eq!(
            ask_template("work", d, &mut &b"\n"[..], &mut out).unwrap(),
            d
        );
        let text = String::from_utf8(out).unwrap();
        assert!(
            text.contains("no [contexts.work]") && text.contains(&format!("[{d}]: ")),
            "{text}"
        );
        let typed = "git@github.com:acme/{project}.git";
        assert_eq!(
            ask_template(
                "work",
                d,
                &mut format!("  {typed} \n").as_bytes(),
                &mut Vec::new()
            )
            .unwrap(),
            typed
        );
    }

    #[test]
    fn without_a_terminal_the_missing_context_says_the_exact_command() {
        assert_eq!(
            context_command_text("work", "https://github.com/octo/{project}.git"),
            "this computer's config has no [contexts.work]; add it with: millhouse context add work --repo-url-template 'https://github.com/octo/{project}.git'"
        );
        let c = Cli::try_parse_from([
            "millhouse",
            "context",
            "add",
            "work",
            "--repo-url-template",
            "https://x/{project}",
        ]);
        assert!(c.is_ok());
        assert!(
            Cli::try_parse_from([
                "millhouse",
                "context",
                "add",
                "home",
                "--repo-url-template",
                "x"
            ])
            .is_err()
        );
    }

    use super::*;
    use std::time::Duration;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    /// A scripted gate: `checks` are the quick check's answers in turn.
    struct FakeGate {
        checks: std::cell::RefCell<std::collections::VecDeque<Option<Missing>>>,
        tty: bool,
        answer: bool,
        fresh: bool,
        end: GuidedEnd,
        asked: Vec<String>,
        started: Vec<Option<StepId>>,
    }

    impl FakeGate {
        fn new(checks: Vec<Option<Missing>>, end: GuidedEnd) -> FakeGate {
            FakeGate {
                checks: std::cell::RefCell::new(checks.into()),
                tty: true,
                answer: true,
                fresh: false,
                end,
                asked: Vec::new(),
                started: Vec::new(),
            }
        }
    }

    impl GateIo for FakeGate {
        fn check(&self, _: Need) -> Option<Missing> {
            self.checks
                .borrow_mut()
                .pop_front()
                .expect("an unscripted check")
        }
        fn interactive(&self) -> bool {
            self.tty
        }
        fn ask(&mut self, question: &str) -> bool {
            self.asked.push(question.to_string());
            self.answer
        }
        fn fresh(&self) -> bool {
            self.fresh
        }
        async fn guided(&mut self, start: Option<StepId>, _: Then) -> std::io::Result<GuidedEnd> {
            self.started.push(start);
            Ok(self.end)
        }
    }

    fn missing(step: StepId) -> Option<Missing> {
        Some(Missing {
            step,
            why: "not done yet".into(),
        })
    }

    #[tokio::test]
    async fn plain_millhouse_opens_the_welcome_on_a_first_run_without_asking() {
        let mut io = FakeGate::new(vec![missing(StepId::OshSandboxes)], GuidedEnd::Done);
        io.fresh = true;
        let r = gate(&mut io, Need::All, Then::OpenBoard, true, not_finished_text).await;
        assert_eq!(r.ok(), Some(Gated::AfterGuided));
        assert!(io.asked.is_empty(), "{:?}", io.asked);
        assert_eq!(io.started, vec![None]);
    }

    #[tokio::test]
    async fn plain_millhouse_resumes_at_the_missing_step_without_asking() {
        let mut io = FakeGate::new(vec![missing(StepId::Attachments)], GuidedEnd::Done);
        let r = gate(&mut io, Need::All, Then::OpenBoard, true, not_finished_text).await;
        assert_eq!(r.ok(), Some(Gated::AfterGuided));
        assert!(io.asked.is_empty(), "{:?}", io.asked);
        assert_eq!(io.started, vec![Some(StepId::Attachments)]);
    }

    #[tokio::test]
    async fn other_commands_still_ask_first() {
        let mut io = FakeGate::new(vec![missing(StepId::OshMcp)], GuidedEnd::Done);
        io.fresh = true;
        let r = gate(&mut io, Need::All, Then::Continue, false, not_finished_text).await;
        assert_eq!(r.ok(), Some(Gated::AfterGuided));
        assert_eq!(io.asked.len(), 1);
        assert!(
            io.asked[0].contains("Finish it now? [Y/n]"),
            "{:?}",
            io.asked
        );
        assert_eq!(io.started, vec![Some(StepId::OshMcp)]);

        let mut no = FakeGate::new(vec![missing(StepId::OshMcp)], GuidedEnd::Done);
        no.answer = false;
        assert!(
            gate(&mut no, Need::All, Then::Continue, false, not_finished_text)
                .await
                .is_err()
        );
        assert!(no.started.is_empty());
    }

    #[tokio::test]
    async fn without_a_terminal_nothing_opens_even_for_plain_millhouse() {
        let mut io = FakeGate::new(vec![missing(StepId::OshSandboxes)], GuidedEnd::Done);
        io.tty = false;
        assert!(
            gate(&mut io, Need::All, Then::OpenBoard, true, not_finished_text)
                .await
                .is_err()
        );
        assert!(io.asked.is_empty() && io.started.is_empty());
    }

    #[tokio::test]
    async fn quitting_with_nothing_missing_is_done() {
        let mut io = FakeGate::new(vec![missing(StepId::OshSandboxes), None], GuidedEnd::Quit);
        let r = gate(&mut io, Need::All, Then::Continue, false, not_finished_text).await;
        assert_eq!(r.ok(), Some(Gated::AfterGuided));
    }

    #[tokio::test]
    async fn quitting_with_a_step_missing_fails() {
        let mut io = FakeGate::new(
            vec![missing(StepId::OshSandboxes), missing(StepId::ClaudeAgents)],
            GuidedEnd::Quit,
        );
        assert!(
            gate(&mut io, Need::All, Then::Continue, false, not_finished_text)
                .await
                .is_err()
        );
        assert!(io.checks.borrow().is_empty(), "the re-check ran");
    }

    #[test]
    fn voice_control_is_offered_once_after_an_upgrade() {
        let d = tempfile::tempdir().unwrap();
        let lacks = || vec!["the speech model".to_string()];
        assert!(offers_voice(d.path(), false, lacks));
        assert!(!offers_voice(d.path(), true, lacks), "over ssh");
        let skipped = StepResult::Skipped {
            at: time::OffsetDateTime::UNIX_EPOCH,
        };
        record(d.path(), StepId::Voice, Some(skipped)).unwrap();
        assert!(!offers_voice(d.path(), false, lacks));
        // there already: noted, not asked
        let d = tempfile::tempdir().unwrap();
        assert!(!offers_voice(d.path(), false, Vec::new));
        assert!(SetupState::load(d.path()).passed(StepId::Voice));
    }

    #[tokio::test]
    async fn a_done_setup_passes_without_anything() {
        let mut io = FakeGate::new(vec![None], GuidedEnd::Quit);
        let r = gate(&mut io, Need::All, Then::OpenBoard, true, not_finished_text).await;
        assert_eq!(r.ok(), Some(Gated::Passed));
        assert!(io.asked.is_empty() && io.started.is_empty());
    }

    fn serve_cmd(detach: bool, detached: bool) -> Command {
        Command::Serve {
            tickets_dir: None,
            detach,
            replace: false,
            detached,
        }
    }

    #[test]
    fn replace_goes_with_detach_only() {
        use clap::Parser;
        assert!(Cli::try_parse_from(["millhouse", "serve", "--detach", "--replace"]).is_ok());
        assert!(Cli::try_parse_from(["millhouse", "serve", "--replace"]).is_err());
    }

    #[test]
    fn foreground_serve_after_the_guided_setup_points_at_the_background_server() {
        let fg = serve_cmd(false, false);
        let t = serving_in_background(Some(&fg), Gated::AfterGuided, || Some(Some(41234)))
            .expect("a note");
        assert!(
            t.contains("already running in the background (port 41234)"),
            "{t}"
        );
        assert!(t.contains("millhouse stop, then millhouse serve"), "{t}");
        // Not running: serve goes on.
        assert_eq!(
            serving_in_background(Some(&fg), Gated::AfterGuided, || None),
            None
        );
        // Setup was already done: the server is not even looked at.
        let never = || -> Option<Option<u16>> { panic!("looked at the server") };
        assert_eq!(serving_in_background(Some(&fg), Gated::Passed, never), None);
        // Other commands never.
        let bg = serve_cmd(true, false);
        assert_eq!(
            serving_in_background(Some(&bg), Gated::AfterGuided, never),
            None
        );
        assert_eq!(serving_in_background(None, Gated::AfterGuided, never), None);
    }

    /// An `ExitOnSignal` whose exit sends the code to the receiver instead.
    fn recording_exit() -> (ExitOnSignal, std::sync::mpsc::Receiver<i32>) {
        let (tx, rx) = std::sync::mpsc::channel();
        let tx = std::sync::Mutex::new(tx);
        let e = ExitOnSignal {
            exit: Arc::new(move |code| {
                let _ = tx.lock().unwrap().send(code);
            }),
            ..ExitOnSignal::default()
        };
        (e, rx)
    }

    #[test]
    fn arming_without_a_signal_seen_goes_on() {
        let (e, exits) = recording_exit();
        e.arm();
        assert!(e.armed.load(Ordering::SeqCst));
        assert!(exits.try_recv().is_err());
    }

    #[test]
    fn a_signal_seen_before_arming_ends_the_process_at_arm() {
        let (e, exits) = recording_exit();
        e.seen.store(libc::SIGHUP, Ordering::SeqCst);
        e.arm();
        assert_eq!(exits.try_recv(), Ok(129));
    }

    #[test]
    fn an_armed_listener_ends_the_process_with_128_plus_the_signal() {
        // SIGUSR2, which nothing else here sends or listens for: the usual three would
        // take the test process's own signals.
        let (mut e, exits) = recording_exit();
        e.listen_to(&[libc::SIGUSR2]);
        // Noted only, before it is armed.
        // SAFETY: a signal to this process, which now has a handler for it.
        unsafe { libc::kill(libc::getpid(), libc::SIGUSR2) };
        let noted = std::time::Instant::now() + Duration::from_secs(5);
        while e.seen.load(Ordering::SeqCst) == 0 {
            assert!(
                std::time::Instant::now() < noted,
                "the signal was never noted"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(exits.try_recv().is_err());
        // Arming ends it at once on the noted one, and on the next one too.
        e.arm();
        assert_eq!(exits.try_recv(), Ok(128 + libc::SIGUSR2));
        // SAFETY: as above.
        unsafe { libc::kill(libc::getpid(), libc::SIGUSR2) };
        assert_eq!(
            exits.recv_timeout(Duration::from_secs(5)),
            Ok(128 + libc::SIGUSR2)
        );
    }

    #[tokio::test]
    async fn a_signal_during_the_setup_ends_the_command_before_any_recheck() {
        // One scripted check: a re-check would panic.
        let mut io = FakeGate::new(
            vec![missing(StepId::MillhouseServer)],
            GuidedEnd::Signalled(libc::SIGTERM),
        );
        let r = gate(&mut io, Need::All, Then::Continue, true, not_finished_text).await;
        assert_eq!(r.err(), Some(ExitCode::from(143)));
        let mut io = FakeGate::new(
            vec![missing(StepId::OshSandboxes)],
            GuidedEnd::Signalled(libc::SIGHUP),
        );
        let r = gate(
            &mut io,
            Need::BeforeServer,
            Then::Continue,
            false,
            not_finished_text,
        )
        .await;
        assert_eq!(r.err(), Some(ExitCode::from(129)));
    }

    #[test]
    fn a_detached_start_without_a_terminal_names_the_exact_fix() {
        let m = Missing {
            step: StepId::OshMcp,
            why: "not done yet".into(),
        };
        let detach = serve_cmd(true, false);
        let text = headless_text(Some(&detach))(&m);
        assert_eq!(
            text,
            "setup isn't finished: osh MCP server (not done yet); run: millhouse setup --yes"
        );
        assert!(!text.contains('\n'));
        assert_eq!(headless_text(None)(&m), not_finished_text(&m));
    }

    #[test]
    fn an_ignored_hangup_is_seen() {
        // SAFETY: SIGHUP's action is saved, set to "ignore", then put back; nothing in
        // these tests sends or handles SIGHUP.
        unsafe {
            let mut old: libc::sigaction = std::mem::zeroed();
            assert_eq!(libc::sigaction(libc::SIGHUP, std::ptr::null(), &mut old), 0);
            let mut ign: libc::sigaction = std::mem::zeroed();
            ign.sa_sigaction = libc::SIG_IGN;
            assert_eq!(libc::sigaction(libc::SIGHUP, &ign, std::ptr::null_mut()), 0);
            let seen = hangup_ignored();
            let mut dfl: libc::sigaction = std::mem::zeroed();
            dfl.sa_sigaction = libc::SIG_DFL;
            assert_eq!(libc::sigaction(libc::SIGHUP, &dfl, std::ptr::null_mut()), 0);
            let default_seen = hangup_ignored();
            assert_eq!(libc::sigaction(libc::SIGHUP, &old, std::ptr::null_mut()), 0);
            assert!(seen);
            assert!(!default_seen);
        }
    }

    #[test]
    fn signals_end_commands_that_do_not_take_them_themselves() {
        assert!(own_signals(None));
        assert!(own_signals(Some(&Command::Tui { computer: None })));
        assert!(own_signals(Some(&serve_cmd(false, false))));
        for command in [
            ComputersCmd::List,
            ComputersCmd::Remove { name: "x".into() },
        ] {
            assert!(own_signals(Some(&Command::Computers { command })));
        }
        let follow = Command::Follow {
            ticket_id: "p/T-0001".into(),
            agent: None,
        };
        assert!(!own_signals(Some(&follow)));
        assert!(!own_signals(Some(&Command::Web { print: true })));
        assert_eq!(signal_exit_code(libc::SIGINT), 130);
        assert_eq!(signal_exit_code(libc::SIGTERM), 143);
        assert_eq!(signal_exit_code(libc::SIGHUP), 129);
    }

    async fn listener() -> (tokio::net::TcpListener, u16) {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        (l, port)
    }

    #[tokio::test]
    async fn a_server_that_never_replies_times_out() {
        let (l, port) = listener().await;
        let hold = tokio::spawn(async move {
            let (_s, _) = l.accept().await.unwrap();
            tokio::time::sleep(Duration::from_secs(30)).await;
        });
        let e = api_request(
            port,
            "t",
            "POST",
            "/api/tickets/p/T-0001/answer",
            Some(&serde_json::json!({"text":"x"})),
            Duration::from_millis(200),
            1024,
        )
        .await
        .unwrap_err();
        assert!(e.to_string().contains("did not answer in 0 seconds"), "{e}");
        hold.abort();
    }

    #[tokio::test]
    async fn an_over_size_reply_is_refused() {
        let (l, port) = listener().await;
        tokio::spawn(async move {
            let (mut s, _) = l.accept().await.unwrap();
            let mut buf = [0u8; 1024];
            let _ = s.read(&mut buf).await;
            let _ = s.write_all(b"HTTP/1.1 200 OK\r\n\r\n").await;
            let _ = s.write_all(&vec![b'x'; 4096]).await;
        });
        let e = api_request(
            port,
            "t",
            "POST",
            "/api/tickets/p/T-0001/answer",
            Some(&serde_json::json!({"text":"x"})),
            Duration::from_secs(5),
            1024,
        )
        .await
        .unwrap_err();
        assert!(e.to_string().contains("too large"), "{e}");
    }

    #[tokio::test]
    async fn answer_refuses_a_bare_id_before_any_request() {
        // MILLHOUSE_HOME is never read: the id is checked first.
        let e = answer("T-0001", "x").await.unwrap_err();
        assert_eq!(e.to_string(), "give the project too: <project>/T-0001");
        let e = answer("../T-0001", "x").await.unwrap_err();
        assert!(e.to_string().contains("bad project name"), "{e}");
    }

    #[tokio::test]
    async fn a_normal_reply_is_read() {
        let (l, port) = listener().await;
        tokio::spawn(async move {
            let (mut s, _) = l.accept().await.unwrap();
            let mut buf = [0u8; 1024];
            let _ = s.read(&mut buf).await;
            let _ = s
                .write_all(b"HTTP/1.1 409 Conflict\r\n\r\n{\"error\":\"no\"}")
                .await;
        });
        let (code, body) = api_request(
            port,
            "t",
            "POST",
            "/api/tickets/p/T-0001/answer",
            Some(&serde_json::json!({"text":"x"})),
            Duration::from_secs(5),
            1024,
        )
        .await
        .unwrap();
        assert_eq!((code, body.as_str()), (409, "{\"error\":\"no\"}"));
    }

    async fn capture(port_l: tokio::net::TcpListener) -> tokio::task::JoinHandle<String> {
        tokio::spawn(async move {
            let (mut s, _) = port_l.accept().await.unwrap();
            let mut got = Vec::new();
            let mut buf = [0u8; 4096];
            loop {
                let n = s.read(&mut buf).await.unwrap();
                got.extend_from_slice(&buf[..n]);
                let text = String::from_utf8_lossy(&got).to_string();
                if let Some((head, body)) = text.split_once("\r\n\r\n") {
                    let len = head
                        .lines()
                        .find_map(|l| l.strip_prefix("Content-Length: "))
                        .and_then(|v| v.trim().parse::<usize>().ok())
                        .unwrap_or(0);
                    if body.len() >= len {
                        break;
                    }
                }
                if n == 0 {
                    break;
                }
            }
            let _ = s.write_all(b"HTTP/1.1 200 OK\r\n\r\n[]").await;
            String::from_utf8_lossy(&got).to_string()
        })
    }

    #[tokio::test]
    async fn api_request_sends_method_path_and_json_body() {
        let (l, port) = listener().await;
        let seen = capture(l).await;
        let body = serde_json::json!({"name": "foo", "n": 1});
        let (code, _) = api_request(
            port,
            "tok",
            "POST",
            "/api/projects",
            Some(&body),
            Duration::from_secs(5),
            1024,
        )
        .await
        .unwrap();
        assert_eq!(code, 200);
        let req = seen.await.unwrap();
        assert!(req.starts_with("POST /api/projects HTTP/1.1"), "{req}");
        assert!(req.contains("Authorization: Bearer tok"), "{req}");
        let sent = req.split_once("\r\n\r\n").unwrap().1;
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(sent).unwrap(),
            body
        );
    }

    #[test]
    fn a_removal_that_timed_out_says_it_may_still_be_finishing() {
        let t = remove_failure_text(
            "bob",
            "cannot reach the server on port 1: the server did not answer in 700 seconds",
        );
        assert!(t.contains("may still be finishing"), "{t}");
        assert!(t.contains("millhouse project list"), "{t}");
        let plain = remove_failure_text("bob", "osh refused");
        assert_eq!(plain, "osh refused");
    }

    #[test]
    fn removal_text_prints_the_servers_lines() {
        let v = serde_json::json!({
            "project": "bob", "context": "personal",
            "deletes": ["12 tickets and their attachments", "2 running agents are stopped"],
            "keeps": ["the GitHub repo https://github.com/Guilospanck/bob.git"]
        });
        let t = removal_text(&v);
        assert!(t.contains("remove project bob (personal)"), "{t}");
        assert!(
            t.contains("deletes:\n  - 12 tickets and their attachments"),
            "{t}"
        );
        assert!(
            t.contains("keeps:\n  - the GitHub repo https://github.com/Guilospanck/bob.git"),
            "{t}"
        );
        let mut v2 = v.clone();
        v2["unfinished"] = "a removal was left unfinished".into();
        assert!(removal_text(&v2).contains("\na removal was left unfinished\ndeletes:"));
    }

    #[test]
    fn remove_needs_a_terminal_or_yes() {
        assert!(remove_refusal(false, false).unwrap().contains("pass --yes"));
        assert!(remove_refusal(true, false).is_none());
        assert!(remove_refusal(false, true).is_none());
    }

    #[tokio::test]
    async fn api_request_sends_delete_with_its_body() {
        let (l, port) = listener().await;
        let seen = capture(l).await;
        let body = serde_json::json!({"confirm": "bob", "code": "3f9c1a7e"});
        api_request(
            port,
            "tok",
            "DELETE",
            "/api/projects/bob",
            Some(&body),
            Duration::from_secs(5),
            1024,
        )
        .await
        .unwrap();
        let req = seen.await.unwrap();
        assert!(
            req.starts_with("DELETE /api/projects/bob HTTP/1.1"),
            "{req}"
        );
        let sent = req.split_once("\r\n\r\n").unwrap().1;
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(sent).unwrap(),
            body
        );
    }

    #[tokio::test]
    async fn api_request_get_has_no_body() {
        let (l, port) = listener().await;
        let seen = capture(l).await;
        api_request(
            port,
            "tok",
            "GET",
            "/api/projects",
            None,
            Duration::from_secs(5),
            1024,
        )
        .await
        .unwrap();
        let req = seen.await.unwrap();
        assert!(req.starts_with("GET /api/projects HTTP/1.1"), "{req}");
        assert!(
            !req.contains("Content-Length:") || req.contains("Content-Length: 0"),
            "{req}"
        );
        assert_eq!(req.split_once("\r\n\r\n").unwrap().1, "");
    }

    #[tokio::test]
    async fn move_sends_a_patch_with_the_new_project() {
        let (l, port) = listener().await;
        let seen = capture(l).await;
        let (path, body) = move_request("alice/T-0001", "bob").unwrap();
        api_request(
            port,
            "tok",
            "PATCH",
            &path,
            Some(&body),
            Duration::from_secs(5),
            1024,
        )
        .await
        .unwrap();
        let req = seen.await.unwrap();
        assert!(
            req.starts_with("PATCH /api/tickets/alice/T-0001 HTTP/1.1"),
            "{req}"
        );
        let sent = req.split_once("\r\n\r\n").unwrap().1;
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(sent).unwrap(),
            serde_json::json!({"project": "bob"})
        );
        let e = move_request("T-0001", "bob").unwrap_err();
        assert_eq!(e.to_string(), "give the project too: <project>/T-0001");
        assert!(Cli::try_parse_from(["millhouse", "move", "alice/T-0001", "bob"]).is_ok());
        assert_eq!(
            moved_line("alice/T-0001", &serde_json::json!({"id": "bob/T-0002"})),
            "moved alice/T-0001 to bob/T-0002"
        );
    }

    #[test]
    fn render_projects_shows_counts_and_problems() {
        let v = serde_json::json!([
            {"name":"foo","context":"personal",
             "counts":{"backlog":0,"queued":1,"working":0,"needs_you":0,"in_review":0,"blocked":2,"done":0}},
            {"name":"bad","context":null,"problem":"unknown field typo",
             "counts":{}}
        ]);
        let out = render_projects(v.as_array().unwrap());
        let lines: Vec<&str> = out.lines().collect();
        assert_eq!(
            lines,
            [
                "foo  personal  queued 1, blocked 2",
                "bad  -  problem: unknown field typo"
            ]
        );
    }

    fn need(args: &[&str]) -> Option<Need> {
        let mut all = vec!["millhouse"];
        all.extend_from_slice(args);
        let cli = Cli::try_parse_from(all).unwrap();
        need_of(cli.command.as_ref())
    }

    #[test]
    fn the_command_split_is_exact() {
        use Need::{All, BeforeServer};
        let cases: &[(&[&str], Option<Need>)] = &[
            (&[], Some(All)),
            (&["tui"], Some(All)),
            (&["tui", "--computer", "mini"], Some(All)),
            (&["web"], Some(All)),
            (&["web", "--print"], Some(All)),
            (&["answer", "a/T-0001", "x"], Some(All)),
            (&["move", "a/T-0001", "b"], Some(All)),
            (&["project", "list"], Some(All)),
            (&["follow", "a/T-0001"], Some(All)),
            (&["computers", "list"], Some(All)),
            (&["mcp", "add"], Some(All)),
            (&["serve"], Some(BeforeServer)),
            (&["serve", "--detach"], Some(BeforeServer)),
            (&["serve", "--detached"], None),
            (&["setup"], None),
            (&["setup", "--yes"], None),
            (&["stop"], None),
            (&["reset", "--yes"], None),
            (&["playbook", "show", "--project", "x"], None),
            (&["mcp", "status"], None),
            (&["mcp", "remove"], None),
            (&["mcp", "headers"], None),
            (&["info"], None),
            (&["info", "--json"], None),
        ];
        for (args, want) in cases {
            assert_eq!(need(args), *want, "{args:?}");
        }
    }

    #[test]
    fn the_board_link_and_script() {
        assert_eq!(board_link(7999, "abc"), "http://127.0.0.1:7999/#token=abc");
        assert_eq!(
            open_script("http://x/#token=abc"),
            "open location \"http://x/#token=abc\"\n"
        );
    }

    #[test]
    fn project_new_parses_flags() {
        let ok = Cli::try_parse_from([
            "millhouse",
            "project",
            "new",
            "foo",
            "--context",
            "work",
            "--description",
            "d",
            "--public",
        ]);
        assert!(ok.is_ok());
        let missing =
            Cli::try_parse_from(["millhouse", "project", "new", "foo", "--context", "work"]);
        assert!(missing.is_err());
        let bad = Cli::try_parse_from([
            "millhouse",
            "project",
            "new",
            "foo",
            "--context",
            "x",
            "--description",
            "d",
        ]);
        assert!(bad.is_err());
    }
}
