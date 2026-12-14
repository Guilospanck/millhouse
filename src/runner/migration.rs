//! The migration with a copy (`build and move`, see "The migration" in the toolchains
//! design): a sandbox's home moves into a new sandbox of the same name made from a new
//! image, and the sandbox's runs go on where they were.
//!
//! The unit is the sandbox. A marker `migrations/<sandbox>.toml` in millhouse's home is
//! written before anything else and again after each step, with the step finished, so a
//! restart goes on from there: it never deletes twice, and it never loses the archive (the
//! only copy of the home between the delete and a matched import). While the marker
//! exists the tick admits no ticket of the sandbox's projects, a run stops between steps
//! (parked: record kept, status unchanged) or, before its first step, goes back to
//! `queued` at the sandbox's apply lock, the done cleanup and the agent setup refresh skip
//! the sandbox, and a removal of one of its projects is refused.
//!
//! Steps (each marked when done): build the image; under the apply lock, park every run
//! and close every tmux session; export the home (osh proves the archive); delete the
//! sandbox (a delete that timed out waits until osh no longer lists it); create it from
//! the new image; import the archive (osh proves the manifest; the archive is kept);
//! once `imported` is on record, osh removes the archive on this computer
//! (`transfer_remove`) and the agent setup goes in; then, without the lock, the image
//! written into the project files, the marker removed, the parked runs resumed and the
//! waiting tickets queued again. An import or removal osh may still be working on (no
//! answer in time, osh gone, a transfer under way) keeps the marker at its step and
//! resumes nothing.
//!
//! A failure before the delete ends the move: nothing was deleted, so the marker goes, an
//! archive osh made is removed, and the parked runs go on in the old sandbox. A failure from the delete on keeps the
//! marker (with the reason) and the archive; the box says so and confirming `build and
//! move` again goes on from the step reached. Nothing in here deletes a sandbox once the
//! marker says it was deleted.

use super::{End, Runner, lock, waits_for_answer};
use crate::osh::{OshError, OshTransport, SandboxDeleted, transfer_running};
use crate::runner_state::{ImageStep, ImageWork};
use crate::store::StoreError;
use crate::ticket::{Context, Status, Ticket};
use crate::ticket_id::TicketId;
use serde::{Deserialize, Serialize};
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::Duration;
use time::OffsetDateTime;
use tokio::time::Instant;

/// The folder under millhouse's home with one marker per sandbox being moved.
pub const MIGRATIONS_DIR: &str = "migrations";
/// How long a move waits for osh to stop listing a sandbox whose delete timed out.
pub const GONE_WAIT: Duration = Duration::from_secs(10 * 60);
/// How often it looks.
pub const GONE_POLL: Duration = Duration::from_secs(5);
/// The answer of the image box that moves the data.
pub const ANSWER: &str = "build and move";

/// The last step of a move that is done.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MoveStep {
    /// The marker is written: from now on no run of the sandbox starts.
    Begun,
    Built,
    /// Every run of the sandbox is parked and its tmux sessions are closed.
    Parked,
    /// The archive and its manifest are recorded: from now on the sandbox may go.
    Exported,
    Deleted,
    Recreated,
    /// The manifest matched in the new sandbox: the archive is no longer needed.
    Imported,
}

impl MoveStep {
    /// What is done once this step is.
    pub fn label(self) -> &'static str {
        match self {
            MoveStep::Begun => "it began",
            MoveStep::Built => "the image was built",
            MoveStep::Parked => "the agents were stopped",
            MoveStep::Exported => "the home was archived on this computer",
            MoveStep::Deleted => "the old sandbox was deleted",
            MoveStep::Recreated => "the new sandbox was created",
            MoveStep::Imported => "the home was unpacked and checked",
        }
    }
}

/// A move's marker, `migrations/<sandbox>.toml`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MoveMarker {
    pub sandbox: String,
    /// The project whose image box confirmed it.
    pub project: String,
    /// Every project of the sandbox when it began (two only for a slug collision).
    pub projects: Vec<String>,
    pub context: Context,
    /// The image's name (`mh-tc-<8 hex>`), its tag, the Dockerfile and its checks.
    pub image: String,
    pub tag: String,
    pub dockerfile: String,
    pub verify: Vec<String>,
    /// The toolchains the image holds.
    pub ids: Vec<String>,
    pub step: MoveStep,
    /// The tickets whose runs were parked (shown; the records of the sandbox are resumed).
    #[serde(default)]
    pub parked: Vec<String>,
    /// From `Exported` on: the archive on this computer and its manifest (osh's proof).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archive: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manifest: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub files: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bytes: Option<u64>,
    /// Whether this move has sent its create (a sandbox osh then lists may be its own).
    #[serde(default)]
    pub create_sent: bool,
    /// Why the last try stopped.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(with = "time::serde::rfc3339")]
    pub started_at: OffsetDateTime,
}

/// The refusal for work in a sandbox that is being moved.
pub fn being_moved(sandbox: &str) -> String {
    format!("{sandbox} is being moved to a new image (build and move); try again once it is back")
}

static MOVE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Held while a move's first marker is written after the check that no project of its
/// sandbox is being removed, and while a removal's marker is written after the check that
/// its sandbox has no move marker: the two never both begin. Never held across `.await`.
pub(crate) fn move_lock() -> std::sync::MutexGuard<'static, ()> {
    MOVE_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Agent setup refreshes (`Projects::refresh_agent_setup`) running now, by sandbox.
static SETUP_OPS: std::sync::Mutex<std::collections::BTreeMap<String, usize>> =
    std::sync::Mutex::new(std::collections::BTreeMap::new());

fn setup_ops() -> std::sync::MutexGuard<'static, std::collections::BTreeMap<String, usize>> {
    SETUP_OPS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// An agent setup refresh under way in a sandbox, counted until it drops.
pub struct SetupOp {
    sandbox: String,
}

