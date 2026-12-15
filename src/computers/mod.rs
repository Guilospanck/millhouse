//! The computers whose board the terminal app and the web page can show
//! (`<home>/computers.toml`), the `Runner` that runs a program on one of them (directly on
//! this Mac, or over `ssh`), and the way to reach another computer's server: its port, its
//! token and an ssh tunnel ([`open_remote`]).
//!
//! The terminal app, the server (which proxies the web page's requests, see [`remotes`]) and
//! the `millhouse computers` command all use this module; [`file`] adds and removes
//! entries, [`check`] tries a computer before it is saved.
//!
//! A remote token is fetched into memory by [`fetch_token`] and appears in no argument
//! list, no log and no error text. Error texts hold stderr at most, never stdout.

use serde_json::Value;
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;
use tokio::io::AsyncReadExt;
use tokio::process::Command;

pub mod check;
pub mod file;
pub mod guide;
pub mod overview;
pub mod remotes;
pub mod tunnel;

use tunnel::Tunnel;

/// The name of the computer the app runs on, `this - <user>/<os>` (for example
/// `this - ann/Darwin`); always first, never in the file. The file's names allow no `/`,
/// so no entry there can ever clash with it. Computed once, the same all through the
/// process.
pub fn this_computer() -> &'static str {
    static NAME: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    NAME.get_or_init(|| this_computer_name(&local_user(), &local_os()))
}

/// The name from a user and an operating system.
pub fn this_computer_name(user: &str, os: &str) -> String {
    format!("this - {user}/{os}")
}

/// The user: `USER`, else `LOGNAME`, else the password database, else `user`.
fn local_user() -> String {
    user_from(
        std::env::var("USER").ok(),
        std::env::var("LOGNAME").ok(),
        passwd_user,
    )
}

/// The first non-empty of the two names, else the lookup, else `user`.
fn user_from(
    user: Option<String>,
    logname: Option<String>,
    passwd: impl FnOnce() -> Option<String>,
) -> String {
    [user, logname, passwd()]
        .into_iter()
        .flatten()
        .map(|u| u.trim().to_string())
        .find(|u| !u.is_empty() && !u.chars().any(|c| c.is_control() || c == '/'))
        .unwrap_or_else(|| "user".into())
}

/// The name the password database holds for this user.
fn passwd_user() -> Option<String> {
    // SAFETY: `getpwuid` returns null or a record that stays valid until the next call;
    // the name is copied out at once and no other thread here calls into it.
    unsafe {
        let pw = libc::getpwuid(libc::getuid());
        if pw.is_null() || (*pw).pw_name.is_null() {
            return None;
        }
        std::ffi::CStr::from_ptr((*pw).pw_name)
            .to_str()
            .ok()
            .map(str::to_string)
    }
}

/// What `uname -s` prints.
fn local_os() -> String {
    // SAFETY: `uname` fills the zeroed struct it is given.
    let from_uname = unsafe {
        let mut u: libc::utsname = std::mem::zeroed();
        (libc::uname(&mut u) == 0).then(|| {
            std::ffi::CStr::from_ptr(u.sysname.as_ptr())
                .to_string_lossy()
                .into_owned()
        })
    };
    from_uname
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| os_from_consts(std::env::consts::OS))
}

/// The `uname -s` word for a Rust `OS` constant.
fn os_from_consts(os: &str) -> String {
    match os {
        "macos" => "Darwin".into(),
        "linux" => "Linux".into(),
        other => other.to_string(),
    }
}
/// How much of a program's output is kept.
const OUT_MAX: u64 = 1 << 20;
/// How many characters of an error text are kept.
const TEXT_CHARS: usize = 200;
/// The limit of the calls that fetch the status and the token.
pub const CALL_LIMIT: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, PartialEq)]
pub struct Computer {
    pub name: String,
    /// The `ssh` target (`user@host` or a `Host` alias); None is this Mac.
    pub ssh: Option<String>,
    pub millhouse: String,
    pub osh: String,
    pub claude: String,
}

