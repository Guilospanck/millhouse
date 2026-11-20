//! The runner: takes `queued` tickets and drives each through its stages in an osh
//! sandbox, ending as `in_review` with a pull request URL or `blocked` with a reason.
//!
//! Tickets are written only through [`Store`], as actor [`ACTOR`]. The runner never
//! deletes a sandbox and never handles a token: the repository token is named by its
//! environment variable only, and osh's bearer token lives inside the transport.

use crate::config::{Config, ContextConfig, read_osh_token};
use crate::osh::{ExecResult, HttpTransport, JobInfo, JobState, OshClient, OshError, OshTransport};
use crate::playbook::{Action, AttachmentNote, PlanStep, legacy_plan};
use crate::runner_state::{RunRecord, RunnerState, RunnerStatus};
use crate::store::{self, Filter, IfStatus, Store, StoreError, TicketEntry};
use crate::ticket::{Context, Priority, Status, Ticket};
use serde_json::{Value, json};
use std::collections::HashSet;
use std::io;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;
use tokio::sync::broadcast::{self, error::RecvError};
use tokio::task::{JoinError, JoinHandle};
use tokio::time::Instant;

pub const ACTOR: &str = "runner";
pub use crate::playbook::RESULT_FILE;
/// Longest job-output reason (in chars) written to a ticket's history; keeps the end.
pub const REASON_MAX_CHARS: usize = 500;
/// Longest osh error or refusal (in chars) written to a ticket's history; keeps the start,
/// where osh's steps are.
pub const REFUSAL_MAX_CHARS: usize = 2000;
/// Job output fetched for a failure reason; at least `REASON_MAX_CHARS` chars of UTF-8.
const TAIL_BYTES: usize = REASON_MAX_CHARS * 4;
/// Consecutive transient errors double the wait between polls up to `2^MAX_BACKOFF_STEPS`
/// poll intervals.
const MAX_BACKOFF_STEPS: u32 = 4;
/// Bad replies in a row before a run gives up: one is transient, this many are not.
const MAX_BAD_IN_A_ROW: u32 = 10;
/// Longest runner-wide pause after failed reachability checks.
const MAX_OSH_BACKOFF: Duration = Duration::from_secs(300);
/// Most chars of a panic message kept in a `runner crashed` reason.
const PANIC_TEXT_CHARS: usize = 200;
/// A ticket with this tag runs without its attachments (no osh share is asked for).
pub const NO_ATTACHMENTS_TAG: &str = "no-attachments";
/// First line of the reason when osh refuses the attachments share; osh's steps follow.
pub const SHARE_HINT: &str = "attachments need osh shares; run the commands below, or add the tag no-attachments and queue again";
/// Reason for a `working` ticket whose run a restart cannot pick up again.
pub const LOST_RUN: &str = "runner restarted and lost the run";
/// History note when the owner moved a ticket out of `working` mid-run.
pub const CANCELLED_NOTE: &str = "runner: cancelled, ticket left working";

/// Tries of a resumed run's first ticket read before a store IO error counts as a failure.
const STORE_READ_TRIES: u32 = 3;

/// `f` until it succeeds or fails with a non-IO error, at most `tries` times, waiting
/// `wait` between tries. A store IO error may be transient; the others are not.
async fn retry_io<R, F, Fut>(tries: u32, wait: Duration, mut f: F) -> store::Result<R>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = store::Result<R>>,
{
    let mut n = 1;
    loop {
        match f().await {
            Err(StoreError::Io(_)) if n < tries => {
                n += 1;
                tokio::time::sleep(wait).await;
            }
            r => return r,
        }
    }
}

/// Reason when a sandbox create got no answer in time: osh may still be creating it, and a
/// second create would collide with it.
pub const CREATE_TIMED_OUT: &str =
    "osh did not answer sandbox creation in time; check the sandbox and queue again";

/// Reason when a stage's start request got no reply: the stage may or may not be running.
fn lost_contact(stage: &str) -> String {
    format!("lost contact with osh while starting {stage}; check the sandbox and queue again")
}

fn status_text(s: Status) -> String {
    serde_json::to_value(s)
        .ok()
        .and_then(|v| v.as_str().map(String::from))
        .unwrap_or_else(|| format!("{s:?}"))
}

/// Runner-wide pause while osh cannot be reached: wakes before `until` are skipped.
struct OshBackoff {
    until: Option<Instant>,
    /// The pause the next failed check sets: the poll interval, doubling up to
    /// `MAX_OSH_BACKOFF`.
    next: Duration,
}

impl OshBackoff {
    fn new(poll: Duration) -> Self {
        OshBackoff {
            until: None,
            next: poll,
        }
    }

    fn active(&self, now: Instant) -> bool {
        self.until.is_some_and(|u| now < u)
    }

    fn failed(&mut self, now: Instant) {
        self.until = Some(now + self.next);
        self.next = (self.next * 2).min(MAX_OSH_BACKOFF);
    }

    fn reset(&mut self, poll: Duration) {
        *self = OshBackoff::new(poll);
    }
}

/// The text of a panic payload, at most `PANIC_TEXT_CHARS` chars.
fn panic_text(e: JoinError) -> String {
    if !e.is_panic() {
        return "run was cancelled".into();
    }
    let p = e.into_panic();
    let s = p
        .downcast_ref::<&str>()
        .map(|s| s.to_string())
        .or_else(|| p.downcast_ref::<String>().cloned())
        .unwrap_or_default();
    s.chars().take(PANIC_TEXT_CHARS).collect()
}