impl Drop for SetupOp {
    fn drop(&mut self) {
        let mut ops = setup_ops();
        if let Some(n) = ops.get_mut(&self.sandbox) {
            *n = n.saturating_sub(1);
            if *n == 0 {
                ops.remove(&self.sandbox);
            }
        }
    }
}

/// Counts an agent setup refresh of `sandbox` until the guard drops; `Err` (the refusal)
/// when the sandbox has a move marker. The check and the count are under [`move_lock`],
/// which a move holds while it writes its first marker, and a move waits for the count to
/// reach zero before it closes the sessions: no refresh writes into a home being archived.
pub fn setup_op(home: &Path, sandbox: &str) -> Result<SetupOp, String> {
    let _g = move_lock();
    if has_marker(home, sandbox) {
        return Err(being_moved(sandbox));
    }
    *setup_ops().entry(sandbox.to_string()).or_default() += 1;
    Ok(SetupOp {
        sandbox: sandbox.to_string(),
    })
}

/// How many agent setup refreshes run in `sandbox` now.
fn setup_ops_in(sandbox: &str) -> usize {
    setup_ops().get(sandbox).copied().unwrap_or(0)
}

fn valid_sandbox(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// `<home>/migrations/<sandbox>.toml`.
pub fn marker_path(home: &Path, sandbox: &str) -> PathBuf {
    home.join(MIGRATIONS_DIR).join(format!("{sandbox}.toml"))
}

/// Whether sandbox `sandbox` has a move marker (one that cannot be read counts).
pub fn has_marker(home: &Path, sandbox: &str) -> bool {
    valid_sandbox(sandbox) && std::fs::symlink_metadata(marker_path(home, sandbox)).is_ok()
}

/// The marker of `sandbox`: `None` when there is none; an error when it cannot be read
/// or parsed (never taken as "no move": the archive may be the only copy).
pub fn read_marker(home: &Path, sandbox: &str) -> io::Result<Option<MoveMarker>> {
    if !valid_sandbox(sandbox) {
        return Ok(None);
    }
    match std::fs::read_to_string(marker_path(home, sandbox)) {
        Ok(text) => toml::from_str(&text)
            .map(Some)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.message().to_string())),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// Writes `m` whole (a new file synced, renamed over the old one, the folder synced), so a
/// crash leaves either the old marker or the new one. Folder 0700, file 0600.
pub fn write_marker(home: &Path, m: &MoveMarker) -> io::Result<()> {
    if !valid_sandbox(&m.sandbox) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid sandbox name",
        ));
    }
    let dir = home.join(MIGRATIONS_DIR);
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&dir)?;
    let text = toml::to_string(m).map_err(io::Error::other)?;
    let tmp = dir.join(format!(".{}.toml.tmp.{}", m.sandbox, std::process::id()));
    let r = (|| {
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&tmp)?;
        f.write_all(text.as_bytes())?;
        f.sync_all()?;
        std::fs::rename(&tmp, marker_path(home, &m.sandbox))?;
        std::fs::File::open(&dir)?.sync_all()
    })();
    if r.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    r
}

/// Removes `sandbox`'s marker (none is done).
pub fn remove_marker(home: &Path, sandbox: &str) -> io::Result<()> {
    match std::fs::remove_file(marker_path(home, sandbox)) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    std::fs::File::open(home.join(MIGRATIONS_DIR)).and_then(|d| d.sync_all())
}

/// The sandboxes with a marker in `home`, by file name.
pub fn marked(home: &Path) -> Vec<String> {
    let Ok(rd) = std::fs::read_dir(home.join(MIGRATIONS_DIR)) else {
        return vec![];
    };
    let mut v: Vec<String> = rd
        .filter_map(|e| e.ok())
        .filter_map(|e| {
            e.file_name()
                .to_str()?
                .strip_suffix(".toml")
                .filter(|s| valid_sandbox(s))
                .map(String::from)
        })
        .collect();
    v.sort();
    v
}

/// The work step that comes after `done`.
fn next_step(done: MoveStep) -> ImageStep {
    match done {
        MoveStep::Begun => ImageStep::Build,
        MoveStep::Built => ImageStep::Park,
        MoveStep::Parked => ImageStep::Export,
        MoveStep::Exported => ImageStep::Delete,
        MoveStep::Deleted => ImageStep::Recreate,
        MoveStep::Recreated => ImageStep::Import,
        MoveStep::Imported => ImageStep::Write,
    }
}

/// A session start, hand-back, message or pasted image under way in a sandbox.
pub(super) struct SandboxOp {
    ops: std::sync::Arc<std::sync::Mutex<std::collections::HashMap<String, usize>>>,
    sandbox: String,
}

impl Drop for SandboxOp {
    fn drop(&mut self) {
        let mut ops = lock(&self.ops);
        if let Some(n) = ops.get_mut(&self.sandbox) {
            *n = n.saturating_sub(1);
            if *n == 0 {
                ops.remove(&self.sandbox);
            }
        }
    }
}

/// osh may still be working on a call that failed this way: it did not answer in time,
/// went away, or a transfer of the sandbox (maybe that call's own) is under way.
fn may_still_work(e: &OshError) -> bool {
    matches!(e, OshError::TimedOut(_) | OshError::Unreachable(_)) || transfer_running(e)
}

/// How a move's try stopped.
enum Stop {
    /// Before anything was deleted: the move ends, the runs go on in the old sandbox.
    Before(ImageStep, String),
    /// From the delete on: the marker and the archive are kept for a retry.
    Kept(ImageStep, String),
}

impl<T: OshTransport> Runner<T> {
    /// Millhouse's home (the projects folder's parent), where the markers live.
    pub(super) fn home(&self) -> Option<PathBuf> {
        self.inner
            .projects_dir
            .as_deref()
            .and_then(Path::parent)
            .map(Path::to_path_buf)
    }

    /// Whether sandbox `sandbox` is being moved.
    pub(super) fn moving(&self, sandbox: &str) -> bool {
        lock(&self.inner.moving).contains(sandbox)
    }

