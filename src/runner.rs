//! The runner: takes `queued` tickets and drives each through its stages in an osh
//! sandbox, ending as `in_review` with a pull request URL or `blocked` with a reason.
//!
//! Tickets are written only through [`Store`], as actor [`ACTOR`]. The runner never
//! deletes a sandbox and never handles a token: the repository token is named by its
//! environment variable only, and osh's bearer token lives inside the transport.

use crate::config::{Config, ContextConfig};
use crate::osh::{ExecResult, JobInfo, JobState, OshClient, OshError, OshTransport};
use crate::playbook::{
    AttachmentNote, Stage, after_stages, agent_argv, agent_prompt, before_stages,
};
use crate::runner_state::{RunRecord, RunnerState};
use crate::store::{self, Filter, Store, StoreError, TicketEntry};
use crate::ticket::{Context, Priority, Status, Ticket};
use serde_json::{Value, json};
use std::collections::HashSet;
use std::io;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;
use tokio::task::{JoinError, JoinHandle};
use tokio::time::Instant;

pub const ACTOR: &str = "runner";
pub const RESULT_FILE: &str = "/sandbox/result.json";
/// Longest reason (in chars) written to a ticket's history.
pub const REASON_MAX_CHARS: usize = 500;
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

/// The sandbox of a ticket: `millhouse-` plus the lower-cased ticket id.
pub fn sandbox_name(ticket_id: &str) -> String {
    format!("millhouse-{}", ticket_id.to_lowercase())
}