/// The sandbox of a ticket: `mh-`, the context's initial (`p` or `w`), `-`, and the
/// lower-cased ticket id, such as `mh-p-t-0007`. osh leaves an existing sandbox as it is
/// (providers and repo grant included), so the context is part of the name: a ticket moved
/// to another context never reuses the old one's credentials. The OpenShell gateway refuses
/// names over `SANDBOX_NAME_MAX` characters; this form stays under it for any id up to
/// `T-` and ten digits.
pub fn sandbox_name(context: Context, ticket_id: &str) -> String {
    let c = match context {
        Context::Personal => 'p',
        Context::Work => 'w',
    };
    format!("mh-{c}-{}", ticket_id.to_lowercase())
}

/// The longest sandbox name the OpenShell gateway accepts.
pub const SANDBOX_NAME_MAX: usize = 19;

/// `prefix` followed by the start of `detail`, at most `REFUSAL_MAX_CHARS` chars in all:
/// for osh's messages, whose steps come first. The prefix is kept whole when it fits.
fn reason_head(prefix: &str, detail: &str) -> String {
    let all = format!("{prefix}{detail}");
    if all.chars().count() <= REFUSAL_MAX_CHARS {
        return all;
    }
    all.chars().take(REFUSAL_MAX_CHARS).collect()
}

/// `prefix` followed by the end of `detail`, at most `REASON_MAX_CHARS` chars in all:
/// for job output and other text whose last part matters most. The prefix (a stage
/// name, a short label) is kept whole when it fits.
fn reason(prefix: &str, detail: &str) -> String {
    let room = REASON_MAX_CHARS.saturating_sub(prefix.chars().count());
    let n = detail.chars().count();
    let tail: String = detail.chars().skip(n.saturating_sub(room)).collect();
    let all = format!("{prefix}{tail}");
    let n = all.chars().count();
    all.chars()
        .skip(n.saturating_sub(REASON_MAX_CHARS))
        .collect()
}

fn rank(p: Priority) -> u8 {
    match p {
        Priority::Urgent => 0,
        Priority::High => 1,
        Priority::Normal => 2,
        Priority::Low => 3,
    }
}

fn context_name(c: Context) -> &'static str {
    match c {
        Context::Personal => "personal",
        Context::Work => "work",
    }
}

/// How a ticket's run ends.
#[derive(Debug, PartialEq)]
enum End {
    /// The agent opened this pull request.
    Review(String),
    Blocked(String),
    /// osh could not be reached before the work got going: back to `queued` for the next
    /// wake.
    Requeue,
    /// The owner moved the ticket out of `working`; its job was cancelled.
    Cancelled,
}

/// How following a job ended. `seen`: a `running` reply came first.
enum Followed {
    Ended(JobInfo, bool),
    Failed(OshError, bool),
    /// The ticket left `working`.
    Moved,
}

/// The result of a guarded status write.
#[derive(Debug, PartialEq)]
enum Wrote {
    Done,
    /// The ticket's status was no longer the expected one; nothing was written.
    Moved(Status),
    Failed,
}

/// A ticket's sandbox and stages.
struct Plan {
    sandbox: String,
    stages: Vec<PlanStep>,
    /// The attachments share for the sandbox spec, if any.
    share: Option<Value>,
}

/// Wait between polls, growing with consecutive transient errors. Never below `poll`, so
/// a failing osh is never spun on.
fn delay(poll: Duration, errors: u32) -> Duration {
    poll * (1u32 << errors.min(MAX_BACKOFF_STEPS))
}

/// Counts transient osh errors for one retried call.
#[derive(Default)]
struct Retry {
    errors: u32,
    bad: u32,
}

impl Retry {
    /// `Ok` to try again (after `wait`), `Err` to give up with this error.
    ///
    /// The rule: `Unreachable` and `TimedOut` are transient (osh down, restarting or slow)
    /// and are retried without limit. `Bad` and `Refused` mean osh answered, so they are permanent faults:
    /// `Refused` gives up at once, and `Bad` gives up at the `MAX_BAD_IN_A_ROW`-th (10th)
    /// `Bad` since the last good reply (`ok` resets the count; an `Unreachable` in between
    /// does not), so one garbled reply is tolerated but a broken osh does not hold a
    /// `max_concurrent` slot forever.
    fn on_error(&mut self, e: OshError) -> Result<(), OshError> {
        match e {
            OshError::Unreachable(_) | OshError::TimedOut(_) => {}
            OshError::Bad(_) => {
                self.bad += 1;
                if self.bad >= MAX_BAD_IN_A_ROW {
                    return Err(e);
                }
            }
            OshError::Refused(_) => return Err(e),
        }
        self.errors = self.errors.saturating_add(1);
        Ok(())
    }

    fn ok(&mut self) {
        *self = Retry::default();
    }

    fn wait(&self, poll: Duration) -> Duration {
        delay(poll, self.errors)
    }
}

/// Removes a ticket id from the running and admitted sets when its run ends, even by a
/// panic.
struct RunningGuard {
    running: Arc<Mutex<HashSet<String>>>,
    admitted: Arc<Mutex<HashSet<String>>>,
    id: String,
}

impl Drop for RunningGuard {
    fn drop(&mut self) {
        lock(&self.admitted).remove(&self.id);
        lock(&self.running).remove(&self.id);
    }
}

fn lock<V>(m: &Mutex<V>) -> MutexGuard<'_, V> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

struct Inner<T: OshTransport> {
    store: Store,
    osh: OshClient<T>,
    cfg: Config,
    state: RunnerState,
    poll: Duration,
    /// Tickets with a run in progress. An id is inserted under the lock before its run is
    /// spawned and removed when the run ends, so a ticket is never started twice at once.
    running: Arc<Mutex<HashSet<String>>>,
    /// The runs that hold one of the `max_concurrent` slots: a subset of `running`. A run
    /// resumed while more than `max_concurrent` were left running (the limit was lowered
    /// between starts) is in `running` but not here; it follows its job in flight, then
    /// waits for a slot before it starts another stage (see `wait_slot`).
    admitted: Arc<Mutex<HashSet<String>>>,
    tasks: Mutex<Vec<JoinHandle<()>>>,
    backoff: Mutex<OshBackoff>,
}

