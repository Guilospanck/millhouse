//! Registered projects: one `<name>.toml` file per project in the projects directory. A
//! ticket's context (sandbox, repository template, login) is its project's.

use crate::agent_setup::AgentSetup;
use crate::config::{Config, ContextConfig};
use crate::gh::{Gh, create_args, github_slug, template_owner, view_args};
use crate::github_token::{self, GithubTokens, StoredToken};
use crate::runner_state::RunnerStatus;
use crate::store::{Filter, NewTicket, Store, TicketEntry};
use crate::ticket::{Context, Status, Ticket};
use crate::toolchains::{self, ProjectToolchain, ToolchainView};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::future::Future;
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use time::OffsetDateTime;
use tokio::sync::broadcast;

mod removal;

pub use removal::{
    CODE_LIFE, CODE_REFUSED, ConfirmCodes, REVOKE_LINE, RemovalPreview, Removed,
    removal_timeout_note, removal_wait,
};

pub const PROJECTS_DIR: &str = "projects";
pub const DESCRIPTION_MAX_CHARS: usize = 4000;

const REPO_URL_MAX_CHARS: usize = 500;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectFile {
    pub context: Context,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    /// The image of this project's sandbox, set by the image flow; else the context's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<String>,
    /// Detected toolchains the owner removed: never added again. Before the tables, since
    /// TOML would read it as a key of the last `[[toolchains]]` table.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ignored: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub toolchains: Vec<ProjectToolchain>,
}

/// 1 to 100 characters of `[A-Za-z0-9._-]`, not starting with `.` or `-`.
pub fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 100
        && !name.starts_with(['.', '-'])
        && !name.contains("..")
        && !name.ends_with('.')
        && !name.ends_with(".lock")
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

pub fn check_repo_url(url: &str) -> Result<(), String> {
    if url.chars().count() > REPO_URL_MAX_CHARS {
        return Err(format!(
            "repo_url must be at most {REPO_URL_MAX_CHARS} characters"
        ));
    }
    if url.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err("repo_url must not contain whitespace or control characters".into());
    }
    if !["https://", "ssh://", "git@"]
        .iter()
        .any(|p| url.starts_with(p))
    {
        return Err("repo_url must start with https://, ssh:// or git@".into());
    }
    Ok(())
}

/// The registered project names: stems of the `<stem>.toml` files in `dir` that are
/// valid names (a missing directory has none).
pub fn project_names(dir: &Path) -> io::Result<Vec<String>> {
    let rd = match fs::read_dir(dir) {
        Ok(rd) => rd,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(vec![]),
        Err(e) => return Err(e),
    };
    let mut out = vec![];
    for e in rd {
        let name = e?.file_name().to_string_lossy().into_owned();
        if let Some(stem) = name.strip_suffix(".toml")
            && valid_name(stem)
        {
            out.push(stem.to_string());
        }
    }
    Ok(out)
}

/// Why a project file could not be read.
pub(crate) enum ReadFail {
    /// The directory or the file could not be read.
    Io(String),
    /// The file was read but is not a valid project file.
    Parse(String),
}

pub(crate) fn read_project_typed(dir: &Path, name: &str) -> Result<Option<ProjectFile>, ReadFail> {
    if !valid_name(name) {
        return Ok(None);
    }
    let found = project_names(dir).map_err(|e| ReadFail::Io(format!("project {name}: {e}")))?;
    if !found.iter().any(|s| s == name) {
        return Ok(None);
    }
    let text = fs::read_to_string(dir.join(format!("{name}.toml")))
        .map_err(|e| ReadFail::Io(format!("project {name}: {e}")))?;
    toml::from_str(&text)
        .map(Some)
        .map_err(|e| ReadFail::Parse(format!("project {name}: {e}")))
}

pub fn read_project(dir: &Path, name: &str) -> Result<Option<ProjectFile>, String> {
    read_project_typed(dir, name).map_err(|e| match e {
        ReadFail::Io(m) | ReadFail::Parse(m) => m,
    })
}

/// Held by everything that reads a project file to change it and writes it back, in this
/// process: a registry write (owner) and a run's detection (`add_detected`) must not
/// interleave, or the later write would lose the earlier one. Never held across `.await`.
static PROJECT_FILE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

pub(crate) fn project_file_lock() -> std::sync::MutexGuard<'static, ()> {
    PROJECT_FILE_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Adds the toolchains of `found` that project `name` lacks and has not ignored, as
/// `detected` (a run's detection). Returns what was added; nothing is written when nothing
/// was. Blocking (it syncs the file): call it from `spawn_blocking`. Read, merged and
/// written under [`project_file_lock`].
pub fn add_detected(
    dir: &Path,
    name: &str,
    found: &[toolchains::Found],
) -> Result<Vec<toolchains::Added>, String> {
    let _lock = project_file_lock();
    let mut f = read_project(dir, name)?.ok_or_else(|| format!("no project named {name}"))?;
    let added = toolchains::merge_detected(&mut f.toolchains, &f.ignored, found);
    if !added.is_empty() {
        write_project(dir, name, &f).map_err(|e| e.to_string())?;
    }
    Ok(added)
}

/// Sets project `name`'s image to `tag` (the image flow). Blocking; read, changed and
/// written under [`project_file_lock`], so a run's detection is never lost.
pub fn set_image(dir: &Path, name: &str, tag: &str) -> Result<(), String> {
    let _lock = project_file_lock();
    let mut f = read_project(dir, name)?.ok_or_else(|| format!("no project named {name}"))?;
    if f.image.as_deref() == Some(tag) {
        return Ok(());
    }
    f.image = Some(tag.to_string());
    write_project(dir, name, &f).map_err(|e| format!("project {name}: {}", e.kind()))
}

/// Takes `ids` off project `name`'s toolchains and puts them on its `ignored` list, so a
/// detection never adds them again (the image flow's `run without it`). Returns the ids
/// that were on the list; nothing is written when none was. Blocking; under
/// [`project_file_lock`].
pub fn ignore_toolchains(dir: &Path, name: &str, ids: &[&str]) -> Result<Vec<String>, String> {
    let _lock = project_file_lock();
    let mut f = read_project(dir, name)?.ok_or_else(|| format!("no project named {name}"))?;
    let gone: Vec<String> = f
        .toolchains
        .iter()
        .filter(|t| ids.contains(&t.id.as_str()))
        .map(|t| t.id.clone())
        .collect();
    if gone.is_empty() {
        return Ok(gone);
    }
    f.toolchains.retain(|t| !gone.contains(&t.id));
    for id in &gone {
        if !f.ignored.contains(id) {
            f.ignored.push(id.clone());
        }
    }
    f.ignored.sort();
    write_project(dir, name, &f).map_err(|e| format!("project {name}: {}", e.kind()))?;
    Ok(gone)
}

pub fn write_project(dir: &Path, name: &str, p: &ProjectFile) -> io::Result<()> {
    if !valid_name(name) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid project name",
        ));
    }
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)?;
    let text = toml::to_string(p).map_err(io::Error::other)?;
    static TMP_SEQ: AtomicU64 = AtomicU64::new(0);
    let tmp = dir.join(format!(
        "{name}.toml.tmp.{}.{}",
        std::process::id(),
        TMP_SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    let result = (|| {
        let mut f = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp)?;
        f.write_all(text.as_bytes())?;
        f.sync_all()?;
        fs::rename(&tmp, dir.join(format!("{name}.toml")))
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

/// The step a project removal is at (or failed at).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RemovalStep {
    StopRuns,
    Sandbox,
    Secret,
    Files,
}

impl RemovalStep {
    pub fn label(self) -> &'static str {
        match self {
            RemovalStep::StopRuns => "stopping agents",
            RemovalStep::Sandbox => "deleting the sandbox",
            RemovalStep::Secret => "removing the token secret",
            RemovalStep::Files => "deleting files",
        }
    }
}

/// The removal marker `<name>.removing` next to a project file: while it exists the
/// project is being removed (or its removal failed, see `error`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemovingMark {
    pub step: RemovalStep,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(with = "time::serde::rfc3339")]
    pub started_at: OffsetDateTime,
}

/// The refusal for work in a project that is being removed.
pub fn being_removed(name: &str) -> String {
    format!("project {name} is being removed")
}

/// `dir/<name>.removing`. Not a `.toml`, so [`project_names`] never lists it.
pub fn removing_path(dir: &Path, name: &str) -> PathBuf {
    dir.join(format!("{name}.removing"))
}

/// Does project `name` have a removal marker? `false` for an invalid name.
pub fn is_removing(dir: &Path, name: &str) -> bool {
    valid_name(name) && fs::symlink_metadata(removing_path(dir, name)).is_ok()
}

/// The removal marker of `name`: `None` when absent (or the name is invalid). One that
/// cannot be read or parsed reads as a failed removal at its first step.
pub fn read_removing(dir: &Path, name: &str) -> Option<RemovingMark> {
    if !valid_name(name) {
        return None;
    }
    let parsed = match fs::read_to_string(removing_path(dir, name)) {
        Ok(text) => toml::from_str(&text).ok(),
        Err(e) if e.kind() == io::ErrorKind::NotFound => return None,
        Err(_) => None,
    };
    Some(parsed.unwrap_or_else(|| RemovingMark {
        step: RemovalStep::StopRuns,
        error: Some("the removal marker cannot be read".into()),
        started_at: OffsetDateTime::UNIX_EPOCH,
    }))
}

