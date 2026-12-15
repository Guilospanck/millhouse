//! Config file and bearer token, both kept in the millhouse home folder.

use crate::board::Board;
use crate::programs::Places;
use crate::ticket::Context;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Read, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

pub const CONFIG_FILE: &str = "config.toml";
pub const TOKEN_FILE: &str = "token";
const TOKEN_BYTES: usize = 32;
pub const OSH_TOKEN_FILE: &str = "osh-token";
pub const SERVE_LOCK_FILE: &str = "serve.lock";
pub const TICKET_NUMBERS_FILE: &str = "ticket-numbers.toml";

fn default_port() -> u16 {
    7878
}

fn default_max_attachment_mb() -> u64 {
    25
}

fn default_web_dir() -> PathBuf {
    PathBuf::from("web/dist")
}

fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .filter(|h| !h.is_empty())
        .map(PathBuf::from)
}

/// `~/Downloads`, `~/Desktop`, `~/Documents` and the system temp folder.
fn default_attachment_roots() -> Vec<PathBuf> {
    let mut roots: Vec<PathBuf> = home_dir()
        .map(|h| {
            ["Downloads", "Desktop", "Documents"]
                .iter()
                .map(|d| h.join(d))
                .collect()
        })
        .unwrap_or_default();
    roots.push(std::env::temp_dir());
    roots
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub tickets_dir: PathBuf,
    #[serde(default = "default_port")]
    pub port: u16,
    #[serde(default = "default_max_attachment_mb")]
    pub max_attachment_mb: u64,
    #[serde(default = "default_web_dir")]
    pub web_dir: PathBuf,
    /// Folders the MCP `add_attachment` tool may read a `path` from; empty turns that
    /// mode off. A leading `~/` means the home folder.
    #[serde(default = "default_attachment_roots")]
    pub attachment_roots: Vec<PathBuf>,
    #[serde(default)]
    pub osh: OshConfig,
    #[serde(default)]
    pub runner: RunnerConfig,
    #[serde(default)]
    pub gh: GhConfig,
    /// Per context (`personal`, `work`) settings for the runner; a ticket runs in its
    /// project's context. A file with no
    /// `contexts` table (one written before contexts existed) gets the same `personal`
    /// context a new file gets; `work` is never added on its own.
    #[serde(default = "default_contexts")]
    pub contexts: BTreeMap<String, ContextConfig>,
}

/// How the runner reaches the osh (openshell) service.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct OshConfig {
    pub url: String,
    /// Empty (the default) means `<home>/osh-token`; `load_or_init` fills it in.
    pub token_file: PathBuf,
    /// The `osh` program, looked up on `PATH` unless it has a folder part. A bare name that
    /// is not on `PATH` is looked for where osh's installer and Homebrew put it
    /// (`~/.local/bin`, the folder of the real `brew`): `load_or_init` gives that file's
    /// path.
    pub program: PathBuf,
    /// Install the owner's agent setup into a sandbox when it is created or reused.
    pub agent_sync: bool,
    /// Hard limit, in seconds, for one `osh sync-agents --apply` run.
    pub agent_sync_secs: u64,
}

impl Default for OshConfig {
    fn default() -> Self {
        OshConfig {
            url: "http://127.0.0.1:17800/mcp".into(),
            token_file: PathBuf::new(),
            program: PathBuf::from("osh"),
            agent_sync: true,
            agent_sync_secs: 1200,
        }
    }
}

/// The GitHub CLI used to create and check repositories for projects.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct GhConfig {
    /// The `gh` program, looked up on `PATH` unless it has a folder part.
    pub program: PathBuf,
}