pub struct Runner<T: OshTransport> {
    inner: Arc<Inner<T>>,
}

impl<T: OshTransport> Clone for Runner<T> {
    fn clone(&self) -> Self {
        Runner {
            inner: self.inner.clone(),
        }
    }
}

impl<T: OshTransport> Runner<T> {
    /// `poll_interval` is the wait between `job_status` polls.
    pub fn new(
        store: Store,
        osh: OshClient<T>,
        cfg: Config,
        state: RunnerState,
        poll_interval: Duration,
    ) -> Self {
        Runner {
            inner: Arc::new(Inner {
                store,
                osh,
                cfg,
                state,
                poll: poll_interval,
                running: Default::default(),
                admitted: Default::default(),
                tasks: Default::default(),
                backoff: Mutex::new(OshBackoff::new(poll_interval)),
            }),
        }
    }

    /// Start runs for `queued` tickets, most urgent first and then oldest id first, until
    /// `max_concurrent` are running. Returns without waiting for them. A ticket already in
    /// the running set (started by an earlier wake, or resumed) is skipped.
    ///
    /// Before claiming anything, osh is pinged once. If it cannot be reached, every ticket
    /// stays `queued` with no history written, and wakes are skipped for a pause that
    /// starts at the poll interval and doubles up to five minutes until a ping succeeds.
    pub async fn tick(&self) {
        if lock(&self.inner.backoff).active(Instant::now()) {
            return;
        }
        let mut queued = self.tickets_in(Status::Queued).await;
        // `list` is in id order and the sort is stable, so equal priorities stay oldest first.
        queued.sort_by_key(|t| rank(t.priority));
        let max = self.inner.cfg.runner.max_concurrent;
        {
            let running = lock(&self.inner.running);
            if running.len() >= max || queued.iter().all(|t| running.contains(&t.id)) {
                return;
            }
        }
        if self.inner.osh.ping().await.is_err() {
            lock(&self.inner.backoff).failed(Instant::now());
            return;
        }
        lock(&self.inner.backoff).reset(self.inner.poll);
        for t in queued {
            {
                let mut running = lock(&self.inner.running);
                if running.len() >= max {
                    break;
                }
                if !running.insert(t.id.clone()) {
                    continue;
                }
                // `running` holds every admitted run, so a slot is free here too.
                lock(&self.inner.admitted).insert(t.id.clone());
            }
            self.spawn_run(t.id, |me, id| async move { me.run_ticket(&id).await });
        }
    }

    /// Pick up after a restart; call once at start, before the first `tick`.
    ///
    /// For each record in the state file: a ticket that is no longer `working` (or is gone)
    /// loses its record. A record without a job may or may not have a stage running in osh,
    /// which osh cannot tell, so its ticket is `blocked`. A record with a job is resumed:
    /// it joins the running set (counted against `max_concurrent`) and follows that job,
    /// then the stages after it. Its job is already running in osh, so it is followed even
    /// past `max_concurrent`; the runs past the limit (least urgent, then newest) wait for
    /// a free slot before they start another stage. A `working` ticket that no record
    /// explains is `blocked` with `runner restarted and lost the run`.
    pub async fn resume(&self) {
        let mut live = Vec::new();
        for rec in self.inner.state.all() {
            if lock(&self.inner.running).contains(&rec.ticket) {
                continue;
            }
            let id = rec.ticket.clone();
            match self.with_store(move |s| s.get(&id)).await {
                Ok(t) if t.status == Status::Working => live.push((rank(t.priority), rec)),
                // Unreadable for now: keep the record for the next start.
                Err(StoreError::Io(e)) => {
                    eprintln!("millhouse: runner: {}: cannot resume: {e}", rec.ticket);
                }
                _ => self.forget(&rec.ticket).await,
            }
        }
        for t in self.tickets_in(Status::Working).await {
            let explained =
                self.inner.state.get(&t.id).is_some() || lock(&self.inner.running).contains(&t.id);
            if !explained {
                let r = LOST_RUN.to_string();
                self.guarded(&t.id, Status::Working, move |s, id, expect| {
                    s.set_status_if(id, expect, Status::Blocked, Some(&r), ACTOR)
                })
                .await;
            }
        }
        // Most urgent first, then oldest id, as `tick` picks.
        live.sort_by(|(ra, a), (rb, b)| ra.cmp(rb).then_with(|| a.ticket.cmp(&b.ticket)));
        let max = self.inner.cfg.runner.max_concurrent;
        for (_, rec) in live {
            let id = rec.ticket.clone();
            let Some(job) = rec.job.clone() else {
                let r = lost_contact(&rec.stage);
                self.guarded(&id, Status::Working, move |s, id, expect| {
                    s.set_status_if(id, expect, Status::Blocked, Some(&r), ACTOR)
                })
                .await;
                self.forget(&id).await;
                continue;
            };
            if !lock(&self.inner.running).insert(id.clone()) {
                continue;
            }
            {
                let mut admitted = lock(&self.inner.admitted);
                if admitted.len() < max {
                    admitted.insert(id.clone());
                }
            }
            self.spawn_run(
                id,
                move |me, _| async move { me.resume_ticket(rec, job).await },
            );
        }
    }

    /// Run `work` for ticket `id`, whose slot in the running set the caller has taken. A
    /// panic in `work` blocks the ticket; the slot frees only after that is written.
    fn spawn_run<F, Fut>(&self, id: String, work: F)
    where
        F: FnOnce(Self, String) -> Fut + Send + 'static,
        Fut: Future<Output = ()> + Send + 'static,
    {
        let guard = RunningGuard {
            running: self.inner.running.clone(),
            admitted: self.inner.admitted.clone(),
            id: id.clone(),
        };
        let me = self.clone();
        let h = tokio::spawn(async move {
            // Dropped last, so the slot frees only after a crash is written down.
            let _guard = guard;
            let run = tokio::spawn(work(me.clone(), id.clone()));
            if let Err(e) = run.await {
                me.crashed(&id, e).await;
            }
        });
        let mut tasks = lock(&self.inner.tasks);
        tasks.retain(|h| !h.is_finished());
        tasks.push(h);
    }

