//! Removing a project: what it would do (the preview), the one-time code that confirms
//! it, and the removal itself.

use super::{
    Inner, ProjectError, Projects, RemovalStep, RemovingMark, blocking, clear_removing,
    context_key, is_removing, name_taken, project_names, read_project, read_project_typed,
    read_removing, write_removing,
};
use crate::gh::github_slug;
use crate::runner_state::Teardown;
use crate::store::{Filter, TicketEntry};
use crate::ticket::Context;
use serde::Serialize;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};
use subtle::ConstantTimeEq;
use time::OffsetDateTime;

/// How long a confirm code is valid after its preview.
pub const CODE_LIFE: Duration = Duration::from_secs(5 * 60);
/// The refusal of a removal whose confirm code is missing, wrong, spent or expired.
pub const CODE_REFUSED: &str = "preview again: the confirm code is missing, wrong or expired";
/// The `keeps` line shown whenever osh holds a token for the project.
pub const REVOKE_LINE: &str =
    "the GitHub token itself: revoke it at https://github.com/settings/personal-access-tokens";

/// The confirm codes of the latest previews, one per project, in memory only.
#[derive(Default)]
pub struct ConfirmCodes {
    codes: HashMap<String, (String, Instant)>,
}

impl ConfirmCodes {
    /// A new random code for `project` (8 lowercase hex characters); the project's older
    /// code stops working.
    pub fn issue(&mut self, project: &str, now: Instant) -> Result<String, String> {
        let mut b = [0u8; 4];
        getrandom::fill(&mut b).map_err(|e| format!("random: {e}"))?;
        let code: String = b.iter().map(|x| format!("{x:02x}")).collect();
        self.codes.insert(project.to_string(), (code.clone(), now));
        Ok(code)
    }

    /// Spends `project`'s code, right or wrong: `true` only when `code` is that code and
    /// it was issued less than [`CODE_LIFE`] before `now`.
    pub fn take(&mut self, project: &str, code: &str, now: Instant) -> bool {
        let Some((want, issued)) = self.codes.remove(project) else {
            return false;
        };
        let same = bool::from(want.as_bytes().ct_eq(code.as_bytes()));
        same && now.saturating_duration_since(issued) < CODE_LIFE
    }
}

/// What a removal of `project` would do, without changing anything.
#[derive(Debug, Clone, Serialize)]
pub struct RemovalPreview {
    pub project: String,
    pub context: Context,
    pub tickets: usize,
    pub running: usize,
    pub sandbox: String,
    pub confirm_code: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub repo_url: Option<String>,
    /// The lines every client shows: what goes.
    pub deletes: Vec<String>,
    /// The lines every client shows: what stays.
    pub keeps: Vec<String>,
    /// Set when a removal of the project is running now or did not finish.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unfinished: Option<String>,
}

/// What a finished removal did.
#[derive(Debug, Clone, Serialize)]
pub struct Removed {
    pub project: String,
    /// The preview's `deletes` lines, as found when the removal started.
    pub done: Vec<String>,
}

/// The reason a removal fails while the runner is off.
const RUNNER_OFF: &str =
    "the runner is not running; start the server's runner and run the removal again";

/// Takes `name` out of the running removals when the removal ends, however it ends.
struct Running {
    inner: Arc<Inner>,
    name: String,
}

impl Drop for Running {
    fn drop(&mut self) {
        self.inner
            .removals
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.name);
    }
}

/// Deletes the removal marker of `name` when its project file is gone (a removal that
/// stopped after deleting the file); a marker next to a project file stays.
pub(crate) fn clear_leftover_marker(dir: &std::path::Path, name: &str) -> std::io::Result<bool> {
    // Any case: on a case-insensitive filesystem `Bob.removing` is `bob.removing`.
    if name_taken(dir, name)
        .map_err(std::io::Error::other)?
        .is_some()
    {
        return Ok(false);
    }
    clear_removing(dir, name).map(|()| true)
}