impl Computer {
    pub fn this_mac() -> Computer {
        Computer {
            name: this_computer().to_string(),
            ssh: None,
            millhouse: "millhouse".into(),
            osh: "osh".into(),
            claude: "claude".into(),
        }
    }
}

/// An `ssh` target that can never be read as an option or split into words.
pub fn ssh_target_ok(s: &str) -> bool {
    !s.is_empty() && !s.starts_with('-') && !s.chars().any(|c| c.is_whitespace() || c.is_control())
}

/// A program name the remote shell takes as one plain word.
pub fn program_ok(s: &str) -> bool {
    !s.is_empty()
        && !s.starts_with('-')
        && s.chars().all(|c| {
            c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '/' | '-' | '+' | '@' | '%')
        })
}

/// This Mac first, then the entries of `<home>/computers.toml`. A missing file is just
/// this Mac. A bad file is an error text that names the file (and the entry).
pub fn load(home: &Path) -> Result<Vec<Computer>, String> {
    let path = home.join("computers.toml");
    let text = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok(vec![Computer::this_mac()]);
        }
        Err(e) => return Err(format!("computers.toml: {}", e.kind())),
    };
    parse(&text)
}

fn parse(text: &str) -> Result<Vec<Computer>, String> {
    let table: toml::Table = text
        .parse()
        .map_err(|e: toml::de::Error| format!("computers.toml: {}", e.message()))?;
    let mut out = vec![Computer::this_mac()];
    let entries = match table.get("computers") {
        None => return Ok(out),
        Some(toml::Value::Array(a)) => a,
        Some(_) => {
            return Err("computers.toml: `computers` must be a list of [[computers]]".into());
        }
    };
    for (i, e) in entries.iter().enumerate() {
        let t = e
            .as_table()
            .ok_or_else(|| format!("computers.toml: entry {} is not a table", i + 1))?;
        let get = |k: &str, default: &str| -> Result<String, String> {
            match t.get(k) {
                None => Ok(default.to_string()),
                Some(v) => v
                    .as_str()
                    .map(str::to_string)
                    .ok_or_else(|| format!("computers.toml: entry {}: `{k}` is not text", i + 1)),
            }
        };
        let name = get("name", "")?;
        let shown = if name.trim().is_empty() {
            format!("entry {}", i + 1)
        } else {
            format!("`{name}`")
        };
        if name.trim().is_empty() || name != name.trim() || name.chars().any(char::is_control) {
            return Err(format!("computers.toml: {shown}: the name is empty or odd"));
        }
        if name == this_computer() {
            return Err(format!("computers.toml: `{name}` is reserved"));
        }
        if out.iter().any(|c| c.name == name) {
            return Err(format!("computers.toml: `{name}` appears twice"));
        }
        let ssh = get("ssh", "")?;
        if !ssh_target_ok(&ssh) {
            return Err(format!(
                "computers.toml: `{name}`: `ssh` must be a host or user@host \
                 (no spaces, not starting with -)"
            ));
        }
        let (millhouse, osh, claude) = (
            get("millhouse", "millhouse")?,
            get("osh", "osh")?,
            get("claude", "claude")?,
        );
        for (k, v) in [
            ("millhouse", &millhouse),
            ("osh", &osh),
            ("claude", &claude),
        ] {
            if !program_ok(v) {
                return Err(format!(
                    "computers.toml: `{name}`: `{k}` is not a plain program name"
                ));
            }
        }
        out.push(Computer {
            name,
            ssh: Some(ssh),
            millhouse,
            osh,
            claude,
        });
    }
    Ok(out)
}

/// `s` as one word for a POSIX shell. Plain words stay as they are.
pub fn sh_quote(s: &str) -> String {
    let plain = !s.is_empty()
        && s.chars().all(|c| {
            c.is_ascii_alphanumeric()
                || matches!(c, '-' | '_' | '.' | '/' | '=' | ':' | '@' | '%' | '+' | ',')
        });
    if plain {
        s.to_string()
    } else {
        format!("'{}'", s.replace('\'', "'\\''"))
    }
}