    /// The sandbox of ticket `t`'s project, when it is being moved.
    pub(super) fn moving_ticket(&self, t: &Ticket) -> bool {
        if lock(&self.inner.moving).is_empty() {
            return false;
        }
        t.project
            .as_deref()
            .map(str::trim)
            .filter(|p| !p.is_empty())
            .and_then(|p| self.project_file(p).ok())
            .is_some_and(|(n, f)| self.moving(&super::sandbox_name(f.context, &n)))
    }

    /// The sandbox of ticket `id` (its record's, else its project's), when it is being
    /// moved.
    pub(super) fn moving_sandbox_of(&self, id: &str) -> Option<String> {
        if lock(&self.inner.moving).is_empty() {
            return None;
        }
        if let Some(r) = self.inner.state.get(id)
            && self.moving(&r.sandbox)
        {
            return Some(r.sandbox);
        }
        let t = id.parse::<TicketId>().ok()?;
        let (n, f) = self.project_file(&t.project).ok()?;
        let s = super::sandbox_name(f.context, &n);
        self.moving(&s).then_some(s)
    }

    /// The sandbox of ticket `id`: its record's, else its project's.
    fn sandbox_of_ticket(&self, id: &str) -> Option<String> {
        if let Some(r) = self.inner.state.get(id) {
            return Some(r.sandbox);
        }
        let t = id.parse::<TicketId>().ok()?;
        let (n, f) = self.project_file(&t.project).ok()?;
        Some(super::sandbox_name(f.context, &n))
    }

    /// Counts a session start, hand-back, message or pasted image of ticket `id` as a
    /// user of its sandbox until the guard drops; `Err(sandbox)` when it is being moved.
    /// The check and the count are under the `moving` lock a move takes to mark the
    /// sandbox, and the move waits for the count to reach zero before it closes the
    /// sessions: no session started here outlives `tmux kill-server`.
    pub(super) fn sandbox_op(&self, id: &str) -> Result<Option<SandboxOp>, String> {
        let Some(sandbox) = self.sandbox_of_ticket(id) else {
            return Ok(None);
        };
        let moving = lock(&self.inner.moving);
        if moving.contains(&sandbox) {
            return Err(sandbox);
        }
        *lock(&self.inner.sandbox_ops)
            .entry(sandbox.clone())
            .or_default() += 1;
        drop(moving);
        Ok(Some(SandboxOp {
            ops: self.inner.sandbox_ops.clone(),
            sandbox,
        }))
    }

    fn ops_in(&self, sandbox: &str) -> usize {
        lock(&self.inner.sandbox_ops)
            .get(sandbox)
            .copied()
            .unwrap_or(0)
    }

    pub(super) fn moving_id(&self, id: &str) -> bool {
        self.moving_sandbox_of(id).is_some()
    }

    /// How a run of a sandbox being moved stops before a step: parked when it has a
    /// record to resume from, else back to `queued`.
    pub(super) fn park_end(&self, id: &str) -> End {
        if self.inner.state.get(id).is_some() {
            End::Parked
        } else {
            End::MoveRequeue
        }
    }

    /// How long a move waits for the sandbox's runs to stop (test support).
    #[doc(hidden)]
    pub fn set_move_wait(&self, wait: Duration) {
        *lock(&self.inner.move_wait) = wait;
    }

    /// How long, and how often, a move waits for osh to stop listing a sandbox whose
    /// delete timed out (test support).
    #[doc(hidden)]
    pub fn set_gone_wait(&self, wait: Duration, poll: Duration) {
        *lock(&self.inner.gone_wait) = (wait, poll);
    }

    /// The marker of `sandbox` (see [`read_marker`]).
    pub(super) fn move_marker(&self, sandbox: &str) -> io::Result<Option<MoveMarker>> {
        match self.home() {
            Some(h) => read_marker(&h, sandbox),
            None => Ok(None),
        }
    }

    /// At a start: every sandbox with a marker is marked moving before anything is
    /// resumed (`resume` then leaves its parked runs to the move); the sandboxes.
    pub(super) fn load_moves(&self) -> Vec<String> {
        let Some(home) = self.home() else {
            return vec![];
        };
        let all = marked(&home);
        lock(&self.inner.moving).extend(all.iter().cloned());
        all
    }

    fn work(
        &self,
        sandbox: &str,
        tag: &str,
        step: ImageStep,
        running: bool,
        error: Option<String>,
    ) {
        self.inner.status.set_image_work(
            sandbox,
            Some(ImageWork {
                sandbox: sandbox.to_string(),
                answer: ANSWER.into(),
                image: tag.to_string(),
                step,
                running,
                error,
            }),
        );
    }

    /// Writes `m` (with millhouse's folders scrubbed out of its error).
    async fn save_marker(&self, m: &MoveMarker) -> io::Result<()> {
        let home = self
            .home()
            .ok_or_else(|| io::Error::other("the runner has no home folder"))?;
        let m = m.clone();
        tokio::task::spawn_blocking(move || write_marker(&home, &m))
            .await
            .map_err(io::Error::other)?
    }

    /// Writes the first marker of a move, under [`move_lock`] after the check that no
    /// project of the sandbox is being removed; or why it did not.
    pub(super) async fn begin_marker(&self, m: &MoveMarker) -> Result<(), String> {
        let home = self.home().ok_or("the runner has no home folder")?;
        let dir = self
            .inner
            .projects_dir
            .clone()
            .ok_or("the runner has no projects folder")?;
        let m = m.clone();
        tokio::task::spawn_blocking(move || {
            let _g = move_lock();
            if let Some(p) = m
                .projects
                .iter()
                .find(|p| crate::projects::is_removing(&dir, p))
            {
                return Err(format!(
                    "project {p} is being removed: {} is not moved",
                    m.sandbox
                ));
            }
            if has_marker(&home, &m.sandbox) {
                return Err(format!("{} is being moved already", m.sandbox));
            }
            write_marker(&home, &m).map_err(|e| format!("cannot write its marker: {}", e.kind()))
        })
        .await
        .unwrap_or_else(|e| Err(format!("internal error: {e}")))
    }

