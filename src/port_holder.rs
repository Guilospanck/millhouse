//! Who holds the server's port. A server start that fails with `Address already in use`
//! is usually an older millhouse server that is still running (its lock and token files
//! may be gone, so `millhouse stop` cannot find it) or another program. The first is
//! stopped (only when its process is a millhouse server); the second is named, and never
//! touched.

use crate::exec::run_limited;
use crate::mcp_admin::api_request;
use std::net::{Ipv4Addr, TcpListener};
use std::path::Path;
use std::time::{Duration, Instant};

/// How long each look at the port waits for an answer.
const LOOK: Duration = Duration::from_secs(2);
/// What the real lookups (`lsof`, `ss`, `ps`) may take.
const TOOL_LIMIT: Duration = Duration::from_secs(3);

/// What holds the port.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Held {
    /// Nothing listens there.
    Free,
    /// A millhouse server. `pid` is set only when that process was found and its command
    /// is a millhouse server's.
    Millhouse { pid: Option<u32> },
    /// Anything else, named when `lsof` or `ss` says what it is.
    Other {
        program: Option<String>,
        pid: Option<u32>,
    },
}

/// A process that listens on the port, as `lsof` or `ss` tells it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listener {
    pub pid: u32,
    pub name: String,
}

/// The lookups and the signals, so the logic is tested without a real port or process.
pub trait PortOps: Send + Sync {
    /// Whether nothing holds the port (a bind to 127.0.0.1 works).
    fn free(&self, port: u16) -> bool;
    /// Whether what answers on the port is a millhouse server (asked without the token).
    fn answers_as_millhouse(&self, port: u16) -> bool;
    /// The pid in the server's lock file, when a server holds the lock.
    fn lock_pid(&self) -> Option<u32>;
    /// The process that listens on the port.
    fn listener(&self, port: u16) -> Option<Listener>;
    /// The full command line of `pid`.
    fn command_of(&self, pid: u32) -> Option<String>;
    /// Sends SIGTERM (`kill: false`) or SIGKILL.
    fn signal(&self, pid: u32, kill: bool);
    fn alive(&self, pid: u32) -> bool;
}

/// Whether a command line is a millhouse server's: the program is named `millhouse...`
/// and `serve` is one of its arguments.
pub fn is_millhouse_server(command: &str) -> bool {
    let mut words = command.split_whitespace();
    let program = words.next().unwrap_or("");
    let name = program.rsplit('/').next().unwrap_or(program);
    name.starts_with("millhouse") && words.any(|w| w == "serve")
}

/// Who holds `port`.
pub fn inspect(ops: &dyn PortOps, port: u16) -> Held {
    if ops.free(port) {
        return Held::Free;
    }
    let listener = ops.listener(port);
    let me = std::process::id();
    let verified =
        |pid: u32| pid != me && ops.command_of(pid).is_some_and(|c| is_millhouse_server(&c));
    let pid = ops
        .lock_pid()
        .filter(|p| verified(*p))
        .or_else(|| listener.as_ref().map(|l| l.pid).filter(|p| verified(*p)));
    if pid.is_some() || ops.answers_as_millhouse(port) {
        return Held::Millhouse { pid };
    }
    Held::Other {
        program: listener.as_ref().map(|l| l.name.clone()),
        pid: listener.map(|l| l.pid),
    }
}

/// What to tell the owner about a port that is held (`None` when it is free).
/// `config_file` is where `port` is set.
pub fn describe(held: &Held, port: u16, config_file: &Path) -> Option<String> {
    match held {
        Held::Free => None,
        Held::Millhouse { pid } => Some(match pid {
            Some(pid) => {
                format!("an older millhouse server (pid {pid}) is still running on port {port}")
            }
            None => format!(
                "an older millhouse server is still running on port {port} (its pid could not be found)"
            ),
        }),
        Held::Other { program, pid } => {
            let who = match (program, pid) {
                (Some(p), Some(pid)) => format!("{p} (pid {pid})"),
                (Some(p), None) => p.clone(),
                (None, Some(pid)) => format!("another program (pid {pid})"),
                (None, None) => "another program".to_string(),
            };
            Some(format!(
                "port {port} is held by {who}, not by millhouse: millhouse leaves it alone; \
                 to use another port set `port = <number>` in {} and try again",
                config_file.display()
            ))
        }
    }
}