/// What a run came to. `Failed` holds a short stderr text, never stdout.
#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    Ok {
        stdout: String,
    },
    Failed(String),
    /// ssh could not log in without a password or passphrase.
    NeedsKey,
    /// The program does not exist there.
    NoProgram,
    TimedOut,
}

/// Runs programs on one computer.
#[derive(Debug, Clone)]
pub struct Runner {
    ssh: Option<String>,
    /// The `ssh` program to start (a test points it at a missing file).
    ssh_program: String,
}

fn short(text: &str) -> String {
    text.lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .map(|l| l.chars().take(TEXT_CHARS).collect())
        .unwrap_or_default()
}

impl Runner {
    pub fn for_computer(c: &Computer) -> Runner {
        Runner {
            ssh: c.ssh.clone(),
            ssh_program: "ssh".into(),
        }
    }

    /// Start `program` instead of `ssh` for a remote computer.
    pub fn with_ssh_program(mut self, program: &str) -> Runner {
        self.ssh_program = program.into();
        self
    }

    /// The command line: for this Mac `[program, args...]`; over ssh
    /// `ssh -o BatchMode=yes -o ConnectTimeout=5 <ssh> -- <program> <quoted args...>`.
    pub fn argv(&self, program: &str, args: &[&str]) -> Vec<String> {
        match &self.ssh {
            None => std::iter::once(program)
                .chain(args.iter().copied())
                .map(str::to_string)
                .collect(),
            Some(target) => {
                let mut v: Vec<String> = ["ssh", "-o", "BatchMode=yes", "-o", "ConnectTimeout=5"]
                    .into_iter()
                    .map(str::to_string)
                    .collect();
                v.push(target.clone());
                v.push("--".into());
                v.push(program.to_string());
                v.extend(args.iter().map(|a| sh_quote(a)));
                v
            }
        }
    }

    /// Run `program args`; at `limit` the process and its group are killed.
    pub async fn run(&self, program: &str, args: &[&str], limit: Duration) -> Outcome {
        if let Some(t) = &self.ssh
            && !ssh_target_ok(t)
        {
            return Outcome::Failed("the ssh target is not valid".into());
        }
        let mut argv = self.argv(program, args);
        if self.ssh.is_some() {
            argv[0].clone_from(&self.ssh_program);
        }
        let mut cmd = Command::new(&argv[0]);
        cmd.args(&argv[1..])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .process_group(0);
        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                // For a remote computer it is ssh that is missing, not the program.
                return if self.ssh.is_some() {
                    Outcome::Failed("ssh not found".into())
                } else {
                    Outcome::NoProgram
                };
            }
            Err(e) => return Outcome::Failed(format!("could not start {}: {}", argv[0], e.kind())),
        };
        let pid = child.id();
        // Dropping this run (a caller gave up, ctrl-c in the CLI) kills the whole group, not
        // only the direct child: `kill_on_drop` alone would leave what it started.
        let mut group = GroupGuard(pid);
        let mut out = child.stdout.take().expect("piped");
        let mut err = child.stderr.take().expect("piped");
        let work = async {
            let (mut o, mut e) = (Vec::new(), Vec::new());
            let mut out = (&mut out).take(OUT_MAX);
            let mut err = (&mut err).take(OUT_MAX);
            let (_, _, status) = tokio::join!(
                out.read_to_end(&mut o),
                err.read_to_end(&mut e),
                child.wait()
            );
            (o, e, status)
        };
        let done = tokio::time::timeout(limit, work).await;
        let Ok((o, e, status)) = done else {
            if let Some(pid) = pid {
                // SAFETY: killpg on the group this call created for the child.
                unsafe { libc::killpg(pid as i32, libc::SIGKILL) };
            }
            group.0 = None;
            let _ = child.kill().await;
            return Outcome::TimedOut;
        };
        // Waited for: its pid may be reused from now on.
        group.0 = None;
        let Ok(status) = status else {
            return Outcome::Failed("the program could not be waited for".into());
        };
        let stderr = String::from_utf8_lossy(&e).into_owned();
        if status.success() {
            return Outcome::Ok {
                stdout: String::from_utf8_lossy(&o).into_owned(),
            };
        }
        let code = status.code();
        if self.ssh.is_some() {
            if code == Some(255) && stderr.contains("Permission denied") {
                return Outcome::NeedsKey;
            }
            if code == Some(127) {
                return Outcome::NoProgram;
            }
        }
        let text = short(&stderr);
        Outcome::Failed(if text.is_empty() {
            match code {
                Some(c) => format!("{program} exited with {c}"),
                None => format!("{program} was stopped"),
            }
        } else {
            text
        })
    }
}