impl Default for GhConfig {
    fn default() -> Self {
        GhConfig {
            program: PathBuf::from("gh"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct RunnerConfig {
    /// Most runs at once; `0` (the default) is no limit.
    pub max_concurrent: usize,
    pub poll_secs: u64,
    /// Saved transcripts older than this many days are removed; `0` keeps them for ever.
    pub keep_transcripts_days: u64,
}

impl RunnerConfig {
    /// The most runs at once: `max_concurrent`, or no limit when it is `0`.
    pub fn limit(&self) -> usize {
        match self.max_concurrent {
            0 => usize::MAX,
            n => n,
        }
    }
}

impl Default for RunnerConfig {
    fn default() -> Self {
        RunnerConfig {
            max_concurrent: 0,
            poll_secs: 30,
            keep_transcripts_days: 30,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ContextConfig {
    /// Clone URL with a `{project}` placeholder.
    pub repo_url_template: String,
    #[serde(default = "default_image")]
    pub image: String,
    #[serde(default = "default_providers")]
    pub providers: Vec<String>,
    #[serde(default)]
    pub toolchains: Vec<String>,
    #[serde(default)]
    pub stage_max_secs: Option<u64>,
}

fn default_contexts() -> BTreeMap<String, ContextConfig> {
    BTreeMap::from([("personal".to_string(), ContextConfig::personal_default())])
}

fn default_image() -> String {
    "claude-code:latest".into()
}

fn default_providers() -> Vec<String> {
    vec!["claude-code".into()]
}

/// Removes the retired `token_env_var` key from every `[contexts.*]` table and returns one
/// warning per context that still had it. A token is now one osh secret per repo.
fn drop_token_env_var(table: &mut toml::Table) -> Vec<String> {
    let Some(toml::Value::Table(contexts)) = table.get_mut("contexts") else {
        return Vec::new();
    };
    let mut warnings = Vec::new();
    for (name, ctx) in contexts.iter_mut() {
        if let toml::Value::Table(t) = ctx
            && t.remove("token_env_var").is_some()
        {
            warnings.push(format!(
                "[contexts.{name}] token_env_var is ignored: each project now uses the osh secret named after its repo (for example MILLHOUSE_GITHUB_TOKEN for millhouse)"
            ));
        }
    }
    warnings
}

impl ContextConfig {
    fn personal_default() -> Self {
        ContextConfig {
            repo_url_template: "https://github.com/Guilospanck/{project}.git".into(),
            image: default_image(),
            providers: default_providers(),
            toolchains: Vec::new(),
            stage_max_secs: None,
        }
    }

    pub fn repo_url(&self, project: &str) -> String {
        self.repo_url_template.replace("{project}", project)
    }

    /// The repository a run of `project` clones in this context: the project file's
    /// `repo_url` when it has one, else this context's template. The runner and the
    /// GitHub token route both use it, so they name the same repository.
    pub fn repo_url_or(&self, file_url: Option<String>, project: &str) -> String {
        file_url.unwrap_or_else(|| self.repo_url(project))
    }
}

/// `$MILLHOUSE_HOME`, else `~/.config/millhouse`.
pub fn default_home() -> io::Result<PathBuf> {
    if let Some(h) = std::env::var_os("MILLHOUSE_HOME").filter(|h| !h.is_empty()) {
        return Ok(PathBuf::from(h));
    }
    let home = std::env::var_os("HOME")
        .filter(|h| !h.is_empty())
        .ok_or_else(|| io::Error::other("neither MILLHOUSE_HOME nor HOME is set"))?;
    Ok(PathBuf::from(home).join(".config").join("millhouse"))
}

/// The tickets folder inside the millhouse home when none is given on first run. It lives
/// with the rest of millhouse's data, so a restart (which may clear `/tmp`) keeps it.
pub const DEFAULT_TICKETS_DIR: &str = "tickets";

/// Create the home folder (owner-only) if it does not exist yet.
pub fn ensure_home(home: &Path) -> io::Result<()> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(home)
}

impl Config {
    /// Read `<home>/config.toml` without ever writing it: a missing file is a `NotFound`
    /// error naming it. For commands such as `reset` that must not set millhouse up.
    pub fn load(home: &Path) -> io::Result<Config> {
        if !home.join(CONFIG_FILE).exists() {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!(
                    "no config at {}; run millhouse serve first",
                    home.join(CONFIG_FILE).display()
                ),
            ));
        }
        Self::load_or_init(home, None)
    }

    /// Read `<home>/config.toml`. On first run (no file) the config is written with
    /// `tickets_dir_arg` as the tickets folder, or `<home>/tickets` without one, and
    /// defaults for everything else. When the file
    /// exists, a given `tickets_dir_arg` overrides its folder for this run only.
    pub fn load_or_init(home: &Path, tickets_dir_arg: Option<PathBuf>) -> io::Result<Config> {
        let path = home.join(CONFIG_FILE);
        let arg = tickets_dir_arg.map(std::path::absolute).transpose()?;
        match fs::read_to_string(&path) {
            Ok(text) => {
                let bad = |e: &dyn std::fmt::Display| {
                    io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!("{}: {e}", path.display()),
                    )
                };
                let mut table: toml::Table = toml::from_str(&text).map_err(|e| bad(&e))?;
                for w in drop_token_env_var(&mut table) {
                    eprintln!("millhouse: {}: {w}", path.display());
                }
                let mut c: Config = table.try_into().map_err(|e: toml::de::Error| bad(&e))?;
                if let Some(dir) = arg {
                    c.tickets_dir = dir;
                }
                if c.osh.token_file.as_os_str().is_empty() {
                    c.osh.token_file = home.join(OSH_TOKEN_FILE);
                }
                c.osh.program = Places::real().locate(&c.osh.program);
                Ok(c)
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                let tickets_dir = arg.unwrap_or_else(|| home.join(DEFAULT_TICKETS_DIR));
                let c = Config {
                    tickets_dir,
                    port: default_port(),
                    max_attachment_mb: default_max_attachment_mb(),
                    web_dir: default_web_dir(),
                    attachment_roots: default_attachment_roots(),
                    osh: OshConfig {
                        token_file: home.join(OSH_TOKEN_FILE),
                        ..OshConfig::default()
                    },
                    runner: RunnerConfig::default(),
                    gh: GhConfig::default(),
                    contexts: default_contexts(),
                };
                ensure_home(home)?;
                let text = toml::to_string(&c).map_err(io::Error::other)?;
                let mut f = fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .mode(0o600)
                    .open(&path)?;
                f.write_all(text.as_bytes())?;
                f.sync_all()?;
                // The file keeps the plain name; this run uses where osh is.
                let mut c = c;
                c.osh.program = Places::real().locate(&c.osh.program);
                Ok(c)
            }
            Err(e) => Err(e),
        }
    }

    pub fn max_attachment_bytes(&self) -> u64 {
        self.max_attachment_mb.saturating_mul(1024 * 1024)
    }

    /// The settings for a context, if configured.
    pub fn context(&self, c: Context) -> Option<&ContextConfig> {
        let key = match c {
            Context::Personal => "personal",
            Context::Work => "work",
        };
        self.contexts.get(key)
    }

    /// `attachment_roots` with a leading `~` replaced by the home folder (kept as
    /// written when `HOME` is unset).
    pub fn attachment_roots(&self) -> Vec<PathBuf> {
        self.attachment_roots
            .iter()
            .map(|p| match (p.strip_prefix("~"), home_dir()) {
                (Ok(rest), Some(h)) => h.join(rest),
                _ => p.clone(),
            })
            .collect()
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn valid_token(t: &str) -> bool {
    t.len() == TOKEN_BYTES * 2 && t.bytes().all(|c| c.is_ascii_hexdigit())
}

/// Read an existing token file. It must be a plain file (not a symlink), readable by
/// the owner only, holding exactly 64 hex characters (a trailing newline is allowed).
fn read_token(path: &Path) -> io::Result<String> {
    let f = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)
        .map_err(|e| {
            if e.raw_os_error() == Some(libc::ELOOP) {
                io::Error::other(format!("{} is a symlink; refusing it", path.display()))
            } else {
                e
            }
        })?;
    let m = f.metadata()?;
    if !m.is_file() {
        return Err(io::Error::other(format!(
            "{} is not a plain file",
            path.display()
        )));
    }
    if m.permissions().mode() & 0o077 != 0 {
        return Err(io::Error::other(format!(
            "{} is readable by other users; run `chmod 600` on it",
            path.display()
        )));
    }
    let mut text = String::new();
    f.take(256).read_to_string(&mut text)?;
    let t = text.trim_end_matches(['\n', '\r']);
    if !valid_token(t) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "{} does not hold a 64-character hex token; delete it to make a new one",
                path.display()
            ),
        ));
    }
    Ok(t.to_string())
}