    /// Wait until every run started so far has ended (test support).
    pub async fn wait_idle(&self) {
        loop {
            let hs = std::mem::take(&mut *lock(&self.inner.tasks));
            if hs.is_empty() {
                return;
            }
            for h in hs {
                if let Err(e) = h.await {
                    eprintln!("millhouse: runner: task failed: {e}");
                }
            }
        }
    }

    /// The readable tickets with status `status`, in id order.
    async fn tickets_in(&self, status: Status) -> Vec<Ticket> {
        self.with_store(move |s| {
            Ok(s.list(&Filter {
                status: Some(status),
                ..Filter::default()
            }))
        })
        .await
        .unwrap_or_default()
        .into_iter()
        .filter_map(|e| match e {
            TicketEntry::Ok { ticket, .. } => Some(ticket),
            TicketEntry::Broken { .. } => None,
        })
        .collect()
    }

    /// Run ticket `id` from `queued` to `in_review` or `blocked` (or back to `queued`
    /// when osh cannot be reached at the start). A ticket that is no longer `queued` is
    /// left alone. Private: runs start only through `tick`, which holds the running set.
    async fn run_ticket(&self, id: &str) {
        let t = {
            let id2 = id.to_string();
            match self.with_store(move |s| s.get(&id2)).await {
                Ok(t) => t,
                Err(e) => {
                    eprintln!("millhouse: runner: {id}: {e}");
                    return;
                }
            }
        };
        if t.status != Status::Queued {
            return;
        }
        let (ctx, project) = match self.settings(&t) {
            Ok(v) => v,
            Err(r) => {
                self.guarded(id, Status::Queued, move |s, id, expect| {
                    s.set_status_if(id, expect, Status::Blocked, Some(&r), ACTOR)
                })
                .await;
                return;
            }
        };
        let claimed = self
            .guarded(id, Status::Queued, |s, id, expect| {
                s.set_status_if(id, expect, Status::Working, Some("runner: started"), ACTOR)
            })
            .await;
        if claimed != Wrote::Done {
            return;
        }
        let end = self.drive(&t, &ctx, &project).await;
        self.finish(id, end).await;
        self.forget(id).await;
    }

    /// Carry on with a run an earlier runner process started: follow `job` (the record's
    /// stage), then the stages after it.
    async fn resume_ticket(&self, rec: RunRecord, job: String) {
        let id = rec.ticket.clone();
        let end = self.resumed(&rec, &job).await;
        self.finish(&id, end).await;
        self.forget(&id).await;
    }

    /// Every path that gives up before following `job` cancels it first: it may still be
    /// running in the kept sandbox, and a later run there would work beside it.
    async fn resumed(&self, rec: &RunRecord, job: &str) -> End {
        let read = retry_io(STORE_READ_TRIES, self.inner.poll, || {
            let id = rec.ticket.clone();
            self.with_store(move |s| s.get(&id))
        })
        .await;
        let t = match read {
            Ok(t) => t,
            Err(e) => {
                self.cancel(job).await;
                return End::Blocked(reason(&format!("{LOST_RUN}: "), &e.to_string()));
            }
        };
        let (ctx, project) = match self.settings(&t) {
            Ok(v) => v,
            Err(r) => {
                self.cancel(job).await;
                return End::Blocked(r);
            }
        };
        let plan = self.plan(&t, &ctx, &project, rec.sandbox.clone());
        let Some(i) = plan.stages.iter().position(|s| s.name == rec.stage) else {
            self.cancel(job).await;
            return End::Blocked(reason(
                &format!("{LOST_RUN}: "),
                &format!("its stage {} is not in this runner's playbook", rec.stage),
            ));
        };
        if let Err(end) = self
            .follow_stage(&t.id, &plan.stages[i].name, job, true)
            .await
        {
            return end;
        }
        self.run_from(&t.id, &plan, i + 1).await
    }

    /// The ticket's context section and project, or why the ticket cannot run.
    fn settings(&self, t: &Ticket) -> Result<(ContextConfig, String), String> {
        let c = t.context.ok_or("ticket has no context")?;
        let ctx = self
            .inner
            .cfg
            .context(c)
            .ok_or_else(|| format!("no [contexts.{}] in config", context_name(c)))?;
        let project = t
            .project
            .as_deref()
            .map(str::trim)
            .filter(|p| !p.is_empty())
            .ok_or("ticket has no project")?;
        Ok((ctx.clone(), project.to_string()))
    }

    /// osh's sandbox spec. `toolchains` is left out when empty: osh reads an empty list as
    /// "no groups", while a missing one opens its default groups.
    fn sandbox_spec(sandbox: &str, ctx: &ContextConfig, repo_url: &str) -> Value {
        let mut spec = json!({
            "name": sandbox,
            "image": ctx.image,
            "providers": ctx.providers,
            "repo": { "url": repo_url, "env_var": ctx.token_env_var },
        });
        if !ctx.toolchains.is_empty() {
            spec["toolchains"] = json!(ctx.toolchains);
        }
        spec
    }

    /// The read-only share of the ticket's attachments folder, and what the agent is told.
    /// The tag `no-attachments` skips the share; the prompt then says files were left out.
    fn attachments(&self, t: &Ticket) -> (Option<Value>, AttachmentNote) {
        if t.attachments.is_empty() {
            return (None, AttachmentNote::None);
        }
        if t.tags.iter().any(|g| g == NO_ATTACHMENTS_TAG) {
            return (None, AttachmentNote::Skipped);
        }
        // osh mounts a share at /sandbox/<folder name>.
        let folder = format!("{}.attachments", t.id);
        let path = self.inner.store.dir().join(&folder);
        (
            Some(json!({ "path": path.to_string_lossy(), "rw": false })),
            AttachmentNote::Provided {
                dir: format!("/sandbox/{folder}"),
            },
        )
    }