/// Kills the process group of a run that is dropped before its child was waited for.
struct GroupGuard(Option<u32>);

impl Drop for GroupGuard {
    fn drop(&mut self) {
        if let Some(pid) = self.0 {
            // SAFETY: killpg on the group `Runner::run` created for a child not yet reaped.
            unsafe { libc::killpg(pid as i32, libc::SIGKILL) };
        }
    }
}

/// The words the UI shows for an outcome that is not a success.
pub fn outcome_text(o: &Outcome, program: &str) -> String {
    match o {
        Outcome::Ok { .. } => String::new(),
        Outcome::Failed(t) => t.clone(),
        Outcome::NeedsKey => "ssh needs a key".into(),
        Outcome::NoProgram => format!("no {program}"),
        Outcome::TimedOut => "no answer in time".into(),
    }
}

/// The server token of `c`, from `millhouse mcp headers`, kept in memory only.
pub async fn fetch_token(r: &Runner, c: &Computer) -> Result<String, String> {
    match r.run(&c.millhouse, &["mcp", "headers"], CALL_LIMIT).await {
        Outcome::Ok { stdout } => parse_token(&stdout),
        o => Err(outcome_text(&o, "millhouse server")),
    }
}

/// What [`open_remote`] gives: the tunnel (its ssh child dies with it), the port the
/// server listens on over there (the `Host` header must name it), and its token.
pub struct Opened {
    pub tunnel: Tunnel,
    pub remote_port: u16,
    pub token: String,
    /// `server.running` of the status, when it says.
    pub running: Option<bool>,
}

/// Reach another computer's server: its port from `mcp status --json`, its token over
/// ssh, then a tunnel to the port. The error is a short text; it never holds the token.
pub async fn open_remote(c: &Computer) -> Result<Opened, String> {
    let runner = Runner::for_computer(c);
    let o = runner
        .run(
            &c.millhouse,
            &[
                "mcp", "status", "--json", "--claude", &c.claude, "--osh", &c.osh,
            ],
            CALL_LIMIT,
        )
        .await;
    let (remote_port, running) = match o {
        Outcome::Ok { stdout } => (
            remote_port(&stdout)?,
            serde_json::from_str::<Value>(stdout.trim())
                .ok()
                .and_then(|v| v["server"]["running"].as_bool()),
        ),
        o => return Err(outcome_text(&o, "millhouse server")),
    };
    let token = fetch_token(&runner, c).await?;
    let tunnel = Tunnel::open(c, remote_port)
        .map_err(|e| format!("could not open the ssh tunnel: {}", e.kind()))?;
    Ok(Opened {
        tunnel,
        remote_port,
        token,
        running,
    })
}

/// `server.port` of `mcp status --json`.
pub fn remote_port(stdout: &str) -> Result<u16, String> {
    serde_json::from_str::<Value>(stdout.trim())
        .ok()
        .and_then(|v| v["server"]["port"].as_u64())
        .and_then(|p| u16::try_from(p).ok())
        .ok_or_else(|| "the status reply is not what was expected".to_string())
}