/// Stops the older millhouse server that holds the port (SIGTERM, then SIGKILL after
/// `grace`) and waits up to `wait` in all for the port to be free. Only a process that
/// [`inspect`] verified is signalled. `poll` is the pause between looks.
pub fn stop_old(
    ops: &dyn PortOps,
    port: u16,
    grace: Duration,
    wait: Duration,
    poll: Duration,
) -> Result<String, String> {
    // `lsof`/`ps` can miss their time limit on a busy machine: look up to 3 times for the pid
    let mut held = inspect(ops, port);
    for _ in 0..2 {
        if held != (Held::Millhouse { pid: None }) {
            break;
        }
        std::thread::sleep(poll);
        held = inspect(ops, port);
    }
    let pid = match held {
        Held::Free => return Ok("the port is free".into()),
        Held::Millhouse { pid: Some(pid) } => pid,
        Held::Millhouse { pid: None } => {
            return Err(format!(
                "an older millhouse server holds port {port}, but its pid could not be found; stop it yourself"
            ));
        }
        Held::Other { program, .. } => {
            return Err(format!(
                "port {port} is held by {}, not by millhouse; nothing was stopped",
                program.as_deref().unwrap_or("another program")
            ));
        }
    };
    let began = Instant::now();
    ops.signal(pid, false);
    let mut killed = false;
    loop {
        if !ops.alive(pid) && ops.free(port) {
            return Ok(format!(
                "stopped the older millhouse server (pid {pid}){}",
                if killed { " with SIGKILL" } else { "" }
            ));
        }
        let t = began.elapsed();
        if !killed && t >= grace {
            ops.signal(pid, true);
            killed = true;
        }
        if t >= wait {
            return Err(format!(
                "the older millhouse server (pid {pid}) still holds port {port} after {} s",
                wait.as_secs()
            ));
        }
        std::thread::sleep(poll);
    }
}

/// Tests: nothing holds any port.
#[doc(hidden)]
pub struct FreePorts;

#[doc(hidden)]
impl PortOps for FreePorts {
    fn free(&self, _: u16) -> bool {
        true
    }
    fn answers_as_millhouse(&self, _: u16) -> bool {
        false
    }
    fn lock_pid(&self) -> Option<u32> {
        None
    }
    fn listener(&self, _: u16) -> Option<Listener> {
        None
    }
    fn command_of(&self, _: u32) -> Option<String> {
        None
    }
    fn signal(&self, _: u32, _: bool) {}
    fn alive(&self, _: u32) -> bool {
        false
    }
}

/// The real lookups.
pub struct RealPorts {
    pub home: std::path::PathBuf,
}

impl RealPorts {
    pub fn new(home: &Path) -> Self {
        RealPorts {
            home: home.to_path_buf(),
        }
    }
}

impl PortOps for RealPorts {
    fn free(&self, port: u16) -> bool {
        TcpListener::bind((Ipv4Addr::LOCALHOST, port)).is_ok()
    }

    fn answers_as_millhouse(&self, port: u16) -> bool {
        // Its own thread and runtime: this is blocking code, possibly inside async code.
        std::thread::spawn(move || {
            let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            else {
                return false;
            };
            // Never the real token: whatever listens may be another program. A millhouse
            // server answers any /api request without the right token with 401 and this
            // message; its board page is titled `millhouse`.
            let api = rt.block_on(api_request(
                port,
                "probe",
                "GET",
                "/api/runner",
                None,
                LOOK,
                16 << 10,
            ));
            if let Ok((401, body)) = api
                && body.contains("missing or wrong bearer token")
            {
                return true;
            }
            let page = rt.block_on(api_request(
                port,
                "probe",
                "GET",
                "/",
                None,
                LOOK,
                256 << 10,
            ));
            matches!(page, Ok((200, body)) if body.contains("<title>millhouse</title>"))
        })
        .join()
        .unwrap_or(false)
    }

    fn lock_pid(&self) -> Option<u32> {
        if !crate::config::server_running(&self.home) {
            return None;
        }
        crate::config::serve_pid(&self.home).and_then(|p| u32::try_from(p).ok())
    }

