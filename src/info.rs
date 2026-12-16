//! `millhouse info`: what is active and where, read-only. Every outside call has a short
//! limit and a failure is that line's state, never an error. Nothing secret is ever put in
//! [`Facts`]: the token files are named by path only.

use crate::config::{self, Config};
use crate::exec::{Captured, run_limited};
use crate::mcp_admin::{self, ClaudeState, OshState};
use crate::programs::Places;
use crate::setup::osh_version::{MIN_OSH, OshAge, classify, parse_osh_version};
use crate::tui::client::{DEFAULT_PORT, server_port};
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// How long each outside call may take (they run at the same time).
pub const LIMIT: Duration = Duration::from_secs(4);
/// How long the server is given to answer.
const SERVER_LIMIT: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Facts {
    pub millhouse: MillhouseFacts,
    /// This computer's name, as the app shows it.
    pub computer: String,
    pub server: ServerFacts,
    pub osh: OshFacts,
    pub claude: ClaudeFacts,
    pub other_computers: OtherComputers,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct MillhouseFacts {
    pub version: String,
    pub binary: Option<String>,
    pub home: String,
    pub tickets_dir: Option<String>,
    /// Why `tickets_dir` is not known.
    pub tickets_note: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ServerFacts {
    /// A process holds the serve lock.
    pub running: bool,
    pub pid: Option<i32>,
    pub listen: String,
    pub url: String,
    /// Whether it answered an authenticated request in time; `None` when it could not be
    /// asked (no token file).
    pub answers: Option<bool>,
    /// Where its token is kept; the token itself is never printed.
    pub token_file: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct OshFacts {
    pub path: Option<String>,
    pub version: Option<String>,
    pub needed: String,
    /// Older than millhouse needs; `None` when the version is unknown.
    pub older: Option<bool>,
    /// `osh doctor` passes; `None` when it could not be run.
    pub doctor_ok: Option<bool>,
    /// What `osh doctor` said was wrong, or why it could not be run.
    pub doctor_note: Option<String>,
    /// The container runtime as `osh doctor` saw it: `docker, running`, `not running (...)`
    /// or `unknown`. A VM-only computer passes `osh doctor` without one.
    pub container_runtime: String,
    pub mcp: Option<OshState>,
    /// Where osh's token for millhouse is kept (never printed).
    pub token_file: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ClaudeFacts {
    pub path: Option<String>,
    pub version: Option<String>,
    /// millhouse is registered there, pointing at this server.
    pub registered: Option<ClaudeState>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct OtherComputers {
    pub names: Vec<String>,
    /// Why `computers.toml` could not be read.
    pub error: Option<String>,
}

/// The output of `program args` if it can run, else why not (short).
fn run(program: &Path, args: &[&str], limit: Duration) -> Result<Captured, String> {
    let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
    match run_limited(&program.display().to_string(), &args, limit) {
        Ok(o) if o.timed_out => Err(format!("no answer in {} s", limit.as_secs())),
        Ok(o) => Ok(o),
        Err(e) => Err(format!("could not run it ({})", e.kind())),
    }
}

/// What `osh doctor` left: `(passes, what is wrong)`.
fn doctor(o: &Captured) -> (bool, Option<String>) {
    if o.code == Some(0) {
        return (true, None);
    }
    let missing: Vec<&str> = o
        .stdout
        .lines()
        .filter(|l| l.starts_with("MISSING") || l.starts_with("BROKEN"))
        .map(str::trim)
        .collect();
    let note = if missing.is_empty() {
        format!(
            "exited with {}",
            o.code.map_or("a signal".into(), |c| c.to_string())
        )
    } else {
        missing.join("; ")
    };
    (false, Some(note))
}

/// Looks at everything, at the same time. Never fails; never writes.
pub fn collect(home: &Path, places: &Places) -> Facts {
    let cfg = Config::load(home);
    let (tickets_dir, tickets_note, osh_program, osh_token_file) = match &cfg {
        Ok(c) => (
            Some(c.tickets_dir.display().to_string()),
            None,
            c.osh.program.clone(),
            home.join(&c.osh.token_file),
        ),
        Err(e) => (
            None,
            Some(e.to_string()),
            PathBuf::from("osh"),
            home.join("osh-token"),
        ),
    };
    let port = server_port(home).unwrap_or(DEFAULT_PORT);
    let here = format!("http://127.0.0.1:{port}/mcp");
    let osh_path = places.find(&osh_program);
    let claude_path = places.find(Path::new("claude"));
    let has_token = home.join(config::TOKEN_FILE).is_file();

    let (osh_version, osh_doctor, osh_mcp, claude_version, claude_mcp, answers) =
        std::thread::scope(|s| {
            let on = |p: &Option<PathBuf>, args: &'static [&'static str]| {
                let p = p.clone();
                s.spawn(move || p.map(|p| run(&p, args, LIMIT)))
            };
            let v = on(&osh_path, &["--version"]);
            let d = on(&osh_path, &["doctor"]);
            let m = on(&osh_path, &["mcp", "status"]);
            let cv = on(&claude_path, &["--version"]);
            let cm = on(&claude_path, &["mcp", "get", "millhouse"]);
            let a =
                s.spawn(|| has_token.then(|| mcp_admin::probe_server_within(home, SERVER_LIMIT)));
            let j = |h: std::thread::ScopedJoinHandle<'_, Option<Result<Captured, String>>>| {
                h.join().unwrap_or(None)
            };
            (j(v), j(d), j(m), j(cv), j(cm), a.join().unwrap_or(None))
        });

    let version = osh_version
        .as_ref()
        .and_then(|r| r.as_ref().ok())
        .filter(|o| o.code == Some(0))
        .and_then(|o| parse_osh_version(&o.stdout));
    let older = osh_path.as_ref().and_then(|_| match classify(version) {
        OshAge::Older(_) => Some(true),
        OshAge::Current(_) => Some(false),
        OshAge::Unknown(_) => None,
    });
    let osh_doctor_out = match &osh_doctor {
        Some(Ok(o)) => Some(o.stdout.clone()),
        _ => None,
    };
    let (doctor_ok, doctor_note) = match osh_doctor {
        None => (None, None),
        Some(Err(e)) => (None, Some(e)),
        Some(Ok(o)) => {
            let (ok, note) = doctor(&o);
            (Some(ok), note)
        }
    };
    let container_runtime = crate::runtime_hint::info_line(&match &osh_doctor_out {
        Some(o) => crate::runtime_hint::parse_doctor(o),
        None => crate::runtime_hint::RuntimeState::Unknown,
    });
    let osh_mcp = match osh_mcp {
        None => None,
        Some(Err(e)) => Some(OshState {
            on: false,
            listen: None,
            clients: None,
            error: Some(e),
        }),
        Some(Ok(o)) => Some(mcp_admin::osh_state(&o)),
    };
    let claude_registered = match claude_mcp {
        None => None,
        Some(Err(e)) => Some(ClaudeState {
            registered: false,
            scope: None,
            points_here: false,
            helper_ok: false,
            error: Some(e),
        }),
        Some(Ok(o)) => Some(mcp_admin::claude_state(&o, &here)),
    };
    let first_line = |r: Option<Result<Captured, String>>| {
        r.and_then(|r| r.ok())
            .filter(|o| o.code == Some(0))
            .and_then(|o| {
                o.stdout
                    .lines()
                    .next()
                    .map(|l| l.trim().chars().take(80).collect())
            })
    };
    let others = match crate::computers::load(home) {
        Ok(list) => OtherComputers {
            names: list
                .into_iter()
                .filter(|c| c.ssh.is_some())
                .map(|c| c.name)
                .collect(),
            error: None,
        },
        Err(e) => OtherComputers {
            names: vec![],
            error: Some(e),
        },
    };
    let running = config::server_running(home);
    Facts {
        millhouse: MillhouseFacts {
            version: env!("CARGO_PKG_VERSION").to_string(),
            binary: std::env::current_exe()
                .ok()
                .map(|p| p.display().to_string()),
            home: home.display().to_string(),
            tickets_dir,
            tickets_note,
        },
        computer: crate::computers::this_computer().to_string(),
        server: ServerFacts {
            running,
            pid: running.then(|| config::serve_pid(home)).flatten(),
            listen: format!("127.0.0.1:{port}"),
            url: format!("http://127.0.0.1:{port}/"),
            answers,
            token_file: home.join("token").display().to_string(),
        },
        osh: OshFacts {
            path: osh_path.map(|p| p.display().to_string()),
            version: version.map(|v| v.to_string()),
            needed: MIN_OSH.to_string(),
            older,
            doctor_ok,
            doctor_note,
            container_runtime,
            mcp: osh_mcp,
            token_file: osh_token_file.display().to_string(),
        },
        claude: ClaudeFacts {
            path: claude_path.map(|p| p.display().to_string()),
            version: first_line(claude_version),
            registered: claude_registered,
        },
        other_computers: others,
    }
}

/// The lines for a person: a label, aligned, and its value.
pub fn render(f: &Facts) -> String {
    let mut rows: Vec<(&str, String)> = Vec::new();
    let m = &f.millhouse;
    rows.push((
        "millhouse",
        format!(
            "{}  {}",
            m.version,
            m.binary.as_deref().unwrap_or("(binary path unknown)")
        ),
    ));
    rows.push(("config", m.home.clone()));
    rows.push((
        "tickets",
        match (&m.tickets_dir, &m.tickets_note) {
            (Some(d), _) => d.clone(),
            (None, Some(n)) => format!("unknown ({n})"),
            (None, None) => "unknown".into(),
        },
    ));
    rows.push(("computer", f.computer.clone()));
    let s = &f.server;
    let answers = match s.answers {
        Some(true) => "answers",
        Some(false) => "does not answer",
        None => "not asked (no token file)",
    };
    rows.push((
        "server",
        if s.running {
            format!(
                "running{}, listening on {}, {answers}",
                s.pid.map(|p| format!(" (pid {p})")).unwrap_or_default(),
                s.listen
            )
        } else {
            format!("not running (would listen on {}); {answers}", s.listen)
        },
    ));
    rows.push(("web page", s.url.clone()));
    rows.push((
        "token file",
        format!("{} (the token is not shown)", s.token_file),
    ));
    let o = &f.osh;
    rows.push((
        "osh",
        match &o.path {
            None => "not found".to_string(),
            Some(p) => {
                let v = match (&o.version, o.older) {
                    (Some(v), Some(true)) => {
                        format!("{v}, older than millhouse needs ({})", o.needed)
                    }
                    (Some(v), _) => v.clone(),
                    (None, _) => format!("version unknown (millhouse needs {})", o.needed),
                };
                format!("{p}, {v}")
            }
        },
    ));
    if o.path.is_some() {
        rows.push((
            "osh doctor",
            match (o.doctor_ok, &o.doctor_note) {
                (Some(true), _) => "passes".to_string(),
                (Some(false), Some(n)) => format!("fails: {n}"),
                (Some(false), None) => "fails".to_string(),
                (None, Some(n)) => format!("unknown ({n})"),
                (None, None) => "unknown".to_string(),
            },
        ));
        rows.push(("container runtime", o.container_runtime.clone()));
        rows.push((
            "osh mcp",
            match &o.mcp {
                None => "unknown".to_string(),
                Some(OshState { error: Some(e), .. }) => format!("unknown ({e})"),
                Some(OshState { on: false, .. }) => "off".to_string(),
                Some(OshState {
                    listen, clients, ..
                }) => format!(
                    "on, listening on {}, {} clients",
                    listen.as_deref().unwrap_or("?"),
                    clients.unwrap_or(0)
                ),
            },
        ));
        rows.push((
            "osh token",
            format!("{} (the token is not shown)", o.token_file),
        ));
    }
    let c = &f.claude;
    rows.push((
        "claude",
        match &c.path {
            None => "not found".to_string(),
            Some(p) => format!("{p}, {}", c.version.as_deref().unwrap_or("version unknown")),
        },
    ));
    if c.path.is_some() {
        rows.push((
            "claude mcp",
            match &c.registered {
                None => "unknown".to_string(),
                Some(ClaudeState { error: Some(e), .. }) => format!("unknown ({e})"),
                Some(ClaudeState {
                    registered: false, ..
                }) => "millhouse is not registered".to_string(),
                Some(ClaudeState {
                    points_here: false, ..
                }) => "millhouse is registered, but points at another server".to_string(),
                Some(_) => "millhouse is registered, pointing at this server".to_string(),
            },
        ));
    }
    let t = &f.other_computers;
    rows.push((
        "computers",
        match &t.error {
            Some(e) => format!("unreadable ({e})"),
            None if t.names.is_empty() => {
                "no other computers (millhouse computers add NAME SSH adds one)".to_string()
            }
            None => format!(
                "{} other: {} (millhouse computers list; no network calls here, millhouse computers add checks one over ssh)",
                t.names.len(),
                t.names.join(", ")
            ),
        },
    ));
    let width = rows.iter().map(|(l, _)| l.len()).max().unwrap_or(0);
    rows.iter()
        .map(|(l, v)| format!("{l:<width$}  {v}\n"))
        .collect()
}

#[cfg(test)]
mod tests;
