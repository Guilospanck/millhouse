//! The runner: takes `queued` tickets and drives each through its stages in an osh
//! sandbox, ending as `in_review` with a pull request URL or `blocked` with a reason.
//!
//! Tickets are written only through [`Store`], as actor [`ACTOR`]. The runner never
//! deletes a sandbox and never handles a token: the repository token is named by its
//! environment variable only, and osh's bearer token lives inside the transport.

use crate::agent_setup::AgentSetup;
use crate::claude_login::{self, CLAUDE_PROVIDER, TokenHealth, TokenState, is_login_error};
use crate::config::{Config, ContextConfig, read_osh_token};
use crate::follow::{FOLLOW_EVERY, Followers};
use crate::gh::github_slug;
use crate::images::{LineImage, MAX_IMAGE_BYTES, MAX_IMAGES, NewImage, image_ext, image_type};
pub use crate::images::{MessageError, Sent};
use crate::live::{FirstLine, is_blank};
use crate::osh::{
    HttpTransport, JobInfo, JobState, OshClient, OshError, OshTransport, OutputReader,
    SandboxDeleted,
};
use crate::playbook::{
    Action, AttachmentNote, CLEANUP_SCRIPT, FOLLOW_UP, Phase, PlanStep, PromptKind,
    REMOVE_CLONE_SCRIPT, SavedPlan, TicketFiles, build_plan, continue_prompt, follow_up_plan,
    prompt_of, renewed_prompt, step_id,
};
use crate::playbooks::{self, PlaybookFile};
use crate::pricing::is_usage_limit;
use crate::projects::{PROJECTS_DIR, ProjectFile, check_repo_url, read_project};
use crate::runner_state::{
    Asked, Chat, ImageCall, ImageFail, ImageRef, KeptSession, Message, Mode, Queued, RunRecord,
    RunnerState, RunnerStatus, SessionRun, StepProgress, StepTime, Teardown, TicketState, Turn,
    WaitReason,
};
use crate::session_ctl::{
    Control, NEXT_COMMAND, NEXT_COMMAND_PLUGIN, REPORTER_VERSION, SessionCtl, Start, events_path,
    new_uuid,
};
use crate::session_events::{Report, SessionEvent, SessionView, Stamped, Verdict, parse_line};
use crate::store::{self, Filter, IfStatus, NEEDS_A_PROJECT, Store, StoreError, TicketEntry};
use crate::ticket::{Context, Priority, Question, Status, Ticket};
use crate::ticket_id::TicketId;
use crate::transcripts::{FORMAT_SESSION, FORMAT_SHELL, StepMeta, TranscriptWriter, Transcripts};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;
use time::OffsetDateTime;
use tokio::sync::broadcast::{self, error::RecvError};
use tokio::task::{JoinError, JoinHandle};
use tokio::time::Instant;

pub const ACTOR: &str = "runner";
/// Longest job-output reason (in chars) written to a ticket's history; keeps the end.
pub const REASON_MAX_CHARS: usize = 500;
/// Longest osh error or refusal (in chars) written to a ticket's history; keeps the start,
/// where osh's steps are.
pub const REFUSAL_MAX_CHARS: usize = 2000;
/// Job output fetched for a failure reason; at least `REASON_MAX_CHARS` chars of UTF-8.
const TAIL_BYTES: usize = REASON_MAX_CHARS * 4;
/// How long one toolchain install may run in the sandbox (downloads included).
const TOOLCHAIN_INSTALL_SECS: u64 = 1200;
/// Consecutive transient errors double the wait between polls up to `2^MAX_BACKOFF_STEPS`
/// poll intervals.
const MAX_BACKOFF_STEPS: u32 = 4;
/// Bad replies in a row before a run gives up: one is transient, this many are not.
const MAX_BAD_IN_A_ROW: u32 = 10;
/// How often a run waiting on a sandbox's apply lock looks whether a Claude setup sync holds it.
const APPLY_WAIT_POLL: Duration = Duration::from_millis(100);
/// The history note of a run sent back to `queued` because its sandbox is being moved.
pub const MOVE_REQUEUE_NOTE: &str =
    "runner: the sandbox is being moved to a new image; the ticket starts once it is back";
/// The longest `Runner::message` takes: one osh call and the wait for the session to take
/// what it is typed. A client waits longer than this.
pub const MESSAGE_MAX_WAIT: Duration = Duration::from_secs(crate::osh::CALL_TIMEOUT.as_secs() + 30);

/// How long [`Runner::stop_project`] waits for a project's runs to end: an osh call in
/// flight ends before its run sees the removal marker.
pub const PROJECT_STOP_WAIT: Duration =
    Duration::from_secs(crate::osh::CALL_TIMEOUT.as_secs() + 30);
/// Longest runner-wide pause after failed reachability checks.
const MAX_OSH_BACKOFF: Duration = Duration::from_secs(300);
/// The first pause of a context after a Claude usage-limit hit.
const PAUSE_FIRST: Duration = Duration::from_secs(15 * 60);
/// The longest such pause; further hits double it up to this.
const PAUSE_MAX: Duration = Duration::from_secs(60 * 60);
/// Most chars of a panic message kept in a `runner crashed` reason.
const PANIC_TEXT_CHARS: usize = 200;
/// The tag of a project's first ticket: its failed `prepare` step gets `setup_hint`.
pub use crate::projects::SETUP_TAG;

mod image_flow;
pub mod migration;
pub use image_flow::{ImageAnswer, ImageChoice, ImagePreview};

/// What the reason of a `setup` ticket's failed `prepare` step ends with: a clone failure
/// cannot be told apart from others, and a token limited to selected repositories is the
/// likely cause for a new repository.
pub fn setup_hint(repo_url: &str) -> String {
    let repo = github_slug(repo_url)
        .map(|(o, n)| format!("{o}/{n}"))
        .unwrap_or_else(|| repo_url.to_string());
    format!(
        "if the agent token is limited to selected repositories, add {repo} at https://github.com/settings/personal-access-tokens"
    )
}

/// The end of `why`, a new line and the whole `hint`, at most `REASON_MAX_CHARS` chars.
fn reason_with_hint(why: &str, hint: &str) -> String {
    let room = REASON_MAX_CHARS.saturating_sub(hint.chars().count() + 1);
    if room == 0 {
        return hint.chars().take(REASON_MAX_CHARS).collect();
    }
    let why = reason("", why);
    let n = why.chars().count();
    let tail: String = why.chars().skip(n.saturating_sub(room)).collect();
    format!("{tail}\n{hint}")
}

/// `end` with the setup hint for `repo_url` added when the run of a `setup` ticket
/// blocked at its `prepare` step.
fn setup_hinted(end: End, setup: bool, plan: &SavedPlan, repo_url: &str) -> End {
    match end {
        End::Blocked(why)
            if setup
                && plan
                    .steps
                    .get(plan.index)
                    .is_some_and(|s| s.phase == Phase::Prepare) =>
        {
            End::Blocked(reason_with_hint(&why, &setup_hint(repo_url)))
        }
        end => end,
    }
}

fn is_setup(t: &Ticket) -> bool {
    t.tags.iter().any(|g| g == SETUP_TAG)
}

/// A ticket with this tag runs without its attachments (no osh share is asked for).
pub const NO_ATTACHMENTS_TAG: &str = "no-attachments";
/// First line of the reason when osh refuses the share folder `path`; osh's message follows.
fn share_hint(path: &Path) -> String {
    format!(
        "osh refused the sandbox's share folder {}; run `millhouse setup` to allow it",
        path.display()
    )
}
/// Reason for a `working` ticket whose run a restart cannot pick up again.
pub const LOST_RUN: &str = "runner restarted and lost the run";
/// History note when the owner moved a ticket out of `working` mid-run.
pub const CANCELLED_NOTE: &str = "runner: cancelled, ticket left working";

/// Why a ticket cannot move to another project while the runner still stops its run.
pub const MOVE_WHILE_STOPPING: &str =
    "the runner is still stopping this ticket; try again in a moment";
/// History note (a comment) once a `done` ticket's worktree and local branch are gone; the
/// variants for a gone sandbox or a failed cleanup continue the same text.
pub const CLEANED_NOTE: &str = "runner: cleaned up";
/// Most `done` tickets cleaned in one tick, so a tick stays short.
const CLEAN_PER_TICK: usize = 3;

/// Why a step blocked whose session was gone [`START_GRACE`] after its start.
pub const SESSION_START_LOST: &str = "could not start the agent's session";
/// How long after a start the session must still be there.
const START_GRACE: Duration = Duration::from_secs(10);
/// How long held messages wait for an idle stop of a session no run follows.
const HELD_WAIT: Duration = Duration::from_secs(60 * 60);
/// How often a prompt step's usage is read from the session files while it runs.
const TALLY_EVERY: Duration = Duration::from_secs(30);
/// How often a prompt step's follow loop (and the no-run typer) reads the session's
/// events, at most: about 2 s (spec), whatever `poll_secs` is.
const SESSION_POLL: Duration = Duration::from_secs(2);
/// How often `wait_started` looks for the `session_start` of a session it just started.
const START_POLL: Duration = Duration::from_millis(500);
/// How many times one step's session is resumed after it went away, before the ticket
/// blocks (a session that dies on every resume would re-read the whole conversation).
const MAX_SESSION_RESTARTS: usize = 3;
/// Ruling C23: a step offered to an idle, unsteered session that has taken nothing since
/// (no prompt event) is offered once more after this long...
const RETYPE_AFTER: Duration = Duration::from_secs(60);
/// ...and the ticket blocks this long after that.
const UNTAKEN_AFTER_RETYPE: Duration = Duration::from_secs(240);
/// The longest paste of held messages, in bytes: well under Linux's 128 KiB limit on
/// one argument (the text is one argument of the typing script). What does not fit is
/// typed at the next stop.
const PASTE_MAX_BYTES: usize = 64 * 1024;
/// How much of a session file one tally read takes.
const TALLY_SLICE_BYTES: u64 = 1024 * 1024;
/// How much of the event file one fold read takes.
const EVENT_SLICE_BYTES: u64 = 1024 * 1024;
/// History note when a pending follow-up has no session or message to resume with: the
/// run is an ordinary one.
const FOLLOW_UP_DROPPED: &str = "runner: follow-up dropped: no agent session";
/// Longest answer the owner may give, in characters.
pub const ANSWER_MAX_CHARS: usize = 4000;
/// Characters of a question quoted in a history line.
const QUOTE_CHARS: usize = 200;
/// The note when millhouse's Mac-only question is withdrawn by the step's `step_done`.
const MAC_WITHDRAWN: &str = "millhouse: question withdrawn, the agent finished the step";
/// The note of a Mac-only question dropped at a `step_stuck` whose report could not be put
/// aside (`Runner::stuck_on_mac`).
const MAC_UNKEPT: &str =
    "millhouse: question withdrawn, it could not be kept; the agent's report is judged";
/// The actor of an answer.
const OWNER: &str = "owner";
/// The history note of a ticket sent back to `queued` for a follow-up run.
/// How many times a message's follow-up start tries to move a ticket the owner keeps
/// moving between `backlog`, `blocked` and `in_review`.
const FOLLOW_UP_MOVE_TRIES: usize = 3;
const FOLLOW_UP_NOTE: &str = "runner: follow-up run for the owner's message";

/// Prints `<size>\t<name>` for each regular file (no links, no folders) of the folder
/// `$1`, one per line; a missing folder prints nothing. Fixed text: the folder is only
/// ever an argument.
const SCREENSHOT_LIST: &str = r#"cd "$1" 2>/dev/null || exit 0
for f in *; do
  [ -f "$f" ] && [ ! -L "$f" ] || continue
  case "$f" in *'
'*) continue ;; esac
  printf '%s\t%s\n' "$(wc -c < "$f" | tr -d ' ')" "$f"
done"#;
/// Prints file `$2` of folder `$1` as base64. Fixed text.
const SCREENSHOT_READ: &str = r#"base64 < "$1/$2""#;
/// Most screenshots saved per run.
const SCREENSHOT_MAX_FILES: usize = 20;
/// Time limit of one screenshot read.
const SCREENSHOT_READ_SECS: u64 = 300;

/// Reason when a sandbox create got no answer in time: osh may still be creating it, and a
/// second create would collide with it.
pub const CREATE_TIMED_OUT: &str =
    "osh did not answer sandbox creation in time; check the sandbox and queue again";

/// How a run waits for a sandbox whose create timed out, which osh may still be making:
/// it lists the sandboxes every `poll` until the sandbox is `Ready`, for up to `limit`
/// from the timeout.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CreateWait {
    pub poll: Duration,
    pub limit: Duration,
}

impl Default for CreateWait {
    fn default() -> Self {
        CreateWait {
            poll: Duration::from_secs(10),
            limit: Duration::from_secs(20 * 60),
        }
    }
}

/// Reason when a run waited the whole `CreateWait::limit` for sandbox `name`.
fn still_creating(name: &str) -> String {
    format!(
        "sandbox {name} was still being created after 20 minutes; queue it again once osh has finished"
    )
}

/// Reason when a stage's start request got no reply: the stage may or may not be running.
/// Whether a failed job start may have reached osh and started the job: then starting it
/// again could run a second copy.
fn may_have_started(e: &OshError) -> bool {
    matches!(e, OshError::Unreachable(_) | OshError::TimedOut(_))
}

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

/// A context's pause after a Claude usage-limit hit, in memory only. Its Claude steps
/// wait, and none of its tickets is claimed, until `until`.
struct ClaudePause {
    until: Instant,
    /// `until` on the wall clock, for the owner.
    wall_until: OffsetDateTime,
    /// When the current pause began.
    began: Instant,
    /// The length the next doubling hit sets.
    next: Duration,
    last_hit: Instant,
}

impl ClaudePause {
    fn new(now: Instant, wall: OffsetDateTime) -> Self {
        ClaudePause {
            until: now + PAUSE_FIRST,
            wall_until: wall + PAUSE_FIRST,
            began: now,
            next: (PAUSE_FIRST * 2).min(PAUSE_MAX),
            last_hit: now,
        }
    }

    fn active(&self, now: Instant) -> bool {
        now < self.until
    }

    /// A further hit, from a step that started at `started`. Only a step that started
    /// after the current pause began doubles it; hits at about the same time count once.
    /// A pause already over is begun again at its length.
    fn hit(&mut self, started: Instant, now: Instant, wall: OffsetDateTime) {
        self.last_hit = now;
        let len = if started > self.began {
            let len = self.next;
            self.next = (len * 2).min(PAUSE_MAX);
            len
        } else if !self.active(now) {
            self.until - self.began
        } else {
            return;
        };
        self.until = now + len;
        self.wall_until = wall + len;
        self.began = now;
    }
}

/// `t` as `HH:MM` (UTC).
fn hh_mm(t: OffsetDateTime) -> String {
    let t = t.to_offset(time::UtcOffset::UTC);
    format!("{:02}:{:02}", t.hour(), t.minute())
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

/// The sandbox of a project: `mh-`, the context's initial (`p` or `w`), `-`, and the
/// project's slug, such as `mh-p-millhouse`. osh leaves an existing sandbox as it is
/// (providers and repo grant included), so the context is part of the name: a project run
/// in another context never reuses the old one's credentials. The OpenShell gateway refuses
/// names over `SANDBOX_NAME_MAX` characters, so a long slug is shortened (see `slug`).
pub fn sandbox_name(context: Context, project: &str) -> String {
    let c = match context {
        Context::Personal => 'p',
        Context::Work => 'w',
    };
    format!("mh-{c}-{}", slug(project))
}

/// The longest slug that fits the name as it is.
const SLUG_MAX: usize = 14;
/// The part of a long slug that is kept, before `-` and the 4 hex chars of the hash.
const SLUG_KEPT: usize = 9;

/// The project lower-cased, each char outside `a-z0-9-` turned into `-`. One over
/// `SLUG_MAX` chars keeps its first `SLUG_KEPT` chars, `-`, and 4 hex chars of the FNV-1a
/// hash of the full project name, so two long names with the same start stay apart.
fn slug(project: &str) -> String {
    let s: String = project
        .to_lowercase()
        .chars()
        .map(|c| {
            if c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' {
                c
            } else {
                '-'
            }
        })
        .collect();
    if s.len() <= SLUG_MAX {
        return s;
    }
    let hash = project.bytes().fold(0x811c_9dc5_u32, |h, b| {
        (h ^ u32::from(b)).wrapping_mul(0x0100_0193)
    });
    format!("{}-{:04x}", &s[..SLUG_KEPT], hash & 0xffff)
}

/// The longest sandbox name the OpenShell gateway accepts.
pub const SANDBOX_NAME_MAX: usize = 19;

/// The comment for a toolchain a run's detection added to `project`.
fn found_note(project: &str, a: &crate::toolchains::Added) -> String {
    let places = a.found_in.join(", ");
    let image = crate::toolchains::entry(a.id).is_some_and(|e| e.needs_root());
    match (a.strong, image) {
        (true, _) => format!(
            "runner: found {} ({places}); added to {project}'s toolchains",
            a.id
        ),
        (false, true) => format!(
            "runner: found {} ({places}) below the top folder; added as a suggestion (it needs a new image): the run goes on without it",
            a.id
        ),
        (false, false) => format!(
            "runner: found {} ({places}) below the top folder; added to {project}'s toolchains",
            a.id
        ),
    }
}

/// `prefix` followed by the start of `detail`, at most `REFUSAL_MAX_CHARS` chars in all:
/// for osh's messages, whose steps come first. The prefix is kept whole when it fits.
fn reason_head(prefix: &str, detail: &str) -> String {
    let all = format!("{prefix}{detail}");
    if all.chars().count() <= REFUSAL_MAX_CHARS {
        return all;
    }
    all.chars().take(REFUSAL_MAX_CHARS).collect()
}

/// Ticket `id` as a full name, for the names it has in a sandbox (folder, branch, tmux
/// session); the error says why it is none.
fn tid(id: &str) -> Result<TicketId, String> {
    id.parse::<TicketId>().map_err(|e| e.to_string())
}

/// Ticket `id`'s flat name, the name of its folders on the host (share, message images).
fn flat_of(id: &str) -> io::Result<String> {
    tid(id).map(|t| t.flat()).map_err(io::Error::other)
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

impl<T: OshTransport> Runner<T> {
    /// The error for a project whose context this computer's config lacks.
    fn missing_context(&self, c: Context) -> String {
        let home = self.inner.projects_dir.as_deref().and_then(Path::parent);
        crate::config::missing_context_text(context_name(c), &self.contexts().names(), home)
    }

    /// The contexts now: the config's, or the shared set once [`Runner::set_contexts`] gave one.
    fn contexts(&self) -> crate::config::LiveContexts {
        self.inner
            .contexts
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Reads the contexts from `live`, which the server adds to while it runs.
    pub fn set_contexts(&self, live: crate::config::LiveContexts) {
        *self
            .inner
            .contexts
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = live;
    }
}

fn context_name(c: Context) -> &'static str {
    match c {
        Context::Personal => "personal",
        Context::Work => "work",
    }
}

/// Why [`Runner::answer`] did not take an answer.
#[derive(Debug, PartialEq)]
pub enum AnswerError {
    /// The ticket is not `needs_you`.
    NotWaiting,
    /// No run of this runner waits for an answer on the ticket.
    NoRun,
    /// Over `ANSWER_MAX_CHARS` characters.
    TooLong,
    Empty,
    /// `NEXT_COMMAND` (either form) or text starting with `<task-notification>`: the session would not
    /// take it as the answer.
    Reserved,
    Store(String),
    /// The ticket's project (named) is being removed.
    Removing(String),
}

impl std::fmt::Display for AnswerError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AnswerError::NotWaiting => write!(f, "the ticket is not waiting for an answer"),
            AnswerError::NoRun => write!(f, "no run waits for an answer on this ticket"),
            AnswerError::TooLong => write!(f, "an answer is at most {ANSWER_MAX_CHARS} characters"),
            AnswerError::Empty => write!(f, "the answer is empty"),
            AnswerError::Reserved => write!(
                f,
                "an answer cannot be /next or start with <task-notification>: the session would not take it as the answer"
            ),
            AnswerError::Store(e) => write!(f, "{e}"),
            AnswerError::Removing(p) => write!(f, "{}", crate::projects::being_removed(p)),
        }
    }
}

/// What [`Runner::hand_back`] did once steering was cleared.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HandBack {
    /// The session was idle: `NEXT_COMMAND_PLUGIN` was typed into it.
    Typed,
    /// The session was busy: at its next stop the Stop hook hands the waiting step over,
    /// or the run types `NEXT_COMMAND_PLUGIN`.
    Cleared,
}

/// Why [`Runner::hand_back`] did nothing.
#[derive(Debug, PartialEq)]
pub enum HandBackError {
    /// No run of this runner follows a session of the ticket.
    NoSession,
    /// The ticket is `done`.
    Done,
    /// The session is not running, and it was not to be started.
    Closed,
    Store(String),
    /// The ticket's project (named) is being removed.
    Removing(String),
    /// The ticket's sandbox (named) is being moved to a new image.
    Moving(String),
}

impl std::fmt::Display for HandBackError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            HandBackError::NoSession => write!(f, "no run follows a session of this ticket"),
            HandBackError::Done => write!(f, "the ticket is done"),
            HandBackError::Closed => write!(f, "the agent's session is closed"),
            HandBackError::Store(e) => write!(f, "{e}"),
            HandBackError::Removing(p) => write!(f, "{}", crate::projects::being_removed(p)),
            HandBackError::Moving(s) => write!(f, "{}", migration::being_moved(s)),
        }
    }
}

/// What a run knows of its ticket's session, shared with [`Runner::hand_back`],
/// [`Runner::set_ask_before`] and owner messages. Its lock is held around every
/// `NEXT_COMMAND_PLUGIN`, answer or message typed and every give, so two of them never go into
/// one idle stop.
struct LiveSession {
    sandbox: String,
    files: TicketFiles,
    /// The session is idle, as the run last read it (busy until the run's first read).
    idle: bool,
    /// `hand_back` typed `NEXT_COMMAND_PLUGIN`, or a message was typed: the session is busy until
    /// its next stop (a prompt event read clears it).
    typed: bool,
    /// What `hand_back` typed was `NEXT_COMMAND_PLUGIN`: the run's bound on a step not
    /// taken (ruling C23) counts from it.
    typed_next: bool,
    /// `hand_back` found the session busy: at its next unblocked stop the run clears
    /// steering in its view and types `NEXT_COMMAND_PLUGIN` for a waiting step (held or not).
    /// The owner prompting again, or a step given, drops it.
    release: bool,
    /// The run started the session with no first prompt: once its `session_start` is
    /// read, it waits at its input (idle), though no stop says so.
    bare_start: bool,
    /// The event file's size when a message was last typed with no run following the
    /// session (`type_now`): it is idle only once a stop follows from there.
    quiet_mark: Option<u64>,
}

type LiveSessions = Arc<Mutex<HashMap<String, Arc<tokio::sync::Mutex<LiveSession>>>>>;

/// What a prompt step's follow loop watches besides its events.
struct Watch {
    context: Option<Context>,
    /// The step's budget, estimated dollars.
    max_usd: Option<f64>,
    /// When the step was given this time (for the context's usage-limit pause).
    run_started: Instant,
}

/// The directory of the sub-agent transcripts that go with a session file.
fn subagent_dir(transcript: &str) -> String {
    format!(
        "{}/subagents",
        transcript.strip_suffix(".jsonl").unwrap_or(transcript)
    )
}

/// The end of a step whose usage has reached its budget.
fn over_budget(name: &str, sess: &SessionRun, watch: &Watch) -> Option<StepFail> {
    let max = watch.max_usd?;
    (sess.tally.usd >= max).then(|| {
        StepFail::Fatal(End::Blocked(format!(
            "{name} hit its budget (~${:.2}, estimate)",
            sess.tally.usd
        )))
    })
}