/// What a removal of a project would find: the preview's facts and the removal's input.
pub(crate) struct Facts {
    pub project: String,
    pub context: Context,
    pub tickets: usize,
    pub ticket_ids: Vec<String>,
    pub running: usize,
    pub sandbox: String,
    /// The first other registered project (by name) with the same sandbox.
    pub sandbox_shared_with: Option<String>,
    pub repo_url: Option<String>,
    /// The osh secret of `repo_url`, for a github.com repo only.
    pub secret: Option<String>,
    /// osh lists `secret` (or could not say).
    pub secret_stored: bool,
    /// The first other registered project (by name) whose repo has the same secret.
    pub secret_shared_with: Option<String>,
    pub has_runs: bool,
    pub next_number: u64,
    pub unfinished: Option<String>,
}

fn plural(n: usize, one: &str, many: &str) -> String {
    if n == 1 {
        one.to_string()
    } else {
        format!("{n} {many}")
    }
}

/// The preview's `(deletes, keeps)` lines; things that do not exist get no line.
pub(crate) fn lines(f: &Facts) -> (Vec<String>, Vec<String>) {
    let mut deletes = vec![];
    if f.tickets > 0 {
        deletes.push(plural(
            f.tickets,
            "1 ticket and its attachments",
            "tickets and their attachments",
        ));
    }
    if f.running > 0 {
        deletes.push(plural(
            f.running,
            "1 running agent is stopped",
            "running agents are stopped",
        ));
    }
    if f.sandbox_shared_with.is_none() {
        deletes.push(format!("the sandbox {} and everything in it", f.sandbox));
    }
    if f.has_runs {
        deletes.push("saved runs and transcripts".into());
    }
    let stored = f.secret.as_deref().filter(|_| f.secret_stored);
    if let (Some(s), None) = (stored, &f.secret_shared_with) {
        deletes.push(format!("osh's copy of the GitHub token {s}"));
    }

    let mut keeps = vec![];
    if let Some(url) = &f.repo_url {
        keeps.push(if github_slug(url).is_some() {
            format!("the GitHub repo {url}")
        } else {
            format!("the repo {url}")
        });
    }
    if let Some(other) = &f.sandbox_shared_with {
        keeps.push(format!(
            "the sandbox {} is kept: project {other} uses it too",
            f.sandbox
        ));
    }
    if let Some(s) = stored {
        if let Some(other) = &f.secret_shared_with {
            keeps.push(format!(
                "osh's copy of the GitHub token {s} is kept: project {other} uses it too"
            ));
        }
        keeps.push(REVOKE_LINE.into());
    }
    keeps.push(format!(
        "the ticket number counter (a new {} project continues at T-{:04})",
        f.project, f.next_number
    ));
    (deletes, keeps)
}

/// The osh secret of a github.com repo; other repos have none of their own (their
/// `url_secret` is the shared fallback, which a removal never touches).
fn github_secret(url: &str) -> Option<String> {
    github_slug(url).map(|_| crate::gh::url_secret(url))
}

/// The project a ticket id (`<project>/T-<n>`) belongs to.
fn id_project(id: &str) -> Option<&str> {
    id.split_once('/').map(|(p, _)| p)
}

/// osh calls a client waits for in a removal's sandbox step: delete the sandbox, or for a
/// shared one list, cancel jobs, clean each ticket and remove the clone. A removal of
/// more tickets than this covers can outlast `removal_wait`; the client then says so.
const SANDBOX_CALLS_COVERED: u32 = 8;
/// Time for the files step and for network and scheduling slack.
const REMOVAL_SLACK: Duration = Duration::from_secs(60);

/// The refusal of a removal while the project's sandbox is being moved.
fn moving_refusal(name: &str, sandbox: &str) -> String {
    format!(
        "{name} cannot be removed now: its sandbox {sandbox} is being moved to a new image \
         (build and move); let the move finish (or go on with it in the image box), then \
         remove it"
    )
}