/// Write the removal marker of `name`: a 0600 temp file renamed into place, as
/// [`write_project`].
pub fn write_removing(dir: &Path, name: &str, m: &RemovingMark) -> io::Result<()> {
    if !valid_name(name) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid project name",
        ));
    }
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)?;
    let text = toml::to_string(m).map_err(io::Error::other)?;
    let tmp = dir.join(format!("{name}.removing.tmp"));
    match fs::remove_file(&tmp) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    let result = (|| {
        let mut f = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp)?;
        f.write_all(text.as_bytes())?;
        f.sync_all()?;
        fs::rename(&tmp, removing_path(dir, name))
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

/// Remove the removal marker of `name`; a missing one is fine.
pub fn clear_removing(dir: &Path, name: &str) -> io::Result<()> {
    if !valid_name(name) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid project name",
        ));
    }
    match fs::remove_file(removing_path(dir, name)) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        r => r,
    }
}

fn ok_tickets(tickets: &[TicketEntry]) -> impl Iterator<Item = &Ticket> {
    tickets.iter().filter_map(|e| match e {
        TicketEntry::Ok { ticket, .. } => Some(ticket),
        TicketEntry::Broken { .. } => None,
    })
}

fn ticket_project(t: &Ticket) -> Option<&str> {
    t.project.as_deref().filter(|p| !p.trim().is_empty())
}

/// The registered spelling that equals `name` ignoring ASCII case.
pub fn name_taken(dir: &Path, name: &str) -> Result<Option<String>, String> {
    let files = project_names(dir).map_err(|e| format!("projects directory: {e}"))?;
    Ok(files.into_iter().find(|s| s.eq_ignore_ascii_case(name)))
}

/// [`name_taken`] for a create or add (under `Inner::lock`). When the name is free, a
/// removal marker left by a removal that stopped after deleting the project file is
/// deleted, so the new project is not born "being removed".
fn free_name(dir: &Path, name: &str) -> Result<Option<String>, String> {
    let taken = name_taken(dir, name)?;
    if taken.is_none() && valid_name(name) {
        removal::clear_leftover_marker(dir, name)
            .map_err(|e| format!("projects directory: {}", e.kind()))?;
    }
    Ok(taken)
}

#[derive(Serialize, Default, Debug, Clone, PartialEq, Eq)]
pub struct StatusCounts {
    pub backlog: usize,
    pub queued: usize,
    pub working: usize,
    pub needs_you: usize,
    pub in_review: usize,
    pub blocked: usize,
    pub done: usize,
}

impl StatusCounts {
    fn add(&mut self, s: Status) {
        let c = match s {
            Status::Backlog => &mut self.backlog,
            Status::Queued => &mut self.queued,
            Status::Working => &mut self.working,
            Status::NeedsYou => &mut self.needs_you,
            Status::InReview => &mut self.in_review,
            Status::Blocked => &mut self.blocked,
            Status::Done => &mut self.done,
        };
        *c += 1;
    }
}

#[derive(Serialize, Debug, Clone)]
pub struct ProjectEntry {
    pub name: String,
    /// `None` only for a project file that cannot be read (see `problem`).
    pub context: Option<Context>,
    pub repo_url: Option<String>,
    /// The web page of that repository.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub repo_page: Option<String>,
    pub description: Option<String>,
    pub counts: StatusCounts,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
    /// For a GitHub repo: where to create its token and when the stored one expires.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub github_token: Option<GithubTokenInfo>,
    /// The removal marker, while the project is being removed (or its removal failed).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub removing: Option<RemovingMark>,
    /// The project's toolchains with their state.
    pub toolchains: Vec<ToolchainView>,
    /// The project's own image, set by the image flow.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub image: Option<String>,
    /// The context's image, which a project `image` hides.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context_image: Option<String>,
    /// The image flow's work on the project's sandbox: running, or how it ended.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub image_work: Option<crate::runner_state::ImageWork>,
}

/// What storing a token did to the project's blocked tickets.
#[derive(Serialize, Debug, Clone, PartialEq, Eq)]
pub struct TokenStored {
    pub queued: Vec<String>,
    pub not_queued: Vec<NotQueued>,
}

#[derive(Serialize, Debug, Clone, PartialEq, Eq)]
pub struct NotQueued {
    pub id: String,
    pub error: String,
}

#[derive(Serialize, Debug, Clone, PartialEq, Eq)]
pub struct GithubTokenInfo {
    pub link: String,
    /// `None` when no storing is recorded.
    pub days_left: Option<i64>,
}

fn token_info(repo_url: Option<&str>) -> Option<GithubTokenInfo> {
    let (owner, repo) = github_slug(repo_url?)?;
    Some(GithubTokenInfo {
        link: crate::github_token::token_link(&owner, &repo),
        days_left: None,
    })
}

fn context_error(e: crate::config::ContextEditError) -> ProjectError {
    use crate::config::ContextEditError as E;
    match e {
        E::NotFound(m) => ProjectError::NotFound(m),
        E::Invalid(m) => ProjectError::Invalid(m),
        E::Io(m) => ProjectError::Io(m),
    }
}

fn context_key(c: Context) -> &'static str {
    match c {
        Context::Personal => "personal",
        Context::Work => "work",
    }
}

fn template_url(
    contexts: &BTreeMap<String, ContextConfig>,
    c: Context,
    name: &str,
) -> Option<String> {
    contexts.get(context_key(c)).map(|cfg| cfg.repo_url(name))
}

fn file_entry(
    name: String,
    f: ProjectFile,
    counts: StatusCounts,
    contexts: &BTreeMap<String, ContextConfig>,
) -> ProjectEntry {
    let repo_url = f
        .repo_url
        .or_else(|| template_url(contexts, f.context, &name));
    ProjectEntry {
        context: Some(f.context),
        toolchains: toolchains::views_ready(
            &f.toolchains,
            f.image.is_some(),
            &toolchains::ready::of(&crate::runner::sandbox_name(f.context, &name)),
        ),
        context_image: contexts
            .get(context_key(f.context))
            .map(|c| c.image.clone()),
        image: f.image,
        image_work: None,
        github_token: token_info(repo_url.as_deref()),
        repo_page: repo_url.as_deref().and_then(crate::repo_page::repo_page),
        repo_url,
        description: f.description,
        counts,
        problem: None,
        removing: None,
        name,
    }
}

fn counts_for(tickets: &[TicketEntry], name: &str) -> StatusCounts {
    let mut c = StatusCounts::default();
    for t in ok_tickets(tickets).filter(|t| ticket_project(t) == Some(name)) {
        c.add(t.status);
    }
    c
}

pub fn list(
    dir: &Path,
    tickets: &[TicketEntry],
    contexts: &BTreeMap<String, ContextConfig>,
) -> Vec<ProjectEntry> {
    let mut counts: BTreeMap<&str, StatusCounts> = BTreeMap::new();
    for t in ok_tickets(tickets) {
        let Some(p) = ticket_project(t) else { continue };
        counts.entry(p).or_default().add(t.status);
    }

    let mut out = vec![];
    for name in project_names(dir).unwrap_or_default() {
        let c = counts.get(name.as_str()).cloned().unwrap_or_default();
        let removing = read_removing(dir, &name);
        let mut entry = match read_project(dir, &name) {
            Ok(Some(f)) => file_entry(name, f, c, contexts),
            Ok(None) => continue,
            Err(problem) => ProjectEntry {
                context: None,
                repo_url: None,
                repo_page: None,
                description: None,
                counts: c,
                problem: Some(problem),
                github_token: None,
                removing: None,
                toolchains: vec![],
                image: None,
                context_image: None,
                image_work: None,
                name,
            },
        };
        entry.removing = removing;
        out.push(entry);
    }
    out.sort_by(|a, b| {
        let key = |e: &ProjectEntry| (e.counts.needs_you == 0, e.counts.blocked == 0);
        key(a).cmp(&key(b)).then(a.name.cmp(&b.name))
    });
    out
}

pub const SETUP_TITLE: &str = "Set up the project";
pub const SETUP_TAG: &str = "setup";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Visibility {
    #[default]
    Private,
    Public,
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct NewProject {
    pub name: String,
    pub context: Context,
    pub description: String,
    #[serde(default)]
    pub visibility: Visibility,
    /// Toolchain ids the project needs; none are detected (the repository is empty).
    #[serde(default)]
    pub toolchains: Option<Vec<String>>,
    /// Only when this computer's config has no such context yet: its clone URL with
    /// `{project}` in it. Ask the user; never guess. Ignored when the context exists.
    #[serde(default)]
    pub repo_url_template: Option<String>,
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ExistingProject {
    pub name: String,
    pub context: Context,
    #[serde(default)]
    pub repo_url: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    /// Toolchain ids the project needs; when given, detection is skipped.
    #[serde(default)]
    pub toolchains: Option<Vec<String>>,
    /// Only when this computer's config has no such context yet: its clone URL with
    /// `{project}` in it. Ask the user; never guess. Ignored when the context exists.
    #[serde(default)]
    pub repo_url_template: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct Created {
    pub project: ProjectEntry,
    pub repo_url: String,
    pub ticket_id: String,
    pub clone_command: String,
}

#[derive(Debug, Serialize)]
pub struct Added {
    pub project: ProjectEntry,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// Why a create, add or removal refused or stopped. The text never names a local path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProjectError {
    /// The request itself is wrong (name, description, URL, context).
    Invalid(String),
    /// The name is taken; the text holds the existing spelling.
    Exists(String),
    /// `gh` failed; nothing was registered.
    Gh(String),
    /// The repository exists but a later step failed; the text says what exists.
    Partial(String),
    /// Reading or writing the projects or tickets failed.
    Io(String),
    /// A project file exists but cannot be parsed; the text says which and why.
    Unreadable(String),
    /// No project of that name is registered or used by a ticket.
    NotFound(String),
    /// osh could not list its sandboxes.
    Osh(String),
    /// A removal of this project is already running.
    Removing(String),
    /// Something else is going on that the request must wait for (an image being made,
    /// runs in the sandbox).
    Busy(String),
    /// The runner is not running, and the request needs it.
    Off(String),
    /// A removal stopped at `step`; the project stays marked as being removed.
    RemoveFailed { step: RemovalStep, reason: String },
}

impl fmt::Display for ProjectError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ProjectError::Invalid(m)
            | ProjectError::Exists(m)
            | ProjectError::Gh(m)
            | ProjectError::Partial(m)
            | ProjectError::Io(m)
            | ProjectError::Unreadable(m)
            | ProjectError::NotFound(m)
            | ProjectError::Osh(m)
            | ProjectError::Removing(m)
            | ProjectError::Busy(m)
            | ProjectError::Off(m) => f.write_str(m),
            ProjectError::RemoveFailed { step, reason } => write!(
                f,
                "{} failed: {reason}; the project stays marked as being removed; \
                 run the removal again",
                step.label()
            ),
        }
    }
}