/// The bearer token in `<home>/token`: 32 random bytes as hex, created on first call
/// with mode 0600 set at creation, and reused afterwards.
pub fn load_or_create_token(home: &Path) -> io::Result<String> {
    let path = home.join(TOKEN_FILE);
    match read_token(&path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        other => return other,
    }
    ensure_home(home)?;
    let mut bytes = [0u8; TOKEN_BYTES];
    getrandom::fill(&mut bytes).map_err(|e| io::Error::other(format!("random: {e}")))?;
    let token = hex(&bytes);
    let mut f = match fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)
    {
        Ok(f) => f,
        // Another process created it first: use theirs.
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => return read_token(&path),
        Err(e) => return Err(e),
    };
    if let Err(e) = f.write_all(token.as_bytes()).and_then(|()| f.sync_all()) {
        drop(f);
        let _ = fs::remove_file(&path);
        return Err(e);
    }
    Ok(token)
}

/// The osh bearer token: a plain-text file readable by the owner only. Surrounding
/// whitespace is trimmed; a missing or empty file is an error.
pub fn read_osh_token(path: &Path) -> io::Result<String> {
    let f = fs::File::open(path)?;
    let m = f.metadata()?;
    if !m.is_file() {
        return Err(io::Error::other(format!(
            "{} is not a plain file",
            path.display()
        )));
    }
    if m.permissions().mode() & 0o077 != 0 {
        return Err(io::Error::other(format!(
            "{} is readable by other users; run `chmod 600` on it",
            path.display()
        )));
    }
    let mut text = String::new();
    f.take(4096).read_to_string(&mut text)?;
    let t = text.trim();
    if t.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{} is empty", path.display()),
        ));
    }
    Ok(t.to_string())
}

