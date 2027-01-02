//! Durable record of in-flight runner tickets, so a restart can resume them.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::future::Future;
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use tokio::sync::watch;

use crate::claude_login::{TokenHealth, TokenState};
use crate::follow::Subscription;
use crate::images::Sent;
use crate::playbook::SavedPlan;
use crate::pricing::Tally;
use crate::runner::{AnswerError, HandBack, HandBackError, MessageError};
use crate::session_events::SessionView;
use crate::ticket::Ticket;

/// One running ticket: where its sandbox is and how far it got.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RunRecord {
    pub ticket: String,
    pub sandbox: String,
    pub stage: String,
    pub job: Option<String>,
    /// The saved step list; absent in records written before playbooks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<SavedPlan>,
    /// The question the step at the saved index asked. Kept while the run waits for the
    /// answer, and with the resumed job's id until that job has been judged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asked: Option<Asked>,
    /// The run's interactive session, from its first prompt step on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionRun>,
}

/// How far a run has followed its ticket's session.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionRun {
    /// The session's UUID (the kept session's id).
    pub uuid: String,
    /// The event file's byte offset of the first line not applied to `view` yet.
    pub events_offset: u64,
    /// The osh job that tails the event file.
    pub tail_job: Option<String>,
    pub view: SessionView,
    /// The session file's size when the current step was given (0 before a
    /// `session_start` named the file).
    pub step_start: u64,
    /// Seconds the step's clock has run (not while the owner steers or a question is
    /// pending).
    pub step_secs: u64,
    /// The step's usage so far, sub-agents included.
    pub tally: Tally,
    /// How far each session file (the main one and each sub-agent's) is counted in
    /// `tally`: path to byte offset.
    #[serde(default)]
    pub tally_offsets: BTreeMap<String, u64>,
    /// The plan index `step_start`, `step_secs`, `tally` and `tally_offsets` belong to.
    #[serde(default)]
    pub counted_step: Option<usize>,
    /// The event-file offset `tail_job` started at: its output byte `n` is file byte
    /// `tail_from + n`.
    #[serde(default)]
    pub tail_from: u64,
    /// The Mac-only scan of each session file read into `tally` (see `mac_only`): path to
    /// its recent `Bash` uses. Reset with `tally_offsets`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub mac_scan: BTreeMap<String, crate::mac_only::Scan>,
}

/// A question a Claude step asked, and the owner's answer once given.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Asked {
    /// What asked. For an interactive record, the step ID (`playbook::step_id`) of the
    /// step whose `ask_owner` this is: a record at that step waits for the answer. For a
    /// headless one, the job that asked: a record whose job is this one waits for the
    /// answer; a record with another job follows that job, the resumed one.
    #[serde(default)]
    pub job: String,
    /// The Claude session that asked (an interactive one: the ticket's session); a
    /// headless one is resumed with the answer.
    pub session_id: String,
    pub text: String,
    #[serde(default)]
    pub choices: Vec<String>,
    #[serde(default)]
    pub answer: Option<String>,
    /// The session's total estimated cost so far: a resumed call reports the whole
    /// session's total, so only what it adds to this is counted.
    #[serde(default)]
    pub session_cost_usd: f64,
    /// Set when millhouse asked this itself, after the step ran this Mac-only command
    /// (see `mac_only`); `None` for the agent's own `ask_owner`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mac_only: Option<String>,
}

/// Shared, cheaply cloneable state file.
#[derive(Debug, Clone)]
pub struct RunnerState {
    inner: Arc<Inner>,
}

/// A Claude session kept after a run, so the owner can follow it up.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct KeptSession {
    /// The session UUID: millhouse's own, chosen at the ticket's first prompt step (a
    /// headless run's kept the id Claude gave).
    pub id: String,
    /// The step that ran it.
    pub step: String,
    pub cost_usd: f64,
    /// The session file, once a `session_start` named it.
    #[serde(default)]
    pub transcript: Option<String>,
    /// Claude made this session: a `session_start` named it (a headless run's always was).
    /// A UUID millhouse chose that never began is started anew under a fresh UUID, never
    /// `--resume`d and never given to `--session-id` again.
    #[serde(default = "yes")]
    pub started: bool,
}

fn yes() -> bool {
    true
}

/// A message the owner left for a ticket whose session cannot take it yet: held until the
/// session's next idle stop, or the first message of a pending follow-up run.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Queued {
    pub text: String,
    /// A sub-agent id the message is for.
    #[serde(default)]
    pub target: Option<String>,
    #[serde(with = "time::serde::rfc3339")]
    pub queued_at: OffsetDateTime,
    /// The images it carries, kept as files by the runner. Older state files have none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<ImageRef>,
}

impl Queued {
    /// Its text with a note of each image, as a comment about it says it.
    pub fn shown(&self) -> String {
        noted(&self.text, &self.images)
    }
}

/// `text` with a note of each image: `text [image: a.png 120 KB]`.
pub fn noted(text: &str, images: &[ImageRef]) -> String {
    let mut out = text.to_string();
    for i in images {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(&format!(
            "[image: {} {}]",
            i.name,
            crate::images::size_text(i.bytes)
        ));
    }
    out
}

/// An image of a message, kept as a file by the runner until the ticket is done or the
/// message is dropped. Clients see this, never the image's data.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImageRef {
    /// The kept file's name (`<n>.<ext>`, unique for the ticket).
    pub file: String,
    /// The name it is shown by.
    pub name: String,
    pub media_type: String,
    pub bytes: u64,
}

/// How queued messages are handled once the ticket can take them.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    /// A follow-up run gives the message to the session, then checks the result again.
    #[default]
    FollowUp,
    /// The message is only typed into the session, without a run (the name kept for API
    /// compatibility).
    Quick,
}

/// A message the owner sends to a ticket's agent.
#[derive(Debug, Clone, PartialEq)]
pub struct Message {
    pub text: String,
    /// How it is handled when no Claude step runs: a follow-up run, or only typed into the
    /// session.
    pub mode: Mode,
    /// A sub-agent id it is for, relayed by the main agent.
    pub agent: Option<String>,
    /// The images it carries, checked (see [`crate::images::check_images`]).
    pub images: Vec<crate::images::NewImage>,
}

/// A quick turn that was in flight when an older version saved the state: read, then
/// dropped on load (quick turns are typed into the session now).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QuickTurn {
    /// `None` while it is being started: osh may or may not have started the job.
    #[serde(default)]
    pub job: Option<String>,
    pub text: String,
    /// The messages typed into it after its first line, in order (read from an older file).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub typed: Vec<String>,
}

/// What the runner keeps about a ticket between runs.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TicketState {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<KeptSession>,
    /// The held messages and a pending follow-up's first one, oldest first; one comes off
    /// when it is typed or given.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub queue: Vec<Queued>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start: Option<Mode>,
    /// Read from a state file an older version wrote and dropped on load; never written.
    #[serde(default, skip_serializing)]
    pub quick: Option<QuickTurn>,
    /// "Ask before each step": every step is given with the `hold` marker (the Stop hook
    /// hands nothing over), the session is started bare and `/next` is never typed for
    /// it, so each step waits for the owner's `/next`.
    #[serde(default, skip_serializing_if = "is_false")]
    pub ask_before: bool,
}

fn is_false(b: &bool) -> bool {
    !*b
}

/// Everything the state file holds.
#[derive(Debug, Clone, Default)]
struct Data {
    runs: BTreeMap<String, RunRecord>,
    tickets: BTreeMap<String, TicketState>,
}

/// The file's shape: an object, or the bare list of records older versions wrote.
#[derive(Deserialize)]
#[serde(untagged)]
enum FileForm {
    Runs(Vec<RunRecord>),
    Object {
        #[serde(default)]
        runs: Vec<RunRecord>,
        #[serde(default)]
        tickets: BTreeMap<String, TicketState>,
    },
}

#[derive(Serialize)]
struct FileOut<'a> {
    runs: Vec<&'a RunRecord>,
    tickets: &'a BTreeMap<String, TicketState>,
}

