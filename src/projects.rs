//! Registered projects: one `<name>.toml` file per project in the projects directory, plus
//! the unregistered project names that only tickets mention.

use crate::agent_setup::AgentSetup;
use crate::config::{Config, ContextConfig};
use crate::gh::{Gh, create_args, github_slug, template_owner, view_args};
use crate::github_token::{self, GithubTokens, StoredToken};
use crate::store::{Filter, NewTicket, Store, TicketEntry};
use crate::ticket::{Context, Status, Ticket};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs;
use std::future::Future;
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use time::OffsetDateTime;
use tokio::sync::broadcast;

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
}

/// 1 to 100 characters of `[A-Za-z0-9._-]`, not starting with `.` or `-`.
pub fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 100
        && !name.starts_with(['.', '-'])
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

/// Stems of the `<stem>.toml` files in `dir` (a missing directory has none).
fn stems(dir: &Path) -> io::Result<Vec<String>> {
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

pub fn read_project(dir: &Path, name: &str) -> Result<Option<ProjectFile>, String> {
    if !valid_name(name) {
        return Ok(None);
    }
    let found = stems(dir).map_err(|e| format!("project {name}: {e}"))?;
    if !found.iter().any(|s| s == name) {
        return Ok(None);
    }
    let text = fs::read_to_string(dir.join(format!("{name}.toml")))
        .map_err(|e| format!("project {name}: {e}"))?;
    toml::from_str(&text)
        .map(Some)
        .map_err(|e| format!("project {name}: {e}"))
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
    let tmp = dir.join(format!("{name}.toml.tmp"));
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
        fs::rename(&tmp, dir.join(format!("{name}.toml")))
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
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

/// The existing spelling that equals `name` ignoring ASCII case, whether a project file or
/// a ticket's project.
pub fn name_taken(
    dir: &Path,
    tickets: &[TicketEntry],
    name: &str,
) -> Result<Option<String>, String> {
    let files = stems(dir).map_err(|e| format!("projects directory: {e}"))?;
    let mut found = files.into_iter().find(|s| s.eq_ignore_ascii_case(name));
    if found.is_none() {
        found = ok_tickets(tickets)
            .filter_map(ticket_project)
            .find(|p| p.eq_ignore_ascii_case(name))
            .map(str::to_string);
    }
    Ok(found)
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
    pub registered: bool,
    pub context: Option<Context>,
    pub repo_url: Option<String>,
    pub description: Option<String>,
    pub counts: StatusCounts,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
    /// For a GitHub repo: where to create its token and when the stored one expires.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub github_token: Option<GithubTokenInfo>,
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
        registered: true,
        context: Some(f.context),
        github_token: token_info(repo_url.as_deref()),
        repo_url,
        description: f.description,
        counts,
        problem: None,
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

/// Ticket ids are `T-<number>`; a longer id is a larger number.
fn id_order(a: &str, b: &str) -> std::cmp::Ordering {
    (a.len(), a).cmp(&(b.len(), b))
}

pub fn list(
    dir: &Path,
    tickets: &[TicketEntry],
    contexts: &BTreeMap<String, ContextConfig>,
) -> Vec<ProjectEntry> {
    let mut counts: BTreeMap<&str, StatusCounts> = BTreeMap::new();
    let mut newest: BTreeMap<&str, &Ticket> = BTreeMap::new();
    for t in ok_tickets(tickets) {
        let Some(p) = ticket_project(t) else { continue };
        counts.entry(p).or_default().add(t.status);
        let newer = newest.get(p).is_none_or(|n| {
            t.created_at
                .cmp(&n.created_at)
                .then_with(|| id_order(&t.id, &n.id))
                .is_gt()
        });
        if newer {
            newest.insert(p, t);
        }
    }

    let mut registered: BTreeSet<String> = BTreeSet::new();
    let mut out = vec![];
    for name in stems(dir).unwrap_or_default() {
        registered.insert(name.clone());
        let c = counts.get(name.as_str()).cloned().unwrap_or_default();
        out.push(match read_project(dir, &name) {
            Ok(Some(f)) => file_entry(name, f, c, contexts),
            Ok(None) => continue,
            Err(problem) => ProjectEntry {
                registered: true,
                context: None,
                repo_url: None,
                description: None,
                counts: c,
                problem: Some(problem),
                github_token: None,
                name,
            },
        });
    }
    for (name, t) in &newest {
        if registered.contains(*name) {
            continue;
        }
        let repo_url = t.context.and_then(|c| template_url(contexts, c, name));
        out.push(ProjectEntry {
            name: name.to_string(),
            registered: false,
            context: t.context,
            github_token: token_info(repo_url.as_deref()),
            repo_url,
            description: None,
            counts: counts.get(name).cloned().unwrap_or_default(),
            problem: None,
        });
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

/// Why a create or add refused or stopped. The text never names a local path.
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
    /// No project of that name is registered or used by a ticket.
    NotFound(String),
    /// osh could not list its sandboxes.
    Osh(String),
}

impl fmt::Display for ProjectError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ProjectError::Invalid(m)
            | ProjectError::Exists(m)
            | ProjectError::Gh(m)
            | ProjectError::Partial(m)
            | ProjectError::Io(m)
            | ProjectError::NotFound(m)
            | ProjectError::Osh(m) => f.write_str(m),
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

/// For `add`: a project file in any case, or a ticket project that differs from `name`
/// only in case. A ticket project spelled exactly `name` may be registered.
fn add_conflict(dir: &Path, tickets: &[TicketEntry], name: &str) -> Result<Option<String>, String> {
    let files = stems(dir).map_err(|e| format!("projects directory: {e}"))?;
    if let Some(s) = files.into_iter().find(|s| s.eq_ignore_ascii_case(name)) {
        return Ok(Some(s));
    }
    Ok(ok_tickets(tickets)
        .filter_map(ticket_project)
        .find(|p| p.eq_ignore_ascii_case(name) && *p != name)
        .map(str::to_string))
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
    contexts: BTreeMap<String, ContextConfig>,
    gh: Gh,
    changes: broadcast::Sender<()>,
    /// Held from the name check to the last write of a create or add, so two requests
    /// for one name cannot both pass the check (and both run `gh repo create`).
    lock: tokio::sync::Mutex<()>,
    /// The owner's agent setup; `None` when `[osh] agent_sync` is off.
    agent_setup: Option<AgentSetup>,
    /// Names of the sandboxes osh has; `None` when this server has no osh connection.
    sandboxes: Option<SandboxLister>,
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
                contexts: cfg.contexts.clone(),
                gh,
                changes,
                lock: tokio::sync::Mutex::new(()),
                agent_setup: None,
                sandboxes: None,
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

    /// How `refresh_agent_setup_listed` learns which sandboxes exist.
    pub fn with_sandbox_lister(mut self, lister: SandboxLister) -> Projects {
        Arc::get_mut(&mut self.inner)
            .expect("with_sandbox_lister is called before Projects is cloned")
            .sandboxes = Some(lister);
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
        let targets = self.token_targets(&entry).await?;
        if targets.is_empty() {
            return Err(ProjectError::Invalid(
                "the project's repository is not on github.com".into(),
            ));
        }
        let mut checked: Vec<(String, String)> = vec![];
        for t in &targets {
            if !checked.contains(&(t.owner.clone(), t.repo.clone())) {
                hooks
                    .check
                    .check(&t.owner, &t.repo, token)
                    .await
                    .map_err(|e| ProjectError::Invalid(format!("check: {e}")))?;
                checked.push((t.owner.clone(), t.repo.clone()));
            }
        }
        let mut secrets: Vec<String> = vec![];
        for t in &targets {
            if !secrets.contains(&t.secret) {
                secrets.push(t.secret.clone());
            }
        }
        let (store, wanted, tok) = (hooks.store.clone(), secrets.clone(), token.to_string());
        let (names, set) = blocking(move || {
            for name in &wanted {
                store.set(name, &tok)?;
            }
            store.names().map(|n| (n, wanted))
        })
        .await?
        .map_err(|e| ProjectError::Osh(format!("store: {e}")))?;
        for secret in &set {
            if !names.contains(secret) {
                return Err(ProjectError::Osh(format!(
                    "store: osh does not list {secret} after storing it"
                )));
            }
        }
        let home = self.inner.home.clone();
        let stamp = OffsetDateTime::now_utc();
        let recs: Vec<StoredToken> = secrets
            .iter()
            .map(|secret| StoredToken {
                project: project.to_string(),
                secret: secret.clone(),
                stored_at: stamp,
            })
            .collect();
        blocking(move || {
            recs.into_iter()
                .try_for_each(|r| github_token::record_stored(&home, r))
        })
        .await?
        .map_err(|e| ProjectError::Io(format!("record: {e}")))?;
        let mut granted: Vec<&str> = vec![];
        for t in &targets {
            if granted.contains(&t.sandbox.as_str()) {
                continue;
            }
            granted.push(&t.sandbox);
            let grant = (hooks.grant)(t.sandbox.clone(), t.url.clone(), t.secret.clone());
            tokio::time::timeout(std::time::Duration::from_secs(45), grant)
                .await
                .map_err(|_| {
                    ProjectError::Osh(
                        "grant: osh did not answer in 45 s (the token is stored; try again)".into(),
                    )
                })?
                .map_err(|e| ProjectError::Osh(format!("grant: {e}")))?;
        }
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

    /// Re-runs the agent setup sync in each of the project's sandboxes that is in
    /// `existing`; a context without a sandbox gets no row. Takes as long as the syncs do.
    pub async fn refresh_agent_setup(
        &self,
        project: &str,
        existing: &[String],
    ) -> Result<Vec<SandboxSync>, ProjectError> {
        let setup = self.inner.agent_setup.as_ref().ok_or_else(sync_off)?;
        let this = self.clone();
        let name = project.to_string();
        let known = blocking(move || this.knows(&name)).await??;
        if !known {
            return Err(ProjectError::NotFound(format!("no project {project}")));
        }
        let mut rows = vec![];
        for key in self.inner.contexts.keys() {
            let context = match key.as_str() {
                "personal" => Context::Personal,
                "work" => Context::Work,
                _ => continue,
            };
            let sandbox = crate::runner::sandbox_name(context, project);
            if !existing.contains(&sandbox) {
                continue;
            }
            let report = setup.sync(&sandbox).await;
            let message = crate::agent_setup::notice(&report)
                .unwrap_or_else(|| format!("agent setup applied ({} items)", report.applied.len()));
            rows.push(SandboxSync {
                sandbox,
                context: key.clone(),
                message,
            });
        }
        Ok(rows)
    }

    /// Whether `name` is a registered project or one a ticket uses.
    fn knows(&self, name: &str) -> Result<bool, ProjectError> {
        if read_project(&self.inner.dir, name)
            .map_err(ProjectError::Io)?
            .is_some()
        {
            return Ok(true);
        }
        let tickets = self.inner.store.list(&crate::store::Filter::default());
        Ok(ok_tickets(&tickets)
            .filter_map(ticket_project)
            .any(|p| p == name))
    }

    pub async fn list(&self) -> Vec<ProjectEntry> {
        let i = self.inner.clone();
        blocking(move || {
            let mut out = list(&i.dir, &i.store.list(&Filter::default()), &i.contexts);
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
        .unwrap_or_default()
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

    fn context(&self, c: Context) -> Result<&ContextConfig, ProjectError> {
        let key = context_key(c);
        self.inner
            .contexts
            .get(key)
            .ok_or_else(|| ProjectError::Invalid(format!("no [contexts.{key}] in config")))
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
        let cfg = self.context(n.context)?;

        let _guard = self.inner.lock.lock().await;
        let i = self.inner.clone();
        let name = n.name.clone();
        let taken = blocking(move || name_taken(&i.dir, &i.store.list(&Filter::default()), &name))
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
        };
        let (i, name, f) = (self.inner.clone(), n.name.clone(), file.clone());
        blocking(move || write_project(&i.dir, &name, &f))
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
            context: n.context,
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
            project: file_entry(n.name.clone(), file, counts, &self.inner.contexts),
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
        let taken =
            blocking(move || add_conflict(&i.dir, &i.store.list(&Filter::default()), &name))
                .await?
                .map_err(ProjectError::Io)?;
        if let Some(s) = taken {
            return Err(exists(&s));
        }
        let note = match &view {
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

        let file = ProjectFile {
            context: a.context,
            repo_url: a.repo_url,
            description,
            created_at: OffsetDateTime::now_utc(),
        };
        let (i, name, f) = (self.inner.clone(), a.name.clone(), file.clone());
        let tickets = blocking(move || {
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
            project: file_entry(a.name, file, counts, &self.inner.contexts),
            note,
        })
    }
}

/// One sandbox a stored token must reach: the sandbox, repository and secret a run in
/// that context uses.
struct TokenTarget {
    sandbox: String,
    url: String,
    owner: String,
    repo: String,
    secret: String,
}

impl Projects {
    /// The sandboxes to give a new token: the project's own context, plus the context of
    /// every ticket of the project blocked on its token (a ticket's context can differ
    /// from the file's). Each is named the way the runner names it (`sandbox_name`,
    /// `ContextConfig::repo_url_or`, `url_secret`). A repository not on github.com or a
    /// context without config is left out. Distinct by sandbox.
    async fn token_targets(&self, entry: &ProjectEntry) -> Result<Vec<TokenTarget>, ProjectError> {
        let (dir, store, project) = (
            self.inner.dir.clone(),
            self.inner.store.clone(),
            entry.name.clone(),
        );
        let (file_url, blocked) = blocking(move || {
            let file_url = read_project(&dir, &project)
                .ok()
                .flatten()
                .and_then(|f| f.repo_url);
            let blocked: Vec<Context> = ok_tickets(&store.list(&Filter::default()))
                .filter(|t| {
                    ticket_project(t) == Some(project.as_str())
                        && t.status == Status::Blocked
                        && t.blocked_kind.as_deref() == Some(github_token::GITHUB_TOKEN_KIND)
                })
                .filter_map(|t| t.context)
                .collect();
            (file_url, blocked)
        })
        .await?;
        let mut out: Vec<TokenTarget> = vec![];
        for context in entry.context.into_iter().chain(blocked) {
            let Some(cfg) = self.inner.contexts.get(context_key(context)) else {
                continue;
            };
            let url = cfg.repo_url_or(file_url.clone(), &entry.name);
            let Some((owner, repo)) = github_slug(&url) else {
                continue;
            };
            let sandbox = crate::runner::sandbox_name(context, &entry.name);
            if out.iter().any(|t| t.sandbox == sandbox) {
                continue;
            }
            out.push(TokenTarget {
                sandbox,
                secret: crate::gh::url_secret(&url),
                url,
                owner,
                repo,
            });
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{NewTicket, Store};
    use std::os::unix::fs::PermissionsExt;
    use time::macros::datetime;

    fn pf() -> ProjectFile {
        ProjectFile {
            context: Context::Work,
            repo_url: Some("https://example.com/x.git".into()),
            description: Some("d".into()),
            created_at: datetime!(2026-11-21 10:00:00 UTC),
        }
    }

    fn store() -> (tempfile::TempDir, Store) {
        let d = tempfile::tempdir().unwrap();
        let s = Store::open(d.path().join("tickets"), 1000).unwrap();
        (d, s)
    }

    fn add(s: &Store, project: &str, ctx: Context) -> Ticket {
        s.create(
            NewTicket {
                title: "t".into(),
                project: project.into(),
                context: ctx,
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
    fn name_taken_finds_any_case_in_files_and_tickets() {
        let h = tempfile::tempdir().unwrap();
        write_project(h.path(), "Alpha", &pf()).unwrap();
        let (_d, s) = store();
        add(&s, "beta", Context::Work);
        let t = tickets(&s);
        assert_eq!(
            name_taken(h.path(), &t, "ALPHA").unwrap(),
            Some("Alpha".into())
        );
        assert_eq!(
            name_taken(h.path(), &t, "Beta").unwrap(),
            Some("beta".into())
        );
        assert_eq!(name_taken(h.path(), &t, "gamma").unwrap(), None);
    }

    #[test]
    fn list_adds_unregistered_ticket_projects_with_newest_context() {
        let h = tempfile::tempdir().unwrap();
        let (_d, s) = store();
        add(&s, "x", Context::Personal);
        add(&s, "x", Context::Work);
        let l = list(h.path(), &tickets(&s), &contexts());
        assert_eq!(l.len(), 1);
        assert_eq!(l[0].name, "x");
        assert!(!l[0].registered);
        assert_eq!(l[0].context, Some(Context::Work));
    }

    #[test]
    fn list_keeps_case_variants_of_unregistered_names_apart() {
        let h = tempfile::tempdir().unwrap();
        let (_d, s) = store();
        add(&s, "foo", Context::Personal);
        add(&s, "Foo", Context::Personal);
        assert_eq!(list(h.path(), &tickets(&s), &contexts()).len(), 2);
    }

    #[test]
    fn list_counts_and_sorts_needs_you_then_blocked_then_name() {
        let h = tempfile::tempdir().unwrap();
        let (_d, s) = store();
        let a = add(&s, "a", Context::Personal);
        s.set_status(&a.id, Status::Done, None, "me").unwrap();
        let b = add(&s, "b", Context::Personal);
        s.set_status(&b.id, Status::Blocked, None, "me").unwrap();
        let c = add(&s, "c", Context::Personal);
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
            let e = add(&s, "e", Context::Personal);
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
        assert!(l[0].registered);
        assert_eq!(l[0].context, None);
        assert!(l[0].problem.as_ref().unwrap().starts_with("project foo:"));
    }
}
