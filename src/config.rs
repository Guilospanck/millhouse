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
    /// (`~/.local/bin`, Homebrew's `bin`): `load_or_init` gives that file's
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

/// The contexts a computer can have: the names a project's `context` takes.
pub const CONTEXT_NAMES: [&str; 2] = ["personal", "work"];

/// The `repo_url_template` a new context starts from, given the GitHub owner when known.
pub fn default_template(owner: Option<&str>) -> String {
    format!(
        "https://github.com/{}/{{project}}.git",
        owner.unwrap_or("<owner>")
    )
}

/// The error for a project in a context this computer's config does not have. It says
/// which field the context needs and where to give it.
pub fn missing_context_text(key: &str, configured: &[String], home: Option<&Path>) -> String {
    let path = config_path_text(home);
    let mut text = format!(
        "this computer's config has no [contexts.{key}]; it needs repo_url_template (for example \"{}\"): add it with `millhouse context add {key} --repo-url-template <url>`, in the new project form, or in {path} (see README \"Contexts\")",
        default_template(None)
    );
    if !configured.is_empty() {
        text.push_str(" or pick ");
        text.push_str(&configured.join(" or "));
    }
    text
}

fn config_path_text(home: Option<&Path>) -> String {
    home.map(Path::to_path_buf)
        .or_else(|| default_home().ok())
        .map(|h| h.join(CONFIG_FILE).display().to_string())
        .unwrap_or_else(|| CONFIG_FILE.to_string())
}

/// What `[contexts.<name>]` takes when millhouse writes it: only the clone URL is asked for;
/// the image and providers are the defaults `personal` has.
pub fn check_new_context(name: &str, template: &str) -> Result<String, String> {
    if !CONTEXT_NAMES.contains(&name) {
        return Err(format!("the context is personal or work, not {name:?}"));
    }
    check_template(template.trim())
}

/// A `repo_url_template` as it is stored: a clone URL with `{project}` once.
fn check_template(t: &str) -> Result<String, String> {
    if t.is_empty() {
        return Err("repo_url_template is empty".into());
    }
    if t.chars().any(char::is_control) {
        return Err("repo_url_template has a control character".into());
    }
    if t.contains("<owner>") {
        return Err("repo_url_template still has <owner>: put the GitHub owner there".into());
    }
    if t.matches("{project}").count() != 1 {
        return Err("repo_url_template needs {project} once, where the project name goes".into());
    }
    if !(t.starts_with("https://")
        || t.starts_with("http://")
        || t.starts_with("ssh://")
        || t.starts_with("git@"))
    {
        return Err(
            "repo_url_template is a clone URL: https://..., ssh://... or git@host:...".into(),
        );
    }
    Ok(t.to_string())
}

/// Adds `[contexts.<name>]` to `<home>/config.toml`: the new table is appended to the file as
/// it is (other tables, comments and order stay), checked by parsing the whole result, and
/// written through a temp file and a rename. Refuses a name the file has and a bad value.
pub fn add_context(home: &Path, name: &str, template: &str) -> Result<ContextConfig, String> {
    let template = check_new_context(name, template)?;
    let path = home.join(CONFIG_FILE);
    let old = fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let before: Config = toml::from_str(&old).map_err(|e| format!("{}: {e}", path.display()))?;
    if toml::from_str::<toml::Table>(&old).ok().and_then(|t| {
        t.get("contexts")
            .and_then(|c| c.as_table())
            .map(|c| c.contains_key(name))
    }) == Some(true)
    {
        return Err(format!("{} already has [contexts.{name}]", path.display()));
    }
    let ctx = ContextConfig {
        repo_url_template: template,
        ..ContextConfig::personal_default()
    };
    let q = |s: &str| toml::Value::String(s.to_string()).to_string();
    let table = |name: &str, c: &ContextConfig| {
        format!(
            "\n[contexts.{name}]\nrepo_url_template = {}\nimage = {}\nproviders = [{}]\n",
            q(&c.repo_url_template),
            q(&c.image),
            c.providers
                .iter()
                .map(|p| q(p))
                .collect::<Vec<_>>()
                .join(", ")
        )
    };
    let mut text = old.clone();
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    // A file with no `contexts` table has `personal` implied; once it has one, only what it
    // lists exists, so the implied one is written out.
    let has_table = toml::from_str::<toml::Table>(&old).is_ok_and(|t| t.contains_key("contexts"));
    if !has_table && name != "personal" {
        text.push_str(&table("personal", &ContextConfig::personal_default()));
    }
    text.push_str(&table(name, &ctx));
    let mut parsed: toml::Table = toml::from_str(&text)
        .map_err(|e| format!("{}: the new table does not fit: {e}", path.display()))?;
    drop_token_env_var(&mut parsed);
    let after: Config = parsed.try_into().map_err(|e: toml::de::Error| {
        format!("{}: the new table does not fit: {e}", path.display())
    })?;
    // Every context the file had (the implicit `personal` included) is still there as it was.
    if after.contexts.get(name) != Some(&ctx)
        || before
            .contexts
            .iter()
            .any(|(k, v)| after.contexts.get(k) != Some(v))
    {
        return Err(format!(
            "{}: the new table does not read back as given",
            path.display()
        ));
    }
    write_file_atomic(&path, &text).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(ctx)
}