    /// Runs (or goes on with) the move of `sandbox` from its marker, on a task of its own;
    /// `false` when one already runs.
    pub(super) fn spawn_move(&self, sandbox: String) -> bool {
        if !lock(&self.inner.imaging).insert(sandbox.clone()) {
            return false;
        }
        self.spawn_move_task(sandbox);
        true
    }

    /// [`Self::spawn_move`] once the `imaging` slot is held.
    fn spawn_move_task(&self, sandbox: String) {
        lock(&self.inner.moving).insert(sandbox.clone());
        let me = self.clone();
        let h = tokio::spawn(async move {
            me.run_move(&sandbox).await;
            lock(&me.inner.imaging).remove(&sandbox);
        });
        let mut tasks = lock(&self.inner.tasks);
        tasks.retain(|h| !h.is_finished());
        tasks.push(h);
    }

    async fn run_move(&self, sandbox: &str) {
        let mut m = match self.move_marker(sandbox) {
            Ok(Some(m)) => m,
            Ok(None) => {
                lock(&self.inner.moving).remove(sandbox);
                return;
            }
            Err(e) => {
                // Never guessed: the archive it names may be the only copy of the home.
                let why = format!(
                    "the move's marker migrations/{sandbox}.toml cannot be read ({e}); \
                     nothing is done until it is fixed or removed by hand"
                );
                eprintln!("millhouse: runner: {why}");
                self.work(sandbox, "", ImageStep::Park, false, Some(why));
                return;
            }
        };
        m.error = None;
        let r = self.move_steps(&mut m).await;
        match r {
            Ok(()) => {
                self.work(sandbox, &m.tag, ImageStep::Done, false, None);
            }
            Err(Stop::Before(step, why)) => {
                eprintln!(
                    "millhouse: runner: the move of {sandbox} stopped while {}: {why}",
                    step.label()
                );
                // Nothing was deleted: the sandbox is as it was, so the move ends and its
                // runs go on there. An archive osh made for it is not needed: removed, so
                // a new confirm (which makes its own) leaves none behind.
                if let (Some(a), Some(s)) = (m.archive.take(), m.manifest.take()) {
                    let _ = self.drop_archive(sandbox, &a, &s).await;
                }
                let gone = match self.home() {
                    Some(h) => {
                        let s = sandbox.to_string();
                        tokio::task::spawn_blocking(move || remove_marker(&h, &s))
                            .await
                            .map_err(io::Error::other)
                            .and_then(|r| r)
                    }
                    None => Ok(()),
                };
                let why = match gone {
                    Ok(()) => {
                        lock(&self.inner.moving).remove(sandbox);
                        self.resume_parked(&m).await;
                        format!("{why}; nothing was deleted and the agents go on in {sandbox}")
                    }
                    Err(e) => {
                        let _ = self.save_marker(&m).await;
                        format!(
                            "{why}; nothing was deleted, but its marker cannot be removed ({}): \
                             confirm build and move again",
                            e.kind()
                        )
                    }
                };
                let why = self.scrub_paths(&why);
                self.work(sandbox, &m.tag, step, false, Some(why));
            }
            Err(Stop::Kept(step, why)) => {
                let why = self.scrub_paths(&why);
                eprintln!(
                    "millhouse: runner: the move of {sandbox} stopped while {}: {why}",
                    step.label()
                );
                m.error = Some(why.clone());
                if let Err(e) = self.save_marker(&m).await {
                    eprintln!("millhouse: runner: {sandbox}: cannot save the move's marker: {e}");
                }
                let text = format!(
                    "runner: moving {sandbox} to the image {} stopped while {}: {why}. \
                     Its home is kept in an archive on this computer and the marker \
                     migrations/{sandbox}.toml keeps the step reached; nothing is deleted \
                     again. Open the image box (b in the toolchains box) and confirm build \
                     and move again to go on.",
                    m.tag,
                    step.label()
                );
                for id in self.move_tickets(&m).await {
                    self.comment(&id, &text).await;
                }
                self.work(sandbox, &m.tag, step, false, Some(why));
            }
        }
    }

    /// The tickets a move tells about itself: those parked and those waiting for the image.
    async fn move_tickets(&self, m: &MoveMarker) -> Vec<String> {
        let mut ids: Vec<String> = self
            .inner
            .state
            .all()
            .into_iter()
            .filter(|r| r.sandbox == m.sandbox)
            .map(|r| r.ticket)
            .collect();
        ids.extend(self.waiting_in(&m.projects).await);
        ids.sort();
        ids.dedup();
        ids
    }

    async fn move_steps(&self, m: &mut MoveMarker) -> Result<(), Stop> {
        let sandbox = m.sandbox.clone();
        if m.step < MoveStep::Built {
            self.work(&sandbox, &m.tag, ImageStep::Build, true, None);
            self.move_build(m)
                .await
                .map_err(|e| Stop::Before(ImageStep::Build, e))?;
            m.step = MoveStep::Built;
            self.save_marker(m).await.map_err(|e| {
                Stop::Before(ImageStep::Build, format!("cannot write its marker: {e}"))
            })?;
        }
        let applying = lock(&self.inner.applying)
            .entry(sandbox.clone())
            .or_default()
            .clone();
        let guard = applying.lock().await;
        let r = match self.move_under_lock(m).await {
            Ok(()) => self.after_import(m).await,
            e => e,
        };
        drop(guard);
        self.drop_apply_lock(&sandbox, applying);
        r?;
        self.move_finish(m).await
    }