impl std::error::Error for ProjectError {}

fn sync_off() -> ProjectError {
    ProjectError::Invalid("agent setup sync is turned off ([osh] agent_sync)".into())
}

fn check_name(name: &str) -> Result<(), ProjectError> {
    if valid_name(name) {
        Ok(())
    } else {
        Err(ProjectError::Invalid(
            "project name must be 1 to 100 characters of A-Z a-z 0-9 . _ - and not start with . or -"
                .into(),
        ))
    }
}

fn check_description(d: &str) -> Result<(), ProjectError> {
    if d.chars().count() > DESCRIPTION_MAX_CHARS {
        return Err(ProjectError::Invalid(format!(
            "description must be at most {DESCRIPTION_MAX_CHARS} characters"
        )));
    }
    Ok(())
}

fn exists(spelling: &str) -> ProjectError {
    ProjectError::Exists(format!(
        "project {spelling} already exists (project names are unique without regard to case)"
    ))
}

/// True when the URL's host is `github.com` (or a subdomain), whatever its shape.
fn on_github(url: &str) -> bool {
    let rest = ["https://", "ssh://", "git@"]
        .iter()
        .find_map(|p| url.strip_prefix(p))
        .unwrap_or(url);
    let authority = rest.split(['/', ':']).next().unwrap_or("");
    let host = authority
        .rsplit('@')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    host == "github.com" || host.ends_with(".github.com")
}

async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> T + Send + 'static,
) -> Result<T, ProjectError> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| ProjectError::Io(format!("internal error: {e}")))
}

enum TicketFail {
    NotCreated(crate::store::StoreError),
    NotQueued(String, crate::store::StoreError),
}

struct Inner {
    /// The server's home: `github-tokens.toml` lives here.
    home: PathBuf,
    /// How a GitHub token is checked, stored and granted; `None` when not wired.
    github: Option<GithubTokens>,
    dir: PathBuf,
    store: Store,
    contexts: crate::config::LiveContexts,
    /// Whether a container runtime answers (advice only); `None` when not wired.
    runtime: std::sync::Mutex<Option<crate::runtime_hint::RuntimeProbe>>,
    /// Held while a context is added to the config file.
    config_lock: std::sync::Mutex<()>,
    gh: Gh,
    changes: broadcast::Sender<()>,
    /// Held from the name check to the last write of a create or add, so two requests
    /// for one name cannot both pass the check (and both run `gh repo create`).
    lock: tokio::sync::Mutex<()>,
    /// The owner's agent setup; `None` when `[osh] agent_sync` is off.
    agent_setup: Option<AgentSetup>,
    /// Names of the sandboxes osh has; `None` when this server has no osh connection.
    sandboxes: Option<SandboxLister>,
    /// Which tickets the runner has a run for; `None` when not wired (none running).
    runner: Option<RunnerStatus>,
    /// The confirm code of each project's latest removal preview.
    codes: std::sync::Mutex<ConfirmCodes>,
    /// Removals running now, with the step each is at.
    removals: std::sync::Mutex<BTreeMap<String, RemovalStep>>,
    /// The runner's shares folder (`runner::shares_dir`).
    shares: PathBuf,
}

/// What `GET /api/contexts` answers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ContextsInfo {
    /// The contexts this computer's config has.
    pub contexts: Vec<String>,
    /// The ones it does not have, which the form still offers (it adds them).
    pub available: Vec<String>,
    pub config_path: String,
    /// The `repo_url_template` to start a new context from (the GitHub owner filled in when `gh` knows it).
    pub default_template: String,
    /// Each context the config has with its settings and the projects using it.
    pub details: Vec<ContextSummary>,
    /// What a change to a context means for work that is running or yet to run.
    pub applies: &'static str,
}

/// What a change to a context does, as the contexts view says it.
pub const CONTEXT_APPLIES: &str = "A change applies from the next run that starts: it reads the context then, and makes the project's sandbox from it when none exists. A run already going keeps what it started with. A sandbox that already exists is left as it is (osh keeps its image, providers, toolchains and repository): an image or providers change reaches only sandboxes made afterwards.";

/// One context with its settings and the projects that use it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ContextSummary {
    pub name: String,
    pub repo_url_template: String,
    pub image: String,
    pub providers: Vec<String>,
    pub toolchains: Vec<String>,
    pub stage_max_secs: Option<u64>,
    pub projects: Vec<String>,
}

/// What `GET /api/contexts/<name>` answers: the context, and the text of its table.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ContextView {
    #[serde(flatten)]
    pub context: ContextSummary,
    /// The `[contexts.<name>]` table as `config.toml` has it.
    pub text: String,
    /// Whether `PUT` can replace the table (false for one the file writes inline).
    pub editable: bool,
    pub config_path: String,
    pub applies: &'static str,
}

/// Asks osh which sandboxes exist.
pub type SandboxLister = Arc<
    dyn Fn() -> Pin<Box<dyn Future<Output = Result<Vec<String>, String>> + Send>> + Send + Sync,
>;

/// One sandbox a refresh of the agent setup ran for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SandboxSync {
    pub sandbox: String,
    pub context: String,
    pub message: String,
}

/// Creating, adding and listing projects; one writer at a time.
#[derive(Clone)]
pub struct Projects {
    inner: Arc<Inner>,
}

impl Projects {
    pub fn new(
        home: &Path,
        store: Store,
        cfg: &Config,
        gh: Gh,
        changes: broadcast::Sender<()>,
    ) -> Projects {
        Projects {
            inner: Arc::new(Inner {
                home: home.to_path_buf(),
                github: None,
                dir: home.join(PROJECTS_DIR),
                store,
                contexts: crate::config::LiveContexts::new(cfg.contexts.clone()),
                config_lock: std::sync::Mutex::new(()),
                runtime: std::sync::Mutex::new(None),
                gh,
                changes,
                lock: tokio::sync::Mutex::new(()),
                agent_setup: None,
                sandboxes: None,
                runner: None,
                codes: std::sync::Mutex::new(ConfirmCodes::default()),
                removals: std::sync::Mutex::new(BTreeMap::new()),
                shares: crate::runner::shares_dir(home),
            }),
        }
    }

    /// Turns on `refresh_agent_setup`. Call it before the handle is cloned.
    pub fn with_agent_setup(mut self, setup: AgentSetup) -> Projects {
        Arc::get_mut(&mut self.inner)
            .expect("with_agent_setup is called before Projects is cloned")
            .agent_setup = Some(setup);
        self
    }

    /// Lets the toolchains answer say when image builds cannot work for want of Docker or Podman.
    pub fn with_runtime_probe(self, p: crate::runtime_hint::RuntimeProbe) -> Projects {
        *self.inner.runtime.lock().unwrap_or_else(|e| e.into_inner()) = Some(p);
        self
    }

    /// The advice line for `info` when one of its toolchains needs an image and no container
    /// runtime answers; `None` otherwise (and when the check is not wired or unsure).
    async fn runtime_note(&self, info: &ToolchainsInfo) -> Option<String> {
        let needs_image = info
            .toolchains
            .iter()
            .any(|t| toolchains::entry(&t.id).is_some_and(|e| e.needs_root()));
        if !needs_image {
            return None;
        }
        let probe = self
            .inner
            .runtime
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()?;
        match probe.state().await {
            crate::runtime_hint::RuntimeState::NotRunning => {
                Some(crate::runtime_hint::image_note(std::env::consts::OS))
            }
            _ => None,
        }
    }

    /// How `refresh_agent_setup_listed` learns which sandboxes exist.
    pub fn with_sandbox_lister(mut self, lister: SandboxLister) -> Projects {
        Arc::get_mut(&mut self.inner)
            .expect("with_sandbox_lister is called before Projects is cloned")
            .sandboxes = Some(lister);
        self
    }

    /// Counts a project's running agents in its removal preview. Call it before the handle
    /// is cloned.
    pub fn with_runner(mut self, status: RunnerStatus) -> Projects {
        Arc::get_mut(&mut self.inner)
            .expect("with_runner is called before Projects is cloned")
            .runner = Some(status);
        self
    }

    /// Turns on `store_github_token`. Call it before the handle is cloned.
    pub fn with_github_tokens(mut self, tokens: GithubTokens) -> Projects {
        Arc::get_mut(&mut self.inner)
            .expect("with_github_tokens is called before Projects is cloned")
            .github = Some(tokens);
        self
    }