#[derive(Debug)]
struct Inner {
    path: PathBuf,
    records: Mutex<Data>,
}

impl RunnerState {
    /// Load `path`. A missing file is an empty state; unreadable JSON is an error
    /// naming the path (resetting it would restart tickets twice).
    pub fn open(path: PathBuf) -> io::Result<Self> {
        let data = match fs::read_to_string(&path) {
            Ok(text) => {
                let form: FileForm = serde_json::from_str(&text).map_err(|e| {
                    io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!("corrupt runner state {}: {e}", path.display()),
                    )
                })?;
                let (runs, tickets) = match form {
                    FileForm::Runs(runs) => (runs, BTreeMap::new()),
                    FileForm::Object { runs, tickets } => (runs, tickets),
                };
                let mut tickets = tickets;
                for t in tickets.values_mut() {
                    t.quick = None;
                }
                tickets.retain(|_, t| *t != TicketState::default());
                Data {
                    runs: runs.into_iter().map(|r| (r.ticket.clone(), r)).collect(),
                    tickets,
                }
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => Data::default(),
            Err(e) => {
                return Err(io::Error::new(
                    e.kind(),
                    format!("cannot read runner state {}: {e}", path.display()),
                ));
            }
        };
        Ok(Self {
            inner: Arc::new(Inner {
                path,
                records: Mutex::new(data),
            }),
        })
    }

    pub fn get(&self, ticket: &str) -> Option<RunRecord> {
        self.lock().runs.get(ticket).cloned()
    }

    /// Insert or replace a record and persist before returning. On a write
    /// error the in-memory state is left unchanged.
    pub fn put(&self, r: RunRecord) -> io::Result<()> {
        let mut g = self.lock();
        let mut next = g.clone();
        next.runs.insert(r.ticket.clone(), r);
        self.persist(&next)?;
        *g = next;
        Ok(())
    }

    /// Drop a record (no-op if absent) and persist before returning.
    pub fn remove(&self, ticket: &str) -> io::Result<()> {
        let mut g = self.lock();
        let mut next = g.clone();
        if next.runs.remove(ticket).is_none() {
            return Ok(());
        }
        self.persist(&next)?;
        *g = next;
        Ok(())
    }

    pub fn all(&self) -> Vec<RunRecord> {
        self.lock().runs.values().cloned().collect()
    }

    /// The ticket's kept state; the default when it has none.
    pub fn ticket(&self, id: &str) -> TicketState {
        self.lock().tickets.get(id).cloned().unwrap_or_default()
    }

    /// Every ticket that has kept state.
    pub fn tickets(&self) -> Vec<(String, TicketState)> {
        self.lock()
            .tickets
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect()
    }

    /// Change a ticket's kept state and persist before returning. A state left equal to
    /// the default is dropped. On a write error the in-memory state is left unchanged.
    pub fn update_ticket(&self, id: &str, f: impl FnOnce(&mut TicketState)) -> io::Result<()> {
        let mut g = self.lock();
        let mut next = g.clone();
        let mut t = next.tickets.remove(id).unwrap_or_default();
        f(&mut t);
        if t != TicketState::default() {
            next.tickets.insert(id.to_string(), t);
        }
        self.persist(&next)?;
        *g = next;
        Ok(())
    }

    /// A ticket moved to another project: move its kept state under the new name,
    /// persisted once. Its run record is dropped: only a backlog ticket moves, and the
    /// runner refuses the move while a run of it is under way, so a record left is stale
    /// (its plan points at the old sandbox, folder and branch). The kept Claude session is
    /// dropped too: it belongs to the old project's sandbox, which is left as it is.
    pub fn rename_ticket(&self, from: &str, to: &str) -> io::Result<()> {
        let mut g = self.lock();
        let mut next = g.clone();
        let mut changed = next.runs.remove(from).is_some();
        if let Some(mut t) = next.tickets.remove(from) {
            t.session = None;
            if t != TicketState::default() {
                next.tickets.insert(to.to_string(), t);
            }
            changed = true;
        }
        if !changed {
            return Ok(());
        }
        self.persist(&next)?;
        *g = next;
        Ok(())
    }

    /// Drop every run record and kept ticket state of a ticket of `project` (by the parsed
    /// id, so no other project is touched), persisted once; nothing to drop writes nothing.
    /// Returns the dropped ids, sorted, each once. On a write error the in-memory state is
    /// left unchanged.
    pub fn remove_project(&self, project: &str) -> io::Result<Vec<String>> {
        let of_project = |id: &String| {
            id.parse::<crate::ticket_id::TicketId>()
                .is_ok_and(|t| t.project == project)
        };
        let mut g = self.lock();
        let dropped: BTreeSet<String> = g
            .runs
            .keys()
            .chain(g.tickets.keys())
            .filter(|id| of_project(id))
            .cloned()
            .collect();
        if dropped.is_empty() {
            return Ok(Vec::new());
        }
        let mut next = g.clone();
        next.runs.retain(|id, _| !dropped.contains(id));
        next.tickets.retain(|id, _| !dropped.contains(id));
        self.persist(&next)?;
        *g = next;
        Ok(dropped.into_iter().collect())
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Data> {
        self.inner.records.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Temp file (mode 0600) then rename, so readers never see a partial file.
    fn persist(&self, data: &Data) -> io::Result<()> {
        let path = &self.inner.path;
        let out = FileOut {
            runs: data.runs.values().collect(),
            tickets: &data.tickets,
        };
        let json = serde_json::to_string_pretty(&out).map_err(io::Error::other)?;
        let mut tmp_name = path.file_name().unwrap_or_default().to_os_string();
        tmp_name.push(".tmp");
        let tmp = path.with_file_name(tmp_name);
        let _ = fs::remove_file(&tmp);
        let mut f = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp)?;
        let r = f
            .write_all(json.as_bytes())
            .and_then(|()| f.sync_all())
            .and_then(|()| {
                drop(f);
                fs::rename(&tmp, path)
            });
        if r.is_err() {
            let _ = fs::remove_file(&tmp);
        }
        r
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::MetadataExt;

    fn rec(t: &str) -> RunRecord {
        RunRecord {
            ticket: t.into(),
            sandbox: format!("sb-{t}"),
            stage: "build".into(),
            job: Some("j1".into()),
            plan: None,
            asked: None,
            session: None,
        }
    }

    #[test]
    fn put_get_remove_round_trip_across_reopen() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("state.json");
        let s = RunnerState::open(p.clone()).unwrap();
        s.put(rec("a")).unwrap();
        s.put(rec("b")).unwrap();
        let s2 = RunnerState::open(p.clone()).unwrap();
        assert_eq!(s2.get("a"), Some(rec("a")));
        assert_eq!(s2.all().len(), 2);
        s2.remove("a").unwrap();
        let s3 = RunnerState::open(p).unwrap();
        assert_eq!(s3.get("a"), None);
        assert_eq!(s3.get("b"), Some(rec("b")));
    }

    #[test]
    fn rename_ticket_moves_the_state_and_drops_the_record_and_session() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("state.json");
        let s = RunnerState::open(p.clone()).unwrap();
        s.put(rec("a/T-0003")).unwrap();
        s.update_ticket("a/T-0003", |t| {
            t.session = Some(KeptSession {
                id: "u".into(),
                step: "s".into(),
                cost_usd: 0.0,
                transcript: None,
                started: true,
            });
            t.queue.push(Queued {
                text: "hi".into(),
                target: None,
                queued_at: OffsetDateTime::UNIX_EPOCH,
                images: vec![],
            });
        })
        .unwrap();
        s.rename_ticket("a/T-0003", "b/T-0001").unwrap();
        let s = RunnerState::open(p).unwrap();
        // A backlog ticket has no live run: a record left is stale and goes.
        assert_eq!(s.get("b/T-0001"), None);
        assert!(s.all().is_empty());
        let t = s.ticket("b/T-0001");
        assert_eq!(t.session, None);
        assert_eq!(t.queue.len(), 1);
        assert_eq!(s.get("a/T-0003"), None);
        assert_eq!(s.ticket("a/T-0003"), TicketState::default());
        assert_eq!(s.tickets().len(), 1);
    }