    fn listener(&self, port: u16) -> Option<Listener> {
        let lsof = || {
            let args: Vec<String> = ["-nP", &format!("-iTCP:{port}"), "-sTCP:LISTEN", "-F", "pc"]
                .map(String::from)
                .to_vec();
            parse_lsof(&run_first(&["lsof", "/usr/sbin/lsof"], &args)?)
        };
        let ss = || {
            let args: Vec<String> = ["-ltnpH", "sport", "=", &format!(":{port}")]
                .map(String::from)
                .to_vec();
            parse_ss(&run_first(&["ss", "/usr/sbin/ss", "/sbin/ss"], &args)?)
        };
        if cfg!(target_os = "macos") {
            lsof().or_else(ss)
        } else {
            ss().or_else(lsof)
        }
    }

    fn command_of(&self, pid: u32) -> Option<String> {
        let args: Vec<String> = ["-o", "command=", "-p", &pid.to_string()]
            .map(String::from)
            .to_vec();
        let out = run_first(&["ps", "/bin/ps"], &args)?;
        let line = out.lines().next()?.trim().to_string();
        (!line.is_empty()).then_some(line)
    }

    fn signal(&self, pid: u32, kill: bool) {
        let Ok(pid) = i32::try_from(pid) else { return };
        if pid <= 1 {
            return;
        }
        let sig = if kill { libc::SIGKILL } else { libc::SIGTERM };
        // SAFETY: `kill` takes plain integers; `pid` is above 1.
        unsafe { libc::kill(pid, sig) };
    }

    fn alive(&self, pid: u32) -> bool {
        let Ok(pid) = i32::try_from(pid) else {
            return false;
        };
        // SAFETY: signal 0 only checks that the process exists.
        unsafe { libc::kill(pid, 0) == 0 }
    }
}

/// The stdout of the first of `programs` that can be run (`lsof` and `ss` live in
/// `/usr/sbin`, which a minimal `PATH` may lack).
fn run_first(programs: &[&str], args: &[String]) -> Option<String> {
    programs
        .iter()
        .find_map(|p| run_limited(p, args, TOOL_LIMIT).ok())
        .map(|o| o.stdout)
}

/// The first process in `lsof -F pc` output (lines `p<pid>`, then `c<command>`).
pub fn parse_lsof(output: &str) -> Option<Listener> {
    let mut pid = None;
    for line in output.lines() {
        if let Some(p) = line.strip_prefix('p') {
            pid = p.trim().parse::<u32>().ok();
        } else if let Some(c) = line.strip_prefix('c')
            && let Some(pid) = pid
        {
            return Some(Listener {
                pid,
                name: c.trim().to_string(),
            });
        }
    }
    None
}

/// The first process in `ss -ltnpH` output: `... users:(("millhouse",pid=1234,fd=9))`.
pub fn parse_ss(output: &str) -> Option<Listener> {
    output.lines().find_map(|l| {
        let users = l.split_once("users:((")?.1;
        let name = users.strip_prefix('"')?.split_once('"')?.0.to_string();
        let pid = users
            .split_once("pid=")?
            .1
            .split(|c: char| !c.is_ascii_digit())
            .next()?
            .parse()
            .ok()?;
        Some(Listener { pid, name })
    })
}

/// `reason`, and what holds the port when `reason` is `Address already in use`.
pub fn explain_failure(ops: &dyn PortOps, home: &Path, port: u16, reason: &str) -> String {
    if !address_in_use(reason) {
        return reason.to_string();
    }
    let held = inspect(ops, port);
    let Some(text) = describe(&held, port, &home.join(crate::config::CONFIG_FILE)) else {
        return reason.to_string();
    };
    let fix = match held {
        Held::Millhouse { pid: Some(_) } => {
            "; `millhouse serve --detach --replace` stops it and starts the new one"
        }
        _ => "",
    };
    format!("{reason}: {text}{fix}")
}

/// Whether a failure text says the port was taken (Linux `os error 98`, macOS 48).
pub fn address_in_use(reason: &str) -> bool {
    reason.contains("Address already in use")
}

#[cfg(test)]
mod tests;