    /// Checks `token` against the project's repo, stores it in osh under the repo's
    /// secret, records when, gives the project's sandbox the access and re-queues the
    /// project's tickets blocked on the token. Returns the queued ids. Each error says
    /// which step failed; none holds the token.
    pub async fn store_github_token(
        &self,
        project: &str,
        token: &str,
    ) -> Result<TokenStored, ProjectError> {
        let token = token.trim();
        let r = self.store_github_token_inner(project, token).await;
        r.map_err(|e| match e {
            ProjectError::Invalid(m) => ProjectError::Invalid(github_token::redact(&m, token)),
            ProjectError::Osh(m) => ProjectError::Osh(github_token::redact(&m, token)),
            ProjectError::NotFound(m) => ProjectError::NotFound(github_token::redact(&m, token)),
            ProjectError::Io(m) => ProjectError::Io(github_token::redact(&m, token)),
            other => other,
        })
    }

    async fn store_github_token_inner(
        &self,
        project: &str,
        token: &str,
    ) -> Result<TokenStored, ProjectError> {
        let hooks = self.inner.github.clone().ok_or_else(|| {
            ProjectError::Invalid("GitHub tokens are not available on this server".into())
        })?;
        if token.is_empty() {
            return Err(ProjectError::Invalid("token: the token is empty".into()));
        }
        if token.chars().any(|c| c.is_whitespace() || c.is_control()) {
            return Err(ProjectError::Invalid(
                "check: the pasted text is not a token (it has spaces or line breaks inside)"
                    .into(),
            ));
        }
        let entry = self
            .list()
            .await
            .into_iter()
            .find(|e| e.name == project)
            .ok_or_else(|| ProjectError::NotFound(format!("no project {project}")))?;
        entry
            .repo_url
            .as_ref()
            .ok_or_else(|| ProjectError::Invalid("project has no repository URL".into()))?;
        let t = self.token_target(&entry).await?.ok_or_else(|| {
            ProjectError::Invalid("the project's repository is not on github.com".into())
        })?;
        hooks
            .check
            .check(&t.owner, &t.repo, token)
            .await
            .map_err(|e| ProjectError::Invalid(format!("check: {e}")))?;
        let (store, secret, tok) = (hooks.store.clone(), t.secret.clone(), token.to_string());
        let names = blocking(move || {
            store.set(&secret, &tok)?;
            store.names()
        })
        .await?
        .map_err(|e| ProjectError::Osh(format!("store: {e}")))?;
        if !names.contains(&t.secret) {
            return Err(ProjectError::Osh(format!(
                "store: osh does not list {} after storing it",
                t.secret
            )));
        }
        let home = self.inner.home.clone();
        let rec = StoredToken {
            project: project.to_string(),
            secret: t.secret.clone(),
            stored_at: OffsetDateTime::now_utc(),
        };
        blocking(move || github_token::record_stored(&home, rec))
            .await?
            .map_err(|e| ProjectError::Io(format!("record: {e}")))?;
        let grant = (hooks.grant)(t.sandbox.clone(), t.url.clone(), t.secret.clone());
        tokio::time::timeout(std::time::Duration::from_secs(45), grant)
            .await
            .map_err(|_| {
                ProjectError::Osh(
                    "grant: osh did not answer in 45 s (the token is stored; try again)".into(),
                )
            })?
            .map_err(|e| ProjectError::Osh(format!("grant: {e}")))?;
        let store = self.inner.store.clone();
        let project = project.to_string();
        let queued = blocking(move || {
            let mut ids = vec![];
            let mut failed = vec![];
            for t in ok_tickets(&store.list(&Filter::default())) {
                if ticket_project(t) == Some(project.as_str())
                    && t.status == Status::Blocked
                    && t.blocked_kind.as_deref() == Some(github_token::GITHUB_TOKEN_KIND)
                {
                    match store.queue(&t.id, "owner") {
                        Ok(_) => ids.push(t.id.clone()),
                        Err(e) => {
                            eprintln!("millhouse: could not re-queue {}: {e}", t.id);
                            failed.push(NotQueued {
                                id: t.id.clone(),
                                error: e.to_string(),
                            });
                        }
                    }
                }
            }
            TokenStored {
                queued: ids,
                not_queued: failed,
            }
        })
        .await?;
        let _ = self.inner.changes.send(());
        Ok(queued)
    }

    /// `refresh_agent_setup` against osh's current sandbox list.
    pub async fn refresh_agent_setup_listed(
        &self,
        project: &str,
    ) -> Result<Vec<SandboxSync>, ProjectError> {
        if self.inner.agent_setup.is_none() {
            return Err(sync_off());
        }
        let lister = self
            .inner
            .sandboxes
            .as_ref()
            .ok_or_else(|| ProjectError::Osh("osh is not available on this server".into()))?;
        let existing = lister().await.map_err(ProjectError::Osh)?;
        self.refresh_agent_setup(project, &existing).await
    }

    /// Re-runs the agent setup sync in the project's sandbox (the one of its context) when
    /// it is in `existing`; otherwise there is no row. Takes as long as the sync does.
    pub async fn refresh_agent_setup(
        &self,
        project: &str,
        existing: &[String],
    ) -> Result<Vec<SandboxSync>, ProjectError> {
        let setup = self.inner.agent_setup.as_ref().ok_or_else(sync_off)?;
        let (dir, name) = (self.inner.dir.clone(), project.to_string());
        let file = blocking(move || read_project(&dir, &name))
            .await?
            .map_err(ProjectError::Io)?
            .ok_or_else(|| ProjectError::NotFound(format!("no project {project}")))?;
        let sandbox = crate::runner::sandbox_name(file.context, project);
        // The move puts the agent setup in itself, after its import; one now would be
        // overwritten by the old home, or reach a sandbox about to go. The check and the
        // count a move waits for are taken together: a move that begins after this check
        // waits for this sync before it closes the sessions and archives the home.
        let _op = crate::runner::migration::setup_op(&self.inner.home, &sandbox)
            .map_err(|e| ProjectError::Busy(format!("the sandbox is being moved: {e}")))?;
        if !existing.contains(&sandbox) {
            return Ok(vec![]);
        }
        let report = setup.sync(&sandbox).await;
        let message = crate::agent_setup::notice(&report)
            .unwrap_or_else(|| format!("agent setup applied ({} items)", report.applied.len()));
        Ok(vec![SandboxSync {
            sandbox,
            context: context_key(file.context).to_string(),
            message,
        }])
    }

    pub async fn list(&self) -> Vec<ProjectEntry> {
        let i = self.inner.clone();
        let mut out = blocking(move || {
            let mut out = list(
                &i.dir,
                &i.store.list(&Filter::default()),
                &i.contexts.snapshot(),
            );
            let stored = github_token::read_stored(&i.home);
            let now = OffsetDateTime::now_utc();
            for e in &mut out {
                let at = stored.iter().find(|t| t.project == e.name);
                if let (Some(info), Some(at)) = (e.github_token.as_mut(), at) {
                    info.days_left = Some(github_token::days_left(at.stored_at, now));
                }
            }
            out
        })
        .await
        .unwrap_or_default();
        if let Some(r) = &self.inner.runner {
            for e in &mut out {
                if let Some(c) = e.context {
                    e.image_work = r.image_work(&crate::runner::sandbox_name(c, &e.name));
                }
            }
        }
        out
    }

    /// The image flow's preview for project `name` (see `Runner::image_preview`): what
    /// building its sandbox's image would do, with a confirm code. Needs the runner.
    pub async fn image_preview(&self, name: &str) -> Result<serde_json::Value, ProjectError> {
        self.image_call(crate::runner_state::ImageCall::Preview {
            project: name.to_string(),
        })
        .await
    }

    /// Carries out the owner's `answer` in the image box of project `name`, confirmed with
    /// the preview's `code` (see `Runner::image_confirm`). Needs the runner.
    pub async fn image_confirm(
        &self,
        name: &str,
        code: &str,
        answer: &str,
    ) -> Result<serde_json::Value, ProjectError> {
        self.image_call(crate::runner_state::ImageCall::Confirm {
            project: name.to_string(),
            code: code.to_string(),
            answer: answer.to_string(),
        })
        .await
    }

    async fn image_call(
        &self,
        call: crate::runner_state::ImageCall,
    ) -> Result<serde_json::Value, ProjectError> {
        use crate::runner_state::{ImageCall, ImageFail};
        let (ImageCall::Preview { project } | ImageCall::Confirm { project, .. }) = &call;
        check_name(project)?;
        let confirm = matches!(call, ImageCall::Confirm { .. });
        let flow = self
            .inner
            .runner
            .as_ref()
            .and_then(|r| r.image_flow())
            .ok_or_else(|| {
                ProjectError::Off(
                    "the runner is not running; start the server's runner and try again".into(),
                )
            })?;
        let r = flow(call).await.map_err(|e| match e {
            ImageFail::NotFound(m) => ProjectError::NotFound(m),
            ImageFail::Invalid(m) => ProjectError::Invalid(m),
            ImageFail::Busy(m) => ProjectError::Busy(m),
            ImageFail::Osh(m) => ProjectError::Osh(m),
        });
        if confirm {
            self.changed();
        }
        r
    }

    /// Creates the repository with `gh`, registers the project and queues its first
    /// ticket. Runs on its own task: a caller that goes away (a closed request) cannot
    /// stop it between the repository and the writes, and `gh` is bounded by its limit.
    pub async fn create(&self, n: NewProject, actor: &str) -> Result<Created, ProjectError> {
        let this = self.clone();
        let actor = actor.to_string();
        tokio::spawn(async move { this.create_inner(n, actor).await })
            .await
            .map_err(|e| ProjectError::Io(format!("internal error: {e}")))?
    }