/// Most bytes the text of one context table may have.
pub const MAX_CONTEXT_TEXT_BYTES: usize = 16 * 1024;

/// Why a read, edit or removal of one context was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ContextEditError {
    /// This computer has no such context.
    NotFound(String),
    /// The text or the request is wrong (nothing was written).
    Invalid(String),
    /// Reading or writing the file failed.
    Io(String),
}

impl std::fmt::Display for ContextEditError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotFound(m) | Self::Invalid(m) | Self::Io(m) => f.write_str(m),
        }
    }
}

/// `[contexts.<name>]` as millhouse shows a context: every value that is set.
pub fn render_context(name: &str, c: &ContextConfig) -> String {
    let q = |s: &str| toml::Value::String(s.to_string()).to_string();
    let list = |v: &[String]| v.iter().map(|p| q(p)).collect::<Vec<_>>().join(", ");
    let mut t = format!(
        "[contexts.{name}]\nrepo_url_template = {}\nimage = {}\nproviders = [{}]\n",
        q(&c.repo_url_template),
        q(&c.image),
        list(&c.providers)
    );
    if !c.toolchains.is_empty() {
        t.push_str(&format!("toolchains = [{}]\n", list(&c.toolchains)));
    }
    if let Some(s) = c.stage_max_secs {
        t.push_str(&format!("stage_max_secs = {s}\n"));
    }
    t
}