    #[test]
    fn step_2_records_still_load() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("state.json");
        std::fs::write(
            &p,
            r#"[{"ticket":"T-1","sandbox":"mh-p-t-1","stage":"agent","job":"j1"}]"#,
        )
        .unwrap();
        let r = RunnerState::open(p).unwrap().get("T-1").unwrap();
        assert_eq!(r.plan, None);
        assert_eq!(r.stage, "agent");
    }

    #[test]
    fn records_with_a_plan_round_trip_across_reopen() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("state.json");
        let mut r = rec("a");
        r.plan = Some(SavedPlan {
            steps: vec![],
            index: 1,
            attempt: 2,
            attempts: 3,
            project_dir: "/sandbox/p".into(),
            agent_prompt: "do it".into(),
            after: vec![],
            on_roadblock: vec![],
            last: vec![],
            pr_url: Some("https://x/pr/1".into()),
            started: "20261120T101010".into(),
            files: vec!["a.toml".into()],
            spent_usd: 1.5,
            run_max_usd: Some(10.0),
            agent_budget: Default::default(),
            hooks: true,
            ticket_dir: "/sandbox/tickets/a".into(),
            resumed: None,
            interactive: false,
            report: None,
        });
        RunnerState::open(p.clone())
            .unwrap()
            .put(r.clone())
            .unwrap();
        assert_eq!(RunnerState::open(p).unwrap().get("a"), Some(r));
    }

    #[test]
    fn records_with_a_question_round_trip_and_older_ones_load_without() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("state.json");
        let mut r = rec("a");
        r.asked = Some(Asked {
            job: "j1".into(),
            session_id: "s-1".into(),
            text: "Which database?".into(),
            choices: vec!["sqlite".into()],
            answer: Some("sqlite".into()),
            session_cost_usd: 0.4,
            mac_only: Some("xcodebuild".into()),
        });
        RunnerState::open(p.clone())
            .unwrap()
            .put(r.clone())
            .unwrap();
        assert_eq!(RunnerState::open(p.clone()).unwrap().get("a"), Some(r));
        let mut plain = rec("b");
        plain.asked = None;
        RunnerState::open(p.clone()).unwrap().put(plain).unwrap();
        let text = std::fs::read_to_string(&p).unwrap();
        assert_eq!(text.matches("\"asked\"").count(), 1, "{text}");
    }

    #[test]
    fn records_with_a_session_round_trip_and_older_ones_load_without() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("state.json");
        let mut r = rec("a");
        r.session = Some(SessionRun {
            uuid: "7d16c633-3ed5-4199-a350-1671f307ab35".into(),
            events_offset: 120,
            tail_job: Some("j-tail".into()),
            view: SessionView {
                given: Some("2".into()),
                idle: true,
                ..SessionView::default()
            },
            step_start: 4096,
            step_secs: 30,
            tally: Tally::default(),
            tally_offsets: BTreeMap::from([("/p/s.jsonl".to_string(), 77)]),
            counted_step: Some(3),
            tail_from: 100,
            mac_scan: BTreeMap::new(),
        });
        let state = RunnerState::open(p.clone()).unwrap();
        state.put(r.clone()).unwrap();
        state.put(rec("b")).unwrap();
        assert_eq!(RunnerState::open(p.clone()).unwrap().get("a"), Some(r));
        let text = std::fs::read_to_string(&p).unwrap();
        assert_eq!(text.matches("\"session\"").count(), 1, "{text}");
        // A kept session from before sessions has no transcript, was started by Claude,
        // and ask-before is off.
        let t: TicketState =
            serde_json::from_str(r#"{"session":{"id":"s-1","step":"agent","cost_usd":0.4}}"#)
                .unwrap();
        assert_eq!(t.session, Some(kept()));
        assert!(!t.ask_before);
        assert!(!serde_json::to_string(&t).unwrap().contains("ask_before"));
    }

    fn kept() -> KeptSession {
        KeptSession {
            id: "s-1".into(),
            step: "agent".into(),
            cost_usd: 0.4,
            transcript: None,
            started: true,
        }
    }

    #[test]
    fn ticket_state_round_trips_across_reopen() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("state.json");
        let s = RunnerState::open(p.clone()).unwrap();
        let q = Queued {
            text: "also this".into(),
            target: Some("a1".into()),
            queued_at: OffsetDateTime::from_unix_timestamp(1_800_000_000).unwrap(),
            images: vec![ImageRef {
                file: "1.png".into(),
                name: "shot.png".into(),
                media_type: "image/png".into(),
                bytes: 120_000,
            }],
        };
        s.update_ticket("T-1", |t| {
            t.session = Some(kept());
            t.queue.push(q.clone());
            t.start = Some(Mode::Quick);
        })
        .unwrap();
        let want = s.ticket("T-1");
        let s2 = RunnerState::open(p).unwrap();
        assert_eq!(s2.ticket("T-1"), want);
        assert_eq!(s2.ticket("T-1").session, Some(kept()));
        assert_eq!(s2.ticket("T-1").queue, vec![q]);
        assert_eq!(s2.ticket("T-2"), TicketState::default());
        assert!(s2.all().is_empty());
    }

    #[test]
    fn remove_project_drops_runs_and_kept_state_of_its_tickets() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("state.json");
        let s = RunnerState::open(p.clone()).unwrap();
        s.put(rec("bob/T-0001")).unwrap();
        s.put(rec("bobby/T-0001")).unwrap();
        s.update_ticket("bob/T-0001", |t| t.start = Some(Mode::Quick))
            .unwrap();
        s.update_ticket("bob/T-0002", |t| {
            t.queue.push(Queued {
                text: "later".into(),
                target: None,
                queued_at: OffsetDateTime::UNIX_EPOCH,
                images: vec![],
            })
        })
        .unwrap();
        assert_eq!(
            s.remove_project("bob").unwrap(),
            ["bob/T-0001", "bob/T-0002"]
        );
        let s2 = RunnerState::open(p.clone()).unwrap();
        assert_eq!(s2.all(), vec![rec("bobby/T-0001")]);
        assert_eq!(s2.ticket("bob/T-0002"), TicketState::default());
        assert_eq!(s2.ticket("bob/T-0001"), TicketState::default());
        let before = std::fs::metadata(&p).unwrap().modified().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));
        assert!(s2.remove_project("nope").unwrap().is_empty());
        assert_eq!(std::fs::metadata(&p).unwrap().modified().unwrap(), before);
    }

    #[test]
    fn an_array_state_file_still_loads() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("state.json");
        std::fs::write(&p, serde_json::to_string(&[rec("a")]).unwrap()).unwrap();
        let s = RunnerState::open(p.clone()).unwrap();
        assert_eq!(s.all(), vec![rec("a")]);
        assert!(s.tickets().is_empty());
        s.put(rec("b")).unwrap();
        let v: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&p).unwrap()).unwrap();
        assert!(v["runs"].is_array() && v["tickets"].is_object(), "{v}");
    }

    #[test]
    fn a_queued_message_saved_before_images_still_loads() {
        let q: Queued =
            serde_json::from_str(r#"{"text":"hi","queued_at":"2026-11-25T10:00:00Z"}"#).unwrap();
        assert!(q.images.is_empty());
        // None written for a message without images.
        assert!(!serde_json::to_string(&q).unwrap().contains("images"));
    }

    #[test]
    fn an_older_quick_turn_still_loads() {
        let q: QuickTurn = serde_json::from_str(r#"{"job":"j-q","text":"why X?"}"#).unwrap();
        assert_eq!(q.job.as_deref(), Some("j-q"));
        assert!(q.typed.is_empty());
    }

    #[test]
    fn a_quick_turn_in_an_older_state_file_is_dropped_on_load() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("state.json");
        std::fs::write(
            &p,
            r#"{"runs":[],"tickets":{
                "T-1":{"quick":{"job":"j-q","text":"why X?"}},
                "T-2":{"start":"quick","quick":{"text":"hm"}}}}"#,
        )
        .unwrap();
        let s = RunnerState::open(p.clone()).unwrap();
        // A ticket with nothing else to keep is gone; the other keeps what it had.
        assert_eq!(s.ticket("T-1"), TicketState::default());
        assert_eq!(s.ticket("T-2").quick, None);
        assert_eq!(s.ticket("T-2").start, Some(Mode::Quick));
        assert_eq!(s.tickets().len(), 1);
        // And it is never written again.
        s.update_ticket("T-3", |t| t.start = Some(Mode::FollowUp))
            .unwrap();
        let text = std::fs::read_to_string(&p).unwrap();
        assert!(
            !text.contains("quick\":{") && !text.contains("why X"),
            "{text}"
        );
    }

    #[test]
    fn an_empty_ticket_state_is_dropped() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("state.json");
        let s = RunnerState::open(p.clone()).unwrap();
        s.update_ticket("T-1", |t| t.session = Some(kept()))
            .unwrap();
        s.update_ticket("T-1", |t| t.session = None).unwrap();
        assert!(s.tickets().is_empty());
        let v: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&p).unwrap()).unwrap();
        assert_eq!(v["tickets"], serde_json::json!({}));
    }

    #[test]
    fn missing_file_is_empty() {
        let d = tempfile::tempdir().unwrap();
        let s = RunnerState::open(d.path().join("nope.json")).unwrap();
        assert!(s.all().is_empty());
    }

    #[test]
    fn corrupt_file_is_an_error_naming_the_path() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("state.json");
        std::fs::write(&p, "{not json").unwrap();
        let e = RunnerState::open(p.clone()).unwrap_err();
        assert!(e.to_string().contains(&p.display().to_string()), "{e}");
    }

    #[test]
    fn file_is_owner_only() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("state.json");
        let s = RunnerState::open(p.clone()).unwrap();
        s.put(rec("a")).unwrap();
        assert_eq!(std::fs::metadata(&p).unwrap().mode() & 0o777, 0o600);
    }

    #[test]
    fn concurrent_puts_do_not_lose_records() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("state.json");
        let s = RunnerState::open(p.clone()).unwrap();
        let hs: Vec<_> = (0..16)
            .map(|i| {
                let s = s.clone();
                std::thread::spawn(move || s.put(rec(&format!("t{i}"))).unwrap())
            })
            .collect();
        for h in hs {
            h.join().unwrap();
        }
        assert_eq!(s.all().len(), 16);
        assert_eq!(RunnerState::open(p).unwrap().all().len(), 16);
    }
}