    /// Registers an existing repository, checked with `gh repo view` when on GitHub.
    pub async fn add(&self, a: ExistingProject) -> Result<Added, ProjectError> {
        let this = self.clone();
        tokio::spawn(async move { this.add_inner(a).await })
            .await
            .map_err(|e| ProjectError::Io(format!("internal error: {e}")))?
    }

    fn context(&self, c: Context) -> Result<ContextConfig, ProjectError> {
        let key = context_key(c);
        self.inner
            .contexts
            .get(key)
            .ok_or_else(|| ProjectError::Invalid(self.missing_context(key)))
    }

    /// The error for a context this computer's config lacks.
    fn missing_context(&self, key: &str) -> String {
        crate::config::missing_context_text(key, &self.context_names(), Some(&self.inner.home))
    }

    /// The contexts, shared with the runner.
    pub fn live_contexts(&self) -> crate::config::LiveContexts {
        self.inner.contexts.clone()
    }

    /// What the new project form needs: the contexts this computer has, the ones it could
    /// have, the config file, and the GitHub owner to prefill a new context's URL with.
    pub async fn contexts_info(&self) -> ContextsInfo {
        let have = self.context_names();
        let used = self.projects_by_context().await;
        ContextsInfo {
            available: crate::config::CONTEXT_NAMES
                .iter()
                .filter(|n| !have.iter().any(|h| h == *n))
                .map(|n| n.to_string())
                .collect(),
            details: have.iter().filter_map(|n| self.summary(n, &used)).collect(),
            contexts: have,
            config_path: self.config_path().display().to_string(),
            default_template: crate::config::default_template(
                self.inner.gh.login().await.as_deref(),
            ),
            applies: CONTEXT_APPLIES,
        }
    }

    /// Context key -> the projects whose file names it, and the projects whose file cannot
    /// be read (they may use any).
    async fn projects_by_context(&self) -> (BTreeMap<String, Vec<String>>, Vec<String>) {
        let mut by = BTreeMap::<String, Vec<String>>::new();
        let mut unreadable = Vec::new();
        for e in self.list().await {
            match e.context {
                Some(c) => by
                    .entry(context_key(c).to_string())
                    .or_default()
                    .push(e.name),
                None => unreadable.push(e.name),
            }
        }
        (by, unreadable)
    }

    fn summary(
        &self,
        name: &str,
        used: &(BTreeMap<String, Vec<String>>, Vec<String>),
    ) -> Option<ContextSummary> {
        let c = self.inner.contexts.get(name)?;
        Some(ContextSummary {
            name: name.to_string(),
            repo_url_template: c.repo_url_template,
            image: c.image,
            providers: c.providers,
            toolchains: c.toolchains,
            stage_max_secs: c.stage_max_secs,
            projects: used.0.get(name).cloned().unwrap_or_default(),
        })
    }

    /// One context: its settings, the projects using it and the text of its table.
    pub async fn context_view(&self, name: &str) -> Result<ContextView, ProjectError> {
        let used = self.projects_by_context().await;
        let home = self.inner.home.clone();
        let n = name.to_string();
        let (text, editable) = blocking(move || crate::config::context_text(&home, &n))
            .await
            .map_err(|e| ProjectError::Io(e.to_string()))?
            .map_err(context_error)?;
        let context = self.summary(name, &used).ok_or_else(|| {
            ProjectError::NotFound(format!("this computer's config has no [contexts.{name}]"))
        })?;
        Ok(ContextView {
            context,
            text,
            editable,
            config_path: self.config_path().display().to_string(),
            applies: CONTEXT_APPLIES,
        })
    }

    /// Replaces `[contexts.<name>]` with `text` (checked; see
    /// [`crate::config::edit_context`]) and makes it live: no restart.
    pub fn edit_context(&self, name: &str, text: &str) -> Result<ContextConfig, ProjectError> {
        let _g = self
            .inner
            .config_lock
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if self.inner.contexts.get(name).is_none() {
            return Err(ProjectError::NotFound(format!(
                "this computer's config has no [contexts.{name}]"
            )));
        }
        let c = crate::config::edit_context(&self.inner.home, name, text).map_err(context_error)?;
        self.inner.contexts.insert(name, c.clone());
        self.changed();
        Ok(c)
    }

    /// Sets one field of `[contexts.<name>]` (`None` removes it; see
    /// [`crate::config::edit_context_field`]) and makes it live.
    pub fn edit_context_field(
        &self,
        name: &str,
        field: &str,
        value: Option<&toml::Value>,
    ) -> Result<ContextConfig, ProjectError> {
        let _g = self
            .inner
            .config_lock
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if self.inner.contexts.get(name).is_none() {
            return Err(ProjectError::NotFound(format!(
                "this computer's config has no [contexts.{name}]"
            )));
        }
        let c = crate::config::edit_context_field(&self.inner.home, name, field, value)
            .map_err(context_error)?;
        self.inner.contexts.insert(name, c.clone());
        self.changed();
        Ok(c)
    }

    /// Removes `[contexts.<name>]` when no project uses it.
    pub async fn remove_context(&self, name: &str) -> Result<(), ProjectError> {
        let used = self.projects_by_context().await;
        let this = self.clone();
        let name = name.to_string();
        blocking(move || {
            let _g = this
                .inner
                .config_lock
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if this.inner.contexts.get(&name).is_none() {
                return Err(ProjectError::NotFound(format!(
                    "this computer's config has no [contexts.{name}]"
                )));
            }
            if let Some(p) = used.0.get(&name).filter(|p| !p.is_empty()) {
                return Err(ProjectError::Busy(format!(
                    "[contexts.{name}] is used by {}: move or remove them first",
                    p.join(", ")
                )));
            }
            if !used.1.is_empty() {
                return Err(ProjectError::Busy(format!(
                    "the project file of {} cannot be read, so it may use [contexts.{name}]: fix it first",
                    used.1.join(", ")
                )));
            }
            crate::config::remove_context_table(&this.inner.home, &name).map_err(context_error)?;
            this.inner.contexts.remove(&name);
            this.changed();
            Ok(())
        })
        .await
        .map_err(|e| ProjectError::Io(e.to_string()))?
    }

    /// Writes `[contexts.<name>]` to the config (see [`crate::config::add_context`]) and
    /// makes it live: no restart.
    pub fn add_context(&self, name: &str, template: &str) -> Result<ContextConfig, ProjectError> {
        let _g = self
            .inner
            .config_lock
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if self.inner.contexts.get(name).is_some() {
            return Err(ProjectError::Exists(format!(
                "this computer's config has [contexts.{name}] already"
            )));
        }
        let c = crate::config::add_context(&self.inner.home, name, template)
            .map_err(ProjectError::Invalid)?;
        self.inner.contexts.insert(name, c.clone());
        Ok(c)
    }

    /// Whether this computer's config has context `c`.
    pub fn has_context(&self, c: Context) -> bool {
        self.inner.contexts.get(context_key(c)).is_some()
    }

    /// What the MCP tools answer when the context is missing and no `repo_url_template` came:
    /// the agent asks its user. `tool` is the tool to call again.
    pub async fn missing_context_for_agent(&self, c: Context, tool: &str) -> String {
        let key = context_key(c);
        let login = self.inner.gh.login().await;
        let template = crate::config::default_template(login.as_deref());
        format!(
            "this computer has no \"{key}\" context yet. Ask the user for the repository URL pattern for {key} projects (suggest {template}; owner from gh: {}), then call {tool} again with repo_url_template set",
            login.as_deref().unwrap_or("not known")
        )
    }

    /// The contexts this computer's config has.
    pub fn context_names(&self) -> Vec<String> {
        self.inner.contexts.names()
    }

    /// This computer's `config.toml`.
    pub fn config_path(&self) -> PathBuf {
        self.inner.home.join(crate::config::CONFIG_FILE)
    }

    fn changed(&self) {
        let _ = self.inner.changes.send(());
    }