    fn plan(&self, t: &Ticket, ctx: &ContextConfig, project: &str, sandbox: String) -> Plan {
        let (share, note) = self.attachments(t);
        let stages = legacy_plan(
            t,
            &ctx.repo_url(project),
            project,
            &note,
            ctx.stage_max_secs,
        )
        .steps;
        Plan {
            sandbox,
            stages,
            share,
        }
    }

    /// Everything between the claim and the final status.
    async fn drive(&self, t: &Ticket, ctx: &ContextConfig, project: &str) -> End {
        // `settings` has checked the context; this only avoids a panic.
        let Some(context) = t.context else {
            return End::Blocked("ticket has no context".into());
        };
        let plan = self.plan(t, ctx, project, sandbox_name(context, &t.id));
        let mut spec = Self::sandbox_spec(&plan.sandbox, ctx, &ctx.repo_url(project));
        if let Some(share) = &plan.share {
            spec["share"] = share.clone();
        }
        match self.inner.osh.create_sandbox(spec).await {
            Ok(reply) => {
                // A share is fixed when a sandbox is made; osh leaves an existing one as is.
                if reply["action"] == "unchanged" && !t.attachments.is_empty() {
                    let note = format!(
                        "runner: reused sandbox {}; it keeps the share it was created with",
                        plan.sandbox
                    );
                    self.comment(&t.id, &note).await;
                }
            }
            // osh was not reached, so nothing has started: the next wake can safely retry.
            Err(OshError::Unreachable(_)) => return End::Requeue,
            // The create was sent and may still be going on: never create a second time.
            Err(OshError::TimedOut(_)) => return End::Blocked(CREATE_TIMED_OUT.into()),
            Err(OshError::Refused(m)) if plan.share.is_some() => {
                return End::Blocked(reason_head(&format!("{SHARE_HINT}\n"), &m));
            }
            Err(OshError::Refused(m)) => return End::Blocked(reason_head("", &m)),
            Err(e @ OshError::Bad(_)) => {
                return End::Blocked(reason_head("cannot create sandbox: ", &e.to_string()));
            }
        }
        self.run_from(&t.id, &plan, 0).await
    }

    /// Run `plan`'s stages from index `from`; a `check-result` step reads the result.
    async fn run_from(&self, id: &str, plan: &Plan, from: usize) -> End {
        let mut last = None;
        for stage in &plan.stages[from..] {
            let argv = match &stage.action {
                Action::Exec { argv, .. } => argv,
                Action::CheckResult => {
                    match self.read_result(&plan.sandbox).await {
                        End::Review(url) => last = Some(End::Review(url)),
                        end => return end,
                    }
                    continue;
                }
            };
            if let Err(end) = self.wait_slot(id).await {
                return end;
            }
            let job = match self
                .start_stage(id, &plan.sandbox, &stage.name, argv, stage.max_secs)
                .await
            {
                Ok(j) => j,
                Err(end) => return end,
            };
            if let Err(end) = self.follow_stage(id, &stage.name, &job, false).await {
                return end;
            }
        }
        last.unwrap_or_else(|| End::Blocked("the run has no result check".into()))
    }

    /// Record the stage, then start it as an osh job. The record (with no job yet) is saved
    /// first, so a crash between the request and its reply is seen after a restart.
    async fn start_stage(
        &self,
        id: &str,
        sandbox: &str,
        name: &str,
        argv: &[String],
        max_secs: Option<u64>,
    ) -> Result<String, End> {
        let mut rec = RunRecord {
            ticket: id.to_string(),
            sandbox: sandbox.to_string(),
            stage: name.to_string(),
            job: None,
            plan: None,
        };
        self.save(rec.clone()).await?;
        let job = match self.inner.osh.exec_start(sandbox, argv, max_secs).await {
            Ok(j) => j,
            // The request may have reached osh and started the job; osh cannot list jobs
            // by stage, so starting it again could run a second copy. Leave it to the owner.
            Err(OshError::Unreachable(_) | OshError::TimedOut(_)) => {
                return Err(End::Blocked(lost_contact(name)));
            }
            Err(e) => {
                return Err(End::Blocked(reason_head(
                    &format!("stage {name} could not start: "),
                    &e.to_string(),
                )));
            }
        };
        rec.job = Some(job.clone());
        if let Err(end) = self.save(rec).await {
            // Nobody could find this job again: stop it.
            self.cancel(&job).await;
            return Err(end);
        }
        Ok(job)
    }

    /// Follow a stage's job to its end. `resumed`: the job was started before a restart,
    /// so a job osh does not know (or lost) before any good reply means the run was lost.
    async fn follow_stage(
        &self,
        id: &str,
        name: &str,
        job: &str,
        resumed: bool,
    ) -> Result<(), End> {
        let lost = |detail: &str| {
            End::Blocked(reason_head(&format!("{LOST_RUN} (stage {name}): "), detail))
        };
        let info = match self.wait_job(id, job).await {
            Followed::Moved => {
                self.cancel(job).await;
                return Err(End::Cancelled);
            }
            Followed::Failed(e, seen) => {
                if resumed && !seen {
                    return Err(lost(&e.to_string()));
                }
                return Err(End::Blocked(reason_head(
                    &format!("stage {name}: cannot follow job: "),
                    &e.to_string(),
                )));
            }
            Followed::Ended(info, seen) => {
                if resumed && !seen && info.state == JobState::Lost {
                    return Err(lost("its job was lost"));
                }
                info
            }
        };
        let what = match (info.state, info.exit_code) {
            (JobState::Exited, Some(0)) => return Ok(()),
            (JobState::Exited, Some(c)) => format!("failed with exit code {c}"),
            (JobState::Exited, None) => "ended without an exit code".to_string(),
            (JobState::Cancelled, _) => "was cancelled".to_string(),
            (JobState::Lost, _) => "was lost".to_string(),
            (JobState::Running, _) => "is still running".to_string(),
        };
        let tail = match self.inner.osh.job_tail(job, TAIL_BYTES).await {
            Ok(t) => t,
            Err(e) => format!("(no output: {e})"),
        };
        Err(End::Blocked(reason(
            &format!("stage {name} {what}: "),
            tail.trim_end(),
        )))
    }