/// Whether the ticket runner is working, and if not, why. Shared between the runner
/// (which sets it) and the board API (which reports it).
#[derive(Clone)]
pub struct RunnerStatus(
    Arc<RwLock<(bool, Option<String>)>>,
    Arc<RwLock<BTreeMap<String, StepProgress>>>,
    /// Claude usage-limit pauses: context name to the pause's end.
    Arc<RwLock<BTreeMap<String, OffsetDateTime>>>,
    /// How to hand the owner's answer to the running runner; unset while it is not running.
    Arc<RwLock<Option<Answerer>>>,
    /// How to follow a job's events; unset while the runner is not running.
    Arc<RwLock<Option<LiveSource>>>,
    /// Told each time a ticket's step progress is set or cleared.
    Arc<watch::Sender<()>>,
    /// Tickets the runner has queued for a run, admitted or running (a step or not).
    Arc<RwLock<BTreeSet<String>>>,
    /// How long a stream waits on a `working` ticket the runner has no run for.
    Arc<RwLock<Duration>>,
    /// Why a run waits before its first step (it has no step progress yet), per ticket.
    Arc<RwLock<BTreeMap<String, String>>>,
    /// How to hand the owner's message to a running agent; unset while the runner is not
    /// running.
    Arc<RwLock<Option<Messenger>>>,
    /// What the owner can do with each ticket's chat: session kept, messages queued.
    Arc<RwLock<BTreeMap<String, Chat>>>,
    /// How to hand a steered session back to the pipeline; unset while the runner is not
    /// running.
    Arc<RwLock<Option<HandBacker>>>,
    /// How to set a ticket's "ask before each step" switch; unset while the runner is not
    /// running.
    Arc<RwLock<Option<AskBeforeSetter>>>,
    /// How to make sure a ticket's tmux session is there to attach to; unset while the
    /// runner is not running.
    Arc<RwLock<Option<Sessioner>>>,
    /// How to put an image pasted into a ticket's session into its attachments share;
    /// unset while the runner is not running.
    Arc<RwLock<Option<PaneImager>>>,
    /// How to stop, clean or forget a project being removed; unset while the runner is not
    /// running.
    Arc<RwLock<Option<ProjectTeardown>>>,
    /// The health of each Claude provider's token (the agents' login), by provider name.
    Arc<RwLock<BTreeMap<String, TokenHealth>>>,
    /// How to check a provider's token now; unset while the runner is not running.
    Arc<RwLock<Option<TokenChecker>>>,
    /// How to store a pasted token as a provider's credential, then check it; unset while
    /// the runner is not running.
    Arc<RwLock<Option<TokenStorer>>>,
    /// The image flow's work per sandbox: running, or how the last one ended.
    Arc<RwLock<BTreeMap<String, ImageWork>>>,
    /// How to preview and confirm a project's image flow; unset while the runner is not
    /// running.
    Arc<RwLock<Option<ImageFlow>>>,
    /// How to read whether a ticket's agent is in a turn; unset while the runner is not
    /// running.
    Arc<RwLock<Option<TurnReader>>>,
);

/// The step an image flow's work is at (or ended at).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ImageStep {
    Build,
    /// `build and move`: stopping the sandbox's agents and closing its sessions.
    Park,
    /// `build and move`: archiving the sandbox's home on this computer.
    Export,
    Delete,
    /// `build and move`: creating the sandbox from the new image.
    Recreate,
    /// `build and move`: unpacking the archive into the new sandbox and checking it.
    Import,
    Write,
    /// `build and move`: starting the stopped agents again.
    Resume,
    Requeue,
    Done,
}

impl ImageStep {
    pub fn label(self) -> &'static str {
        match self {
            ImageStep::Build => "building the image",
            ImageStep::Park => "stopping the sandbox's agents",
            ImageStep::Export => "archiving the sandbox's home on this computer",
            ImageStep::Recreate => "creating the sandbox from the new image",
            ImageStep::Import => "unpacking the archive into the new sandbox",
            ImageStep::Resume => "starting the stopped agents again",
            ImageStep::Delete => "deleting the sandbox",
            ImageStep::Write => "writing the image into the project files",
            ImageStep::Requeue => "queuing the tickets that waited for it",
            ImageStep::Done => "done",
        }
    }
}

/// An image flow's work on one sandbox, as `list_projects` shows it on each of its projects.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ImageWork {
    pub sandbox: String,
    /// The owner's answer (`build`, `delete and recreate`).
    pub answer: String,
    /// The image's tag.
    pub image: String,
    pub step: ImageStep,
    /// Whether it is still going: while it is, no ticket of the sandbox starts.
    pub running: bool,
    /// Why it stopped, when it failed; nothing past the step it names was done.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// What the image flow is asked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImageCall {
    Preview {
        project: String,
    },
    Confirm {
        project: String,
        code: String,
        answer: String,
    },
}

/// Why the image flow refused or failed a call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImageFail {
    NotFound(String),
    Invalid(String),
    /// Something else is going on (a build, a removal, runs in the sandbox).
    Busy(String),
    Osh(String),
}

impl std::fmt::Display for ImageFail {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ImageFail::NotFound(m)
            | ImageFail::Invalid(m)
            | ImageFail::Busy(m)
            | ImageFail::Osh(m) => f.write_str(m),
        }
    }
}

pub type ImageFuture = Pin<Box<dyn Future<Output = Result<serde_json::Value, ImageFail>> + Send>>;
pub type ImageFlow = Arc<dyn Fn(ImageCall) -> ImageFuture + Send + Sync>;

