//! A simulation of the tickets' Claude sessions in the sandbox, for tests (also used by
//! `tests/`). It mirrors `sandbox/mh.py`: the control files, the hooks' events and their
//! order, the `/next` body, and `mh.py slice`.

use super::{OshError, osh_output_reply};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Mutex;

/// mh.py's `ANSWER_MAX_CHARS`.
const ANSWER_MAX_CHARS: usize = 4000;

/// What the simulated Claude does in a turn that has a step to work on: the report it
/// makes through the reporter tools.
#[doc(hidden)]
#[derive(Debug, Clone, PartialEq)]
pub enum AutoReply {
    /// `step_done` with `result: pass` (and the pull request, when given).
    Done(Option<String>),
    /// `step_done` with `result: fail` and this summary.
    Fail(String),
    /// `step_stuck` with this reason.
    Stuck(String),
    /// `ask_owner` with this question.
    Ask(String),
    /// The turn never ends (a step that runs for a long time): no report, no stop.
    Hang,
    /// The turn ends with an API error (`StopFailure`, which replaces the stop): mh.py
    /// `hook_stop_failure` writes `api_error` with this object.
    ApiError(Value),
    /// No report: the Stop hook nudges once, then the second stop is let through.
    Silent,
    /// The owner types into the turn first (mh.py `hook_prompt`: the `steering` marker and
    /// `prompt{steering:true}`), then Claude makes this report.
    Steered(Box<AutoReply>),
}

/// One ticket: its event file, the tail job following it, and the control files.
#[derive(Default)]
struct SimTicket {
    alive: bool,
    /// `events.jsonl`.
    file: Vec<u8>,
    /// The stdout of the running tail job (`events-<ticket>`), when one runs. Like
    /// `tail -F`, it keeps what it printed when the file is removed and goes on with
    /// the new file.
    tail: Option<Vec<u8>>,
    auto: Option<AutoReply>,
    /// One-shot replies, used in order before `auto`.
    replies: std::collections::VecDeque<AutoReply>,
    /// The next start prints `started` but the session dies before its first hook.
    die_at_start: bool,
    /// Every start says `session_start`, then the session dies before its first prompt.
    die_after_start: bool,
    /// The tail's next reads find nothing new (slow osh output), this many times.
    lag_reads: usize,
    /// The arguments of every start (after `sh -c <script> sh`), in order.
    starts: Vec<Vec<String>>,
    typed: Vec<String>,
    controls: Vec<Value>,
    // The control files under `session/`.
    next: Option<Value>,
    hold: bool,
    steering: bool,
    step: Option<String>,
    kind: Option<String>,
    reported: Option<String>,
    nudged: Option<String>,
    asked: Option<String>,
    /// A turn reported and has not stopped yet: Claude stops a moment after a report,
    /// so the server can write `next.json` first (the Stop-hook hand-over).
    stop_due: bool,
    session: Vec<u8>,
    /// Appended to the session file right after the next one-byte `slice` of it (a size
    /// probe): what the next step writes while a save waits to run.
    grow_after_probe: Option<Vec<u8>>,
    /// The sub-agent transcripts beside the session file, by file name.
    subagents: std::collections::BTreeMap<String, Vec<u8>>,
    /// Typed texts whose prompt hook has not run yet ([`SessionSim::defer_typing`]).
    deferred: Option<Vec<String>>,
    /// Run at the next `tmux has-session` probe of the ticket, before it is answered.
    on_probe: Option<Box<dyn FnOnce() + Send>>,
    /// How many times the start script ran, alive or not.
    start_calls: usize,
    /// After this many more probes, someone else starts the session with this UUID.
    start_after: Option<(usize, String)>,
    /// `session/reporter`: what the session's reporter server wrote when it started
    /// (mh.py `REPORTER_VERSION`), `None` for a reporter that writes none.
    reporter: Option<String>,
    /// How many times `tmux kill-session` ended the session.
    kills: usize,
    /// Control ops that fail (exit 1, nothing changed) ([`SessionSim::fail_control`]).
    fail_controls: Vec<String>,
}

fn now() -> String {
    use time::format_description::well_known::Rfc3339;
    time::OffsetDateTime::now_utc()
        .replace_nanosecond(0)
        .ok()
        .and_then(|t| t.format(&Rfc3339).ok())
        .unwrap_or_default()
}

/// What mh.py's reporter server writes to `session/reporter` when it starts.
fn current_reporter() -> String {
    format!("{}\n", crate::session_ctl::REPORTER_VERSION)
}

fn is_next_command(s: &str) -> bool {
    let s = s.trim();
    s == crate::session_ctl::NEXT_COMMAND || s == crate::session_ctl::NEXT_COMMAND_PLUGIN
}

impl SimTicket {
    fn append(&mut self, line: &[u8]) {
        self.file.extend_from_slice(line);
        if let Some(t) = &mut self.tail {
            t.extend_from_slice(line);
        }
    }

    /// mh.py `emit`: one event line with `v` and `at`.
    fn emit(&mut self, kind: &str, fields: Value) {
        let mut line = json!({"v": 1, "at": now(), "kind": kind});
        if let (Some(l), Value::Object(f)) = (line.as_object_mut(), fields) {
            l.extend(f);
        }
        let mut b = serde_json::to_vec(&line).unwrap_or_default();
        b.push(b'\n');
        self.append(&b);
    }