    async fn save(&self, rec: RunRecord) -> Result<(), End> {
        self.with_state(move |s| s.put(rec))
            .await
            .map_err(|e| End::Blocked(reason("cannot save runner state: ", &e.to_string())))
    }

    /// Drop ticket `id`'s record; logs on failure.
    async fn forget(&self, id: &str) {
        let id2 = id.to_string();
        if let Err(e) = self.with_state(move |s| s.remove(&id2)).await {
            eprintln!("millhouse: runner: {id}: cannot clear runner state: {e}");
        }
    }

    /// Poll `job` every poll interval until it is no longer running, re-reading ticket `id`
    /// before each poll: once the owner moves it out of `working`, stop with `Moved`.
    /// Transient errors are retried with a growing wait; only a refusal or a run of bad
    /// replies gives up.
    async fn wait_job(&self, id: &str, job: &str) -> Followed {
        let mut retry = Retry::default();
        let mut seen = false;
        loop {
            tokio::time::sleep(retry.wait(self.inner.poll)).await;
            if self.left_working(id).await {
                return Followed::Moved;
            }
            match self.inner.osh.job_status(job).await {
                Ok(i) if i.state == JobState::Running => {
                    retry.ok();
                    seen = true;
                }
                Ok(i) => return Followed::Ended(i, seen),
                Err(e) => {
                    if let Err(e) = retry.on_error(e) {
                        return Followed::Failed(e, seen);
                    }
                }
            }
        }
    }

    /// Return once run `id` holds a `max_concurrent` slot, taking a free one if it has
    /// none (only a resumed run past the limit lacks one). While it waits, the owner moving
    /// the ticket out of `working` ends the run as cancelled; there is no job to cancel.
    async fn wait_slot(&self, id: &str) -> Result<(), End> {
        loop {
            {
                let mut admitted = lock(&self.inner.admitted);
                if admitted.contains(id) {
                    return Ok(());
                }
                if admitted.len() < self.inner.cfg.runner.max_concurrent {
                    admitted.insert(id.to_string());
                    return Ok(());
                }
            }
            if self.left_working(id).await {
                return Err(End::Cancelled);
            }
            tokio::time::sleep(self.inner.poll).await;
        }
    }

    /// Whether ticket `id` is gone or no longer `working`. A store IO error is not taken
    /// as an owner change.
    async fn left_working(&self, id: &str) -> bool {
        let id2 = id.to_string();
        match self.with_store(move |s| s.get(&id2)).await {
            Ok(t) => t.status != Status::Working,
            Err(StoreError::Io(_)) => false,
            Err(_) => true,
        }
    }

    /// Cancel `job`, with the same retry rule as polling. A refusal (job unknown or already
    /// ended) ends the attempt.
    async fn cancel(&self, job: &str) {
        let mut retry = Retry::default();
        loop {
            match self.inner.osh.job_cancel(job).await {
                Ok(()) => return,
                Err(e) => {
                    if let Err(e) = retry.on_error(e) {
                        eprintln!("millhouse: runner: cannot cancel job {job}: {e}");
                        return;
                    }
                }
            }
            tokio::time::sleep(retry.wait(self.inner.poll)).await;
        }
    }

    /// Read and judge the agent's result file.
    async fn read_result(&self, sandbox: &str) -> End {
        let argv = ["cat", RESULT_FILE].map(String::from);
        let mut retry = Retry::default();
        let out = loop {
            match self.inner.osh.exec_wait(sandbox, &argv).await {
                Ok(r) => break r,
                Err(e) => {
                    if let Err(e) = retry.on_error(e) {
                        return End::Blocked(reason_head(
                            &format!("cannot read {RESULT_FILE}: "),
                            &e.to_string(),
                        ));
                    }
                    tokio::time::sleep(retry.wait(self.inner.poll)).await;
                }
            }
        };
        judge_result(&out)
    }

    /// A run ended by a panic: block the ticket (if still `working`) and drop its record, so
    /// the slot can go to other tickets. The panic message is cut to `PANIC_TEXT_CHARS`.
    async fn crashed(&self, id: &str, e: JoinError) {
        eprintln!("millhouse: runner: {id}: run crashed");
        let text = panic_text(e);
        let r = if text.trim().is_empty() {
            "runner crashed".to_string()
        } else {
            format!("runner crashed: {}", text.trim())
        };
        self.guarded(id, Status::Working, move |s, id, expect| {
            s.set_status_if(id, expect, Status::Blocked, Some(&r), ACTOR)
        })
        .await;
        self.forget(id).await;
    }