/// How long a client waits for a removal: the runs-stop wait, `SANDBOX_CALLS_COVERED` osh
/// calls (each up to the osh call limit), the secret call and the files step, plus slack.
/// That covers the fixed steps; a shared sandbox's cleanup grows with the ticket count and
/// can outlast it, which is why a client that times out says the removal may still be
/// finishing (`removal_timeout_note`).
pub fn removal_wait() -> Duration {
    crate::runner::PROJECT_STOP_WAIT
        + crate::osh::CALL_TIMEOUT * SANDBOX_CALLS_COVERED
        + crate::github_token::SECRET_LIMIT
        + REMOVAL_SLACK
}

/// What a client says when it stopped waiting for a removal: the server may be done by now.
pub fn removal_timeout_note(project: &str) -> String {
    format!(
        "no answer yet: the removal of {project} may still be finishing on the server; \
         check `millhouse project list`, or run the removal again"
    )
}

/// The project file of `name`; a file that cannot be parsed is `Unreadable`, saying why.
fn read_for_removal(
    dir: &std::path::Path,
    name: &str,
) -> Result<Option<super::ProjectFile>, ProjectError> {
    read_project_typed(dir, name).map_err(|e| match e {
        super::ReadFail::Io(m) => ProjectError::Io(m),
        super::ReadFail::Parse(m) => {
            let detail = m.strip_prefix(&format!("project {name}: ")).unwrap_or(&m);
            ProjectError::Unreadable(format!(
                "project file projects/{name}.toml cannot be read: {detail}"
            ))
        }
    })
}

impl Projects {
    /// What removing `name` would do, with a new confirm code for it (the project's older
    /// code stops working). Changes nothing else.
    pub async fn removal_preview(&self, name: &str) -> Result<RemovalPreview, ProjectError> {
        let f = self.facts(name).await?;
        if crate::runner::migration::has_marker(&self.inner.home, &f.sandbox) {
            return Err(ProjectError::Busy(moving_refusal(name, &f.sandbox)));
        }
        let code = self
            .inner
            .codes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .issue(name, Instant::now())
            .map_err(ProjectError::Io)?;
        let (deletes, keeps) = lines(&f);
        Ok(RemovalPreview {
            project: f.project,
            context: f.context,
            tickets: f.tickets,
            running: f.running,
            sandbox: f.sandbox,
            confirm_code: code,
            repo_url: f.repo_url,
            deletes,
            keeps,
            unfinished: f.unfinished,
        })
    }