    async fn create_inner(&self, n: NewProject, actor: String) -> Result<Created, ProjectError> {
        check_name(&n.name)?;
        if n.description.trim().is_empty() {
            return Err(ProjectError::Invalid(
                "description must not be empty".into(),
            ));
        }
        check_description(&n.description)?;
        let chosen = check_toolchain_ids(n.toolchains.as_deref())?;
        let cfg = self.context(n.context)?;

        let _guard = self.inner.lock.lock().await;
        let i = self.inner.clone();
        let name = n.name.clone();
        let taken = blocking(move || free_name(&i.dir, &name))
            .await?
            .map_err(ProjectError::Io)?;
        if let Some(s) = taken {
            return Err(exists(&s));
        }
        let owner = template_owner(&cfg.repo_url_template).ok_or_else(|| {
            ProjectError::Invalid(format!(
                "the {key} context's repo_url_template is not https://github.com/<owner>/{{project}}.git \
                 or git@github.com:<owner>/{{project}}.git, so millhouse cannot create the repository; \
                 create it yourself and add it as an existing project",
                key = context_key(n.context)
            ))
        })?;
        let public = n.visibility == Visibility::Public;
        self.inner
            .gh
            .run(
                &create_args(&owner, &n.name, public, &n.description),
                self.inner.gh.create_limit,
            )
            .await
            .map_err(ProjectError::Gh)?;
        let slug = format!("{owner}/{}", n.name);

        let file = ProjectFile {
            context: n.context,
            repo_url: None,
            description: Some(n.description.clone()),
            created_at: OffsetDateTime::now_utc(),
            image: None,
            ignored: vec![],
            toolchains: owner_toolchains(&chosen),
        };
        let (i, name, f) = (self.inner.clone(), n.name.clone(), file.clone());
        blocking(move || {
            let _lock = project_file_lock();
            write_project(&i.dir, &name, &f)
        })
        .await?
        .map_err(|e| {
            ProjectError::Partial(format!(
                "repository {slug} was created but the project was not registered: {}; \
                     add it as an existing project",
                e.kind()
            ))
        })?;
        self.changed();

        let i = self.inner.clone();
        let nt = NewTicket {
            title: SETUP_TITLE.into(),
            project: n.name.clone(),
            tags: vec![SETUP_TAG.into()],
            description: n.description.clone(),
            priority: None,
        };
        let made = blocking(move || {
            let t = i.store.create(nt, &actor).map_err(TicketFail::NotCreated)?;
            i.store
                .queue(&t.id, &actor)
                .map_err(|e| TicketFail::NotQueued(t.id.clone(), e))?;
            Ok::<_, TicketFail>((t.id, i.store.list(&Filter::default())))
        })
        .await?;
        let (ticket_id, tickets) = match made {
            Ok(v) => v,
            Err(TicketFail::NotCreated(e)) => {
                return Err(ProjectError::Partial(format!(
                    "project {} and repository {slug} exist but the first ticket was not created: {e}",
                    n.name
                )));
            }
            Err(TicketFail::NotQueued(id, e)) => {
                self.changed();
                return Err(ProjectError::Partial(format!(
                    "project {} and repository {slug} exist and the first ticket {id} was created \
                     but not queued: {e}",
                    n.name
                )));
            }
        };
        self.changed();
        let counts = counts_for(&tickets, &n.name);
        Ok(Created {
            project: file_entry(
                n.name.clone(),
                file,
                counts,
                &self.inner.contexts.snapshot(),
            ),
            repo_url: cfg.repo_url(&n.name),
            ticket_id,
            clone_command: format!("gh repo clone {slug}"),
        })
    }

    async fn add_inner(&self, a: ExistingProject) -> Result<Added, ProjectError> {
        check_name(&a.name)?;
        let description = a.description.filter(|d| !d.trim().is_empty());
        if let Some(d) = &description {
            check_description(d)?;
        }
        if let Some(u) = &a.repo_url {
            check_repo_url(u).map_err(ProjectError::Invalid)?;
        }
        let chosen = check_toolchain_ids(a.toolchains.as_deref())?;
        let cfg = self.context(a.context)?;
        let url = a.repo_url.clone().unwrap_or_else(|| cfg.repo_url(&a.name));
        let view = match github_slug(&url) {
            Some((owner, repo)) => Some(view_args(&owner, &repo)),
            None if on_github(&url) => {
                return Err(ProjectError::Invalid(format!(
                    "{url} is on github.com but is not https://github.com/<owner>/<repo>.git \
                     or git@github.com:<owner>/<repo>.git"
                )));
            }
            None => None,
        };

        let _guard = self.inner.lock.lock().await;
        let i = self.inner.clone();
        let name = a.name.clone();
        let taken = blocking(move || free_name(&i.dir, &name))
            .await?
            .map_err(ProjectError::Io)?;
        if let Some(s) = taken {
            return Err(exists(&s));
        }
        let mut note = match &view {
            Some(args) => {
                self.inner
                    .gh
                    .run(args, self.inner.gh.view_limit)
                    .await
                    .map_err(ProjectError::Gh)?;
                None
            }
            None => Some(format!(
                "{url} is not on github.com, so it was registered without checking that it exists"
            )),
        };
        // Toolchains: the owner's list wins; else the default branch's files are read. A
        // failure is not an error: detection waits for the first run.
        let toolchains = match (&a.toolchains, github_slug(&url)) {
            (Some(_), _) => owner_toolchains(&chosen),
            (None, Some((owner, repo))) => match self.inner.gh.tree_paths(&owner, &repo).await {
                Ok(paths) => toolchains::from_detected(&toolchains::detect(&paths), &[]),
                Err(_) => {
                    note = Some(join_notes(note, TOOLCHAINS_LATER));
                    vec![]
                }
            },
            (None, None) => {
                note = Some(join_notes(note, TOOLCHAINS_LATER));
                vec![]
            }
        };

        let file = ProjectFile {
            context: a.context,
            repo_url: a.repo_url,
            description,
            created_at: OffsetDateTime::now_utc(),
            image: None,
            ignored: vec![],
            toolchains,
        };
        let (i, name, f) = (self.inner.clone(), a.name.clone(), file.clone());
        let tickets = blocking(move || {
            let _lock = project_file_lock();
            write_project(&i.dir, &name, &f).map(|()| i.store.list(&Filter::default()))
        })
        .await?
        .map_err(|e| {
            ProjectError::Io(format!(
                "project {} was not registered: {}",
                a.name,
                e.kind()
            ))
        })?;
        self.changed();
        let counts = counts_for(&tickets, &a.name);
        Ok(Added {
            project: file_entry(a.name, file, counts, &self.inner.contexts.snapshot()),
            note,
        })
    }
}

/// What the answer says when detection could not run at add.
const TOOLCHAINS_LATER: &str = "toolchains are found at the first run";

fn join_notes(note: Option<String>, more: &str) -> String {
    match note {
        Some(n) => format!("{n}; {more}"),
        None => more.to_string(),
    }
}

/// The ids of a request, checked against the catalog (none when not given).
fn check_toolchain_ids(ids: Option<&[String]>) -> Result<Vec<&'static str>, ProjectError> {
    toolchains::check_ids(ids.unwrap_or_default()).map_err(ProjectError::Invalid)
}