    /// mh.py `give`: the waiting step becomes current.
    fn give(&mut self, next: Value) {
        let step = next["step"].as_str().unwrap_or_default().to_string();
        self.step = Some(step.clone());
        self.kind = next["kind"].as_str().map(String::from);
        (self.reported, self.nudged, self.asked, self.next) = (None, None, None, None);
        self.emit("given", json!({"step": step}));
    }

    /// The report Claude makes for the current step; whether it made one.
    fn report(&mut self) -> bool {
        let Some(step) = self.step.clone() else {
            return false;
        };
        let reply = self.replies.pop_front().or_else(|| self.auto.clone());
        match reply.unwrap_or(AutoReply::Silent) {
            AutoReply::Done(pr) => {
                let mut f = json!({"step": step, "result": "pass", "summary": "done"});
                if let Some(u) = pr {
                    f["pr_url"] = json!(u);
                }
                self.emit("step_done", f);
                self.reported = Some(step);
            }
            AutoReply::Fail(s) => {
                self.emit(
                    "step_done",
                    json!({"step": step, "result": "fail", "summary": s}),
                );
                self.reported = Some(step);
            }
            AutoReply::Stuck(r) => {
                self.emit("step_stuck", json!({"step": step, "reason": r}));
                self.reported = Some(step);
            }
            AutoReply::Ask(q) => {
                self.emit("ask_owner", json!({"step": step, "question": q}));
                self.asked = Some(step);
            }
            AutoReply::Silent | AutoReply::Hang | AutoReply::ApiError(_) => return false,
            AutoReply::Steered(then) => {
                self.steering = true;
                self.emit("prompt", json!({"steering": true, "answer": false}));
                self.replies.push_front(*then);
                return self.report();
            }
        }
        true
    }

    /// One turn of Claude's: when `work`, it works on the current step (the auto reply).
    /// A turn that reported stops later ([`Self::fire`]); any other stops at once.
    fn turn(&mut self, work: bool) {
        if work {
            // A reply of the turn's own is used up by it; the standing one stays.
            let reply = self.replies.front().or(self.auto.as_ref()).cloned();
            if matches!(reply, Some(AutoReply::Hang | AutoReply::ApiError(_))) {
                if !self.replies.is_empty() {
                    self.replies.pop_front();
                }
                if let Some(AutoReply::ApiError(error)) = reply {
                    self.emit("api_error", json!({"error": error}));
                }
                return;
            }
        }
        if work && self.report() {
            self.stop_due = true;
        } else {
            self.stop();
        }
    }

    /// The stop of a turn that reported, when it is due.
    fn fire(&mut self) {
        if std::mem::take(&mut self.stop_due) {
            self.stop();
        }
    }

    /// mh.py `hook_stop`, and the turn a block starts.
    fn stop(&mut self) {
        self.stop_due = false;
        let Some(step) = self.step.clone() else {
            // Ruling C14: no step, but the stop is told.
            self.emit(
                "stop",
                json!({"reported": false, "nudged": false, "blocked": false}),
            );
            return;
        };
        let reported = self.reported.as_ref() == Some(&step);
        if self.steering || self.asked.as_ref() == Some(&step) {
            self.emit(
                "stop",
                json!({"reported": reported, "nudged": false, "blocked": false}),
            );
            return;
        }
        if reported {
            let next = if self.hold { None } else { self.next.take() };
            self.emit(
                "stop",
                json!({"reported": true, "nudged": false, "blocked": next.is_some()}),
            );
            if let Some(n) = next {
                self.give(n);
                self.turn(true);
            }
            return;
        }
        if self.nudged.as_ref() == Some(&step) {
            self.emit(
                "stop",
                json!({"reported": false, "nudged": true, "blocked": false}),
            );
            return;
        }
        self.nudged = Some(step);
        self.emit(
            "stop",
            json!({"reported": false, "nudged": false, "blocked": true}),
        );
        self.turn(true);
    }

    /// A prompt submitted to the session: mh.py `hook_prompt`, then the turn (for
    /// `NEXT_COMMAND`, the `/next` body first: mh.py `cmd_next`).
    fn prompt(&mut self, text: &str) {
        if is_next_command(text) {
            self.emit("prompt", json!({"steering": false, "answer": false}));
            self.steering = false;
            match self.next.take() {
                Some(n) => {
                    self.give(n);
                    self.emit("handed_back", json!({}));
                    self.turn(true);
                }
                None => {
                    self.emit("handed_back", json!({}));
                    // mh.py `CARRY_ON`: handed back mid-step, Claude goes on with it.
                    let mid_step = self.step.as_ref().is_some_and(|s| {
                        self.reported.as_ref() != Some(s) && self.asked.as_ref() != Some(s)
                    });
                    self.turn(mid_step);
                }
            }
        } else if text.starts_with("<task-notification>") {
            self.emit("prompt", json!({"steering": false, "answer": false}));
            self.turn(false);
        } else if self.asked.take().is_some() {
            let cut: String = text.chars().take(ANSWER_MAX_CHARS).collect();
            self.emit(
                "prompt",
                json!({"steering": false, "answer": true, "text": cut}),
            );
            self.turn(true);
        } else {
            self.steering = true;
            self.emit("prompt", json!({"steering": true, "answer": false}));
            self.turn(false);
        }
    }