    async fn move_build(&self, m: &MoveMarker) -> Result<(), String> {
        let built = self
            .inner
            .osh
            .image_built(&m.tag)
            .await
            .map_err(|e| self.scrub_paths(&e.to_string()))?;
        if built == Some(true) {
            return Ok(());
        }
        match self
            .inner
            .osh
            .image_build(&m.image, &m.dockerfile, &m.verify, false)
            .await
        {
            Ok(v) if v["built"].as_bool() == Some(true) => Ok(()),
            Ok(_) => Err(format!("osh's answer does not say {} was built", m.tag)),
            Err(OshError::TimedOut(_)) => Err(format!(
                "osh may still be working: it did not answer in time while building {}; \
                 confirm again later",
                m.tag
            )),
            Err(OshError::Refused(e)) if e.contains("is running") => Err(format!(
                "osh may still be working: a build of {} is running; confirm again once it ends",
                m.image
            )),
            Err(e) => Err(self.scrub_paths(&e.to_string())),
        }
    }

    /// Steps 2 to 5, under the sandbox's apply lock.
    async fn move_under_lock(&self, m: &mut MoveMarker) -> Result<(), Stop> {
        let sandbox = m.sandbox.clone();
        if m.step < MoveStep::Parked {
            self.work(&sandbox, &m.tag, ImageStep::Park, true, None);
            self.park_runs(m)
                .await
                .map_err(|e| Stop::Before(ImageStep::Park, e))?;
            m.parked = self
                .inner
                .state
                .all()
                .into_iter()
                .filter(|r| r.sandbox == sandbox)
                .map(|r| r.ticket)
                .collect();
            m.step = MoveStep::Parked;
            self.save_marker(m).await.map_err(|e| {
                Stop::Before(ImageStep::Park, format!("cannot write its marker: {e}"))
            })?;
        }
        if m.step < MoveStep::Exported {
            self.work(&sandbox, &m.tag, ImageStep::Export, true, None);
            let e = match self.inner.osh.sandbox_export(&sandbox).await {
                Ok(e) => e,
                Err(e) => {
                    let why = if matches!(e, OshError::TimedOut(_)) || transfer_running(&e) {
                        format!(
                            "osh may still be working on the archive of {sandbox} ({e}); an \
                             archive it finishes stays in osh's transfers folder; confirm \
                             build and move again later"
                        )
                    } else {
                        format!("osh could not archive {sandbox}: {e}")
                    };
                    return Err(Stop::Before(ImageStep::Export, why));
                }
            };
            if !e.workspace_in_home {
                // Named for the end of the move, which removes it.
                m.archive = Some(e.archive);
                m.manifest = Some(e.manifest);
                return Err(Stop::Before(
                    ImageStep::Export,
                    format!(
                        "the workspace of {sandbox} is outside its home and is not in the \
                         archive: it would be lost with the sandbox, so the move stops here"
                    ),
                ));
            }
            m.archive = Some(e.archive);
            m.manifest = Some(e.manifest);
            m.files = Some(e.files);
            m.bytes = Some(e.bytes);
            m.step = MoveStep::Exported;
            // The proof on disk before anything is deleted.
            self.save_marker(m).await.map_err(|err| {
                Stop::Before(
                    ImageStep::Export,
                    format!("cannot write its marker ({err})"),
                )
            })?;
        }
        let (archive, manifest) = match (&m.archive, &m.manifest) {
            (Some(a), Some(s)) if !a.is_empty() && !s.is_empty() => (a.clone(), s.clone()),
            // A marker past the export always has both; one that lacks them deletes nothing.
            _ => {
                return Err(Stop::Kept(
                    ImageStep::Delete,
                    "the marker names no archive and manifest; nothing is deleted".into(),
                ));
            }
        };
        if m.step < MoveStep::Deleted {
            self.work(&sandbox, &m.tag, ImageStep::Delete, true, None);
            self.move_delete(&sandbox)
                .await
                .map_err(|e| Stop::Kept(ImageStep::Delete, e))?;
            m.step = MoveStep::Deleted;
            self.save_marker(m).await.map_err(|e| {
                Stop::Kept(ImageStep::Delete, format!("cannot write its marker: {e}"))
            })?;
        }
        if m.step < MoveStep::Recreated {
            self.work(&sandbox, &m.tag, ImageStep::Recreate, true, None);
            self.move_create(m)
                .await
                .map_err(|e| Stop::Kept(ImageStep::Recreate, e))?;
            m.step = MoveStep::Recreated;
            self.save_marker(m).await.map_err(|e| {
                Stop::Kept(ImageStep::Recreate, format!("cannot write its marker: {e}"))
            })?;
        }
        if m.step < MoveStep::Imported {
            self.work(&sandbox, &m.tag, ImageStep::Import, true, None);
            // A retry after the create: the new sandbox may have gone meanwhile.
            if m.step == MoveStep::Recreated
                && let Ok(names) = self.inner.osh.sandbox_names().await
                && !names.iter().any(|n| n == &sandbox)
            {
                eprintln!("millhouse: runner: {sandbox} is gone before the import: created again");
                self.move_create(m)
                    .await
                    .map_err(|e| Stop::Kept(ImageStep::Recreate, e))?;
            }
            // The archive is kept by this import: it goes only once `imported` is on
            // record, so a lost reply or a stop here can always import again.
            match self
                .inner
                .osh
                .sandbox_import(&sandbox, &archive, &manifest, false)
                .await
            {
                Ok(_) => {}
                Err(e) => {
                    let why = if may_still_work(&e) {
                        format!("osh may still be unpacking the archive ({e})")
                    } else {
                        format!("the import failed: {e}")
                    };
                    return Err(Stop::Kept(ImageStep::Import, why));
                }
            }
            m.step = MoveStep::Imported;
            self.save_marker(m).await.map_err(|e| {
                Stop::Kept(ImageStep::Import, format!("cannot write its marker: {e}"))
            })?;
        }
        Ok(())
    }