    /// What a removal of `name` would find now. `NotFound` for an unregistered name.
    pub(crate) async fn facts(&self, name: &str) -> Result<Facts, ProjectError> {
        let i = self.inner.clone();
        let project = name.to_string();
        let mut f = blocking(move || -> Result<Facts, ProjectError> {
            let name = project.as_str();
            let file = read_for_removal(&i.dir, name)?
                .ok_or_else(|| ProjectError::NotFound(format!("no project {name}")))?;
            let ticket_ids: Vec<String> = i
                .store
                .list(&Filter::default())
                .into_iter()
                .map(|e| match e {
                    TicketEntry::Ok { ticket, .. } => ticket.id,
                    TicketEntry::Broken { id, .. } => id,
                })
                .filter(|id| id_project(id) == Some(name))
                .collect();
            let sandbox = crate::runner::sandbox_name(file.context, name);
            let url_of = |context: Context, file_url: Option<String>, project: &str| {
                i.contexts
                    .get(context_key(context))
                    .map(|cfg| cfg.repo_url_or(file_url, project))
            };
            let repo_url = url_of(file.context, file.repo_url, name);
            let secret = repo_url.as_deref().and_then(github_secret);
            let mut others = project_names(&i.dir)
                .map_err(|e| ProjectError::Io(format!("projects directory: {}", e.kind())))?;
            others.retain(|o| o != name);
            others.sort();
            let (mut sandbox_shared_with, mut secret_shared_with) = (None, None);
            for other in others {
                let Ok(Some(o)) = read_project(&i.dir, &other) else {
                    continue;
                };
                if sandbox_shared_with.is_none()
                    && crate::runner::sandbox_name(o.context, &other) == sandbox
                {
                    sandbox_shared_with = Some(other.clone());
                }
                // A repo off github.com has no secret of its own and uses the shared
                // fallback, which a GitHub repo named `millhouse` also owns.
                if secret_shared_with.is_none()
                    && let Some(s) = &secret
                    && url_of(o.context, o.repo_url, &other).is_some_and(|u| {
                        match github_secret(&u) {
                            Some(o) => &o == s,
                            None => s == crate::gh::FALLBACK_SECRET,
                        }
                    })
                {
                    secret_shared_with = Some(other.clone());
                }
            }
            let secret_stored = match (&secret, &i.github) {
                (Some(s), Some(hooks)) => hooks.store.names().map_or(true, |n| n.contains(s)),
                _ => false,
            };
            let has_runs = crate::transcripts::Transcripts::new(&i.home).has_project(name);
            let next_number = i
                .store
                .next_number(name)
                .map_err(|e| ProjectError::Io(format!("ticket number counter: {e}")))?;
            let unfinished = read_removing(&i.dir, name).map(|m| {
                let why = m
                    .error
                    .unwrap_or_else(|| format!("it stopped while {}", m.step.label()));
                format!("a removal was started and did not finish: {why}")
            });
            Ok(Facts {
                project: name.to_string(),
                context: file.context,
                tickets: ticket_ids.len(),
                running: 0,
                ticket_ids,
                sandbox,
                sandbox_shared_with,
                repo_url,
                secret,
                secret_stored,
                secret_shared_with,
                has_runs,
                next_number,
                unfinished,
            })
        })
        .await?
        .map_err(|e| match e {
            ProjectError::Unreadable(m) => ProjectError::Unreadable(self.scrub(&m)),
            e => e,
        })?;
        if let Some(r) = &self.inner.runner {
            f.running = f.ticket_ids.iter().filter(|id| r.is_active(id)).count();
        }
        let now = self
            .inner
            .removals
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(name)
            .copied();
        if let Some(step) = now {
            f.unfinished = Some(format!(
                "a removal of {name} is running now: {}",
                step.label()
            ));
        }
        Ok(f)
    }
}

impl Projects {
    /// Removes project `name` (see the design's "Removal"): stops its runs, deletes (or,
    /// when shared, cleans) its sandbox, removes its token secret from osh, then deletes
    /// its data and project file. `confirm` must be exactly `name` and `code` its current
    /// preview code, which this spends whatever the outcome. A step that fails leaves the
    /// project marked as being removed and answers `RemoveFailed`; nothing is deleted
    /// before the files step. Runs on its own task: a caller that goes away cannot stop it
    /// between steps.
    pub async fn remove(
        &self,
        name: &str,
        confirm: &str,
        code: &str,
    ) -> Result<Removed, ProjectError> {
        let this = self.clone();
        let (name, confirm, code) = (name.to_string(), confirm.to_string(), code.to_string());
        tokio::spawn(async move { this.remove_inner(&name, &confirm, &code).await })
            .await
            .map_err(|e| ProjectError::Io(format!("internal error: {e}")))?
    }