/// The keys of a table header line (`[contexts."work"]` is `contexts`, `work`), whether it
/// is a `[[array]]` header or not; `None` when the line is no header.
fn header_keys(line: &str) -> Option<Vec<String>> {
    let t = line.trim_start();
    if t.starts_with("[[") {
        return Some(vec![]);
    }
    let mut it = t.strip_prefix('[')?.chars().peekable();
    let mut keys = Vec::new();
    loop {
        while it.next_if(|c| *c == ' ' || *c == '\t').is_some() {}
        let mut key = String::new();
        match it.peek().copied()? {
            q @ ('"' | '\'') => {
                it.next();
                loop {
                    match it.next()? {
                        '\\' if q == '"' => key.push(it.next()?),
                        c if c == q => break,
                        c => key.push(c),
                    }
                }
            }
            _ => {
                while let Some(c) =
                    it.next_if(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
                {
                    key.push(c);
                }
                if key.is_empty() {
                    return None;
                }
            }
        }
        keys.push(key);
        while it.next_if(|c| *c == ' ' || *c == '\t').is_some() {}
        match it.next()? {
            '.' => continue,
            ']' => break,
            _ => return None,
        }
    }
    let rest: String = it.collect();
    let rest = rest.trim();
    (rest.is_empty() || rest.starts_with('#')).then_some(keys)
}

/// The lines (`start..end`) of the `[contexts.<name>]` table: its header to the line before
/// the next header, without the blank and comment lines that end the stretch (those belong
/// to whatever follows).
fn context_span(lines: &[&str], name: &str) -> Option<(usize, usize)> {
    let is_mine = |l: &str| header_keys(l).is_some_and(|k| k == ["contexts", name]);
    let start = lines.iter().position(|l| is_mine(l))?;
    let mut end = lines[start + 1..]
        .iter()
        .position(|l| header_keys(l).is_some())
        .map_or(lines.len(), |i| start + 1 + i);
    while end > start + 1 && {
        let t = lines[end - 1].trim();
        t.is_empty() || t.starts_with('#')
    } {
        end -= 1;
    }
    Some((start, end))
}

fn read_config_text(home: &Path) -> Result<(PathBuf, String), ContextEditError> {
    let path = home.join(CONFIG_FILE);
    let text = fs::read_to_string(&path)
        .map_err(|e| ContextEditError::Io(format!("{}: {e}", path.display())))?;
    Ok((path, text))
}

/// The text of `[contexts.<name>]` in `<home>/config.toml`, exactly as the file has it, and
/// whether an edit can replace it. A context the file does not write as its own table (the
/// implied `personal` of a file with no `contexts`, or one written inline) is shown
/// rendered; only the implied `personal` can be edited (the table is then appended).
pub fn context_text(home: &Path, name: &str) -> Result<(String, bool), ContextEditError> {
    let (path, old) = read_config_text(home)?;
    let cfg: Config = toml::from_str(&old)
        .map_err(|e| ContextEditError::Io(format!("{}: {e}", path.display())))?;
    let Some(c) = cfg.contexts.get(name) else {
        return Err(ContextEditError::NotFound(format!(
            "this computer's config has no [contexts.{name}]"
        )));
    };
    let lines: Vec<&str> = old.split_inclusive('\n').collect();
    if let Some((s, e)) = context_span(&lines, name) {
        return Ok((lines[s..e].concat().trim_end().to_string() + "\n", true));
    }
    let implied = name == "personal"
        && toml::from_str::<toml::Table>(&old).is_ok_and(|t| !t.contains_key("contexts"));
    Ok((render_context(name, c), implied))
}

/// Checks the text of one context table: it is `[contexts.<name>]` alone (not renamed, no
/// other table) and every value is one the runner can use. The same rules as adding.
pub fn check_context_text(name: &str, text: &str) -> Result<ContextConfig, String> {
    let want = format!("[contexts.{name}]");
    if text.len() > MAX_CONTEXT_TEXT_BYTES {
        return Err(format!("the text is over {MAX_CONTEXT_TEXT_BYTES} bytes"));
    }
    let mut t: toml::Table = toml::from_str(text).map_err(|e| e.to_string())?;
    let Some(toml::Value::Table(mut ctxs)) = t.remove("contexts") else {
        return Err(format!("the text needs its {want} header"));
    };
    if let Some(k) = t.keys().next() {
        return Err(format!(
            "only {want} belongs in this text: {k:?} is outside it (edit config.toml by hand for other settings)"
        ));
    }
    if let Some(k) = ctxs.keys().find(|k| *k != name) {
        return Err(format!(
            "the table is {want}: it cannot be renamed or joined by [contexts.{k}]"
        ));
    }
    let Some(toml::Value::Table(mut table)) = ctxs.remove(name) else {
        return Err(format!("the text needs its {want} header"));
    };
    // the retired key is ignored when the file is read, so it is not an error here
    table.remove("token_env_var");
    let c: ContextConfig = toml::Value::Table(table)
        .try_into()
        .map_err(|e: toml::de::Error| e.to_string())?;
    check_template(&c.repo_url_template)?;
    let word = |what: &str, v: &str| -> Result<(), String> {
        if v.trim().is_empty() || v != v.trim() || v.chars().any(char::is_control) {
            return Err(format!(
                "{what} {v:?} is empty, has spaces around it or a control character"
            ));
        }
        Ok(())
    };
    word("image", &c.image)?;
    if c.providers.is_empty() || c.providers.len() > 32 {
        return Err("providers lists 1 to 32 providers".into());
    }
    for p in &c.providers {
        word("provider", p)?;
    }
    if c.toolchains.len() > 64 {
        return Err("toolchains lists at most 64 groups".into());
    }
    for g in &c.toolchains {
        word("toolchains entry", g)?;
    }
    if c.stage_max_secs == Some(0) {
        return Err("stage_max_secs must be at least 1 second".into());
    }
    Ok(c)
}

/// `old` and `new` are the same file except for `[contexts.<name>]`, which is `want` in
/// `new` (absent when `None`).
fn same_but_context(
    old: &str,
    new: &str,
    name: &str,
    want: Option<&ContextConfig>,
) -> Result<(), String> {
    let strip = |text: &str| -> Result<(toml::Table, Option<toml::Value>), String> {
        let mut t: toml::Table = toml::from_str(text).map_err(|e| e.to_string())?;
        drop_token_env_var(&mut t);
        let mine = match t.get_mut("contexts") {
            Some(toml::Value::Table(c)) => c.remove(name),
            _ => None,
        };
        // a file that only gains or loses its one table has no `contexts` left to compare
        if matches!(t.get("contexts"), Some(toml::Value::Table(c)) if c.is_empty()) {
            t.remove("contexts");
        }
        Ok((t, mine))
    };
    let (a, _) = strip(old)?;
    let (b, mine) = strip(new)?;
    let got = mine.and_then(|v| v.try_into::<ContextConfig>().ok());
    if a != b || got.as_ref() != want {
        return Err("the file would not read back as only that table changed".into());
    }
    Ok(())
}

/// Replaces `[contexts.<name>]` in `<home>/config.toml` with `text`: only that table's lines
/// change (every other line and comment stays), the whole result is read back to prove it,
/// and the file is written through a temp file and a rename.
pub fn edit_context(
    home: &Path,
    name: &str,
    text: &str,
) -> Result<ContextConfig, ContextEditError> {
    let new = check_context_text(name, text).map_err(ContextEditError::Invalid)?;
    let (path, old) = read_config_text(home)?;
    let (_, editable) = context_text(home, name)?;
    if !editable {
        return Err(ContextEditError::Invalid(format!(
            "[contexts.{name}] is not written as its own table in {}: edit it there by hand",
            path.display()
        )));
    }
    let lines: Vec<&str> = old.split_inclusive('\n').collect();
    let table = text.trim_end().to_string() + "\n";
    let mut out = String::new();
    match context_span(&lines, name) {
        Some((s, e)) => {
            out.push_str(&lines[..s].concat());
            out.push_str(&table);
            out.push_str(&lines[e..].concat());
        }
        None => {
            out.push_str(&old);
            if !out.is_empty() && !out.ends_with('\n') {
                out.push('\n');
            }
            out.push('\n');
            out.push_str(&table);
        }
    }
    same_but_context(&old, &out, name, Some(&new))
        .map_err(|e| ContextEditError::Invalid(format!("{}: {e}", path.display())))?;
    write_file_atomic(&path, &out)
        .map_err(|e| ContextEditError::Io(format!("{}: {e}", path.display())))?;
    Ok(new)
}

/// The context-table keys a field edit may set.
pub const CONTEXT_FIELDS: [&str; 5] = [
    "repo_url_template",
    "image",
    "providers",
    "toolchains",
    "stage_max_secs",
];

/// `text` (one `[contexts.<name>]` table) with `key` set to `value`, or removed when `value`
/// is `None`. Only the key's own lines change: every other line and comment stays. A key the
/// table lacks is added at its end.
pub fn set_table_key(text: &str, key: &str, value: Option<&toml::Value>) -> Result<String, String> {
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let at = lines.iter().skip(1).position(|l| {
        l.trim_start()
            .strip_prefix(key)
            .is_some_and(|r| r.trim_start().starts_with('='))
    });
    let new_line = value.map(|v| format!("{key} = {v}\n"));
    let mut out = String::new();
    match at.map(|i| i + 1) {
        Some(s) => {
            // a value may run over several lines (an array): take lines until they read
            let mut e = s + 1;
            while e < lines.len() && toml::from_str::<toml::Table>(&lines[s..e].concat()).is_err() {
                e += 1;
            }
            if toml::from_str::<toml::Table>(&lines[s..e].concat()).is_err() {
                return Err(format!(
                    "{key} is written in a way that cannot be edited here: edit the table as text"
                ));
            }
            out.push_str(&lines[..s].concat());
            if let Some(l) = &new_line {
                out.push_str(l);
            }
            out.push_str(&lines[e..].concat());
        }
        None => {
            out.push_str(text.trim_end());
            out.push('\n');
            if let Some(l) = &new_line {
                out.push_str(l);
            }
        }
    }
    Ok(out)
}

/// Sets one field of `[contexts.<name>]` in `<home>/config.toml` (`None` removes it): the
/// table's text with that one key changed goes through [`edit_context`], so the checks, the
/// one-table write and the read-back are the same.
pub fn edit_context_field(
    home: &Path,
    name: &str,
    field: &str,
    value: Option<&toml::Value>,
) -> Result<ContextConfig, ContextEditError> {
    if !CONTEXT_FIELDS.contains(&field) {
        return Err(ContextEditError::Invalid(format!(
            "{field:?} is not a context setting"
        )));
    }
    let (text, editable) = context_text(home, name)?;
    if !editable {
        return Err(ContextEditError::Invalid(format!(
            "[contexts.{name}] is not written as its own table in config.toml: edit it there by hand"
        )));
    }
    let new = set_table_key(&text, field, value).map_err(ContextEditError::Invalid)?;
    edit_context(home, name, &new)
}

/// Removes `[contexts.<name>]` from `<home>/config.toml` (the rest of the file stays). The
/// last context stays: a file with no contexts brings `personal` back.
pub fn remove_context_table(home: &Path, name: &str) -> Result<(), ContextEditError> {
    let (path, old) = read_config_text(home)?;
    let (_, editable) = context_text(home, name)?;
    let cfg: Config = toml::from_str(&old)
        .map_err(|e| ContextEditError::Io(format!("{}: {e}", path.display())))?;
    let lines: Vec<&str> = old.split_inclusive('\n').collect();
    let span = context_span(&lines, name).filter(|_| editable);
    let Some((mut s, e)) = span else {
        return Err(ContextEditError::Invalid(format!(
            "[contexts.{name}] is not written as its own table in {}: remove it there by hand",
            path.display()
        )));
    };
    if cfg.contexts.len() < 2 {
        return Err(ContextEditError::Invalid(
            "this is the only context: add another before removing it".into(),
        ));
    }
    // one blank line between the neighbours stays, not two
    if s > 0 && lines[s - 1].trim().is_empty() && lines.get(e).is_none_or(|l| l.trim().is_empty()) {
        s -= 1;
    }
    let out = format!("{}{}", lines[..s].concat(), lines[e..].concat());
    same_but_context(&old, &out, name, None)
        .map_err(|e| ContextEditError::Invalid(format!("{}: {e}", path.display())))?;
    write_file_atomic(&path, &out)
        .map_err(|e| ContextEditError::Io(format!("{}: {e}", path.display())))?;
    Ok(())
}

/// Writes `text` to `path` through a temp file in the same folder and a rename, keeping the
/// file's mode (owner-only for a new one).
fn write_file_atomic(path: &Path, text: &str) -> io::Result<()> {
    let mode = fs::metadata(path)
        .map(|m| m.permissions().mode() & 0o777)
        .unwrap_or(0o600);
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(format!(".tmp-{}", std::process::id()));
    let tmp = PathBuf::from(tmp);
    let _ = fs::remove_file(&tmp);
    let result = (|| {
        let mut f = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(mode)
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

/// The contexts of the running server, shared by what reads them (the projects and the
/// runner) so a context added while it runs is seen at once.
#[derive(Debug, Clone, Default)]
pub struct LiveContexts(std::sync::Arc<std::sync::RwLock<BTreeMap<String, ContextConfig>>>);

impl LiveContexts {
    pub fn new(contexts: BTreeMap<String, ContextConfig>) -> LiveContexts {
        LiveContexts(std::sync::Arc::new(std::sync::RwLock::new(contexts)))
    }
    pub fn snapshot(&self) -> BTreeMap<String, ContextConfig> {
        self.0.read().unwrap_or_else(|e| e.into_inner()).clone()
    }
    pub fn get(&self, key: &str) -> Option<ContextConfig> {
        self.0
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(key)
            .cloned()
    }
    pub fn names(&self) -> Vec<String> {
        self.0
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .keys()
            .cloned()
            .collect()
    }
    pub fn remove(&self, name: &str) {
        self.0
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .remove(name);
    }
    pub fn insert(&self, name: &str, c: ContextConfig) {
        self.0
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .insert(name.to_string(), c);
    }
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
    fn add_context_appends_the_table_and_keeps_the_rest_of_the_file() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("config.toml");
        let old = "# my notes\ntickets_dir = \"/t\"  # here\nport = 9000\n\n[contexts.personal]\nrepo_url_template = \"x/{project}\"\n";
        std::fs::write(&path, old).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        let c = add_context(d.path(), "work", "https://github.com/acme/{project}.git").unwrap();
        assert_eq!(c.image, "claude-code:latest");
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.starts_with(old), "{text}");
        let cfg = Config::load(d.path()).unwrap();
        assert_eq!(cfg.port, 9000);
        assert_eq!(
            cfg.contexts["work"].repo_url_template,
            "https://github.com/acme/{project}.git"
        );
        assert_eq!(cfg.contexts["personal"].repo_url_template, "x/{project}");
        assert_eq!(cfg.contexts["work"], c);
        // the file keeps its mode
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        // no temp file is left
        assert_eq!(std::fs::read_dir(d.path()).unwrap().count(), 1);
    }

    #[test]
    fn add_context_refuses_a_context_the_file_has_and_bad_values() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("config.toml");
        let old = "tickets_dir = \"/t\"\n[contexts.work]\nrepo_url_template = \"x/{project}\"\n";
        std::fs::write(&path, old).unwrap();
        let e = add_context(d.path(), "work", "https://github.com/a/{project}.git").unwrap_err();
        assert!(e.contains("already has [contexts.work]"), "{e}");
        for (name, t, want) in [
            (
                "home",
                "https://github.com/a/{project}.git",
                "personal or work",
            ),
            ("personal", "", "empty"),
            ("personal", "https://github.com/a/repo.git", "{project}"),
            (
                "personal",
                "https://github.com/a/{project}/{project}",
                "{project}",
            ),
            (
                "personal",
                "https://github.com/<owner>/{project}.git",
                "<owner>",
            ),
            ("personal", "ftp://x/{project}", "clone URL"),
            ("personal", "https://x/{project}\n[osh]", "control"),
        ] {
            let e = add_context(d.path(), name, t).unwrap_err();
            assert!(e.contains(want), "{name} {t}: {e}");
        }
        assert_eq!(std::fs::read_to_string(&path).unwrap(), old);
    }

    #[test]
    fn add_context_writes_a_value_with_quotes_so_it_reads_back_or_is_refused() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("config.toml"), "tickets_dir = \"/t\"\n").unwrap();
        let t = "https://x/a\"b/{project}";
        let c = add_context(d.path(), "work", t).unwrap();
        assert_eq!(Config::load(d.path()).unwrap().contexts["work"], c);
        assert_eq!(c.repo_url_template, t);
    }

    const EDIT_CFG: &str = "# my notes\ntickets_dir = \"/t\"  # here\nport = 9000\n\n# the home one\n[contexts.personal]\nrepo_url_template = \"https://github.com/me/{project}.git\"  # mine\n# a note\n\n# the job\n[contexts.work]\nrepo_url_template = \"https://github.com/acme/{project}.git\"\nproviders = [\"claude-code\"]\n# keep me\nimage = \"claude-code:latest\"\n\n[osh]\n# osh note\n";

    fn edit_home(text: &str) -> tempfile::TempDir {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("config.toml"), text).unwrap();
        std::fs::set_permissions(
            d.path().join("config.toml"),
            std::fs::Permissions::from_mode(0o600),
        )
        .unwrap();
        d
    }

    #[test]
    fn context_text_is_the_table_as_the_file_has_it() {
        let d = edit_home(EDIT_CFG);
        let (t, ok) = context_text(d.path(), "work").unwrap();
        assert!(ok);
        assert_eq!(
            t,
            "[contexts.work]\nrepo_url_template = \"https://github.com/acme/{project}.git\"\nproviders = [\"claude-code\"]\n# keep me\nimage = \"claude-code:latest\"\n"
        );
        // the comment under personal belongs to what follows, not to the table
        let (t, _) = context_text(d.path(), "personal").unwrap();
        assert_eq!(
            t,
            "[contexts.personal]\nrepo_url_template = \"https://github.com/me/{project}.git\"  # mine\n"
        );
        assert!(matches!(
            context_text(d.path(), "nope"),
            Err(ContextEditError::NotFound(_))
        ));
    }

    #[test]
    fn edit_context_field_changes_one_key_and_keeps_the_rest() {
        let d = edit_home(EDIT_CFG);
        let v = |s: &str| toml::Value::String(s.into());
        // an existing key between a comment and the next key
        edit_context_field(d.path(), "work", "image", Some(&v("my:img"))).unwrap();
        let text = std::fs::read_to_string(d.path().join("config.toml")).unwrap();
        assert!(
            text.contains(
                "# keep me
image = \"my:img\"\n"
            ),
            "{text}"
        );
        assert!(
            text.contains("# mine\n") || text.contains("  # mine"),
            "{text}"
        );
        assert!(text.ends_with("\n[osh]\n# osh note\n"), "{text}");
        // a missing key is added at the table's end; a list is written inline
        let list = toml::Value::Array(vec![v("go"), v("rust")]);
        let c = edit_context_field(d.path(), "work", "toolchains", Some(&list)).unwrap();
        assert_eq!(c.toolchains, ["go", "rust"]);
        let c = edit_context_field(
            d.path(),
            "work",
            "stage_max_secs",
            Some(&toml::Value::Integer(90)),
        )
        .unwrap();
        assert_eq!(c.stage_max_secs, Some(90));
        // none removes the key
        let c = edit_context_field(d.path(), "work", "stage_max_secs", None).unwrap();
        assert_eq!(c.stage_max_secs, None);
        assert!(
            !std::fs::read_to_string(d.path().join("config.toml"))
                .unwrap()
                .contains("stage_max_secs")
        );
        // refused values and fields write nothing
        let before = std::fs::read_to_string(d.path().join("config.toml")).unwrap();
        for (f, val) in [
            ("repo_url_template", Some(v("nope"))),
            ("providers", Some(toml::Value::Array(vec![]))),
            ("stage_max_secs", Some(toml::Value::Integer(0))),
            ("name", Some(v("x"))),
        ] {
            assert!(
                edit_context_field(d.path(), "work", f, val.as_ref()).is_err(),
                "{f}"
            );
        }
        assert_eq!(
            std::fs::read_to_string(d.path().join("config.toml")).unwrap(),
            before
        );
    }

    #[test]
    fn set_table_key_takes_a_multi_line_value_whole() {
        let t = "[contexts.work]\nrepo_url_template = \"u/{project}\"\nproviders = [\n  \"a\",\n  \"b\",\n]\nimage = \"i\"\n";
        let out =
            set_table_key(t, "providers", Some(&toml::Value::Array(vec!["c".into()]))).unwrap();
        assert_eq!(
            out,
            "[contexts.work]\nrepo_url_template = \"u/{project}\"\nproviders = [\"c\"]\nimage = \"i\"\n"
        );
    }

    #[test]
    fn edit_context_replaces_only_that_table() {
        let d = edit_home(EDIT_CFG);
        let new = "[contexts.work]\n# now ssh\nrepo_url_template = \"git@github.com:acme/{project}.git\"\nimage = \"my:img\"\nproviders = [\"claude-code\", \"x\"]\ntoolchains = [\"go\"]\nstage_max_secs = 900\n";
        let c = edit_context(d.path(), "work", new).unwrap();
        assert_eq!(c.stage_max_secs, Some(900));
        assert_eq!(c.toolchains, ["go"]);
        let text = std::fs::read_to_string(d.path().join("config.toml")).unwrap();
        let head = EDIT_CFG.split("[contexts.work]").next().unwrap();
        assert!(text.starts_with(head), "{text}");
        assert!(text.ends_with("\n[osh]\n# osh note\n"), "{text}");
        assert!(text.contains(new), "{text}");
        assert!(!text.contains("keep me"));
        let cfg = Config::load(d.path()).unwrap();
        assert_eq!(cfg.contexts["work"], c);
        assert_eq!(cfg.port, 9000);
        assert_eq!(
            cfg.contexts["personal"].repo_url_template,
            "https://github.com/me/{project}.git"
        );
        let mode = std::fs::metadata(d.path().join("config.toml"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);
        assert_eq!(std::fs::read_dir(d.path()).unwrap().count(), 1);
    }

    #[test]
    fn edit_context_refuses_renames_other_tables_and_bad_values() {
        let d = edit_home(EDIT_CFG);
        let ok = "https://github.com/a/{project}.git";
        let head = "[contexts.work]\n";
        for (text, want) in [
            (
                format!("[contexts.home]\nrepo_url_template = \"{ok}\"\n"),
                "cannot be renamed",
            ),
            (
                format!(
                    "{head}repo_url_template = \"{ok}\"\n[contexts.personal]\nrepo_url_template = \"{ok}\"\n"
                ),
                "cannot be renamed or joined",
            ),
            (
                format!("{head}repo_url_template = \"{ok}\"\n[osh]\n"),
                "outside it",
            ),
            (
                format!("port = 1\n{head}repo_url_template = \"{ok}\"\n"),
                "outside it",
            ),
            (format!("repo_url_template = \"{ok}\"\n"), "header"),
            (format!("{head}repo_url_template = \"nope\"\n"), "{project}"),
            (
                format!("{head}repo_url_template = \"{ok}\"\nimage = 3\n"),
                "image",
            ),
            (
                format!("{head}repo_url_template = \"{ok}\"\nproviders = \"claude-code\"\n"),
                "providers",
            ),
            (
                format!("{head}repo_url_template = \"{ok}\"\nproviders = []\n"),
                "providers",
            ),
            (
                format!("{head}repo_url_template = \"{ok}\"\ntoolchains = [1]\n"),
                "toolchains",
            ),
            (
                format!("{head}repo_url_template = \"{ok}\"\nstage_max_secs = \"9\"\n"),
                "stage_max_secs",
            ),
            (
                format!("{head}repo_url_template = \"{ok}\"\nstage_max_secs = -1\n"),
                "stage_max_secs",
            ),
            (
                format!("{head}repo_url_template = \"{ok}\"\nstage_max_secs = 0\n"),
                "at least 1",
            ),
            (
                format!("{head}repo_url_template = \"{ok}\"\nimage = \"a b \"\n"),
                "image",
            ),
            (
                format!("{head}repo_url_template = \"{ok}\"\nflavour = 1\n"),
                "flavour",
            ),
            (
                format!("{head}repo_url_template = \"{ok}\" oops\n"),
                "expected",
            ),
            (
                format!("{head}repo_url_template = \"{ok}\"\n{}", "#".repeat(20_000)),
                "bytes",
            ),
        ] {
            let e = edit_context(d.path(), "work", &text).unwrap_err();
            assert!(
                matches!(&e, ContextEditError::Invalid(m) if m.contains(want)),
                "{text}: {e:?}"
            );
        }
        assert_eq!(
            std::fs::read_to_string(d.path().join("config.toml")).unwrap(),
            EDIT_CFG
        );
        assert!(matches!(
            edit_context(
                d.path(),
                "work2",
                &format!("[contexts.work2]\nrepo_url_template = \"{ok}\"\n")
            ),
            Err(ContextEditError::NotFound(_))
        ));
    }

    #[test]
    fn edit_context_gives_the_implied_personal_a_table_and_refuses_inline_ones() {
        let d = edit_home("# c\ntickets_dir = \"/t\"");
        let (t, ok) = context_text(d.path(), "personal").unwrap();
        assert!(ok && t.starts_with("[contexts.personal]\n"), "{t}");
        let new = t.replace("image = \"claude-code:latest\"", "image = \"mine:1\"");
        edit_context(d.path(), "personal", &new).unwrap();
        let text = std::fs::read_to_string(d.path().join("config.toml")).unwrap();
        assert!(text.starts_with("# c\ntickets_dir = \"/t\"\n"), "{text}");
        assert_eq!(
            Config::load(d.path()).unwrap().contexts["personal"].image,
            "mine:1"
        );

        let inline = "tickets_dir = \"/t\"\n[contexts]\nwork = { repo_url_template = \"https://github.com/a/{project}.git\" }\n";
        let d = edit_home(inline);
        let (_, ok) = context_text(d.path(), "work").unwrap();
        assert!(!ok);
        let e = edit_context(
            d.path(),
            "work",
            "[contexts.work]\nrepo_url_template = \"https://github.com/b/{project}.git\"\n",
        )
        .unwrap_err();
        assert!(
            matches!(&e, ContextEditError::Invalid(m) if m.contains("by hand")),
            "{e:?}"
        );
        assert_eq!(
            std::fs::read_to_string(d.path().join("config.toml")).unwrap(),
            inline
        );
    }

    #[test]
    fn remove_context_table_drops_only_that_table() {
        let d = edit_home(EDIT_CFG);
        remove_context_table(d.path(), "work").unwrap();
        let text = std::fs::read_to_string(d.path().join("config.toml")).unwrap();
        assert!(
            !text.contains("contexts.work") && !text.contains("keep me"),
            "{text}"
        );
        assert!(
            text.contains("# the job\n") && text.contains("[osh]\n# osh note\n"),
            "{text}"
        );
        assert!(text.starts_with("# my notes\n"), "{text}");
        let cfg = Config::load(d.path()).unwrap();
        assert_eq!(cfg.contexts.keys().collect::<Vec<_>>(), ["personal"]);
        // the last one stays
        let e = remove_context_table(d.path(), "personal").unwrap_err();
        assert!(
            matches!(&e, ContextEditError::Invalid(m) if m.contains("only context")),
            "{e:?}"
        );
        assert!(matches!(
            remove_context_table(d.path(), "work"),
            Err(ContextEditError::NotFound(_))
        ));
    }

    #[test]
    fn a_file_without_a_contexts_table_keeps_its_implied_personal() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("config.toml"), "tickets_dir = \"/t\"\n").unwrap();
        add_context(d.path(), "work", "https://github.com/a/{project}.git").unwrap();
        let c = Config::load(d.path()).unwrap();
        assert_eq!(c.contexts["personal"], ContextConfig::personal_default());
        assert_eq!(c.contexts.len(), 2);
    }

    #[test]
    fn the_missing_context_error_names_the_field_the_command_and_the_others() {
        let t = missing_context_text("work", &["personal".to_string()], Some(Path::new("/h")));
        assert_eq!(
            t,
            "this computer's config has no [contexts.work]; it needs repo_url_template (for example \"https://github.com/<owner>/{project}.git\"): add it with `millhouse context add work --repo-url-template <url>`, in the new project form, or in /h/config.toml (see README \"Contexts\") or pick personal"
        );
        assert!(!missing_context_text("work", &[], Some(Path::new("/h"))).contains("or pick"));
    }

    #[test]
    fn live_contexts_show_an_added_context_to_every_holder() {
        let a = LiveContexts::new(default_contexts());
        let b = a.clone();
        assert_eq!(b.names(), ["personal"]);
        a.insert("work", ContextConfig::personal_default());
        assert_eq!(b.names(), ["personal", "work"]);
        assert!(b.get("work").is_some() && b.get("x").is_none());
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
        // (free once is enough: asked again, it can be the next such program)
        while server_running(&home) {
            assert!(std::time::Instant::now() < deadline, "the lock stays taken");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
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