    /// After `imported` is on record: osh removes the archive on this computer
    /// (`transfer_remove`: its SHA-256 checked, no sandbox work), then the owner's agent
    /// setup goes in (after the home, so the old home does not overwrite it). Both are
    /// repeated by a restart. A removal osh may still be working on (no answer in time,
    /// osh gone, a transfer of the sandbox under way, which may be an earlier import still
    /// unpacking) stops the move here: the marker stays at `imported` and no agent resumes
    /// until osh answers. Any other refusal is logged and the move goes on.
    async fn after_import(&self, m: &MoveMarker) -> Result<(), Stop> {
        let sandbox = &m.sandbox;
        if let (Some(archive), Some(manifest)) = (&m.archive, &m.manifest) {
            match self.drop_archive(sandbox, archive, manifest).await {
                Err(e) if may_still_work(&e) => {
                    return Err(Stop::Kept(
                        ImageStep::Import,
                        format!(
                            "osh may still be working in {sandbox} ({e}): the agents stay \
                             stopped until osh answers; confirm build and move again later"
                        ),
                    ));
                }
                _ => {}
            }
        }
        if let Some(setup) = &self.inner.agent_setup {
            lock(&self.inner.syncing).insert(sandbox.clone());
            let report = setup.sync(sandbox).await;
            lock(&self.inner.syncing).remove(sandbox);
            if let Some(text) = crate::agent_setup::notice(&report)
                && let Some(id) = m.parked.first()
            {
                self.comment(id, &text).await;
            }
        }
        Ok(())
    }

    /// osh removes the archive `archive` of `sandbox` (see `after_import`); every
    /// outcome but a removal is logged.
    async fn drop_archive(
        &self,
        sandbox: &str,
        archive: &str,
        manifest: &str,
    ) -> Result<(), OshError> {
        match self
            .inner
            .osh
            .transfer_remove(sandbox, archive, manifest)
            .await
        {
            Ok(true) => Ok(()),
            Ok(false) => {
                eprintln!("millhouse: runner: {sandbox}: the archive was gone already");
                Ok(())
            }
            Err(e) => {
                eprintln!(
                    "millhouse: runner: {sandbox}: the archive was not removed: {}",
                    self.scrub_paths(&e.to_string())
                );
                Err(e)
            }
        }
    }

    /// Parks every run of `m`'s projects (and stops their held-message typers, which see
    /// the marker), waits for their transcript saves, then closes every tmux session of
    /// the sandbox. Past the move's wait, the error names what still runs.
    async fn park_runs(&self, m: &MoveMarker) -> Result<(), String> {
        let since = Instant::now();
        let limit = *lock(&self.inner.move_wait);
        let every = self.inner.poll.min(Duration::from_millis(200));
        loop {
            let mut left: Vec<String> = m.projects.iter().flat_map(|p| self.runs_of(p)).collect();
            let ops = self.ops_in(&m.sandbox);
            if ops > 0 {
                left.push(format!("{ops} session start(s) or message(s)"));
            }
            let setups = setup_ops_in(&m.sandbox);
            if setups > 0 {
                left.push(format!("{setups} agent setup refresh(es)"));
            }
            if left.is_empty() {
                break;
            }
            if since.elapsed() >= limit {
                return Err(format!(
                    "{} still {} in {} after {} s (a command step, a transcript save or a \
                     held message): let {} finish, then confirm build and move again",
                    left.join(", "),
                    if left.len() == 1 { "runs" } else { "run" },
                    m.sandbox,
                    limit.as_secs(),
                    if left.len() == 1 { "it" } else { "them" },
                ));
            }
            tokio::time::sleep(every).await;
        }
        // Every session closes, an attached owner's too: nothing writes to the home while
        // it is archived.
        let argv: Vec<String> = ["tmux", "kill-server"].map(String::from).into();
        match self.inner.osh.exec_wait(&m.sandbox, &argv).await {
            Ok(r) if r.exit_code == 0 => Ok(()),
            // No tmux server ran: nothing to close.
            Ok(r)
                if r.exit_code == 1
                    && (r.stderr.contains("no server running")
                        || r.stderr.contains("error connecting")) =>
            {
                Ok(())
            }
            Ok(r) => Err(self.scrub_paths(&format!(
                "the sessions of {} could not be closed (tmux exit {}): {}",
                m.sandbox,
                r.exit_code,
                r.stderr.trim()
            ))),
            Err(OshError::Refused(e)) if e.contains("no sandbox named") => Ok(()),
            Err(e) => Err(self.scrub_paths(&format!(
                "the sessions of {} could not be closed: {e}",
                m.sandbox
            ))),
        }
    }

    /// Deletes `sandbox`; a delete osh may still finish (timed out, or osh went away) is
    /// done once osh no longer lists the sandbox, within the gone wait.
    async fn move_delete(&self, sandbox: &str) -> Result<(), String> {
        let err = match self.inner.osh.sandbox_delete(sandbox).await {
            Ok(SandboxDeleted::Deleted | SandboxDeleted::AlreadyGone) => return Ok(()),
            Err(e @ (OshError::TimedOut(_) | OshError::Unreachable(_))) => e,
            Err(e) => {
                return Err(self.scrub_paths(&format!(
                    "osh could not delete the sandbox {sandbox}: {e}; its home is kept in \
                     the archive"
                )));
            }
        };
        let (wait, poll) = *lock(&self.inner.gone_wait);
        let since = Instant::now();
        loop {
            if let Ok(names) = self.inner.osh.sandbox_names().await
                && !names.iter().any(|n| n == sandbox)
            {
                return Ok(());
            }
            if since.elapsed() >= wait {
                return Err(self.scrub_paths(&format!(
                    "osh may still be deleting {sandbox} ({err}), and still lists it after {} \
                     s; confirm build and move again later",
                    wait.as_secs()
                )));
            }
            tokio::time::sleep(poll.min(wait.saturating_sub(since.elapsed()))).await;
        }
    }