/// An exclusive lock on `<home>/serve.lock`, held while this value lives (for `serve`, the
/// whole process). The kernel drops it when the process ends, however it ends.
#[derive(Debug)]
pub struct ServeLock {
    _file: fs::File,
}

/// Take the `serve` lock, so that only one instance runs tickets and writes the runner
/// state. Fails at once, never waits, when another process holds it.
pub fn lock_serve(home: &Path) -> io::Result<ServeLock> {
    use std::os::fd::AsRawFd;
    ensure_home(home)?;
    let path = home.join(SERVE_LOCK_FILE);
    let file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(&path)
        .map_err(|e| io::Error::new(e.kind(), format!("{}: {e}", path.display())))?;
    // SAFETY: `file` owns a valid open descriptor for the whole call.
    if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
        let e = io::Error::last_os_error();
        if e.kind() == io::ErrorKind::WouldBlock {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                format!(
                    "another instance is already serving (lock {})",
                    path.display()
                ),
            ));
        }
        return Err(io::Error::new(e.kind(), format!("{}: {e}", path.display())));
    }
    // The holder's pid, for `millhouse stop`. The lock stays on this same open file.
    file.set_len(0)?;
    std::os::unix::fs::FileExt::write_all_at(&file, std::process::id().to_string().as_bytes(), 0)?;
    Ok(ServeLock { _file: file })
}

/// The pid `serve` wrote into `<home>/serve.lock`; none when the file is missing, empty
/// or not a pid. Only meaningful while [`server_running`].
pub fn serve_pid(home: &Path) -> Option<i32> {
    let text = fs::read_to_string(home.join(SERVE_LOCK_FILE)).ok()?;
    text.trim().parse::<i32>().ok().filter(|p| *p > 1)
}

/// Whether a process holds the `serve` lock, found by trying to take it (and letting it
/// go at once). A missing lock file means no server.
pub fn server_running(home: &Path) -> bool {
    use std::os::fd::AsRawFd;
    let Ok(file) = fs::OpenOptions::new()
        .read(true)
        .open(home.join(SERVE_LOCK_FILE))
    else {
        return false;
    };
    // SAFETY: `file` owns a valid open descriptor for the whole call.
    if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
        // Closing the file drops the lock again.
        return false;
    }
    io::Error::last_os_error().kind() == io::ErrorKind::WouldBlock
}

