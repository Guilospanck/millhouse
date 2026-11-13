//! Status probes. They run on a background thread and never touch the token's
//! contents: only whether the file exists.

use crate::proc::Msg;
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

pub const DEFAULT_PORT: u16 = 7878;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mcp {
    Unknown,
    Registered,
    NotRegistered,
    NoClaude,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Status {
    /// `None` until the first probe answered.
    pub server_up: Option<bool>,
    pub port: u16,
    pub binary: bool,
    pub web: bool,
    pub token: bool,
    pub mcp: Mcp,
    /// From `config.toml`; `None` when there is no config yet.
    pub tickets_dir: Option<String>,
}

impl Default for Status {
    fn default() -> Self {
        Status {
            server_up: None,
            port: DEFAULT_PORT,
            binary: false,
            web: false,
            token: false,
            mcp: Mcp::Unknown,
            tickets_dir: None,
        }
    }
}

/// `$MILLHOUSE_HOME`, else `~/.config/millhouse` (the rule of the product's config).
pub fn home_dir() -> Option<PathBuf> {
    if let Some(h) = std::env::var_os("MILLHOUSE_HOME").filter(|h| !h.is_empty()) {
        return Some(PathBuf::from(h));
    }
    let home = std::env::var_os("HOME").filter(|h| !h.is_empty())?;
    Some(PathBuf::from(home).join(".config").join("millhouse"))
}

/// `port` from the text of a config file; the default for anything unusable.
pub fn parse_port(text: &str) -> u16 {
    toml::from_str::<toml::Table>(text)
        .ok()
        .and_then(|t| t.get("port")?.as_integer())
        .and_then(|p| u16::try_from(p).ok())
        .filter(|p| *p != 0)
        .unwrap_or(DEFAULT_PORT)
}

/// `tickets_dir` from the text of a config file.
pub fn parse_tickets_dir(text: &str) -> Option<String> {
    toml::from_str::<toml::Table>(text)
        .ok()?
        .get("tickets_dir")?
        .as_str()
        .map(str::to_string)
}

pub fn server_reachable(port: u16) -> bool {
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    TcpStream::connect_timeout(&addr, Duration::from_millis(200)).is_ok()
}

/// `claude mcp get millhouse` exits 0 when registered. Bounded wait: a stuck
/// `claude` is reported as unknown, not waited on.
fn probe_mcp() -> Mcp {
    let spawned = Command::new("claude")
        .args(["mcp", "get", "millhouse"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    let mut child = match spawned {
        Ok(c) => c,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Mcp::NoClaude,
        Err(_) => return Mcp::Unknown,
    };
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        match child.try_wait() {
            Ok(Some(s)) if s.success() => return Mcp::Registered,
            Ok(Some(_)) => return Mcp::NotRegistered,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(50)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return Mcp::Unknown;
            }
        }
    }
}

/// Probe everything. `mcp` is reused when given (the periodic refresh does not
/// start `claude` every few seconds).
pub fn probe(root: &Path, home: &Path, mcp: Option<Mcp>) -> Status {
    let cfg = std::fs::read_to_string(home.join("config.toml")).ok();
    let port = cfg.as_deref().map_or(DEFAULT_PORT, parse_port);
    Status {
        server_up: Some(server_reachable(port)),
        port,
        binary: root.join("target/release/millhouse").is_file(),
        web: root.join("web/dist/index.html").is_file(),
        token: home.join("token").is_file(),
        mcp: mcp.unwrap_or_else(probe_mcp),
        tickets_dir: cfg.as_deref().and_then(parse_tickets_dir),
    }
}

pub fn spawn_probe(tx: Sender<Msg>, root: PathBuf, home: PathBuf, mcp: Option<Mcp>) {
    std::thread::spawn(move || {
        let _ = tx.send(Msg::Status(probe(&root, &home, mcp)));
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn port_defaults_and_parses() {
        assert_eq!(parse_port(""), 7878);
        assert_eq!(parse_port("tickets_dir = \"/t\"\n"), 7878);
        assert_eq!(parse_port("port = 9000\n"), 9000);
        assert_eq!(parse_port("tickets_dir = \"/t\"\nport = 9000\n"), 9000);
    }

    #[test]
    fn port_garbage_falls_back() {
        assert_eq!(parse_port("this is not toml ]["), 7878);
        assert_eq!(parse_port("port = \"x\""), 7878);
        assert_eq!(parse_port("port = 70000"), 7878);
        assert_eq!(parse_port("port = -1"), 7878);
        assert_eq!(parse_port("port = 0"), 7878);
    }

    #[test]
    fn tickets_dir_is_read() {
        assert_eq!(
            parse_tickets_dir("tickets_dir = \"/t\"").as_deref(),
            Some("/t")
        );
        assert_eq!(parse_tickets_dir("port = 1"), None);
        assert_eq!(parse_tickets_dir("garbage ]["), None);
    }

    #[test]
    fn closed_port_is_down() {
        // Bind to get a free port, then close it.
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        assert!(server_reachable(port));
        drop(l);
        // The OS may take a moment to refuse connections on the closed port.
        let end = Instant::now() + Duration::from_secs(2);
        while server_reachable(port) && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(!server_reachable(port));
    }
}