    /// mh.py `slice` over `data` (the session file or the event file).
    fn slice(data: &[u8], offset: usize, max: usize) -> String {
        let (mut out, mut next) = (String::new(), offset);
        if offset < data.len() {
            for line in data[offset..].split_inclusive(|b| *b == b'\n') {
                if !line.ends_with(b"\n") || (!out.is_empty() && out.len() + line.len() > max) {
                    break;
                }
                out.push_str(&String::from_utf8_lossy(line));
                next += line.len();
            }
        }
        out.push_str(&format!(
            "{}\n",
            json!({"type": "millhouse_slice", "next": next, "size": data.len()})
        ));
        out
    }
}

/// The simulation itself. While `on`, it answers the session scripts (`START_SCRIPT`,
/// `TYPE_SCRIPT`, `CONTROL_SCRIPT`), the `tmux has-session` probe, `tmux kill-session`,
/// `mh.py slice` (of a session file, a sub-agent file, the event file or
/// `session/reporter`, which a start writes as the reporter server does), `mh.py files` and the event tail job (`events-<ticket>`); those calls are not recorded in
/// [`super::FakeTransport::calls`]. A new run's `prepare` removes the event file, as the
/// real one does. After [`SessionSim::transfers_on`] it also plays osh's transfer tools.
///
/// Events follow mh.py: a start emits `session_start`; a typed text (or a start's first
/// prompt) emits `prompt` with mh.py's steering and answer rules; `NEXT_COMMAND` gives the
/// waiting step (`given`, `handed_back`); in a turn with a step to work on, the
/// [`AutoReply`] is made. A turn that reported stops a moment later: at the next control
/// change, typed text, [`SessionSim::finish`], or tail read that starts at the end of the
/// output. So a `Control::Next` written after the report is handed over by the Stop hook
/// (`stop{blocked:true}`, `given`, the reply), as in the sandbox.
#[doc(hidden)]
#[derive(Default)]
pub struct SessionSim {
    on: std::sync::atomic::AtomicBool,
    tickets: Mutex<HashMap<String, SimTicket>>,
    /// The reply of every ticket that has none of its own ([`SessionSim::auto_all`]).
    auto_all: Mutex<Option<AutoReply>>,
    /// While `Some`, every `sandbox_delete` is refused with this text.
    refuse_delete: Mutex<Option<String>>,
    /// While `Some`, every `sandbox_exec` fails as osh being unreachable (counted in `exec_failed`).
    fail_exec: Mutex<Option<String>>,
    /// How many `sandbox_exec` calls `fail_exec` failed.
    exec_failed: Mutex<usize>,
    /// The sandbox names deleted so far, in order.
    deleted: Mutex<Vec<String>>,
    /// The sandboxes whose tmux server was killed (`tmux kill-server`), in order.
    server_kills: Mutex<Vec<String>>,
    /// osh's transfers folder, while [`SessionSim::transfers_on`].
    transfers: Mutex<Transfers>,
}

/// osh's `sandbox_export`, `sandbox_import` and `transfer_remove` as the sim plays them:
/// the archives in osh's transfers folder, failures before the work and replies lost after it.
#[derive(Default)]
struct Transfers {
    on: bool,
    /// Archive path to (sandbox, manifest).
    archives: std::collections::BTreeMap<String, (String, String)>,
    made: usize,
    /// One-shot failures of a tool, used in order before it does anything.
    fail: HashMap<String, std::collections::VecDeque<OshError>>,
    /// How many replies of a tool are lost (osh unreachable) after it did its work.
    lose: HashMap<String, usize>,
    calls: Vec<(String, Value)>,
}

const TRANSFERS: &str = "/osh/transfers";