/// Anchor `web_dir` to the current directory (once, at startup) and require that it
/// holds the built board. When it does not and `web_dir` is the default (`web/dist`, so
/// not run from a checkout), the board compiled into the binary is used instead.
pub fn resolve_web_dir(web_dir: &Path) -> io::Result<Board> {
    let abs = std::path::absolute(web_dir)?;
    if abs.join("index.html").is_file() {
        return Ok(Board::Dir(abs));
    }
    if web_dir == default_web_dir()
        && let Some(board) = Board::embedded()
    {
        return Ok(board);
    }
    Err(io::Error::new(
        io::ErrorKind::NotFound,
        format!(
            "{}/index.html not found; build the board with `pnpm --dir web build`",
            abs.display()
        ),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_web_dir_requires_index_html_and_is_absolute() {
        let d = tempfile::tempdir().unwrap();
        let err = resolve_web_dir(d.path()).unwrap_err();
        assert!(err.to_string().contains("pnpm --dir web build"), "{err}");
        fs::write(d.path().join("index.html"), "x").unwrap();
        assert_eq!(
            resolve_web_dir(d.path()).unwrap(),
            Board::Dir(d.path().to_path_buf())
        );
        // A relative path (built as `../..` up to `/`, then down to the tempdir, so
        // no `set_current_dir`) becomes absolute, anchored at the current directory.
        let cwd = std::env::current_dir().unwrap();
        let mut rel = PathBuf::new();
        for _ in cwd.components().skip(1) {
            rel.push("..");
        }
        rel.push(d.path().strip_prefix("/").unwrap());
        assert!(rel.is_relative());
        let Board::Dir(got) = resolve_web_dir(&rel).unwrap() else {
            panic!("expected the folder")
        };
        assert!(got.is_absolute());
        assert_eq!(got, cwd.join(&rel));
    }
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn token_is_stable_across_calls_and_0600() {
        let d = tempfile::tempdir().unwrap();
        let home = d.path().join("home");
        let a = load_or_create_token(&home).unwrap();
        let b = load_or_create_token(&home).unwrap();
        assert_eq!(a, b);
        assert_eq!(a.len(), 64);
        assert!(a.bytes().all(|c| c.is_ascii_hexdigit()));
        let mode = std::fs::metadata(home.join("token"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
        let other = tempfile::tempdir().unwrap();
        assert_ne!(a, load_or_create_token(other.path()).unwrap());
    }

    #[test]
    fn token_file_readable_by_others_is_refused() {
        let d = tempfile::tempdir().unwrap();
        load_or_create_token(d.path()).unwrap();
        let p = d.path().join("token");
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(load_or_create_token(d.path()).is_err());
    }

    #[test]
    fn malformed_token_file_is_refused_not_replaced() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("token");
        std::fs::write(&p, "short").unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert!(load_or_create_token(d.path()).is_err());
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "short");
    }

    #[test]
    fn symlinked_token_file_is_refused() {
        let d = tempfile::tempdir().unwrap();
        let target = d.path().join("elsewhere");
        std::fs::write(&target, "a".repeat(64)).unwrap();
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o600)).unwrap();
        std::os::unix::fs::symlink(&target, d.path().join("token")).unwrap();
        assert!(load_or_create_token(d.path()).is_err());
    }

    #[test]
    fn first_run_without_tickets_dir_uses_the_home_tickets_folder() {
        let d = tempfile::tempdir().unwrap();
        let c = Config::load_or_init(d.path(), None).unwrap();
        assert_eq!(c.tickets_dir, d.path().join(DEFAULT_TICKETS_DIR));
        assert!(d.path().join("config.toml").exists());
        // Written out, so a later run reads the same folder back.
        assert_eq!(Config::load_or_init(d.path(), None).unwrap(), c);
    }

    #[test]
    fn config_round_trips() {
        let d = tempfile::tempdir().unwrap();
        let home = d.path().join("home");
        let tickets = d.path().join("tickets");
        let c = Config::load_or_init(&home, Some(tickets.clone())).unwrap();
        assert_eq!(c.tickets_dir, tickets);
        assert_eq!(c.port, 7878);
        assert_eq!(c.max_attachment_mb, 25);
        assert_eq!(c.web_dir, PathBuf::from("web/dist"));
        assert!(home.join("config.toml").exists());
        // Second run needs no argument and reads the same values back.
        assert_eq!(Config::load_or_init(&home, None).unwrap(), c);
        // Hand-edited values and omitted defaults are honoured.
        std::fs::write(
            home.join("config.toml"),
            format!(
                "tickets_dir = {:?}\nport = 9000\n",
                tickets.to_str().unwrap()
            ),
        )
        .unwrap();
        let c2 = Config::load_or_init(&home, None).unwrap();
        assert_eq!(c2.port, 9000);
        assert_eq!(c2.max_attachment_mb, 25);
        assert_eq!(c2.max_attachment_bytes(), 25 * 1024 * 1024);
    }

    #[test]
    fn attachment_roots_default_empty_and_tilde() {
        let d = tempfile::tempdir().unwrap();
        let home = d.path().join("home");
        let c = Config::load_or_init(&home, Some(d.path().join("t"))).unwrap();
        assert!(c.attachment_roots.contains(&std::env::temp_dir()));
        let text = std::fs::read_to_string(home.join("config.toml")).unwrap();
        assert!(text.contains("attachment_roots"), "{text}");
        std::fs::write(
            home.join("config.toml"),
            "tickets_dir = \"/t\"\nattachment_roots = []\n",
        )
        .unwrap();
        let c = Config::load_or_init(&home, None).unwrap();
        assert!(c.attachment_roots.is_empty());
        assert!(c.attachment_roots().is_empty());
        std::fs::write(
            home.join("config.toml"),
            "tickets_dir = \"/t\"\nattachment_roots = [\"~/inbox\", \"/abs\"]\n",
        )
        .unwrap();
        let c = Config::load_or_init(&home, None).unwrap();
        let h = PathBuf::from(std::env::var_os("HOME").unwrap());
        assert_eq!(
            c.attachment_roots(),
            vec![h.join("inbox"), PathBuf::from("/abs")]
        );
    }

    #[test]
    fn relative_tickets_dir_is_stored_absolute() {
        let d = tempfile::tempdir().unwrap();
        let c = Config::load_or_init(d.path(), Some(PathBuf::from("rel/tickets"))).unwrap();
        assert!(c.tickets_dir.is_absolute());
        assert!(c.tickets_dir.ends_with("rel/tickets"));
    }

    fn ctx(template: &str) -> ContextConfig {
        toml::from_str(&format!("repo_url_template = {template:?}")).unwrap()
    }

    #[test]
    fn osh_agent_sync_defaults() {
        let o = OshConfig::default();
        assert!(o.agent_sync);
        assert_eq!(o.agent_sync_secs, 1200);
    }

    #[test]
    fn old_config_without_new_sections_loads_with_defaults() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("config.toml"), "tickets_dir = \"/t\"\n").unwrap();
        let c = Config::load_or_init(d.path(), None).unwrap();
        assert_eq!(c.runner.max_concurrent, 0);
        assert_eq!(c.runner.limit(), usize::MAX, "0 is no limit");
        assert_eq!(c.runner.poll_secs, 30);
        assert_eq!(c.runner.keep_transcripts_days, 30);
        assert_eq!(c.osh.url, "http://127.0.0.1:17800/mcp");
        // `osh`, or where it was found when it is not on PATH
        assert_eq!(c.osh.program.file_name(), Some(std::ffi::OsStr::new("osh")));
        assert_eq!(c.osh.token_file, d.path().join("osh-token"));
        // A file written before contexts existed gets the same `personal` as a new file;
        // `work` must still be configured on purpose.
        assert_eq!(
            c.context(Context::Personal),
            Some(&ContextConfig::personal_default())
        );
        assert!(c.context(Context::Work).is_none());
        assert_eq!(c.contexts.len(), 1);
    }

    #[test]
    fn context_lookup_by_ticket_context() {
        let d = tempfile::tempdir().unwrap();
        let c = Config::load_or_init(d.path(), Some(d.path().join("t"))).unwrap();
        assert!(c.context(Context::Personal).is_some());
        assert!(c.context(Context::Work).is_none());
        std::fs::write(
            d.path().join("config.toml"),
            "tickets_dir = \"/t\"\n[contexts.work]\nrepo_url_template = \"x/{project}\"\nimage = \"w:1\"\nstage_max_secs = 60\n",
        )
        .unwrap();
        let c = Config::load_or_init(d.path(), None).unwrap();
        let w = c.context(Context::Work).unwrap();
        assert_eq!(w.image, "w:1");
        assert_eq!(w.stage_max_secs, Some(60));
        assert!(c.context(Context::Personal).is_none());
    }

    #[test]
    fn repo_url_replaces_project() {
        assert_eq!(
            ctx("https://h/{project}.git").repo_url("foo"),
            "https://h/foo.git"
        );
    }

    #[test]
    fn old_token_env_var_is_ignored_with_a_warning() {
        let text = "tickets_dir = \"/t\"\n[contexts.work]\nrepo_url_template = \"x/{project}\"\ntoken_env_var = \"X\"\n";
        let mut table: toml::Table = toml::from_str(text).unwrap();
        let w = drop_token_env_var(&mut table);
        assert_eq!(w.len(), 1, "{w:?}");
        assert!(
            w[0].contains("[contexts.work] token_env_var is ignored"),
            "{w:?}"
        );
        let c: Config = table.try_into().unwrap();
        assert_eq!(c.contexts["work"].repo_url_template, "x/{project}");
        assert!(drop_token_env_var(&mut toml::Table::new()).is_empty());
    }

    #[test]
    fn new_config_contains_personal_context() {
        let d = tempfile::tempdir().unwrap();
        let c = Config::load_or_init(d.path(), Some(d.path().join("t"))).unwrap();
        let p = c.context(Context::Personal).unwrap();
        assert_eq!(
            p.repo_url_template,
            "https://github.com/Guilospanck/{project}.git"
        );
        assert_eq!(p.image, "claude-code:latest");
        assert_eq!(p.providers, vec!["claude-code".to_string()]);
        assert!(p.toolchains.is_empty());
        assert_eq!(p.stage_max_secs, None);
        let text = std::fs::read_to_string(d.path().join("config.toml")).unwrap();
        assert!(text.contains("[contexts.personal]"), "{text}");
        assert_eq!(Config::load_or_init(d.path(), None).unwrap(), c);
    }

    #[test]
    fn serve_lock_is_exclusive_until_dropped() {
        let d = tempfile::tempdir().unwrap();
        let home = d.path().join("home");
        let first = lock_serve(&home).unwrap();
        let path = home.join("serve.lock");
        assert!(path.is_file());
        let err = lock_serve(&home).expect_err("second lock must fail");
        assert_eq!(
            err.to_string(),
            format!(
                "another instance is already serving (lock {})",
                path.display()
            )
        );
        drop(first);
        // A program another test spawns at this moment holds a copy of the lock's file
        // descriptor until its `exec`; the lock is free again right after.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        let again = loop {
            match lock_serve(&home) {
                Ok(l) => break l,
                Err(_) if std::time::Instant::now() < deadline => {
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                Err(e) => panic!("the lock stays taken after the first is dropped: {e}"),
            }
        };
        drop(again);
    }

    #[test]
    fn serve_lock_holds_the_pid() {
        let d = tempfile::tempdir().unwrap();
        let home = d.path().join("home");
        assert_eq!(serve_pid(&home), None);
        assert!(!server_running(&home));
        let lock = lock_serve(&home).unwrap();
        assert_eq!(serve_pid(&home), Some(std::process::id() as i32));
        assert!(server_running(&home));
        drop(lock);
        // A program another test spawns at this moment holds a copy of the lock's file
        // descriptor until its `exec`; the lock is free again right after.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while server_running(&home) && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(!server_running(&home));
    }

    #[test]
    fn osh_token_must_be_owner_only() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("osh-token");
        assert_eq!(
            read_osh_token(&p).unwrap_err().kind(),
            io::ErrorKind::NotFound
        );
        std::fs::write(&p, "abc\n").unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(read_osh_token(&p).is_err());
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(read_osh_token(&p).unwrap(), "abc");
    }

    #[test]
    fn osh_token_is_trimmed_and_empty_is_error() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("osh-token");
        std::fs::write(&p, "  tok \r\n").unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(read_osh_token(&p).unwrap(), "tok");
        std::fs::write(&p, " \n").unwrap();
        assert!(read_osh_token(&p).is_err());
    }
}