/// A ticket's chat, as the board shows it.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Chat {
    /// Whether a Claude session is kept to follow up.
    pub session: bool,
    /// The kept session's id: the terminal app's `enter` in the live part attaches to the
    /// ticket's session (started again when gone). Left out when none is kept.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    pub queued: Vec<Queued>,
    pub start: Option<Mode>,
}

/// How long a live stream waits on a `working` ticket the runner has no run for.
pub const NO_RUN_LIMIT: Duration = Duration::from_secs(60);

/// What a running runner does with an answer: `(ticket id, answer text)`.
pub type AnswerFuture = Pin<Box<dyn Future<Output = Result<Ticket, AnswerError>> + Send>>;
pub type Answerer = Arc<dyn Fn(String, String) -> AnswerFuture + Send + Sync>;
/// What a running runner does with the owner's message to a ticket's agent:
/// `(ticket id, message)`.
pub type MessageFuture = Pin<Box<dyn Future<Output = Result<Sent, MessageError>> + Send>>;
pub type Messenger = Arc<dyn Fn(String, Message) -> MessageFuture + Send + Sync>;
/// What a running runner does when the owner hands ticket `id`'s session back.
pub type HandBackFuture = Pin<Box<dyn Future<Output = Result<HandBack, HandBackError>> + Send>>;
pub type HandBacker = Arc<dyn Fn(String) -> HandBackFuture + Send + Sync>;
/// Whether the agent of ticket `id` is in the middle of a turn, for a client that waits for
/// its end.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Turn {
    /// Its last turn ended, or its session is closed.
    pub idle: bool,
    /// The size of the session's event file: it grows with every prompt and every end of a
    /// turn, so a client can tell a turn that started after it looked.
    pub events: u64,
}
pub type TurnFuture = Pin<Box<dyn Future<Output = Result<Turn, HandBackError>> + Send>>;
pub type TurnReader = Arc<dyn Fn(String) -> TurnFuture + Send + Sync>;
/// What a running runner does with ticket `id`'s "ask before each step" switch:
/// `(ticket id, on)`.
pub type AskBeforeFuture = Pin<Box<dyn Future<Output = Result<(), HandBackError>> + Send>>;
pub type AskBeforeSetter = Arc<dyn Fn(String, bool) -> AskBeforeFuture + Send + Sync>;
/// What a running runner does when a client wants to attach to ticket `id`'s session: it
/// is started if gone (only when the `bool`, start, is true; else `HandBackError::Closed`),
/// and `(sandbox name, tmux session name)` is answered.
pub type SessionFuture =
    Pin<Box<dyn Future<Output = Result<(String, String), HandBackError>> + Send>>;
pub type Sessioner = Arc<dyn Fn(String, bool) -> SessionFuture + Send + Sync>;
/// What a running runner does with an image pasted into ticket `id`'s session: it is put
/// into the ticket's share folder and its path in the sandbox answered.
pub type PaneImageFuture =
    Pin<Box<dyn Future<Output = Result<String, crate::images::MessageError>> + Send>>;
pub type PaneImager = Arc<dyn Fn(String, crate::images::NewImage) -> PaneImageFuture + Send + Sync>;
/// A part of a project's removal the running runner does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Teardown {
    /// Stop every run of the project (`Runner::stop_project` with `PROJECT_STOP_WAIT`).
    Stop { project: String },
    /// Delete the project's sandbox, or, when `shared`, clean only its tickets and clone
    /// out of it (`Runner::clear_sandbox`).
    Sandbox {
        project: String,
        sandbox: String,
        shared: bool,
        tickets: Vec<String>,
    },
    /// Drop the runner's state and share files of the project (`Runner::forget_project`).
    Forget {
        project: String,
        sandbox: String,
        shared: bool,
    },
}
pub type TeardownFuture = Pin<Box<dyn Future<Output = Result<(), String>> + Send>>;
pub type ProjectTeardown = Arc<dyn Fn(Teardown) -> TeardownFuture + Send + Sync>;
/// What a running runner does to check provider `name`'s Claude token now (the smoke
/// test): the health it found.
pub type TokenCheckFuture = Pin<Box<dyn Future<Output = TokenHealth> + Send>>;
pub type TokenChecker = Arc<dyn Fn(String) -> TokenCheckFuture + Send + Sync>;
/// What a running runner does with a token pasted for provider `name`: pre-checked (unless
/// the owner chose to store it unchecked, the `bool`), stored with `osh mcp provider
/// update`, then checked (`Runner::store_claude_token`).
pub type TokenStoreFuture =
    Pin<Box<dyn Future<Output = Result<TokenHealth, crate::claude_login::TokenStoreError>> + Send>>;
pub type TokenStorer =
    Arc<dyn Fn(String, crate::claude_login::Pasted, bool) -> TokenStoreFuture + Send + Sync>;
/// Follow a job's events: `(job id, whether it is a Claude step's job)`.
pub type LiveSource = Arc<dyn Fn(String) -> Subscription + Send + Sync>;

impl Default for RunnerStatus {
    fn default() -> Self {
        RunnerStatus(
            Arc::new(RwLock::new((false, Some("not started".into())))),
            Arc::default(),
            Arc::default(),
            Arc::default(),
            Arc::default(),
            Arc::new(watch::Sender::new(())),
            Arc::default(),
            Arc::new(RwLock::new(NO_RUN_LIMIT)),
            Arc::default(),
            Arc::default(),
            Arc::default(),
            Arc::default(),
            Arc::default(),
            Arc::default(),
            Arc::default(),
            Arc::default(),
            Arc::default(),
            Arc::default(),
            Arc::default(),
            Arc::default(),
            Arc::default(),
            Arc::default(),
        )
    }
}

/// Why a ticket waits with no job running.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum WaitReason {
    /// For the owner's answer to a question.
    Question,
    /// For its context's Claude usage limit to lift.
    UsageLimit,
    /// For a free `max_concurrent` slot.
    Slot,
    /// For a new Claude token: the context's agents' token is not accepted.
    ClaudeToken,
}

impl WaitReason {
    pub fn as_str(self) -> &'static str {
        match self {
            WaitReason::Question => "question",
            WaitReason::UsageLimit => "usage_limit",
            WaitReason::Slot => "slot",
            WaitReason::ClaudeToken => "claude_token",
        }
    }
}

/// When one try of one step of the run began and ended (`index` is 1-based).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct StepTime {
    pub index: usize,
    pub attempt: u32,
    #[serde(with = "time::serde::rfc3339")]
    pub started_at: OffsetDateTime,
    /// `None` until the next step (or try) begins.
    #[serde(with = "time::serde::rfc3339::option")]
    pub ended_at: Option<OffsetDateTime>,
}

/// Where a ticket is in its step list (`index` is 1-based).
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct StepProgress {
    pub step: String,
    pub index: usize,
    pub total: usize,
    pub attempt: u32,
    /// Estimated dollars the run's Claude steps have used so far.
    pub spent_usd: f64,
    /// Set while the ticket waits for its project's context's Claude usage limit to lift.
    #[serde(with = "time::serde::rfc3339::option")]
    pub waiting_until: Option<OffsetDateTime>,
    /// Set while the ticket waits for the owner to answer this question.
    pub question: Option<String>,
    /// The step's osh job, once it is known; `None` while no job runs for it.
    pub job: Option<String>,
    /// The step is a Claude call (its job's stdout is Claude's event stream).
    pub claude: bool,
    /// Set while the ticket waits with no job running.
    pub waiting: Option<WaitReason>,
    /// What the step's first line is: its prompt, or the owner's message.
    #[serde(default)]
    pub first_line: crate::live::FirstLine,
    /// The owner is steering the ticket's session: the pipeline gives nothing new.
    pub steering: bool,
    /// The ticket's "ask before each step" switch is on: every step waits for `/next`.
    pub held: bool,
    /// The step's name while it waits for the owner's `/next` (steering or held).
    pub ready: Option<String>,
    /// The run's start stamp: the folder name of its saved transcripts. Empty when unknown.
    pub run_start: String,
    /// When each step try of this run began and ended.
    pub times: Vec<StepTime>,
}