    /// Creates the sandbox as a run does (providers, groups, the repo grant and the share),
    /// from the new image. One that exists already (created by an earlier try) is kept.
    async fn move_create(&self, m: &mut MoveMarker) -> Result<(), String> {
        let ctx = self
            .inner
            .cfg
            .context(m.context)
            .ok_or_else(|| format!("no [contexts.{}] in config", super::context_name(m.context)))?
            .clone();
        let (project, file) = self.project_file(&m.project)?;
        let repo_url = Self::repo_url(&ctx, &project, file.repo_url)?;
        let mut needs = self.sandbox_needs(&m.sandbox);
        needs.image = Some(m.tag.clone());
        let mut spec = Self::sandbox_spec(&m.sandbox, &ctx, &repo_url, &needs);
        if let Some(share) = self.share_dir(&m.sandbox) {
            spec["share"] = serde_json::json!({ "path": share.to_string_lossy(), "rw": false });
        }
        // On record before the call: a sandbox osh lists after it may be this move's own.
        let sent_before = m.create_sent;
        if !sent_before {
            m.create_sent = true;
            self.save_marker(m)
                .await
                .map_err(|e| format!("cannot write its marker: {e}"))?;
        }
        match self.inner.osh.create_sandbox(spec).await {
            Ok(v) if v["action"] == "created" => Ok(()),
            Ok(v) if v["action"] == "unchanged" && sent_before => Ok(()),
            Ok(v) if v["action"] == "unchanged" => Err(format!(
                "osh says {} exists already, but this move has not created it: it may be the \
                 old sandbox, from the old image; check osh's sandbox list (delete it there if \
                 it is the old one: its home is in the archive), then confirm build and move \
                 again",
                m.sandbox
            )),
            Ok(_) => Err(format!(
                "osh's answer does not say {} was created",
                m.sandbox
            )),
            Err(e @ (OshError::TimedOut(_) | OshError::Unreachable(_))) => {
                // osh may still be creating it: wait until it is ready.
                let (wait, poll) = *lock(&self.inner.gone_wait);
                let since = Instant::now();
                loop {
                    if let Ok(list) = self.inner.osh.sandboxes().await
                        && list.iter().any(|s| s.name == m.sandbox && s.ready())
                    {
                        return Ok(());
                    }
                    if since.elapsed() >= wait {
                        return Err(self.scrub_paths(&format!(
                            "osh may still be creating {} ({e}); confirm build and move again \
                             later",
                            m.sandbox
                        )));
                    }
                    tokio::time::sleep(poll.min(wait.saturating_sub(since.elapsed()))).await;
                }
            }
            Err(e) => Err(self.scrub_paths(&format!(
                "osh could not create {} from {}: {e}",
                m.sandbox, m.tag
            ))),
        }
    }

    /// Step 6: the image into every project file, the marker removed, the parked runs
    /// resumed, the waiting tickets queued again.
    async fn move_finish(&self, m: &mut MoveMarker) -> Result<(), Stop> {
        let sandbox = m.sandbox.clone();
        self.work(&sandbox, &m.tag, ImageStep::Write, true, None);
        let dir = self.inner.projects_dir.clone().ok_or(Stop::Kept(
            ImageStep::Write,
            "the runner has no projects folder".into(),
        ))?;
        let mut failed = vec![];
        for p in &m.projects {
            let (d, p2, tag) = (dir.clone(), p.clone(), m.tag.clone());
            let r = tokio::task::spawn_blocking(move || crate::projects::set_image(&d, &p2, &tag))
                .await
                .unwrap_or_else(|e| Err(format!("internal error: {e}")));
            if let Err(e) = r {
                // A project removed meanwhile (the removal was refused) or gone by hand.
                eprintln!("millhouse: runner: cannot write the image of {p}: {e}");
                failed.push(p.clone());
            }
        }
        if failed.len() == m.projects.len() {
            return Err(Stop::Kept(
                ImageStep::Write,
                format!(
                    "could not write the image into the project file of {}; confirm build and \
                     move again",
                    failed.join(", ")
                ),
            ));
        }
        crate::toolchains::ready::forget(&sandbox);
        self.work(&sandbox, &m.tag, ImageStep::Resume, true, None);
        let home = self
            .home()
            .ok_or(Stop::Kept(ImageStep::Resume, "no home folder".into()))?;
        let s = sandbox.clone();
        tokio::task::spawn_blocking(move || remove_marker(&home, &s))
            .await
            .map_err(io::Error::other)
            .and_then(|r| r)
            .map_err(|e| {
                Stop::Kept(
                    ImageStep::Resume,
                    format!(
                        "cannot remove its marker: {}; confirm build and move again",
                        e.kind()
                    ),
                )
            })?;
        lock(&self.inner.moving).remove(&sandbox);
        let resumed = self.resume_parked(m).await;
        self.work(&sandbox, &m.tag, ImageStep::Requeue, true, None);
        let queued = self.requeue_in(&m.projects).await;
        let text = format!(
            "runner: {sandbox} moved to the image {}; its home came along and the run goes on \
             where it was",
            m.tag
        );
        for id in &resumed {
            self.comment(id, &text).await;
        }
        eprintln!(
            "millhouse: runner: {sandbox} moved to {}; resumed: {}; queued again: {}",
            m.tag,
            resumed.join(", "),
            queued.join(", ")
        );
        Ok(())
    }