fn owner_toolchains(ids: &[&'static str]) -> Vec<ProjectToolchain> {
    ids.iter()
        .map(|id| ProjectToolchain {
            id: (*id).into(),
            source: toolchains::Source::Owner,
            found_in: vec![],
        })
        .collect()
}

/// A project's toolchains, with the catalog and the images, for the box.
#[derive(Serialize, Debug, Clone)]
pub struct ToolchainsInfo {
    pub project: String,
    pub toolchains: Vec<ToolchainView>,
    pub catalog: Vec<toolchains::CatalogRow>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub image: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context_image: Option<String>,
    /// Advice: image builds need Docker or Podman and none answers (see [`crate::runtime_hint`]).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub runtime_note: Option<String>,
}

/// What a change of a project's toolchains does and when.
#[derive(Serialize, Debug, Clone)]
pub struct ToolchainsSet {
    #[serde(flatten)]
    pub info: ToolchainsInfo,
    #[serde(flatten)]
    pub change: toolchains::Change,
}

impl Projects {
    fn project_info(&self, name: &str, f: &ProjectFile) -> ToolchainsInfo {
        ToolchainsInfo {
            project: name.to_string(),
            toolchains: toolchains::views_ready(
                &f.toolchains,
                f.image.is_some(),
                &toolchains::ready::of(&crate::runner::sandbox_name(f.context, name)),
            ),
            catalog: toolchains::catalog_rows(),
            image: f.image.clone(),
            context_image: self
                .inner
                .contexts
                .get(context_key(f.context))
                .map(|c| c.image.clone()),
            runtime_note: None,
        }
    }

    /// The registered spelling of `name` and its file; the error says why not.
    fn read_registered(&self, name: &str) -> Result<(String, ProjectFile), ProjectError> {
        let found = name_taken(&self.inner.dir, name).map_err(ProjectError::Io)?;
        let Some(spelling) = found.filter(|_| valid_name(name)) else {
            return Err(ProjectError::NotFound(format!(
                "no project named \"{}\"",
                name.chars().take(100).collect::<String>()
            )));
        };
        match read_project_typed(&self.inner.dir, &spelling) {
            Ok(Some(f)) => Ok((spelling, f)),
            Ok(None) => Err(ProjectError::NotFound(format!(
                "no project named \"{spelling}\""
            ))),
            Err(ReadFail::Io(m)) => Err(ProjectError::Io(m)),
            Err(ReadFail::Parse(m)) => Err(ProjectError::Unreadable(m)),
        }
    }

    /// The toolchains of project `name` with their state and the catalog.
    pub async fn toolchains(&self, name: &str) -> Result<ToolchainsInfo, ProjectError> {
        let this = self.clone();
        let name = name.to_string();
        let mut info = blocking({
            let this = this.clone();
            move || {
                let (spelling, f) = this.read_registered(&name)?;
                Ok::<_, ProjectError>(this.project_info(&spelling, &f))
            }
        })
        .await??;
        info.runtime_note = this.runtime_note(&info).await;
        Ok(info)
    }

    /// Sets the toolchains of project `name` to `ids`. A change takes effect at the next
    /// run of a ticket of its sandbox; nothing running is touched.
    pub async fn set_toolchains(
        &self,
        name: &str,
        ids: &[String],
    ) -> Result<ToolchainsSet, ProjectError> {
        let ids = toolchains::check_ids(ids).map_err(ProjectError::Invalid)?;
        let _guard = self.inner.lock.lock().await;
        let this = self.clone();
        let name = name.to_string();
        let mut set = blocking({
            let this = this.clone();
            move || {
                let _lock = project_file_lock();
                let (spelling, mut f) = this.read_registered(&name)?;
                if is_removing(&this.inner.dir, &spelling) {
                    return Err(ProjectError::Removing(being_removed(&spelling)));
                }
                let change = toolchains::apply_ids(
                    &mut f.toolchains,
                    &mut f.ignored,
                    &ids,
                    f.image.is_some(),
                );
                write_project(&this.inner.dir, &spelling, &f).map_err(|e| {
                    ProjectError::Io(format!(
                        "the toolchains of {spelling} were not saved: {}",
                        e.kind()
                    ))
                })?;
                this.changed();
                Ok(ToolchainsSet {
                    info: this.project_info(&spelling, &f),
                    change,
                })
            }
        })
        .await??;
        set.info.runtime_note = this.runtime_note(&set.info).await;
        Ok(set)
    }
}

/// The sandbox a stored token must reach: the sandbox, repository and secret a run of the
/// project uses.
struct TokenTarget {
    sandbox: String,
    url: String,
    owner: String,
    repo: String,
    secret: String,
}

impl Projects {
    /// The sandbox to give a new token: the one of the project's context, named the way
    /// the runner names it (`sandbox_name`, `ContextConfig::repo_url_or`, `url_secret`).
    /// `None` for a repository not on github.com or a context without config.
    async fn token_target(
        &self,
        entry: &ProjectEntry,
    ) -> Result<Option<TokenTarget>, ProjectError> {
        let (dir, project) = (self.inner.dir.clone(), entry.name.clone());
        let file_url = blocking(move || {
            read_project(&dir, &project)
                .ok()
                .flatten()
                .and_then(|f| f.repo_url)
        })
        .await?;
        let Some(context) = entry.context else {
            return Ok(None);
        };
        let Some(cfg) = self.inner.contexts.get(context_key(context)) else {
            return Ok(None);
        };
        let url = cfg.repo_url_or(file_url, &entry.name);
        let Some((owner, repo)) = github_slug(&url) else {
            return Ok(None);
        };
        Ok(Some(TokenTarget {
            sandbox: crate::runner::sandbox_name(context, &entry.name),
            secret: crate::gh::url_secret(&url),
            url,
            owner,
            repo,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{NewTicket, Store};
    use std::os::unix::fs::PermissionsExt;
    use time::macros::datetime;

    #[test]
    fn valid_name_refuses_git_unsafe_names() {
        for n in ["a..b", "a.", "x.lock"] {
            assert!(!valid_name(n), "{n} should be refused");
        }
        for n in ["a.b", "a-b_c"] {
            assert!(valid_name(n), "{n} should be accepted");
        }
    }

    fn pf() -> ProjectFile {
        ProjectFile {
            context: Context::Work,
            repo_url: Some("https://example.com/x.git".into()),
            description: Some("d".into()),
            created_at: datetime!(2026-11-21 10:00:00 UTC),
            image: None,
            ignored: vec![],
            toolchains: vec![],
        }
    }

    fn store() -> (tempfile::TempDir, Store) {
        let d = tempfile::tempdir().unwrap();
        let s = Store::open(
            d.path().join("tickets"),
            d.path().join("ticket-numbers.toml"),
            1000,
        )
        .unwrap();
        (d, s)
    }

    fn add(s: &Store, project: &str) -> Ticket {
        s.create(
            NewTicket {
                title: "t".into(),
                project: project.into(),
                tags: vec![],
                description: String::new(),
                priority: None,
            },
            "me",
        )
        .unwrap()
    }

    fn tickets(s: &Store) -> Vec<TicketEntry> {
        s.list(&crate::store::Filter::default())
    }

    fn contexts() -> BTreeMap<String, ContextConfig> {
        BTreeMap::from([(
            "personal".to_string(),
            toml::from_str("repo_url_template = \"https://github.com/Guilospanck/{project}.git\"")
                .unwrap(),
        )])
    }

    #[test]
    fn a_runs_detection_is_written_to_the_project_file_once() {
        let d = tempfile::tempdir().unwrap();
        let mut f = pf();
        f.ignored = vec!["node".into()];
        write_project(d.path(), "bob", &f).unwrap();
        let found = toolchains::detect(&["build.zig.zon", "package.json", "svc/go.mod"]);
        let added = add_detected(d.path(), "bob", &found).unwrap();
        assert_eq!(
            added.iter().map(|a| a.id).collect::<Vec<_>>(),
            ["go", "zig"]
        );
        let back = read_project(d.path(), "bob").unwrap().unwrap();
        assert_eq!(back.ignored, ["node"]);
        assert_eq!(back.toolchains.len(), 2);
        assert!(
            back.toolchains
                .iter()
                .all(|t| t.source == toolchains::Source::Detected)
        );
        assert!(add_detected(d.path(), "bob", &found).unwrap().is_empty());
        assert!(add_detected(d.path(), "nobody", &found).is_err());
    }

    #[test]
    fn concurrent_detections_lose_no_update_and_never_fail() {
        let d = tempfile::tempdir().unwrap();
        write_project(d.path(), "bob", &pf()).unwrap();
        let ids = ["go", "zig", "node", "python", "rust", "c"];
        for _ in 0..20 {
            write_project(d.path(), "bob", &pf()).unwrap();
            let handles: Vec<_> = ids
                .iter()
                .map(|id| {
                    let dir = d.path().to_path_buf();
                    let found = vec![toolchains::Found {
                        id,
                        strong: true,
                        found_in: vec![],
                    }];
                    std::thread::spawn(move || add_detected(&dir, "bob", &found))
                })
                .collect();
            for h in handles {
                h.join().unwrap().unwrap();
            }
            let back = read_project(d.path(), "bob").unwrap().unwrap();
            assert_eq!(back.toolchains.len(), ids.len(), "{:?}", back.toolchains);
        }
    }

    #[test]
    fn set_image_writes_only_the_image_and_races_no_detection() {
        let d = tempfile::tempdir().unwrap();
        let mut f = pf();
        f.toolchains = vec![ProjectToolchain {
            id: "rust".into(),
            source: toolchains::Source::Owner,
            found_in: vec![],
        }];
        write_project(d.path(), "bob", &f).unwrap();
        let dir = d.path().to_path_buf();
        let detect = std::thread::spawn(move || {
            let found = vec![toolchains::Found {
                id: "go",
                strong: true,
                found_in: vec![],
            }];
            add_detected(&dir, "bob", &found)
        });
        set_image(d.path(), "bob", "mh-tc-1a2b3c4d:latest").unwrap();
        detect.join().unwrap().unwrap();
        let back = read_project(d.path(), "bob").unwrap().unwrap();
        assert_eq!(back.image.as_deref(), Some("mh-tc-1a2b3c4d:latest"));
        assert_eq!(back.toolchains.len(), 2, "{:?}", back.toolchains);
        assert!(set_image(d.path(), "nobody", "x:latest").is_err());
    }

    #[test]
    fn ignore_toolchains_drops_them_and_keeps_them_from_coming_back() {
        let d = tempfile::tempdir().unwrap();
        let mut f = pf();
        f.toolchains = vec![
            ProjectToolchain {
                id: "rust".into(),
                source: toolchains::Source::Detected,
                found_in: vec!["Cargo.toml".into()],
            },
            ProjectToolchain {
                id: "c".into(),
                source: toolchains::Source::Owner,
                found_in: vec![],
            },
            ProjectToolchain {
                id: "go".into(),
                source: toolchains::Source::Owner,
                found_in: vec![],
            },
        ];
        write_project(d.path(), "bob", &f).unwrap();
        let gone = ignore_toolchains(d.path(), "bob", &["rust", "c", "zig"]).unwrap();
        assert_eq!(gone, ["rust", "c"]);
        let back = read_project(d.path(), "bob").unwrap().unwrap();
        assert_eq!(back.ignored, ["c", "rust"]);
        let ids: Vec<&str> = back.toolchains.iter().map(|t| t.id.as_str()).collect();
        assert_eq!(ids, ["go"]);
        // A detection afterwards adds neither again.
        let found: Vec<toolchains::Found> = ["rust", "c"]
            .iter()
            .map(|id| toolchains::Found {
                id,
                strong: true,
                found_in: vec![],
            })
            .collect();
        assert!(add_detected(d.path(), "bob", &found).unwrap().is_empty());
        // Nothing to drop writes nothing new.
        assert!(
            ignore_toolchains(d.path(), "bob", &["zig"])
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn temp_files_have_unique_names() {
        let d = tempfile::tempdir().unwrap();
        // A stale temp of the old fixed name is not touched or needed.
        std::fs::write(d.path().join("bob.toml.tmp"), "stale").unwrap();
        write_project(d.path(), "bob", &pf()).unwrap();
        assert_eq!(
            std::fs::read_to_string(d.path().join("bob.toml.tmp")).unwrap(),
            "stale"
        );
    }

    #[test]
    fn the_project_file_round_trips_with_and_without_toolchains() {
        let plain = pf();
        let text = toml::to_string(&plain).unwrap();
        assert!(
            !text.contains("toolchains") && !text.contains("ignored"),
            "{text}"
        );
        assert!(!text.contains("image"), "{text}");
        assert_eq!(toml::from_str::<ProjectFile>(&text).unwrap(), plain);

        let mut full = pf();
        full.image = Some("mh-tc-3f9c1a7e:latest".into());
        full.ignored = vec!["node".into()];
        full.toolchains = vec![
            ProjectToolchain {
                id: "zig".into(),
                source: toolchains::Source::Detected,
                found_in: vec!["build.zig.zon".into()],
            },
            ProjectToolchain {
                id: "go".into(),
                source: toolchains::Source::Owner,
                found_in: vec![],
            },
        ];
        let text = toml::to_string(&full).unwrap();
        assert!(
            text.find("ignored").unwrap() < text.find("[[toolchains]]").unwrap(),
            "{text}"
        );
        assert!(
            text.find("image").unwrap() < text.find("[[toolchains]]").unwrap(),
            "{text}"
        );
        assert_eq!(toml::from_str::<ProjectFile>(&text).unwrap(), full);
        // a file from before these fields still reads
        let old = "context = \"work\"\ncreated_at = \"2026-11-21T10:00:00Z\"\n";
        assert!(
            toml::from_str::<ProjectFile>(old)
                .unwrap()
                .toolchains
                .is_empty()
        );
    }

    #[test]
    fn names_follow_the_rules() {
        for ok in ["a", "foo-bar", "Foo_1.2", &"x".repeat(100)] {
            assert!(valid_name(ok), "{ok}");
        }
        for bad in ["", ".x", "-x", "a/b", "../c", "a b", "é", &"x".repeat(101)] {
            assert!(!valid_name(bad), "{bad}");
        }
    }

    #[test]
    fn repo_urls_are_checked() {
        assert!(check_repo_url("https://h/x.git").is_ok());
        assert!(check_repo_url("ssh://h/x").is_ok());
        assert!(check_repo_url("git@h:x.git").is_ok());
        assert!(check_repo_url("http://h/x").is_err());
        assert!(check_repo_url("https://h/a b").is_err());
        assert!(check_repo_url("https://h/a\nb").is_err());
        assert!(check_repo_url(&format!("https://{}", "x".repeat(500))).is_err());
    }

    #[test]
    fn write_then_read_round_trips_with_modes() {
        let h = tempfile::tempdir().unwrap();
        let dir = h.path().join(PROJECTS_DIR);
        write_project(&dir, "foo", &pf()).unwrap();
        let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&dir), 0o700);
        assert_eq!(mode(&dir.join("foo.toml")), 0o600);
        assert_eq!(read_project(&dir, "foo").unwrap(), Some(pf()));
        assert!(!dir.join("foo.toml.tmp").exists());
    }

    #[test]
    fn read_project_refuses_invalid_names() {
        let h = tempfile::tempdir().unwrap();
        fs::write(h.path().join("config.toml"), "context = \"work\"\n").unwrap();
        let dir = h.path().join(PROJECTS_DIR);
        fs::create_dir(&dir).unwrap();
        assert_eq!(read_project(&dir, "../config"), Ok(None));
    }

    #[test]
    fn read_project_matches_the_exact_stem() {
        let h = tempfile::tempdir().unwrap();
        write_project(h.path(), "foo", &pf()).unwrap();
        assert_eq!(read_project(h.path(), "Foo"), Ok(None));
        assert!(read_project(h.path(), "foo").unwrap().is_some());
    }

    #[test]
    fn read_project_names_a_broken_file() {
        let h = tempfile::tempdir().unwrap();
        fs::write(
            h.path().join("foo.toml"),
            "context = \"personal\"\ntypo = 1\n",
        )
        .unwrap();
        let e = read_project(h.path(), "foo").unwrap_err();
        assert!(e.starts_with("project foo: "), "{e}");
    }

    #[test]
    fn name_taken_finds_any_case_among_the_project_files() {
        let h = tempfile::tempdir().unwrap();
        write_project(h.path(), "Alpha", &pf()).unwrap();
        assert_eq!(name_taken(h.path(), "ALPHA").unwrap(), Some("Alpha".into()));
        assert_eq!(name_taken(h.path(), "gamma").unwrap(), None);
    }

    #[test]
    fn list_has_only_registered_projects() {
        let h = tempfile::tempdir().unwrap();
        let (_d, s) = store();
        add(&s, "x");
        write_project(h.path(), "y", &pf()).unwrap();
        let l = list(h.path(), &tickets(&s), &contexts());
        let names: Vec<_> = l.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, ["y"]);
        assert_eq!(l[0].context, Some(Context::Work));
    }

    #[test]
    fn list_counts_and_sorts_needs_you_then_blocked_then_name() {
        let h = tempfile::tempdir().unwrap();
        let (_d, s) = store();
        let a = add(&s, "a");
        s.set_status(&a.id, Status::Done, None, "me").unwrap();
        let b = add(&s, "b");
        s.set_status(&b.id, Status::Blocked, None, "me").unwrap();
        let c = add(&s, "c");
        s.set_status(&c.id, Status::Working, None, "runner")
            .unwrap();
        let q = crate::ticket::Question {
            text: "?".into(),
            choices: vec![],
            step: "agent".into(),
            asked_at: OffsetDateTime::now_utc(),
        };
        s.ask_if(&c.id, Status::Working, q.clone(), "runner")
            .unwrap();
        for _ in 0..2 {
            let e = add(&s, "e");
            s.set_status(&e.id, Status::Working, None, "runner")
                .unwrap();
            s.ask_if(&e.id, Status::Working, q.clone(), "runner")
                .unwrap();
        }
        for n in ["a", "b", "c", "d", "e"] {
            let mut f = pf();
            f.context = Context::Personal;
            write_project(h.path(), n, &f).unwrap();
        }
        let l = list(h.path(), &tickets(&s), &contexts());
        let names: Vec<_> = l.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, ["c", "e", "b", "a", "d"]);
        assert_eq!(l[2].counts.blocked, 1);
        assert_eq!(l[0].counts.needs_you, 1);
        assert_eq!(l[1].counts.needs_you, 2);
    }

    #[test]
    fn registered_repo_url_overrides_the_template() {
        let h = tempfile::tempdir().unwrap();
        let mut f = pf();
        f.context = Context::Personal;
        write_project(h.path(), "foo", &f).unwrap();
        f.repo_url = None;
        write_project(h.path(), "bar", &f).unwrap();
        let l = list(h.path(), &[], &contexts());
        let url = |n: &str| l.iter().find(|e| e.name == n).unwrap().repo_url.clone();
        assert_eq!(url("foo").as_deref(), Some("https://example.com/x.git"));
        assert_eq!(
            url("bar").as_deref(),
            Some("https://github.com/Guilospanck/bar.git")
        );
    }

    #[test]
    fn broken_file_is_listed_with_its_problem() {
        let h = tempfile::tempdir().unwrap();
        fs::write(
            h.path().join("foo.toml"),
            "context = \"personal\"\ntypo = 1\n",
        )
        .unwrap();
        let l = list(h.path(), &[], &contexts());
        assert_eq!(l.len(), 1);
        assert_eq!(l[0].name, "foo");
        assert_eq!(l[0].context, None);
        assert!(l[0].problem.as_ref().unwrap().starts_with("project foo:"));
    }

    fn sandbox_mark() -> RemovingMark {
        RemovingMark {
            step: RemovalStep::Sandbox,
            error: Some("osh refused: busy".into()),
            started_at: datetime!(2026-12-08 10:00:00 UTC),
        }
    }

    #[test]
    fn removing_marker_round_trips_and_is_not_a_project() {
        let h = tempfile::tempdir().unwrap();
        let dir = h.path().join(PROJECTS_DIR);
        write_project(&dir, "bob", &pf()).unwrap();
        assert!(!is_removing(&dir, "bob"));
        assert_eq!(read_removing(&dir, "bob"), None);
        write_removing(&dir, "bob", &sandbox_mark()).unwrap();
        let mode = fs::metadata(removing_path(&dir, "bob"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);
        assert_eq!(removing_path(&dir, "bob"), dir.join("bob.removing"));
        assert_eq!(read_removing(&dir, "bob"), Some(sandbox_mark()));
        assert_eq!(project_names(&dir).unwrap(), ["bob"]);
        assert!(is_removing(&dir, "bob"));
        assert!(!is_removing(&dir, "../bob"));
        clear_removing(&dir, "bob").unwrap();
        assert!(!is_removing(&dir, "bob"));
        clear_removing(&dir, "bob").unwrap();

        fs::write(removing_path(&dir, "bob"), "not = [toml").unwrap();
        let m = read_removing(&dir, "bob").unwrap();
        assert_eq!(
            m.error.as_deref(),
            Some("the removal marker cannot be read")
        );
        assert_eq!(m.step, RemovalStep::StopRuns);
        assert_eq!(m.started_at, OffsetDateTime::UNIX_EPOCH);
        assert_eq!(being_removed("bob"), "project bob is being removed");
        assert_eq!(RemovalStep::Files.label(), "deleting files");
    }

    #[test]
    fn list_shows_a_removing_project() {
        let h = tempfile::tempdir().unwrap();
        write_project(h.path(), "bob", &pf()).unwrap();
        write_project(h.path(), "ann", &pf()).unwrap();
        fs::write(h.path().join("bad.toml"), "typo = 1\n").unwrap();
        write_removing(h.path(), "bob", &sandbox_mark()).unwrap();
        write_removing(h.path(), "bad", &sandbox_mark()).unwrap();
        let l = list(h.path(), &[], &contexts());
        let entry = |n: &str| l.iter().find(|e| e.name == n).unwrap();
        assert_eq!(entry("bob").removing, Some(sandbox_mark()));
        assert_eq!(entry("bad").removing, Some(sandbox_mark()));
        assert_eq!(entry("ann").removing, None);
        let bob = serde_json::to_value(entry("bob")).unwrap();
        assert_eq!(bob["removing"]["step"], "sandbox");
        assert_eq!(bob["removing"]["error"], "osh refused: busy");
        assert!(bob["removing"]["started_at"].is_string());
        let ann = serde_json::to_value(entry("ann")).unwrap();
        assert!(ann.get("removing").is_none());
    }
}