/// The steering banner for a ticket's step progress: shown while the owner steers, or
/// while a step waits for `/next` because "ask before each step" is on.
pub fn steering_line(p: &StepProgress) -> Option<String> {
    match (&p.ready, p.steering, p.held) {
        (Some(name), true, _) => Some(format!(
            "◆ you're steering · step {} ready: {name}",
            p.index
        )),
        (None, true, _) => Some("◆ you're steering".into()),
        (Some(name), false, true) => Some(format!(
            "◆ step {} ready: {name} · /next to start it",
            p.index
        )),
        _ => None,
    }
}

impl RunnerStatus {
    pub fn set_step(&self, ticket: &str, p: StepProgress) {
        self.1
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .insert(ticket.to_string(), p);
        self.5.send_replace(());
    }

    pub fn clear_step(&self, ticket: &str) {
        self.1
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .remove(ticket);
        self.5.send_replace(());
    }

    /// Change ticket `ticket`'s step progress, if it has one.
    fn change_step(&self, ticket: &str, f: impl FnOnce(&mut StepProgress)) {
        if let Some(p) = self
            .1
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .get_mut(ticket)
        {
            f(p);
        }
        self.5.send_replace(());
    }

    /// Set ticket `ticket`'s steering part of its step progress, if it has one; watchers
    /// are told only of a change.
    pub fn set_steering(&self, ticket: &str, steering: bool, held: bool, ready: Option<String>) {
        let mut g = self.1.write().unwrap_or_else(|e| e.into_inner());
        let Some(p) = g.get_mut(ticket) else {
            return;
        };
        if (p.steering, p.held, &p.ready) == (steering, held, &ready) {
            return;
        }
        (p.steering, p.held, p.ready) = (steering, held, ready);
        drop(g);
        self.5.send_replace(());
    }

    /// Set ticket `ticket`'s "ask before each step" switch in its step progress, if it has
    /// one, right when the owner flips it (not only at the next step); watchers are told
    /// only of a change.
    pub fn set_held(&self, ticket: &str, held: bool) {
        let mut g = self.1.write().unwrap_or_else(|e| e.into_inner());
        let Some(p) = g.get_mut(ticket) else {
            return;
        };
        if p.held == held {
            return;
        }
        p.held = held;
        drop(g);
        self.5.send_replace(());
    }

    /// Record that ticket `ticket`'s run waits, before its first step, for `why` (shown as
    /// is). Told to live streams.
    pub fn set_pre_wait(&self, ticket: &str, why: &str) {
        self.8
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .insert(ticket.to_string(), why.to_string());
        self.5.send_replace(());
    }

    /// Ticket `ticket`'s run no longer waits before its first step.
    pub fn clear_pre_wait(&self, ticket: &str) {
        let gone = self
            .8
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .remove(ticket);
        if gone.is_some() {
            self.5.send_replace(());
        }
    }

    /// Why ticket `ticket`'s run waits before its first step, while it does.
    pub fn pre_wait_of(&self, ticket: &str) -> Option<String> {
        self.8
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(ticket)
            .cloned()
    }

    /// The runs waiting before their first step and why, sorted by ticket id.
    pub fn pre_waits(&self) -> Vec<(String, String)> {
        self.8
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect()
    }

    /// Record the job of ticket `ticket`'s current step; it no longer waits.
    pub fn set_job(&self, ticket: &str, job: &str) {
        self.change_step(ticket, |p| {
            p.job = Some(job.to_string());
            p.waiting = None;
        });
    }

    /// Record that ticket `ticket` waits, with no job running, for `why`.
    pub fn set_waiting(&self, ticket: &str, why: WaitReason) {
        self.change_step(ticket, |p| {
            p.job = None;
            p.waiting = Some(why);
        });
    }

    /// Record that the runner has (or no longer has) a run for `ticket`: queued,
    /// admitted or running. Told to live streams, which look again.
    pub fn set_active(&self, ticket: &str, on: bool) {
        let mut a = self.6.write().unwrap_or_else(|e| e.into_inner());
        if on {
            a.insert(ticket.to_string());
        } else {
            a.remove(ticket);
        }
        drop(a);
        self.5.send_replace(());
    }

    /// Whether the runner has a run for `ticket` (see `set_active`).
    pub fn is_active(&self, ticket: &str) -> bool {
        self.6
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .contains(ticket)
    }

    /// How long a stream waits on a `working` ticket with no run (60 s unless a test
    /// sets it shorter).
    pub fn no_run_limit(&self) -> Duration {
        *self.7.read().unwrap_or_else(|e| e.into_inner())
    }

    /// Test setter for `no_run_limit`; production keeps `NO_RUN_LIMIT`.
    pub fn set_no_run_limit(&self, d: Duration) {
        *self.7.write().unwrap_or_else(|e| e.into_inner()) = d;
    }

    /// Ticket `ticket`'s step progress; `None` while it has no run.
    pub fn step_of(&self, ticket: &str) -> Option<StepProgress> {
        self.1
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(ticket)
            .cloned()
    }

    /// Changes once each time any ticket's step progress is set or cleared.
    pub fn step_changes(&self) -> watch::Receiver<()> {
        self.5.subscribe()
    }

    /// Step progress per ticket, sorted by ticket id.
    pub fn steps(&self) -> Vec<(String, StepProgress)> {
        self.1
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect()
    }

    /// Record that `context`'s Claude steps are paused until `until`.
    pub fn set_pause(&self, context: &str, until: OffsetDateTime) {
        self.2
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .insert(context.to_string(), until);
    }

    pub fn clear_pause(&self, context: &str) {
        self.2
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .remove(context);
    }

    /// The paused contexts and their ends, sorted by context name. A pause whose end has
    /// passed is left out, even if the runner has not cleared it yet.
    pub fn pauses(&self) -> Vec<(String, OffsetDateTime)> {
        let now = OffsetDateTime::now_utc();
        self.2
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .filter(|(_, v)| **v > now)
            .map(|(k, v)| (k.clone(), *v))
            .collect()
    }

    /// Record what the last check of provider `name`'s Claude token found. Its warning
    /// (`warn`) is set by a `bad` result and kept by an `unknown` one, until an `ok` one.
    pub fn set_claude_token(&self, name: &str, mut h: TokenHealth) {
        let mut all = self.16.write().unwrap_or_else(|e| e.into_inner());
        let before = all.get(name).is_some_and(|b| b.warn);
        h.warn = match h.state {
            TokenState::Bad => true,
            TokenState::Ok => false,
            TokenState::Unknown => before,
        };
        all.insert(name.to_string(), h);
        drop(all);
        self.5.send_replace(());
    }

    pub fn claude_token(&self, name: &str) -> Option<TokenHealth> {
        self.16
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(name)
            .cloned()
    }

    /// Whether the last check found provider `name`'s token not accepted.
    pub fn claude_token_bad(&self, name: &str) -> bool {
        self.claude_token(name)
            .is_some_and(|h| h.state == TokenState::Bad)
    }

    /// Every checked provider and its token's health, sorted by name.
    pub fn claude_tokens(&self) -> Vec<(String, TokenHealth)> {
        self.16
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect()
    }

    /// Set (or clear) the function that checks a provider's Claude token.
    pub fn set_token_checker(&self, c: Option<TokenChecker>) {
        *self.17.write().unwrap_or_else(|e| e.into_inner()) = c;
    }