    /// Write a run's outcome, but only while the ticket is still `working`. If the owner
    /// moved it meanwhile, its status is left alone and one history note says how the run
    /// ended.
    async fn finish(&self, id: &str, end: End) {
        let (wrote, outcome) = match end {
            End::Cancelled => {
                self.comment(id, CANCELLED_NOTE).await;
                return;
            }
            End::Review(url) => {
                let outcome = format!("pull request {url}");
                let wrote = self
                    .guarded(id, Status::Working, move |s, id, expect| {
                        match s.set_review_if(id, expect, &url, ACTOR) {
                            Err(StoreError::Invalid(e)) => {
                                let r = reason("cannot save pr_url: ", &e);
                                s.set_status_if(id, expect, Status::Blocked, Some(&r), ACTOR)
                            }
                            other => other,
                        }
                    })
                    .await;
                (wrote, outcome)
            }
            End::Blocked(r) => {
                let outcome = format!("would have blocked: {r}");
                let wrote = self
                    .guarded(id, Status::Working, move |s, id, expect| {
                        s.set_status_if(id, expect, Status::Blocked, Some(&r), ACTOR)
                    })
                    .await;
                (wrote, outcome)
            }
            End::Requeue => {
                let wrote = self
                    .guarded(id, Status::Working, |s, id, expect| {
                        s.set_status_if(
                            id,
                            expect,
                            Status::Queued,
                            Some("osh unreachable, will retry"),
                            ACTOR,
                        )
                    })
                    .await;
                (wrote, "osh could not be reached".to_string())
            }
        };
        if let Wrote::Moved(now) = wrote {
            let note = reason(
                &format!(
                    "runner: run ended after the ticket left working (now {}); status left as is: ",
                    status_text(now)
                ),
                &outcome,
            );
            self.comment(id, &note).await;
        }
    }

    /// Run `write`, a store write conditional on ticket `id` still being `expect`
    /// (`Store::set_status_if` and kin, which check and write under one store lock, so an
    /// owner's write can never land in between). Logs a store error.
    async fn guarded(
        &self,
        id: &str,
        expect: Status,
        write: impl FnOnce(&Store, &str, Status) -> store::Result<IfStatus> + Send + 'static,
    ) -> Wrote {
        let id2 = id.to_string();
        let r = self
            .with_store(move |s| {
                write(s, &id2, expect).map(|w| match w {
                    IfStatus::Done(_) => Wrote::Done,
                    IfStatus::Moved(now) => Wrote::Moved(now),
                })
            })
            .await;
        r.unwrap_or_else(|e| {
            eprintln!("millhouse: runner: {id}: {e}");
            Wrote::Failed
        })
    }

    /// Add a history note as the runner; logs on failure.
    async fn comment(&self, id: &str, text: &str) {
        let (id2, text2) = (id.to_string(), text.to_string());
        if let Err(e) = self
            .with_store(move |s| s.comment(&id2, &text2, ACTOR))
            .await
        {
            eprintln!("millhouse: runner: {id}: {e}");
        }
    }

    /// Store calls block on file IO, so they run off the async threads.
    async fn with_store<R: Send + 'static>(
        &self,
        f: impl FnOnce(&Store) -> store::Result<R> + Send + 'static,
    ) -> store::Result<R> {
        let s = self.inner.store.clone();
        tokio::task::spawn_blocking(move || f(&s))
            .await
            .unwrap_or_else(|e| Err(StoreError::Io(format!("store task failed: {e}"))))
    }

    async fn with_state(
        &self,
        f: impl FnOnce(&RunnerState) -> io::Result<()> + Send + 'static,
    ) -> io::Result<()> {
        let s = self.inner.state.clone();
        tokio::task::spawn_blocking(move || f(&s))
            .await
            .unwrap_or_else(|e| Err(io::Error::other(format!("state task failed: {e}"))))
    }
}

/// What the result file says: a pull request, or why the ticket is blocked.
fn judge_result(out: &ExecResult) -> End {
    if out.exit_code != 0 {
        return End::Blocked(reason(
            &format!("result file {RESULT_FILE} is missing: "),
            out.stderr.trim(),
        ));
    }
    let v: Value = match serde_json::from_str(&out.stdout) {
        Ok(v) => v,
        Err(e) => {
            return End::Blocked(format!("result file {RESULT_FILE} is not valid JSON: {e}"));
        }
    };
    match v.get("status").and_then(Value::as_str) {
        Some("done") => match v.get("pr_url").and_then(Value::as_str).map(str::trim) {
            Some(u) if u.starts_with("https://") && !u.contains(['\n', '\r']) => {
                End::Review(u.to_string())
            }
            Some(_) => End::Blocked(
                "result file says done but its pr_url is not a one-line https:// URL".into(),
            ),
            None => End::Blocked("result file says done but has no pr_url".into()),
        },
        Some("stuck") => {
            let why = v.get("reason").and_then(Value::as_str).unwrap_or("");
            let why = if why.trim().is_empty() {
                "(no reason given)"
            } else {
                why.trim()
            };
            End::Blocked(reason("agent stuck: ", why))
        }
        Some(other) => End::Blocked(reason(
            &format!("result file {RESULT_FILE} has unknown status: "),
            other,
        )),
        None => End::Blocked(format!("result file {RESULT_FILE} has no status")),
    }
}

/// Start the runner for `serve`: connect to osh with the token file named in the config,
/// open `<home>/runner-state.json`, resume recorded runs once, then tick on every change
/// message and every `poll_secs`. `Err` is a reason fit to show the owner (it never
/// holds the token); the caller keeps serving without a runner. `status` is set to
/// running here and to stopped, with a reason, if the loop ever ends.
pub async fn start(
    store: Store,
    cfg: &Config,
    home: &Path,
    changes: broadcast::Sender<()>,
    status: RunnerStatus,
) -> Result<JoinHandle<()>, String> {
    let token_path = home.join(&cfg.osh.token_file);
    let token = read_osh_token(&token_path).map_err(|e| match e.kind() {
        // Only these two errors lack the path; the others already name it.
        io::ErrorKind::NotFound | io::ErrorKind::PermissionDenied => {
            format!("osh token file {}: {e}", token_path.display())
        }
        _ => format!("osh token: {e}"),
    })?;
    let transport = HttpTransport::connect(&cfg.osh.url, &token).map_err(|e| e.to_string())?;
    create_private_dir(home).map_err(|e| format!("{}: {e}", home.display()))?;
    let state_path = home.join("runner-state.json");
    let state = RunnerState::open(state_path.clone())
        .map_err(|e| format!("{}: {e}", state_path.display()))?;
    let poll = Duration::from_secs(cfg.runner.poll_secs.max(1));
    let runner = Runner::new(store, OshClient::new(transport), cfg.clone(), state, poll);
    Ok(start_with(runner, poll, changes, status).await)
}