    /// Resumes the parked runs of `m`'s sandbox (its run records) as a restart would, and
    /// the held-message typers of its tickets. Their records were saved before a step
    /// started, in a prompt step or waiting for an answer, so none follows a job lost with
    /// the old sandbox. Returns the tickets resumed.
    async fn resume_parked(&self, m: &MoveMarker) -> Vec<String> {
        let max = self.inner.cfg.runner.limit();
        let mut resumed = vec![];
        for rec in self.inner.state.all() {
            if rec.sandbox != m.sandbox || lock(&self.inner.running).contains(&rec.ticket) {
                continue;
            }
            let id = rec.ticket.clone();
            let id2 = id.clone();
            let t = match self.with_store(move |s| s.get(&id2)).await {
                Ok(t) => t,
                // Unreadable for now: kept for the next start.
                Err(StoreError::Io(e)) => {
                    eprintln!("millhouse: runner: {id}: cannot resume: {e}");
                    continue;
                }
                Err(_) => {
                    self.forget(&id).await;
                    continue;
                }
            };
            let live = t.status == Status::Working
                || (t.status == Status::NeedsYou && waits_for_answer(&rec));
            if !live || self.removing_ticket(&t) {
                self.forget(&id).await;
                continue;
            }
            if !lock(&self.inner.running).insert(id.clone()) {
                continue;
            }
            if waits_for_answer(&rec) {
                lock(&self.inner.waiting).insert(id.clone());
            } else {
                let mut admitted = lock(&self.inner.admitted);
                if admitted.len() < max {
                    admitted.insert(id.clone());
                }
            }
            let context = self.ticket_context(&t);
            self.spawn_run(id.clone(), move |me, _| async move {
                me.resume_ticket(rec, context).await
            });
            resumed.push(id);
        }
        for (id, t) in self.inner.state.tickets() {
            let ours = id
                .parse::<TicketId>()
                .is_ok_and(|t| m.projects.contains(&t.project));
            if ours
                && !t.queue.is_empty()
                && t.start.is_none()
                && t.session.as_ref().is_some_and(|k| k.started)
                && !lock(&self.inner.running).contains(&id)
            {
                self.spawn_held_typer(&id);
            }
        }
        resumed
    }

    /// Starts the move of `m`'s sandbox: the marker first (refused when a project of it is
    /// being removed or it is being moved already), then the work on a task of its own.
    pub(super) async fn start_move(&self, m: MoveMarker) -> Result<(), String> {
        let sandbox = m.sandbox.clone();
        // The slot first: no marker is ever written for a move that does not run.
        if !lock(&self.inner.imaging).insert(sandbox.clone()) {
            return Err(format!("the image of {sandbox} is being made now"));
        }
        if let Err(e) = self.begin_marker(&m).await {
            lock(&self.inner.imaging).remove(&sandbox);
            return Err(e);
        }
        self.work(&sandbox, &m.tag, ImageStep::Build, true, None);
        self.spawn_move_task(sandbox);
        Ok(())
    }

    /// Goes on with the stopped move of `sandbox` (its marker kept); `false` when one runs.
    pub(super) fn retry_move(&self, m: &MoveMarker) -> bool {
        if self.imaging(&m.sandbox) {
            return false;
        }
        self.work(&m.sandbox, &m.tag, next_step(m.step), true, None);
        self.spawn_move(m.sandbox.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn marker() -> MoveMarker {
        MoveMarker {
            sandbox: "mh-p-bob".into(),
            project: "bob".into(),
            projects: vec!["bob".into()],
            context: Context::Personal,
            image: "mh-tc-3f9c1a7e".into(),
            tag: "mh-tc-3f9c1a7e:latest".into(),
            dockerfile: "FROM x\nUSER root\nUSER node\n".into(),
            verify: vec!["cc --version".into()],
            ids: vec!["rust".into()],
            step: MoveStep::Begun,
            parked: vec![],
            archive: None,
            manifest: None,
            files: None,
            bytes: None,
            create_sent: false,
            error: None,
            started_at: OffsetDateTime::UNIX_EPOCH,
        }
    }

    #[test]
    fn a_marker_round_trips_privately_and_steps_are_ordered() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        assert!(!has_marker(d.path(), "mh-p-bob"));
        assert_eq!(read_marker(d.path(), "mh-p-bob").unwrap(), None);
        let mut m = marker();
        write_marker(d.path(), &m).unwrap();
        assert_eq!(read_marker(d.path(), "mh-p-bob").unwrap(), Some(m.clone()));
        m.step = MoveStep::Exported;
        m.archive = Some("/osh/transfers/mh-p-bob-1.tar".into());
        m.manifest = Some("a".repeat(64));
        m.error = Some("x".into());
        write_marker(d.path(), &m).unwrap();
        assert_eq!(read_marker(d.path(), "mh-p-bob").unwrap(), Some(m));
        assert!(has_marker(d.path(), "mh-p-bob"));
        assert_eq!(marked(d.path()), ["mh-p-bob"]);
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&d.path().join(MIGRATIONS_DIR)), 0o700);
        assert_eq!(mode(&marker_path(d.path(), "mh-p-bob")), 0o600);
        remove_marker(d.path(), "mh-p-bob").unwrap();
        remove_marker(d.path(), "mh-p-bob").unwrap();
        assert!(!has_marker(d.path(), "mh-p-bob"));
        assert!(
            MoveStep::Begun < MoveStep::Built
                && MoveStep::Built < MoveStep::Parked
                && MoveStep::Parked < MoveStep::Exported
                && MoveStep::Exported < MoveStep::Deleted
                && MoveStep::Deleted < MoveStep::Recreated
                && MoveStep::Recreated < MoveStep::Imported
        );
    }

    #[test]
    fn an_unreadable_marker_is_an_error_never_no_move() {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(d.path().join(MIGRATIONS_DIR)).unwrap();
        std::fs::write(marker_path(d.path(), "mh-p-bob"), "step = 3").unwrap();
        assert!(read_marker(d.path(), "mh-p-bob").is_err());
        assert!(has_marker(d.path(), "mh-p-bob"));
        assert_eq!(marked(d.path()), ["mh-p-bob"]);
        // Names that are no sandbox are never read or listed.
        assert_eq!(read_marker(d.path(), "../x").unwrap(), None);
        std::fs::write(d.path().join(MIGRATIONS_DIR).join("Bad.toml"), "").unwrap();
        assert_eq!(marked(d.path()), ["mh-p-bob"]);
    }
}