    async fn remove_inner(
        &self,
        name: &str,
        confirm: &str,
        code: &str,
    ) -> Result<Removed, ProjectError> {
        let (dir, n) = (self.inner.dir.clone(), name.to_string());
        let (file, taken, marked) = blocking(move || {
            let file = read_for_removal(&dir, &n)?;
            let taken = name_taken(&dir, &n).map_err(ProjectError::Io)?;
            Ok::<_, ProjectError>((file, taken, is_removing(&dir, &n)))
        })
        .await?
        .map_err(|e| match e {
            ProjectError::Unreadable(m) => ProjectError::Unreadable(self.scrub(&m)),
            e => e,
        })?;
        let Some(file) = file else {
            // Only when no project of the name is registered in any case.
            if taken.is_none() && marked {
                return self.clear_leftover(name, confirm).await;
            }
            return Err(ProjectError::NotFound(format!("no project {name}")));
        };
        let sandbox = crate::runner::sandbox_name(file.context, name);
        let ok = self
            .inner
            .codes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take(name, code, Instant::now());
        if confirm != name {
            return Err(ProjectError::Invalid(format!(
                "confirm must be exactly the project name {name}"
            )));
        }
        if !ok {
            return Err(ProjectError::Invalid(CODE_REFUSED.into()));
        }
        let _running = {
            let mut removals = self
                .inner
                .removals
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if removals.contains_key(name) {
                return Err(ProjectError::Removing(format!(
                    "a removal of {name} is already running"
                )));
            }
            removals.insert(name.to_string(), RemovalStep::StopRuns);
            Running {
                inner: self.inner.clone(),
                name: name.to_string(),
            }
        };
        let (dir, n) = (self.inner.dir.clone(), name.to_string());
        let started_at = blocking(move || read_removing(&dir, &n))
            .await?
            .map(|m| m.started_at)
            .filter(|t| *t != OffsetDateTime::UNIX_EPOCH)
            .unwrap_or_else(OffsetDateTime::now_utc);
        let step = |s| Step {
            projects: self,
            name,
            step: s,
            started_at,
        };

        // The marker comes first: from here the store and the runner refuse new tickets of
        // the project, so the ticket ids read next are all of them. It is written under the
        // move lock after the check that the sandbox is not being moved, so a move and a
        // removal never both begin.
        let s = step(RemovalStep::StopRuns);
        {
            let (dir, home, n) = (
                self.inner.dir.clone(),
                self.inner.home.clone(),
                name.to_string(),
            );
            let m = RemovingMark {
                step: RemovalStep::StopRuns,
                error: None,
                started_at,
            };
            let sb = sandbox.clone();
            let r = blocking(move || {
                let _g = crate::runner::migration::move_lock();
                if crate::runner::migration::has_marker(&home, &sb) {
                    return Ok(false);
                }
                write_removing(&dir, &n, &m).map(|()| true)
            })
            .await?;
            match r {
                Ok(true) => {}
                Ok(false) => {
                    return Err(ProjectError::Busy(moving_refusal(name, &sandbox)));
                }
                Err(e) => {
                    eprintln!("millhouse: removing {name}: marker: {e}");
                    return Err(ProjectError::RemoveFailed {
                        step: RemovalStep::StopRuns,
                        reason: format!("could not write projects/{name}.removing"),
                    });
                }
            }
        }
        s.begin().await?;
        let f = match self.facts(name).await {
            Ok(f) => f,
            Err(e) => {
                let reason = match e {
                    // The detail may name files; log it here, never send it.
                    ProjectError::Io(m) => {
                        eprintln!("millhouse: removing {name}: {m}");
                        "could not read the project's tickets and files".to_string()
                    }
                    e => e.to_string(),
                };
                return Err(s.fail(reason).await);
            }
        };
        let done = lines(&f).0;
        let shared = f.sandbox_shared_with.is_some();
        let r = match self.teardown() {
            Some(h) => {
                h(Teardown::Stop {
                    project: name.into(),
                })
                .await
            }
            None => Err(RUNNER_OFF.into()),
        };
        s.end(r).await?;

        let s = step(RemovalStep::Sandbox);
        s.begin().await?;
        let r = match self.teardown() {
            Some(h) => {
                h(Teardown::Sandbox {
                    project: name.into(),
                    sandbox: f.sandbox.clone(),
                    shared,
                    tickets: f.ticket_ids.clone(),
                })
                .await
            }
            None => Err(RUNNER_OFF.into()),
        };
        s.end(r).await?;

        let s = step(RemovalStep::Secret);
        s.begin().await?;
        let r = match (&f.secret, &f.secret_shared_with, &self.inner.github) {
            (Some(secret), None, Some(hooks)) => {
                let (store, secret) = (hooks.store.clone(), secret.clone());
                blocking(move || store.remove(&secret))
                    .await
                    .unwrap_or_else(|e| Err(e.to_string()))
            }
            _ => Ok(()),
        };
        s.end(r).await?;

        let s = step(RemovalStep::Files);
        s.begin().await?;
        let mut left: Vec<String> = vec![];
        match self.teardown() {
            Some(h) => {
                if let Err(e) = h(Teardown::Forget {
                    project: name.into(),
                    sandbox: f.sandbox.clone(),
                    shared,
                })
                .await
                {
                    left.push(e);
                }
            }
            None => left.push(format!("the runner's data ({RUNNER_OFF})")),
        }
        let (i, n) = (self.inner.clone(), name.to_string());
        let r = blocking(move || {
            let mut left = crate::transcripts::Transcripts::new(&i.home).remove_project(&n);
            if let Err(e) = i.store.remove_project(&n) {
                eprintln!("millhouse: removing {n}: tickets: {e}");
                left.push(format!("tickets/{n}"));
            }
            if let Err(e) = crate::github_token::forget_stored(&i.home, &n) {
                eprintln!("millhouse: removing {n}: github-tokens.toml: {e}");
                left.push(crate::github_token::TOKENS_FILE.to_string());
            }
            left
        })
        .await;
        match r {
            Ok(l) => left.extend(l),
            Err(e) => left.push(e.to_string()),
        }
        if !left.is_empty() {
            s.end(Err(format!("could not delete: {}", left.join(", "))))
                .await?;
        }
        // An add of the name waits until the project file and the marker are both gone.
        let guard = self.inner.lock.lock().await;
        let (dir, n) = (self.inner.dir.clone(), name.to_string());
        let r = blocking(move || {
            match std::fs::remove_file(dir.join(format!("{n}.toml"))) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => {
                    eprintln!("millhouse: removing {n}: project file: {e}");
                    return Err(format!("could not delete: projects/{n}.toml"));
                }
            }
            clear_removing(&dir, &n).map_err(|e| {
                eprintln!("millhouse: removing {n}: marker: {e}");
                format!("could not delete: projects/{n}.removing")
            })
        })
        .await
        .unwrap_or_else(|e| Err(e.to_string()));
        s.end(r).await?;
        drop(guard);
        self.changed();
        Ok(Removed {
            project: name.to_string(),
            done,
        })
    }

    /// Finishes a removal that deleted the project file but not its marker (it stopped
    /// between the two): the marker goes. Answers `Removed` with nothing listed as done.
    async fn clear_leftover(&self, name: &str, confirm: &str) -> Result<Removed, ProjectError> {
        if confirm != name {
            return Err(ProjectError::Invalid(format!(
                "confirm must be exactly the project name {name}"
            )));
        }
        let _guard = self.inner.lock.lock().await;
        if self
            .inner
            .removals
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .keys()
            .any(|k| k.eq_ignore_ascii_case(name))
        {
            return Err(ProjectError::Removing(format!(
                "a removal of {name} is already running"
            )));
        }
        let (dir, n) = (self.inner.dir.clone(), name.to_string());
        let cleared = blocking(move || clear_leftover_marker(&dir, &n))
            .await?
            .map_err(|e| ProjectError::RemoveFailed {
                step: RemovalStep::Files,
                reason: format!("could not delete: projects/{name}.removing ({})", e.kind()),
            })?;
        if !cleared {
            return Err(ProjectError::NotFound(format!("no project {name}")));
        }
        self.changed();
        Ok(Removed {
            project: name.to_string(),
            done: vec![],
        })
    }

    /// The runner's teardown hook; `None` while the runner is not running.
    fn teardown(&self) -> Option<crate::runner_state::ProjectTeardown> {
        self.inner
            .runner
            .as_ref()
            .and_then(|r| r.project_teardown())
    }

    /// `text` with millhouse's folders named relative to their root (`shares/...`, the
    /// home's files by their own name), as error text a client may see.
    fn scrub(&self, text: &str) -> String {
        let mut roots: Vec<(String, &str)> = vec![];
        if let Some(s) = self.inner.shares.to_str() {
            roots.push((s.to_string(), "shares"));
        }
        if let Some(h) = self.inner.home.to_str() {
            roots.push((format!("{h}/"), ""));
            roots.push((h.to_string(), "."));
        }
        crate::scrub::scrub_paths(text, &roots)
    }
}