fn create_private_dir(dir: &Path) -> io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
}

/// The part of [`start`] that does not touch the network: resume, mark running, spawn
/// the loop.
pub async fn start_with<T: OshTransport>(
    runner: Runner<T>,
    poll: Duration,
    changes: broadcast::Sender<()>,
    status: RunnerStatus,
) -> JoinHandle<()> {
    let mut rx = changes.subscribe();
    drop(changes);
    runner.resume().await;
    status.set_running();
    tokio::spawn(async move {
        let mut timer = tokio::time::interval(poll);
        timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let reason = loop {
            tokio::select! {
                _ = timer.tick() => {}
                m = rx.recv() => match m {
                    // A lagged receiver only missed messages: one tick covers them all.
                    Ok(()) | Err(RecvError::Lagged(_)) => {}
                    Err(RecvError::Closed) => break "the change feed closed",
                },
            }
            runner.tick().await;
        };
        eprintln!("millhouse: runner stopped: {reason}");
        status.set_stopped(reason);
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reason_keeps_prefix_and_last_chars() {
        let r = reason("stage x: ", &format!("{}é!", "a".repeat(1000)));
        assert_eq!(r.chars().count(), REASON_MAX_CHARS);
        assert!(r.starts_with("stage x: ") && r.ends_with("é!"));
        assert_eq!(reason("p: ", "short"), "p: short");
        let long_prefix = "p".repeat(600);
        assert_eq!(reason(&long_prefix, "d").chars().count(), REASON_MAX_CHARS);
    }

    #[test]
    fn sandbox_name_holds_context_and_lowercased_id() {
        assert_eq!(sandbox_name(Context::Personal, "T-0007"), "mh-p-t-0007");
        assert_eq!(sandbox_name(Context::Work, "T-0007"), "mh-w-t-0007");
        assert!(sandbox_name(Context::Personal, "T-4294967295").len() <= SANDBOX_NAME_MAX);
    }

    #[test]
    fn reason_head_keeps_prefix_and_first_chars() {
        let r = reason_head("hint\n", &format!("é!{}", "a".repeat(2500)));
        assert_eq!(r.chars().count(), REFUSAL_MAX_CHARS);
        assert!(r.starts_with("hint\né!"), "{r}");
        assert_eq!(reason_head("p: ", "short"), "p: short");
        let long_prefix = "p".repeat(2100);
        assert_eq!(
            reason_head(&long_prefix, "d").chars().count(),
            REFUSAL_MAX_CHARS
        );
    }

    #[test]
    fn delay_never_drops_below_poll_and_is_capped() {
        let p = Duration::from_millis(10);
        assert_eq!(delay(p, 0), p);
        assert_eq!(delay(p, 1), p * 2);
        assert_eq!(delay(p, 99), p * 16);
    }

    #[test]
    fn many_bad_replies_in_a_row_give_up_unreachable_never() {
        let mut r = Retry::default();
        for _ in 0..1000 {
            assert!(r.on_error(OshError::Unreachable("x".into())).is_ok());
        }
        let mut r = Retry::default();
        for _ in 0..1000 {
            assert!(r.on_error(OshError::TimedOut("x".into())).is_ok());
        }
        let mut r = Retry::default();
        for _ in 0..MAX_BAD_IN_A_ROW - 1 {
            assert!(r.on_error(OshError::Bad("x".into())).is_ok());
        }
        assert!(r.on_error(OshError::Bad("x".into())).is_err());
        assert!(
            Retry::default()
                .on_error(OshError::Refused("x".into()))
                .is_err()
        );
    }

    #[test]
    fn osh_backoff_doubles_to_five_minutes_and_resets() {
        let poll = Duration::from_secs(3);
        let now = Instant::now();
        let mut b = OshBackoff::new(poll);
        assert!(!b.active(now));
        b.failed(now);
        assert!(b.active(now) && !b.active(now + poll));
        for _ in 0..20 {
            b.failed(now);
        }
        assert_eq!(b.until, Some(now + MAX_OSH_BACKOFF));
        b.reset(poll);
        assert!(!b.active(now));
        assert_eq!(b.next, poll);
    }

    #[tokio::test(start_paused = true)]
    async fn store_io_errors_are_retried_a_bounded_number_of_times() {
        let wait = Duration::from_millis(10);
        let counter = std::cell::Cell::new(0);
        let calls = &counter;
        let flaky = |fails: u32| {
            calls.set(0);
            move || {
                calls.set(calls.get() + 1);
                let n = calls.get();
                async move {
                    if n <= fails {
                        Err(StoreError::Io("busy".into()))
                    } else {
                        Ok(n)
                    }
                }
            }
        };
        let start = Instant::now();
        assert_eq!(retry_io(3, wait, flaky(2)).await, Ok(3));
        assert_eq!(start.elapsed(), wait * 2);
        assert_eq!(
            retry_io(3, wait, flaky(5)).await,
            Err(StoreError::Io("busy".into()))
        );
        assert_eq!(calls.get(), 3);
        let not_io = || {
            calls.set(calls.get() + 1);
            async { Err::<(), _>(StoreError::NotFound("T-1".into())) }
        };
        calls.set(0);
        assert!(retry_io(3, wait, not_io).await.is_err());
        assert_eq!(calls.get(), 1);
    }

    #[test]
    fn result_with_multiline_url_is_refused() {
        let out = ExecResult {
            exit_code: 0,
            stdout: r#"{"status":"done","pr_url":"https://a\nb"}"#.into(),
            stderr: String::new(),
        };
        assert!(matches!(judge_result(&out), End::Blocked(_)));
    }
}