/// `prefix` followed by the end of `detail`, at most `REASON_MAX_CHARS` chars in all.
/// The prefix (a stage name, a short label) is kept whole when it fits.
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
    /// The rule: `Unreachable` is transient (osh down or restarting) and is retried
    /// without limit. `Bad` and `Refused` mean osh answered, so they are permanent faults:
    /// `Refused` gives up at once, and `Bad` gives up at the `MAX_BAD_IN_A_ROW`-th (10th)
    /// `Bad` since the last good reply (`ok` resets the count; an `Unreachable` in between
    /// does not), so one garbled reply is tolerated but a broken osh does not hold a
    /// `max_concurrent` slot forever.
    fn on_error(&mut self, e: OshError) -> Result<(), OshError> {
        match e {
            OshError::Unreachable(_) => {}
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

/// Removes a ticket id from the running set when its run ends, even by a panic.
struct RunningGuard {
    running: Arc<Mutex<HashSet<String>>>,
    id: String,
}

impl Drop for RunningGuard {
    fn drop(&mut self) {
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
                tasks: Default::default(),
                backoff: Mutex::new(OshBackoff::new(poll_interval)),
            }),
        }
    }

    /// Start runs for `queued` tickets, most urgent first and then oldest id first, until
    /// `max_concurrent` are running. Returns without waiting for them.
    ///
    /// Before claiming anything, osh is pinged once. If it cannot be reached, every ticket
    /// stays `queued` with no history written, and wakes are skipped for a pause that
    /// starts at the poll interval and doubles up to five minutes until a ping succeeds.
    pub async fn tick(&self) {
        if lock(&self.inner.backoff).active(Instant::now()) {
            return;
        }
        let entries = self
            .with_store(|s| {
                Ok(s.list(&Filter {
                    status: Some(Status::Queued),
                    ..Filter::default()
                }))
            })
            .await
            .unwrap_or_default();
        // `list` is in id order and the sort is stable, so equal priorities stay oldest first.
        let mut queued: Vec<Ticket> = entries
            .into_iter()
            .filter_map(|e| match e {
                TicketEntry::Ok { ticket, .. } => Some(ticket),
                TicketEntry::Broken { .. } => None,
            })
            .collect();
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
            }
            let guard = RunningGuard {
                running: self.inner.running.clone(),
                id: t.id.clone(),
            };
            let me = self.clone();
            let h = tokio::spawn(async move {
                // Dropped last, so the slot frees only after a crash is written down.
                let _guard = guard;
                let id = t.id;
                let run = {
                    let (me, id) = (me.clone(), id.clone());
                    tokio::spawn(async move { me.run_ticket(&id).await })
                };
                if let Err(e) = run.await {
                    me.crashed(&id, e).await;
                }
            });
            let mut tasks = lock(&self.inner.tasks);
            tasks.retain(|h| !h.is_finished());
            tasks.push(h);
        }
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
                    eprintln!("millhouse: runner task failed: {e}");
                }
            }
        }
    }

    /// Run ticket `id` from `queued` to `in_review` or `blocked` (or back to `queued`
    /// when osh cannot be reached). A ticket that is no longer `queued` is left alone.
    /// Private: runs start only through `tick`, which holds the running set.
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
                self.set_status(id, Status::Blocked, Some(r)).await;
                return;
            }
        };
        if !self
            .set_status(id, Status::Working, Some("runner: started".into()))
            .await
        {
            return;
        }
        let end = self.drive(&t, &ctx, &project).await;
        self.finish(id, end).await;
        let id2 = id.to_string();
        if let Err(e) = self.with_state(move |s| s.remove(&id2)).await {
            eprintln!("millhouse: runner: {id}: cannot clear runner state: {e}");
        }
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

    /// Everything between the claim and the final status.
    async fn drive(&self, t: &Ticket, ctx: &ContextConfig, project: &str) -> End {
        let sandbox = sandbox_name(&t.id);
        let repo_url = ctx.repo_url(project);
        match self
            .inner
            .osh
            .create_sandbox(Self::sandbox_spec(&sandbox, ctx, &repo_url))
            .await
        {
            Ok(()) => {}
            Err(OshError::Unreachable(_)) => return End::Requeue,
            Err(OshError::Refused(m)) => return End::Blocked(reason("", &m)),
            Err(e @ OshError::Bad(_)) => {
                return End::Blocked(reason("cannot create sandbox: ", &e.to_string()));
            }
        }
        let prompt = agent_prompt(t, &format!("/sandbox/{project}"), &AttachmentNote::None);
        let mut stages = before_stages(&repo_url, project, &t.id);
        stages.push(Stage {
            name: "agent",
            argv: agent_argv(&prompt),
        });
        stages.extend(after_stages());
        for stage in &stages {
            if let Err(end) = self
                .run_stage(&t.id, &sandbox, stage, ctx.stage_max_secs)
                .await
            {
                return end;
            }
        }
        self.read_result(&sandbox).await
    }

    /// One stage as an osh job: record it, start it, poll it to its end.
    async fn run_stage(
        &self,
        id: &str,
        sandbox: &str,
        stage: &Stage,
        max_secs: Option<u64>,
    ) -> Result<(), End> {
        let name = stage.name;
        let mut rec = RunRecord {
            ticket: id.to_string(),
            sandbox: sandbox.to_string(),
            stage: name.to_string(),
            job: None,
        };
        self.save(rec.clone()).await?;
        let job = match self
            .inner
            .osh
            .exec_start(sandbox, &stage.argv, max_secs)
            .await
        {
            Ok(j) => j,
            Err(OshError::Unreachable(_)) => return Err(End::Requeue),
            Err(e) => {
                return Err(End::Blocked(reason(
                    &format!("stage {name} could not start: "),
                    &e.to_string(),
                )));
            }
        };
        rec.job = Some(job.clone());
        self.save(rec).await?;
        let info = match self.wait_job(&job).await {
            Ok(i) => i,
            Err(e) => {
                return Err(End::Blocked(reason(
                    &format!("stage {name}: cannot follow job: "),
                    &e.to_string(),
                )));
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
        let tail = match self.inner.osh.job_tail(&job, TAIL_BYTES).await {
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

    /// Poll `job` every poll interval until it is no longer running. Transient errors are
    /// retried with a growing wait; only a refusal or a run of bad replies gives up.
    async fn wait_job(&self, job: &str) -> Result<JobInfo, OshError> {
        let mut retry = Retry::default();
        loop {
            tokio::time::sleep(retry.wait(self.inner.poll)).await;
            match self.inner.osh.job_status(job).await {
                Ok(i) if i.state == JobState::Running => retry.ok(),
                Ok(i) => return Ok(i),
                Err(e) => retry.on_error(e)?,
            }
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
                        return End::Blocked(reason(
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

    /// A run ended by a panic: block the ticket and drop its record, so the slot can go to
    /// other tickets. The panic message is cut to `PANIC_TEXT_CHARS`.
    async fn crashed(&self, id: &str, e: JoinError) {
        eprintln!("millhouse: runner: {id}: run crashed");
        let text = panic_text(e);
        let r = if text.trim().is_empty() {
            "runner crashed".to_string()
        } else {
            format!("runner crashed: {}", text.trim())
        };
        self.set_status(id, Status::Blocked, Some(r)).await;
        let id2 = id.to_string();
        if let Err(e) = self.with_state(move |s| s.remove(&id2)).await {
            eprintln!("millhouse: runner: {id}: cannot clear runner state: {e}");
        }
    }

    async fn finish(&self, id: &str, end: End) {
        match end {
            End::Review(url) => {
                let (id2, url2) = (id.to_string(), url.clone());
                match self
                    .with_store(move |s| s.set_pr_url(&id2, &url2, ACTOR))
                    .await
                {
                    Ok(_) => {
                        self.set_status(id, Status::InReview, None).await;
                    }
                    Err(e) => {
                        let r = reason("cannot save pr_url: ", &e.to_string());
                        self.set_status(id, Status::Blocked, Some(r)).await;
                    }
                }
            }
            End::Blocked(r) => {
                self.set_status(id, Status::Blocked, Some(r)).await;
            }
            End::Requeue => {
                self.set_status(
                    id,
                    Status::Queued,
                    Some("osh unreachable, will retry".into()),
                )
                .await;
            }
        }
    }

    /// Set a status as the runner; logs and returns false on failure.
    async fn set_status(&self, id: &str, status: Status, note: Option<String>) -> bool {
        let id2 = id.to_string();
        match self
            .with_store(move |s| s.set_status(&id2, status, note.as_deref(), ACTOR))
            .await
        {
            Ok(_) => true,
            Err(e) => {
                eprintln!("millhouse: runner: {id}: {e}");
                false
            }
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