/// One step of a removal: its marker is written before it runs and again, with the
/// reason, when it fails.
struct Step<'a> {
    projects: &'a Projects,
    name: &'a str,
    step: RemovalStep,
    started_at: OffsetDateTime,
}

impl Step<'_> {
    async fn write(&self, error: Option<String>) -> std::io::Result<()> {
        let (dir, name) = (self.projects.inner.dir.clone(), self.name.to_string());
        let m = RemovingMark {
            step: self.step,
            error,
            started_at: self.started_at,
        };
        blocking(move || write_removing(&dir, &name, &m))
            .await
            .unwrap_or_else(|e| Err(std::io::Error::other(e.to_string())))
    }

    /// Marks the project at this step and says so.
    async fn begin(&self) -> Result<(), ProjectError> {
        self.projects
            .inner
            .removals
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(self.name.to_string(), self.step);
        let r = self.write(None).await;
        self.projects.changed();
        r.map_err(|e| {
            eprintln!("millhouse: removing {}: marker: {e}", self.name);
            ProjectError::RemoveFailed {
                step: self.step,
                reason: format!("could not write projects/{}.removing", self.name),
            }
        })
    }

    /// `r` of this step: a failure is written into the marker and answered.
    async fn end(&self, r: Result<(), String>) -> Result<(), ProjectError> {
        match r {
            Ok(()) => Ok(()),
            Err(reason) => Err(self.fail(reason).await),
        }
    }

    /// This step failed for `reason`: written into the marker, and the answer.
    async fn fail(&self, reason: String) -> ProjectError {
        let reason = self.projects.scrub(&reason);
        if let Err(e) = self.write(Some(reason.clone())).await {
            eprintln!("millhouse: removing {}: marker: {e}", self.name);
        }
        self.projects.changed();
        ProjectError::RemoveFailed {
            step: self.step,
            reason,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ticket::Context;
    use std::time::{Duration, Instant};

    fn bob() -> Facts {
        Facts {
            project: "bob".into(),
            context: Context::Personal,
            tickets: 12,
            ticket_ids: vec![],
            running: 2,
            sandbox: "mh-p-bob".into(),
            sandbox_shared_with: None,
            repo_url: Some("https://github.com/Guilospanck/bob.git".into()),
            secret: Some("BOB_GITHUB_TOKEN".into()),
            secret_stored: true,
            secret_shared_with: None,
            has_runs: true,
            next_number: 13,
            unfinished: None,
        }
    }

    #[test]
    fn the_client_wait_outlasts_the_servers_bound() {
        let bound = crate::runner::PROJECT_STOP_WAIT
            + crate::osh::CALL_TIMEOUT * SANDBOX_CALLS_COVERED
            + crate::github_token::SECRET_LIMIT;
        assert!(removal_wait() > bound, "{:?}", removal_wait());
    }

    #[test]
    fn the_timeout_note_says_it_may_still_be_finishing() {
        let m = removal_timeout_note("bob");
        assert!(m.contains("may still be finishing"), "{m}");
        assert!(m.contains("millhouse project list"), "{m}");
        assert!(m.contains("run the removal again"), "{m}");
    }

    #[test]
    fn lines_match_the_spec_example() {
        let (deletes, keeps) = lines(&bob());
        assert_eq!(
            deletes,
            [
                "12 tickets and their attachments",
                "2 running agents are stopped",
                "the sandbox mh-p-bob and everything in it",
                "saved runs and transcripts",
                "osh's copy of the GitHub token BOB_GITHUB_TOKEN",
            ]
        );
        assert_eq!(
            keeps,
            [
                "the GitHub repo https://github.com/Guilospanck/bob.git",
                REVOKE_LINE,
                "the ticket number counter (a new bob project continues at T-0013)",
            ]
        );
    }

    #[test]
    fn lines_leave_out_what_does_not_exist() {
        let f = Facts {
            tickets: 0,
            running: 0,
            has_runs: false,
            secret_stored: false,
            ..bob()
        };
        let (deletes, keeps) = lines(&f);
        assert_eq!(deletes, ["the sandbox mh-p-bob and everything in it"]);
        assert_eq!(
            keeps,
            [
                "the GitHub repo https://github.com/Guilospanck/bob.git",
                "the ticket number counter (a new bob project continues at T-0013)",
            ]
        );
        let f = Facts {
            tickets: 1,
            running: 1,
            ..bob()
        };
        let (deletes, _) = lines(&f);
        assert_eq!(deletes[0], "1 ticket and its attachments");
        assert_eq!(deletes[1], "1 running agent is stopped");
        let f = Facts {
            repo_url: Some("https://git.example.com/bob.git".into()),
            ..bob()
        };
        assert_eq!(lines(&f).1[0], "the repo https://git.example.com/bob.git");
        let f = Facts {
            repo_url: None,
            secret: None,
            secret_stored: false,
            ..bob()
        };
        assert_eq!(
            lines(&f).1,
            ["the ticket number counter (a new bob project continues at T-0013)"]
        );
    }

    #[test]
    fn shared_sandbox_and_secret_are_kept_with_who_uses_them() {
        let f = Facts {
            project: "a.b".into(),
            sandbox: "mh-p-a-b".into(),
            sandbox_shared_with: Some("a_b".into()),
            repo_url: Some("https://github.com/acme/x.git".into()),
            secret: Some("X_GITHUB_TOKEN".into()),
            secret_stored: true,
            secret_shared_with: Some("x2".into()),
            ..bob()
        };
        let (deletes, keeps) = lines(&f);
        assert!(
            !deletes
                .iter()
                .any(|l| l.contains("sandbox") || l.contains("GitHub token")),
            "{deletes:?}"
        );
        assert_eq!(
            keeps,
            [
                "the GitHub repo https://github.com/acme/x.git",
                "the sandbox mh-p-a-b is kept: project a_b uses it too",
                "osh's copy of the GitHub token X_GITHUB_TOKEN is kept: project x2 uses it too",
                REVOKE_LINE,
                "the ticket number counter (a new a.b project continues at T-0013)",
            ]
        );
    }

    #[test]
    fn codes_are_one_time_and_expire() {
        let t0 = Instant::now();
        let mut c = ConfirmCodes::default();

        let code = c.issue("bob", t0).unwrap();
        assert_eq!(code.len(), 8);
        assert!(
            code.bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)),
            "{code}"
        );
        assert!(c.take("bob", &code, t0));
        assert!(!c.take("bob", &code, t0));

        let code = c.issue("bob", t0).unwrap();
        assert!(!c.take("bob", "wrong", t0));
        assert!(!c.take("bob", &code, t0), "the wrong try spent it");

        let c1 = c.issue("bob", t0).unwrap();
        let _c2 = c.issue("bob", t0).unwrap();
        assert!(!c.take("bob", &c1, t0), "a newer preview replaced it");
        let c2 = c.issue("bob", t0).unwrap();
        assert!(c.take("bob", &c2, t0));

        let code = c.issue("bob", t0).unwrap();
        assert!(!c.take("ann", &code, t0), "tied to its project");
        assert!(!c.take("bob", &code, t0 + CODE_LIFE), "expired");

        let code = c.issue("bob", t0).unwrap();
        assert!(c.take("bob", &code, t0 + CODE_LIFE - Duration::from_secs(1)));
    }
}