/// How a ticket's run ends.
#[derive(Debug, Clone, PartialEq)]
enum End {
    /// The agent opened this pull request.
    Review(String),
    Blocked(String),
    /// Blocked for a reason a client can act on: the ticket's `blocked_kind`.
    Tagged(String, &'static str),
    /// osh could not be reached before the work got going: back to `queued` for the next
    /// wake.
    Requeue,
    /// The owner moved the ticket out of `working`; its job was cancelled.
    Cancelled,
    /// The ticket's sandbox is being moved to a new image (`build and move`) and the run
    /// stopped between steps, as a server shutdown would stop it: its record is kept and
    /// its ticket's status left as it is; the move resumes it once the sandbox is back.
    Parked,
    /// The sandbox is being moved and the run had not reached its first step: back to
    /// `queued`, started once the move ends.
    MoveRequeue,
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

/// The session as a run's start found it: the view its events gave, and the event-file
/// offset the run's events are applied from (`None`: the file's size at the first prompt
/// step).
#[derive(Default)]
struct Seed {
    view: SessionView,
    from: Option<u64>,
}

/// Why a step did not pass.
enum StepFail {
    /// A fresh agent may get past it: a retry starts if any remain. The reason is cut to
    /// length already.
    Roadblock(String),
    /// The run ends here.
    Fatal(End),
    /// Claude's usage limit stopped the step: run it again once its context's pause ends.
    Again,
    /// The step did not start: its context was paused just before.
    Paused,
    /// The step's session went away mid-step: it is resumed and the step given again
    /// (`run_prompt`), with the question still pending, if any.
    Gone(Option<Box<Asked>>),
    /// A session did not get going: a roadblock with reason `why` (`SESSION_START_LOST`),
    /// whose retry is told `detail`.
    SessionLost { why: &'static str, detail: String },
}

/// A follow-up run's start: the kept session it resumes and the queued message it
/// answers, as its first line gives it.
struct FollowUpStart {
    session: KeptSession,
    message: Queued,
    first: String,
}

/// What the first line of `plan`'s current step is: the owner's message for a follow-up,
/// or a step resumed with the owner's answer, else its prompt.
fn first_line_of(plan: &SavedPlan, asked: Option<&Asked>) -> FirstLine {
    let kept = plan
        .steps
        .get(plan.index)
        .is_some_and(|s| s.claude && matches!(s.name.as_str(), FOLLOW_UP));
    if kept || asked.is_some_and(|a| a.answer.is_some()) {
        FirstLine::Owner
    } else {
        FirstLine::Prompt
    }
}

/// Whether `kept` holds a message for the session besides `plan`'s follow-up message
/// (which is that run's prompt).
fn held_besides(kept: &TicketState, plan: &SavedPlan) -> bool {
    let own = plan.resumed.as_ref().and_then(|r| r.message.as_ref());
    kept.queue.iter().any(|q| Some(q) != own)
}

/// What the session's prompt hook takes as Claude's own turn (`<task-notification>`):
/// typed for the owner, it would be neither steering nor an answer.
const TASK_NOTIFICATION: &str = "<task-notification>";

/// Whether owner text typed into a session would not be taken as the owner's: it starts
/// with [`TASK_NOTIFICATION`].
fn reserved(text: &str) -> bool {
    text.trim_start().starts_with(TASK_NOTIFICATION)
}

/// What an owner message is typed as: its text, then one `[image: <path>]` line per image
/// as the sandbox sees it.
fn typed_line(text: &str, images: &[LineImage]) -> String {
    let mut parts: Vec<String> = Vec::new();
    if !text.is_empty() {
        parts.push(text.to_string());
    }
    parts.extend(images.iter().map(|i| format!("[image: {}]", i.path)));
    parts.join("\n")
}

/// Whether `next` still goes into a paste of `parts` (joined by a blank line) within
/// [`PASTE_MAX_BYTES`]; the first part always does.
fn fits_paste(parts: &[String], next: &str) -> bool {
    let len: usize = parts.iter().map(|p| p.len() + 2).sum();
    parts.is_empty() || len + next.len() <= PASTE_MAX_BYTES
}

/// How a failed step counts: a failed `prepare` or `before` step blocks at once (a fresh
/// agent cannot fix a failed clone); any other is a roadblock.
fn failed(step: &PlanStep, why: String) -> StepFail {
    match step.phase {
        Phase::Prepare | Phase::Before => StepFail::Fatal(End::Blocked(why)),
        Phase::Agent | Phase::After | Phase::OnRoadblock | Phase::Last => StepFail::Roadblock(why),
    }
}

/// Whether a file name from the sandbox is a screenshot we take: an image extension, and
/// no `/`, control character or leading `.`.
fn screenshot_name_ok(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    !name.is_empty()
        && !name.starts_with('.')
        && !name.contains('/')
        && !name.contains(char::is_control)
        && [".png", ".jpg", ".jpeg", ".webp"]
            .iter()
            .any(|e| lower.ends_with(e))
}

/// Now, UTC, as `YYYYMMDDTHHMMSS`.
fn utc_stamp() -> String {
    let f = time::macros::format_description!("[year][month][day]T[hour][minute][second]");
    time::OffsetDateTime::now_utc()
        .format(f)
        .unwrap_or_default()
}

/// The record of `plan` at its current step, with the question that step asked, if any.
fn record(
    id: &str,
    sandbox: &str,
    plan: &SavedPlan,
    job: Option<String>,
    asked: Option<&Asked>,
    session: Option<&SessionRun>,
) -> RunRecord {
    RunRecord {
        ticket: id.to_string(),
        sandbox: sandbox.to_string(),
        stage: plan
            .steps
            .get(plan.index)
            .map_or("end", |s| s.name.as_str())
            .to_string(),
        job,
        plan: Some(plan.clone()),
        asked: asked.cloned(),
        session: session.cloned(),
    }
}

/// Whether `rec` waits for the answer to its question: its current step is the one that
/// asked.
fn waits_for_answer(rec: &RunRecord) -> bool {
    rec.asked
        .as_ref()
        .is_some_and(|a| rec.plan.as_ref().is_some_and(|p| step_id(p.index) == a.job))
}

/// The stage of `rec` when its run is not an interactive one (a record saved before steps
/// were prompts to a session): its Claude steps were `claude -p` jobs, which no runner
/// follows now, so such a record is blocked, never resumed.
fn headless_run(rec: &RunRecord) -> Option<&str> {
    match &rec.plan {
        Some(p) if p.interactive => None,
        _ => Some(rec.stage.as_str()),
    }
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

/// Removes a ticket id from the running, admitted and waiting sets when its run ends,
/// even by a panic.
struct RunningGuard {
    running: Arc<Mutex<HashSet<String>>>,
    admitted: Arc<Mutex<HashSet<String>>>,
    waiting: Arc<Mutex<HashSet<String>>>,
    live: LiveSessions,
    status: RunnerStatus,
    id: String,
}

impl Drop for RunningGuard {
    fn drop(&mut self) {
        lock(&self.live).remove(&self.id);
        lock(&self.waiting).remove(&self.id);
        lock(&self.admitted).remove(&self.id);
        self.status.clear_pre_wait(&self.id);
        // Before leaving `running`: once it is left, `tick` may start the ticket again
        // and mark it active, which this must not clear.
        self.status.set_active(&self.id, false);
        lock(&self.running).remove(&self.id);
    }
}

fn lock<V>(m: &Mutex<V>) -> MutexGuard<'_, V> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

type FollowUpHook = Arc<dyn Fn(&str) + Send + Sync>;

struct Inner<T: OshTransport> {
    store: Store,
    osh: Arc<OshClient<T>>,
    /// The tickets' interactive sessions, through `osh`.
    ctl: SessionCtl<T>,
    cfg: Config,
    /// The contexts, read through here (not `cfg.contexts`) so one added while running is seen.
    contexts: Mutex<crate::config::LiveContexts>,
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
    /// Transcript saves still going, with their ticket ids: they hold no slot and outlive
    /// their runs.
    saves: Mutex<Vec<(String, JoinHandle<()>)>>,
    backoff: Mutex<OshBackoff>,
    status: RunnerStatus,
    playbooks_dir: Option<PathBuf>,
    projects_dir: Option<PathBuf>,
    shares_dir: Option<PathBuf>,
    transcripts: Option<Transcripts>,
    /// Installs the owner's agent setup into a sandbox; `None` installs nothing.
    agent_setup: Option<AgentSetup>,
    /// Saves a transcript reads through, when set (the followers' own osh client in
    /// `start_with`); else the runner's.
    save_osh: Mutex<Option<Arc<dyn OutputReader>>>,
    /// Set when the server shuts down: `tick` claims nothing more.
    closed: std::sync::atomic::AtomicBool,
    /// Claude usage-limit pauses per context.
    pauses: Mutex<HashMap<Context, ClaudePause>>,
    /// Runs waiting for a usage-limit pause to end or for the owner's answer: a subset of
    /// `running` holding no slot, and not counted against `max_concurrent` when `tick`
    /// claims tickets.
    waiting: Arc<Mutex<HashSet<String>>>,
    /// The session of each run that gave a prompt step, until the run ends.
    live: LiveSessions,
    /// Held while an answer is saved to a record and the ticket, and while a waiting run
    /// looks at both, so the run never sees one without the other.
    answering: tokio::sync::Mutex<()>,
    /// Held by the end of a run from `finish` to its "queue left → follow-up" check
    /// (`after_run`), so a message routed to the queue under it can never land after that
    /// check.
    routing: tokio::sync::Mutex<()>,
    /// One lock per sandbox name, held around its `sandbox_apply`: osh lists, then
    /// creates, so two runs of one project applying at once could create it twice. The
    /// second waits for the first, then gets `unchanged`. A name's lock is dropped once no
    /// run holds or waits on it.
    applying: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    /// Sandbox names whose Claude setup sync runs now, under their apply lock: a run that
    /// waits on that lock tells why.
    syncing: Mutex<HashSet<String>>,
    /// Sandbox names whose `sandbox_apply` timed out, with when: osh may still be
    /// creating them, so a run of one waits (see `wait_created`) instead of applying.
    creating: Mutex<HashMap<String, Instant>>,
    create_wait: CreateWait,
    /// Notes on how a step was judged, written once the record shows the judgement (see
    /// [`Runner::note_later`]).
    later: Mutex<HashMap<String, Vec<String>>>,
    /// Test support: called with the ticket id right before a message's follow-up start
    /// moves the ticket to `queued`.
    before_follow_up_move: Mutex<Option<FollowUpHook>>,
    /// One lock per ticket id, held by a message with images from saving them to its
    /// routing's end, and while the ticket's unused images are removed, so none is
    /// removed before it is queued. A ticket's lock is dropped once nothing holds it.
    images: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    /// Tickets with a task typing their held messages at the session's next idle stop
    /// while no run follows it (see `spawn_held_typer`).
    typers: Mutex<HashSet<String>>,
    /// One gate per Claude provider: at most one token check of it at a time.
    token_checks: Mutex<HashMap<String, Arc<TokenGate>>>,
    /// Held while a pasted Claude token is stored and rechecked: one store at a time.
    token_store: tokio::sync::Mutex<()>,
    /// Hands a pasted Claude token to osh (`osh mcp provider update`); none stores nothing.
    provider_update: Mutex<Option<Arc<dyn crate::setup::guided::ProviderAdd>>>,
    /// Checks a pasted Claude token before it is stored (this computer's `claude -p`);
    /// none can check nothing, so a token is stored only when the owner chooses to.
    token_precheck: Mutex<Option<Arc<crate::claude_precheck::HostClaude>>>,
    /// Session starts, hand-backs, messages and pasted images under way, per sandbox: a
    /// move closes the sandbox's sessions only once none is (see `Runner::sandbox_op`).
    sandbox_ops: Arc<Mutex<HashMap<String, usize>>>,
    /// Sandboxes whose image flow work runs now: no ticket of theirs is admitted.
    imaging: Mutex<HashSet<String>>,
    /// The confirm code of each project's latest image preview, in memory only.
    image_codes: Mutex<HashMap<String, image_flow::Code>>,
    /// Sandboxes with a move marker (`build and move`, see [`migration`]): no ticket of
    /// theirs is admitted, a run stops between steps (parked) or goes back to `queued`
    /// at the apply lock, nothing else touches the sandbox.
    moving: Mutex<HashSet<String>>,
    /// How long a move waits for the sandbox's runs to stop (the removal's wait).
    move_wait: Mutex<Duration>,
    /// How long a move waits for osh to stop listing a sandbox whose delete timed out,
    /// and between looks.
    gone_wait: Mutex<(Duration, Duration)>,
}

/// A provider's token check in progress is waited for, not repeated: `finished` counts
/// the checks done, so one who waited on `lock` sees that a check ended meanwhile.
#[derive(Default)]
struct TokenGate {
    lock: tokio::sync::Mutex<()>,
    finished: std::sync::atomic::AtomicU64,
}

pub struct Runner<T: OshTransport> {
    inner: Arc<Inner<T>>,
}

/// The folder under the millhouse home with one share folder per sandbox.
pub const SHARES_DIR: &str = "shares";
/// Where the shares go when osh refuses to share from under the millhouse home:
/// `~/.millhouse/shares`.
const SHARES_FALLBACK: &str = ".millhouse/shares";

/// Folders under the user's home osh never shares with a sandbox over MCP, even when they are
/// in `mcp.share_roots`. A copy of osh's `SECRET_DIRS` (oh-my-openshell
/// `tui/core/src/sandbox.rs`, `risky_share`); keep the two in step.
const OSH_SECRET_DIRS: &[&str] = &[
    ".ssh", ".aws", ".gnupg", ".config", ".kube", ".docker", ".azure", ".local", ".claude",
    "Library",
];
/// System folders osh never shares (same source).
const OSH_SYSTEM_DIRS: &[&str] = &[
    "/etc", "/var", "/usr", "/root", "/bin", "/sbin", "/System", "/private",
];

/// Why osh would refuse to share `path` with a sandbox, or `None` when it would share it.
/// `user_home` is `$HOME`. Mirrors osh's `risky_share`.
pub fn osh_refuses_share(path: &Path, user_home: Option<&Path>) -> Option<String> {
    let p = path.to_string_lossy();
    let p = p.trim_end_matches('/');
    if let Some(h) = user_home.map(|h| h.to_string_lossy().trim_end_matches('/').to_string()) {
        if p == h || h.starts_with(&format!("{p}/")) {
            return Some(format!("{p} is or holds your home folder"));
        }
        if let Some(rest) = p.strip_prefix(&format!("{h}/")) {
            let top = rest.split('/').next().unwrap_or("");
            if OSH_SECRET_DIRS.contains(&top) {
                return Some(format!(
                    "{top} holds credentials or settings the host trusts"
                ));
            }
        }
    }
    OSH_SYSTEM_DIRS
        .iter()
        .find(|s| p == **s || p.starts_with(&format!("{s}/")))
        .map(|s| format!("{s} is a system folder"))
}

/// The runner's shares folder: `<home>/shares`, or `~/.millhouse/shares` when osh would
/// refuse to share it from under `$HOME` (the default home, `~/.config/millhouse`, is such a
/// place). A home outside `$HOME` keeps its own shares folder.
pub fn shares_dir_for(home: &Path, user_home: Option<&Path>) -> PathBuf {
    let dir = home.join(SHARES_DIR);
    match user_home {
        Some(u) if dir.starts_with(u) && osh_refuses_share(&dir, Some(u)).is_some() => {
            u.join(SHARES_FALLBACK)
        }
        _ => dir,
    }
}

/// [`shares_dir_for`] with `$HOME`.
pub fn shares_dir(home: &Path) -> PathBuf {
    let user = std::env::var_os("HOME")
        .filter(|h| !h.is_empty())
        .map(PathBuf::from);
    shares_dir_for(home, user.as_deref())
}
/// The folder inside a sandbox's share folder; osh mounts it at `/sandbox/attachments`.
const SHARE_FOLDER: &str = "attachments";
/// The folder under the shares folder holding each ticket's message images, at `<flat>/`.
/// It is never shared: an image is copied into the ticket's share folder, at
/// [`SHARE_IMAGES`], right before a line that carries it is written.
const IMAGES_DIR: &str = ".message-images";
/// The folder of a ticket's share folder (`<share>/<flat>/`) that a message's images are
/// copied to.
const SHARE_IMAGES: &str = "messages";
/// The folder of a ticket's share folder that images pasted into its session go to.
const SHARE_PANE: &str = "pane";

/// Copy each of `refs` from `from` into `to` (made if missing), unless a file of that
/// name and size is there already. One gone from `from` is skipped (and returned).
fn copy_images(from: &Path, to: &Path, refs: &[ImageRef]) -> io::Result<Vec<ImageRef>> {
    std::fs::create_dir_all(to)?;
    let mut gone = Vec::new();
    for r in refs {
        let (src, dst) = (from.join(&r.file), to.join(&r.file));
        if std::fs::symlink_metadata(&dst).is_ok_and(|m| m.is_file() && m.len() == r.bytes) {
            continue;
        }
        match std::fs::copy(&src, &dst) {
            Ok(_) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => gone.push(r.clone()),
            Err(e) => return Err(e),
        }
    }
    Ok(gone)
}

/// Remove `<flat>/` from every sandbox's share folder under `shares` except `keep`, so a
/// ticket's files are readable only in the sandbox it runs in now. With no `keep` every
/// copy goes: a ticket moved to another project takes a new name, and the copies under its
/// old one must not stay where the old sandbox's tickets can read them. Only a direct
/// child named exactly `flat` goes; a link is removed, never followed.
fn remove_from_other_shares(shares: &Path, keep: Option<&Path>, flat: &str) -> io::Result<()> {
    let sandboxes = match std::fs::read_dir(shares) {
        Ok(d) => d,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    for sandbox in sandboxes {
        let share = sandbox?.path().join(SHARE_FOLDER);
        if keep == Some(share.as_path()) {
            continue;
        }
        remove_share_entry(&share.join(flat))?;
    }
    Ok(())
}

/// Remove `path` (a ticket's folder in a share, or a link in its place) if it exists. A
/// link is removed, never followed.
fn remove_share_entry(path: &Path) -> io::Result<()> {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return Ok(());
    };
    if meta.is_dir() {
        std::fs::remove_dir_all(path)
    } else {
        std::fs::remove_file(path)
    }
}

/// The names in folder `dir` that are the flat name of a ticket of `project`, sorted
/// (none when `dir` is missing).
fn project_entries(dir: &Path, project: &str) -> io::Result<Vec<String>> {
    let entries = match std::fs::read_dir(dir) {
        Ok(d) => d,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    let mut names = Vec::new();
    for entry in entries {
        let name = entry?.file_name();
        if let Some(name) = name.to_str()
            && TicketId::from_flat(name).is_some_and(|t| t.project == project)
        {
            names.push(name.to_string());
        }
    }
    names.sort();
    Ok(names)
}

/// Remove project `project`'s files under the shares folder `shares`: its tickets'
/// message images, and the share folder of its sandbox `sandbox` (when `shared`, only its
/// tickets' copies in it). Blocking. Returns what could not be removed, each named relative
/// to the shares folder's parent (`shares/...`); the errors are printed.
fn forget_shares(shares: &Path, project: &str, sandbox: &str, shared: bool) -> Vec<String> {
    let mut failed = Vec::new();
    let mut fail = |name: String, e: &dyn std::fmt::Display| {
        eprintln!("millhouse: runner: forget {project}: {name}: {e}");
        failed.push(name);
    };
    let mut clear = |dir: &Path, rel: &str| match project_entries(dir, project) {
        Ok(names) => {
            for n in names {
                if let Err(e) = remove_share_entry(&dir.join(&n)) {
                    fail(format!("{rel}/{n}"), &e);
                }
            }
        }
        Err(e) => fail(rel.to_string(), &e),
    };
    clear(
        &shares.join(IMAGES_DIR),
        &format!("{SHARES_DIR}/{IMAGES_DIR}"),
    );
    // Only a plain name: never a path that leaves the shares folder or names its images.
    let plain = !sandbox.is_empty() && !sandbox.starts_with('.') && !sandbox.contains('/');
    let rel = format!("{SHARES_DIR}/{sandbox}");
    if !plain {
        failed.push(rel);
    } else if shared {
        clear(
            &shares.join(sandbox).join(SHARE_FOLDER),
            &format!("{rel}/{SHARE_FOLDER}"),
        );
    } else if let Err(e) = remove_share_entry(&shares.join(sandbox)) {
        eprintln!("millhouse: runner: forget {project}: {rel}: {e}");
        failed.push(rel);
    }
    failed
}

/// Whether a `done` ticket still needs its cleanup: the runner worked on it (a runner
/// `started` entry, the status note written at the claim) and no `runner: cleaned up`
/// comment follows its last move to `done`, so a ticket reopened and done again is
/// cleaned again.
fn needs_cleanup(t: &Ticket) -> bool {
    let started = t
        .history
        .iter()
        .any(|h| h.actor == ACTOR && h.text.ends_with("→ working: runner: started"));
    let done_at = t.history.iter().rposition(|h| {
        h.text
            .strip_prefix("set status ")
            .and_then(|r| r.split_once(" → "))
            .is_some_and(|(_, to)| to == "done" || to.starts_with("done:"))
    });
    let cleaned = |from: usize| {
        t.history[from..]
            .iter()
            .any(|h| h.actor == ACTOR && h.text.starts_with(&format!("comment: {CLEANED_NOTE}")))
    };
    started && done_at.is_some_and(|i| !cleaned(i))
}

/// The folder `<share>/<id>` holds exactly the regular files of `from` (none when `None`),
/// besides the message images and the images pasted into the session (`SHARE_IMAGES`,
/// `SHARE_PANE`), kept there until the ticket is done (its whole folder goes then).
/// Symlinks and sub-folders are skipped: a link could point at a host file outside the
/// ticket's folder. Folders are made with the default mode, as the store's are, so the
/// sandbox user can read them through the share.
fn stage_files(share: &Path, flat: &str, from: Option<&PathBuf>) -> io::Result<()> {
    let to = share.join(flat);
    // Everything goes but the message and pasted images (`SHARE_IMAGES`, `SHARE_PANE`),
    // kept until done; a link is removed, never followed.
    match std::fs::symlink_metadata(&to) {
        Ok(m) if m.is_dir() => {
            for e in std::fs::read_dir(&to)? {
                let e = e?;
                if (e.file_name() == SHARE_IMAGES || e.file_name() == SHARE_PANE)
                    && e.file_type()?.is_dir()
                {
                    continue;
                }
                remove_share_entry(&e.path())?;
            }
        }
        Ok(_) => remove_share_entry(&to)?,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    std::fs::create_dir_all(share)?;
    let Some(from) = from else {
        return Ok(());
    };
    std::fs::create_dir_all(&to)?;
    let entries = match std::fs::read_dir(from) {
        Ok(e) => e,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    for entry in entries {
        let entry = entry?;
        // `file_type` does not follow links, so a symlink is not `is_file`.
        if entry.file_type()?.is_file() {
            std::fs::copy(entry.path(), to.join(entry.file_name()))?;
        }
    }
    Ok(())
}

/// The playbook folder under the millhouse home.
pub const PLAYBOOKS_DIR: &str = "playbooks";

/// What a runner needs beyond its store, osh and config.
#[derive(Clone, Default)]
pub struct RunnerExtras {
    /// Where per-ticket step progress is reported.
    pub status: RunnerStatus,
    /// The playbook folder; `None` runs without playbooks.
    pub playbooks_dir: Option<PathBuf>,
    /// Where a Claude step's output is saved; `None` saves nothing.
    pub transcripts: Option<Transcripts>,
    /// The project folder. A ticket runs only when its project has a file here, which
    /// gives its context; `None` runs no ticket.
    pub projects_dir: Option<PathBuf>,
    /// The folder holding one share folder per sandbox; `None` makes sandboxes without a share.
    pub shares_dir: Option<PathBuf>,
    /// How a run waits for a sandbox osh may still be creating.
    pub create_wait: CreateWait,
    /// Installs the owner's agent setup into a sandbox; `None` installs nothing.
    pub agent_setup: Option<AgentSetup>,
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
        Self::new_with(
            store,
            osh,
            cfg,
            state,
            poll_interval,
            RunnerExtras::default(),
        )
    }

    pub fn new_with(
        store: Store,
        osh: OshClient<T>,
        cfg: Config,
        state: RunnerState,
        poll_interval: Duration,
        extras: RunnerExtras,
    ) -> Self {
        let osh = Arc::new(osh);
        Runner {
            inner: Arc::new(Inner {
                store,
                ctl: SessionCtl::new(osh.clone()),
                osh,
                contexts: Mutex::new(crate::config::LiveContexts::new(cfg.contexts.clone())),
                cfg,
                state,
                poll: poll_interval,
                running: Default::default(),
                admitted: Default::default(),
                tasks: Default::default(),
                saves: Default::default(),
                backoff: Mutex::new(OshBackoff::new(poll_interval)),
                status: extras.status,
                playbooks_dir: extras.playbooks_dir,
                projects_dir: extras.projects_dir,
                shares_dir: extras.shares_dir,
                transcripts: extras.transcripts,
                agent_setup: extras.agent_setup,
                save_osh: Mutex::new(None),
                closed: Default::default(),
                pauses: Default::default(),
                waiting: Default::default(),
                live: Default::default(),
                answering: Default::default(),
                routing: Default::default(),
                applying: Default::default(),
                syncing: Default::default(),
                creating: Default::default(),
                later: Default::default(),
                before_follow_up_move: Default::default(),
                images: Default::default(),
                typers: Default::default(),
                token_checks: Default::default(),
                token_store: Default::default(),
                provider_update: Default::default(),
                token_precheck: Default::default(),
                imaging: Default::default(),
                image_codes: Default::default(),
                moving: Default::default(),
                sandbox_ops: Default::default(),
                move_wait: Mutex::new(crate::projects::removal_wait()),
                gone_wait: Mutex::new((migration::GONE_WAIT, migration::GONE_POLL)),
                create_wait: extras.create_wait,
            }),
        }
    }

    /// Have the store ask this runner before each move of a ticket to another project
    /// ([`Runner::move_check`]) and tell it after ([`Runner::ticket_moved`]).
    pub fn hook_moves(&self) {
        let checking = self.clone();
        self.inner
            .store
            .on_move_check(move |id| checking.move_check(id));
        let moving = self.clone();
        self.inner
            .store
            .on_move(move |m| moving.ticket_moved(&m.from, &m.to));
    }

    /// Refuse to move ticket `id` while a run of it is still under way: the owner moved
    /// it out of `working`, and the runner has not yet stopped the run (it notices at its
    /// next poll). The run's record, saved runs and notes still use the old name.
    pub fn move_check(&self, id: &str) -> Result<(), String> {
        if lock(&self.inner.running).contains(id) {
            return Err(MOVE_WHILE_STOPPING.into());
        }
        Ok(())
    }

    /// Ticket `from` moved to another project and is now `to`: its saved runs, its kept
    /// state, its chat status and its message images follow it, and the copies of its
    /// attachments in sandbox shares are removed. Blocking (file work). Each failure is
    /// printed and does not stop the others.
    pub fn ticket_moved(&self, from: &str, to: &str) {
        let fail = |what: &str, e: &dyn std::fmt::Display| {
            eprintln!("millhouse: runner: {from} -> {to}: {what}: {e}");
        };
        if let Some(shares) = &self.inner.shares_dir {
            let removed = flat_of(from).and_then(|f| remove_from_other_shares(shares, None, &f));
            if let Err(e) = removed {
                fail("attachment copies", &e);
            }
        }
        if let Some(t) = &self.inner.transcripts
            && let Err(e) = t.rename_ticket(from, to)
        {
            fail("saved runs", &e);
        }
        if let Err(e) = self.inner.state.rename_ticket(from, to) {
            fail("kept state", &e);
        }
        self.inner.status.set_chat(from, None);
        self.publish_chat(to, &self.inner.state.ticket(to));
        if let (Some(a), Some(b)) = (self.images_dir(from), self.images_dir(to))
            && a.exists()
        {
            let moved = if b.exists() {
                Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "the new name already has images",
                ))
            } else {
                std::fs::rename(&a, &b)
            };
            if let Err(e) = moved {
                fail("message images", &e);
            }
        }
    }

    /// Read the output of the exec jobs whose transcripts are saved through `osh`, a client
    /// of its own (the followers' in `start_with`), so a save never waits on the runner's.
    /// A prompt step's history is not read this way: `OutputReader` has no exec, so its
    /// session-file slices go through the runner's own `SessionCtl`.
    pub fn set_save_osh(&self, osh: Arc<dyn OutputReader>) {
        *lock(&self.inner.save_osh) = Some(osh);
    }

    /// Whether project `project` is being removed (it has a removal marker in the runner's
    /// projects folder). Always `false` for a runner without one.
    fn project_removing(&self, project: &str) -> bool {
        self.inner
            .projects_dir
            .as_deref()
            .is_some_and(|dir| crate::projects::is_removing(dir, project))
    }

    /// The project ticket `id` names, when it is being removed.
    fn removing_project_of(&self, id: &str) -> Option<String> {
        let t = id.parse::<TicketId>().ok()?;
        self.project_removing(&t.project).then_some(t.project)
    }

    /// Whether ticket `t`'s project (the one its id names, or its `project` field) is
    /// being removed.
    fn removing_ticket(&self, t: &Ticket) -> bool {
        self.removing_project_of(&t.id).is_some()
            || t.project
                .as_deref()
                .map(str::trim)
                .is_some_and(|p| !p.is_empty() && self.project_removing(p))
    }

    /// The ids of project `project`'s tickets with a run, a held-message typer or an
    /// unfinished transcript save, sorted.
    pub fn runs_of(&self, project: &str) -> Vec<String> {
        let of = |id: &str| id.parse::<TicketId>().is_ok_and(|t| t.project == project);
        let mut ids: Vec<String> = lock(&self.inner.running)
            .iter()
            .filter(|id| of(id))
            .cloned()
            .collect();
        ids.extend(lock(&self.inner.typers).iter().filter(|id| of(id)).cloned());
        ids.extend(
            lock(&self.inner.saves)
                .iter()
                .filter(|(id, h)| !h.is_finished() && of(id))
                .map(|(id, _)| id.clone()),
        );
        ids.sort();
        ids.dedup();
        ids
    }

    /// Stop every run of project `project`, whose removal marker is written: its
    /// transcript saves are aborted (their `.part` files go with the project's files), and
    /// its runs see the marker at their next poll and end as cancelled. Returns once
    /// [`Self::runs_of`] is empty, or an error naming those left after `limit`.
    pub async fn stop_project(&self, project: &str, limit: Duration) -> Result<(), String> {
        let since = Instant::now();
        let every = self.inner.poll.min(Duration::from_millis(200));
        loop {
            // Every look, for the saves a run starts as it ends.
            for (id, h) in lock(&self.inner.saves).iter() {
                if id.parse::<TicketId>().is_ok_and(|t| t.project == project) {
                    h.abort();
                }
            }
            let left = self.runs_of(project);
            if left.is_empty() {
                return Ok(());
            }
            if since.elapsed() >= limit {
                return Err(format!(
                    "{} run(s) of {project} still going after {} s: {}",
                    left.len(),
                    limit.as_secs(),
                    left.join(", ")
                ));
            }
            tokio::time::sleep(every).await;
        }
    }

    /// `text` (an error that may reach a client) with the runner's local folders named
    /// relative to their root: the shares folder as `shares`, the home's files by their
    /// name, `$HOME` as `~`, any other absolute path by its file name. An error that says the
    /// container runtime is not running gets how to start it (osh's own words stay).
    fn scrub_paths(&self, text: &str) -> String {
        let mut roots: Vec<(String, &str)> = Vec::new();
        if let Some(s) = self.inner.shares_dir.as_deref().and_then(Path::to_str) {
            roots.push((s.to_string(), "shares"));
        }
        if let Some(h) = self
            .inner
            .projects_dir
            .as_deref()
            .and_then(Path::parent)
            .and_then(Path::to_str)
        {
            roots.push((format!("{h}/"), ""));
            roots.push((h.to_string(), "."));
        }
        crate::runtime_hint::annotate(
            crate::scrub::scrub_paths(text, &roots),
            std::env::consts::OS,
        )
    }

    /// Delete project `project`'s sandbox `sandbox` (osh's `sandbox_delete`; one already
    /// gone is done), or, when `shared` (another project uses it too), clean only this
    /// project out of it: its runs' recorded jobs are cancelled, then for each of
    /// `tickets` of the project (and each with a run record) `CLEANUP_SCRIPT` ends its tmux
    /// session and removes its worktree, folder and branch, then `REMOVE_CLONE_SCRIPT`
    /// removes its clone. A shared sandbox that no longer exists is done.
    ///
    /// When the delete or the cleaning fails, the project's tickets' tmux sessions are still
    /// ended (best effort), so no agent goes on until the removal is run again.
    pub async fn clear_sandbox(
        &self,
        project: &str,
        sandbox: &str,
        shared: bool,
        tickets: &[String],
    ) -> Result<(), String> {
        let r = self
            .clear_sandbox_inner(project, sandbox, shared, tickets)
            .await;
        if r.is_err() {
            let of = |id: &str| id.parse::<TicketId>().ok().filter(|t| t.project == project);
            let mut ids: Vec<TicketId> = Vec::new();
            let recorded: Vec<String> = self
                .inner
                .state
                .all()
                .into_iter()
                .map(|r| r.ticket)
                .collect();
            for id in tickets.iter().chain(recorded.iter()) {
                if let Some(t) = of(id)
                    && !ids.contains(&t)
                {
                    ids.push(t);
                }
            }
            // One limit for the whole loop, and the first failed call ends it: osh is
            // likely down, and each call may take its full limit.
            let kill_all = async {
                for t in &ids {
                    if let Err(e) = self
                        .inner
                        .osh
                        .exec_wait(sandbox, &crate::session_ctl::kill_argv(&t.flat()))
                        .await
                    {
                        eprintln!(
                            "millhouse: runner: cannot end the session of {t}: {}",
                            self.scrub_paths(&e.to_string())
                        );
                        break;
                    }
                }
            };
            if tokio::time::timeout(PROJECT_STOP_WAIT, kill_all)
                .await
                .is_err()
            {
                eprintln!("millhouse: runner: ending the sessions of {project} timed out");
            }
        }
        r
    }

    async fn clear_sandbox_inner(
        &self,
        project: &str,
        sandbox: &str,
        shared: bool,
        tickets: &[String],
    ) -> Result<(), String> {
        if !shared {
            return match self.inner.osh.sandbox_delete(sandbox).await {
                Ok(SandboxDeleted::Deleted | SandboxDeleted::AlreadyGone) => Ok(()),
                Err(e) => {
                    Err(self
                        .scrub_paths(&format!("osh could not delete the sandbox {sandbox}: {e}")))
                }
            };
        }
        let names = self
            .inner
            .osh
            .sandbox_names()
            .await
            .map_err(|e| self.scrub_paths(&e.to_string()))?;
        if !names.iter().any(|n| n == sandbox) {
            return Ok(());
        }
        let of = |id: &str| id.parse::<TicketId>().ok().filter(|t| t.project == project);
        // A run stopped for the removal may leave its osh job going (a resumed one is never
        // cancelled once the project is marked): end it before its folders go.
        let records: Vec<RunRecord> = self
            .inner
            .state
            .all()
            .into_iter()
            .filter(|r| of(&r.ticket).is_some())
            .collect();
        for r in &records {
            let jobs = r
                .job
                .iter()
                .chain(r.session.as_ref().and_then(|s| s.tail_job.as_ref()));
            for job in jobs {
                self.cancel(job).await;
            }
        }
        let mut ids: Vec<TicketId> = Vec::new();
        for id in tickets.iter().chain(records.iter().map(|r| &r.ticket)) {
            if let Some(t) = of(id)
                && !ids.contains(&t)
            {
                ids.push(t);
            }
        }
        let run = |argv: Vec<String>| async move {
            let r = self
                .inner
                .osh
                .exec_wait(sandbox, &argv)
                .await
                .map_err(|e| self.scrub_paths(&e.to_string()))?;
            match r.exit_code {
                0 => Ok(()),
                4 => Err("the sandbox's git lock is busy; run the removal again".to_string()),
                _ => Err(self.scrub_paths(&reason_head(
                    "cleaning the shared sandbox failed: ",
                    r.stderr.trim(),
                ))),
            }
        };
        for t in &ids {
            let argv: Vec<String> = [
                "sh",
                "-c",
                CLEANUP_SCRIPT,
                "sh",
                project,
                &t.branch(),
                &TicketFiles::for_ticket(t).dir,
                &t.flat(),
            ]
            .map(String::from)
            .into();
            run(argv).await?;
        }
        let argv: Vec<String> = ["sh", "-c", REMOVE_CLONE_SCRIPT, "sh", project]
            .map(String::from)
            .into();
        run(argv).await
    }

    /// Forget project `project` (whose sandbox is `sandbox`, `shared` when another project
    /// uses it too): its run records and kept ticket state, its tickets' published chat and
    /// step progress, its tickets' message images, and the sandbox's share folder (when
    /// shared, only its tickets' attachments copies in it). Each failure is named (relative
    /// to its root) and the others still go; any failure is an error listing them.
    pub async fn forget_project(
        &self,
        project: &str,
        sandbox: &str,
        shared: bool,
    ) -> Result<(), String> {
        let mut failed: Vec<String> = Vec::new();
        match self.inner.state.remove_project(project) {
            Ok(dropped) => {
                for id in dropped {
                    self.inner.status.set_chat(&id, None);
                    self.inner.status.clear_step(&id);
                }
            }
            Err(e) => {
                eprintln!("millhouse: runner: forget {project}: runner state: {e}");
                failed.push("runner-state.json".into());
            }
        }
        if let Some(shares) = self.inner.shares_dir.clone() {
            let (project, sandbox) = (project.to_string(), sandbox.to_string());
            let files = tokio::task::spawn_blocking(move || {
                forget_shares(&shares, &project, &sandbox, shared)
            })
            .await
            .unwrap_or_else(|e| vec![format!("shares ({e})")]);
            failed.extend(files);
        }
        if failed.is_empty() {
            Ok(())
        } else {
            Err(failed.join(", "))
        }
    }

    /// Stop admitting runs: later ticks claim no ticket (runs under way go on). Used when
    /// the server shuts down, so that nothing is claimed and then lost.
    pub fn stop_admitting(&self) {
        self.inner
            .closed
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }

    /// Start runs for `queued` tickets, most urgent first and then oldest id first, then
    /// until `max_concurrent` are running.
    /// Returns without waiting for them. A ticket already in the running set (started by
    /// an earlier wake, or resumed) is skipped.
    ///
    /// Before claiming anything, osh is pinged once. If it cannot be reached, every ticket
    /// stays `queued` with no history written, and wakes are skipped for a pause that
    /// starts at the poll interval and doubles up to five minutes until a ping succeeds.
    pub async fn tick(&self) {
        if self.inner.closed.load(std::sync::atomic::Ordering::SeqCst) {
            return;
        }
        self.drop_stale_starts_now().await;
        if lock(&self.inner.backoff).active(Instant::now()) {
            return;
        }
        self.clean_done().await;
        let mut queued = self.tickets_in(Status::Queued).await;
        // A project being removed gets no run: its tickets stay queued until they are deleted.
        queued.retain(|t| !self.removing_ticket(t));
        // Nor does one whose sandbox's image is being made: they start once it is written.
        queued.retain(|t| !self.imaging_ticket(t));
        // Nor one whose sandbox is being moved (`build and move`).
        queued.retain(|t| !self.moving_ticket(t));
        // A context paused by Claude's usage limit, or whose agents' Claude token is not
        // accepted, gets no new tickets.
        queued.retain(|t| {
            self.ticket_context(t)
                .is_none_or(|c| self.pause_until(c).is_none() && !self.token_bad(c))
        });
        // `list` is in id order and the sort is stable, so equal priorities stay oldest first.
        queued.sort_by_key(|t| rank(t.priority));
        let max = self.inner.cfg.runner.limit();
        {
            let running = lock(&self.inner.running);
            if self.busy(&running) >= max || queued.iter().all(|t| running.contains(&t.id)) {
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
                if self.busy(&running) >= max {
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

    /// Clean up after `done` tickets the runner worked on (see [`needs_cleanup`]), at most
    /// `CLEAN_PER_TICK` per call: in the project's sandbox the worktree, the ticket folder
    /// and the local branch go (`CLEANUP_SCRIPT`), then the ticket's attachments copy on the
    /// host, and one history comment says so. The remote branch is left alone: the owner
    /// deletes it, or the forge does when its pull request is merged. A sandbox that no
    /// longer exists is noted. An osh error, or the sandbox's git lock still held (exit 4),
    /// leaves no comment, so the next tick tries again.
    async fn clean_done(&self) {
        let mut done = self.tickets_in(Status::Done).await;
        // A project being removed loses its sandbox and tickets anyway.
        done.retain(|t| !self.removing_ticket(t));
        let todo: Vec<(Ticket, String)> = {
            let running = lock(&self.inner.running);
            done.into_iter()
                .filter(|t| needs_cleanup(t) && !running.contains(&t.id))
                .filter_map(|t| {
                    // Trimmed as the run trims it (`settings`), so it names the same sandbox.
                    let p = t
                        .project
                        .as_deref()
                        .map(str::trim)
                        .filter(|p| !p.is_empty())?
                        .to_string();
                    Some((t, p))
                })
                .take(CLEAN_PER_TICK)
                .collect()
        };
        if todo.is_empty() {
            return;
        }
        let Ok(sandboxes) = self.inner.osh.sandbox_names().await else {
            return;
        };
        for (t, project) in todo {
            // The run's sandbox is not recorded once the ticket is done, and its project
            // file may be gone or name another context by now. So: the project's current
            // context first, then the other contexts; the first of these sandboxes that
            // exists is the one cleaned. When none exists the note is true for all of them.
            let current = self.project_context(&project).ok();
            let candidates: Vec<String> = current
                .into_iter()
                .chain([Context::Personal, Context::Work])
                .map(|c| sandbox_name(c, &project))
                .fold(vec![], |mut v, n| {
                    if !v.contains(&n) {
                        v.push(n);
                    }
                    v
                });
            // A sandbox whose image is being made may be deleted any moment: later.
            if candidates.iter().any(|n| self.imaging(n) || self.moving(n)) {
                continue;
            }
            let found = candidates.iter().find(|n| sandboxes.contains(*n)).cloned();
            let sandbox = found.clone().unwrap_or_else(|| candidates[0].clone());
            // The owner may have reopened the ticket, or a run may have claimed it, since
            // the list was read.
            if lock(&self.inner.running).contains(&t.id) {
                continue;
            }
            let id = t.id.clone();
            match self.with_store(move |s| s.get(&id)).await {
                Ok(now) if now.status == Status::Done && !self.removing_ticket(&now) => {}
                _ => continue,
            }
            let note = if found.is_none() {
                format!("{CLEANED_NOTE} (sandbox gone)")
            } else {
                let t_id = match tid(&t.id) {
                    Ok(t_id) => t_id,
                    Err(e) => {
                        eprintln!("millhouse: runner: {}: cleanup: {e}", t.id);
                        continue;
                    }
                };
                let argv: Vec<String> = [
                    "sh",
                    "-c",
                    CLEANUP_SCRIPT,
                    "sh",
                    &project,
                    &t_id.branch(),
                    &TicketFiles::for_ticket(&t_id).dir,
                    &t_id.flat(),
                ]
                .map(String::from)
                .into();
                let r = match self.inner.osh.exec_wait(&sandbox, &argv).await {
                    Ok(r) => r,
                    Err(e) => {
                        eprintln!("millhouse: runner: {}: cleanup: {e}", t.id);
                        continue;
                    }
                };
                match r.exit_code {
                    0 => CLEANED_NOTE.to_string(),
                    // The git lock stayed held (a run of the project is cloning or
                    // fetching) and nothing was touched: the next tick tries again.
                    4 => {
                        eprintln!("millhouse: runner: {}: cleanup: git lock busy", t.id);
                        continue;
                    }
                    code => {
                        // Not a transient error: noted, so it is not tried again.
                        eprintln!("millhouse: runner: {}: cleanup exited {code}", t.id);
                        let note = reason_head(
                            &format!("{CLEANED_NOTE}; cleanup failed: "),
                            r.stderr.trim(),
                        );
                        self.comment(&t.id, &note).await;
                        continue;
                    }
                }
            };
            let shares = if found.is_some() {
                vec![sandbox.clone()]
            } else {
                candidates.clone()
            };
            let flat = flat_of(&t.id).ok();
            for share in shares.iter().filter_map(|n| self.share_dir(n)) {
                let Some(flat) = flat.clone() else {
                    continue;
                };
                let gone =
                    tokio::task::spawn_blocking(move || remove_share_entry(&share.join(flat)))
                        .await
                        .map_err(io::Error::other)
                        .and_then(|r| r);
                if let Err(e) = gone {
                    eprintln!(
                        "millhouse: runner: {}: cleanup: attachments copy: {e}",
                        t.id
                    );
                }
            }
            if let Some(dir) = self.images_dir(&t.id) {
                let gone = tokio::task::spawn_blocking(move || remove_share_entry(&dir)).await;
                if !matches!(gone, Ok(Ok(()))) {
                    eprintln!("millhouse: runner: {}: cleanup: message images", t.id);
                }
            }
            self.comment(&t.id, &note).await;
            for q in self.inner.state.ticket(&t.id).queue {
                let note = format!(
                    "message to the agent, not delivered (the ticket is done): {}",
                    q.shown()
                );
                self.comment_as(&t.id, &note, OWNER).await;
            }
            if let Err(e) = self.keep(&t.id, |t| *t = TicketState::default()).await {
                eprintln!("millhouse: runner: {}: cannot clear its chat: {e}", t.id);
            }
        }
    }

    /// The runs in `running` that count against `max_concurrent`: all but those waiting
    /// for a usage-limit pause or an answer.
    fn busy(&self, running: &HashSet<String>) -> usize {
        let waiting = lock(&self.inner.waiting);
        running.iter().filter(|id| !waiting.contains(*id)).count()
    }

    /// Pick up after a restart; call once at start, before the first `tick`.
    ///
    /// For each record in the state file: a ticket that is no longer `working` (or is gone)
    /// loses its record. A record without a job at an exec step may or may not have that
    /// step running in osh, which osh cannot tell, so its ticket is `blocked`; one at a
    /// result check reads the result again. A record with a job is resumed: it joins the
    /// running set (counted against `max_concurrent`) and follows that job as the step at
    /// its saved index, then the steps after it. Its job is already running in osh, so it is followed even
    /// past `max_concurrent`; the runs past the limit (least urgent, then newest) wait for
    /// a free slot before they start another stage. A `working` (or `needs_you`) ticket
    /// that no record explains is `blocked` with `runner restarted and lost the run`.
    ///
    /// A record whose job is the one that asked its question waits for the answer again
    /// (its ticket `needs_you`, or `working` once answered): no job is followed and no slot
    /// is taken. A record with a question and another job follows that job, the resumed one.
    ///
    /// An interactive record at a prompt step has no job: its session follows its event
    /// file again from the saved offset and goes on with the saved step (still waiting for
    /// the answer to a question that step asked, without a slot). A record at a Claude step
    /// run as a `claude -p` job (saved before sessions) is blocked as lost.
    pub async fn resume(&self) {
        for (id, t) in self.inner.state.tickets() {
            self.publish_chat(&id, &t);
        }
        // A move cut short by the stop: its sandbox's runs stay parked, and the move goes
        // on from the step it reached once the rest is resumed.
        let moves = self.load_moves();
        // Before any run is resumed, so none moves meanwhile.
        self.prune_kept_images().await;
        self.drop_stale_starts().await;
        let mut live = Vec::new();
        for rec in self.inner.state.all() {
            // A project being removed runs nothing: its records go with its files. A run
            // of a sandbox being moved with no job to follow is parked: the move resumes
            // it; one that follows a job goes on and parks after it.
            if lock(&self.inner.running).contains(&rec.ticket)
                || self.removing_project_of(&rec.ticket).is_some()
                || (self.moving(&rec.sandbox) && rec.job.is_none())
            {
                continue;
            }
            let id = rec.ticket.clone();
            match self.with_store(move |s| s.get(&id)).await {
                Ok(t)
                    if t.status == Status::Working
                        || (t.status == Status::NeedsYou && waits_for_answer(&rec)) =>
                {
                    if let Some(name) = headless_run(&rec) {
                        // A run of `claude -p` jobs this runner no longer follows.
                        if let Some(job) = &rec.job {
                            self.cancel(job).await;
                        }
                        let r = format!(
                            "{LOST_RUN} (stage {name}): millhouse was upgraded while the step ran; queue the ticket again"
                        );
                        self.guarded(&rec.ticket, t.status, move |s, id, expect| {
                            s.set_status_if(id, expect, Status::Blocked, Some(&r), ACTOR)
                        })
                        .await;
                        self.forget(&rec.ticket).await;
                        continue;
                    }
                    live.push((rank(t.priority), self.ticket_context(&t), rec));
                }
                // Unreadable for now: keep the record for the next start.
                Err(StoreError::Io(e)) => {
                    eprintln!("millhouse: runner: {}: cannot resume: {e}", rec.ticket);
                }
                _ => self.forget(&rec.ticket).await,
            }
        }
        for status in [Status::Working, Status::NeedsYou] {
            for t in self.tickets_in(status).await {
                let explained = self.inner.state.get(&t.id).is_some()
                    || lock(&self.inner.running).contains(&t.id)
                    || self.removing_ticket(&t);
                if !explained {
                    let r = LOST_RUN.to_string();
                    self.guarded(&t.id, status, move |s, id, expect| {
                        s.set_status_if(id, expect, Status::Blocked, Some(&r), ACTOR)
                    })
                    .await;
                }
            }
        }
        // Most urgent first, then oldest id, as `tick` picks.
        live.sort_by(|(ra, _, a), (rb, _, b)| ra.cmp(rb).then_with(|| a.ticket.cmp(&b.ticket)));
        let max = self.inner.cfg.runner.limit();
        for (_, context, rec) in live {
            let id = rec.ticket.clone();
            // Without a job, only a step that starts no job can be picked up again: a
            // result check (a read is safe to repeat), a prompt step (its session and
            // events outlive the runner), or the end of the list.
            let rereadable = rec.plan.as_ref().is_some_and(|p| {
                p.steps.get(p.index).is_none_or(|s| {
                    s.action == Action::CheckResult
                        || (p.interactive && matches!(s.action, Action::Prompt { .. }))
                })
            });
            if rec.job.is_none() && !rereadable {
                let r = lost_contact(&rec.stage);
                self.guarded(&id, Status::Working, move |s, id, expect| {
                    s.set_status_if(id, expect, Status::Blocked, Some(&r), ACTOR)
                })
                .await;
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
            self.spawn_run(id, move |me, _| async move {
                me.resume_ticket(rec, context).await
            });
        }
        // Held messages of a ticket no run follows: the typer an earlier process had.
        for (id, t) in self.inner.state.tickets() {
            if !t.queue.is_empty()
                && t.start.is_none()
                && t.session.as_ref().is_some_and(|k| k.started)
                && !lock(&self.inner.running).contains(&id)
                && self.removing_project_of(&id).is_none()
                && !self.moving_id(&id)
            {
                self.spawn_held_typer(&id);
            }
        }
        for sandbox in moves {
            self.spawn_move(sandbox);
        }
    }

    /// At a start: the kept images of every ticket with no run record
    /// lose those no queued message holds (a restart or a crash may have kept them as
    /// comments, or written them, without the run's end that removes them). A run resumed
    /// prunes its own at its end.
    async fn prune_kept_images(&self) {
        let Some(dir) = self.inner.shares_dir.as_ref().map(|d| d.join(IMAGES_DIR)) else {
            return;
        };
        let ids: Vec<String> = match tokio::task::spawn_blocking(move || {
            std::fs::read_dir(dir).map(|d| {
                d.filter_map(|e| e.ok())
                    .filter_map(|e| TicketId::from_flat(&e.file_name().to_string_lossy()))
                    .map(|t| t.to_string())
                    .collect()
            })
        })
        .await
        {
            Ok(Ok(v)) => v,
            _ => return,
        };
        for id in ids {
            if self.inner.state.get(&id).is_none() {
                self.prune_images(&id).await;
            }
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
            waiting: self.inner.waiting.clone(),
            live: self.inner.live.clone(),
            status: self.inner.status.clone(),
            id: id.clone(),
        };
        self.inner.status.set_active(&id, true);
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

    /// The owner's answer to the question ticket `id` waits on: 1 to `ANSWER_MAX_CHARS`
    /// characters, not only blanks. It is saved on the run's record first, then the
    /// ticket is set `working` (history `answered: …`); the waiting run sees both on its
    /// next poll and resumes the step's session with it. An interactive run's answer is
    /// only saved on the record: the run types it into the idle session, and sets the
    /// ticket `working` when the session takes it (the returned ticket is still
    /// `needs_you`). If the owner types an answer in the session first, that one is the
    /// answer and the saved one is dropped.
    pub async fn answer(&self, id: &str, text: &str) -> Result<Ticket, AnswerError> {
        if let Some(p) = self.removing_project_of(id) {
            return Err(AnswerError::Removing(p));
        }
        if text.trim().is_empty() {
            return Err(AnswerError::Empty);
        }
        if text.chars().count() > ANSWER_MAX_CHARS {
            return Err(AnswerError::TooLong);
        }
        // Typed, these would not be the answer: the question would wait on an answer
        // already taken.
        if reserved(text) || [NEXT_COMMAND, NEXT_COMMAND_PLUGIN].contains(&text.trim()) {
            return Err(AnswerError::Reserved);
        }
        let store_err = |e: StoreError| AnswerError::Store(e.to_string());
        // The waiting run reads the ticket and the record under this lock too, so it never
        // sees an answer that `answer_if` then refuses.
        let _g = self.inner.answering.lock().await;
        let waiting = self.inner.state.get(id).filter(|r| {
            waits_for_answer(r) && r.asked.as_ref().is_some_and(|a| a.answer.is_none())
        });
        let Some(before) = waiting else {
            let id2 = id.to_string();
            let t = self
                .with_store(move |s| s.get(&id2))
                .await
                .map_err(store_err)?;
            return Err(if t.status == Status::NeedsYou {
                AnswerError::NoRun
            } else {
                AnswerError::NotWaiting
            });
        };
        let mut rec = before.clone();
        if let Some(a) = rec.asked.as_mut() {
            a.answer = Some(text.to_string());
        }
        // In a session, the run types the answer once the session is idle, and its prompt
        // event sets the ticket `working`: only the record is written here.
        if rec.plan.as_ref().is_some_and(|p| p.interactive) {
            let id2 = id.to_string();
            let t = self
                .with_store(move |s| s.get(&id2))
                .await
                .map_err(store_err)?;
            if t.status != Status::NeedsYou {
                return Err(AnswerError::NotWaiting);
            }
            self.with_state(move |s| s.put(rec))
                .await
                .map_err(|e| AnswerError::Store(e.to_string()))?;
            return Ok(t);
        }
        let written = rec.clone();
        self.with_state(move |s| s.put(rec))
            .await
            .map_err(|e| AnswerError::Store(e.to_string()))?;
        // `answer_if` refuses unless the ticket is `needs_you`.
        let (id2, text2) = (id.to_string(), text.to_string());
        let r = self
            .with_store(move |s| s.answer_if(&id2, &text2, OWNER))
            .await;
        if let Ok(IfStatus::Done(t)) = r {
            return Ok(t);
        }
        // The answer did not reach the ticket: take it off the record again, unless the
        // record is gone or has changed since (then it is no longer this answer's).
        if self.inner.state.get(id).as_ref() == Some(&written)
            && let Err(e) = self.with_state(move |s| s.put(before)).await
        {
            eprintln!("millhouse: runner: {id}: cannot clear an unused answer: {e}");
        }
        match r {
            Ok(_) => Err(AnswerError::NotWaiting),
            Err(e) => Err(store_err(e)),
        }
    }

    /// The owner hands ticket `id`'s session back to the pipeline (a web button, a key in
    /// the terminal app): steering is cleared, then `NEXT_COMMAND_PLUGIN` is typed into an idle
    /// session (`Typed`, the waiting step starts); a busy one is left to its next stop
    /// (`Cleared`). Only a session a run of this runner follows is handed back.
    pub async fn hand_back(&self, id: &str) -> Result<HandBack, HandBackError> {
        // Its waiting step would start in a session the removal is stopping.
        if let Some(p) = self.removing_project_of(id) {
            return Err(HandBackError::Removing(p));
        }
        let _op = self.sandbox_op(id).map_err(HandBackError::Moving)?;
        let id2 = id.to_string();
        let t = self
            .with_store(move |s| s.get(&id2))
            .await
            .map_err(|e| HandBackError::Store(e.to_string()))?;
        if t.status == Status::Done {
            return Err(HandBackError::Done);
        }
        let Some(live) = lock(&self.inner.live).get(id).cloned() else {
            return Err(HandBackError::NoSession);
        };
        let mut l = live.lock().await;
        let ctl = &self.inner.ctl;
        let (sandbox, f) = (l.sandbox.clone(), l.files.clone());
        self.osh_retried(|| ctl.control(&sandbox, &f, Control::ClearSteering))
            .await
            .map_err(|e| HandBackError::Store(e.to_string()))?;
        if !l.idle {
            l.release = true;
            return Ok(HandBack::Cleared);
        }
        let t_id = tid(id).map_err(HandBackError::Store)?;
        ctl.type_text(&sandbox, &t_id, &f, NEXT_COMMAND_PLUGIN)
            .await
            .map_err(|e| HandBackError::Store(e.to_string()))?;
        (l.idle, l.typed, l.typed_next, l.release) = (false, true, true, false);
        Ok(HandBack::Typed)
    }

    /// Whether the agent of ticket `id` is in the middle of a turn, from the events its
    /// session writes. It changes nothing: no session is started and nothing is typed.
    pub async fn turn(&self, id: &str) -> Result<Turn, HandBackError> {
        let _op = self.sandbox_op(id).map_err(HandBackError::Moving)?;
        let id2 = id.to_string();
        let t = self
            .with_store(move |s| s.get(&id2))
            .await
            .map_err(|e| HandBackError::Store(e.to_string()))?;
        if t.status == Status::Done {
            return Err(HandBackError::Done);
        }
        if self.inner.state.ticket(id).session.is_none() {
            return Err(HandBackError::NoSession);
        }
        let (context, _, project) = self.settings(&t).map_err(HandBackError::Store)?;
        let sandbox = sandbox_name(context, &project);
        let t_id = tid(id).map_err(HandBackError::Store)?;
        let f = TicketFiles::for_ticket(&t_id);
        let store = |e: OshError| HandBackError::Store(e.to_string());
        let (view, events, last) = self
            .fold_last(&sandbox, &f, SessionView::default(), 0)
            .await
            .map_err(store)?;
        // A session started with no prompt waits at its input, though no stop says so.
        let bare = matches!(
            &last,
            Some(SessionEvent::SessionStart { source, .. }) if source != "compact"
        );
        let ctl = &self.inner.ctl;
        // one that was killed in a turn writes no end of it
        let idle = view.idle
            || bare
            || !self
                .osh_retried(|| ctl.alive(&sandbox, &t_id))
                .await
                .map_err(store)?;
        Ok(Turn { idle, events })
    }

    /// Set ticket `id`'s "ask before each step" switch; with a session a run follows, the
    /// `hold` marker too, so the Stop hook hands over no waiting step while it is on.
    pub async fn set_ask_before(&self, id: &str, on: bool) -> Result<(), HandBackError> {
        // Turning it off would let the session's waiting step start.
        if let Some(p) = self.removing_project_of(id) {
            return Err(HandBackError::Removing(p));
        }
        self.keep(id, move |t| t.ask_before = on)
            .await
            .map_err(|e| HandBackError::Store(format!("cannot save the switch: {e}")))?;
        // Shown at once: a client reads the switch back from the step progress.
        self.inner.status.set_held(id, on);
        let live = lock(&self.inner.live).get(id).cloned();
        if let Some(live) = live {
            let l = live.lock().await;
            let ctl = &self.inner.ctl;
            self.osh_retried(|| ctl.control(&l.sandbox, &l.files, Control::Hold(on)))
                .await
                .map_err(|e| HandBackError::Store(format!("cannot tell the session: {e}")))?;
        }
        Ok(())
    }

    /// Put an image pasted into ticket `id`'s session into the ticket's share folder, at
    /// `<share>/<flat>/pane/`, and give its path as the sandbox sees it. Refused for a `done`
    /// ticket and for one tagged `no-attachments`.
    pub async fn pane_image(&self, id: &str, image: NewImage) -> Result<String, MessageError> {
        let _op = self
            .sandbox_op(id)
            .map_err(|s| MessageError::Unsent(migration::being_moved(&s)))?;
        let id2 = id.to_string();
        let t = self
            .with_store(move |s| s.get(&id2))
            .await
            .map_err(|e| MessageError::Store(e.to_string()))?;
        if t.status == Status::Done {
            return Err(MessageError::Done);
        }
        if t.tags.iter().any(|g| g == NO_ATTACHMENTS_TAG) {
            return Err(MessageError::Unsent(format!(
                "the ticket is tagged {NO_ATTACHMENTS_TAG}"
            )));
        }
        let (context, _, project) = self.settings(&t).map_err(MessageError::Store)?;
        let sandbox = sandbox_name(context, &project);
        let Some(share) = self.share_dir(&sandbox) else {
            return Err(MessageError::Unsent(
                "the runner has no shares folder".into(),
            ));
        };
        let name = format!("{}.{}", new_uuid(), image_ext(image.media_type));
        let flat = flat_of(id).map_err(|e| MessageError::Unsent(e.to_string()))?;
        let dir = share.join(&flat).join(SHARE_PANE);
        let (file, data) = (dir.join(&name), image.data);
        tokio::task::spawn_blocking(move || {
            std::fs::create_dir_all(&dir)?;
            std::fs::write(file, data)
        })
        .await
        .map_err(|e| MessageError::Store(e.to_string()))?
        .map_err(|e| MessageError::Store(format!("cannot keep the image: {e}")))?;
        Ok(format!(
            "/sandbox/{SHARE_FOLDER}/{flat}/{SHARE_PANE}/{name}"
        ))
    }

    /// Make sure ticket `id`'s tmux session is there for a client to attach to, and say
    /// where: `(sandbox name, tmux session name)`. A live session is only named, never
    /// started a second time. A gone one is started bare (no step is given): resumed when
    /// its kept session began, else under a fresh UUID. Refused for a `done` ticket and
    /// for one with no kept session.
    pub async fn ensure_session(&self, id: &str) -> Result<(String, String), HandBackError> {
        self.ensure_session_with(id, true).await
    }

    /// [`Runner::ensure_session`]; with `start` false a gone session is not started:
    /// `HandBackError::Closed`.
    pub async fn ensure_session_with(
        &self,
        id: &str,
        start: bool,
    ) -> Result<(String, String), HandBackError> {
        // A session started now would outlive the removal's stop and race its sandbox delete.
        if let Some(p) = self.removing_project_of(id) {
            return Err(HandBackError::Removing(p));
        }
        // Or write into a home the move has already copied.
        let _op = self.sandbox_op(id).map_err(HandBackError::Moving)?;
        let store = |e: String| HandBackError::Store(e);
        let id2 = id.to_string();
        let t = self
            .with_store(move |s| s.get(&id2))
            .await
            .map_err(|e| store(e.to_string()))?;
        if t.status == Status::Done {
            return Err(HandBackError::Done);
        }
        let Some(kept) = self.inner.state.ticket(id).session else {
            return Err(HandBackError::NoSession);
        };
        let (context, _, project) = self.settings(&t).map_err(store)?;
        let sandbox = sandbox_name(context, &project);
        let t_id = tid(id).map_err(store)?;
        let f = TicketFiles::for_ticket(&t_id);
        // Under the session's lock, as every start is, so none starts it twice.
        let live = self.live_of(id, &sandbox, &f);
        let mut l = live.lock().await;
        let ctl = &self.inner.ctl;
        let alive = self
            .osh_retried(|| ctl.alive(&sandbox, &t_id))
            .await
            .map_err(|e| store(e.to_string()))?;
        if alive {
            return Ok((sandbox, t_id.flat()));
        }
        if !start {
            return Err(HandBackError::Closed);
        }
        let (uuid, how) = if kept.started {
            (kept.id.clone(), Start::Resume)
        } else {
            // One millhouse chose that never began: never `--session-id` it again.
            let fresh = KeptSession {
                id: new_uuid(),
                transcript: None,
                ..kept
            };
            let uuid = fresh.id.clone();
            self.keep(id, move |t| t.session = Some(fresh))
                .await
                .map_err(|e| store(format!("cannot keep the session: {e}")))?;
            (uuid, Start::New)
        };
        let budget = self.live_budget(&t).await;
        let new = matches!(how, Start::New);
        let path = events_path(&f);
        let size = self
            .osh_retried(|| ctl.slice(&sandbox, &path, 0, 1))
            .await
            .map_err(|e| store(e.to_string()))?
            .2;
        let started = self
            .osh_retried(|| {
                let how = if new { Start::New } else { Start::Resume };
                ctl.start(&sandbox, &t_id, &f, &uuid, how, &budget, None)
            })
            .await
            .map_err(|e| store(format!("cannot start the session: {e}")))?;
        // Started bare: a run that follows it sees it idle at its `session_start`, and a
        // step it had under way (the session was gone mid-step) is given again.
        l.bare_start |= started;
        if started
            && let Ok(seen) = self.wait_started(&sandbox, &f, size).await
            && let Some(sid) = seen.session_id
        {
            // Claude made it: from now on it is resumed, never given `--session-id` again.
            let transcript = seen.transcript;
            let kept = self
                .keep(id, move |t| {
                    if let Some(k) = t.session.as_mut() {
                        k.id = sid;
                        k.started = true;
                        k.transcript = transcript.or(k.transcript.take());
                    }
                })
                .await;
            if let Err(e) = kept {
                eprintln!("millhouse: runner: {id}: cannot keep the session: {e}");
            }
        }
        Ok((sandbox, t_id.flat()))
    }

    /// The live session entry of ticket `id`'s run, made on its first call.
    fn live_of(
        &self,
        id: &str,
        sandbox: &str,
        files: &TicketFiles,
    ) -> Arc<tokio::sync::Mutex<LiveSession>> {
        lock(&self.inner.live)
            .entry(id.to_string())
            .or_insert_with(|| {
                Arc::new(tokio::sync::Mutex::new(LiveSession {
                    sandbox: sandbox.to_string(),
                    files: files.clone(),
                    idle: false,
                    typed: false,
                    typed_next: false,
                    release: false,
                    bare_start: false,
                    quiet_mark: None,
                }))
            })
            .clone()
    }

    /// The owner's message `m` to ticket `id`'s session: 1 to `ANSWER_MAX_CHARS`
    /// characters, not only blanks (none with images), never for a sub-agent (they are
    /// reached through the session) and never starting with `<task-notification>` (the
    /// session would take it as Claude's own). It may start with `/`. It is routed by
    /// where the ticket is, under `routing`, so no run's end or follow-up start is decided
    /// in between:
    ///
    /// - refused for a `done` ticket and a `needs_you` one (the answer box);
    /// - for a `working` or `queued` ticket, typed into its session when the run follows
    ///   it idle and nothing is held before it (`Sent`, it steers); else held: queued, and
    ///   the session told the owner steers, so its Stop hook hands nothing over; the run
    ///   types every held message as one paste at the session's next idle stop (`Held`).
    ///   A ticket with no session yet (`prepare`, or not started) holds it too;
    /// - for any other ticket: held when a follow-up is pending, refused when no agent
    ///   has worked on it (no kept session), else what `m.mode` asks: a follow-up run
    ///   (`Started`, the ticket goes `queued`), or only typed into the session, started
    ///   again if it is gone (`Sent`, the status stays).
    ///
    /// The work runs in a task of its own, so a caller that stops waiting (a dropped HTTP
    /// request) cannot cut it between the queue and the steering marker.
    pub async fn message(&self, id: &str, m: Message) -> Result<Sent, MessageError> {
        if let Some(p) = self.removing_project_of(id) {
            return Err(MessageError::Removing(p));
        }
        // Held until it is delivered: a move closes the sessions only once it is done.
        let op = self
            .sandbox_op(id)
            .map_err(|s| MessageError::Unsent(migration::being_moved(&s)))?;
        let (r, id) = (self.clone(), id.to_string());
        tokio::spawn(async move {
            let _op = op;
            r.deliver(&id, m).await
        })
        .await
        .unwrap_or_else(|e| Err(MessageError::Store(format!("the message task failed: {e}"))))
    }

    async fn deliver(&self, id: &str, mut m: Message) -> Result<Sent, MessageError> {
        let images = std::mem::take(&mut m.images);
        // Text with nothing left once cleaned would replay as no text; images alone are
        // a message.
        if is_blank(&m.text) {
            if images.is_empty() {
                return Err(MessageError::Empty);
            }
            m.text = String::new();
        }
        if m.text.chars().count() > ANSWER_MAX_CHARS {
            return Err(MessageError::TooLong);
        }
        if m.agent.is_some() {
            return Err(MessageError::BadAgent);
        }
        if reserved(&m.text) {
            return Err(MessageError::Reserved);
        }
        if images.len() > MAX_IMAGES {
            return Err(MessageError::Image(format!(
                "a message carries at most {MAX_IMAGES} images"
            )));
        }
        if images
            .iter()
            .any(|i| i.data.len() > MAX_IMAGE_BYTES || image_type(&i.data) != Some(i.media_type))
        {
            return Err(MessageError::Image(
                "an image is not one that can be sent".into(),
            ));
        }
        if images.is_empty() {
            return self.route(id, m, Vec::new()).await;
        }
        let held = self.image_lock(id);
        let g = held.lock().await;
        let refs = match self.save_images(id, &images).await {
            Ok(r) => r,
            Err(e) => {
                drop(g);
                self.drop_image_lock(id, held);
                return Err(e);
            }
        };
        let r = self.route(id, m, refs.clone()).await;
        let queued = self
            .inner
            .state
            .ticket(id)
            .queue
            .iter()
            .any(|q| q.images.iter().any(|i| refs.contains(i)));
        if r.is_err() && !queued {
            self.remove_images(id, &refs).await;
        }
        drop(g);
        self.drop_image_lock(id, held);
        r
    }

    /// Ticket `id`'s image lock (see `images`).
    fn image_lock(&self, id: &str) -> Arc<tokio::sync::Mutex<()>> {
        lock(&self.inner.images)
            .entry(id.to_string())
            .or_default()
            .clone()
    }

    /// Give up a handle on ticket `id`'s image lock (already unlocked); the lock goes once
    /// no one else holds or waits on it. Handles are taken under the map's mutex, so the
    /// count read under it is exact.
    fn drop_image_lock(&self, id: &str, handle: Arc<tokio::sync::Mutex<()>>) {
        let mut map = lock(&self.inner.images);
        drop(handle);
        if map.get(id).is_some_and(|m| Arc::strong_count(m) == 1) {
            map.remove(id);
        }
    }

    /// Remove the kept files of `refs` of ticket `id`.
    async fn remove_images(&self, id: &str, refs: &[ImageRef]) {
        let Some(dir) = self.images_dir(id) else {
            return;
        };
        let files: Vec<PathBuf> = refs.iter().map(|r| dir.join(&r.file)).collect();
        let r = tokio::task::spawn_blocking(move || {
            files.iter().try_for_each(|f| remove_share_entry(f))
        })
        .await;
        if !matches!(r, Ok(Ok(()))) {
            eprintln!("millhouse: runner: {id}: cannot remove the images of an unsent message");
        }
    }

    /// Route checked message `m` with its kept `images` (see `message`).
    async fn route(
        &self,
        id: &str,
        m: Message,
        images: Vec<ImageRef>,
    ) -> Result<Sent, MessageError> {
        let routing = self.inner.routing.lock().await;
        let id2 = id.to_string();
        let t = self
            .with_store(move |s| s.get(&id2))
            .await
            .map_err(|e| MessageError::Store(e.to_string()))?;
        match t.status {
            Status::NeedsYou => return Err(MessageError::NeedsYou),
            Status::Done => return Err(MessageError::Done),
            // A run is under way, or comes: into its session.
            Status::Working | Status::Queued => return self.steer(id, &m, &images).await,
            _ => {}
        }
        // A follow-up start left on a ticket the owner moved away from `queued` would hold
        // every message: it goes, and the queue is taken in order by what starts now.
        self.drop_stale_start(id, t.status).await;
        let kept = self.inner.state.ticket(id);
        // A follow-up is on its way (its run not yet claimed, or ending): the message
        // waits in the queue with its first one.
        if kept.start == Some(Mode::FollowUp) {
            self.enqueue(id, &m, &images, None).await?;
            return Ok(Sent::Held);
        }
        let Some(session) = kept.session.clone() else {
            return Err(MessageError::NoSession);
        };
        match m.mode {
            Mode::FollowUp => self.start_follow_up(&t, &m, &images).await,
            Mode::Quick => {
                // Only typed or held: nothing a run's end decides depends on it.
                drop(routing);
                self.type_now(&t, &session, Some((&m, &images))).await
            }
        }
    }

    /// Message `m` with its kept `images` to `working` or `queued` ticket `id`, under
    /// `routing` (see `message`). Read under the live session's lock, which the run holds
    /// to give a step and to type, so the run either sees the held message when it gives
    /// a step, or this sees the session it gives it to.
    async fn steer(
        &self,
        id: &str,
        m: &Message,
        images: &[ImageRef],
    ) -> Result<Sent, MessageError> {
        let live = lock(&self.inner.live).get(id).cloned();
        if let Some(live) = &live {
            let mut l = live.lock().await;
            if l.idle && self.inner.state.ticket(id).queue.is_empty() {
                let t_id = tid(id).map_err(MessageError::Unsent)?;
                let staged = self
                    .stage_images(id, &l.sandbox, images)
                    .await
                    .map_err(|e| MessageError::Unsent(format!("cannot share the images: {e}")))?;
                let text = typed_line(&m.text, &staged);
                self.inner
                    .ctl
                    .type_text(&l.sandbox, &t_id, &l.files, &text)
                    .await
                    .map_err(|e| MessageError::Unsent(e.to_string()))?;
                // Its prompt event follows: busy until the next stop.
                (l.idle, l.typed) = (false, true);
                return Ok(Sent::Sent);
            }
            self.enqueue(id, m, images, None).await?;
            self.steer_held(id, &l).await;
            return Ok(Sent::Held);
        }
        self.enqueue(id, m, images, None).await?;
        // A run that made its session meanwhile may have looked at the queue before the
        // message was in it.
        let live = lock(&self.inner.live).get(id).cloned();
        if let Some(live) = live {
            let l = live.lock().await;
            self.steer_held(id, &l).await;
        }
        Ok(Sent::Held)
    }

    /// Tell the session `l` of ticket `id` that the owner steers, for a held message: its
    /// Stop hook then hands no step over, and Claude stops for the message to be typed.
    /// Only logged when it fails: the message stays held all the same.
    async fn steer_held(&self, id: &str, l: &LiveSession) {
        let ctl = &self.inner.ctl;
        if let Err(e) = self
            .osh_retried(|| ctl.control(&l.sandbox, &l.files, Control::SetSteering))
            .await
        {
            eprintln!("millhouse: runner: {id}: cannot hold the session for a message: {e}");
        }
    }

    /// With no run following ticket `t`'s kept `session`: type the messages held for it,
    /// then `m` with its kept images when given, as one paste, if the session is idle.
    /// A session that is gone is resumed first (with no prompt) and is idle once its
    /// `session_start` is read; one that never began is not there to resume. A busy one
    /// gets `m` held (queued, the session told the owner steers) and a task that types the
    /// held messages at its next idle stop (`Held`). `Sent` once typed; `Held` with no `m`:
    /// still busy. Under the live session's lock, so a ticket's held messages are typed
    /// once.
    async fn type_now(
        &self,
        t: &Ticket,
        session: &KeptSession,
        m: Option<(&Message, &[ImageRef])>,
    ) -> Result<Sent, MessageError> {
        let id = t.id.as_str();
        let unsent = |e: String| MessageError::Unsent(e);
        let (context, _, project) = self.settings(t).map_err(unsent)?;
        let sandbox = sandbox_name(context, &project);
        let t_id = tid(id).map_err(unsent)?;
        let f = TicketFiles::for_ticket(&t_id);
        let live = self.live_of(id, &sandbox, &f);
        let mut l = live.lock().await;
        let ctl = &self.inner.ctl;
        let path = events_path(&f);
        let alive = self
            .osh_retried(|| ctl.alive(&sandbox, &t_id))
            .await
            .map_err(|e| unsent(e.to_string()))?;
        let size = self
            .osh_retried(|| ctl.slice(&sandbox, &path, 0, 1))
            .await
            .map_err(|e| unsent(e.to_string()))?
            .2;
        let idle = if alive {
            // Folded from the last typing (or the start): the view of the whole file.
            let from = l.quiet_mark.filter(|m| *m <= size).unwrap_or(0);
            let (view, _, last) = self
                .fold_last(&sandbox, &f, SessionView::default(), from)
                .await
                .map_err(|e| unsent(e.to_string()))?;
            // A session started with no prompt waits at its input, though no stop says so
            // (not one that compacted mid-turn).
            let bare = matches!(
                &last,
                Some(SessionEvent::SessionStart { source, .. }) if source != "compact"
            );
            view.idle || bare
        } else {
            if !session.started {
                return Err(MessageError::NoSession);
            }
            let budget = self.live_budget(t).await;
            let started = self
                .osh_retried(|| {
                    ctl.start(
                        &sandbox,
                        &t_id,
                        &f,
                        &session.id,
                        Start::Resume,
                        &budget,
                        None,
                    )
                })
                .await
                .map_err(|e| unsent(format!("cannot start the session: {e}")))?;
            if started {
                self.wait_started(&sandbox, &f, size).await?;
            }
            true
        };
        // Read again under the lock, which `start_follow_up` holds too: a run on its way
        // (or a follow-up start, whose message is in the queue) takes the messages.
        let id2 = id.to_string();
        let now = self
            .with_store(move |s| s.get(&id2))
            .await
            .map_err(|e| MessageError::Store(e.to_string()))?;
        // One read of the ticket's state for the start and the queue: a follow-up start
        // writes both at once.
        let kept = self.inner.state.ticket(id);
        let run_comes = matches!(
            now.status,
            Status::Working | Status::Queued | Status::NeedsYou | Status::Done
        ) || kept.start.is_some();
        if run_comes || !idle {
            let Some((m, images)) = m else {
                return Ok(Sent::Held);
            };
            self.enqueue(id, m, images, None).await?;
            self.steer_held(id, &l).await;
            if !run_comes {
                self.spawn_held_typer(id);
            }
            return Ok(Sent::Held);
        }
        let mut held = kept.queue;
        let kept_len = held.len();
        let mut parts = Vec::new();
        // As many as fit in one paste (`PASTE_MAX_BYTES`), in order; the rest are held
        // for the next idle stop.
        let mut cut = false;
        for (n, (text, refs)) in held
            .iter()
            .map(|q| (q.text.as_str(), q.images.as_slice()))
            .chain(m.map(|(m, i)| (m.text.as_str(), i)))
            .enumerate()
        {
            let staged = self
                .stage_images(id, &sandbox, refs)
                .await
                .map_err(|e| unsent(format!("cannot share the images: {e}")))?;
            let line = typed_line(text, &staged);
            if !fits_paste(&parts, &line) {
                held.truncate(n);
                cut = true;
                break;
            }
            parts.push(line);
        }
        if parts.is_empty() {
            return Ok(Sent::Sent);
        }
        let size = self
            .osh_retried(|| ctl.slice(&sandbox, &path, 0, 1))
            .await
            .map_err(|e| unsent(e.to_string()))?
            .2;
        ctl.type_text(&sandbox, &t_id, &f, &parts.join("\n\n"))
            .await
            .map_err(|e| unsent(e.to_string()))?;
        // Busy until its prompt is read, for a run that starts now (see `reset_session`).
        (l.quiet_mark, l.idle, l.typed) = (Some(size), false, true);
        if !held.is_empty()
            && let Err(e) = self
                .keep(id, move |t| t.queue.retain(|q| !held.contains(q)))
                .await
        {
            eprintln!("millhouse: runner: {id}: cannot take typed messages off the queue: {e}");
        }
        if cut {
            // `m` did not fit, or held ones before it: typed at the next idle stop.
            if let Some((m, images)) = m.filter(|_| parts.len() <= kept_len) {
                self.enqueue(id, m, images, None).await?;
                self.steer_held(id, &l).await;
                self.spawn_held_typer(id);
                return Ok(Sent::Held);
            }
            self.spawn_held_typer(id);
        }
        Ok(Sent::Sent)
    }

    /// Start a task that types ticket `id`'s held messages at its session's next idle stop
    /// while no run follows it (`type_now`, every poll), unless one runs already. It ends
    /// once they are typed or gone, when the ticket is `working`, `queued`, `needs_you` or
    /// `done` (a run or the cleanup takes them), or after `HELD_WAIT`, which, like a
    /// failure, leaves them queued with a note.
    fn spawn_held_typer(&self, id: &str) {
        if !lock(&self.inner.typers).insert(id.to_string()) {
            return;
        }
        let (me, id) = (self.clone(), id.to_string());
        let h = tokio::spawn(async move {
            me.type_held_later(&id).await;
            lock(&me.inner.typers).remove(&id);
        });
        let mut tasks = lock(&self.inner.tasks);
        tasks.retain(|h| !h.is_finished());
        tasks.push(h);
    }

    async fn type_held_later(&self, id: &str) {
        let since = Instant::now();
        loop {
            tokio::time::sleep(self.session_poll()).await;
            let id2 = id.to_string();
            let Ok(t) = self.with_store(move |s| s.get(&id2)).await else {
                return;
            };
            if matches!(
                t.status,
                Status::Working | Status::Queued | Status::NeedsYou | Status::Done
            ) || self.removing_ticket(&t)
                || self.moving_ticket(&t)
            {
                return;
            }
            let kept = self.inner.state.ticket(id);
            let Some(session) = kept.session.clone() else {
                return;
            };
            if kept.queue.is_empty() || kept.start.is_some() {
                return;
            }
            let why = match self.type_now(&t, &session, None).await {
                Ok(Sent::Held) if since.elapsed() < HELD_WAIT => continue,
                Ok(Sent::Held) => format!(
                    "the session was not idle for {} minutes",
                    HELD_WAIT.as_secs() / 60
                ),
                // Typed; any that did not fit in the paste go at the next idle stop.
                Ok(_) => continue,
                Err(e) => e.to_string(),
            };
            let n = kept.queue.len();
            let note = format!(
                "runner: {n} held message(s) not typed into the session: {why}; they stay queued for the next follow-up run"
            );
            self.comment(id, &note).await;
            return;
        }
    }

    /// Wait (at most `START_GRACE`) for a `session_start` in the ticket's event file after
    /// offset `from`: the session just started waits at its input from then on.
    async fn wait_started(
        &self,
        sandbox: &str,
        f: &TicketFiles,
        from: u64,
    ) -> Result<SessionView, MessageError> {
        let since = Instant::now();
        loop {
            let seen = self
                .fold_events(sandbox, f, SessionView::default(), from)
                .await
                .map_err(|e| MessageError::Unsent(e.to_string()))?
                .0;
            if seen.session_id.is_some() {
                return Ok(seen);
            }
            if since.elapsed() >= START_GRACE {
                return Err(MessageError::Unsent(format!(
                    "the session did not start in {} s",
                    START_GRACE.as_secs()
                )));
            }
            tokio::time::sleep(self.inner.poll.min(START_POLL)).await;
        }
    }

    /// Queue `m` with its kept `images` for ticket `id`, last, and set its pending start
    /// to `start` when given.
    async fn enqueue(
        &self,
        id: &str,
        m: &Message,
        images: &[ImageRef],
        start: Option<Mode>,
    ) -> Result<Queued, MessageError> {
        let q = Queued {
            text: m.text.clone(),
            target: m.agent.clone(),
            queued_at: OffsetDateTime::now_utc(),
            images: images.to_vec(),
        };
        let q2 = q.clone();
        self.keep(id, move |t| {
            t.queue.push(q2);
            if start.is_some() {
                t.start = start;
            }
        })
        .await
        .map_err(|e| MessageError::Store(format!("cannot queue the message: {e}")))?;
        Ok(q)
    }

    /// Queue `m` and start a follow-up run for it: the pending start is written first,
    /// then the ticket moves from `from` to `queued` with a history line. When the owner
    /// moved the ticket meanwhile, the new status decides: `queued` or `working`, a run
    /// takes the message (no start); `backlog`, `blocked` or `in_review`, the move is
    /// tried again from there; `needs_you` or `done`, the message is taken back and
    /// refused as it would be. A move that cannot be written takes the message back too.
    async fn start_follow_up(
        &self,
        t: &Ticket,
        m: &Message,
        images: &[ImageRef],
    ) -> Result<Sent, MessageError> {
        let (id, from) = (t.id.as_str(), t.status);
        // Under the live session's lock, which no-run typing holds (`type_now`): it never
        // types the follow-up's message, and sees the start once it is written. The entry
        // is made here when none is there yet, so a typer starting meanwhile waits too.
        let live = match (self.settings(t), tid(id)) {
            (Ok((c, _, project)), Ok(t_id)) => {
                let sandbox = sandbox_name(c, &project);
                Some(self.live_of(id, &sandbox, &TicketFiles::for_ticket(&t_id)))
            }
            _ => lock(&self.inner.live).get(id).cloned(),
        };
        let _typing = match &live {
            Some(l) => Some(l.lock().await),
            None => None,
        };
        let q = self.enqueue(id, m, images, Some(Mode::FollowUp)).await?;
        let mut from = from;
        let refused = 'tries: {
            for _ in 0..FOLLOW_UP_MOVE_TRIES {
                let hook = lock(&self.inner.before_follow_up_move).clone();
                if let Some(hook) = hook {
                    hook(id);
                }
                let moved = self
                    .guarded(id, from, |s, id, expect| {
                        s.set_status_if(id, expect, Status::Queued, Some(FOLLOW_UP_NOTE), ACTOR)
                    })
                    .await;
                match moved {
                    Wrote::Done => return Ok(Sent::Started),
                    Wrote::Moved(Status::Queued | Status::Working) => {
                        self.undo_follow_up(id, None).await;
                        return Ok(Sent::Queued);
                    }
                    Wrote::Moved(now @ (Status::Backlog | Status::Blocked | Status::InReview)) => {
                        from = now;
                    }
                    Wrote::Moved(Status::NeedsYou) => break 'tries MessageError::NeedsYou,
                    Wrote::Moved(Status::Done) => break 'tries MessageError::Done,
                    Wrote::Failed => {
                        break 'tries MessageError::Store("cannot start the follow-up run".into());
                    }
                }
            }
            MessageError::Store("the ticket kept moving; the follow-up did not start".into())
        };
        self.undo_follow_up(id, Some(q)).await;
        Err(refused)
    }

    /// Drop ticket `id`'s pending follow-up start, and take message `q` off its queue
    /// when given.
    async fn undo_follow_up(&self, id: &str, q: Option<Queued>) {
        let undo = self
            .keep(id, move |t| {
                t.start = None;
                if let Some(q) = q
                    && let Some(at) = t.queue.iter().position(|e| *e == q)
                {
                    t.queue.remove(at);
                }
            })
            .await;
        if let Err(e) = undo {
            eprintln!("millhouse: runner: {id}: cannot drop the follow-up start: {e}");
        }
    }

    /// Call `hook` with the ticket id right before a message's follow-up start moves the
    /// ticket to `queued`; for tests.
    #[doc(hidden)]
    pub fn set_before_follow_up_move(&self, hook: impl Fn(&str) + Send + Sync + 'static) {
        *lock(&self.inner.before_follow_up_move) = Some(Arc::new(hook));
    }

    /// How many sandbox names have an apply lock; for tests.
    #[doc(hidden)]
    pub fn apply_locks(&self) -> usize {
        lock(&self.inner.applying).len()
    }

    /// Wait until every run started so far has ended, and every transcript save they
    /// started too (test support).
    pub async fn wait_idle(&self) {
        loop {
            // A run starts its saves before it ends, so once the runs taken here are
            // awaited, the next look sees their saves.
            let mut hs = std::mem::take(&mut *lock(&self.inner.tasks));
            hs.extend(lock(&self.inner.saves).drain(..).map(|(_, h)| h));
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
    ///
    /// The project's playbook file is read here, before the claim, and only here: the list
    /// built from it at the claim is saved and followed to the end, so an edit applies to
    /// the next ticket. A file that fails to parse blocks the ticket (and only its
    /// project's tickets). The project file is read
    /// here too, for the repository; a broken one blocks the ticket as well.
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
        // A project marked for removal since `tick` listed it: the ticket stays queued.
        if t.status != Status::Queued || self.removing_ticket(&t) {
            return;
        }
        // The project is read again here, at the claim: its context (sandbox, login,
        // usage-limit pause) is carried through the whole run.
        let loaded = match self.claim_settings(&t) {
            Ok((context, ctx, project, file_url)) => match Self::repo_url(&ctx, &project, file_url)
            {
                Ok(url) => self
                    .load_playbook(&project)
                    .await
                    .map(|file| ((context, ctx, project, url), file)),
                Err(r) => Err(r),
            },
            Err(r) => Err(r),
        };
        let ((context, ctx, project, repo_url), file) = match loaded {
            Ok(v) => v,
            Err(r) => {
                self.guarded(id, Status::Queued, move |s, id, expect| {
                    s.set_status_if(id, expect, Status::Blocked, Some(&r), ACTOR)
                })
                .await;
                return;
            }
        };
        let kept = self.inner.state.ticket(id);
        let claimed = self
            .guarded(id, Status::Queued, |s, id, expect| {
                s.set_status_if(id, expect, Status::Working, Some("runner: started"), ACTOR)
            })
            .await;
        if claimed != Wrote::Done {
            return;
        }
        let follow = self.follow_up_start(id, &kept).await;
        let own = follow.as_ref().map(|f| f.message.clone());
        // Marked between the look above and the claim: nothing is started.
        let end = if self.removing_ticket(&t) {
            End::Cancelled
        } else {
            self.drive(
                &t,
                context,
                &ctx,
                &project,
                &repo_url,
                file.as_ref(),
                utc_stamp(),
                follow,
            )
            .await
        };
        {
            let _g = self.inner.routing.lock().await;
            self.finish(id, end.clone()).await;
            self.after_run(id, &end, own.as_ref()).await;
        }
        // A parked run keeps its record (and its images): the move resumes it.
        if end == End::Parked {
            return;
        }
        self.forget(id).await;
        self.prune_images(id).await;
    }

    /// A claimed run's pending follow-up, from the ticket's kept state read before the
    /// claim: its session and its first queued message. The pending start is cleared
    /// either way; one without a session or a message is noted, and the run is an ordinary
    /// one. The message stays queued until the follow-up's step runs.
    async fn follow_up_start(&self, id: &str, kept: &TicketState) -> Option<FollowUpStart> {
        if kept.start != Some(Mode::FollowUp) {
            return None;
        }
        if let Err(e) = self.keep(id, |t| t.start = None).await {
            eprintln!("millhouse: runner: {id}: cannot clear the follow-up start: {e}");
        }
        match (&kept.session, kept.queue.first()) {
            (Some(session), Some(q)) => Some(FollowUpStart {
                session: session.clone(),
                message: q.clone(),
                first: q.text.clone(),
            }),
            _ => {
                self.comment(id, FOLLOW_UP_DROPPED).await;
                None
            }
        }
    }

    /// The playbook file of `project`, or why it cannot be used (`playbook <file>:
    /// <error>`). No folder configured, or no file on disk, is no playbook.
    async fn load_playbook(&self, project: &str) -> Result<Option<PlaybookFile>, String> {
        let Some(dir) = self.inner.playbooks_dir.clone() else {
            return Ok(None);
        };
        let project = project.to_string();
        tokio::task::spawn_blocking(move || playbooks::load_project(&dir, &project))
            .await
            .unwrap_or_else(|e| Err(format!("playbooks: cannot read: {e}")))
            .map_err(|e| reason_head("", &e))
    }

    /// The `[budget]` of `t`'s project playbook, read now (a follow-up message or a resume
    /// uses the file as it is, not the saved plan); the default when there is none or it
    /// is broken.
    async fn live_budget(&self, t: &Ticket) -> playbooks::Budget {
        let Some(project) = &t.project else {
            return playbooks::Budget::default();
        };
        let Ok((project, _)) = self.project_file(project) else {
            return playbooks::Budget::default();
        };
        match self.load_playbook(&project).await {
            Ok(file) => playbooks::selection(file.as_ref()).budget,
            Err(_) => playbooks::Budget::default(),
        }
    }

    /// The repository a run of `project` clones: its project file's `repo_url` (`file_url`,
    /// from the claim's one read of the file), else the context's template; or why it
    /// cannot run (`project <name>: <error>`).
    fn repo_url(
        ctx: &ContextConfig,
        project: &str,
        file_url: Option<String>,
    ) -> Result<String, String> {
        if let Some(url) = &file_url {
            check_repo_url(url).map_err(|e| reason_head(&format!("project {project}: "), &e))?;
        }
        Ok(ctx.repo_url_or(file_url, project))
    }

    /// Clear each pending follow-up start whose ticket is not `queued` (see
    /// `drop_stale_start`). At a restart the process died between writing it and moving
    /// the ticket; on a tick the owner moved the ticket away before a run claimed it.
    async fn drop_stale_starts(&self) {
        let _g = self.inner.routing.lock().await;
        self.drop_stale_starts_locked().await;
    }

    /// `drop_stale_starts` for a tick: skipped while `routing` is held, so a slow message
    /// never stalls the tick; the next one tries again.
    async fn drop_stale_starts_now(&self) {
        if let Ok(_g) = self.inner.routing.try_lock() {
            self.drop_stale_starts_locked().await;
        }
    }

    async fn drop_stale_starts_locked(&self) {
        for (id, t) in self.inner.state.tickets() {
            if t.start.is_none() {
                continue;
            }
            let id2 = id.clone();
            if let Ok(now) = self.with_store(move |s| s.get(&id2)).await {
                self.drop_stale_start(&id, now.status).await;
            }
        }
    }

    /// Under `routing`: clear ticket `id`'s pending follow-up start when its ticket, now
    /// `status`, is not `queued` and no run of it is under way, so no run would claim it,
    /// and a quick start an older runner left. Its queue stays. Whether it was
    /// cleared.
    async fn drop_stale_start(&self, id: &str, status: Status) -> bool {
        let stale = match self.inner.state.ticket(id).start {
            None => false,
            // Typed-in messages need no start: one an older runner left never starts.
            Some(Mode::Quick) => true,
            Some(Mode::FollowUp) => {
                status != Status::Queued && !lock(&self.inner.running).contains(id)
            }
        };
        if !stale {
            return false;
        }
        match self.keep(id, |t| t.start = None).await {
            Ok(()) => true,
            Err(e) => {
                eprintln!("millhouse: runner: {id}: cannot clear a stale follow-up start: {e}");
                false
            }
        }
    }

    /// Carry on with a run an earlier runner process started, from its record. `context`:
    /// the ticket's project's, as read at the restart.
    async fn resume_ticket(&self, rec: RunRecord, context: Option<Context>) {
        let id = rec.ticket.clone();
        let end = self.resumed(&rec, context).await;
        {
            let _g = self.inner.routing.lock().await;
            self.finish(&id, end.clone()).await;
            let own = rec
                .plan
                .as_ref()
                .and_then(|p| p.resumed.as_ref())
                .and_then(|r| r.message.clone());
            self.after_run(&id, &end, own.as_ref()).await;
        }
        if end == End::Parked {
            return;
        }
        self.forget(&id).await;
        self.prune_images(&id).await;
    }

    /// Follow the record's job (if any) as the step at the saved index, then run the
    /// steps after it. The saved list is used as it is. Every path that gives up before
    /// following the job cancels it first: it may still be running in the kept sandbox, and
    /// a later run there would work beside it.
    async fn resumed(&self, rec: &RunRecord, context: Option<Context>) -> End {
        let id = rec.ticket.as_str();
        let Some(mut plan) = rec.plan.clone() else {
            // `resume` blocks a record with no plan; one that gets here anyway is lost.
            if let Some(job) = &rec.job {
                self.cancel(job).await;
            }
            return End::Blocked(LOST_RUN.into());
        };
        // A job belongs to the exec step at the saved index; a result check, a prompt step
        // or the end of the list has none and is simply run again.
        let exec = plan
            .steps
            .get(plan.index)
            .is_some_and(|s| matches!(s.action, Action::Exec { .. }));
        let mut asked = rec.asked.clone();
        if let Some(job) = &rec.job
            && exec
        {
            self.show_step(id, &plan, None, None, first_line_of(&plan, asked.as_ref()));
            // Started before this process: its start is taken as the runner's own.
            let r = self.end_exec(id, &plan, job, None).await;
            if let Err(end) = self.settle(id, &mut plan, r, &mut asked).await {
                self.write_notes(id).await;
                let end = self.resume_hinted(id, &plan, end).await;
                self.collect_for(id, &rec.sandbox, &plan, &end).await;
                return end;
            }
        }
        let (sess, seed) = self.resumed_session(rec, &plan).await;
        let end = self
            .run_from(id, &rec.sandbox, context, &mut plan, asked, sess, seed)
            .await;
        let end = self.resume_hinted(id, &plan, end).await;
        self.collect_for(id, &rec.sandbox, &plan, &end).await;
        end
    }

    /// An interactive run's session after a restart. The saved one follows its event
    /// file again from the saved offset, through a new tail (the old one cancelled), which
    /// goes on the record at once. With none saved (no prompt step reached yet), the run's
    /// first prompt step starts from the events as they are now; before `prepare` has
    /// removed the file, from its start.
    async fn resumed_session(
        &self,
        rec: &RunRecord,
        plan: &SavedPlan,
    ) -> (Option<SessionRun>, Seed) {
        let id = rec.ticket.as_str();
        let f = plan.files();
        let Some(mut sess) = rec.session.clone() else {
            let (view, end) = self.session_seen(id, &rec.sandbox, &f).await;
            let from = if plan.index == 0 && removes_events(plan) {
                Some(0)
            } else {
                end
            };
            return (None, Seed { view, from });
        };
        // On failure no tail is left: the follow loop starts one.
        if let Err(e) = self.restart_tail(&rec.sandbox, &f, &mut sess).await {
            eprintln!("millhouse: runner: {id}: cannot follow the event file: {e}");
        }
        // Under the lock `Runner::answer` saves under, so an answer saved meanwhile stays.
        let _g = self.inner.answering.lock().await;
        if let Some(mut now) = self.inner.state.get(id) {
            now.session = Some(sess.clone());
            if let Err(e) = self.save(now).await {
                eprintln!("millhouse: runner: {id}: cannot save the new event tail: {e:?}");
            }
        }
        (Some(sess), Seed::default())
    }

    /// As [`setup_hinted`] for a resumed run: the ticket's tags are read again, and the
    /// repository is the one its `prepare` step was given (`sh -c <script> sh <project>
    /// <repo url> <branch> <ticket folder>`). A ticket that cannot be read gets no hint.
    async fn resume_hinted(&self, id: &str, plan: &SavedPlan, end: End) -> End {
        let at_prepare = plan
            .steps
            .get(plan.index)
            .filter(|s| s.phase == Phase::Prepare);
        let url = match at_prepare.map(|s| &s.action) {
            Some(Action::Exec { argv, .. }) => argv.get(5).cloned(),
            _ => None,
        };
        let (End::Blocked(_), Some(url)) = (&end, url) else {
            return end;
        };
        let id = id.to_string();
        let setup = self
            .with_store(move |s| s.get(&id))
            .await
            .is_ok_and(|t| is_setup(&t));
        setup_hinted(end, setup, plan, &url)
    }

    /// The ticket's project, its project's context and that context's section, or why
    /// the ticket cannot run. The project file is read now.
    fn settings(&self, t: &Ticket) -> Result<(Context, ContextConfig, String), String> {
        self.claim_settings(t).map(|(c, ctx, p, _)| (c, ctx, p))
    }

    /// [`Runner::settings`] plus the project file's own `repo_url`, from the one read of
    /// the file. The project keeps the ticket's spelling, as the sandbox name does.
    fn claim_settings(
        &self,
        t: &Ticket,
    ) -> Result<(Context, ContextConfig, String, Option<String>), String> {
        let project = t
            .project
            .as_deref()
            .map(str::trim)
            .filter(|p| !p.is_empty())
            .ok_or("ticket has no project")?;
        let (project, file) = self.project_file(project)?;
        let ctx = self
            .contexts()
            .get(context_name(file.context))
            .ok_or_else(|| self.missing_context(file.context))?;
        Ok((file.context, ctx, project, file.repo_url))
    }

    /// The file of registered project `project`, read now. The name is matched without
    /// regard to case, as the store does; or why there is none (`needs a project: …`
    /// when the file is missing).
    /// Returns the registered spelling with the file.
    fn project_file(&self, project: &str) -> Result<(String, ProjectFile), String> {
        let missing = || format!("{NEEDS_A_PROJECT}: no project named \"{project}\"");
        let dir = self.inner.projects_dir.as_deref().ok_or_else(missing)?;
        let names = crate::projects::project_names(dir)
            .map_err(|e| reason_head("", &format!("project {project}: {e}")))?;
        let name = names
            .iter()
            .find(|n| n.eq_ignore_ascii_case(project))
            .ok_or_else(missing)?;
        match read_project(dir, name) {
            Ok(Some(f)) => Ok((name.clone(), f)),
            Ok(None) => Err(missing()),
            Err(e) => Err(reason_head("", &e)),
        }
    }

    /// The context of registered project `project`, read from its file now; or why there
    /// is none (`needs a project: …` when the file is missing).
    fn project_context(&self, project: &str) -> Result<Context, String> {
        self.project_file(project).map(|(_, f)| f.context)
    }

    /// The context of `t`'s project, when it has a readable project file.
    fn ticket_context(&self, t: &Ticket) -> Option<Context> {
        let p = t.project.as_deref().map(str::trim)?;
        self.project_context(p).ok()
    }

    /// osh's sandbox spec. `toolchains` is left out when empty: osh reads an empty list as
    /// "no groups", while a missing one opens its default groups.
    ///
    /// The image is the project's own when it has one, else the context's. A context that
    /// lists its own `toolchains` (which replaces osh's defaults) gets the groups of the
    /// toolchains the sandbox's projects need added to its list.
    fn sandbox_spec(
        sandbox: &str,
        ctx: &ContextConfig,
        repo_url: &str,
        needs: &crate::toolchains::Needs,
    ) -> Value {
        let mut spec = json!({
            "name": sandbox,
            "image": needs.image.as_deref().unwrap_or(&ctx.image),
            "providers": ctx.providers,
            "repo": { "url": repo_url, "env_var": crate::gh::url_secret(repo_url) },
        });
        if let Some(groups) = crate::toolchains::spec_groups(&ctx.toolchains, needs) {
            spec["toolchains"] = json!(groups);
        }
        spec
    }

    /// What the registered projects of `sandbox` need: their toolchains (the union) and the
    /// image of the first of them that has one. A project file that cannot be read adds
    /// nothing.
    fn sandbox_needs(&self, sandbox: &str) -> crate::toolchains::Needs {
        let Some(dir) = self.inner.projects_dir.as_deref() else {
            return Default::default();
        };
        let mut names = crate::projects::project_names(dir).unwrap_or_default();
        names.sort();
        let files: Vec<ProjectFile> = names
            .iter()
            .filter_map(|n| read_project(dir, n).ok().flatten().map(|f| (n, f)))
            .filter(|(n, f)| sandbox_name(f.context, n) == sandbox)
            .map(|(_, f)| f)
            .collect();
        crate::toolchains::needs(
            files
                .iter()
                .map(|f| (f.toolchains.as_slice(), f.image.as_deref())),
        )
    }

    /// Where ticket `id`'s message images are kept; `None` without a shares folder.
    /// `None` too for an id that is no full ticket name.
    fn images_dir(&self, id: &str) -> Option<PathBuf> {
        let flat = flat_of(id).ok()?;
        Some(self.inner.shares_dir.as_ref()?.join(IMAGES_DIR).join(flat))
    }

    /// Keep `images` of a message to ticket `id` as files, each `<time>-<n>.<ext>`.
    async fn save_images(
        &self,
        id: &str,
        images: &[NewImage],
    ) -> Result<Vec<ImageRef>, MessageError> {
        if images.is_empty() {
            return Ok(Vec::new());
        }
        let dir = self.images_dir(id).ok_or_else(|| {
            MessageError::Image("images cannot be sent: the runner has no shares folder".into())
        })?;
        let stamp = OffsetDateTime::now_utc().unix_timestamp_nanos();
        let mut refs = Vec::new();
        let mut files = Vec::new();
        for (n, im) in images.iter().enumerate() {
            let file = format!("{stamp}-{}.{}", n + 1, image_ext(im.media_type));
            refs.push(ImageRef {
                file: file.clone(),
                name: im.name.clone(),
                media_type: im.media_type.to_string(),
                bytes: im.data.len() as u64,
            });
            files.push((file, im.data.clone()));
        }
        tokio::task::spawn_blocking(move || {
            std::fs::create_dir_all(&dir)?;
            for (f, data) in files {
                std::fs::write(dir.join(f), data)?;
            }
            Ok::<_, io::Error>(())
        })
        .await
        .map_err(io::Error::other)
        .and_then(|r| r)
        .map_err(|e| MessageError::Store(format!("cannot keep the images: {e}")))?;
        Ok(refs)
    }

    /// Put `refs` of ticket `id` into `sandbox`'s share folder, at
    /// `<share>/<flat>/messages/`, and give each as the sandbox sees it. An image no longer
    /// kept is left out, and logged.
    async fn stage_images(
        &self,
        id: &str,
        sandbox: &str,
        refs: &[ImageRef],
    ) -> io::Result<Vec<LineImage>> {
        if refs.is_empty() {
            return Ok(Vec::new());
        }
        let flat = flat_of(id)?;
        let (Some(from), Some(share)) = (self.images_dir(id), self.share_dir(sandbox)) else {
            return Err(io::Error::other("the runner has no shares folder"));
        };
        let to = share.join(&flat).join(SHARE_IMAGES);
        let all = refs.to_vec();
        let gone = tokio::task::spawn_blocking(move || copy_images(&from, &to, &all))
            .await
            .map_err(io::Error::other)??;
        for g in &gone {
            eprintln!(
                "millhouse: runner: {id}: image {} is gone; sent without it",
                g.name
            );
            let note = format!(
                "runner: the image {} of a message to the agent was no longer kept; the message went without it",
                g.name
            );
            self.comment(id, &note).await;
        }
        Ok(refs
            .iter()
            .filter(|r| !gone.contains(r))
            .map(|r| LineImage {
                path: format!("/sandbox/{SHARE_FOLDER}/{flat}/{SHARE_IMAGES}/{}", r.file),
                media_type: r.media_type.clone(),
                name: r.name.clone(),
            })
            .collect())
    }

    /// Remove ticket `id`'s kept images no queued message holds: those of messages
    /// written, dropped or kept as comments. Under `images`, so none of a message being
    /// routed goes.
    async fn prune_images(&self, id: &str) {
        let held = self.image_lock(id);
        let g = held.lock().await;
        self.prune_images_locked(id).await;
        drop(g);
        self.drop_image_lock(id, held);
    }

    /// `prune_images` under the ticket's image lock. The copies in the share folders stay
    /// until the ticket is done: a typed message names them, and the session may read
    /// them later.
    async fn prune_images_locked(&self, id: &str) {
        let Some(dir) = self.images_dir(id) else {
            return;
        };
        let keep: HashSet<String> = self
            .inner
            .state
            .ticket(id)
            .queue
            .iter()
            .flat_map(|q| q.images.iter().map(|i| i.file.clone()))
            .collect();
        let r = tokio::task::spawn_blocking(move || {
            // Keeps what `keep` names in `d`, removes the rest; `d` goes once empty.
            let prune = |d: &Path| -> io::Result<()> {
                let entries = match std::fs::read_dir(d) {
                    Ok(e) => e,
                    Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
                    Err(e) => return Err(e),
                };
                let mut left = 0;
                for e in entries {
                    let e = e?;
                    if keep.contains(&*e.file_name().to_string_lossy()) {
                        left += 1;
                    } else {
                        remove_share_entry(&e.path())?;
                    }
                }
                if left == 0 {
                    std::fs::remove_dir(d)?;
                }
                Ok(())
            };
            prune(&dir)
        })
        .await
        .map_err(io::Error::other)
        .and_then(|r| r);
        if let Err(e) = r {
            eprintln!("millhouse: runner: {id}: cannot remove unused images: {e}");
        }
    }

    /// The images of message `q`, put where `sandbox` sees them, and named at the end of the
    /// prompt of the plan's step `step` (a follow-up's) and of the plan's agent prompt, which
    /// a retry's prompt extends.
    async fn name_images(
        &self,
        id: &str,
        sandbox: &str,
        plan: &mut SavedPlan,
        step: &str,
        q: &Queued,
    ) -> io::Result<()> {
        let images = self.stage_images(id, sandbox, &q.images).await?;
        if images.is_empty() {
            return Ok(());
        }
        let paths: Vec<&str> = images.iter().map(|i| i.path.as_str()).collect();
        for s in plan.steps.iter_mut().filter(|s| s.name == step) {
            if let Action::Prompt { prompt, .. } = &mut s.action {
                prompt.push_str(&format!("\nThe owner's images: {}", paths.join(", ")));
            }
        }
        plan.agent_prompt
            .push_str(&format!("The owner's images: {}\n", paths.join(", ")));
        Ok(())
    }

    /// The folder osh shares read-only into `sandbox`: `<shares folder>/<sandbox>/attachments`
    /// (osh mounts a share at `/sandbox/<folder name>`, so it appears at
    /// `/sandbox/attachments`). The sandbox name holds the context, so a work ticket's
    /// files never reach a personal sandbox. `None` when the runner has no shares folder.
    fn share_dir(&self, sandbox: &str) -> Option<PathBuf> {
        let dir = self.inner.shares_dir.as_ref()?;
        Some(dir.join(sandbox).join(SHARE_FOLDER))
    }

    /// What the agent is told about the ticket's attachments. The tag `no-attachments`
    /// leaves them out; the prompt then says so.
    fn attachment_note(t: &Ticket) -> AttachmentNote {
        if t.attachments.is_empty() {
            AttachmentNote::None
        } else if t.tags.iter().any(|g| g == NO_ATTACHMENTS_TAG) {
            AttachmentNote::Skipped
        } else {
            AttachmentNote::Provided {
                dir: format!(
                    "/sandbox/{SHARE_FOLDER}/{}",
                    flat_of(&t.id).unwrap_or_default()
                ),
            }
        }
    }

    /// Put the ticket's attachments into the sandbox's share folder at `<flat>/`, replacing
    /// what an earlier run left there (so a removed attachment does not linger). A ticket
    /// without files or with the tag `no-attachments` leaves the folder empty.
    async fn stage_attachments(&self, t: &Ticket, sandbox: &str) -> io::Result<AttachmentNote> {
        let note = Self::attachment_note(t);
        let Some(share) = self.share_dir(sandbox) else {
            return Ok(note);
        };
        let from = self
            .inner
            .store
            .attachments_folder(&t.id)
            .map_err(io::Error::other)?;
        let flat = flat_of(&t.id)?;
        let copy = matches!(note, AttachmentNote::Provided { .. });
        let shares = self.inner.shares_dir.clone();
        tokio::task::spawn_blocking(move || {
            if let Some(shares) = shares {
                remove_from_other_shares(&shares, Some(&share), &flat)?;
            }
            stage_files(&share, &flat, copy.then_some(&from))
        })
        .await
        .map_err(io::Error::other)??;
        Ok(note)
    }

    /// Everything between the claim and the final status. `started`: the claim time.
    /// `follow`: the run is a follow-up of the kept session.
    #[allow(clippy::too_many_arguments)]
    async fn drive(
        &self,
        t: &Ticket,
        context: Context,
        ctx: &ContextConfig,
        project: &str,
        repo_url: &str,
        file: Option<&PlaybookFile>,
        started: String,
        follow: Option<FollowUpStart>,
    ) -> End {
        let sandbox = sandbox_name(context, project);
        // Every sandbox spec carries its share, so a later ticket's files work in a sandbox
        // that already exists.
        let note = match self.stage_attachments(t, &sandbox).await {
            Ok(n) => n,
            Err(e) => return End::Blocked(reason("cannot stage attachments: ", &e.to_string())),
        };
        let share = self.share_dir(&sandbox);
        // No playbook for the project: today's run, which never retries.
        let sel = playbooks::selection(file);
        let mut plan = match follow {
            None => build_plan(
                &sel,
                t,
                repo_url,
                project,
                &note,
                ctx.stage_max_secs,
                started,
            ),
            Some(f) => {
                let mut p = follow_up_plan(
                    &sel,
                    t,
                    repo_url,
                    project,
                    &note,
                    ctx.stage_max_secs,
                    started,
                    &f.session,
                    &f.first,
                );
                if let Some(r) = p.resumed.as_mut() {
                    r.message = Some(f.message.clone());
                }
                if let Err(e) = self
                    .name_images(&t.id, &sandbox, &mut p, FOLLOW_UP, &f.message)
                    .await
                {
                    return End::Blocked(reason(
                        "cannot share the message's images: ",
                        &e.to_string(),
                    ));
                }
                p
            }
        };
        let created = loop {
            if let Err(end) = self.wait_created(&t.id, &sandbox).await {
                return end;
            }
            let applying = lock(&self.inner.applying)
                .entry(sandbox.clone())
                .or_default()
                .clone();
            let Some(one) = self.lock_apply(&t.id, &sandbox, &applying).await else {
                self.drop_apply_lock(&sandbox, applying);
                return End::MoveRequeue;
            };
            // A create that timed out while this run waited for the lock marked the name.
            if lock(&self.inner.creating).contains_key(&sandbox) {
                drop(one);
                self.drop_apply_lock(&sandbox, applying);
                continue;
            }
            // Read under the lock: the image flow writes a new image under it.
            let mut spec =
                Self::sandbox_spec(&sandbox, ctx, repo_url, &self.sandbox_needs(&sandbox));
            if let Some(share) = &share {
                spec["share"] = json!({ "path": share.to_string_lossy(), "rw": false });
            }
            let r = self.inner.osh.create_sandbox(spec.clone()).await;
            if matches!(r, Err(OshError::TimedOut(_))) {
                // Before the lock is freed, so the next run of the name sees it.
                lock(&self.inner.creating).insert(sandbox.clone(), Instant::now());
            }
            // Before the lock is freed, so a second ticket of the project does not prepare
            // against a half-synced sandbox.
            if r.as_ref().is_ok_and(|v| v["action"] == "created") {
                self.sync_agent_setup(&t.id, &sandbox).await;
            }
            drop(one);
            self.drop_apply_lock(&sandbox, applying);
            break r;
        };
        match created {
            Ok(_) => {}
            // osh was not reached, so nothing has started: the next wake can safely retry.
            Err(OshError::Unreachable(_)) => return End::Requeue,
            // The create was sent and may still be going on: never create a second time.
            Err(OshError::TimedOut(_)) => return End::Blocked(CREATE_TIMED_OUT.into()),
            // Every spec carries the share, so any refusal that names it is about it.
            Err(OshError::Refused(m))
                if share
                    .as_ref()
                    .is_some_and(|p| m.contains(&*p.to_string_lossy()) || m.contains("share")) =>
            {
                let hint = share_hint(share.as_deref().unwrap_or(Path::new("")));
                return End::Blocked(reason_head(&format!("{hint}\n"), &m));
            }
            Err(OshError::Refused(m)) if crate::github_token::token_missing_refusal(&m) => {
                let who = crate::gh::github_slug(repo_url)
                    .map(|(o, r)| format!(" for {o}/{r}"))
                    .unwrap_or_default();
                return End::Tagged(
                    reason_head(&format!("no GitHub token{who}\n"), &m),
                    crate::github_token::GITHUB_TOKEN_KIND,
                );
            }
            Err(OshError::Refused(m)) => return End::Blocked(reason_head("", &m)),
            Err(e @ OshError::Bad(_)) => {
                return End::Blocked(reason_head("cannot create sandbox: ", &e.to_string()));
            }
        }
        let seed = if plan.interactive {
            self.reset_session(&t.id, &sandbox, &plan).await
        } else {
            Seed::default()
        };
        let end = self
            .run_from(&t.id, &sandbox, Some(context), &mut plan, None, None, seed)
            .await;
        let end = setup_hinted(end, is_setup(t), &plan, repo_url);
        self.collect_for(&t.id, &sandbox, &plan, &end).await;
        end
    }

    /// Take sandbox `name`'s apply lock for ticket `id`. While another run's Claude setup
    /// sync holds it (up to `agent_sync_secs`), the ticket's status says so.
    async fn lock_apply<'a>(
        &self,
        id: &str,
        name: &str,
        applying: &'a tokio::sync::Mutex<()>,
    ) -> Option<tokio::sync::MutexGuard<'a, ()>> {
        let g = self.lock_apply_inner(id, name, applying).await?;
        // A move marked the sandbox before this run got the lock: it goes back to `queued`
        // without touching the sandbox.
        if self.moving(name) {
            return None;
        }
        Some(g)
    }

    async fn lock_apply_inner<'a>(
        &self,
        id: &str,
        name: &str,
        applying: &'a tokio::sync::Mutex<()>,
    ) -> Option<tokio::sync::MutexGuard<'a, ()>> {
        if let Ok(g) = applying.try_lock() {
            return Some(g);
        }
        let take = applying.lock();
        tokio::pin!(take);
        let mut tick = tokio::time::interval(APPLY_WAIT_POLL);
        let mut shown = false;
        let g = loop {
            tokio::select! {
                biased;
                g = &mut take => break g,
                _ = tick.tick() => {
                    // A move holds the lock until the sandbox is back: go back to `queued`.
                    if self.moving(name) {
                        if shown {
                            self.inner.status.clear_pre_wait(id);
                        }
                        return None;
                    }
                    let syncing = lock(&self.inner.syncing).contains(name);
                    if syncing && !shown {
                        let why = format!("waiting for Claude setup in {name}");
                        self.inner.status.set_pre_wait(id, &why);
                    } else if !syncing && shown {
                        self.inner.status.clear_pre_wait(id);
                    }
                    shown = syncing;
                }
            }
        };
        if shown {
            self.inner.status.clear_pre_wait(id);
        }
        Some(g)
    }

    /// Install the owner's Claude setup into the sandbox just created, and tell the ticket
    /// what did not apply. Never fails the run: a ticket without the setup still works.
    async fn sync_agent_setup(&self, id: &str, sandbox: &str) {
        let Some(setup) = &self.inner.agent_setup else {
            return;
        };
        self.inner
            .status
            .set_pre_wait(id, &format!("setting up Claude in {sandbox}"));
        lock(&self.inner.syncing).insert(sandbox.to_string());
        let report = setup.sync(sandbox).await;
        lock(&self.inner.syncing).remove(sandbox);
        self.inner.status.clear_pre_wait(id);
        if let Some(text) = crate::agent_setup::notice(&report) {
            self.comment(id, &text).await;
        }
    }

    /// Give up this run's handle on `name`'s apply lock (already unlocked), and drop the
    /// lock from the map once no other run holds or waits on it: every handle is taken
    /// under the map's mutex, so the count read under it is exact.
    fn drop_apply_lock(&self, name: &str, handle: Arc<tokio::sync::Mutex<()>>) {
        let mut map = lock(&self.inner.applying);
        drop(handle);
        if map.get(name).is_some_and(|m| Arc::strong_count(m) == 1) {
            map.remove(name);
        }
    }

    /// While sandbox `name` is marked as being created (its `sandbox_apply` timed out),
    /// wait without a slot, listing the sandboxes every `create_wait.poll`, until osh
    /// lists it `Ready`; then clear the mark and take a slot again. Past
    /// `create_wait.limit` from the mark the waiting run ends blocked and the mark goes; a
    /// run that finds a mark already past the limit clears it and applies. The owner
    /// moving the ticket out of `working` ends the run as cancelled.
    async fn wait_created(&self, id: &str, name: &str) -> Result<(), End> {
        let since = {
            let mut marks = lock(&self.inner.creating);
            let Some(since) = marks.get(name).copied() else {
                return Ok(());
            };
            // Past the limit with nobody waiting on it (a ticket queued again, as
            // `CREATE_TIMED_OUT` says): osh's create is over, so this run applies.
            if since.elapsed() >= self.inner.create_wait.limit {
                marks.remove(name);
                return Ok(());
            }
            since
        };
        lock(&self.inner.admitted).remove(id);
        lock(&self.inner.waiting).insert(id.to_string());
        let why = format!("waiting for sandbox {name} to finish being created");
        self.inner.status.set_pre_wait(id, &why);
        let r = self.wait_created_inner(id, name, since).await;
        self.inner.status.clear_pre_wait(id);
        lock(&self.inner.waiting).remove(id);
        r?;
        self.wait_slot(id, name).await
    }

    async fn wait_created_inner(&self, id: &str, name: &str, since: Instant) -> Result<(), End> {
        let CreateWait { poll, limit } = self.inner.create_wait;
        // Clears the mark only if it is still the one this run waited on.
        let clear = || {
            let mut marks = lock(&self.inner.creating);
            if marks.get(name) == Some(&since) {
                marks.remove(name);
            }
        };
        loop {
            if self.left_working(id).await {
                return Err(End::Cancelled);
            }
            // The mark stays: osh may still be creating it, and the next run waits on it.
            if self.moving(name) {
                return Err(End::MoveRequeue);
            }
            // Read before the clock: a mark that another run clears at its limit is then
            // always seen past the limit here too.
            let marked = lock(&self.inner.creating).get(name) == Some(&since);
            let over = since.elapsed() >= limit;
            // Before the limit, a mark gone means another run of the name saw the sandbox
            // ready. Past it, the mark may have gone with that run's limit, so only the
            // list tells.
            if !over && !marked {
                return Ok(());
            }
            // An osh error is no answer: look again at the next poll.
            let ready = matches!(
                self.inner.osh.sandboxes().await,
                Ok(list) if list.iter().any(|s| s.name == name && s.ready())
            );
            if ready || over {
                clear();
                return if ready {
                    Ok(())
                } else {
                    Err(End::Blocked(still_creating(name)))
                };
            }
            let left = limit.saturating_sub(since.elapsed());
            tokio::time::sleep(poll.min(left)).await;
        }
    }

    /// Run `plan`'s steps from its index to the end of the list (which grows on a
    /// roadblock), then end with the last result check's pull request.
    ///
    /// The record is saved before each step, once its slot is held: with the plan as it
    /// stands (the index advanced, a retry appended, the last pull request) and no job.
    /// A step that passed is thus on record until the next one starts; a restart then
    /// follows its ended job again, which is safe.
    ///
    /// A Claude step first waits while `context` (the ticket's project's) is paused by Claude's usage
    /// limit, without a slot, then takes a slot again; a `run` step does not wait.
    ///
    /// `asked`: the answered question of the step at the index, which then resumes its
    /// session; it is kept on the record until that step has been judged.
    ///
    /// `sess`: how far the run has followed its session (none before its first prompt
    /// step); `seed`: the session as its events showed it at the run's start, which that
    /// first prompt step starts from. The event tail it started is cancelled at the end.
    #[allow(clippy::too_many_arguments)]
    async fn run_from(
        &self,
        id: &str,
        sandbox: &str,
        context: Option<Context>,
        plan: &mut SavedPlan,
        asked: Option<Asked>,
        mut sess: Option<SessionRun>,
        seed: Seed,
    ) -> End {
        let end = self
            .run_steps(id, sandbox, context, plan, asked, &mut sess, &seed)
            .await;
        self.write_notes(id).await;
        if let Some(job) = sess.and_then(|s| s.tail_job) {
            self.cancel(&job).await;
        }
        end
    }

    /// [`Self::run_from`] without the tail's end.
    #[allow(clippy::too_many_arguments)]
    async fn run_steps(
        &self,
        id: &str,
        sandbox: &str,
        context: Option<Context>,
        plan: &mut SavedPlan,
        mut asked: Option<Asked>,
        sess: &mut Option<SessionRun>,
        seed: &Seed,
    ) -> End {
        while plan.index < plan.steps.len() {
            // Between steps nothing of this one has started: a move of the sandbox parks
            // the run here (see `migration`).
            if self.moving(sandbox) {
                return self.park_end(id);
            }
            // A prompt step resumed after a restart while its question waits for the
            // owner: it goes on waiting, without a slot, and its record stays as it is.
            let asking =
                plan.interactive && asked.as_ref().is_some_and(|a| a.job == step_id(plan.index));
            if asking {
                if self.left_asking(id).await {
                    return End::Cancelled;
                }
            } else {
                loop {
                    if let Err(end) = self.wait_slot(id, sandbox).await {
                        return end;
                    }
                    match self
                        .wait_pause(id, sandbox, context, plan, asked.as_ref())
                        .await
                    {
                        Err(end) => return end,
                        // It gave up its slot while it waited: take one again, and look
                        // again.
                        Ok(true) => {}
                        Ok(false) => break,
                    }
                }
                // Never start a step once the owner has moved the ticket.
                if self.left_working(id).await {
                    return End::Cancelled;
                }
            }
            let before = self.inner.state.get(id);
            if !asking
                && let Err(end) = self
                    .save(record(
                        id,
                        sandbox,
                        plan,
                        None,
                        asked.as_ref(),
                        sess.as_ref(),
                    ))
                    .await
            {
                return end;
            }
            self.show_step(id, plan, None, None, first_line_of(plan, asked.as_ref()));
            let r = self
                .run_step(id, sandbox, context, plan, &mut asked, sess, seed)
                .await;
            if let Err(StepFail::Paused) = r {
                // Not started: put back the record from before, so a restart follows the
                // job it followed then instead of finding a step with no job.
                if let Some(rec) = before
                    && let Err(end) = self.save(rec).await
                {
                    return end;
                }
                continue;
            }
            if let Err(end) = self.settle(id, plan, r, &mut asked).await {
                return end;
            }
            // The judgement on record before its notes: a restart judges no step twice.
            if let Err(end) = self
                .save(record(
                    id,
                    sandbox,
                    plan,
                    None,
                    asked.as_ref(),
                    sess.as_ref(),
                ))
                .await
            {
                return end;
            }
            self.write_notes(id).await;
        }
        match plan.pr_url.clone() {
            Some(url) => End::Review(url),
            // Only a hand-edited record gets here.
            None => End::Blocked("no pull request URL".into()),
        }
    }

    /// Report the step at `plan.index` on the runner status; `waiting_until`: it waits for
    /// Claude's usage limit until then; `question`: it waits for the owner's answer to it.
    /// Whether the owner steers carries over from the step before (it is the session's).
    fn show_step(
        &self,
        id: &str,
        plan: &SavedPlan,
        waiting_until: Option<OffsetDateTime>,
        question: Option<String>,
        first_line: FirstLine,
    ) {
        self.show_step_waiting(id, plan, waiting_until, question, first_line, None);
    }

    /// [`Self::show_step`] with the wait reason `why` when it names none itself: one
    /// update, so no client reads the step without its reason in between.
    fn show_step_waiting(
        &self,
        id: &str,
        plan: &SavedPlan,
        waiting_until: Option<OffsetDateTime>,
        question: Option<String>,
        first_line: FirstLine,
        why: Option<WaitReason>,
    ) {
        if let Some(s) = plan.steps.get(plan.index) {
            let waiting = if question.is_some() {
                Some(WaitReason::Question)
            } else {
                waiting_until.map(|_| WaitReason::UsageLimit).or(why)
            };
            let before = self.inner.status.step_of(id);
            let steering = before.as_ref().is_some_and(|p| p.steering);
            // The times of this run so far; the try that was running ends when another begins.
            let now = OffsetDateTime::now_utc();
            let mut times = before
                .filter(|p| p.run_start == plan.started)
                .map(|p| p.times)
                .unwrap_or_default();
            let (index, attempt) = (plan.index + 1, plan.attempt);
            if !times
                .iter()
                .any(|t| t.index == index && t.attempt == attempt)
            {
                for t in times.iter_mut().filter(|t| t.ended_at.is_none()) {
                    t.ended_at = Some(now);
                }
                times.push(StepTime {
                    index,
                    attempt,
                    started_at: now,
                    ended_at: None,
                });
            }
            self.inner.status.set_step(
                id,
                StepProgress {
                    steering,
                    held: self.inner.state.ticket(id).ask_before,
                    ready: None,
                    step: s.name.clone(),
                    index: plan.index + 1,
                    total: plan.steps.len(),
                    attempt: plan.attempt,
                    spent_usd: plan.spent_usd,
                    waiting_until,
                    question,
                    job: None,
                    claude: s.claude,
                    waiting,
                    first_line,
                    run_start: plan.started.clone(),
                    times,
                },
            );
        }
    }

    /// Run the step at `plan.index`. The pull request step's pass keeps its pull request
    /// URL (in a plan saved before that step, the result check's). With an answer in
    /// `asked`, a Claude step resumes its session with it.
    #[allow(clippy::too_many_arguments)]
    async fn run_step(
        &self,
        id: &str,
        sandbox: &str,
        context: Option<Context>,
        plan: &mut SavedPlan,
        asked: &mut Option<Asked>,
        sess: &mut Option<SessionRun>,
        seed: &Seed,
    ) -> Result<(), StepFail> {
        let step = plan.steps[plan.index].clone();
        match &step.action {
            // The agent's report, held since its step passed. A plan saved before the
            // pull request step (no `last` steps) still takes the pull request from it.
            Action::CheckResult => {
                let legacy = plan.last.is_empty();
                // What it found: `Ok` the line saying so, `Err` the roadblock's reason.
                let found = match &plan.report {
                    Some(Report::Done {
                        result: Verdict::Pass,
                        pr_url,
                        ..
                    }) => match (legacy, pr_url) {
                        (false, _) => Ok("the agent reported a pass".to_string()),
                        (true, Some(url)) => {
                            plan.pr_url = Some(url.clone());
                            Ok(format!("the agent's pull request: {url}"))
                        }
                        (true, None) => Err("the agent gave no pull request"),
                    },
                    _ if legacy => Err("the agent gave no pull request"),
                    _ => Err("the agent did not report a pass"),
                };
                // Saved like any step, so a run's steps list it: it runs no job, so its
                // record is one line saying what it found.
                let line = match &found {
                    Ok(l) => l.clone(),
                    Err(why) => why.to_string(),
                };
                self.save_note_step(id, plan, &step, found.is_ok(), &line);
                found
                    .map(|_| ())
                    .map_err(|why| StepFail::Roadblock(why.into()))
            }
            Action::Prompt { .. } => {
                // The question this step asked before a restart, still pending.
                let pending = asked.take().filter(|a| a.job == step_id(plan.index));
                // A hit by another ticket since `wait_pause` looked (or a token found
                // bad): do not give it.
                if pending.is_none()
                    && let Some(c) = context
                    && (self.pause_until(c).is_some() || self.token_bad(c))
                {
                    return Err(StepFail::Paused);
                }
                let s = match sess {
                    Some(s) => s,
                    None => {
                        let s = sess.insert(self.open_session(id, sandbox, plan, seed).await?);
                        // On record from here on: a restart follows this tail.
                        self.save(record(id, sandbox, plan, None, None, Some(s)))
                            .await
                            .map_err(StepFail::Fatal)?;
                        s
                    }
                };
                let mut pending = pending;
                let mut restarts = 0;
                loop {
                    match self
                        .run_prompt(id, sandbox, context, plan, s, pending)
                        .await
                    {
                        Err(StepFail::Gone(p)) => {
                            restarts += 1;
                            if restarts > MAX_SESSION_RESTARTS {
                                return Err(StepFail::Fatal(End::Blocked(format!(
                                    "stage {}: the agent's session keeps stopping ({MAX_SESSION_RESTARTS} restarts)",
                                    step.name
                                ))));
                            }
                            pending = p.map(|a| *a);
                            tokio::time::sleep(self.session_poll()).await;
                        }
                        r => return r,
                    }
                }
            }
            Action::Exec { argv, .. } => {
                let started = Instant::now();
                let job = self
                    .start_stage(
                        id,
                        sandbox,
                        plan,
                        argv,
                        step.max_secs,
                        asked.as_ref(),
                        sess.as_ref(),
                    )
                    .await?;
                self.end_exec(id, plan, &job, Some(started)).await?;
                // The clone is there: find what the project needs and make it work.
                if step.phase == Phase::Prepare {
                    self.toolchains_step(id, sandbox, plan, argv.get(4)).await?;
                }
                Ok(())
            }
        }
    }

    /// `prepare`'s toolchain check, after the clone (see "When toolchains are detected"
    /// and "What happens when a sandbox opens" of the design). Lists the marker files of
    /// the ticket's worktree and adds the toolchains the project lacks (a comment says so);
    /// then, for each toolchain of the sandbox, verifies it, installs a `$HOME` one that
    /// fails, and blocks the ticket (`toolchain_image`, no try spent) when an image
    /// toolchain the owner chose, or found in the top folder, does not work. A failed
    /// listing or install is a comment, never a stop. Without a readable project file the
    /// step does nothing.
    async fn toolchains_step(
        &self,
        id: &str,
        sandbox: &str,
        plan: &SavedPlan,
        project: Option<&String>,
    ) -> Result<(), StepFail> {
        use crate::toolchains as tcs;
        let (Some(project), Some(dir)) = (project, self.inner.projects_dir.as_deref()) else {
            return Ok(());
        };
        let Ok((name, _)) = self.project_file(project) else {
            return Ok(());
        };
        let osh = &self.inner.osh;
        let paths = match osh
            .exec_wait(sandbox, &tcs::list_argv(&plan.project_dir))
            .await
        {
            Ok(r) if r.exit_code == 0 => tcs::parse_list(&r.stdout),
            Ok(r) => {
                eprintln!(
                    "millhouse: runner: {id}: cannot list the marker files (exit {}): {}",
                    r.exit_code,
                    reason("", r.stderr.trim())
                );
                vec![]
            }
            Err(e) => {
                eprintln!("millhouse: runner: {id}: cannot list the marker files: {e}");
                vec![]
            }
        };
        let found = tcs::detect(&paths);
        if !found.is_empty() {
            let (d, n, f) = (dir.to_path_buf(), name.clone(), found.clone());
            let res =
                tokio::task::spawn_blocking(move || crate::projects::add_detected(&d, &n, &f))
                    .await
                    .unwrap_or_else(|e| Err(format!("internal error: {e}")));
            match res {
                Ok(added) => {
                    for a in added {
                        self.comment(id, &found_note(&name, &a)).await;
                    }
                }
                Err(e) => eprintln!("millhouse: runner: {id}: cannot add toolchains: {e}"),
            }
        }
        // The project as it is now: its own list says which matches are strong.
        let Ok((_, file)) = self.project_file(project) else {
            return Ok(());
        };
        let mut blockers: Vec<&'static tcs::Entry> = vec![];
        for tid in self.sandbox_needs(sandbox).ids {
            let Some(e) = tcs::entry(tid) else { continue };
            let pin = self.pin_of(id, sandbox, plan, e, &paths).await;
            let verify = tcs::verify_argv(e, pin.as_deref());
            let ok = match osh.exec_wait(sandbox, &verify).await {
                Ok(r) => r.exit_code == 0,
                Err(err) => {
                    // Not known: leave the state as it was and go on.
                    eprintln!("millhouse: runner: {id}: cannot check {tid}: {err}");
                    continue;
                }
            };
            tcs::ready::set(sandbox, tid, ok);
            if ok {
                continue;
            }
            // A `$HOME` toolchain with an image part (rust needs `c`'s linker) installs
            // only when the part works; else it is an image toolchain here.
            let part_ok = match e.image_part.and_then(tcs::entry) {
                None => true,
                Some(part) => match osh.exec_wait(sandbox, &tcs::verify_argv(part, None)).await {
                    Ok(r) => r.exit_code == 0,
                    Err(err) => {
                        eprintln!("millhouse: runner: {id}: cannot check {}: {err}", part.id);
                        continue;
                    }
                },
            };
            match e.install {
                tcs::Install::Home if part_ok => {
                    self.install_toolchain(id, sandbox, e, pin.as_deref())
                        .await?;
                }
                tcs::Install::Home | tcs::Install::Image => {
                    // A match found only in a subfolder (or by another project of a
                    // shared sandbox) is a suggestion: it never blocks.
                    if file
                        .toolchains
                        .iter()
                        .any(|t| t.id == tid && tcs::is_strong(t))
                    {
                        blockers.push(e);
                    }
                }
            }
        }
        if blockers.is_empty() {
            return Ok(());
        }
        let ids: Vec<&str> = blockers.iter().map(|e| e.id).collect();
        let whys: Vec<&str> = blockers.iter().map(|e| e.why).collect();
        Err(StepFail::Fatal(End::Tagged(
            format!(
                "{name} needs a new image for {}: {}",
                ids.join(", "),
                whys.join("; ")
            ),
            tcs::IMAGE_KIND,
        )))
    }

    /// The version `e`'s pin file names in the worktree's top folder, when `e` is installed
    /// in `$HOME` and the file is there. A version that fails the strict pattern is
    /// ignored with a comment.
    async fn pin_of(
        &self,
        id: &str,
        sandbox: &str,
        plan: &SavedPlan,
        e: &crate::toolchains::Entry,
        paths: &[String],
    ) -> Option<String> {
        use crate::toolchains as tcs;
        if e.install != tcs::Install::Home {
            return None;
        }
        let file = e.pin_file.iter().find(|f| paths.iter().any(|p| p == *f))?;
        let r = self
            .inner
            .osh
            .exec_wait(sandbox, &tcs::pin_argv(&plan.project_dir, file))
            .await
            .ok()
            .filter(|r| r.exit_code == 0)?;
        if tcs::pin_refused(e.id, file, &r.stdout) {
            self.comment(
                id,
                &format!(
                    "runner: ignoring the version in {file}: it is not a plain version number; {} is installed at its latest release",
                    e.label
                ),
            )
            .await;
        }
        tcs::parse_pin(e.id, file, &r.stdout)
    }

    /// Installs `$HOME` toolchain `e` (its script runs as the sandbox's own user, the
    /// version is an argument) and verifies it again. A failure is a comment; only the
    /// owner moving the ticket stops the run.
    async fn install_toolchain(
        &self,
        id: &str,
        sandbox: &str,
        e: &crate::toolchains::Entry,
        pin: Option<&str>,
    ) -> Result<(), StepFail> {
        use crate::toolchains as tcs;
        let Some(argv) = tcs::install_argv(e.id, pin) else {
            return Ok(());
        };
        let hint = match e.group {
            Some(g) => format!(
                "the osh group {g} may be closed in this sandbox (osh dashboard, Ctrl-]), or the release has moved"
            ),
            None => "the release may have moved".to_string(),
        };
        let fail = |what: String, tail: String| {
            let tail = tail.trim();
            reason_with_hint(
                &format!("runner: installing {} failed ({what}): {tail}", e.id),
                &hint,
            )
        };
        let job = match self
            .inner
            .osh
            .exec_start(sandbox, &argv, Some(TOOLCHAIN_INSTALL_SECS))
            .await
        {
            Ok(j) => j,
            Err(err) => {
                self.comment(id, &fail("could not start".into(), err.to_string()))
                    .await;
                return Ok(());
            }
        };
        let info = match self.wait_job(id, &job).await {
            Followed::Moved => {
                self.cancel(&job).await;
                return Err(StepFail::Fatal(End::Cancelled));
            }
            Followed::Failed(err, _) => {
                self.comment(id, &fail("cannot follow it".into(), err.to_string()))
                    .await;
                return Ok(());
            }
            Followed::Ended(info, _) => info,
        };
        if !(info.state == JobState::Exited && info.exit_code == Some(0)) {
            let what = match (info.state, info.exit_code) {
                (JobState::Exited, Some(c)) => format!("exit code {c}"),
                (JobState::Cancelled, _) => "cancelled".into(),
                _ => "lost".into(),
            };
            let tail = match self.inner.osh.job_tail(&job, TAIL_BYTES).await {
                Ok(t) => t,
                Err(err) => format!("(no output: {err})"),
            };
            self.comment(id, &fail(what, tail)).await;
            return Ok(());
        }
        let again = self
            .inner
            .osh
            .exec_wait(sandbox, &tcs::verify_argv(e, pin))
            .await;
        match again {
            Ok(r) if r.exit_code == 0 => tcs::ready::set(sandbox, e.id, true),
            _ => {
                self.comment(
                    id,
                    &format!(
                        "runner: {} does not run after its install ({}): the agent may have to set it up itself",
                        e.id,
                        e.verify.join(" && ")
                    ),
                )
                .await;
            }
        }
        Ok(())
    }

    /// At an interactive run's start, before `prepare` (which removes a new run's event
    /// file): the control files go (a step waiting from an earlier run must not be handed
    /// over), and messages held before the run are steering again, so they do not wait
    /// for the steps. A failure is only logged: the run's own controls follow. Then the
    /// session as its events show it, every step-bound part cleared, which tells whether
    /// a live session is idle or steered.
    async fn reset_session(&self, id: &str, sandbox: &str, plan: &SavedPlan) -> Seed {
        let f = plan.files();
        let ctl = &self.inner.ctl;
        let mut r = self
            .osh_retried(|| ctl.control(sandbox, &f, Control::Reset))
            .await;
        if r.is_ok() && held_besides(&self.inner.state.ticket(id), plan) {
            r = self
                .osh_retried(|| ctl.control(sandbox, &f, Control::SetSteering))
                .await;
        }
        if let Err(e) = r {
            eprintln!("millhouse: runner: {id}: cannot reset the session's controls: {e}");
        }
        let (mut view, end) = self.session_seen(id, sandbox, &f).await;
        // A message typed with no run (`type_now`): busy until its prompt is read. One the
        // fold has seen the prompt of needs no more waiting.
        let live = lock(&self.inner.live).get(id).cloned();
        if let Some(live) = live {
            let mut l = live.lock().await;
            if let Some(mark) = l.quiet_mark.take() {
                let seen = self
                    .fold_events(sandbox, &f, SessionView::default(), mark)
                    .await
                    .is_ok_and(|(v, _)| v.steering || v.idle);
                if seen {
                    l.typed = false;
                }
            }
        }
        // The reset took the `steering` marker away: the session no longer steers, whatever
        // its old events said (a held message sets it again when typed).
        (view.steering, view.steering_since) = (false, None);
        // Everything the session writes from here on is applied: a new run's `prepare`
        // removes the file, so its events start at 0 (no old report can match: the reset
        // removed the current step); a follow-up's go on where the fold stopped.
        let from = if removes_events(plan) { Some(0) } else { end };
        Seed { view, from }
    }

    /// The session as its whole event file shows it, every step-bound part cleared, and
    /// the offset after the last line read (`None`, and a fresh view, when the file cannot
    /// be read).
    async fn session_seen(
        &self,
        id: &str,
        sandbox: &str,
        f: &TicketFiles,
    ) -> (SessionView, Option<u64>) {
        match self
            .fold_events(sandbox, f, SessionView::default(), 0)
            .await
        {
            Ok((v, end)) => (
                SessionView {
                    given: None,
                    report: None,
                    asked: None,
                    answer: None,
                    nudged_stop: false,
                    api_error: None,
                    restarted: false,
                    ..v
                },
                Some(end),
            ),
            Err(e) => {
                eprintln!("millhouse: runner: {id}: cannot read the session's events: {e}");
                (SessionView::default(), None)
            }
        }
    }

    /// The event lines of the ticket's event file from offset `at` applied to `view`, and
    /// the offset after the last line read.
    async fn fold_events(
        &self,
        sandbox: &str,
        f: &TicketFiles,
        view: SessionView,
        at: u64,
    ) -> Result<(SessionView, u64), OshError> {
        self.fold_last(sandbox, f, view, at)
            .await
            .map(|(v, end, _)| (v, end))
    }

    /// As `fold_events`, with the last event read.
    async fn fold_last(
        &self,
        sandbox: &str,
        f: &TicketFiles,
        mut view: SessionView,
        mut at: u64,
    ) -> Result<(SessionView, u64, Option<SessionEvent>), OshError> {
        let path = events_path(f);
        let ctl = &self.inner.ctl;
        let mut last = None;
        loop {
            let (lines, next, size) = self
                .osh_retried(|| ctl.slice(sandbox, &path, at, EVENT_SLICE_BYTES))
                .await?;
            for l in &lines {
                if let Ok(e) = parse_line(l) {
                    view.apply(&e);
                    last = Some(e.event);
                }
            }
            if next <= at || next >= size {
                return Ok((view, next.max(at), last));
            }
            at = next;
        }
    }

    /// A run's first prompt step: the events are followed from where `seed` says (else from
    /// the event file's size now: step IDs repeat across runs, so older reports must not
    /// count), and the view starts as the run's start found it.
    async fn open_session(
        &self,
        id: &str,
        sandbox: &str,
        plan: &SavedPlan,
        seed: &Seed,
    ) -> Result<SessionRun, StepFail> {
        let name = plan.steps[plan.index].name.as_str();
        let fail = |e: OshError| {
            StepFail::Fatal(End::Blocked(reason_head(
                &format!("stage {name}: cannot follow the agent's session: "),
                &e.to_string(),
            )))
        };
        let f = plan.files();
        let path = events_path(&f);
        let ctl = &self.inner.ctl;
        let from = match seed.from {
            Some(from) => from,
            None => {
                self.osh_retried(|| ctl.slice(sandbox, &path, 0, 1))
                    .await
                    .map_err(fail)?
                    .2
            }
        };
        let job = self
            .osh_retried(|| ctl.start_tail(sandbox, &f, from))
            .await
            .map_err(fail)?;
        let uuid = self
            .inner
            .state
            .ticket(id)
            .session
            .map(|k| k.id)
            .unwrap_or_default();
        Ok(SessionRun {
            uuid,
            events_offset: from,
            tail_job: Some(job),
            view: seed.view.clone(),
            step_start: 0,
            step_secs: 0,
            tally: Default::default(),
            tally_offsets: Default::default(),
            counted_step: None,
            tail_from: from,
            mac_scan: Default::default(),
        })
    }

    /// Give the prompt step at `plan.index` to the ticket's session and follow its events
    /// until its report. The step is written as the waiting one (`next.json`); a session
    /// that is not there is started (with the step as its first prompt, unless the owner
    /// steers or asked to be asked before each step), and an idle, unsteered one gets
    /// `NEXT_COMMAND_PLUGIN` typed; a busy one is handed it by its Stop hook. Moving the ticket
    /// away cancels the step and leaves the session alone.
    ///
    /// After a restart the step may be under way already: it is given again only when the
    /// events (the saved view and the lines after its offset) show it neither given nor
    /// reported nor asking, or when its session is gone mid-step (then resumed with it) or
    /// was started again since it was given (a client attaching: `SessionView::restarted`).
    /// `pending`: the step's question saved before the restart, which the loop still
    /// waits on; its session, if gone, is resumed with no prompt. A live session whose
    /// reporter is not this millhouse's is resumed before it is given the step
    /// ([`Self::renew_session`]).
    async fn run_prompt(
        &self,
        id: &str,
        sandbox: &str,
        context: Option<Context>,
        plan: &mut SavedPlan,
        sess: &mut SessionRun,
        pending: Option<Asked>,
    ) -> Result<(), StepFail> {
        let run_started = Instant::now();
        let step = plan.steps[plan.index].clone();
        let Action::Prompt { kind, budget, .. } = &step.action else {
            return Err(StepFail::Fatal(End::Blocked(format!(
                "stage {} is not a prompt step",
                step.name
            ))));
        };
        let kind = *kind;
        let watch = Watch {
            context,
            max_usd: budget.max_usd,
            run_started,
        };
        let name = step.name.as_str();
        let sid = step_id(plan.index);
        // After a usage-limit pause the same step is given again, with the short prompt.
        let again = sess.view.api_error.is_some() && sess.view.given.as_deref() == Some(&sid);
        let prompt = if again {
            sess.view.given = None;
            sess.view.api_error = None;
            continue_prompt(&sid)
        } else {
            prompt_of(plan, plan.index).unwrap_or_default()
        };
        let f = plan.files();
        let ctl = &self.inner.ctl;
        let cut = |what: &str, e: OshError| {
            StepFail::Fatal(End::Blocked(reason_head(
                &format!("stage {name}: {what}: "),
                &e.to_string(),
            )))
        };
        let t_id = tid(id).map_err(|e| StepFail::Fatal(End::Blocked(e)))?;
        // The follow-up's message is given now: it comes off the queue.
        if kind == PromptKind::FollowUp
            && let Some(q) = plan.resumed.as_ref().and_then(|k| k.message.clone())
        {
            let taken = self
                .keep(id, move |t| {
                    if let Some(at) = t.queue.iter().position(|e| *e == q) {
                        t.queue.remove(at);
                    }
                })
                .await;
            if let Err(e) = taken {
                eprintln!(
                    "millhouse: runner: {id}: cannot take the follow-up's message off the queue: {e}"
                );
            }
        }
        // The view with the lines after its offset, which only a restart leaves unread: a
        // step taken, reported or asking meanwhile is not given again.
        let seen = match self
            .fold_events(sandbox, &f, sess.view.clone(), sess.events_offset)
            .await
        {
            Ok((v, _)) => v,
            Err(e) => {
                eprintln!("millhouse: runner: {id}: cannot read the session's events: {e}");
                sess.view.clone()
            }
        };
        let alive = self
            .osh_retried(|| ctl.alive(sandbox, &t_id))
            .await
            .map_err(|e| cut("cannot find the agent's session", e))?;
        let asking = pending.is_some() || seen.asked.as_ref().is_some_and(|(s, _)| *s == sid);
        // Given before, but its session started again since (a client attaching after a
        // sandbox restart): the step is lost to it, and given again.
        let give = seen.reported(&sid).is_none()
            && !asking
            && (seen.given.as_deref() != Some(sid.as_str()) || !alive || seen.restarted);
        // A live session whose reporter is not this millhouse's (alive across an upgrade:
        // `mh.py mcp` keeps the code it loaded) is resumed before it takes the step. The
        // step is not written as waiting until then, so neither its Stop hook nor the
        // owner's `/next` hands it to the old reporter (see `renew_session`).
        let renew = (give && alive && !self.reporter_current(id, sandbox, &f).await)
            .then(|| prompt.clone());
        // Messages held for the session (not a follow-up's own one, which is its prompt):
        // the step is given behind them, and they are typed first. A step given before a
        // restart gets the session held for them all the same. The pull request step takes
        // none: work asked for now has passed no check, so they wait for a follow-up run.
        let takes_held = !matches!(kind, PromptKind::FollowUp | PromptKind::PullRequest);
        let mut messages = false;
        if !give && takes_held {
            let live = self.live_of(id, sandbox, &f);
            let l = live.lock().await;
            if !self.inner.state.ticket(id).queue.is_empty() {
                self.steer_held(id, &l).await;
            }
        }
        if give {
            // Under the live lock: `set_ask_before` writes the switch, then its marker; a
            // message is held, then the session told so (see `steer`).
            let live = self.live_of(id, sandbox, &f);
            let _l = live.lock().await;
            let kept = self.inner.state.ticket(id);
            let held = kept.ask_before;
            messages = takes_held && !kept.queue.is_empty();
            self.osh_retried(|| ctl.control(sandbox, &f, Control::Hold(held)))
                .await
                .map_err(|e| cut("cannot give the step", e))?;
            // Before the step: a busy session's Stop hook must not hand it over first.
            if messages {
                self.osh_retried(|| ctl.control(sandbox, &f, Control::SetSteering))
                    .await
                    .map_err(|e| cut("cannot give the step", e))?;
            }
            if renew.is_none() {
                self.osh_retried(|| {
                    let next = Control::Next {
                        step: &sid,
                        kind: kind.as_str(),
                        prompt: &prompt,
                    };
                    ctl.control(sandbox, &f, next)
                })
                .await
                .map_err(|e| cut("cannot give the step", e))?;
            }
            // Waiting to be taken from here on, whatever an earlier give showed.
            (sess.view.given, sess.view.restarted) = (None, false);
        }
        let kept = self.inner.state.ticket(id);
        if sess.counted_step != Some(plan.index) {
            // A new step: its clock and tally start from what the session files hold now.
            sess.counted_step = Some(plan.index);
            sess.step_secs = 0;
            sess.tally = Default::default();
            sess.tally_offsets.clear();
            sess.mac_scan.clear();
            sess.step_start = 0;
            if let Some(t) = kept.session.as_ref().and_then(|k| k.transcript.clone()) {
                let mut sizes = Vec::new();
                match self.osh_retried(|| ctl.slice(sandbox, &t, 0, 1)).await {
                    Ok((_, _, size)) => sizes.push((t.clone(), size)),
                    Err(e) => {
                        eprintln!("millhouse: runner: {id}: cannot size the session file: {e}")
                    }
                }
                let dir = subagent_dir(&t);
                match self.osh_retried(|| ctl.files(sandbox, &dir)).await {
                    Ok(files) => {
                        sizes.extend(files.into_iter().map(|(n, s)| (format!("{dir}/{n}"), s)))
                    }
                    Err(e) => {
                        eprintln!("millhouse: runner: {id}: cannot list sub-agent files: {e}")
                    }
                }
                sess.step_start = sizes.first().map_or(0, |(_, s)| *s);
                sess.tally_offsets.extend(sizes);
            }
        }
        let mut started_at = None;
        // When the step went in as the start's first prompt (ruling C23 counts from it).
        let mut offered = None;
        // A reported step needs no session; the next step starts it.
        // Under the session's lock, as a bare start is: one that began since `alive` was read
        // (a client attaching) is found alive here and left alone, its UUID kept.
        let starting = (!alive && (give || asking)).then(|| self.live_of(id, sandbox, &f));
        let mut guard = match &starting {
            Some(l) => Some(l.lock().await),
            None => None,
        };
        let up_now = match guard {
            Some(_) => self
                .osh_retried(|| ctl.alive(sandbox, &t_id))
                .await
                .map_err(|e| cut("cannot look at the agent's session", e))?,
            None => false,
        };
        if let Some(live) = guard.as_mut().filter(|_| !up_now) {
            let (uuid, how) = match &kept.session {
                Some(k) if k.started => (k.id.clone(), Start::Resume),
                // None yet, or one millhouse chose that never began (in this run or an
                // earlier one): never the same UUID twice with `--session-id`.
                _ => (new_uuid(), Start::New),
            };
            if matches!(how, Start::New) {
                let k = KeptSession {
                    id: uuid.clone(),
                    step: step.name.clone(),
                    cost_usd: 0.0,
                    transcript: None,
                    started: false,
                };
                if let Err(e) = self.keep(id, move |t| t.session = Some(k)).await {
                    return Err(StepFail::Fatal(End::Blocked(reason(
                        "cannot keep the session: ",
                        &e.to_string(),
                    ))));
                }
            }
            sess.uuid = uuid.clone();
            if let Err(end) = self
                .save_asking(id, sandbox, plan, sess, pending.as_ref())
                .await
            {
                return Err(StepFail::Fatal(end));
            }
            let first = (give && !sess.view.steering && !kept.ask_before && !messages)
                .then_some(NEXT_COMMAND_PLUGIN);
            let new = matches!(how, Start::New);
            let started = self
                .osh_retried(|| {
                    let how = if new { Start::New } else { Start::Resume };
                    ctl.start(sandbox, &t_id, &f, &uuid, how, &plan.agent_budget, first)
                })
                .await
                .map_err(|e| cut("cannot start the agent's session", e))?;
            if started {
                started_at = Some(Instant::now());
                offered = first.map(|_| Instant::now());
                // Busy with its first prompt; a bare one is idle once its `session_start`
                // is read, never before.
                sess.view.idle = false;
                live.bare_start = first.is_none();
            }
        }
        drop(guard);
        if let Some(a) = &pending {
            // Back on the ticket if a restart came between the record and the ticket.
            if let Wrote::Failed = self.ask(id, name, a).await {
                return Err(StepFail::Fatal(End::Blocked(
                    "cannot save the question on the ticket".into(),
                )));
            }
            self.show_step(id, plan, None, Some(a.text.clone()), FirstLine::Owner);
        }
        self.follow_prompt(
            id, sandbox, plan, sess, &step, &sid, kind, started_at, offered, &watch, pending, renew,
        )
        .await
    }

    /// Whether the ticket's live session runs this millhouse's reporter (the version its
    /// server wrote when it started). Unreadable counts as current: a session is never
    /// restarted on a guess.
    async fn reporter_current(&self, id: &str, sandbox: &str, f: &TicketFiles) -> bool {
        let ctl = &self.inner.ctl;
        match self.osh_retried(|| ctl.reporter_version(sandbox, f)).await {
            Ok(v) => v.as_deref() == Some(REPORTER_VERSION),
            Err(e) => {
                eprintln!(
                    "millhouse: runner: {id}: cannot read the session's reporter version: {e}"
                );
                true
            }
        }
    }

    /// Resume the ticket's session (the same Claude conversation, `claude --resume`) so it
    /// loads this millhouse's reporter, then give it step `sid` (`prompt`) as a start
    /// does. Called at an idle, unsteered stop with nothing typed and not yet taken, the
    /// moment `NEXT_COMMAND_PLUGIN` would be typed: the session is between turns, and
    /// nothing of the owner's is under way in it. `handed`: the owner handed the session
    /// back while the step was withheld (that hand-back found nothing waiting, so it
    /// counts now). `Some(true)`: started with the step as its first prompt;
    /// `Some(false)`: started bare (the owner asked to be asked before each step and has
    /// not handed back, or held messages go first); `None`: not started (no kept session
    /// to resume, or one started meanwhile), the step waiting for it as usual.
    #[allow(clippy::too_many_arguments)]
    async fn renew_session(
        &self,
        id: &str,
        sandbox: &str,
        plan: &SavedPlan,
        sess: &mut SessionRun,
        live: &mut LiveSession,
        sid: &str,
        kind: PromptKind,
        prompt: &str,
        handed: bool,
        note: &str,
    ) -> Result<Option<bool>, StepFail> {
        let name = plan.steps[plan.index].name.as_str();
        let f = plan.files();
        let ctl = &self.inner.ctl;
        let cut = |what: &str, e: OshError| {
            StepFail::Fatal(End::Blocked(reason_head(
                &format!("stage {name}: {what}: "),
                &e.to_string(),
            )))
        };
        let t_id = tid(id).map_err(|e| StepFail::Fatal(End::Blocked(e)))?;
        let kept = self.inner.state.ticket(id);
        let uuid = kept
            .session
            .as_ref()
            .filter(|k| k.started)
            .map(|k| k.id.clone());
        if uuid.is_some() {
            self.osh_retried(|| ctl.kill(sandbox, &t_id))
                .await
                .map_err(|e| cut("cannot restart the agent's session", e))?;
        }
        // Gone now: nothing hands the step to the old reporter.
        self.osh_retried(|| {
            let next = Control::Next {
                step: sid,
                kind: kind.as_str(),
                prompt,
            };
            ctl.control(sandbox, &f, next)
        })
        .await
        .map_err(|e| cut("cannot give the step", e))?;
        let Some(uuid) = uuid else {
            eprintln!(
                "millhouse: runner: {id}: no kept session to resume for the new reporter; the step goes to the live one"
            );
            return Ok(None);
        };
        sess.uuid = uuid.clone();
        self.save_asking(id, sandbox, plan, sess, None)
            .await
            .map_err(StepFail::Fatal)?;
        let messages = !matches!(kind, PromptKind::FollowUp | PromptKind::PullRequest)
            && !kept.queue.is_empty();
        let first = ((!kept.ask_before || handed) && !messages).then_some(NEXT_COMMAND_PLUGIN);
        let started = self
            .osh_retried(|| {
                ctl.start(
                    sandbox,
                    &t_id,
                    &f,
                    &uuid,
                    Start::Resume,
                    &plan.agent_budget,
                    first,
                )
            })
            .await
            .map_err(|e| cut("cannot start the agent's session", e))?;
        self.note_later(
            id,
            format!("runner: {name}: the agent's session was {note}"),
        );
        if !started {
            return Ok(None);
        }
        sess.view.idle = false;
        live.bare_start = first.is_none();
        Ok(Some(first.is_some()))
    }

    /// The follow loop of [`Self::run_prompt`]. While a question of the step is pending
    /// the run gives up its slot (it counts as waiting, which it no longer is once the
    /// loop ends). `offered`: when the step went in as the session start's first prompt;
    /// a step offered and not taken is offered once more after [`RETYPE_AFTER`], then the
    /// ticket blocks (ruling C23).
    #[allow(clippy::too_many_arguments)]
    async fn follow_prompt(
        &self,
        id: &str,
        sandbox: &str,
        plan: &mut SavedPlan,
        sess: &mut SessionRun,
        step: &PlanStep,
        sid: &str,
        kind: PromptKind,
        started_at: Option<Instant>,
        offered: Option<Instant>,
        watch: &Watch,
        mut pending: Option<Asked>,
        renew: Option<String>,
    ) -> Result<(), StepFail> {
        let r = self
            .follow_prompt_inner(
                id,
                sandbox,
                plan,
                sess,
                step,
                sid,
                kind,
                started_at,
                offered,
                watch,
                &mut pending,
                renew,
            )
            .await;
        if pending.is_some() {
            lock(&self.inner.waiting).remove(id);
        }
        if !matches!(
            &r,
            Err(StepFail::Fatal(End::Cancelled | End::Parked) | StepFail::Gone(_))
        ) {
            self.save_step_history(id, sandbox, plan, sess, step, sid, &r)
                .await;
        }
        // No one reads the session until the next prompt step: never idle for `hand_back`
        // meanwhile (it then leaves the step to that step's loop).
        let live = lock(&self.inner.live).get(id).cloned();
        if let Some(live) = live {
            live.lock().await.idle = false;
        }
        r
    }

    /// Start saving prompt step `sid`'s history: Claude's session file from where the
    /// step began (`SessionRun::step_start`, the file's size when the step was given, as
    /// the tally's start), in a task of its own. Nothing is saved without a session file
    /// named by a `session_start` or without a transcript store. `r` is how the step
    /// went.
    #[allow(clippy::too_many_arguments)]
    async fn save_step_history(
        &self,
        id: &str,
        sandbox: &str,
        plan: &SavedPlan,
        sess: &SessionRun,
        step: &PlanStep,
        sid: &str,
        r: &Result<(), StepFail>,
    ) {
        let Some(t) = &self.inner.transcripts else {
            return;
        };
        let Some(path) = self
            .inner
            .state
            .ticket(id)
            .session
            .and_then(|k| k.transcript)
        else {
            return;
        };
        let outcome = match r {
            Ok(()) => "success",
            Err(_) => "error",
        };
        let meta = StepMeta {
            index: plan.index + 1,
            name: step.name.clone(),
            attempt: plan.attempt,
            job: sid.to_string(),
            file: String::new(),
            bytes: 0,
            turns: Some(sess.tally.turns),
            cost_usd: Some(sess.tally.usd),
            outcome: Some(outcome.to_string()),
            marks: Vec::new(),
            format: FORMAT_SESSION.into(),
            secs: self.step_secs(id, plan.index + 1, plan.attempt),
        };
        // The file's end now, before the next step is given: the copy stops there.
        let ctl = &self.inner.ctl;
        let end = match self.osh_retried(|| ctl.slice(sandbox, &path, 0, 1)).await {
            Ok((_, _, size)) => size,
            Err(_) => u64::MAX,
        };
        let from = Some((sandbox.to_string(), path, sess.step_start, end));
        self.spawn_save(t.clone(), id, &plan.started, plan.index, meta, from, false);
    }

    /// Seconds since the step try began, from the runner status.
    fn step_secs(&self, id: &str, index: usize, attempt: u32) -> Option<u64> {
        let p = self.inner.status.step_of(id)?;
        let t = p
            .times
            .iter()
            .find(|t| t.index == index && t.attempt == attempt)?;
        let end = t.ended_at.unwrap_or_else(OffsetDateTime::now_utc);
        u64::try_from((end - t.started_at).whole_seconds()).ok()
    }

    /// [`Self::follow_prompt`] with the step's pending question in `pending`.
    #[allow(clippy::too_many_arguments)]
    async fn follow_prompt_inner(
        &self,
        id: &str,
        sandbox: &str,
        plan: &mut SavedPlan,
        sess: &mut SessionRun,
        step: &PlanStep,
        sid: &str,
        kind: PromptKind,
        mut started_at: Option<Instant>,
        mut offered: Option<Instant>,
        watch: &Watch,
        pending: &mut Option<Asked>,
        mut renew: Option<String>,
    ) -> Result<(), StepFail> {
        let name = step.name.as_str();
        let f = plan.files();
        let ctl = &self.inner.ctl;
        let t_id = tid(id).map_err(|e| StepFail::Fatal(End::Blocked(e)))?;
        let mut retry = Retry::default();
        let mut read_to = sess.events_offset.saturating_sub(sess.tail_from);
        let mut carry = String::new();
        // Typed only on a view caught up with the event file: the session may have
        // changed since the view was last saved (the owner steering during `prepare`).
        // Caught up once the tail has read up to the file's size now (an empty read of
        // a slow tail is not enough).
        let mut caught_up = false;
        let path = events_path(&f);
        let end_now = match self.osh_retried(|| ctl.slice(sandbox, &path, 0, 1)).await {
            Ok((_, _, size)) => size,
            Err(e) => {
                eprintln!("millhouse: runner: {id}: cannot size the event file: {e}");
                0
            }
        };
        // Ruling C23: the step was offered (`offered`, the first offer) and typed once
        // more (`retyped`) to a session that has taken no prompt since.
        let mut retyped = false;
        // The answer saved by `Runner::answer` has been typed (its prompt event follows).
        let mut typed = false;
        let live = self.live_of(id, sandbox, &f);
        // The step's clock: the time of the last poll, and the part of a second not yet
        // added to `step_secs`.
        let mut polled = Instant::now();
        let mut part = Duration::ZERO;
        let mut tallied = polled;
        // The last session line flagged as an API error, and the error already dealt with.
        let mut api_line: Option<Value> = None;
        let mut noted_error: Option<Value> = None;
        // A `session_start` was read since the loop began; the liveness check is due.
        let (mut began, mut probe) = (false, false);
        // Typing the held messages failed (logged once until it works).
        let mut held_failed = false;
        // The owner handed the session back (`HandedBack` read, or `hand_back` left for
        // the next stop) while the step was withheld for a restart: that hand-back found
        // no step waiting, so the resumed session is given the step even when "ask before
        // each step" is on.
        let mut handed = false;
        let mut renew_note = "resumed to load millhouse's new reporter";
        // A login error of the step, when it came: a token check that passes after it
        // resumes the session in a new process (which reads the new value). Once per
        // step unless a check found the token bad between, so a session that keeps failing
        // with a token osh accepts waits for the owner instead of restarting for ever.
        let mut login_since: Option<OffsetDateTime> = None;
        let (mut login_renewed, mut login_bad) = (false, false);
        loop {
            if let (Some(since), Some(c)) = (login_since, watch.context)
                && renew.is_none()
            {
                if self.token_bad(c) {
                    login_bad = true;
                } else if self.token_ok_since(c, since) {
                    login_since = None;
                    if login_renewed && !login_bad {
                        let note = format!(
                            "runner: {name}: Claude login error again with a token that passes its check; the step waits for the owner"
                        );
                        self.comment(id, &note).await;
                    } else {
                        (login_renewed, login_bad) = (true, false);
                        noted_error = None;
                        // The resumed session's `Given` would clear the error too late.
                        sess.view.api_error = None;
                        renew_note = "resumed with the renewed Claude login";
                        renew = Some(renewed_prompt(sid));
                    }
                }
            }
            // A session with an old reporter (or a renewed Claude login) is resumed at its
            // first idle, unsteered stop (where `NEXT_COMMAND_PLUGIN` would be typed), then
            // given the step.
            if caught_up && pending.is_none() && renew.is_some() {
                let mut l = live.lock().await;
                if std::mem::take(&mut l.typed) {
                    sess.view.idle = false;
                }
                if sess.view.can_type()
                    && let Some(prompt) = renew.take()
                {
                    handed |= std::mem::take(&mut l.release);
                    let first = self
                        .renew_session(
                            id, sandbox, plan, sess, &mut l, sid, kind, &prompt, handed, renew_note,
                        )
                        .await?;
                    if let Some(first) = first {
                        started_at = Some(Instant::now());
                        if first {
                            offered = Some(Instant::now());
                        }
                    }
                    l.idle = false;
                }
            }
            // Messages held for the session go in first at an idle stop, as one paste (the
            // answer, with a question pending); nothing else is typed into that stop. A
            // follow-up's own message goes first: the rest wait until it is given. The pull
            // request step types none (they wait for a follow-up run).
            let after_own = kind == PromptKind::FollowUp && sess.view.given.as_deref() != Some(sid);
            // Held messages not typed (a failure): nothing else goes into this stop.
            let mut held_left = false;
            if caught_up && !after_own && kind != PromptKind::PullRequest {
                let mut l = live.lock().await;
                if std::mem::take(&mut l.typed) {
                    sess.view.idle = false;
                }
                if sess.view.idle {
                    match self.type_held(id, sandbox, &f).await {
                        Ok(true) => {
                            (sess.view.idle, l.idle) = (false, false);
                            held_failed = false;
                        }
                        Ok(false) => {}
                        Err(e) => {
                            held_left = true;
                            if !std::mem::replace(&mut held_failed, true) {
                                eprintln!("millhouse: runner: {id}: {e}");
                            }
                        }
                    }
                }
            }
            if let Some(r) = sess.view.reported(sid).cloned() {
                // The report's tally first: a Mac-only hit it shows is dealt with before
                // the report is (no question after a `step_done`: the agent found a way).
                let hit = self.tally_now(id, sandbox, sess, &mut api_line).await;
                let stuck = matches!(r, Report::Stuck { .. });
                let mut just_asked = false;
                if let Some(cmd) = hit {
                    just_asked = self
                        .mac_hit(id, sandbox, plan, sess, sid, cmd, stuck, pending)
                        .await?;
                }
                if pending.as_ref().is_some_and(|a| a.mac_only.is_some()) {
                    if let Report::Stuck { reason, .. } = &r
                        && self
                            .stuck_on_mac(id, sandbox, plan, sess, sid, reason, just_asked, pending)
                            .await?
                    {
                        // Not a roadblock: millhouse's question stays, and the answer goes
                        // to this step.
                        continue;
                    }
                    // `step_done`: the agent found a way; the question is withdrawn. Or a
                    // `step_stuck` whose `reported` marker could not be cleared: kept, the
                    // question would leave the step idle (the Stop hook sees it reported),
                    // so it goes and the report is judged as a roadblock.
                    let f = plan.files();
                    if let Err(e) = self
                        .osh_retried(|| ctl.control(sandbox, &f, Control::Unasked))
                        .await
                    {
                        eprintln!("millhouse: runner: {id}: cannot withdraw the question: {e}");
                    }
                    sess.view.asked = None;
                    if pending.take().is_some() {
                        let note = if stuck { MAC_UNKEPT } else { MAC_WITHDRAWN };
                        self.drop_question(id, sandbox, plan, sess, note).await?;
                    }
                }
                if let Some(a) = pending.take() {
                    let quote: String = a.text.chars().take(QUOTE_CHARS).collect();
                    let note = format!(
                        "runner: {name} reported with a question pending; question dropped: {quote}"
                    );
                    self.drop_question(id, sandbox, plan, sess, &note).await?;
                }
                plan.spent_usd += sess.tally.usd;
                let note = format!(
                    "runner: {name}: {} turns, ~${:.2} (estimate, with sub-agents)",
                    sess.tally.turns, sess.tally.usd
                );
                self.note_later(id, note);
                if let Some(end) = over_budget(name, sess, watch) {
                    return Err(end);
                }
                if let Some(c) = watch.context {
                    self.pause_clean(c, watch.run_started);
                }
                return judge_report(plan, step, kind, r);
            }
            if let Some(error) = sess.view.api_error.clone()
                && sess.view.given.as_deref() == Some(sid)
                && noted_error.as_ref() != Some(&error)
            {
                noted_error = Some(error.clone());
                let hit = self.tally_now(id, sandbox, sess, &mut api_line).await;
                let line = api_line.take();
                if is_usage_limit(Some(&error), line.as_ref()) {
                    return Err(self
                        .limit_hit(
                            id,
                            sandbox,
                            watch.context,
                            plan,
                            None,
                            watch.run_started,
                            None,
                            Some(sess),
                        )
                        .await);
                }
                if let Some(cmd) = hit {
                    self.mac_hit(id, sandbox, plan, sess, sid, cmd, true, pending)
                        .await?;
                }
                let note = if is_login_error(Some(&error), line.as_ref(), None) {
                    // The step stays at its stop (no roadblock): the token is checked in
                    // this sandbox, and a bad one pauses the context's Claude steps; once a
                    // check passes, the session is resumed (above).
                    login_since = Some(OffsetDateTime::now_utc());
                    self.spawn_token_check(watch.context, sandbox);
                    format!(
                        "runner: {name}: Claude login error, the step waits; the agents' Claude token is checked"
                    )
                } else {
                    format!("runner: {name}: Claude API error, the step waits for the owner")
                };
                self.comment(id, &note).await;
            }
            if sess.view.given.as_deref() == Some(sid) && sess.view.nudged_stop {
                return Err(StepFail::Fatal(End::Blocked(format!(
                    "stage {name}: the agent stopped without reporting step {sid}"
                ))));
            }
            {
                let mut l = live.lock().await;
                if std::mem::take(&mut l.typed) {
                    sess.view.idle = false;
                }
                if std::mem::take(&mut l.typed_next) {
                    offered.get_or_insert_with(Instant::now);
                }
                // The owner's hand-back, at the first unblocked stop after it.
                let released = caught_up && sess.view.idle && std::mem::take(&mut l.release);
                if released {
                    sess.view.apply(&Stamped {
                        at: OffsetDateTime::now_utc(),
                        event: SessionEvent::HandedBack,
                    });
                }
                let held = self.inner.state.ticket(id).ask_before;
                let waiting = sess.view.given.as_deref() != Some(sid);
                // `/next` only into an idle, unsteered session, and with "ask before each
                // step" only on the owner's hand-back.
                if caught_up
                    && waiting
                    && !held_left
                    && renew.is_none()
                    && sess.view.can_type()
                    && (!held || released)
                {
                    match ctl.type_text(sandbox, &t_id, &f, NEXT_COMMAND_PLUGIN).await {
                        // Its prompt event follows: busy until the next stop.
                        Ok(()) => {
                            sess.view.idle = false;
                            offered.get_or_insert_with(Instant::now);
                        }
                        Err(e) => {
                            eprintln!(
                                "millhouse: runner: {id}: cannot type {NEXT_COMMAND_PLUGIN}: {e}"
                            )
                        }
                    }
                }
                // A step offered and not taken: only while it is the pipeline's to give
                // (never held, steered, asked or behind held messages), typed once more,
                // then the ticket blocks.
                if !waiting || sess.view.steering || held || held_left || pending.is_some() {
                    (offered, retyped) = (None, false);
                }
                if let Some(at) = offered {
                    if at.elapsed() >= RETYPE_AFTER + UNTAKEN_AFTER_RETYPE {
                        // A bad token can show a login screen and send no event.
                        self.spawn_token_check(watch.context, sandbox);
                        return Err(StepFail::Fatal(End::Blocked(format!(
                            "stage {name}: the session did not take step {sid}"
                        ))));
                    }
                    if at.elapsed() >= RETYPE_AFTER && !std::mem::replace(&mut retyped, true) {
                        match ctl.type_text(sandbox, &t_id, &f, NEXT_COMMAND_PLUGIN).await {
                            Ok(()) => sess.view.idle = false,
                            Err(e) => eprintln!(
                                "millhouse: runner: {id}: cannot type {NEXT_COMMAND_PLUGIN} again: {e}"
                            ),
                        }
                    }
                }
                // An answer saved by `Runner::answer` goes in once the run holds a slot
                // (ruling C15): no free one, it waits, and the loop reads on meanwhile.
                if caught_up
                    && !typed
                    && !held_left
                    && sess.view.idle
                    && pending.is_some()
                    && let Some(text) = self.saved_answer(id, sid).await
                    && self.try_slot(id)
                {
                    match ctl.type_text(sandbox, &t_id, &f, &text).await {
                        // Its prompt event (an answer) sets the ticket working.
                        Ok(()) => {
                            (typed, sess.view.idle) = (true, false);
                            lock(&self.inner.waiting).remove(id);
                        }
                        Err(e) => {
                            lock(&self.inner.admitted).remove(id);
                            eprintln!("millhouse: runner: {id}: cannot type the answer: {e}")
                        }
                    }
                }
                l.idle = caught_up && sess.view.idle;
                let ready = (waiting && (sess.view.steering || held)).then(|| name.to_string());
                self.inner
                    .status
                    .set_steering(id, sess.view.steering, held, ready);
            }
            tokio::time::sleep(retry.wait(self.session_poll())).await;
            let left = if pending.is_some() {
                self.left_asking(id).await
            } else {
                self.left_working(id).await
            };
            if left {
                return Err(StepFail::Fatal(End::Cancelled));
            }
            // A safe point: every write of the last look (the record and the ticket's
            // status, a question asked or an answer taken) is done. A move of the sandbox
            // parks the run here, as a shutdown between two looks would stop it; the
            // resumed run follows the events again from the saved offset.
            if self.moving(sandbox) {
                return Err(StepFail::Fatal(End::Parked));
            }
            let now = Instant::now();
            // The clock runs while the step is the given one and the owner neither steers
            // nor is asked.
            if sess.view.given.as_deref() == Some(sid)
                && !sess.view.steering
                && sess.view.asked.is_none()
                && pending.is_none()
            {
                part += now - polled;
                let whole = part.as_secs();
                part -= Duration::from_secs(whole);
                sess.step_secs += whole;
            }
            polled = now;
            if let Some(max) = step.max_secs
                && sess.step_secs >= max
            {
                return Err(StepFail::Fatal(End::Blocked(format!(
                    "stage {name} ran out of time ({max} s)"
                ))));
            }
            if now - tallied >= TALLY_EVERY {
                tallied = now;
                probe = true;
                let hit = self.tally_now(id, sandbox, sess, &mut api_line).await;
                if let Some(end) = over_budget(name, sess, watch) {
                    return Err(end);
                }
                if let Some(cmd) = hit {
                    self.mac_hit(id, sandbox, plan, sess, sid, cmd, true, pending)
                        .await?;
                }
                // The clock and the offsets reached are kept for a restart.
                if let Err(end) = self
                    .save_asking(id, sandbox, plan, sess, pending.as_ref())
                    .await
                {
                    return Err(StepFail::Fatal(end));
                }
            }
            if let Some(at) = started_at
                && at.elapsed() >= START_GRACE
            {
                started_at = None;
                if matches!(ctl.alive(sandbox, &t_id).await, Ok(false)) {
                    // It began and then went: gone mid-step, not a lost start.
                    if began {
                        return Err(StepFail::Gone(pending.take().map(Box::new)));
                    }
                    // A session that exits at start may have met a bad token.
                    self.spawn_token_check(watch.context, sandbox);
                    return Err(StepFail::SessionLost {
                        why: SESSION_START_LOST,
                        detail: format!(
                            "the session {} was gone {} s after its start",
                            sess.uuid,
                            START_GRACE.as_secs()
                        ),
                    });
                }
            }
            // A session gone mid-step (a sandbox restart) is resumed and the step given
            // again, never left to wait: looked at every `TALLY_EVERY` and when the tail
            // ends.
            if std::mem::take(&mut probe)
                && started_at.is_none()
                && sess.view.reported(sid).is_none()
                && matches!(ctl.alive(sandbox, &t_id).await, Ok(false))
            {
                return Err(StepFail::Gone(pending.take().map(Box::new)));
            }
            // The offset and the tail reached, saved when they move: a restart cancels
            // the tail on record and applies no line twice.
            let before = (sess.events_offset, sess.tail_job.clone());
            let job = match sess.tail_job.clone() {
                Some(j) => j,
                None => {
                    match self.restart_tail(sandbox, &f, sess).await {
                        Ok(()) => {
                            (read_to, carry) = (0, String::new());
                            self.save_asking(id, sandbox, plan, sess, pending.as_ref())
                                .await
                                .map_err(StepFail::Fatal)?;
                        }
                        Err(e) => retry.on_error(e).map_err(|e| {
                            StepFail::Fatal(End::Blocked(reason_head(
                                &format!("stage {name}: cannot follow the agent's session: "),
                                &e.to_string(),
                            )))
                        })?,
                    }
                    continue;
                }
            };
            let read = ctl.read_events(&job, &mut read_to, &mut carry).await;
            let quiet = match read {
                Ok(events) => {
                    retry.ok();
                    caught_up |= sess.tail_from + read_to >= end_now;
                    let quiet = events.is_empty();
                    if renew.is_some() {
                        for e in events.iter().flatten() {
                            match e.event {
                                SessionEvent::HandedBack => handed = true,
                                SessionEvent::Prompt { steering: true, .. } => handed = false,
                                _ => {}
                            }
                        }
                    }
                    // The owner prompting again, or a step given, ends a pending hand-back.
                    let unrelease = events.iter().any(|e| {
                        matches!(
                            e,
                            Ok(Stamped {
                                event: SessionEvent::Prompt { steering: true, .. }
                                    | SessionEvent::Given { .. },
                                ..
                            })
                        )
                    });
                    let prompted = events.iter().any(|e| {
                        matches!(
                            e,
                            Ok(Stamped {
                                event: SessionEvent::Prompt { .. },
                                ..
                            })
                        )
                    });
                    let starts = events.iter().any(|e| {
                        matches!(
                            e,
                            Ok(Stamped {
                                event: SessionEvent::SessionStart { .. },
                                ..
                            })
                        )
                    });
                    began |= starts;
                    let mut bare = starts && std::mem::take(&mut live.lock().await.bare_start);
                    for e in events {
                        match e {
                            Ok(e) => {
                                let start = matches!(e.event, SessionEvent::SessionStart { .. });
                                if let SessionEvent::AskOwner { step, question } = &e.event
                                    && step == sid
                                    && pending.as_ref().is_some_and(|a| a.mac_only.is_some())
                                {
                                    let quote: String =
                                        question.chars().take(QUOTE_CHARS).collect();
                                    let note =
                                        format!("runner: {name}: the agent asks too: {quote}");
                                    self.comment(id, &note).await;
                                }
                                self.apply_event(id, sess, e).await;
                                if start && std::mem::take(&mut bare) {
                                    sess.view.idle = true;
                                }
                                self.question_event(id, sandbox, plan, sess, sid, pending)
                                    .await?;
                                if pending.is_none() {
                                    typed = false;
                                }
                            }
                            Err(why) => {
                                self.comment(id, &format!("runner: bad session event: {why}"))
                                    .await
                            }
                        }
                    }
                    sess.events_offset = sess.tail_from + read_to;
                    let mut l = live.lock().await;
                    if unrelease {
                        l.release = false;
                    }
                    // What was typed has been taken: the view's stops count again.
                    if prompted {
                        (l.typed, l.typed_next) = (false, false);
                        (offered, retyped) = (None, false);
                    }
                    // `hand_back` typed after the view's last stop: busy until its prompt.
                    l.idle = sess.view.idle && !l.typed;
                    // The session started again after the step was given, and nothing
                    // since: it lost the step (a client attached after a sandbox restart).
                    // It is given again.
                    if sess.view.restarted
                        && sess.view.given.as_deref() == Some(sid)
                        && sess.view.reported(sid).is_none()
                        && pending.is_none()
                    {
                        drop(l);
                        self.save_asking(id, sandbox, plan, sess, None)
                            .await
                            .map_err(StepFail::Fatal)?;
                        return Err(StepFail::Gone(None));
                    }
                    quiet
                }
                Err(e) => {
                    if let Err(e) = retry.on_error(e) {
                        return Err(StepFail::Fatal(End::Blocked(reason_head(
                            &format!("stage {name}: cannot follow the agent's session: "),
                            &e.to_string(),
                        ))));
                    }
                    true
                }
            };
            // A tail that ended (or that osh lost) is started again where it stopped.
            if quiet
                && !matches!(self.inner.osh.job_status(&job).await, Ok(i) if i.state == JobState::Running)
            {
                sess.tail_job = None;
                probe = true;
                if let Err(e) = self.restart_tail(sandbox, &f, sess).await {
                    eprintln!("millhouse: runner: {id}: cannot follow the event file: {e}");
                }
                (read_to, carry) = (0, String::new());
            }
            if (sess.events_offset, &sess.tail_job) != (before.0, &before.1)
                && let Err(end) = self
                    .save_asking(id, sandbox, plan, sess, pending.as_ref())
                    .await
            {
                return Err(StepFail::Fatal(end));
            }
        }
    }

    /// Type the messages held for ticket `id`'s idle session as one paste, joined by a
    /// blank line, each with its images' lines; whether there were any. The paste holds
    /// as many as fit in [`PASTE_MAX_BYTES`], in order; the rest wait for the next stop.
    /// Typed messages come off the queue (one held meanwhile stays for the next stop). An
    /// error: they could not be typed, and stay held.
    async fn type_held(&self, id: &str, sandbox: &str, f: &TicketFiles) -> Result<bool, String> {
        let mut held = self.inner.state.ticket(id).queue;
        if held.is_empty() {
            return Ok(false);
        }
        let t_id = tid(id)?;
        let mut parts = Vec::new();
        for (n, q) in held.iter().enumerate() {
            let staged = self
                .stage_images(id, sandbox, &q.images)
                .await
                .map_err(|e| format!("cannot share a held message's images: {e}"))?;
            let line = typed_line(&q.text, &staged);
            if !fits_paste(&parts, &line) {
                held.truncate(n);
                break;
            }
            parts.push(line);
        }
        self.inner
            .ctl
            .type_text(sandbox, &t_id, f, &parts.join("\n\n"))
            .await
            .map_err(|e| format!("cannot type the held messages: {e}"))?;
        let taken = self
            .keep(id, move |t| t.queue.retain(|q| !held.contains(q)))
            .await;
        if let Err(e) = taken {
            eprintln!("millhouse: runner: {id}: cannot take typed messages off the queue: {e}");
        }
        Ok(true)
    }

    /// The new lines of the session's files (the main one and the sub-agents') counted
    /// into the step's tally. A failure is only logged: the next read goes on from the
    /// offsets that were reached. `api_line`: the last line flagged as an API error. The
    /// first Mac-only command (see `mac_only`) the new lines show was not found, if any.
    async fn tally_now(
        &self,
        id: &str,
        sandbox: &str,
        sess: &mut SessionRun,
        api_line: &mut Option<Value>,
    ) -> Option<&'static str> {
        let main = match sess.view.transcript.clone() {
            Some(t) => Some(t),
            None => self
                .inner
                .state
                .ticket(id)
                .session
                .and_then(|k| k.transcript),
        };
        let main = main?;
        let mut hit = None;
        if let Err(e) = self
            .read_tally(sandbox, &main, sess, api_line, &mut hit)
            .await
        {
            eprintln!("millhouse: runner: {id}: cannot read the session's usage: {e}");
        }
        hit
    }

    async fn read_tally(
        &self,
        sandbox: &str,
        main: &str,
        sess: &mut SessionRun,
        api_line: &mut Option<Value>,
        hit: &mut Option<&'static str>,
    ) -> Result<(), OshError> {
        let ctl = &self.inner.ctl;
        // Owner steering is not counted; a window still open ends now.
        let mut windows = sess.view.steer_windows.clone();
        if let Some(since) = sess.view.steering_since {
            windows.push((since, OffsetDateTime::now_utc()));
        }
        let dir = subagent_dir(main);
        let mut paths = vec![main.to_string()];
        let listed = self.osh_retried(|| ctl.files(sandbox, &dir)).await;
        if let Ok(files) = &listed {
            paths.extend(
                files
                    .iter()
                    .filter(|(n, _)| n.ends_with(".jsonl"))
                    .map(|(n, _)| format!("{dir}/{n}")),
            );
        }
        for path in paths {
            let mut at = *sess.tally_offsets.entry(path.clone()).or_insert(0);
            loop {
                let (lines, next, size) = self
                    .osh_retried(|| ctl.slice(sandbox, &path, at, TALLY_SLICE_BYTES))
                    .await?;
                for l in &lines {
                    if l.contains("isApiErrorMessage")
                        && let Ok(v) = serde_json::from_str::<Value>(l)
                        && v.get("isApiErrorMessage").and_then(Value::as_bool) == Some(true)
                    {
                        *api_line = Some(v);
                    }
                    sess.tally.add_line(l, &windows);
                    let scan = sess.mac_scan.entry(path.clone()).or_default();
                    if let Some(name) = scan.line(l, &windows) {
                        hit.get_or_insert(name);
                    }
                }
                let progressed = next > at;
                at = next;
                sess.tally_offsets.insert(path.clone(), at);
                if !progressed || at >= size {
                    break;
                }
            }
        }
        listed.map(|_| ())
    }

    /// After an event of prompt step `sid` was applied: an `ask_owner` with no question
    /// pending puts the question on the record and the ticket (`needs_you`, the run's
    /// slot given up); an answer to a pending one (typed by the owner, or the one the run
    /// typed for `Runner::answer`) sets the ticket `working` with it and holds a slot
    /// again, at once. An answer typed by the owner before the saved one was typed wins: the saved
    /// one goes with the question.
    async fn question_event(
        &self,
        id: &str,
        sandbox: &str,
        plan: &SavedPlan,
        sess: &mut SessionRun,
        sid: &str,
        pending: &mut Option<Asked>,
    ) -> Result<(), StepFail> {
        if pending.is_none()
            && let Some((step, text)) = sess.view.asked.clone()
            && step == sid
        {
            let a = Asked {
                job: step,
                session_id: sess.uuid.clone(),
                text,
                choices: vec![],
                answer: None,
                session_cost_usd: 0.0,
                mac_only: None,
            };
            self.save(record(id, sandbox, plan, None, Some(&a), Some(sess)))
                .await
                .map_err(StepFail::Fatal)?;
            let name = &plan.steps[plan.index].name;
            match self.ask(id, name, &a).await {
                Wrote::Done => {}
                Wrote::Moved(_) => return Err(StepFail::Fatal(End::Cancelled)),
                Wrote::Failed => {
                    return Err(StepFail::Fatal(End::Blocked(
                        "cannot save the question on the ticket".into(),
                    )));
                }
            }
            lock(&self.inner.admitted).remove(id);
            lock(&self.inner.waiting).insert(id.to_string());
            self.show_step(id, plan, None, Some(a.text.clone()), FirstLine::Owner);
            *pending = Some(a);
            return Ok(());
        }
        if pending.is_some()
            && let Some(text) = sess.view.answer.take()
        {
            *pending = None;
            lock(&self.inner.waiting).remove(id);
            {
                let _g = self.inner.answering.lock().await;
                self.save(record(id, sandbox, plan, None, None, Some(sess)))
                    .await
                    .map_err(StepFail::Fatal)?;
                let (id2, text2) = (id.to_string(), text);
                if let Err(e) = self
                    .with_store(move |s| s.answer_if(&id2, &text2, OWNER))
                    .await
                {
                    eprintln!("millhouse: runner: {id}: cannot save the answer on the ticket: {e}");
                }
            }
            // Claude works on the answer already: it holds a slot from now on, past the
            // limit if need be (ruling C15; the next step waits for one, `wait_slot`). No
            // waiting here, which would stop the loop following the session.
            lock(&self.inner.admitted).insert(id.to_string());
            self.show_step(id, plan, None, None, FirstLine::Owner);
        }
        Ok(())
    }

    /// A step that reported with a question still pending: the question goes (from the
    /// record, and from the ticket, which is `working` again), with the history note
    /// `note`.
    async fn drop_question(
        &self,
        id: &str,
        sandbox: &str,
        plan: &SavedPlan,
        sess: &SessionRun,
        note: &str,
    ) -> Result<(), StepFail> {
        lock(&self.inner.waiting).remove(id);
        {
            let _g = self.inner.answering.lock().await;
            self.save(record(id, sandbox, plan, None, None, Some(sess)))
                .await
                .map_err(StepFail::Fatal)?;
            self.guarded(id, Status::NeedsYou, |s, id, expect| {
                s.set_status_if(id, expect, Status::Working, None, ACTOR)
            })
            .await;
        }
        self.comment(id, note).await;
        // As for an answer (`question_event`): Claude is at work, so no wait here.
        lock(&self.inner.admitted).insert(id.to_string());
        Ok(())
    }

    /// Step `sid` ran Mac-only command `cmd` and it was not found (see `mac_only`). Once
    /// per step of the run (recorded in the plan): with no question pending and `ask`,
    /// millhouse asks the owner itself. `Control::Asked` writes the `asked` marker (and
    /// clears `reported`), so the Stop hook lets the turn end and the next prompt is
    /// taken as the answer; then the question goes on the record and the ticket, as an
    /// `ask_owner` does in `question_event`. If the marker cannot be written, nothing is
    /// asked: a comment says so. `true` when millhouse asked now.
    #[allow(clippy::too_many_arguments)]
    async fn mac_hit(
        &self,
        id: &str,
        sandbox: &str,
        plan: &mut SavedPlan,
        sess: &mut SessionRun,
        sid: &str,
        cmd: &'static str,
        ask: bool,
        pending: &mut Option<Asked>,
    ) -> Result<bool, StepFail> {
        let step = &mut plan.steps[plan.index];
        if step.mac_only.is_some() {
            return Ok(false);
        }
        step.mac_only = Some(cmd.to_string());
        let name = step.name.clone();
        let f = plan.files();
        let ctl = &self.inner.ctl;
        let asked = if pending.is_some() || !ask {
            false
        } else {
            match self
                .osh_retried(|| ctl.control(sandbox, &f, Control::Asked(sid)))
                .await
            {
                Ok(()) => true,
                Err(e) => {
                    eprintln!("millhouse: runner: {id}: cannot ask about {cmd}: {e}");
                    let note = format!(
                        "runner: {name}: the agent ran {cmd}, which cannot run in the Linux sandbox; millhouse could not ask you about it"
                    );
                    self.comment(id, &note).await;
                    false
                }
            }
        };
        if !asked {
            return self
                .save_asking(id, sandbox, plan, sess, pending.as_ref())
                .await
                .map(|()| false)
                .map_err(StepFail::Fatal);
        }
        let a = Asked {
            job: sid.to_string(),
            session_id: sess.uuid.clone(),
            text: crate::mac_only::question(cmd, &name),
            choices: vec![],
            answer: None,
            session_cost_usd: 0.0,
            mac_only: Some(cmd.to_string()),
        };
        // The view as the sandbox is now: the step asks.
        sess.view.asked = Some((sid.to_string(), a.text.clone()));
        self.save(record(id, sandbox, plan, None, Some(&a), Some(sess)))
            .await
            .map_err(StepFail::Fatal)?;
        match self.ask(id, &name, &a).await {
            Wrote::Done => {}
            Wrote::Moved(_) => return Err(StepFail::Fatal(End::Cancelled)),
            Wrote::Failed => {
                return Err(StepFail::Fatal(End::Blocked(
                    "cannot save the question on the ticket".into(),
                )));
            }
        }
        lock(&self.inner.admitted).remove(id);
        lock(&self.inner.waiting).insert(id.to_string());
        self.show_step(id, plan, None, Some(a.text.clone()), FirstLine::Owner);
        *pending = Some(a);
        Ok(true)
    }

    /// `step_stuck` while millhouse's Mac-only question is pending: no roadblock and no
    /// attempt used. `Control::Asked` clears `reported` again (else the Stop hook would
    /// let the answer's turn end with no nudge, the step reported); `just_asked`: `mac_hit`
    /// did that already. Then the reason is a comment and the report is put aside so the
    /// step takes the next one: `true`. `false` when `reported` could not be cleared: the
    /// question cannot be kept and the caller judges the report.
    #[allow(clippy::too_many_arguments)]
    async fn stuck_on_mac(
        &self,
        id: &str,
        sandbox: &str,
        plan: &SavedPlan,
        sess: &mut SessionRun,
        sid: &str,
        reason: &str,
        just_asked: bool,
        pending: &Option<Asked>,
    ) -> Result<bool, StepFail> {
        let f = plan.files();
        let ctl = &self.inner.ctl;
        if !just_asked
            && let Err(e) = self
                .osh_retried(|| ctl.control(sandbox, &f, Control::Asked(sid)))
                .await
        {
            eprintln!("millhouse: runner: {id}: cannot clear the step's report: {e}");
            return Ok(false);
        }
        let name = &plan.steps[plan.index].name;
        let quote: String = reason.chars().take(QUOTE_CHARS).collect();
        self.comment(id, &format!("runner: {name}: the agent is stuck: {quote}"))
            .await;
        sess.view.report = None;
        self.save_asking(id, sandbox, plan, sess, pending.as_ref())
            .await
            .map(|()| true)
            .map_err(StepFail::Fatal)
    }

    /// The answer `Runner::answer` saved for the pending question of step `sid`.
    async fn saved_answer(&self, id: &str, sid: &str) -> Option<String> {
        let _g = self.inner.answering.lock().await;
        self.inner
            .state
            .get(id)
            .and_then(|r| r.asked)
            .filter(|a| a.job == sid)
            .and_then(|a| a.answer)
    }

    /// Save a prompt step's record with its pending question, keeping the answer
    /// `Runner::answer` saved for it meanwhile.
    async fn save_asking(
        &self,
        id: &str,
        sandbox: &str,
        plan: &SavedPlan,
        sess: &SessionRun,
        pending: Option<&Asked>,
    ) -> Result<(), End> {
        let _g = self.inner.answering.lock().await;
        let asked = pending.map(|p| Asked {
            answer: self
                .inner
                .state
                .get(id)
                .and_then(|r| r.asked)
                .filter(|a| a.job == p.job)
                .and_then(|a| a.answer),
            ..p.clone()
        });
        self.save(record(id, sandbox, plan, None, asked.as_ref(), Some(sess)))
            .await
    }

    /// A new tail of the event file from `sess.events_offset`, the old one cancelled.
    async fn restart_tail(
        &self,
        sandbox: &str,
        f: &TicketFiles,
        sess: &mut SessionRun,
    ) -> Result<(), OshError> {
        if let Some(old) = sess.tail_job.take() {
            let _ = self.inner.osh.job_cancel(&old).await;
        }
        let job = self
            .inner
            .ctl
            .start_tail(sandbox, f, sess.events_offset)
            .await?;
        sess.tail_job = Some(job);
        sess.tail_from = sess.events_offset;
        Ok(())
    }

    /// One event of ticket `id`'s session into `sess`. A `session_start` names the session
    /// file; one with another id (after `/clear`) is the session from now on, kept as the
    /// ticket's, its file read from the start.
    async fn apply_event(&self, id: &str, sess: &mut SessionRun, e: Stamped) {
        if let SessionEvent::SessionStart {
            session_id,
            transcript,
            ..
        } = &e.event
        {
            if *session_id != sess.uuid {
                sess.uuid = session_id.clone();
                sess.step_start = 0;
            }
            let (sid, path) = (session_id.clone(), transcript.clone());
            let kept = self
                .keep(id, move |t| {
                    let k = t.session.get_or_insert_with(|| KeptSession {
                        id: sid.clone(),
                        step: String::new(),
                        cost_usd: 0.0,
                        transcript: None,
                        started: true,
                    });
                    k.id = sid;
                    k.transcript = Some(path);
                    k.started = true;
                })
                .await;
            if let Err(e) = kept {
                eprintln!("millhouse: runner: {id}: cannot keep the session: {e}");
            }
        }
        sess.view.apply(&e);
    }

    /// After a shell step's job: follow it to its end and judge how it ended.
    async fn end_exec(
        &self,
        id: &str,
        plan: &SavedPlan,
        job: &str,
        started: Option<Instant>,
    ) -> Result<(), StepFail> {
        let step = plan.steps[plan.index].clone();
        // Known now, after a start or a restart: a viewer can follow it.
        self.inner.status.set_job(id, job);
        let info = self.follow_stage(id, &step, job, started.is_none()).await;
        // Saved whenever the job has an id: how it ended (even a cancel or a lost
        // connection) does not matter, its output so far is kept.
        let ok = matches!(&info, Ok(i) if i.state == JobState::Exited && i.exit_code == Some(0));
        // A cancelled or lost job's save that fails is only logged: no history note.
        let quiet = !matches!(&info, Ok(i) if i.state == JobState::Exited);
        self.save_shell_step(id, plan, &step, job, ok, quiet);
        self.judge_job(&step, job, &info?).await
    }

    /// Start saving the plain output of shell step `step` (job `job`; `ok`: it exited 0) in a task of its own, so a reader can show it afterwards. Nothing is saved
    /// without a transcript store.
    #[allow(clippy::too_many_arguments)]
    fn save_shell_step(
        &self,
        id: &str,
        plan: &SavedPlan,
        step: &PlanStep,
        job: &str,
        ok: bool,
        quiet: bool,
    ) {
        let Some(t) = &self.inner.transcripts else {
            return;
        };
        let meta = StepMeta {
            index: plan.index + 1,
            name: step.name.clone(),
            attempt: plan.attempt,
            job: job.to_string(),
            file: String::new(),
            bytes: 0,
            turns: None,
            cost_usd: None,
            outcome: Some(if ok { "success" } else { "error" }.to_string()),
            marks: Vec::new(),
            format: FORMAT_SHELL.into(),
            secs: self.step_secs(id, plan.index + 1, plan.attempt),
        };
        self.spawn_save(t.clone(), id, &plan.started, plan.index, meta, None, quiet);
    }

    /// Save step `step`, which runs no job, as a one-line shell transcript `line`, so the
    /// run's saved steps list it with its outcome. Nothing is saved without a transcript
    /// store; a failed save is only logged.
    fn save_note_step(&self, id: &str, plan: &SavedPlan, step: &PlanStep, ok: bool, line: &str) {
        let Some(t) = &self.inner.transcripts else {
            return;
        };
        let meta = StepMeta {
            index: plan.index + 1,
            name: step.name.clone(),
            attempt: plan.attempt,
            job: step.name.clone(),
            file: String::new(),
            bytes: 0,
            turns: None,
            cost_usd: None,
            outcome: Some(if ok { "success" } else { "error" }.to_string()),
            marks: Vec::new(),
            format: FORMAT_SHELL.into(),
            secs: Some(0),
        };
        let saved = t
            .writer(id, &plan.started, plan.index, &meta.job)
            .map(TranscriptWriter::plain)
            .and_then(|mut w| {
                w.write(&format!("{line}\n"))?;
                w.finish(meta)
            });
        if let Err(e) = saved {
            eprintln!("millhouse: {id}: cannot save step {}: {e}", step.name);
        }
    }

    /// Put question `a` of step `step` on ticket `id` and set it `needs_you`, if it is
    /// still `working`.
    async fn ask(&self, id: &str, step: &str, a: &Asked) -> Wrote {
        let q = Question {
            text: a.text.clone(),
            choices: a.choices.clone(),
            step: step.to_string(),
            asked_at: OffsetDateTime::now_utc(),
        };
        self.guarded(id, Status::Working, move |s, id, expect| {
            s.ask_if(id, expect, q, ACTOR)
        })
        .await
    }

    /// `call` until it answers: `Unreachable` and `TimedOut` are tried again after a wait
    /// (see `Retry`); a bad reply is not.
    async fn osh_retried<R, F, Fut>(&self, mut call: F) -> Result<R, OshError>
    where
        F: FnMut() -> Fut,
        Fut: Future<Output = Result<R, OshError>>,
    {
        let mut retry = Retry::default();
        loop {
            match call().await {
                Ok(r) => return Ok(r),
                Err(e @ OshError::Bad(_)) => return Err(e),
                Err(e) => {
                    retry.on_error(e)?;
                    tokio::time::sleep(retry.wait(self.inner.poll)).await;
                }
            }
        }
    }

    /// Save the transcript of step `index` in a task of its own, listed with `meta` once
    /// whole: the job's stdout (`meta.job`), or with `session` (sandbox, session file
    /// path, byte offset) the file's slice from that offset. It holds no slot and changes
    /// nothing of the run: a failure is a history note naming its kind only. `wait_idle`
    /// waits for it.
    #[allow(clippy::too_many_arguments)]
    fn spawn_save(
        &self,
        transcripts: Transcripts,
        id: &str,
        run_start: &str,
        index: usize,
        meta: StepMeta,
        session: Option<(String, String, u64, u64)>,
        quiet: bool,
    ) {
        let me = self.clone();
        let ticket = id.to_string();
        let (id, run_start) = (id.to_string(), run_start.to_string());
        let h = tokio::spawn(async move {
            let step = meta.name.clone();
            let saved = match session {
                None => {
                    me.save_transcript(&transcripts, &id, &run_start, index, meta)
                        .await
                }
                Some((sandbox, path, from, end)) => {
                    me.save_session_slice(
                        &transcripts,
                        &sandbox,
                        &id,
                        &run_start,
                        index,
                        &path,
                        from,
                        end,
                        meta,
                    )
                    .await
                }
            };
            if let Err(kind) = saved {
                let note = format!("runner: {step}: transcript not saved ({kind})");
                if quiet {
                    eprintln!("millhouse: {id}: {note}");
                } else {
                    me.comment(&id, &note).await;
                }
            }
        });
        let mut saves = lock(&self.inner.saves);
        saves.retain(|(_, h)| !h.is_finished());
        saves.push((ticket, h));
    }

    /// Copy Claude's session file `path` in the sandbox, from byte `from`, into the step's
    /// file (`meta.format` is `session`, `meta.job` the step ID): `slice` chunks of
    /// `TALLY_SLICE_BYTES` until the offset reaches the file's size. `Err`: the kind of
    /// what went wrong.
    #[allow(clippy::too_many_arguments)]
    async fn save_session_slice(
        &self,
        transcripts: &Transcripts,
        sandbox: &str,
        id: &str,
        run_start: &str,
        index: usize,
        path: &str,
        from: u64,
        end: u64,
        meta: StepMeta,
    ) -> Result<(), String> {
        let kind = |e: io::Error| e.kind().to_string();
        let ctl = &self.inner.ctl;
        let mut w = transcripts
            .writer(id, run_start, index, &meta.job)
            .map_err(kind)?;
        let mut at = from;
        loop {
            let (lines, next, size) = self
                .osh_retried(|| ctl.slice(sandbox, path, at, TALLY_SLICE_BYTES))
                .await
                .map_err(|e| e.kind().to_string())?;
            // Whole lines up to `end`: the step's part of the file, not what the next
            // step wrote while this save waited to run.
            let mut pos = at;
            let mut cut = false;
            for l in &lines {
                pos += l.len() as u64 + 1;
                if pos > end {
                    cut = true;
                    break;
                }
                w.write(l).map_err(kind)?;
                w.write("\n").map_err(kind)?;
            }
            let progressed = next > at;
            at = next;
            if cut || !progressed || at >= size.min(end) {
                break;
            }
        }
        w.finish(meta).map_err(kind)
    }

    /// Read the job's whole stdout (and a shell step's stderr) from the start, through the
    /// save client if one is set, into the step's file, up to the save limit (the rest is
    /// read on only for the newest rate limit reading). `Err`: the kind of what went wrong.
    async fn save_transcript(
        &self,
        transcripts: &Transcripts,
        id: &str,
        run_start: &str,
        index: usize,
        meta: StepMeta,
    ) -> Result<(), String> {
        let kind = |e: io::Error| e.kind().to_string();
        let mut w = transcripts
            .writer(id, run_start, index, &meta.job)
            .map_err(kind)?;
        let shell = meta.format == FORMAT_SHELL;
        if shell {
            w = w.plain();
        }
        // A shell step keeps stderr too, in the live view's order: each read's whole lines
        // of stdout, then of stderr (a partial line waits for the rest of its stream).
        let mut parts = [String::new(), String::new()];
        let reader = lock(&self.inner.save_osh).clone();
        let reader: &dyn OutputReader = match &reader {
            Some(r) => r.as_ref(),
            None => self.inner.osh.as_ref(),
        };
        let (mut out_off, mut err_off) = (0u64, 0u64);
        let mut errors = 0u32;
        loop {
            let c = match reader.output_from(&meta.job, out_off, err_off).await {
                Ok(c) => c,
                // osh answered, but not with the output (a sandbox removed, say): as
                // before, such a reply is not tried again.
                Err(e @ (OshError::Refused(_) | OshError::Bad(_))) => {
                    return Err(e.kind().into());
                }
                // osh down or slow: a few tries, then the save is given up.
                Err(e) => {
                    errors += 1;
                    if errors >= MAX_BAD_IN_A_ROW {
                        return Err(e.kind().into());
                    }
                    tokio::time::sleep(delay(self.inner.poll, errors)).await;
                    continue;
                }
            };
            errors = 0;
            if shell {
                for (part, new) in parts.iter_mut().zip([&c.stdout, &c.stderr]) {
                    part.push_str(new);
                    if let Some(n) = part.rfind('\n') {
                        w.write(&part[..=n]).map_err(kind)?;
                        part.drain(..=n);
                    }
                }
            } else {
                w.write(&c.stdout).map_err(kind)?;
            }
            if !c.more || (c.stdout_offset == out_off && c.stderr_offset == err_off) {
                break;
            }
            (out_off, err_off) = (c.stdout_offset, c.stderr_offset);
        }
        for part in parts.iter().filter(|p| !p.is_empty()) {
            w.write(part).map_err(kind)?;
            w.write("\n").map_err(kind)?;
        }
        w.finish(meta).map_err(kind)
    }

    /// Claude's usage limit stopped the step at `plan.index`, which `started` then. Save
    /// the record with its ended job and `asked` (a restart follows it again, sees the hit
    /// and waits), pause the context, and say until when.
    #[allow(clippy::too_many_arguments)]
    async fn limit_hit(
        &self,
        id: &str,
        sandbox: &str,
        context: Option<Context>,
        plan: &SavedPlan,
        job: Option<&str>,
        started: Instant,
        asked: Option<&Asked>,
        session: Option<&SessionRun>,
    ) -> StepFail {
        let step = &plan.steps[plan.index].name;
        let Some(c) = context else {
            return StepFail::Fatal(End::Blocked(format!(
                "stage {step}: Claude usage limit reached, and the ticket's project has no context"
            )));
        };
        if let Err(end) = self
            .save(record(
                id,
                sandbox,
                plan,
                job.map(String::from),
                asked,
                session,
            ))
            .await
        {
            return StepFail::Fatal(end);
        }
        let until = self.pause_hit(c, started);
        let note = format!(
            "runner: {step}: Claude usage limit reached; waiting until {} UTC",
            hh_mm(until)
        );
        self.comment(id, &note).await;
        StepFail::Again
    }

    /// Count a usage-limit hit for context `c` by a step that started at `started`; the
    /// pause's end on the wall clock.
    fn pause_hit(&self, c: Context, started: Instant) -> OffsetDateTime {
        let (now, wall) = (Instant::now(), OffsetDateTime::now_utc());
        let mut pauses = lock(&self.inner.pauses);
        let p = match pauses.entry(c) {
            std::collections::hash_map::Entry::Occupied(e) => {
                let p = e.into_mut();
                p.hit(started, now, wall);
                p
            }
            std::collections::hash_map::Entry::Vacant(e) => e.insert(ClaudePause::new(now, wall)),
        };
        self.inner.status.set_pause(context_name(c), p.wall_until);
        p.wall_until
    }

    /// A Claude step of context `c` that started at `started` ended without a limit hit:
    /// if it started after the latest hit, the pause is over and its length resets.
    fn pause_clean(&self, c: Context, started: Instant) {
        let mut pauses = lock(&self.inner.pauses);
        if pauses.get(&c).is_some_and(|p| started > p.last_hit) {
            pauses.remove(&c);
            self.inner.status.clear_pause(context_name(c));
        }
    }

    /// The Claude providers context `c` lists: those named [`CLAUDE_PROVIDER`].
    fn claude_providers(&self, c: Context) -> Vec<String> {
        self.contexts()
            .get(context_name(c))
            .map(|cc| {
                cc.providers
                    .iter()
                    .filter(|p| p.as_str() == CLAUDE_PROVIDER)
                    .cloned()
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Whether the last check found the token of one of context `c`'s Claude providers not
    /// accepted: its Claude steps wait and its queued tickets stay queued.
    fn token_bad(&self, c: Context) -> bool {
        self.claude_providers(c)
            .iter()
            .any(|p| self.inner.status.claude_token_bad(p))
    }

    /// Set what hands a pasted Claude token to osh.
    pub fn set_provider_update(&self, p: Arc<dyn crate::setup::guided::ProviderAdd>) {
        *lock(&self.inner.provider_update) = Some(p);
    }

    /// Set what checks a pasted Claude token before it is stored.
    pub fn set_token_precheck(&self, p: Arc<crate::claude_precheck::HostClaude>) {
        *lock(&self.inner.token_precheck) = Some(p);
    }

    /// Store a pasted token as provider `provider`'s credential, then check it (the
    /// owner's check: its result replaces what is on record; `ok` lifts the pause and
    /// resumes the sessions that failed with a login error). The provider must be the
    /// Claude one, named by a context, and on osh (`sandbox_options`). Before it is stored
    /// the token is pre-checked on this computer ([`crate::claude_precheck`]): refused, or
    /// a check that could not tell, stores nothing (the token in use stays); `unchecked`
    /// (the owner's "store anyway" after a check that could not tell) skips it. The token
    /// goes only to the pre-check's pipe and `osh mcp provider update`'s stdin;
    /// every error is redacted with it.
    pub async fn store_claude_token(
        &self,
        provider: &str,
        token: &claude_login::Pasted,
        unchecked: bool,
    ) -> Result<TokenHealth, claude_login::TokenStoreError> {
        use claude_login::TokenStoreError as E;
        let t = claude_login::check_pasted(token.expose())?;
        if provider != CLAUDE_PROVIDER {
            // A fixed text: the client's string is never echoed back.
            return Err(E::Unknown(
                "no context lists that provider as its Claude login".into(),
            ));
        }
        let _one_at_a_time = self.inner.token_store.lock().await;
        let named = [Context::Personal, Context::Work]
            .into_iter()
            .any(|c| self.claude_providers(c).iter().any(|p| p == provider));
        if !named {
            return Err(E::Unknown(format!(
                "no context lists the provider {provider} as its Claude login"
            )));
        }
        let options = self.inner.osh.sandbox_options().await.map_err(|e| {
            E::Failed(crate::setup::guided::redact_line(
                &format!("cannot ask osh for its providers: {e}"),
                t,
            ))
        })?;
        let on_osh = options["providers_existing"]
            .as_array()
            .is_some_and(|ps| ps.iter().any(|p| p["provider"].as_str() == Some(provider)));
        if !on_osh {
            return Err(E::Unknown(format!(
                "osh has no provider {provider}; add it with the guided setup (millhouse setup)"
            )));
        }
        let Some(up) = lock(&self.inner.provider_update).clone() else {
            return Err(E::Failed(
                "this server cannot update osh's credentials".into(),
            ));
        };
        if unchecked {
            eprintln!(
                "millhouse: runner: a Claude token for {provider} is stored unchecked (the owner chose it)"
            );
        } else {
            use crate::claude_precheck::Precheck;
            let pre = lock(&self.inner.token_precheck).clone();
            let found = match pre {
                Some(p) => p.check(t).await,
                None => Precheck::Unchecked("this server cannot check a token".into()),
            };
            match found {
                Precheck::Works => {}
                Precheck::Refused(why) => {
                    eprintln!(
                        "millhouse: runner: a Claude token for {provider} was refused, not stored: {why}"
                    );
                    return Err(E::Refused(format!(
                        "this token was refused by Claude: {why}"
                    )));
                }
                Precheck::Unchecked(why) => {
                    eprintln!(
                        "millhouse: runner: a Claude token for {provider} could not be checked, not stored: {why}"
                    );
                    return Err(E::Unchecked(format!("could not check the token: {why}")));
                }
            }
        }
        let (name, sent) = (
            provider.to_string(),
            claude_login::Pasted::new(t.to_string()),
        );
        let done = tokio::task::spawn_blocking(move || up.update(&name, sent.expose()))
            .await
            .unwrap_or_else(|e| Err(format!("the update task failed: {e}")));
        if let Err(e) = done {
            let e = crate::setup::guided::redact_line(&e, t);
            eprintln!("millhouse: runner: Claude token of {provider} not stored: {e}");
            return Err(E::Failed(e));
        }
        eprintln!("millhouse: runner: a new Claude token for {provider} was stored; checking it");
        Ok(self.recheck_claude_token(provider).await)
    }

    /// Whether every Claude provider of context `c` has a check that found its token `ok`
    /// at or after `since` (none listed: never).
    fn token_ok_since(&self, c: Context, since: OffsetDateTime) -> bool {
        let ps = self.claude_providers(c);
        !ps.is_empty()
            && ps.iter().all(|p| {
                self.inner.status.claude_token(p).is_some_and(|h| {
                    h.state == TokenState::Ok && h.checked_at.is_some_and(|t| t >= since)
                })
            })
    }

    /// Check the token of each of context `context`'s Claude providers in `sandbox`, in the
    /// background (after an agent failure that looks like a login problem).
    fn spawn_token_check(&self, context: Option<Context>, sandbox: &str) {
        let Some(c) = context else {
            return;
        };
        for p in self.claude_providers(c) {
            let (r, sandbox) = (self.clone(), sandbox.to_string());
            tokio::spawn(async move {
                r.check_claude_token(&p, Some(&sandbox)).await;
            });
        }
    }

    /// At server start: once osh answers a ping (tried every poll interval, until the
    /// runner closes), check every Claude provider a context lists.
    pub async fn check_tokens_at_start(&self) {
        while self.inner.osh.ping().await.is_err() {
            if self.inner.closed.load(std::sync::atomic::Ordering::SeqCst) {
                return;
            }
            tokio::time::sleep(self.inner.poll).await;
        }
        let mut providers: Vec<String> = [Context::Personal, Context::Work]
            .into_iter()
            .flat_map(|c| self.claude_providers(c))
            .collect();
        providers.sort();
        providers.dedup();
        for p in providers {
            self.check_claude_token(&p, None).await;
        }
    }

    /// Check provider `provider`'s Claude token now with the smoke test (`claude -p` in a
    /// sandbox: `prefer`, else the first ready sandbox of a context that lists it), record
    /// what it found, and return what is on record. A check of the provider already under
    /// way is waited for and its result returned, never run twice at once. A background
    /// check (a failure's trigger, the start) never lifts `bad` with an `unknown` result: a
    /// check that could not run says nothing about the token.
    pub async fn check_claude_token(&self, provider: &str, prefer: Option<&str>) -> TokenHealth {
        self.token_check(provider, prefer, false).await
    }

    /// The owner's check (`r` in the box, the web's button, MCP `recheck`, the HTTP route,
    /// a new token stored): it waits for a check under way, then runs its own (so it never
    /// answers with what a check from before the request found), and its result replaces
    /// whatever is on record, `bad` included.
    pub async fn recheck_claude_token(&self, provider: &str) -> TokenHealth {
        self.token_check(provider, None, true).await
    }

    async fn token_check(&self, provider: &str, prefer: Option<&str>, owner: bool) -> TokenHealth {
        use std::sync::atomic::Ordering;
        let gate = lock(&self.inner.token_checks)
            .entry(provider.to_string())
            .or_default()
            .clone();
        let seen = gate.finished.load(Ordering::SeqCst);
        let _held = gate.lock.lock().await;
        if !owner
            && gate.finished.load(Ordering::SeqCst) != seen
            && let Some(h) = self.inner.status.claude_token(provider)
        {
            return h;
        }
        let h = self.smoke_test(provider, prefer).await;
        let keep_bad = !owner
            && h.state == TokenState::Unknown
            && self.inner.status.claude_token_bad(provider);
        if keep_bad {
            eprintln!(
                "millhouse: runner: Claude token of {provider} stays bad: the check could not tell ({})",
                h.reason
            );
        } else {
            self.inner.status.set_claude_token(provider, h);
        }
        gate.finished.fetch_add(1, Ordering::SeqCst);
        self.inner.status.claude_token(provider).unwrap_or_default()
    }

    async fn smoke_test(&self, provider: &str, prefer: Option<&str>) -> TokenHealth {
        // Never in a sandbox being moved or rebuilt: `claude -p` writes into its home.
        let prefer = prefer.filter(|s| !self.moving(s) && !self.imaging(s));
        let sandbox = match prefer {
            Some(s) => s.to_string(),
            None => match self.token_sandbox(provider).await {
                Ok(Some(s)) => s,
                Ok(None) => return TokenHealth::unknown("not checked: no sandbox running"),
                Err(e) => {
                    return TokenHealth::unknown(&claude_login::reason_of(&format!(
                        "not checked: {e}"
                    )));
                }
            },
        };
        let argv = claude_login::smoke_argv();
        let r = self
            .inner
            .osh
            .exec_wait_for(
                &sandbox,
                &argv,
                claude_login::SMOKE_WAIT_SECS,
                claude_login::SMOKE_MAX_SECS,
            )
            .await;
        match r {
            Ok(out) => {
                let (state, reason) =
                    claude_login::classify(out.exit_code, &out.stdout, &out.stderr);
                if state != TokenState::Ok {
                    eprintln!(
                        "millhouse: runner: Claude token check of {provider} in {sandbox}: {reason}"
                    );
                }
                TokenHealth {
                    state,
                    checked_at: Some(OffsetDateTime::now_utc()),
                    reason,
                    warn: false,
                }
            }
            Err(e) => TokenHealth::unknown(&claude_login::reason_of(&format!("not checked: {e}"))),
        }
    }

    /// The first `Ready` sandbox of millhouse (`mh-p-*` or `mh-w-*`) whose context lists
    /// `provider`, leaving out those being moved or rebuilt (`build and move`, an image
    /// flow): nothing else may write into their homes then.
    async fn token_sandbox(&self, provider: &str) -> Result<Option<String>, OshError> {
        let list = self.inner.osh.sandboxes().await?;
        Ok(list
            .into_iter()
            .filter(|s| s.ready() && !self.moving(&s.name) && !self.imaging(&s.name))
            .map(|s| s.name)
            .find(|n| {
                let c = if n.starts_with("mh-p-") {
                    Context::Personal
                } else if n.starts_with("mh-w-") {
                    Context::Work
                } else {
                    return false;
                };
                self.claude_providers(c).iter().any(|p| p == provider)
            }))
    }

    /// The wall-clock end of context `c`'s pause while one is on; once it is over, the
    /// status stops showing it.
    fn pause_until(&self, c: Context) -> Option<OffsetDateTime> {
        let pauses = lock(&self.inner.pauses);
        let p = pauses.get(&c)?;
        if p.active(Instant::now()) {
            return Some(p.wall_until);
        }
        self.inner.status.clear_pause(context_name(c));
        None
    }

    /// Before a Claude step: wait while `context` is paused (its usage limit, or its
    /// agents' Claude token found bad), checking the ticket every poll interval; the owner moving it out of `working` ends the run as cancelled. While it
    /// waits, the run gives up its `max_concurrent` slot; `Ok(true)`: it waited, so the
    /// caller takes a slot again.
    async fn wait_pause(
        &self,
        id: &str,
        sandbox: &str,
        context: Option<Context>,
        plan: &SavedPlan,
        asked: Option<&Asked>,
    ) -> Result<bool, End> {
        let Some(c) = context else {
            return Ok(false);
        };
        if !plan.steps.get(plan.index).is_some_and(|s| s.claude) {
            return Ok(false);
        }
        let mut waited = false;
        loop {
            let until = self.pause_until(c);
            if until.is_none() && !self.token_bad(c) {
                break;
            }
            if !waited {
                waited = true;
                lock(&self.inner.admitted).remove(id);
                lock(&self.inner.waiting).insert(id.to_string());
            }
            let why = until.is_none().then_some(WaitReason::ClaudeToken);
            self.show_step_waiting(id, plan, until, None, first_line_of(plan, asked), why);
            if self.left_working(id).await {
                lock(&self.inner.waiting).remove(id);
                return Err(End::Cancelled);
            }
            if self.moving(sandbox) {
                lock(&self.inner.waiting).remove(id);
                return Err(self.park_end(id));
            }
            tokio::time::sleep(self.inner.poll).await;
        }
        if waited {
            lock(&self.inner.waiting).remove(id);
        }
        Ok(waited)
    }

    /// Settle the outcome `r` of the step at `plan.index`: on to the next step, a retry, or
    /// the end of the run.
    async fn settle(
        &self,
        id: &str,
        plan: &mut SavedPlan,
        r: Result<(), StepFail>,
        asked: &mut Option<Asked>,
    ) -> Result<(), End> {
        let (why, detail) = match r {
            // The same step runs again, after the pause.
            // `run_step` gives a gone session's step again; never seen here.
            Err(StepFail::Again | StepFail::Paused | StepFail::Gone(_)) => return Ok(()),
            Ok(()) => {
                *asked = None;
                plan.index += 1;
                return Ok(());
            }
            Err(StepFail::Fatal(end)) => return Err(end),
            Err(StepFail::Roadblock(why)) => (why.clone(), why),
            // As any failed `prepare` or `before` step, it blocks at once.
            Err(StepFail::SessionLost { why, .. })
                if matches!(plan.steps[plan.index].phase, Phase::Prepare | Phase::Before) =>
            {
                return Err(End::Blocked(why.into()));
            }
            Err(StepFail::SessionLost { why, detail }) => (why.to_string(), detail),
        };
        *asked = None;
        let step = plan.steps[plan.index].name.clone();
        if plan.steps[plan.index].phase == Phase::OnRoadblock {
            let note = reason(&format!("runner: on_roadblock step {step} failed: "), &why);
            self.note_later(id, note);
            plan.index += 1;
            return Ok(());
        }
        // No retries at all: today's run, blocked with the reason alone.
        if plan.attempts == 0 {
            return Err(End::Blocked(why));
        }
        let note = reason(
            &format!("runner: try {} hit a roadblock: ", plan.attempt),
            &why,
        );
        self.note_later(id, note);
        let tried = plan.attempt;
        if plan.attempt <= plan.attempts
            && let Some(max) = plan.run_max_usd
            && plan.spent_usd >= max
        {
            let spent = plan.spent_usd;
            return Err(End::Blocked(reason(
                &format!("run budget used (~${spent:.2} of ${max:.2}, estimate): "),
                &why,
            )));
        }
        // The retry starts right after the list as it is; what is left of this try (its
        // later `after` steps) is skipped.
        let next = plan.steps.len();
        if !plan.roadblock(&step, &detail) {
            return Err(End::Blocked(reason(
                &format!("gave up after {tried} tries: "),
                &why,
            )));
        }
        plan.index = next;
        Ok(())
    }

    /// Start the step at `plan.index` as an osh job and record its job id (with `asked`).
    /// The caller has saved the record without a job first, so a crash between the
    /// request and its reply is seen after a restart.
    #[allow(clippy::too_many_arguments)]
    async fn start_stage(
        &self,
        id: &str,
        sandbox: &str,
        plan: &SavedPlan,
        argv: &[String],
        max_secs: Option<u64>,
        asked: Option<&Asked>,
        session: Option<&SessionRun>,
    ) -> Result<String, StepFail> {
        let name = plan.steps[plan.index].name.as_str();
        let blocked = |r: String| StepFail::Fatal(End::Blocked(r));
        let job = match self.inner.osh.exec_start(sandbox, argv, max_secs).await {
            Ok(j) => j,
            // The request may have reached osh and started the job; osh cannot list jobs
            // by stage, so starting it again could run a second copy. Leave it to the owner.
            Err(e) if may_have_started(&e) => {
                return Err(blocked(lost_contact(name)));
            }
            Err(e) => {
                return Err(blocked(reason_head(
                    &format!("stage {name} could not start: "),
                    &e.to_string(),
                )));
            }
        };
        if let Err(end) = self
            .save(record(id, sandbox, plan, Some(job.clone()), asked, session))
            .await
        {
            // Nobody could find this job again: stop it.
            self.cancel(&job).await;
            return Err(StepFail::Fatal(end));
        }
        Ok(job)
    }

    /// Follow a step's job to its end. `resumed`: the job was started before a restart,
    /// so a job osh does not know (or lost) before any good reply means the run was lost.
    async fn follow_stage(
        &self,
        id: &str,
        step: &PlanStep,
        job: &str,
        resumed: bool,
    ) -> Result<JobInfo, StepFail> {
        let name = step.name.as_str();
        let fatal = |r: String| StepFail::Fatal(End::Blocked(r));
        let lost =
            |detail: &str| fatal(reason_head(&format!("{LOST_RUN} (stage {name}): "), detail));
        let info = match self.wait_job(id, job).await {
            Followed::Moved => {
                self.cancel(job).await;
                return Err(StepFail::Fatal(End::Cancelled));
            }
            Followed::Failed(e, seen) => {
                if resumed && !seen {
                    return Err(lost(&e.to_string()));
                }
                return Err(fatal(reason_head(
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
        Ok(info)
    }

    /// Judge how a step's job ended; a failure's reason ends with the end of the job's
    /// output.
    async fn judge_job(&self, step: &PlanStep, job: &str, info: &JobInfo) -> Result<(), StepFail> {
        let name = step.name.as_str();
        // An exit code is the step's own verdict (a roadblock or a block by its phase); any
        // other end is osh's and blocks.
        let (what, exited) = match (info.state, info.exit_code) {
            (JobState::Exited, Some(0)) => return Ok(()),
            (JobState::Exited, Some(124)) if step.max_secs.is_some() => (
                format!("ran out of time ({} s)", step.max_secs.unwrap_or_default()),
                true,
            ),
            (JobState::Exited, Some(c)) => (format!("failed with exit code {c}"), true),
            (JobState::Exited, None) => ("ended without an exit code".to_string(), false),
            (JobState::Cancelled, _) => ("was cancelled".to_string(), false),
            (JobState::Lost, _) => ("was lost".to_string(), false),
            (JobState::Running, _) => ("is still running".to_string(), false),
        };
        let tail = match self.inner.osh.job_tail(job, TAIL_BYTES).await {
            Ok(t) => t,
            Err(e) => format!("(no output: {e})"),
        };
        let argv = match &step.action {
            Action::Exec { argv, .. } => argv.as_slice(),
            _ => &[],
        };
        if let Some(end) = exited.then(|| token_refused(&tail, argv)).flatten() {
            return Err(StepFail::Fatal(end));
        }
        let why = reason(&format!("stage {name} {what}: "), tail.trim_end());
        Err(if exited {
            failed(step, why)
        } else {
            StepFail::Fatal(End::Blocked(why))
        })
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

    /// After `finish`, under `routing`: a run that ended in review with messages still
    /// queued, no start pending and a session kept starts a follow-up (the ticket goes
    /// back to `queued`). Held messages left by any other end (blocked, the owner's move)
    /// are typed at the session's next idle stop (`spawn_held_typer`); with no session
    /// that ever began, the owner is told they wait for a follow-up run. A follow-up's
    /// `own` message left queued (its step never ran) is no held one: it waits for the
    /// next follow-up run, unless held ones go with it.
    async fn after_run(&self, id: &str, end: &End, own: Option<&Queued>) {
        // A project being removed starts no follow-up and types nothing more.
        if self.removing_project_of(id).is_some() {
            return;
        }
        let t = self.inner.state.ticket(id);
        if t.queue.is_empty()
            || t.start.is_some()
            || matches!(end, End::Requeue | End::MoveRequeue | End::Parked)
        {
            return;
        }
        if !matches!(end, End::Review(_)) {
            if t.queue.iter().all(|q| Some(q) == own) {
                return;
            }
            if t.session.as_ref().is_some_and(|k| k.started) {
                self.spawn_held_typer(id);
            } else {
                let note = format!(
                    "runner: {} held message(s) not typed: the agent's session never began; they go with the next follow-up run",
                    t.queue.len()
                );
                self.comment(id, &note).await;
            }
            return;
        }
        if t.session.is_none() {
            return;
        }
        // The start goes first, so a tick that claims the queued ticket sees it.
        if let Err(e) = self.keep(id, |t| t.start = Some(Mode::FollowUp)).await {
            eprintln!("millhouse: runner: {id}: cannot start a follow-up: {e}");
            return;
        }
        let moved = self
            .guarded(id, Status::InReview, |s, id, expect| {
                s.set_status_if(id, expect, Status::Queued, Some(FOLLOW_UP_NOTE), ACTOR)
            })
            .await;
        if moved != Wrote::Done
            && let Err(e) = self.keep(id, |t| t.start = None).await
        {
            eprintln!("millhouse: runner: {id}: cannot drop the follow-up start: {e}");
        }
    }

    /// Return once run `id` holds a `max_concurrent` slot, taking a free one if it has
    /// none (a resumed run past the limit lacks one; one let in past the limit gives its
    /// slot up here, so the limit holds again from its next step). While it waits, the owner moving
    /// the ticket out of `working` ends the run as cancelled; there is no job to cancel.
    async fn wait_slot(&self, id: &str, sandbox: &str) -> Result<(), End> {
        {
            // Let in past the limit (an answer Claude took at once, `question_event`): a
            // new step waits for a slot like any other.
            let mut admitted = lock(&self.inner.admitted);
            if admitted.contains(id) && admitted.len() > self.inner.cfg.runner.limit() {
                admitted.remove(id);
            }
        }
        loop {
            if self.try_slot(id) {
                return Ok(());
            }
            self.inner.status.set_waiting(id, WaitReason::Slot);
            if self.left_working(id).await {
                return Err(End::Cancelled);
            }
            // No step of it has started: a move parks it here too.
            if self.moving(sandbox) {
                return Err(self.park_end(id));
            }
            tokio::time::sleep(self.inner.poll).await;
        }
    }

    /// Take one of the `max_concurrent` slots for ticket `id` if it holds none and one is
    /// free; whether it holds one now.
    fn try_slot(&self, id: &str) -> bool {
        let mut admitted = lock(&self.inner.admitted);
        if admitted.contains(id) {
            return true;
        }
        if admitted.len() < self.inner.cfg.runner.limit() {
            admitted.insert(id.to_string());
            return true;
        }
        false
    }

    /// How long a prompt step's follow loop waits between reads: [`SESSION_POLL`], or the
    /// runner's poll when it is shorter.
    fn session_poll(&self) -> Duration {
        self.inner.poll.min(SESSION_POLL)
    }

    /// Save the sandbox's screenshots, unless no step ran there (`Requeue`) or the owner
    /// cancelled the run.
    async fn collect_for(&self, id: &str, sandbox: &str, plan: &SavedPlan, end: &End) {
        if !matches!(
            end,
            End::Cancelled | End::Requeue | End::Parked | End::MoveRequeue
        ) {
            self.collect_screenshots(id, sandbox, &plan.started, &plan.files().screenshots())
                .await;
        }
    }

    /// Copy the images in the sandbox's screenshot folder into ticket `id`'s attachments
    /// as `screenshot-<started>-<name>`. Names come from inside the sandbox, so none is
    /// trusted: one with `/`, a newline, a tab or a leading `.` is skipped, and names and
    /// the folder only ever reach the sandbox as arguments to fixed scripts. A problem
    /// with one file is one history note; the owner moving the ticket stops it.
    async fn collect_screenshots(&self, id: &str, sandbox: &str, started: &str, dir: &str) {
        let list_argv: Vec<String> = ["sh", "-c", SCREENSHOT_LIST, "sh", dir]
            .map(String::from)
            .into();
        let listed = match self.inner.osh.exec_wait(sandbox, &list_argv).await {
            Ok(r) if r.exit_code == 0 => r.stdout,
            Ok(r) => {
                let why = reason("", &format!("exit {}: {}", r.exit_code, r.stderr));
                self.comment(id, &format!("runner: screenshots: cannot list: {why}"))
                    .await;
                return;
            }
            Err(e) => {
                let why = reason("", &e.to_string());
                self.comment(id, &format!("runner: screenshots: cannot list: {why}"))
                    .await;
                return;
            }
        };
        let mut files: Vec<(u64, String)> = listed
            .lines()
            .filter_map(|l| {
                let (size, name) = l.split_once('\t')?;
                (screenshot_name_ok(name)).then_some((size.trim().parse().ok()?, name.to_string()))
            })
            .collect();
        files.sort_by(|a, b| a.1.cmp(&b.1));
        if files.len() > SCREENSHOT_MAX_FILES {
            let note = format!(
                "runner: screenshots: kept the first {SCREENSHOT_MAX_FILES} of {}",
                files.len()
            );
            self.comment(id, &note).await;
            files.truncate(SCREENSHOT_MAX_FILES);
        }
        let max = self.inner.store.max_attachment_bytes();
        let limit = (max / 3 * 4 + 4096) as usize;
        for (size, name) in files {
            if self.left_working(id).await {
                return;
            }
            if size > max {
                let note = format!(
                    "runner: screenshots: skipped {name}: {size} bytes is over the {max} byte limit"
                );
                self.comment(id, &note).await;
                continue;
            }
            let bytes = match self.read_screenshot(id, sandbox, dir, &name, limit).await {
                Ok(Some(b)) => b,
                Ok(None) => return,
                Err(why) => {
                    let note = format!("runner: screenshots: skipped {name}: {}", reason("", &why));
                    self.comment(id, &note).await;
                    continue;
                }
            };
            let (id2, att) = (id.to_string(), format!("screenshot-{started}-{name}"));
            let saved = self
                .with_store(move |s| s.add_attachment(&id2, &att, &bytes, ACTOR))
                .await;
            if let Err(e) = saved {
                let note = format!(
                    "runner: screenshots: skipped {name}: {}",
                    reason("", &e.to_string())
                );
                self.comment(id, &note).await;
            }
        }
    }

    /// The bytes of screenshot `name`, read through a job's output. `Ok(None)`: the owner
    /// moved the ticket meanwhile.
    async fn read_screenshot(
        &self,
        id: &str,
        sandbox: &str,
        dir: &str,
        name: &str,
        limit: usize,
    ) -> Result<Option<Vec<u8>>, String> {
        use base64::Engine;
        let argv: Vec<String> = ["sh", "-c", SCREENSHOT_READ, "sh", dir, name]
            .map(String::from)
            .into();
        let osh = &self.inner.osh;
        let job = osh
            .exec_start(sandbox, &argv, Some(SCREENSHOT_READ_SECS))
            .await
            .map_err(|e| e.to_string())?;
        match self.wait_job(id, &job).await {
            Followed::Moved => {
                self.cancel(&job).await;
                return Ok(None);
            }
            Followed::Failed(e, _) => return Err(e.to_string()),
            Followed::Ended(info, _)
                if info.state != JobState::Exited || info.exit_code != Some(0) =>
            {
                return Err(format!(
                    "read failed ({:?}, exit {:?})",
                    info.state, info.exit_code
                ));
            }
            Followed::Ended(..) => {}
        }
        let text = osh
            .job_stdout(&job, limit)
            .await
            .map_err(|e| e.to_string())?;
        let packed: String = text.split_whitespace().collect();
        base64::engine::general_purpose::STANDARD
            .decode(packed)
            .map(Some)
            .map_err(|e| format!("not base64: {e}"))
    }

    /// Whether the owner has moved ticket `id`, whose question is pending, out of
    /// `needs_you` (other than to `working`, as an answer does), or its project is being
    /// removed.
    async fn left_asking(&self, id: &str) -> bool {
        let id2 = id.to_string();
        match self.with_store(move |s| s.get(&id2)).await {
            Ok(t) => {
                !matches!(t.status, Status::NeedsYou | Status::Working) || self.removing_ticket(&t)
            }
            Err(StoreError::Io(_)) => false,
            Err(_) => true,
        }
    }

    /// Whether ticket `id` is gone or no longer `working`, or its project is being removed.
    /// A store IO error is not taken as an owner change.
    async fn left_working(&self, id: &str) -> bool {
        let id2 = id.to_string();
        match self.with_store(move |s| s.get(&id2)).await {
            Ok(t) => t.status != Status::Working || self.removing_ticket(&t),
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

    /// A run ended by a panic: block the ticket (if still `working`) and drop its record, so
    /// the slot can go to other tickets. The panic message is cut to `PANIC_TEXT_CHARS`.
    async fn crashed(&self, id: &str, e: JoinError) {
        eprintln!("millhouse: runner: {id}: run crashed");
        self.inner.status.clear_step(id);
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
        self.inner.status.clear_step(id);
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
            End::Tagged(r, kind) => {
                let outcome = format!("would have blocked: {r}");
                let wrote = self
                    .guarded(id, Status::Working, move |s, id, expect| {
                        s.set_blocked_if(id, expect, Some(&r), Some(kind), ACTOR)
                    })
                    .await;
                (wrote, outcome)
            }
            // Kept as it is: the move resumes it.
            End::Parked => return,
            End::MoveRequeue => {
                let wrote = self
                    .guarded(id, Status::Working, |s, id, expect| {
                        s.set_status_if(id, expect, Status::Queued, Some(MOVE_REQUEUE_NOTE), ACTOR)
                    })
                    .await;
                (wrote, "the sandbox is being moved".to_string())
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

    /// A history note on how ticket `id`'s step was judged, written by
    /// [`Self::write_notes`] once the record is saved past that step (or the run ends), so
    /// a restart in between judges the step again without a second note.
    fn note_later(&self, id: &str, text: String) {
        lock(&self.inner.later)
            .entry(id.to_string())
            .or_default()
            .push(text);
    }

    /// The notes [`Self::note_later`] kept for ticket `id`, written in order.
    async fn write_notes(&self, id: &str) {
        let notes = lock(&self.inner.later).remove(id).unwrap_or_default();
        for n in notes {
            self.comment(id, &n).await;
        }
    }

    /// Add a history note as the runner; logs on failure.
    async fn comment(&self, id: &str, text: &str) {
        self.comment_as(id, text, ACTOR).await;
    }

    /// Add a history note as `actor`; logs on failure.
    async fn comment_as(&self, id: &str, text: &str, actor: &'static str) {
        let (id2, text2) = (id.to_string(), text.to_string());
        if let Err(e) = self
            .with_store(move |s| s.comment(&id2, &text2, actor))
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

    /// Change ticket `id`'s kept state, then publish its chat.
    async fn keep(
        &self,
        id: &str,
        f: impl FnOnce(&mut TicketState) + Send + 'static,
    ) -> io::Result<()> {
        let (state, id2) = (self.inner.state.clone(), id.to_string());
        self.with_state(move |s| s.update_ticket(&id2, f)).await?;
        self.publish_chat(id, &state.ticket(id));
        Ok(())
    }

    fn publish_chat(&self, id: &str, t: &TicketState) {
        let chat = (*t != TicketState::default()).then(|| Chat {
            session: t.session.is_some(),
            session_id: t.session.as_ref().map(|k| k.id.clone()),
            queued: t.queue.clone(),
            start: t.start,
        });
        self.inner.status.set_chat(id, chat);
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

/// Whether `plan`'s `prepare` removes the ticket's event file (a new run, not a
/// follow-up): its last argument is `new`.
fn removes_events(plan: &SavedPlan) -> bool {
    matches!(
        plan.steps.first().map(|s| &s.action),
        Some(Action::Exec { argv, .. }) if argv.last().is_some_and(|a| a == "new")
    )
}

/// The token block for `text` (a step's output, or an agent's report) when it holds git's
/// refusal of the GitHub token: no retry or roadblock helps, the owner must set a new one.
/// The repo comes from `text`, else from `argv`.
fn token_refused(text: &str, argv: &[String]) -> Option<End> {
    let line = crate::github_token::github_auth_line(text)?;
    let slug = crate::github_token::slug_in(text)
        .or_else(|| argv.iter().find_map(|a| crate::github_token::slug_in(a)));
    let head = match slug {
        Some(s) => format!("GitHub refused the token for {s}"),
        None => "GitHub refused the token".to_string(),
    };
    Some(End::Tagged(
        reason_head(&format!("{head}\n"), line.trim()),
        crate::github_token::GITHUB_TOKEN_KIND,
    ))
}

/// How a prompt step's report counts. The agent (or a follow-up) passes with a pass, which
/// is held for `check-result`; its failure or "stuck" is a roadblock. The pull request step
/// passes only with a `pr_url`, which the run ends with; anything else is a roadblock. A
/// verdict step fails as any failed step of its phase does.
fn judge_report(
    plan: &mut SavedPlan,
    step: &PlanStep,
    kind: PromptKind,
    r: Report,
) -> Result<(), StepFail> {
    let why = |t: &str| {
        let t = t.trim();
        if t.is_empty() {
            "(no reason given)".to_string()
        } else {
            t.to_string()
        }
    };
    let (pass, text) = match &r {
        Report::Done {
            result: Verdict::Pass,
            ..
        } => (true, String::new()),
        Report::Done { summary, .. } => (false, why(summary)),
        Report::Stuck { reason, .. } => (false, why(reason)),
    };
    if !pass && let Some(end) = token_refused(&text, &[]) {
        return Err(StepFail::Fatal(end));
    }
    match kind {
        PromptKind::Agent | PromptKind::FollowUp => {
            if !pass {
                return Err(StepFail::Roadblock(reason("agent stuck: ", &text)));
            }
            // A pr_url given anyway is ignored for passing: the last step decides.
            plan.report = Some(r);
            Ok(())
        }
        PromptKind::PullRequest => {
            if !pass {
                return Err(StepFail::Roadblock(reason(
                    "pull request step stuck: ",
                    &text,
                )));
            }
            match r {
                Report::Done {
                    pr_url: Some(url), ..
                } => {
                    plan.pr_url = Some(url);
                    Ok(())
                }
                _ => Err(StepFail::Roadblock(
                    "the pull request step said pass but gave no pr_url".into(),
                )),
            }
        }
        PromptKind::Verdict if pass => Ok(()),
        PromptKind::Verdict => Err(failed(
            step,
            reason(
                &format!("stage {}: ", step.name),
                &format!("step failed: {text}"),
            ),
        )),
    }
}

/// Start the runner for `serve`: connect to osh with the token file named in the config,
/// open `<home>/runner-state.json`, resume recorded runs once, then tick on every change
/// message and every `poll_secs`. `Err` is a reason fit to show the owner (it never
/// holds the token); the caller keeps serving without a runner. Once `shutdown` is
/// cancelled, no further ticket is claimed. `status` is set to
/// running here and to stopped, with a reason, if the loop ever ends.
#[allow(clippy::too_many_arguments)]
pub async fn start(
    store: Store,
    cfg: &Config,
    home: &Path,
    changes: broadcast::Sender<()>,
    status: RunnerStatus,
    agent_setup: Option<AgentSetup>,
    contexts: crate::config::LiveContexts,
    shutdown: tokio_util::sync::CancellationToken,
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
    // The followers of watched jobs get a connection of their own, so nothing they do
    // (a timeout, a reconnect) can touch the runner's.
    let follow_transport =
        HttpTransport::connect(&cfg.osh.url, &token).map_err(|e| e.to_string())?;
    create_private_dir(home).map_err(|e| format!("{}: {e}", home.display()))?;
    let state_path = home.join("runner-state.json");
    let state = RunnerState::open(state_path.clone())
        .map_err(|e| format!("{}: {e}", state_path.display()))?;
    let poll = Duration::from_secs(cfg.runner.poll_secs.max(1));
    let extras = RunnerExtras {
        status: status.clone(),
        playbooks_dir: Some(home.join(PLAYBOOKS_DIR)),
        transcripts: Some(Transcripts::new(home)),
        projects_dir: Some(home.join(PROJECTS_DIR)),
        shares_dir: Some(shares_dir(home)),
        create_wait: CreateWait::default(),
        agent_setup,
    };
    let runner = Runner::new_with(
        store.clone(),
        OshClient::new(transport),
        cfg.clone(),
        state,
        poll,
        extras,
    );
    runner.set_contexts(contexts);
    // A pasted Claude token goes to `osh mcp provider update` on stdin.
    runner.set_provider_update(Arc::new(crate::setup::guided::OshProviderAdd {
        program: cfg.osh.program.display().to_string(),
        limit: Duration::from_secs(60),
    }));
    // ... after this computer's `claude -p` accepted it.
    runner.set_token_precheck(Arc::new(crate::claude_precheck::HostClaude::real()));
    // A ticket moved to another project takes its saved runs, kept state and message
    // images with it.
    runner.hook_moves();
    let follow_osh = OshClient::new(follow_transport);
    // At shutdown the runner claims no new ticket.
    let closing = runner.clone();
    tokio::spawn(async move {
        shutdown.cancelled().await;
        closing.stop_admitting();
    });
    // The agents' Claude token is checked once osh answers; the runner does not wait.
    let checking = runner.clone();
    tokio::spawn(async move { checking.check_tokens_at_start().await });
    Ok(start_with(runner, poll, changes, status, follow_osh).await)
}

pub(crate) fn create_private_dir(dir: &Path) -> io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
}

/// The part of [`start`] that does not touch the network: resume, mark running, spawn
/// the loop. The board can then hand answers to the runner and follow its jobs' events
/// (every `FOLLOW_EVERY`, only while someone watches) through `follow_osh`, a client of
/// their own, never the runner's; the runner's saves of exec output read through it too.
pub async fn start_with<T: OshTransport, F: OshTransport>(
    runner: Runner<T>,
    poll: Duration,
    changes: broadcast::Sender<()>,
    status: RunnerStatus,
    follow_osh: OshClient<F>,
) -> JoinHandle<()> {
    let mut rx = changes.subscribe();
    drop(changes);
    // Saves of exec jobs' output read through the followers' client too, never the
    // runner's (prompt steps' session-file slices use the runner's `SessionCtl`); set
    // before `resume`, which can start a save.
    let follow_osh = Arc::new(follow_osh);
    runner.set_save_osh(follow_osh.clone());
    runner.resume().await;
    let answering = runner.clone();
    status.set_answerer(Some(Arc::new(move |id, text| {
        let r = answering.clone();
        Box::pin(async move { r.answer(&id, &text).await })
    })));
    let messaging = runner.clone();
    status.set_messenger(Some(Arc::new(move |id, m| {
        let r = messaging.clone();
        Box::pin(async move { r.message(&id, m).await })
    })));
    let handing = runner.clone();
    status.set_hand_backer(Some(Arc::new(move |id| {
        let r = handing.clone();
        Box::pin(async move { r.hand_back(&id).await })
    })));
    let reading = runner.clone();
    status.set_turn_reader(Some(Arc::new(move |id| {
        let r = reading.clone();
        Box::pin(async move { r.turn(&id).await })
    })));
    let switching = runner.clone();
    status.set_ask_before_setter(Some(Arc::new(move |id, on| {
        let r = switching.clone();
        Box::pin(async move { r.set_ask_before(&id, on).await })
    })));
    let attaching = runner.clone();
    status.set_sessioner(Some(Arc::new(move |id, start| {
        let r = attaching.clone();
        Box::pin(async move { r.ensure_session_with(&id, start).await })
    })));
    let pasting = runner.clone();
    status.set_pane_imager(Some(Arc::new(move |id, image| {
        let r = pasting.clone();
        Box::pin(async move { r.pane_image(&id, image).await })
    })));
    let removing = runner.clone();
    status.set_project_teardown(Some(Arc::new(move |t| {
        let r = removing.clone();
        Box::pin(async move {
            match t {
                Teardown::Stop { project } => r.stop_project(&project, PROJECT_STOP_WAIT).await,
                Teardown::Sandbox {
                    project,
                    sandbox,
                    shared,
                    tickets,
                } => r.clear_sandbox(&project, &sandbox, shared, &tickets).await,
                Teardown::Forget {
                    project,
                    sandbox,
                    shared,
                } => r.forget_project(&project, &sandbox, shared).await,
            }
        })
    })));
    let imaging = runner.clone();
    status.set_image_flow(Some(Arc::new(move |call| {
        let r = imaging.clone();
        Box::pin(async move {
            match call {
                ImageCall::Preview { project } => r.image_preview(&project).await.and_then(|p| {
                    serde_json::to_value(p).map_err(|e| ImageFail::Invalid(e.to_string()))
                }),
                ImageCall::Confirm {
                    project,
                    code,
                    answer,
                } => r.image_confirm(&project, &code, &answer).await,
            }
        })
    })));
    let checking = runner.clone();
    status.set_token_checker(Some(Arc::new(move |p| {
        let r = checking.clone();
        Box::pin(async move { r.recheck_claude_token(&p).await })
    })));
    let storing = runner.clone();
    status.set_token_storer(Some(Arc::new(move |p, token, unchecked| {
        let r = storing.clone();
        Box::pin(async move { r.store_claude_token(&p, &token, unchecked).await })
    })));
    let followers = Followers::new(follow_osh, FOLLOW_EVERY);
    status.set_live(Some(Arc::new(move |job| followers.subscribe(&job))));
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
    fn extras_default_has_no_agent_setup() {
        assert!(RunnerExtras::default().agent_setup.is_none());
    }

    #[test]
    fn shares_leave_a_home_under_a_folder_osh_refuses() {
        let user = Path::new("/Users/me");
        assert_eq!(
            shares_dir_for(Path::new("/Users/me/.config/millhouse"), Some(user)),
            PathBuf::from("/Users/me/.millhouse/shares")
        );
        assert_eq!(
            shares_dir_for(Path::new("/Users/me/Library/millhouse"), Some(user)),
            PathBuf::from("/Users/me/.millhouse/shares")
        );
        // A home osh shares from stays where it is.
        assert_eq!(
            shares_dir_for(Path::new("/Users/me/mh"), Some(user)),
            PathBuf::from("/Users/me/mh/shares")
        );
        assert_eq!(
            shares_dir_for(Path::new("/Users/me/.config/millhouse"), None),
            PathBuf::from("/Users/me/.config/millhouse/shares")
        );
        // Outside $HOME (a test's temp home) nothing moves into the user's home.
        assert_eq!(
            shares_dir_for(Path::new("/var/folders/x/home"), Some(user)),
            PathBuf::from("/var/folders/x/home/shares")
        );
    }

    #[test]
    fn osh_refusal_mirrors_its_share_rules() {
        let user = Some(Path::new("/Users/me"));
        assert!(osh_refuses_share(Path::new("/Users/me/.config/millhouse/shares"), user).is_some());
        assert!(osh_refuses_share(Path::new("/Users/me/.ssh/x"), user).is_some());
        assert!(osh_refuses_share(Path::new("/private/tmp/x"), user).is_some());
        assert!(osh_refuses_share(Path::new("/Users/me"), user).is_some());
        assert!(osh_refuses_share(Path::new("/Users/me/.millhouse/shares"), user).is_none());
        assert!(osh_refuses_share(Path::new("/Users/me/.configx/s"), user).is_none());
    }

    #[test]
    fn a_run_waits_for_a_sandbox_osh_still_creates_every_10_s_for_20_minutes() {
        let w = CreateWait::default();
        assert_eq!(w.poll, Duration::from_secs(10));
        assert_eq!(w.limit, Duration::from_secs(20 * 60));
    }

    fn with_history(lines: &[(&str, &str)]) -> Ticket {
        let mut t = Ticket::parse("T-1", "+++\ntitle = \"x\"\n+++\nd\n").unwrap();
        t.history = lines
            .iter()
            .map(|(actor, text)| crate::ticket::HistoryEntry {
                at: OffsetDateTime::UNIX_EPOCH,
                actor: actor.to_string(),
                text: text.to_string(),
            })
            .collect();
        t
    }

    #[test]
    fn needs_cleanup_follows_started_done_and_cleaned_entries() {
        const STARTED: (&str, &str) = ("runner", "set status queued → working: runner: started");
        const DONE: (&str, &str) = ("owner", "set status in_review → done");
        const CLEANED: (&str, &str) = ("runner", "comment: runner: cleaned up");
        // Never claimed by the runner (done by hand): nothing in a sandbox to clean.
        assert!(!needs_cleanup(&with_history(&[DONE])));
        assert!(needs_cleanup(&with_history(&[STARTED, DONE])));
        assert!(!needs_cleanup(&with_history(&[STARTED, DONE, CLEANED])));
        // Variants of the cleaned note count too.
        let sandbox_gone = ("runner", "comment: runner: cleaned up (sandbox gone)");
        assert!(!needs_cleanup(&with_history(&[
            STARTED,
            DONE,
            sandbox_gone
        ])));
        // Done again after a reopen: the earlier cleanup does not count.
        let reopen = ("owner", "set status done → backlog");
        let queue = ("owner", "set status backlog → queued");
        assert!(needs_cleanup(&with_history(&[
            STARTED, DONE, CLEANED, reopen, queue, STARTED, DONE
        ])));
        // A comment by the owner, or a note about "→ done", is not the runner's entry.
        let fake = ("owner", "comment: runner: cleaned up");
        assert!(needs_cleanup(&with_history(&[STARTED, DONE, fake])));
        let chatter = ("owner", "comment: moved → done soon");
        assert!(!needs_cleanup(&with_history(&[STARTED, chatter])));
    }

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
    fn screenshot_names_reject_control_characters() {
        assert!(screenshot_name_ok("Home.PNG"));
        assert!(!screenshot_name_ok("a\u{1b}[31m.png"));
        assert!(!screenshot_name_ok("a\r.png"));
        assert!(!screenshot_name_ok("a\n.png"));
        assert!(!screenshot_name_ok("a\0.png"));
    }

    #[test]
    fn sandbox_name_is_per_project_and_context() {
        assert_eq!(
            sandbox_name(Context::Personal, "millhouse"),
            "mh-p-millhouse"
        );
        assert_eq!(sandbox_name(Context::Work, "millhouse"), "mh-w-millhouse");
        assert_eq!(
            sandbox_name(Context::Personal, "My_App.v2"),
            "mh-p-my-app-v2"
        );
    }

    #[test]
    fn long_names_with_same_start_differ() {
        let a = sandbox_name(Context::Personal, "elyria-admin-dashboard");
        let b = sandbox_name(Context::Personal, "elyria-admin-backend");
        assert_ne!(a, b);
        for n in [&a, &b] {
            assert!(n.len() <= SANDBOX_NAME_MAX, "{n}");
            assert!(n.starts_with("mh-p-elyria-ad-"), "{n}");
        }
        assert_eq!(a, sandbox_name(Context::Personal, "elyria-admin-dashboard")); // stable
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

    #[test]
    fn claude_pause_doubles_once_per_pause_up_to_an_hour() {
        let t0 = Instant::now();
        let wall = OffsetDateTime::UNIX_EPOCH;
        let s = Duration::from_secs(1);
        let mut p = ClaudePause::new(t0, wall);
        assert_eq!(
            (p.until, p.wall_until),
            (t0 + PAUSE_FIRST, wall + PAUSE_FIRST)
        );
        // A step that started before the pause began: the same pause.
        p.hit(t0 - s, t0 + s, wall);
        assert_eq!(
            (p.until, p.began, p.last_hit),
            (t0 + PAUSE_FIRST, t0, t0 + s)
        );
        // Started after it began: doubled, from now.
        let t1 = t0 + PAUSE_FIRST + s;
        p.hit(t1 - s, t1, wall);
        assert_eq!((p.until, p.began), (t1 + 2 * PAUSE_FIRST, t1));
        let mut t = t1;
        for _ in 0..5 {
            p.hit(t + s, t + 2 * s, wall);
            t += 2 * s;
        }
        assert_eq!(p.until - p.began, PAUSE_MAX);
        // An old step's hit once the pause is over begins it again at its length.
        let late = p.until + s;
        p.hit(p.began - s, late, wall);
        assert_eq!((p.until, p.began), (late + PAUSE_MAX, late));
        assert!(p.active(late) && !p.active(late + PAUSE_MAX));
    }

    #[test]
    fn hh_mm_is_utc() {
        let t = time::macros::datetime!(2026-11-20 14:05:59 +02:00);
        assert_eq!(hh_mm(t), "12:05");
    }
}