fn parse_token(stdout: &str) -> Result<String, String> {
    let bad = || "the token reply is not what was expected".to_string();
    let v: Value = serde_json::from_str(stdout.trim()).map_err(|_| bad())?;
    let token = v
        .get("Authorization")
        .and_then(Value::as_str)
        .and_then(|a| a.strip_prefix("Bearer "))
        .ok_or_else(bad)?;
    if token.is_empty() || token.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err(bad());
    }
    Ok(token.to_string())
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_name_is_this_dash_user_slash_os() {
        assert_eq!(this_computer_name("ann", "Darwin"), "this - ann/Darwin");
        assert_eq!(this_computer_name("bob", "Linux"), "this - bob/Linux");
    }

    #[test]
    fn this_computer_is_the_same_every_time_and_fits_the_format() {
        let n = this_computer();
        assert!(std::ptr::eq(n, this_computer()));
        assert!(n.starts_with("this - ") && n.contains('/'), "{n}");
        assert!(!local_os().is_empty() && !n.ends_with('/'));
    }

    #[test]
    fn the_user_comes_from_user_then_logname_then_the_database_then_user() {
        let some = |s: &str| Some(s.to_string());
        assert_eq!(user_from(some("a"), some("b"), || some("c")), "a");
        assert_eq!(user_from(None, some("b"), || some("c")), "b");
        assert_eq!(user_from(some(""), None, || some("c")), "c");
        assert_eq!(user_from(None, None, || some("c")), "c");
        assert_eq!(user_from(None, None, || None), "user");
        assert_eq!(user_from(some("a/b"), None, || None), "user");
    }

    #[test]
    fn the_os_word_is_what_uname_prints() {
        assert_eq!(os_from_consts("macos"), "Darwin");
        assert_eq!(os_from_consts("linux"), "Linux");
        assert_eq!(os_from_consts("freebsd"), "freebsd");
    }

    #[test]
    fn a_file_entry_with_the_name_of_this_computer_is_reserved() {
        let d = home_with(&format!(
            "[[computers]]\nname = \"{}\"\nssh = \"h\"\n",
            this_computer()
        ));
        assert!(load(d.path()).unwrap_err().contains("reserved"));
    }

    use super::*;

    fn home_with(text: &str) -> tempfile::TempDir {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("computers.toml"), text).unwrap();
        d
    }

    #[test]
    fn no_file_is_just_this_mac() {
        let d = tempfile::tempdir().unwrap();
        let v = load(d.path()).unwrap();
        assert_eq!(v, vec![Computer::this_mac()]);
        assert_eq!(v[0].name, crate::computers::this_computer());
        assert!(v[0].ssh.is_none());
    }

    #[test]
    fn parses_entries_with_defaults() {
        let d = home_with(
            "[[computers]]\nname = \"mini\"\nssh = \"me@mini.local\"\n\n\
             [[computers]]\nname = \"box\"\nssh = \"box\"\nmillhouse = \"/opt/m/millhouse\"\nosh = \"o\"\nclaude = \"c\"\n",
        );
        let v = load(d.path()).unwrap();
        assert_eq!(v.len(), 3);
        assert_eq!(v[0].name, crate::computers::this_computer());
        assert_eq!(v[1].name, "mini");
        assert_eq!(v[1].ssh.as_deref(), Some("me@mini.local"));
        assert_eq!(
            (&*v[1].millhouse, &*v[1].osh, &*v[1].claude),
            ("millhouse", "osh", "claude")
        );
        assert_eq!(
            (&*v[2].millhouse, &*v[2].osh, &*v[2].claude),
            ("/opt/m/millhouse", "o", "c")
        );
    }

    #[test]
    fn ssh_target_starting_with_dash_is_refused() {
        for bad in ["-oProxyCommand=touch /tmp/x", "-oProxyCommand=x", "-v"] {
            let d = home_with(&format!(
                "[[computers]]\nname = \"evil\"\nssh = \"{bad}\"\n"
            ));
            let e = load(d.path()).unwrap_err();
            assert!(e.contains("evil"), "{e}");
        }
    }

    #[test]
    fn ssh_target_with_space_is_refused() {
        for bad in ["a b", "a\\tb", "a\\nb", "a\\u0007b", ""] {
            let d = home_with(&format!(
                "[[computers]]\nname = \"spacey\"\nssh = \"{bad}\"\n"
            ));
            let e = load(d.path()).unwrap_err();
            assert!(e.contains("spacey"), "{e}");
        }
    }

    #[test]
    fn duplicate_and_reserved_names_are_refused() {
        let d = home_with(
            "[[computers]]\nname = \"a\"\nssh = \"h\"\n[[computers]]\nname = \"a\"\nssh = \"h2\"\n",
        );
        assert!(load(d.path()).unwrap_err().contains("`a`"));
        let d = home_with(&format!(
            "[[computers]]\nname = \"{}\"\nssh = \"h\"\n",
            this_computer()
        ));
        assert!(
            load(d.path())
                .unwrap_err()
                .contains(crate::computers::this_computer())
        );
        let d = home_with("[[computers]]\nname = \"\"\nssh = \"h\"\n");
        assert!(load(d.path()).is_err());
        let d = home_with("[[computers]]\nssh = \"h\"\n");
        assert!(load(d.path()).is_err());
    }

    #[test]
    fn bad_toml_gives_a_message_naming_the_file() {
        let d = home_with("[[computers\nname = ");
        let e = load(d.path()).unwrap_err();
        assert!(e.starts_with("computers.toml"), "{e}");
    }

    #[test]
    fn argv_for_this_mac_is_the_program_and_args() {
        let r = Runner::for_computer(&Computer::this_mac());
        assert_eq!(
            r.argv("millhouse", &["mcp", "status", "--json"]),
            ["millhouse", "mcp", "status", "--json"]
        );
    }

    #[test]
    fn argv_for_ssh_matches_the_spec_exactly() {
        let c = Computer {
            name: "mini".into(),
            ssh: Some("me@mini.local".into()),
            ..Computer::this_mac()
        };
        let r = Runner::for_computer(&c);
        assert_eq!(
            r.argv("millhouse", &["mcp", "status", "--json"]),
            [
                "ssh",
                "-o",
                "BatchMode=yes",
                "-o",
                "ConnectTimeout=5",
                "me@mini.local",
                "--",
                "millhouse",
                "mcp",
                "status",
                "--json"
            ]
        );
    }

    #[test]
    fn sh_quote_survives_spaces_quotes_and_semicolons() {
        for s in [
            "a b",
            "it's",
            "x; touch /tmp/never",
            "",
            "plain-word",
            "$(x) `y` \"z\" \\",
        ] {
            let out = std::process::Command::new("sh")
                .arg("-c")
                .arg(format!("printf %s {}", sh_quote(s)))
                .output()
                .unwrap();
            assert_eq!(String::from_utf8_lossy(&out.stdout), s);
        }
        assert!(!std::path::Path::new("/tmp/never").exists());
    }

    #[test]
    fn token_parsing_wants_exactly_a_bearer_header() {
        assert_eq!(
            parse_token("{\"Authorization\":\"Bearer abc\"}\n").unwrap(),
            "abc"
        );
        assert!(parse_token("{\"Authorization\":\"Basic abc\"}").is_err());
        assert!(parse_token("not json abc").is_err());
    }
    #[test]
    fn the_remote_port_comes_from_the_status_json() {
        let j = r#"{"server":{"running":false,"port":7001,"url":"x"},"claude":{},"osh":{}}"#;
        assert_eq!(remote_port(j), Ok(7001));
        assert!(remote_port("nope").is_err());
        assert!(remote_port(r#"{"server":{"port":99999}}"#).is_err());
    }
}