impl Transfers {
    fn call(&mut self, tool: &str, args: &Value) -> Result<Value, OshError> {
        self.calls.push((tool.to_string(), args.clone()));
        if let Some(e) = self.fail.get_mut(tool).and_then(|q| q.pop_front()) {
            return Err(e);
        }
        let name = args["name"].as_str().unwrap_or_default().to_string();
        let manifest = args["manifest"].as_str().unwrap_or_default().to_string();
        let r = match tool {
            "sandbox_export" => {
                self.made += 1;
                let archive = format!("{TRANSFERS}/{name}-{}.tar", self.made);
                let m = format!("{:064x}", self.made);
                self.archives
                    .insert(archive.clone(), (name.clone(), m.clone()));
                json!({"name": name, "archive": archive, "manifest": m, "files": 3,
                       "bytes": 1024, "workspace_in_home": true})
            }
            "sandbox_import" => {
                let archive = args["archive"].as_str().unwrap_or_default().to_string();
                let Some((_, m)) = self.archives.get(&archive) else {
                    return Err(OshError::Refused(format!(
                        "`archive` must be the path sandbox_export gave: a file directly in \
                         {TRANSFERS}"
                    )));
                };
                if *m != manifest {
                    return Err(OshError::Refused(format!(
                        "import into {name} failed: manifest differs: the archive on this \
                         computer is not the one exported; the archive is kept at {archive}"
                    )));
                }
                let remove = args["remove_archive"] == true;
                if remove {
                    self.archives.remove(&archive);
                }
                json!({"name": name, "manifest": manifest, "matched": true, "files": 3,
                       "archive_removed": remove})
            }
            "transfer_remove" => {
                let file = args["archive"].as_str().unwrap_or_default().to_string();
                if file.contains('/') || !file.starts_with(&format!("{name}-")) {
                    return Err(OshError::Refused(format!(
                        "`archive` must be the file name of an archive sandbox_export gave \
                         for {name}"
                    )));
                }
                let archive = format!("{TRANSFERS}/{file}");
                match self.archives.get(&archive) {
                    None => json!({"name": name, "archive": file, "removed": false,
                                   "note": "the archive is already gone"}),
                    Some((_, m)) if *m != manifest => {
                        return Err(OshError::Refused(format!(
                            "manifest differs: {archive} is not the archive exported; it is kept"
                        )));
                    }
                    Some(_) => {
                        self.archives.remove(&archive);
                        json!({"name": name, "archive": file, "removed": true})
                    }
                }
            }
            _ => unreachable!("not a transfer tool: {tool}"),
        };
        if let Some(n) = self.lose.get_mut(tool).filter(|n| **n > 0) {
            *n -= 1;
            return Err(OshError::Unreachable("connection dropped".into()));
        }
        Ok(r)
    }
}

fn exec_reply(code: i64, stdout: &str, stderr: &str) -> Result<Value, OshError> {
    Ok(json!({"exit_code": code, "stdout": stdout, "stderr": stderr}))
}

#[doc(hidden)]
impl SessionSim {
    pub fn on(&self) {
        self.on.store(true, std::sync::atomic::Ordering::SeqCst);
    }