    pub fn token_checker(&self) -> Option<TokenChecker> {
        self.17.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Set (or clear) the function that stores a pasted Claude token.
    pub fn set_token_storer(&self, c: Option<TokenStorer>) {
        *self.18.write().unwrap_or_else(|e| e.into_inner()) = c;
    }

    pub fn token_storer(&self) -> Option<TokenStorer> {
        self.18.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Set (or, with `None`, drop) the image work of `sandbox`, and tell the watchers.
    pub fn set_image_work(&self, sandbox: &str, w: Option<ImageWork>) {
        let mut all = self.19.write().unwrap_or_else(|e| e.into_inner());
        match w {
            Some(w) => all.insert(sandbox.to_string(), w),
            None => all.remove(sandbox),
        };
        drop(all);
        self.5.send_replace(());
    }

    /// The image work of `sandbox`, running or ended.
    pub fn image_work(&self, sandbox: &str) -> Option<ImageWork> {
        self.19
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(sandbox)
            .cloned()
    }

    /// Set (or clear) the function that previews and confirms a project's image flow.
    pub fn set_image_flow(&self, f: Option<ImageFlow>) {
        *self.20.write().unwrap_or_else(|e| e.into_inner()) = f;
    }

    pub fn image_flow(&self) -> Option<ImageFlow> {
        self.20.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn set_running(&self) {
        *self.0.write().unwrap_or_else(|e| e.into_inner()) = (true, None);
    }

    pub fn set_stopped(&self, reason: impl Into<String>) {
        // A stopped runner takes no answers or messages and follows no jobs; this also
        // drops the runner they hold.
        self.set_answerer(None);
        self.set_messenger(None);
        self.set_hand_backer(None);
        self.set_turn_reader(None);
        self.set_ask_before_setter(None);
        self.set_sessioner(None);
        self.set_pane_imager(None);
        self.set_project_teardown(None);
        self.set_token_checker(None);
        self.set_token_storer(None);
        self.set_image_flow(None);
        self.set_live(None);
        *self.0.write().unwrap_or_else(|e| e.into_inner()) = (false, Some(reason.into()));
    }

    /// Set (or clear) the function that hands an answer to the runner.
    pub fn set_answerer(&self, a: Option<Answerer>) {
        *self.3.write().unwrap_or_else(|e| e.into_inner()) = a;
    }

    /// The function that hands an answer to the runner; `None` while it is not running.
    pub fn answerer(&self) -> Option<Answerer> {
        self.3.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Set (or clear) the function that hands a message to a running agent.
    pub fn set_messenger(&self, m: Option<Messenger>) {
        *self.9.write().unwrap_or_else(|e| e.into_inner()) = m;
    }

    /// The function that hands a message to a running agent; `None` while the runner is
    /// not running.
    pub fn messenger(&self) -> Option<Messenger> {
        self.9.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Set (or clear) the function that hands a steered session back.
    pub fn set_hand_backer(&self, h: Option<HandBacker>) {
        *self.11.write().unwrap_or_else(|e| e.into_inner()) = h;
    }

    /// The function that hands a steered session back; `None` while the runner is not
    /// running.
    pub fn hand_backer(&self) -> Option<HandBacker> {
        self.11.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Set (or clear) the function that reads whether an agent is in a turn.
    pub fn set_turn_reader(&self, t: Option<TurnReader>) {
        *self.21.write().unwrap_or_else(|e| e.into_inner()) = t;
    }

    /// The function that reads whether an agent is in a turn; `None` while the runner is not
    /// running.
    pub fn turn_reader(&self) -> Option<TurnReader> {
        self.21.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Set (or clear) the function that sets a ticket's "ask before each step" switch.
    pub fn set_ask_before_setter(&self, a: Option<AskBeforeSetter>) {
        *self.12.write().unwrap_or_else(|e| e.into_inner()) = a;
    }

    /// The function that sets a ticket's "ask before each step" switch; `None` while the
    /// runner is not running.
    pub fn ask_before_setter(&self) -> Option<AskBeforeSetter> {
        self.12.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Set (or clear) the function that makes sure a ticket's session is there to attach to.
    pub fn set_sessioner(&self, a: Option<Sessioner>) {
        *self.13.write().unwrap_or_else(|e| e.into_inner()) = a;
    }

    /// The function that makes sure a ticket's session is there to attach to; `None`
    /// while the runner is not running.
    pub fn sessioner(&self) -> Option<Sessioner> {
        self.13.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Set (or clear) the function that keeps an image pasted into a session.
    pub fn set_pane_imager(&self, a: Option<PaneImager>) {
        *self.14.write().unwrap_or_else(|e| e.into_inner()) = a;
    }

    /// The function that keeps an image pasted into a session; `None` while the runner is
    /// not running.
    pub fn pane_imager(&self) -> Option<PaneImager> {
        self.14.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Set (or clear) the function that does a part of a project's removal.
    pub fn set_project_teardown(&self, t: Option<ProjectTeardown>) {
        *self.15.write().unwrap_or_else(|e| e.into_inner()) = t;
    }

    /// The function that does a part of a project's removal; `None` while the runner is
    /// not running.
    pub fn project_teardown(&self) -> Option<ProjectTeardown> {
        self.15.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Set (or clear) the function that follows a job's events.
    pub fn set_live(&self, l: Option<LiveSource>) {
        *self.4.write().unwrap_or_else(|e| e.into_inner()) = l;
    }

    /// The function that follows a job's events; `None` while the runner is not running.
    pub fn live(&self) -> Option<LiveSource> {
        self.4.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Publish (or, with `None`, clear) ticket `id`'s chat.
    pub fn set_chat(&self, id: &str, c: Option<Chat>) {
        let mut g = self.10.write().unwrap_or_else(|e| e.into_inner());
        match c {
            Some(c) => g.insert(id.to_string(), c),
            None => g.remove(id),
        };
        drop(g);
        self.5.send_replace(());
    }

    /// The chat of ticket `id`, if it has one.
    pub fn chat_of(&self, id: &str) -> Option<Chat> {
        self.10
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(id)
            .cloned()
    }

    /// Every ticket's chat, sorted by ticket id.
    pub fn chats(&self) -> Vec<(String, Chat)> {
        self.10
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect()
    }

    /// `(running, reason)`; the reason is set exactly when not running.
    pub fn snapshot(&self) -> (bool, Option<String>) {
        self.0.read().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

#[cfg(test)]
mod status_tests {
    use super::*;

    #[test]
    fn status_steps_set_clear_and_sort() {
        let s = RunnerStatus::default();
        let p = |step: &str, index| StepProgress {
            step: step.into(),
            index,
            total: 3,
            attempt: 1,
            spent_usd: 0.0,
            waiting_until: None,
            question: None,
            ..Default::default()
        };
        s.set_step("T-2", p("agent", 2));
        s.set_step("T-1", p("prepare", 1));
        s.set_step("T-2", p("check", 3));
        let v = s.steps();
        assert_eq!(v.len(), 2);
        assert_eq!(v[0].0, "T-1");
        assert_eq!(v[1].0, "T-2");
        assert_eq!(v[1].1.step, "check");
        s.clear_step("T-1");
        s.clear_step("nope");
        assert_eq!(s.steps().len(), 1);
        assert_eq!(s.snapshot(), (false, Some("not started".into())));
    }

    #[test]
    fn set_held_shows_the_switch_at_once_and_tells_watchers_only_of_a_change() {
        let s = RunnerStatus::default();
        s.set_held("T-1", true); // no step progress: nothing to change
        assert!(s.step_of("T-1").is_none());
        s.set_step("T-1", StepProgress::default());
        let mut rx = s.step_changes();
        rx.borrow_and_update();
        s.set_held("T-1", true);
        assert!(s.step_of("T-1").unwrap().held);
        assert!(rx.has_changed().unwrap());
        rx.borrow_and_update();
        s.set_held("T-1", true);
        assert!(!rx.has_changed().unwrap(), "no change, no word");
        s.set_held("T-1", false);
        assert!(!s.step_of("T-1").unwrap().held);
        assert!(rx.has_changed().unwrap());
    }

    #[test]
    fn job_and_waiting_change_the_current_step_and_tell_watchers() {
        let s = RunnerStatus::default();
        let mut changes = s.step_changes();
        // No step yet: nothing to change.
        s.set_job("T-1", "j1");
        assert_eq!(s.step_of("T-1"), None);
        s.set_step(
            "T-1",
            StepProgress {
                step: "agent".into(),
                index: 1,
                total: 2,
                claude: true,
                ..Default::default()
            },
        );
        changes.mark_unchanged();
        s.set_job("T-1", "j1");
        assert!(changes.has_changed().unwrap());
        let p = s.step_of("T-1").unwrap();
        assert_eq!((p.job.as_deref(), p.waiting), (Some("j1"), None));
        s.set_waiting("T-1", WaitReason::Slot);
        let p = s.step_of("T-1").unwrap();
        assert_eq!((p.job, p.waiting), (None, Some(WaitReason::Slot)));
        assert_eq!(WaitReason::UsageLimit.as_str(), "usage_limit");
    }

    #[test]
    fn a_wait_before_the_first_step_is_set_and_cleared() {
        let s = RunnerStatus::default();
        let mut changes = s.step_changes();
        changes.mark_unchanged();
        s.set_pre_wait(
            "T-1",
            "waiting for sandbox mh-p-app to finish being created",
        );
        assert!(changes.has_changed().unwrap());
        assert_eq!(
            s.pre_wait_of("T-1").as_deref(),
            Some("waiting for sandbox mh-p-app to finish being created")
        );
        assert_eq!(s.pre_waits().len(), 1);
        changes.mark_unchanged();
        s.clear_pre_wait("T-1");
        assert!(changes.has_changed().unwrap());
        assert_eq!(s.pre_wait_of("T-1"), None);
        assert!(s.pre_waits().is_empty());
    }

    #[tokio::test]
    async fn set_stopped_clears_the_live_source() {
        let s = RunnerStatus::default();
        s.set_live(Some(Arc::new(|_| {
            let (tx, rx) = tokio::sync::broadcast::channel(1);
            drop(tx);
            Subscription { past: vec![], rx }
        })));
        assert!(s.live().is_some());
        s.set_stopped("off");
        assert!(s.live().is_none());
    }

    #[tokio::test]
    async fn stopping_clears_the_messenger() {
        let s = RunnerStatus::default();
        assert!(s.messenger().is_none());
        s.set_messenger(Some(Arc::new(|_, _| Box::pin(async { Ok(Sent::Sent) }))));
        let send = s.messenger().expect("a messenger while running");
        let m = Message {
            text: "hi".into(),
            mode: Mode::FollowUp,
            agent: None,
            images: vec![],
        };
        assert_eq!(send("T-1".into(), m).await, Ok(Sent::Sent));
        s.set_stopped("off");
        assert!(s.messenger().is_none());
    }

    #[test]
    fn pauses_set_clear_and_sort() {
        let s = RunnerStatus::default();
        let at = OffsetDateTime::now_utc() + time::Duration::hours(1);
        s.set_pause("work", at);
        s.set_pause("personal", at);
        assert_eq!(
            s.pauses(),
            [("personal".to_string(), at), ("work".to_string(), at)]
        );
        s.clear_pause("work");
        s.clear_pause("nope");
        assert_eq!(s.pauses(), [("personal".to_string(), at)]);
    }

    #[test]
    fn pauses_leave_out_a_pause_whose_end_has_passed() {
        let s = RunnerStatus::default();
        let now = OffsetDateTime::now_utc();
        let later = now + time::Duration::minutes(10);
        s.set_pause("work", now - time::Duration::minutes(1));
        s.set_pause("personal", later);
        assert_eq!(s.pauses(), [("personal".to_string(), later)]);
    }

    #[test]
    fn step_progress_serializes_waiting_until_as_rfc3339() {
        let p = StepProgress {
            step: "agent".into(),
            index: 2,
            total: 3,
            attempt: 1,
            spent_usd: 1.25,
            waiting_until: Some(OffsetDateTime::from_unix_timestamp(1_800_000_000).unwrap()),
            question: None,
            ..Default::default()
        };
        let v = serde_json::to_value(&p).unwrap();
        assert_eq!(v["waiting_until"], "2027-01-15T08:00:00Z");
        assert_eq!(v["spent_usd"], 1.25);
    }

    #[test]
    fn chat_is_set_and_cleared() {
        let s = RunnerStatus::default();
        let mut rx = s.step_changes();
        rx.mark_unchanged();
        s.set_chat(
            "T-1",
            Some(Chat {
                session: true,
                ..Chat::default()
            }),
        );
        assert!(rx.has_changed().unwrap());
        assert_eq!(s.chats().len(), 1);
        assert!(s.chats()[0].1.session);
        s.set_chat("T-1", None);
        assert!(s.chats().is_empty());
    }

    #[test]
    fn sub_agent_names_an_older_version_kept_still_load() {
        let d = tempfile::tempdir().unwrap();
        for agents in [r#"{"a1":"find auth"}"#, r#"[["a1","find auth"]]"#] {
            let p = d.path().join("state.json");
            std::fs::write(
                &p,
                format!(
                    r#"{{"runs":[],"tickets":{{"T-1":{{"agents":{agents},"agents_seen":1,"ask_before":true}}}}}}"#
                ),
            )
            .unwrap();
            let s = RunnerState::open(p).unwrap();
            assert!(s.ticket("T-1").ask_before);
        }
    }

    #[test]
    fn claude_tokens_set_read_and_sort() {
        use crate::claude_login::{TokenHealth, TokenState};
        let s = RunnerStatus::default();
        let mut rx = s.step_changes();
        rx.mark_unchanged();
        assert!(s.claude_tokens().is_empty());
        assert!(!s.claude_token_bad("claude-code"));
        let bad = TokenHealth {
            state: TokenState::Bad,
            checked_at: None,
            reason: "401".into(),
            warn: false,
        };
        s.set_claude_token("zeta", TokenHealth::default());
        s.set_claude_token("claude-code", bad.clone());
        // Clients look again (the events stream tells them).
        assert!(rx.has_changed().unwrap());
        assert!(s.claude_token_bad("claude-code"));
        assert!(!s.claude_token_bad("zeta"));
        assert_eq!(
            s.claude_token("claude-code"),
            Some(TokenHealth {
                warn: true,
                ..bad.clone()
            })
        );
        let names: Vec<_> = s.claude_tokens().into_iter().map(|(n, _)| n).collect();
        assert_eq!(names, ["claude-code", "zeta"]);
        s.set_claude_token("claude-code", TokenHealth::unknown("x"));
        assert!(!s.claude_token_bad("claude-code"));
    }

    #[test]
    fn the_warning_stays_from_bad_until_ok() {
        use crate::claude_login::{TokenHealth, TokenState};
        let s = RunnerStatus::default();
        let warn = |s: &RunnerStatus| s.claude_token("p").unwrap().warn;
        s.set_claude_token("p", TokenHealth::unknown("x"));
        assert!(!warn(&s), "unknown alone warns of nothing");
        let bad = TokenHealth {
            state: TokenState::Bad,
            ..TokenHealth::unknown("401")
        };
        s.set_claude_token("p", bad.clone());
        assert!(warn(&s));
        // An unknown result after it (an owner's recheck that could not run) keeps it.
        s.set_claude_token("p", TokenHealth::unknown("no sandbox"));
        assert!(warn(&s));
        assert!(!s.claude_token_bad("p"));
        s.set_claude_token("p", bad);
        assert!(warn(&s));
        let ok = TokenHealth {
            state: TokenState::Ok,
            ..TokenHealth::unknown("OK")
        };
        s.set_claude_token("p", ok);
        assert!(!warn(&s));
        s.set_claude_token("p", TokenHealth::unknown("x"));
        assert!(!warn(&s));
    }

    #[test]
    fn a_stopped_runner_checks_no_token() {
        let s = RunnerStatus::default();
        s.set_token_checker(Some(Arc::new(|_p| {
            Box::pin(async { crate::claude_login::TokenHealth::default() })
        })));
        assert!(s.token_checker().is_some());
        s.set_stopped("x");
        assert!(s.token_checker().is_none());
    }

    #[test]
    fn default_is_off_with_reason_and_clones_share_state() {
        let s = RunnerStatus::default();
        assert_eq!(s.snapshot(), (false, Some("not started".into())));
        let c = s.clone();
        c.set_running();
        assert_eq!(s.snapshot(), (true, None));
        c.set_stopped("osh is down");
        assert_eq!(s.snapshot(), (false, Some("osh is down".into())));
    }
}