    fn is_on(&self) -> bool {
        self.on.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// The sim keeps each ticket under its flat name (its folder and tmux session); a
    /// test may name it by its full name too.
    fn key(ticket: &str) -> String {
        ticket
            .parse::<crate::ticket_id::TicketId>()
            .map_or_else(|_| ticket.to_string(), |id| id.flat())
    }

    fn with<R>(&self, ticket: &str, f: impl FnOnce(&mut SimTicket) -> R) -> R {
        let all = self.auto_all.lock().unwrap().clone();
        let mut tickets = self.tickets.lock().unwrap();
        let t = tickets.entry(Self::key(ticket)).or_default();
        if t.auto.is_none() {
            t.auto = all;
        }
        f(t)
    }

    /// Appends `line` as given (one line, a newline added) to the ticket's event file.
    pub fn emit(&self, ticket: &str, line: Value) {
        let mut b = serde_json::to_vec(&line).unwrap_or_default();
        b.push(b'\n');
        self.with(ticket, |t| t.append(&b));
    }

    /// What the ticket's session does in every turn with a step to work on, from now on.
    pub fn auto(&self, ticket: &str, reply: AutoReply) {
        self.with(ticket, |t| t.auto = Some(reply));
    }

    /// What every ticket's session does that has no [`Self::auto`] of its own.
    pub fn auto_all(&self, reply: AutoReply) {
        *self.auto_all.lock().unwrap() = Some(reply);
    }

    /// One-shot replies for the ticket's next turns with a step to work on, in order;
    /// once they are used up, [`Self::auto`] answers again.
    pub fn replies(&self, ticket: &str, replies: Vec<AutoReply>) {
        self.with(ticket, |t| t.replies.extend(replies));
    }

    /// The ticket's next start prints `started`, but its session dies before any hook
    /// runs: no event, and `tmux has-session` finds nothing.
    pub fn die_at_start(&self, ticket: &str) {
        self.with(ticket, |t| t.die_at_start = true);
    }

    /// From now on, every start of the ticket's session says `session_start`, then the
    /// session dies before it takes its first prompt (a session that keeps crashing).
    pub fn die_after_every_start(&self, ticket: &str) {
        self.with(ticket, |t| t.die_after_start = true);
    }

    /// The next `reads` reads of the ticket's event tail find nothing new, though the
    /// file has more (osh slow to hand the job's output on).
    pub fn lag_tail(&self, ticket: &str, reads: usize) {
        self.with(ticket, |t| t.lag_reads = reads);
    }

    /// The arguments of every start of the ticket's session, after `sh -c <script> sh`:
    /// ticket, worktree, folder, UUID, `new` or `resume`, then Claude's extra arguments.
    pub fn starts(&self, ticket: &str) -> Vec<Vec<String>> {
        self.with(ticket, |t| t.starts.clone())
    }

    /// Claude stops now after its report, if it has not yet.
    pub fn finish(&self, ticket: &str) {
        self.with(ticket, SimTicket::fire);
    }

    /// The owner types `text` into the ticket's session (not one of [`Self::typed`]): the
    /// turn before stops, then mh.py's prompt rules apply, as for a typed text.
    pub fn owner_types(&self, ticket: &str, text: &str) {
        self.with(ticket, |t| {
            t.fire();
            t.prompt(text);
        });
    }

    /// Claude asks the owner in the turn under way (mh.py `ask_owner` on the current
    /// step: the `asked` marker and `ask_owner`), then stops (`hook_stop`).
    pub fn asks(&self, ticket: &str, question: &str) {
        self.with(ticket, |t| {
            if let Some(step) = t.step.clone() {
                t.emit("ask_owner", json!({"step": step, "question": question}));
                t.asked = Some(step);
            }
            t.stop();
        });
    }

    /// From now on, a text typed into the ticket's session is pasted but its prompt hook
    /// waits for [`Self::deliver_typed`]: Claude Code is slow to submit it.
    pub fn defer_typing(&self, ticket: &str) {
        self.with(ticket, |t| t.deferred = Some(Vec::new()));
    }

    /// The texts typed since [`Self::defer_typing`] are submitted now (mh.py's prompt rules
    /// and the turn), and typing is no longer deferred.
    pub fn deliver_typed(&self, ticket: &str) {
        self.with(ticket, |t| {
            for text in t.deferred.take().unwrap_or_default() {
                t.prompt(&text);
            }
        });
    }

    /// `f` runs at the next `tmux has-session` probe of the ticket's session, before the
    /// probe is answered: something that happens meanwhile, for tests.
    pub fn on_probe(&self, ticket: &str, f: impl FnOnce() + Send + 'static) {
        self.with(ticket, |t| t.on_probe = Some(Box::new(f)));
    }

    /// After `probes` more `tmux has-session` probes of the ticket, the session is started
    /// by someone else with `uuid` (see `start_meanwhile`), before that probe is answered.
    pub fn start_after_probes(&self, ticket: &str, probes: usize, uuid: &str) {
        self.with(ticket, |t| t.start_after = Some((probes, uuid.to_string())));
    }

    /// The ticket's session is started by someone else (a client attaching) with `uuid`: it
    /// is alive and says `session_start`, but no start is recorded in `starts`.
    pub fn start_meanwhile(&self, ticket: &str, uuid: &str) {
        let ticket = Self::key(ticket);
        self.with(&ticket, |t| {
            t.alive = true;
            t.reporter = Some(current_reporter());
            t.emit(
                "session_start",
                json!({
                    "session_id": uuid,
                    "transcript": format!("/sandbox/.claude/projects/-sandbox-tickets-{ticket}-repo/{uuid}.jsonl"),
                    "source": "startup",
                }),
            );
        });
    }

    /// How many times the start script ran for the ticket, finding it alive or not.
    pub fn start_calls(&self, ticket: &str) -> usize {
        self.with(ticket, |t| t.start_calls)
    }

    /// Every text typed into the ticket's session, in order.
    pub fn typed(&self, ticket: &str) -> Vec<String> {
        self.with(ticket, |t| t.typed.clone())
    }

    /// Every control change, in order: `{"op": "next", "step", "kind", "prompt"}`,
    /// `{"op": "ask", "step"}`, `{"op": "hold" | "release" | "steer" | "unsteer" | "unask" |
    /// "reset"}`.
    pub fn controls(&self, ticket: &str) -> Vec<Value> {
        self.with(ticket, |t| t.controls.clone())
    }

    /// The ticket's live session runs a reporter that wrote `version` (`None`: one that
    /// writes none) when it started: a session from before an upgrade.
    pub fn reporter(&self, ticket: &str, version: Option<&str>) {
        self.with(ticket, |t| t.reporter = version.map(|v| format!("{v}\n")));
    }

    /// From now on, the control op `op` (`ask`, `unask`...) of the ticket fails with exit 1
    /// and changes nothing.
    pub fn fail_control(&self, ticket: &str, op: &str) {
        self.with(ticket, |t| t.fail_controls.push(op.to_string()));
    }

    /// While `msg` is `Some`, every `sandbox_delete` answers `OshError::Refused(msg)`.
    pub fn refuse_delete(&self, msg: Option<&str>) {
        *self.refuse_delete.lock().unwrap() = msg.map(String::from);
    }

    /// While `msg` is `Some`, every `sandbox_exec` answers `OshError::Unreachable(msg)`.
    pub fn fail_exec(&self, msg: Option<&str>) {
        *self.fail_exec.lock().unwrap() = msg.map(String::from);
    }

    /// How many `sandbox_exec` calls [`Self::fail_exec`] failed.
    pub fn exec_failed(&self) -> usize {
        *self.exec_failed.lock().unwrap()
    }

    /// The sandbox names deleted so far, in order.
    pub fn deleted(&self) -> Vec<String> {
        self.deleted.lock().unwrap().clone()
    }

    /// The sandboxes whose tmux server was killed (every session in them ended), in order.
    pub fn server_kills(&self) -> Vec<String> {
        self.server_kills.lock().unwrap().clone()
    }

    /// From now on the sim plays osh's transfer tools (`sandbox_export`, `sandbox_import`,
    /// `transfer_remove`) with its own transfers folder, in place of scripts: an export makes
    /// an archive `/osh/transfers/<name>-<n>.tar` (workspace in the home), an import checks
    /// it is there with its manifest (removing it with `remove_archive`), a removal checks
    /// the manifest and answers `removed: false` once it is gone.
    pub fn transfers_on(&self) {
        self.transfers.lock().unwrap().on = true;
    }

    /// The next call of transfer tool `tool` fails with `e` before it does anything (queued).
    pub fn fail_transfer(&self, tool: &str, e: OshError) {
        self.transfers
            .lock()
            .unwrap()
            .fail
            .entry(tool.to_string())
            .or_default()
            .push_back(e);
    }

    /// The next `n` replies of transfer tool `tool` are lost (osh unreachable) after it did
    /// its work.
    pub fn lose_transfer(&self, tool: &str, n: usize) {
        self.transfers
            .lock()
            .unwrap()
            .lose
            .insert(tool.to_string(), n);
    }

    /// The archives in the sim's transfers folder.
    pub fn archives(&self) -> Vec<String> {
        self.transfers
            .lock()
            .unwrap()
            .archives
            .keys()
            .cloned()
            .collect()
    }

    /// The transfer tool calls the sim answered, in order.
    pub fn transfer_calls(&self) -> Vec<(String, Value)> {
        self.transfers.lock().unwrap().calls.clone()
    }

    /// The flat names of the tickets the sim knows in sandbox `name` (either context).
    fn tickets_in(&self, name: &str) -> Vec<String> {
        let keys: Vec<String> = self.tickets.lock().unwrap().keys().cloned().collect();
        keys.into_iter()
            .filter(|key| {
                crate::ticket_id::TicketId::from_flat(key).is_some_and(|id| {
                    [
                        crate::ticket::Context::Personal,
                        crate::ticket::Context::Work,
                    ]
                    .into_iter()
                    .any(|c| crate::runner::sandbox_name(c, &id.project) == name)
                })
            })
            .collect()
    }

    /// How many times `tmux kill-session` ended the ticket's session.
    pub fn kills(&self, ticket: &str) -> usize {
        self.with(ticket, |t| t.kills)
    }

    /// The ticket's tmux session goes away (a sandbox restart), mid-turn or not.
    pub fn kill(&self, ticket: &str) {
        self.with(ticket, |t| (t.alive, t.stop_due) = (false, false));
    }

    /// The ticket's main session file (under `-sandbox-tickets-<id>-repo/`) is `lines`.
    pub fn session_file(&self, ticket: &str, lines: &[&str]) {
        self.with(ticket, |t| {
            t.session = lines
                .iter()
                .flat_map(|l| format!("{l}\n").into_bytes())
                .collect();
        });
    }

    /// The ticket's main session file is `text`, as it is (a last line may be partial).
    pub fn session_text(&self, ticket: &str, text: &str) {
        self.with(ticket, |t| t.session = text.as_bytes().to_vec());
    }

    /// Right after the next size probe of the main session file (a `slice` of one byte),
    /// `lines` are appended to it.
    pub fn grow_session_after_size_probe(&self, ticket: &str, lines: &[&str]) {
        let data = lines
            .iter()
            .flat_map(|l| format!("{l}\n").into_bytes())
            .collect();
        self.with(ticket, |t| t.grow_after_probe = Some(data));
    }

    /// The ticket's sub-agent transcript `name` (`agent-<id>.jsonl`, beside the main
    /// session file, under `<uuid>/subagents/`) is `lines`.
    pub fn subagent_file(&self, ticket: &str, name: &str, lines: &[&str]) {
        self.with(ticket, |t| {
            let data = lines
                .iter()
                .flat_map(|l| format!("{l}\n").into_bytes())
                .collect();
            t.subagents.insert(name.to_string(), data);
        });
    }

    /// Notes calls the sim does not answer but the sandbox would act on: a new run's
    /// `prepare` removes the ticket's event file.
    pub(super) fn observe(&self, tool: &str, args: &Value) {
        if !self.is_on() || tool != "sandbox_exec" {
            return;
        }
        let a = &args["argv"];
        let ticket = a[7]
            .as_str()
            .and_then(|d| d.strip_prefix("/sandbox/tickets/"));
        if a[2].as_str() == Some(crate::playbook::PREPARE_SCRIPT)
            && a[8].as_str() == Some("new")
            && let Some(ticket) = ticket
        {
            self.with(ticket, |t| t.file.clear());
        }
    }

    /// The sim's answer to a call it handles, `None` for any other call.
    pub(super) fn answer(&self, tool: &str, args: &Value) -> Option<Result<Value, OshError>> {
        use crate::session_ctl::{CONTROL_SCRIPT, MH_PATH, START_SCRIPT, TYPE_SCRIPT};
        if !self.is_on() {
            return None;
        }
        let events_job = || {
            args["job"]
                .as_str()
                .and_then(|j| j.strip_prefix("events-"))
                .map(String::from)
        };
        match tool {
            "job_output" => {
                let ticket = events_job()?;
                let at = |k: &str| args[k].as_u64().unwrap_or(0);
                let out = self.with(&ticket, |t| {
                    let tail = t.tail.clone().unwrap_or_default();
                    if t.lag_reads > 0 {
                        t.lag_reads -= 1;
                        let seen = (at("stdout_offset") as usize).min(tail.len());
                        return tail[..seen].to_vec();
                    }
                    if at("stdout_offset") >= tail.len() as u64 {
                        t.fire();
                    }
                    t.tail.clone().unwrap_or_default()
                });
                return Some(osh_output_reply(
                    &out,
                    at("stdout_offset"),
                    at("stderr_offset"),
                ));
            }
            "job_status" => {
                let ticket = events_job()?;
                let running = self.with(&ticket, |t| t.tail.is_some());
                let state = if running { "running" } else { "cancelled" };
                return Some(Ok(json!({"state": state})));
            }
            "job_cancel" => {
                let ticket = events_job()?;
                self.with(&ticket, |t| t.tail = None);
                return Some(Ok(json!({})));
            }
            "sandbox_export" | "sandbox_import" | "transfer_remove" => {
                let mut t = self.transfers.lock().unwrap();
                return t.on.then(|| t.call(tool, args));
            }
            "sandbox_delete" => {
                if let Some(m) = self.refuse_delete.lock().unwrap().clone() {
                    return Some(Err(OshError::Refused(m)));
                }
                let name = args["name"].as_str().unwrap_or("").to_string();
                for key in self.tickets_in(&name) {
                    self.with(&key, |t| {
                        t.alive = false;
                        t.tail = None;
                        t.stop_due = false;
                    });
                }
                let mut deleted = self.deleted.lock().unwrap();
                let first = !deleted.contains(&name);
                if first {
                    deleted.push(name.clone());
                }
                return Some(Ok(if first {
                    json!({"name": name, "deleted": true})
                } else {
                    json!({"name": name, "deleted": false, "already_gone": true})
                }));
            }
            "sandbox_exec" => {
                if let Some(m) = self.fail_exec.lock().unwrap().clone() {
                    *self.exec_failed.lock().unwrap() += 1;
                    return Some(Err(OshError::Unreachable(m)));
                }
            }
            _ => return None,
        }
        let argv: Vec<&str> = args["argv"]
            .as_array()?
            .iter()
            .map(|v| v.as_str().unwrap_or(""))
            .collect();
        match argv.as_slice() {
            ["tmux", "has-session", "-t", target] => {
                let ticket = target.strip_prefix('=')?;
                // Outside the sim's lock: the hook may act on the runner's state.
                if let Some(f) = self.with(ticket, |t| t.on_probe.take()) {
                    f();
                }
                let due = self.with(ticket, |t| match t.start_after.take() {
                    Some((0, uuid)) => Some(uuid),
                    Some((n, uuid)) => {
                        t.start_after = Some((n - 1, uuid));
                        None
                    }
                    None => None,
                });
                if let Some(uuid) = due {
                    self.start_meanwhile(ticket, &uuid);
                }
                let alive = self.with(ticket, |t| t.alive);
                Some(exec_reply(if alive { 0 } else { 1 }, "", ""))
            }
            ["tmux", "kill-server"] => {
                let name = args["name"].as_str().unwrap_or("").to_string();
                for key in self.tickets_in(&name) {
                    self.with(&key, |t| {
                        t.alive = false;
                        t.stop_due = false;
                    });
                }
                self.server_kills.lock().unwrap().push(name);
                Some(exec_reply(0, "", ""))
            }
            ["tmux", "kill-session", "-t", target] => {
                let ticket = target.strip_prefix('=')?;
                Some(self.with(ticket, |t| {
                    if !std::mem::take(&mut t.alive) {
                        return exec_reply(1, "", &format!("can't find session: {ticket}"));
                    }
                    t.stop_due = false;
                    t.kills += 1;
                    exec_reply(0, "", "")
                }))
            }
            ["tail", "-c", from, "-F", "--", path] => {
                let ticket = path
                    .strip_prefix("/sandbox/tickets/")?
                    .strip_suffix("/events.jsonl")?;
                let from: usize = from.strip_prefix('+')?.parse().ok()?;
                self.with(ticket, |t| {
                    let at = from.saturating_sub(1).min(t.file.len());
                    t.tail = Some(t.file[at..].to_vec());
                });
                Some(Ok(json!({"job": format!("events-{ticket}")})))
            }
            ["python3", mh, "slice", path, offset, max] if *mh == MH_PATH => {
                let (offset, max): (usize, usize) = (offset.parse().ok()?, max.parse().ok()?);
                let tickets = self.tickets.lock().unwrap();
                let events = |id: &str| *path == format!("/sandbox/tickets/{id}/events.jsonl");
                let reporter =
                    |id: &str| *path == format!("/sandbox/tickets/{id}/session/reporter");
                let dir = |id: &str| format!("/-sandbox-tickets-{id}-repo/");
                let session = |id: &str| {
                    let dir = dir(id);
                    path.find(&dir)
                        .is_some_and(|i| !path[i + dir.len()..].contains('/'))
                };
                let data = tickets.iter().find_map(|(id, t)| {
                    if events(id) {
                        Some(&t.file[..])
                    } else if reporter(id) {
                        t.reporter.as_ref().map(|r| r.as_bytes())
                    } else if session(id) {
                        Some(&t.session[..])
                    } else {
                        // `<uuid>/subagents/<name>` under the project folder.
                        let at = path.find(&dir(id))? + dir(id).len();
                        let (_, name) = path[at..].split_once("/subagents/")?;
                        t.subagents.get(name).map(|d| &d[..])
                    }
                });
                let out = SimTicket::slice(data.unwrap_or_default(), offset, max);
                let probed = (max == 1)
                    .then(|| tickets.keys().find(|id| session(id)).cloned())
                    .flatten();
                drop(tickets);
                if let Some(id) = probed {
                    self.with(&id, |t| {
                        if let Some(more) = t.grow_after_probe.take() {
                            t.session.extend(more);
                        }
                    });
                }
                Some(exec_reply(0, &out, ""))
            }
            ["python3", mh, "files", dir] if *mh == MH_PATH => {
                // mh.py `files`: `<name> <size>` of each file but the `.meta.json` ones.
                let tickets = self.tickets.lock().unwrap();
                let out: String = tickets
                    .iter()
                    .find_map(|(id, _)| {
                        let at = dir.find(&format!("/-sandbox-tickets-{id}-repo/"))?;
                        dir.ends_with("/subagents").then_some((id, at))
                    })
                    .map(|(id, _)| {
                        tickets[id]
                            .subagents
                            .iter()
                            .filter(|(n, _)| !n.ends_with(".meta.json"))
                            .map(|(n, d)| format!("{n} {}\n", d.len()))
                            .collect()
                    })
                    .unwrap_or_default();
                Some(exec_reply(0, &out, ""))
            }
            ["sh", "-c", script, "sh", rest @ ..] if *script == START_SCRIPT => {
                let (ticket, uuid, how) = (*rest.first()?, *rest.get(3)?, *rest.get(4)?);
                let mut extra = rest.get(5..).unwrap_or_default();
                let mut first = None;
                while let Some((head, tail)) = extra.split_first() {
                    if matches!(*head, "--model" | "--effort") && !tail.is_empty() {
                        extra = &tail[1..];
                    } else {
                        first = Some(*head);
                        extra = tail;
                    }
                }
                Some(self.with(ticket, |t| {
                    t.start_calls += 1;
                    if t.alive {
                        return exec_reply(0, "alive\n", "");
                    }
                    t.starts.push(rest.iter().map(|a| a.to_string()).collect());
                    if std::mem::take(&mut t.die_at_start) {
                        return exec_reply(0, "started\n", "");
                    }
                    t.alive = true;
                    t.reporter = Some(current_reporter());
                    let source = if how == "resume" { "resume" } else { "startup" };
                    t.emit(
                        "session_start",
                        json!({
                            "session_id": uuid,
                            "transcript": format!("/sandbox/.claude/projects/-sandbox-tickets-{ticket}-repo/{uuid}.jsonl"),
                            "source": source,
                        }),
                    );
                    if t.die_after_start {
                        (t.alive, t.stop_due) = (false, false);
                        return exec_reply(0, "started\n", "");
                    }
                    if let Some(p) = first {
                        t.prompt(p);
                    }
                    exec_reply(0, "started\n", "")
                }))
            }
            ["sh", "-c", script, "sh", ticket, _dir, text] if *script == TYPE_SCRIPT => {
                Some(self.with(ticket, |t| {
                    if !t.alive {
                        return exec_reply(1, "", &format!("can't find session: {ticket}"));
                    }
                    t.fire();
                    t.typed.push(text.to_string());
                    match &mut t.deferred {
                        Some(d) => d.push(text.to_string()),
                        None => t.prompt(text),
                    }
                    exec_reply(0, "", "")
                }))
            }
            ["sh", "-c", script, "sh", dir, op, data @ ..] if *script == CONTROL_SCRIPT => {
                let ticket = dir.strip_prefix("/sandbox/tickets/")?;
                Some(self.with(ticket, |t| {
                    // A run starts well after the last report: Claude has stopped by then.
                    if *op == "reset" {
                        t.fire();
                    }
                    if t.fail_controls.iter().any(|o| o == op) {
                        return exec_reply(1, "", &format!("control {op} failed"));
                    }
                    let mut rec = json!({"op": op});
                    match *op {
                        "next" => {
                            let v: Value = data
                                .first()
                                .and_then(|d| serde_json::from_str(d).ok())
                                .unwrap_or_default();
                            for k in ["step", "kind", "prompt"] {
                                rec[k] = v[k].clone();
                            }
                            t.next = Some(v);
                        }
                        "hold" => t.hold = true,
                        "release" => t.hold = false,
                        "steer" => t.steering = true,
                        "unsteer" => t.steering = false,
                        "ask" => {
                            rec["step"] = json!(data.first());
                            t.asked = data.first().map(|s| s.to_string());
                            t.reported = None;
                        }
                        "unask" => t.asked = None,
                        "reset" => {
                            (t.next, t.step, t.kind) = (None, None, None);
                            (t.reported, t.nudged, t.asked) = (None, None, None);
                            (t.hold, t.steering) = (false, false);
                        }
                        _ => {}
                    }
                    t.controls.push(rec);
                    // The `hold` marker is written just before `next.json`: the stop
                    // comes after both, so the Stop hook sees them together.
                    if !matches!(*op, "hold" | "release") {
                        t.fire();
                    }
                    exec_reply(0, "", "")
                }))
            }
            _ => None,
        }
    }
}
