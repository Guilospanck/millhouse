//! Voice control of the terminal app: listening, the queue of steps, and the questions that
//! come before anything that matters. The steps run through the same [`Actor`] the keys use.
//!
//! What a step starts is looked at before it runs (`reach::need`): the program decides what
//! needs a yes, and a yes comes only from the owner (`phrases::reply`, or the keyboard).

pub mod boxes;
pub mod context;
mod early;
pub mod reach;

use super::actions::{Actor, ApiLike, Call, Job, Overlay, Ui, ask, choose, choose_ticket, clean};
use super::actions::{moves, save_layout, select_ticket};
use super::agents_view::{agent_rows, select_from_board};
use super::input::{Action, Dir};
use super::layout::{ALL, Edge, Layout, Part};
use super::pane::keys::{encode_key, encode_mouse, encode_paste};
use super::pane::{PaneState, claims_size};
use super::state::{App, BoardChoice};
use super::view::project_names;
use crate::ticket::Status;
use crate::voice::nav;
use crate::voice::phrases::{self, Reply};
use crate::voice::record::{self, Heard, Hint};
use crate::voice::server::Server;
use crate::voice::settings::{Listen, Settings, model_path, whisper, whisper_server};
use crate::voice::steps::{Act, BoxName, Direction, Lane, MAX_COUNT, PartName, Step};
use crate::voice::transcribe::{Whisper, hint};
use crate::voice::understand::Understand;
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseEvent, MouseEventKind};
use early::{Early, Mic, Plan, Short};
use reach::Need;
use serde_json::{Value, json};
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

const STEP_LIMIT: Duration = Duration::from_secs(15);
/// A request to the server may take 30 s itself.
const CALL_LIMIT: Duration = Duration::from_secs(35);
/// A ticket that was just queued has no agent until the runner takes it.
const AGENT_LIMIT: Duration = Duration::from_secs(120);
const QUESTION_LIMIT: Duration = Duration::from_secs(30);
const STRIP_STAYS: Duration = Duration::from_secs(6);
/// Between a paste into a session and its `enter`, so Claude takes them as two things.
const ENTER_AFTER: Duration = Duration::from_millis(300);
/// How often an agent's turn is read while steps wait for its end.
const TURN_EVERY: Duration = Duration::from_secs(3);
/// This many reads in a row have to find it idle: between two turns it is idle for a moment.
const IDLE_READS: u8 = 2;
const WAIT_LIMIT: Duration = Duration::from_secs(2 * 60 * 60);
const MAX_LATER: usize = 5;
/// This many failed reads in a row (two minutes) end a wait: a server that restarts does not.
const FAILED_READS: u8 = 40;
/// What waited starts only when the owner's hands have rested this long.
const HANDS_REST: Duration = Duration::from_secs(3);
/// A question takes no key at first, and none until typing stops: the owner may be writing
/// something else when it comes up.
const KEYS_AFTER: Duration = Duration::from_millis(1500);
const TYPING: Duration = Duration::from_millis(700);
/// A question of Claude's waits this long for its answer.
const ASK_LIMIT: Duration = Duration::from_secs(60);
/// With an open microphone no key takes an answer off the screen.
const NOTE_STAYS: Duration = Duration::from_secs(30);
const MIC_RETRY: Duration = Duration::from_secs(3);
const MIC_TRIES: u8 = 3;
/// The speech model stays in memory this long after the microphone closed.
const KEEP_MODEL: Duration = Duration::from_secs(5 * 60);
const MAX_LOOKS: u8 = 3;
const RECENT: usize = 6;
/// After this many utterances in a row that were for somebody else, the open microphone no
/// longer asks Claude ahead: people are talking.
const MAX_IGNORED: u8 = 2;
const MAX_NOTE: usize = 400;

/// The programs voice control runs.
pub struct Kit {
    pub settings: Settings,
    whisper: Whisper,
    claude: Understand,
}

impl Kit {
    /// What voice control needs, or what is missing.
    pub fn find(home: &Path) -> Result<Kit, String> {
        let settings = Settings::load(home)?;
        let places = crate::programs::Places::real();
        let find = |p: &str| -> Result<PathBuf, String> {
            places
                .find(Path::new(p))
                .ok_or_else(|| "voice is not set up: run millhouse voice setup".to_string())
        };
        let model = model_path(home, settings.speech_model);
        if !model.is_file() {
            return Err("voice is not set up: run millhouse voice setup".into());
        }
        let program = whisper(home).ok_or("voice is not set up: run millhouse voice setup")?;
        let language = settings.language.clone();
        let server = whisper_server(&program)
            .filter(|_| settings.keep_model)
            .map(|p| Server::new(p, model.clone(), language.clone()));
        Ok(Kit {
            whisper: Whisper {
                program,
                model,
                language,
                server,
            },
            claude: Understand {
                claude: find("claude")?,
                model: settings.model.clone(),
                boxes: boxes::CATALOGUE,
            },
            settings,
        })
    }

    /// Keep the speech model loaded, or not.
    fn loaded(&self, yes: bool) {
        match &self.whisper.server {
            Some(s) if yes => s.warm(),
            Some(s) => s.rest(),
            None => {}
        }
    }

    pub async fn text(&self, sound: &[i16], names: &[String]) -> Result<Option<String>, String> {
        self.whisper.text(sound, &hint(names)).await
    }

    pub async fn text_of(&self, file: &Path, names: &[String]) -> Result<Option<String>, String> {
        self.whisper.text_of(file, &hint(names)).await
    }

    pub async fn steps(&self, input: &Value) -> Result<Vec<Step>, String> {
        self.claude.steps(input).await
    }
}

/// A recording: of the open microphone, or of utterance `no`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rec {
    Open(u64),
    Key(u64),
}

/// What the background work of utterance `no` found.
#[derive(Debug)]
pub enum Ev {
    Heard(u64, Heard),
    /// The open microphone's recording of that number ended.
    Open(u64, Heard),
    /// A recording goes on, and says this.
    Hint(Rec, Hint),
    Said(u64, Result<Option<String>, String>),
    Steps(u64, Result<Vec<Step>, String>),
}

enum Phase {
    Idle,
    Listening {
        rec: Mic,
        /// Opened by a question on its own: only a yes, a no or a stop counts.
        reply: bool,
        /// The owner pressed the key for it.
        by_key: bool,
    },
    /// Speech to text.
    Writing {
        reply: bool,
    },
    Thinking,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mark {
    Done,
    Failed,
    /// The owner said no.
    Declined,
}

/// What waits for a yes.
enum Held {
    Jobs(Vec<Job>),
    Quit,
    /// For the session of `ticket` on `computer`.
    Session {
        ticket: String,
        computer: String,
        what: Typed,
    },
    /// Keys of the open box that throw away a text.
    Keys(BoxName, Vec<KeyEvent>),
}

#[derive(Clone)]
enum Typed {
    Text(String),
    Keys(Vec<KeyEvent>),
}

/// Where a wish comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum From {
    Key,
    OpenMic,
    /// Of `look_again`: the rest of an utterance whose first steps ran.
    Rest,
}

/// A question of Claude's, answered in the owner's own words.
struct Asked {
    text: String,
    until: Instant,
    /// It opened the microphone already.
    listened: bool,
    /// From then on it takes keys.
    keys_from: Instant,
}

/// Steps that run once agents have finished what they do.
struct Later {
    agents: Vec<Agent>,
    steps: Vec<Step>,
    said: Option<String>,
    computer: String,
    since: Instant,
    next: Instant,
    /// The agents are done, but the owner is in a session that the steps would leave.
    held: bool,
}

struct Agent {
    ticket: String,
    /// The size of its event file when a message was sent to it: its turn is over only once
    /// the file has grown.
    base: Option<u64>,
    idle: u8,
    /// When `idle` last went up.
    idle_at: Option<Instant>,
    /// Failed reads in a row.
    failed: u8,
    /// It needed the owner when the message went out, and still says so from then.
    old_needs: bool,
}

pub struct Question {
    pub text: String,
    pub need: Need,
    held: Held,
    r#gen: u64,
    until: Instant,
    /// It opened the microphone already.
    listened: bool,
    /// From then on it takes keys.
    keys_from: Instant,
}

enum Check {
    Done,
    Wait(Option<String>),
    Fail(String),
}

struct Running {
    step: Step,
    since: Instant,
    begun: bool,
    flash: Option<(String, Instant)>,
    /// What the open box said was wrong before the step.
    error: Option<String>,
    /// A session step's `enter` is due then.
    enter_at: Option<Instant>,
    /// A message whose end is waited for: how far the agent's events are is read before its
    /// `enter`. True: without that it is not sent.
    marks: Option<bool>,
    waits: Option<String>,
}

#[derive(Default)]
pub struct Trail(pub Vec<(Mark, String)>);

pub struct Voice {
    kit: Result<Arc<Kit>, String>,
    home: Option<PathBuf>,
    settings: Settings,
    tx: mpsc::UnboundedSender<Ev>,
    phase: Phase,
    /// The newest utterance; what belongs to an older one is ignored.
    no: u64,
    task: Option<JoinHandle<()>>,
    pub said: Option<String>,
    queue: VecDeque<Step>,
    running: Option<Running>,
    pub question: Option<Question>,
    pub trail: Trail,
    /// An answer, a question of Claude's or an error, until the next key or utterance.
    pub note: Option<(bool, String)>,
    until: Option<Instant>,
    looks: u8,
    recent: VecDeque<Value>,
    /// The owner answered a box's own question: its effect needs no second plain yes.
    given: Need,
    /// What became of the steps, for Claude: as the trail, with the texts sent.
    told: Vec<Value>,
    asked: Option<Asked>,
    later: Vec<Later>,
    /// The size of an agent's event file before a message of this utterance went to it, by
    /// computer and ticket.
    bases: HashMap<(String, String), u64>,
    /// The open box that asks something.
    box_asks: Option<BoxName>,
    touched: bool,
    hands_at: Option<Instant>,
    note_until: Option<Instant>,
    /// The open microphone, with the number of its recording.
    mic: Option<(u64, Mic)>,
    mic_no: u64,
    /// What was understood ahead of the end of the utterance that is worked on.
    ready: Option<Plan>,
    /// Utterances in a row that were for somebody else.
    ignored: u8,
    /// When the microphone was last on.
    mic_at: Option<Instant>,
    muted: bool,
    mic_fails: u8,
    mic_after: Option<Instant>,
    /// tmux does not say which pane is in front.
    blind: bool,
    /// What is worked on came from the open microphone: it may be meant for somebody else,
    /// and shows only in the corner until it is known not to be.
    open: bool,
    pending: Option<String>,
    #[cfg(test)]
    pub(crate) clip: Option<String>,
    /// What the open microphone hears next.
    #[cfg(test)]
    pub(crate) sound: Option<Vec<i16>>,
}

impl Voice {
    pub fn new(home: &Path, tx: mpsc::UnboundedSender<Ev>) -> Voice {
        let mut v = Voice::with(Kit::find(home).map(Arc::new), tx);
        v.home = Some(home.to_path_buf());
        // also without the speech model the key says what is missing
        v.settings = Settings::load(home).unwrap_or_default();
        v.blind = v.settings.listen == Listen::Focused && tmux_is_blind();
        v
    }

    fn with(kit: Result<Arc<Kit>, String>, tx: mpsc::UnboundedSender<Ev>) -> Voice {
        Voice {
            kit,
            home: None,
            settings: Settings::default(),
            tx,
            phase: Phase::Idle,
            no: 0,
            task: None,
            said: None,
            queue: VecDeque::new(),
            running: None,
            question: None,
            trail: Trail::default(),
            note: None,
            until: None,
            looks: 0,
            recent: VecDeque::new(),
            given: Need::Nothing,
            told: vec![],
            asked: None,
            later: vec![],
            bases: HashMap::new(),
            box_asks: None,
            touched: false,
            hands_at: None,
            note_until: None,
            mic: None,
            mic_no: 0,
            ready: None,
            ignored: 0,
            mic_at: None,
            muted: false,
            mic_fails: 0,
            mic_after: None,
            blind: false,
            open: false,
            pending: None,
            #[cfg(test)]
            clip: None,
            #[cfg(test)]
            sound: None,
        }
    }

    #[cfg(test)]
    pub(crate) fn test() -> Voice {
        let mut v = Voice::with(Err("test".into()), mpsc::unbounded_channel().0);
        v.settings.listen = Listen::Key;
        v
    }

    /// With an open microphone, and programs to run.
    #[cfg(test)]
    pub(crate) fn test_programs(
        whisper: Whisper,
        claude: Understand,
    ) -> (Voice, mpsc::UnboundedReceiver<Ev>) {
        let (tx, rx) = mpsc::unbounded_channel();
        let kit = Kit {
            settings: Settings::default(),
            whisper,
            claude,
        };
        let mut v = Voice::with(Ok(Arc::new(kit)), tx);
        v.settings.listen = Listen::Focused;
        (v, rx)
    }

    /// With an open microphone.
    #[cfg(test)]
    pub(crate) fn test_open() -> Voice {
        let mut v = Voice::test();
        v.settings.listen = Listen::Focused;
        v
    }

    pub fn key_name(&self) -> &str {
        &self.settings.key
    }

    pub fn is_key(&self, k: &KeyEvent) -> bool {
        k.kind != KeyEventKind::Release && self.settings.is_key(k)
    }

    /// The owner is talking or steps run: boxes that open on their own wait.
    pub fn holds_boxes(&self) -> bool {
        self.busy() || !matches!(self.phase, Phase::Idle)
    }

    /// Steps are running or waiting for a yes.
    pub fn busy(&self) -> bool {
        self.running.is_some() || !self.queue.is_empty() || self.question.is_some()
    }

    pub fn listening(&self) -> bool {
        matches!(self.phase, Phase::Listening { .. })
    }

    /// The microphone is open as long as millhouse is in front.
    fn open_mode(&self, app: &App) -> bool {
        self.settings.listen == Listen::Focused
            && (self.kit.is_ok() || cfg!(test))
            && !(self.blind && app.focused.is_none())
    }

    /// The state of the microphone, and what waits for an agent: always in the corner. True:
    /// the microphone is on.
    pub fn corner(&self, app: &App) -> Option<(bool, String)> {
        if self.kit.is_err() && !cfg!(test) {
            return None;
        }
        let key = self.key_name();
        let busy = match (&self.phase, &self.pending) {
            (Phase::Writing { .. }, _) if self.open => Some("writing down...".to_string()),
            (Phase::Thinking, Some(s)) => {
                let short: String = s.chars().take(40).collect();
                let more = if short.len() < s.len() { "…" } else { "" };
                Some(format!("\"{short}{more}\"..."))
            }
            _ => None,
        };
        let (on, mic) = if self.listening() {
            (true, "● mic on".to_string())
        } else if !self.open_mode(app) {
            (false, format!("○ mic off · {key} to talk"))
        } else if self.muted {
            (false, format!("○ mic muted · {key} unmutes"))
        } else if let Some(s) = busy {
            // it is closed meanwhile
            (false, format!("○ {s}"))
        } else if let Some((_, m)) = &self.mic {
            let s = if m.rec.spoke() {
                "hearing you"
            } else {
                "mic on"
            };
            (true, format!("● {s} · {key} mutes"))
        } else {
            (false, "○ mic waits".to_string())
        };
        let waits = self.waiting();
        Some(if waits.is_empty() {
            (on, mic)
        } else {
            (on, format!("{} · {mic}", waits.join(" · ")))
        })
    }

    /// Claude asked something and waits for the answer.
    pub fn asks(&self) -> bool {
        self.asked.is_some()
    }

    /// What waits for agents, in words.
    pub fn waiting(&self) -> Vec<String> {
        self.later
            .iter()
            .map(|l| {
                let who: Vec<&str> = l.agents.iter().map(|a| a.ticket.as_str()).collect();
                let what: Vec<String> = l.steps.iter().map(describe).collect();
                let who = who.join(" and ");
                if l.held {
                    format!("ready when you leave the session: {}", what.join(", "))
                } else if what.is_empty() {
                    format!("waiting for the agent on {who}")
                } else {
                    format!("after the agent on {who}: {}", what.join(", "))
                }
            })
            .collect()
    }

    /// What the strip's first line says besides the steps.
    pub fn state_text(&self) -> Option<&'static str> {
        if self.open {
            return None;
        }
        match self.phase {
            Phase::Idle => None,
            Phase::Listening { reply: true, .. } => Some("listening for yes or no"),
            Phase::Listening { .. } => Some("listening"),
            Phase::Writing { .. } => Some("writing down what you said..."),
            Phase::Thinking => Some("understanding..."),
        }
    }

    /// The step that runs and the ones after it, in words.
    pub fn ahead(&self) -> Vec<(bool, String)> {
        let mut v: Vec<(bool, String)> = self
            .running
            .iter()
            .map(|r| {
                let mut s = describe(&r.step);
                if let Some(w) = &r.waits {
                    s.push_str(&format!(" ({w})"));
                }
                (true, s)
            })
            .collect();
        v.extend(self.queue.iter().map(|s| (false, describe(s))));
        v
    }

    pub fn visible(&self, now: Instant) -> bool {
        !matches!(self.phase, Phase::Idle) && !self.open
            || self.busy()
            || self.note.is_some()
            || self.until.is_some_and(|t| now < t)
    }

    // ---- listening

    fn stop_work(&mut self) {
        // dropping the recorder turns the microphone off; aborting kills the child process
        self.phase = Phase::Idle;
        if let Some(t) = self.task.take() {
            t.abort();
        }
        self.no += 1;
        self.open = false;
        self.pending = None;
        self.ready = None;
    }

    /// Forget what the strip says about the last utterance.
    fn fresh(&mut self) {
        self.trail.0.clear();
        self.told.clear();
        self.note = None;
        self.note_until = None;
        self.looks = 0;
        self.bases.clear();
    }

    /// What became of `step`, in the strip and for Claude.
    fn mark(&mut self, m: Mark, step: &Step, why: Option<&str>) {
        let mut s = describe(step);
        if let Some(w) = why {
            s.push_str(&format!(": {w}"));
        }
        let word = match m {
            Mark::Done => "done",
            Mark::Failed => "failed",
            Mark::Declined => "the owner said no",
        };
        let text = match step {
            Step::MessageAgent { text, .. } => {
                let t: String = text.chars().take(MAX_NOTE).collect();
                Some(context::mask(&t))
            }
            _ => None,
        };
        self.told.push(match text {
            Some(t) => json!([word, context::mask(&s), {"text": t}]),
            None => json!([word, context::mask(&s)]),
        });
        self.trail.0.push((m, s));
    }

    /// Open the microphone while millhouse is in front and nothing is worked on; close it
    /// otherwise.
    fn tend_mic(&mut self, app: &App, now: Instant) {
        let want = self.open_mode(app)
            && !self.muted
            && app.focused != Some(false)
            && matches!(self.phase, Phase::Idle);
        if self.mic.is_some() || self.listening() {
            self.mic_at = Some(now);
        } else if self.mic_at.is_some_and(|t| now > t + KEEP_MODEL) {
            self.mic_at = None;
            if let Ok(kit) = &self.kit {
                kit.loaded(false);
            }
        }
        if !want {
            self.mic = None;
            return;
        }
        if self.mic.is_some() || self.mic_after.is_some_and(|t| now < t) {
            return;
        }
        self.mic_no += 1;
        let (no, tx, hints) = (self.mic_no, self.tx.clone(), self.tx.clone());
        let silence = Duration::from_secs_f32(self.settings.silence_secs);
        let hint = move |h| {
            let _ = hints.send(Ev::Hint(Rec::Open(no), h));
        };
        let done = move |h| {
            let _ = tx.send(Ev::Open(no, h));
        };
        #[cfg(not(test))]
        let rec = record::start(silence, true, hint, done);
        #[cfg(test)]
        let rec = match self.sound.take() {
            Some(s) => record::play(s, silence, hint, done),
            None => record::Recorder::fake(),
        };
        self.mic = Some((no, Mic::new(rec)));
        self.load();
    }

    /// Load the speech model; [`Voice::tend_mic`] lets it go.
    fn load(&mut self) {
        // also for a microphone that fails at once
        self.mic_at = Some(Instant::now());
        if let Ok(kit) = &self.kit {
            kit.loaded(true);
        }
    }

    /// Somebody is in the middle of saying something.
    fn talks(&self) -> bool {
        let own = match &self.phase {
            Phase::Listening { rec, .. } => rec.rec.spoke(),
            _ => false,
        };
        own || self.mic.as_ref().is_some_and(|(_, m)| m.rec.spoke())
    }

    fn mute(&mut self) {
        self.muted = true;
        self.mic = None;
        if self.open {
            self.stop_work();
        }
    }

    /// An open microphone heard something, or ended.
    fn open_heard(&mut self, h: Heard, app: &App, now: Instant) {
        let early = self.mic.take().and_then(|(_, m)| m.early);
        match h {
            Heard::Speech(sound, pause) => {
                self.mic_fails = 0;
                if !matches!(self.phase, Phase::Idle) {
                    return;
                }
                self.stop_work();
                self.open = true;
                let reply = self.question.is_some();
                self.write_down(reply, sound, early.filter(|e| Some(e.pause) == pause), app);
            }
            Heard::Nothing => self.mic_fails = 0,
            Heard::NoAccess => {
                self.mute();
                self.tell(record::NO_ACCESS.into());
            }
            Heard::Failed(m) => {
                self.mic_fails += 1;
                self.mic_after = Some(now + MIC_RETRY);
                if self.mic_fails >= MIC_TRIES {
                    self.mic_fails = 0;
                    self.mute();
                    self.tell(clean(&m));
                }
            }
        }
    }

    /// The words of `sound`; `early`: they are known already, or will be sooner.
    fn write_down(&mut self, reply: bool, sound: Vec<i16>, early: Option<Early>, app: &App) {
        let Ok(kit) = self.kit.clone() else {
            return self.stop_work();
        };
        self.phase = Phase::Writing { reply };
        let (no, names) = (self.no, context::names(app));
        let text = early.map(|e| {
            self.ready = Some(e.plan);
            e.text
        });
        self.run(async move {
            if let Some(t) = text
                && let Ok(Ok(s)) = t.await
            {
                return Ev::Said(no, Ok(s));
            }
            Ev::Said(no, kit.text(&sound, &names).await)
        });
    }

    /// Where the owner can go without Claude; `None` when what is said may be for something
    /// else: a question, an open box, steps that run.
    /// Nor from the open microphone while the owner types: somebody else may have said it, and
    /// the next keys would go elsewhere.
    fn places(&self, open: bool, app: &App, ui: &Ui, now: Instant) -> Option<nav::Places> {
        let types =
            app.in_session || self.touched || self.hands_at.is_some_and(|t| now < t + HANDS_REST);
        let free = !self.busy() && self.asked.is_none() && ui.overlay.is_none();
        (free && !(open && types)).then(|| nav::Places {
            projects: project_names(app),
            project: app.project.clone().filter(|_| !app.whole),
            tickets: app.tickets.iter().map(|t| t.id.clone()).collect(),
            agents: agent_rows(app)
                .into_iter()
                .filter(|r| r.computer == app.computer)
                .map(|r| r.ticket)
                .collect(),
        })
    }

    /// A recording that goes on: work on it at a pause, and no longer once it was none.
    fn hint(&mut self, of: Rec, h: Hint, app: &App, layout: &Layout, ui: &Ui, now: Instant) {
        let from = match of {
            Rec::Open(_) => From::OpenMic,
            Rec::Key(_) => From::Key,
        };
        // what it was for, before the microphone is borrowed
        let input = self.input("", from, app, layout, ui);
        let ask = !self.busy() && (from == From::Key || self.ignored < MAX_IGNORED);
        let need = self.question.as_ref().map(|q| q.need);
        let short = Short {
            question: need.is_some(),
            yes: matches!(need, Some(Need::Nothing | Need::Yes)),
            steps: self.busy(),
            open: from == From::OpenMic,
        };
        let places = self.places(from == From::OpenMic, app, ui, now);
        let mic = match (of, &mut self.mic, &mut self.phase) {
            (Rec::Open(no), Some((n, m)), _) if *n == no => m,
            (Rec::Key(no), _, Phase::Listening { rec, .. }) if no == self.no => rec,
            _ => return,
        };
        // first: one transcription at a time
        mic.early = None;
        if let (Hint::Pause(n, sound), Ok(kit)) = (h, &self.kit) {
            let names = context::names(app);
            mic.work(kit.clone(), (n, sound), names, input, ask, (short, places));
        }
    }

    /// Everything stops: the editor takes the terminal, or the app ends.
    pub fn stop_all(&mut self, app: &mut App, ui: &mut Ui) {
        self.stop_work();
        self.mic = None;
        self.mic_at = None;
        if let Ok(kit) = &self.kit {
            kit.loaded(false);
        }
        self.decline(app, ui);
        self.drop_steps("stopped");
    }

    fn listen(&mut self, reply: bool, by_key: bool) {
        self.stop_work();
        let silence = Duration::from_secs_f32(self.settings.silence_secs);
        let (no, tx, hints) = (self.no, self.tx.clone(), self.tx.clone());
        let hint = move |h| {
            let _ = hints.send(Ev::Hint(Rec::Key(no), h));
        };
        let done = move |h| {
            let _ = tx.send(Ev::Heard(no, h));
        };
        #[cfg(not(test))]
        let rec = record::start(silence, false, hint, done);
        #[cfg(test)]
        let rec = {
            let _ = (silence, hint, done);
            record::Recorder::fake()
        };
        let rec = Mic::new(rec);
        self.load();
        self.phase = Phase::Listening { rec, reply, by_key };
    }

    /// The voice key: it opens the microphone for one utterance and ends that, or, with an
    /// open microphone, mutes it (what it just heard is thrown away) and back.
    fn press(&mut self, app: &App, now: Instant) {
        if let Phase::Listening { rec, .. } = &self.phase {
            return rec.rec.finish();
        }
        if self.open_mode(app) {
            if self.muted {
                self.muted = false;
                (self.mic_fails, self.mic_after) = (0, None);
                // why it was muted
                if self.asked.is_none() {
                    self.note = None;
                }
            } else {
                self.mute();
            }
            return;
        }
        // set up since the app started?
        if self.kit.is_err()
            && let Some(h) = &self.home
        {
            self.kit = Kit::find(h).map(Arc::new);
            if let Ok(k) = &self.kit {
                self.settings = k.settings.clone();
            }
        }
        if let (Err(why), false) = (&self.kit, cfg!(test)) {
            return self.tell(why.clone());
        }
        // a question stays: the next words may be its answer
        if let Some(q) = &mut self.question {
            q.until = now + QUESTION_LIMIT;
        } else if let Some(a) = &mut self.asked {
            a.until = now + ASK_LIMIT;
        } else {
            self.drop_steps("stopped");
            self.fresh();
            self.said = None;
        }
        self.listen(false, true);
    }

    fn tell(&mut self, s: String) {
        self.note = Some((false, s));
        self.note_until = None;
    }

    fn run<F>(&mut self, f: F)
    where
        F: std::future::Future<Output = Ev> + Send + 'static,
    {
        let tx = self.tx.clone();
        self.task = Some(tokio::spawn(async move {
            let _ = tx.send(f.await);
        }));
    }

    /// A result of the background work.
    pub async fn event<A: ApiLike>(
        &mut self,
        ev: Ev,
        actor: &Actor<A>,
        app: &mut App,
        layout: &mut Layout,
        ui: &mut Ui,
        now: Instant,
    ) {
        match ev {
            Ev::Open(no, h) if self.mic.as_ref().is_some_and(|(n, _)| *n == no) => {
                self.open_heard(h, app, now);
            }
            Ev::Heard(no, h) if no == self.no => {
                let (reply, early) = match std::mem::replace(&mut self.phase, Phase::Idle) {
                    Phase::Listening { reply, rec, .. } => (reply, rec.early),
                    _ => (false, None),
                };
                match h {
                    Heard::Speech(sound, pause) => {
                        let early = early.filter(|e| Some(e.pause) == pause);
                        self.write_down(reply, sound, early, app);
                    }
                    Heard::Nothing if reply || self.asked.is_some() => {}
                    Heard::Nothing => self.tell("nothing heard".into()),
                    Heard::NoAccess => self.tell(record::NO_ACCESS.into()),
                    Heard::Failed(m) => self.tell(clean(&m)),
                }
            }
            Ev::Hint(of, h) => self.hint(of, h, app, layout, ui, now),
            Ev::Said(no, r) if no == self.no => {
                let reply = matches!(self.phase, Phase::Writing { reply: true });
                self.phase = Phase::Idle;
                match r {
                    Ok(Some(s)) => self.heard(&s, reply, actor, app, layout, ui, now).await,
                    Ok(None) if reply || self.open || self.asked.is_some() => self.open = false,
                    Ok(None) => self.tell("nothing heard".into()),
                    Err(m) => {
                        self.open = false;
                        self.tell(clean(&m));
                    }
                }
                // not what it was for
                self.ready = None;
            }
            Ev::Steps(no, r) if no == self.no => {
                self.phase = Phase::Idle;
                self.open = false;
                let pending = self.pending.take();
                let steps = match r {
                    Ok(s) => s,
                    Err(m) => return self.tell(format!("not understood: {}", clean(&m))),
                };
                self.take_steps(steps, pending, now);
            }
            // an older utterance's
            _ => {}
        }
    }

    /// Claude's steps; `pending`: of something an open microphone heard.
    fn take_steps(&mut self, mut steps: Vec<Step>, pending: Option<String>, now: Instant) {
        steps.retain(|s| !matches!(s, Step::Ignore));
        if let Some(said) = pending {
            if steps.is_empty() {
                // meant for somebody else: nothing on the screen changes
                self.ignored = self.ignored.saturating_add(1);
                return;
            }
            self.fresh();
            self.said = Some(said);
        }
        self.ignored = 0;
        if steps.is_empty() {
            return self.tell("that did not sound like something for millhouse".into());
        }
        self.asked = None;
        self.note = None;
        self.until = Some(now + STRIP_STAYS);
        self.queue = steps.into();
    }

    /// The owner said `s`. `reply`: into a microphone a question opened.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn heard<A: ApiLike>(
        &mut self,
        s: &str,
        reply: bool,
        actor: &Actor<A>,
        app: &mut App,
        layout: &mut Layout,
        ui: &mut Ui,
        now: Instant,
    ) {
        self.phase = Phase::Idle;
        // from the open microphone: others may be talking
        let open = std::mem::take(&mut self.open);
        let mut answer = phrases::reply(s);
        if answer == Some(Reply::Mute) {
            if self.open_mode(app) {
                self.mute();
                if !self.busy() && self.asked.is_none() {
                    return;
                }
            }
            answer = Some(Reply::Stop);
        }
        if let Some(q) = &self.question {
            let enough = match q.need {
                Need::Nothing | Need::Yes => matches!(
                    answer,
                    Some(Reply::Yes | Reply::YesRemove | Reply::YesReplace)
                ),
                Need::Remove => answer == Some(Reply::YesRemove),
                Need::Replace => answer == Some(Reply::YesReplace),
            };
            match answer {
                _ if enough => return self.accept(actor, app, layout, ui, now).await,
                Some(Reply::No | Reply::Stop) => return self.refuse(app, ui, now),
                Some(_) => {
                    // a yes, but not the one this needs: the question stays and says it
                    let open = self.open_mode(app);
                    if let Some(q) = &mut self.question {
                        q.until = now + QUESTION_LIMIT;
                        q.listened = open;
                    }
                    return;
                }
                // the microphone opened by itself: this may be meant for somebody else
                None if reply => return,
                // the owner pressed the key and wants something else
                None => self.refuse(app, ui, now),
            }
        }
        if self.asked.is_some() && self.question.is_none() {
            return match answer {
                Some(Reply::No | Reply::Stop) => self.unask(now),
                _ => {
                    let from = if open { From::OpenMic } else { From::Key };
                    self.understand(&clean(s), from, app, layout, ui);
                }
            };
        }
        let nav = self
            .places(open, app, ui, now)
            .and_then(|p| nav::steps(s, &p));
        if open && nav.is_none() {
            let to_box = ui.overlay.as_ref().is_some_and(boxes::asks);
            match answer {
                Some(Reply::Stop) if self.busy() || !self.later.is_empty() => {}
                // steps run: only a stop is for them
                _ if self.busy() => return,
                Some(Reply::Stop) => return,
                Some(_) if to_box => {}
                Some(_) => return,
                None => return self.understand(&clean(s), From::OpenMic, app, layout, ui),
            }
        }
        self.fresh();
        self.said = Some(clean(s));
        self.until = Some(now + STRIP_STAYS);
        match answer {
            Some(Reply::Stop | Reply::Mute) => {
                if self.busy() {
                    return self.drop_steps("stopped");
                }
                return self.stop_waiting();
            }
            Some(r @ (Reply::Yes | Reply::YesRemove | Reply::YesReplace)) => {
                let Some(b) = ui
                    .overlay
                    .as_ref()
                    .filter(|o| boxes::asks(o))
                    .map(boxes::name)
                else {
                    return self.tell("there is nothing to say yes to".into());
                };
                self.given = match r {
                    Reply::YesRemove => Need::Remove,
                    Reply::YesReplace => Need::Replace,
                    _ => Need::Yes,
                };
                self.queue.push_back(Step::Confirm { r#box: b });
                return;
            }
            Some(Reply::No) => {
                let Some(b) = ui
                    .overlay
                    .as_ref()
                    .filter(|o| boxes::asks(o))
                    .map(boxes::name)
                else {
                    return self.tell("there is nothing to say no to".into());
                };
                // one esc: it leaves the question, not the box
                self.queue.push_back(Step::BoxKeys {
                    r#box: b,
                    keys: vec!["esc".into()],
                });
                return;
            }
            None => {}
        }
        if let Some(steps) = nav {
            self.queue = steps.into();
            return;
        }
        if let Some(step) = phrases::step(s) {
            self.queue.push_back(step);
            return;
        }
        self.understand(&clean(s), From::Key, app, layout, ui);
    }

    /// The owner does not answer what Claude asked.
    fn unask(&mut self, now: Instant) {
        self.asked = None;
        self.note = None;
        self.trail.0.push((Mark::Declined, "not answered".into()));
        self.until = Some(now + STRIP_STAYS);
    }

    fn stop_waiting(&mut self) {
        for w in self.waiting() {
            self.trail.0.push((Mark::Failed, format!("stopped; {w}")));
        }
        self.later.clear();
    }

    /// What Claude gets with `said`.
    fn input(&self, said: &str, from: From, app: &App, layout: &Layout, ui: &Ui) -> Value {
        let mut input = context::context(app, layout, ui, self.settings.titles);
        input["recent"] = json!(self.recent);
        input["waiting"] = json!(self.waiting());
        input["said"] = json!(said);
        if let Some(a) = &self.asked {
            input["you_asked"] = json!(a.text);
        }
        if from == From::OpenMic {
            input["open_microphone"] = json!(true);
        }
        if from == From::Rest {
            input["said_in_full"] = json!(self.said);
            input["already_done"] = json!(self.told);
        }
        input
    }

    fn understand(&mut self, said: &str, from: From, app: &App, layout: &Layout, ui: &Ui) {
        let ready = self.ready.take();
        self.stop_work();
        self.phase = Phase::Thinking;
        let input = self.input(said, from, app, layout, ui);
        let ready = ready.filter(|p| p.fits(&input));
        self.open = from == From::OpenMic;
        // what the strip says stays until it is known what this is
        if self.open || from == From::Key && self.asked.is_some() {
            self.pending = Some(said.to_string());
        }
        if let Ok(kit) = self.kit.clone() {
            let no = self.no;
            self.run(async move {
                if let Some(p) = ready
                    && let Some(r) = p.steps().await
                {
                    return Ev::Steps(no, r);
                }
                Ev::Steps(no, kit.steps(&input).await)
            });
        }
    }

    #[cfg(test)]
    pub(crate) fn plan(&mut self, steps: Vec<Step>) {
        self.fresh();
        self.take_steps(steps, None, Instant::now());
    }

    /// What an open microphone heard, as Claude understood it.
    #[cfg(test)]
    pub(crate) fn overheard(&mut self, said: &str, steps: Vec<Step>) {
        self.take_steps(steps, Some(said.into()), Instant::now());
    }

    /// The number of the open microphone's recording.
    #[cfg(test)]
    pub(crate) fn mic(&self) -> Option<u64> {
        self.mic.as_ref().map(|(n, _)| *n)
    }

    /// The next turn opens it again.
    #[cfg(test)]
    pub(crate) fn close_mic(&mut self) {
        self.mic = None;
    }

    /// Somebody begins to talk.
    #[cfg(test)]
    pub(crate) fn talk(&self) {
        if let Some((_, m)) = &self.mic {
            m.rec.hears();
        }
    }

    #[cfg(test)]
    pub(crate) fn sees(&self, rest: bool, app: &App, layout: &Layout, ui: &Ui) -> Value {
        let from = if rest { From::Rest } else { From::Key };
        self.input("x", from, app, layout, ui)
    }

    // ---- the owner's hands

    /// A key press. True when it was voice control's and nothing else gets it.
    pub async fn key<A: ApiLike>(
        &mut self,
        k: KeyEvent,
        actor: &Actor<A>,
        app: &mut App,
        layout: &mut Layout,
        ui: &mut Ui,
        now: Instant,
    ) -> bool {
        if k.kind == KeyEventKind::Release {
            return false;
        }
        if self.is_key(&k) {
            self.press(app, now);
            return true;
        }
        let esc = k.code == KeyCode::Esc && k.modifiers.is_empty();
        if esc && !matches!(self.phase, Phase::Idle) && !self.open {
            self.stop_work();
            return true;
        }
        if let Some(q) = &mut self.question {
            if now < q.keys_from {
                q.keys_from = q.keys_from.max(now + TYPING);
                return true;
            }
            match k.code {
                KeyCode::Char('y') | KeyCode::Enter if k.modifiers.is_empty() => {
                    self.stop_work();
                    self.accept(actor, app, layout, ui, now).await;
                }
                KeyCode::Char('n') | KeyCode::Esc if k.modifiers.is_empty() => {
                    self.stop_work();
                    self.refuse(app, ui, now);
                }
                _ => {}
            }
            return true;
        }
        // a key before that was meant for what has the focus, and goes there
        let asked = self.asked.as_ref().is_some_and(|a| now >= a.keys_from);
        if asked && !self.busy() && k.modifiers.is_empty() {
            match k.code {
                KeyCode::Char('y') => {
                    self.stop_work();
                    self.mic = None;
                    self.heard("yes", false, actor, app, layout, ui, now).await;
                    return true;
                }
                KeyCode::Char('n') | KeyCode::Esc => {
                    self.stop_work();
                    // what it heard was for the question
                    self.mic = None;
                    self.unask(now);
                    return true;
                }
                _ => {}
            }
        }
        self.hands();
        false
    }

    /// The owner uses the keys or the mouse: what is left of the steps is dropped, and so is
    /// what is still being understood (it was said about another screen).
    fn hands(&mut self) {
        self.touched = true;
        self.asked = None;
        // what was worked on ahead was for the screen before this
        if let Some((_, m)) = &mut self.mic {
            m.early = None;
        }
        if let Phase::Listening { rec, .. } = &mut self.phase {
            rec.early = None;
        }
        if matches!(self.phase, Phase::Writing { .. } | Phase::Thinking) {
            self.stop_work();
        }
        if self.busy() {
            self.drop_steps("stopped: you took over");
        }
        self.note = None;
    }

    /// A mouse event; true when nothing else gets it.
    pub fn mouse(&mut self, e: &MouseEvent) -> bool {
        matches!(e.kind, MouseEventKind::Down(_)) && self.taken()
    }

    /// A paste into the terminal or a click: never an answer to a question. True when
    /// nothing else gets it.
    pub fn taken(&mut self) -> bool {
        if self.question.is_some() {
            return true;
        }
        self.hands();
        false
    }

    // ---- questions

    fn drop_steps(&mut self, why: &str) {
        let left = self.running.take().map(|r| r.step);
        let left: Vec<Step> = left.into_iter().chain(self.queue.drain(..)).collect();
        if !left.is_empty() {
            let what: Vec<String> = left.iter().map(describe).collect();
            let s = format!("{why}; not done: {}", what.join(", "));
            self.told.push(json!(["failed", context::mask(&s)]));
            self.trail.0.push((Mark::Failed, s));
            self.remember();
        }
        self.given = Need::Nothing;
    }

    /// What was said and what became of it, for the next utterance.
    fn remember(&mut self) {
        let Some(said) = &self.said else { return };
        let note = self.note.as_ref().map(|(_, s)| s);
        self.recent
            .push_back(json!({"said": context::mask(said), "steps": self.told, "answer": note}));
        while self.recent.len() > RECENT {
            self.recent.pop_front();
        }
    }

    /// Ask before `held` runs.
    fn question(&mut self, text: String, need: Need, held: Held, app: &App, now: Instant) {
        // a yes that somebody began to say before this is no answer to it
        self.mic = None;
        self.question = Some(Question {
            text,
            need,
            held,
            r#gen: app.board_gen,
            until: now + QUESTION_LIMIT,
            // the open microphone hears the answer
            listened: self.open_mode(app),
            keys_from: now + KEYS_AFTER,
        });
    }

    /// The owner said yes.
    async fn accept<A: ApiLike>(
        &mut self,
        actor: &Actor<A>,
        app: &mut App,
        layout: &mut Layout,
        ui: &mut Ui,
        now: Instant,
    ) {
        let Some(q) = self.question.take() else {
            return;
        };
        self.mic = None;
        if q.r#gen != app.board_gen {
            // the boxes go back as after a no: nothing of it runs
            self.question = Some(q);
            self.decline(app, ui);
            return self.fail("the board changed while you were asked".into(), now);
        }
        if let Some(r) = &mut self.running {
            r.since = now;
        }
        let marks = self.running.as_ref().and_then(|r| r.marks);
        if let Held::Session { ticket, .. } = &q.held
            && marks.is_some()
        {
            if let (Some(true), Some(Err((_, e)))) = (marks, app.turns.remove(ticket)) {
                let why = format!("not sent, because what comes after it cannot wait for it: {e}");
                return self.fail(why, now);
            }
            // the agent may have gone on while the owner read the question
            ask(app, ui, Call::Turn { id: ticket.clone() });
        }
        match q.held {
            Held::Jobs(jobs) => ui.jobs.extend(jobs),
            Held::Quit => ui.quit = true,
            Held::Keys(b, keys) => {
                let waiting = ui.pending_playbook.is_some();
                for k in keys {
                    // never into a box that opened behind this one
                    if ui.overlay.as_ref().map(boxes::name) == Some(b)
                        && waiting == ui.pending_playbook.is_some()
                    {
                        actor.key(app, layout, ui, k, now).await;
                    }
                }
            }
            Held::Session {
                ticket,
                computer,
                what,
            } => {
                let pane = (app.computer == computer
                    && app.agent_sel.as_deref() == Some(ticket.as_str()))
                .then(|| app.panes.get(&ticket))
                .flatten();
                let claim = claims_size(app.focused);
                let sent = pane.is_some_and(|p| match &what {
                    Typed::Text(t) => {
                        // without bracketed paste a line break would send the text so far
                        let t = if p.modes().bracketed_paste {
                            t.clone()
                        } else {
                            t.replace('\n', " ")
                        };
                        p.try_send_typed(encode_paste(&t, p.modes()), claim)
                    }
                    Typed::Keys(keys) => keys
                        .iter()
                        .filter_map(|k| encode_key(k, p.modes()))
                        .all(|b| p.try_send_typed(b, claim)),
                });
                if !sent {
                    return self.fail("the agent's session did not take it".into(), now);
                }
                if let Some(r) = &mut self.running {
                    r.enter_at = Some(match what {
                        Typed::Text(_) => now + ENTER_AFTER,
                        Typed::Keys(_) => now,
                    });
                }
            }
        }
    }

    /// Put the boxes back as they were before what was held.
    fn decline(&mut self, app: &mut App, ui: &mut Ui) {
        let Some(q) = self.question.take() else {
            return;
        };
        self.mic = None;
        if let Held::Jobs(jobs) = q.held {
            for j in &jobs {
                if let Job::Mcp { computer, .. } = j {
                    ui.mcp_running.remove(computer);
                    if let Some(Overlay::Mcp(p)) = &mut ui.overlay {
                        for b in p.blocks.iter_mut().filter(|b| b.name == *computer) {
                            b.busy = false;
                        }
                    }
                }
                if let Job::Project { .. } = j {
                    app.flash = None;
                    if let Some(f) = ui.pending_project.take() {
                        // a refused text that opened meanwhile waits again
                        if let Some(
                            o @ (Overlay::PlaybookError { .. } | Overlay::ContextError { .. }),
                        ) = ui.overlay.take()
                        {
                            ui.pending_playbook = Some(o);
                        }
                        ui.overlay = Some(Overlay::Project(f));
                    }
                }
            }
            if let Some(o) = &mut ui.overlay {
                boxes::back(o);
            }
        }
    }

    fn refuse(&mut self, app: &mut App, ui: &mut Ui, now: Instant) {
        self.decline(app, ui);
        if let Some(r) = self.running.take() {
            self.mark(Mark::Declined, &r.step, None);
        }
        if self.queue.is_empty() {
            self.remember();
        } else {
            self.drop_steps("stopped");
        }
        self.given = Need::Nothing;
        self.until = Some(now + STRIP_STAYS);
    }

    fn fail(&mut self, why: String, now: Instant) {
        if let Some(r) = self.running.take() {
            self.mark(Mark::Failed, &r.step, Some(&why));
        }
        if self.queue.is_empty() {
            self.remember();
        } else {
            self.drop_steps("stopped");
        }
        self.given = Need::Nothing;
        self.until = Some(now + 2 * STRIP_STAYS);
    }

    // ---- the steps

    /// Go on with the steps: once per turn of the UI loop, before its jobs are started.
    pub async fn pump<A: ApiLike>(
        &mut self,
        actor: &Actor<A>,
        app: &mut App,
        layout: &mut Layout,
        ui: &mut Ui,
        now: Instant,
    ) {
        if std::mem::take(&mut self.touched) {
            self.hands_at = Some(now);
        }
        let asks = ui
            .overlay
            .as_ref()
            .filter(|o| boxes::asks(o))
            .map(boxes::name);
        if asks != self.box_asks {
            self.box_asks = asks;
            // as for a question of its own: only what is said from now on answers it
            self.mic = None;
            if self.box_asks.is_some() && self.listening() {
                self.stop_work();
            }
        }
        let away = app.focused == Some(false);
        if away {
            self.leave(now);
        }
        self.tend_mic(app, now);
        self.expire(app, now);
        self.wait_agents(app, ui, now);
        let talks = self.talks();
        if let Some(q) = &mut self.question {
            // an answer that is being said or written down still counts
            if now >= q.until && !talks && !matches!(self.phase, Phase::Writing { .. }) {
                self.stop_work();
                return self.refuse(app, ui, now);
            }
            // once, straight after the question: the answer needs no key
            if !q.listened && !away && matches!(self.phase, Phase::Idle) {
                q.listened = true;
                self.listen(true, false);
            }
            return;
        }
        // while the owner speaks, nothing moves
        if !matches!(self.phase, Phase::Idle) {
            return;
        }
        for _ in 0..crate::voice::steps::MAX_STEPS {
            if self.running.is_none() {
                let Some(step) = self.queue.pop_front() else {
                    let open = self.open_mode(app);
                    if let Some(a) = self.asked.as_mut().filter(|a| !a.listened && !away) {
                        a.listened = true;
                        if !open {
                            self.listen(false, false);
                        }
                    }
                    return;
                };
                self.running = Some(Running {
                    step,
                    since: now,
                    begun: false,
                    flash: app.flash.clone(),
                    error: ui.overlay.as_ref().and_then(boxes::error),
                    enter_at: None,
                    marks: None,
                    waits: None,
                });
            }
            let step = self.running.as_ref().expect("set above").step.clone();
            let begun = self.running.as_ref().is_some_and(|r| r.begun);
            // a step that only starts once something is there waits without having begun
            let r = if begun {
                self.check(&step, actor, app, layout, ui, now).await
            } else {
                match self.before(&step, app, layout, ui) {
                    Check::Done => {
                        if let Some(r) = &mut self.running {
                            r.begun = true;
                            r.waits = None;
                            r.flash = app.flash.clone();
                        }
                        let r = self.begin(&step, actor, app, layout, ui, now).await;
                        settle(app, layout);
                        match r {
                            Ok(()) if self.question.is_some() => return,
                            Ok(()) => self.check(&step, actor, app, layout, ui, now).await,
                            Err(m) => Check::Fail(m),
                        }
                    }
                    c => c,
                }
            };
            match r {
                Check::Done => {
                    self.running = None;
                    self.given = Need::Nothing;
                    let quiet = matches!(
                        step,
                        Step::Answer { .. }
                            | Step::Ask { .. }
                            | Step::LookAgain { .. }
                            | Step::WaitAgent { .. }
                            | Step::StopWaiting
                    );
                    if !quiet {
                        self.mark(Mark::Done, &step, None);
                    }
                    self.until = Some(now + STRIP_STAYS);
                    if matches!(step, Step::LookAgain { .. }) {
                        return;
                    }
                    if self.queue.is_empty() {
                        self.remember();
                        if self.asked.is_none() {
                            return;
                        }
                    }
                }
                Check::Fail(m) => return self.fail(m, now),
                Check::Wait(why) => {
                    let limit = match step {
                        Step::GoAgent { .. }
                        | Step::MessageAgent { .. }
                        | Step::SessionKeys { .. } => AGENT_LIMIT,
                        _ if in_flight(ui) => CALL_LIMIT,
                        _ => STEP_LIMIT,
                    };
                    let over = self.running.as_mut().is_some_and(|r| {
                        r.waits = why.clone();
                        now.saturating_duration_since(r.since) > limit
                    });
                    if over {
                        let what = why.unwrap_or_else(|| "it took too long".into());
                        return self.fail(format!("gave up: {what}"), now);
                    }
                    return;
                }
            }
        }
    }

    /// Another window is in front: a microphone that opened by itself closes, and a question
    /// waits until the owner is back.
    fn leave(&mut self, now: Instant) {
        if let Phase::Listening { by_key: false, .. } = self.phase {
            self.stop_work();
            if let Some(q) = &mut self.question {
                q.listened = false;
            }
            if let Some(a) = &mut self.asked {
                a.listened = false;
            }
        }
        if let Some(q) = &mut self.question {
            (q.until, q.keys_from) = (now + QUESTION_LIMIT, now + KEYS_AFTER);
        }
        if let Some(a) = &mut self.asked {
            (a.until, a.keys_from) = (now + ASK_LIMIT, now + KEYS_AFTER);
        }
    }

    /// What nobody answered or took off the screen.
    fn expire(&mut self, app: &App, now: Instant) {
        let quiet = matches!(self.phase, Phase::Idle) && !self.talks();
        if quiet && self.asked.as_ref().is_some_and(|a| now >= a.until) {
            self.asked = None;
            self.note = None;
        }
        if self.note.is_none() || self.asked.is_some() || !self.open_mode(app) {
            self.note_until = None;
        } else if now >= *self.note_until.get_or_insert(now + NOTE_STAYS) {
            self.note = None;
        }
    }

    /// Keep the steps after this one until the agent on `ticket` is done.
    fn wait_later(&mut self, ticket: &str, app: &mut App, now: Instant) -> Result<(), String> {
        if self.later.len() >= MAX_LATER {
            return Err("too much waits for agents already".into());
        }
        let mut tickets = vec![on_board(app, ticket)?.id];
        // "when both are done"
        while let Some(Step::WaitAgent { ticket }) = self.queue.front() {
            tickets.push(on_board(app, ticket)?.id);
            self.queue.pop_front();
        }
        let agents = tickets
            .into_iter()
            .map(|ticket| {
                let base = self.bases.remove(&(app.computer.clone(), ticket.clone()));
                let needs = app
                    .find(&ticket)
                    .is_some_and(|t| t.status == Status::NeedsYou);
                Agent {
                    base,
                    idle: 0,
                    idle_at: None,
                    failed: 0,
                    old_needs: needs && base.is_some(),
                    ticket,
                }
            })
            .collect();
        self.later.push(Later {
            agents,
            steps: self.queue.drain(..).collect(),
            said: self.said.clone(),
            computer: app.computer.clone(),
            since: now,
            next: now,
            held: false,
        });
        Ok(())
    }

    /// Look how the agents are doing that steps wait for, and start the steps of one that is
    /// done once nothing else goes on.
    fn wait_agents(&mut self, app: &mut App, ui: &mut Ui, now: Instant) {
        // the message that is being sent reads its own
        let sending = self.running.as_ref().and_then(|r| match &r.step {
            Step::MessageAgent { ticket, .. } if r.marks.is_some() => Some(ticket.clone()),
            _ => None,
        });
        // one answer is for all that wait for that agent
        let mut turns = HashMap::new();
        for l in self.later.iter().filter(|l| l.computer == app.computer) {
            for a in &l.agents {
                if sending.as_ref() != Some(&a.ticket)
                    && let Some(r) = app.turns.remove(&a.ticket)
                {
                    turns.insert(a.ticket.clone(), r);
                }
            }
        }
        let mut ended: Option<(usize, Result<(), String>)> = None;
        for (i, l) in self.later.iter_mut().enumerate() {
            if now.saturating_duration_since(l.since) > WAIT_LIMIT {
                ended = Some((i, Err("it took over two hours".into())));
                break;
            }
            // another computer's board is shown: it goes on when this one is back
            if l.computer != app.computer || app.off || !app.loaded_once {
                continue;
            }
            let mut stopped = None;
            let mut reads = vec![];
            for a in &mut l.agents {
                let status = app.find(&a.ticket).map(|t| t.status);
                a.old_needs &= status == Some(Status::NeedsYou);
                match status {
                    Some(Status::Working | Status::Queued) => {
                        a.idle = 0;
                        continue;
                    }
                    // the board may not know yet that the message answered it
                    Some(Status::NeedsYou) if a.old_needs && a.idle < IDLE_READS => {}
                    Some(Status::NeedsYou) => {
                        stopped = Some(format!("the agent on {} needs you", a.ticket));
                    }
                    Some(Status::Blocked) => stopped = Some(format!("{} is blocked", a.ticket)),
                    None => stopped = Some(format!("{} is not on the board", a.ticket)),
                    Some(Status::Done) => a.idle = IDLE_READS,
                    _ => {}
                }
                if a.idle >= IDLE_READS {
                    continue;
                }
                match turns.get(&a.ticket) {
                    Some(Ok(t)) if t.idle && a.base.is_none_or(|b| t.events > b) => {
                        a.failed = 0;
                        // two looks in the same moment are one
                        if a.idle_at.is_none_or(|t| now >= t + TURN_EVERY / 2) {
                            (a.idle, a.idle_at) = (a.idle + 1, Some(now));
                        }
                    }
                    Some(Ok(_)) => (a.idle, a.failed) = (0, 0),
                    Some(Err((last, e))) => {
                        a.failed += 1;
                        if *last || a.failed >= FAILED_READS {
                            stopped = Some(format!("the agent on {}: {e}", a.ticket));
                        }
                    }
                    None => {}
                }
                if a.old_needs && a.idle >= IDLE_READS {
                    stopped = Some(format!("the agent on {} needs you", a.ticket));
                }
                if a.idle < IDLE_READS {
                    reads.push(a.ticket.clone());
                }
            }
            if let Some(why) = stopped {
                ended = Some((i, Err(why)));
                break;
            }
            l.held = false;
            if l.agents.iter().all(|a| a.idle >= IDLE_READS) {
                // the owner would type on into the board, where letters are commands
                if app.in_session && l.steps.iter().any(leaves_session) {
                    l.held = true;
                    continue;
                }
                ended = Some((i, Ok(())));
                break;
            }
            if now >= l.next && !in_flight(ui) {
                l.next = now + TURN_EVERY;
                for id in reads {
                    ask(app, ui, Call::Turn { id });
                }
            }
        }
        let Some((i, how)) = ended else { return };
        let talks = self.talks();
        let hands = self.hands_at.is_some_and(|t| now < t + HANDS_REST);
        if self.busy()
            || !matches!(self.phase, Phase::Idle)
            || self.asked.is_some()
            || ui.overlay.is_some()
            || talks
            || hands
        {
            return;
        }
        let l = self.later.remove(i);
        let who: Vec<&str> = l.agents.iter().map(|a| a.ticket.as_str()).collect();
        let who = format!("the agent on {}", who.join(" and "));
        self.fresh();
        self.said = l.said;
        self.until = Some(now + 2 * STRIP_STAYS);
        match how {
            Ok(()) => {
                self.trail.0.push((Mark::Done, format!("{who} is done")));
                self.told.push(json!(["done", format!("{who} is done")]));
                self.queue = l.steps.into();
                if self.queue.is_empty() {
                    self.remember();
                }
            }
            Err(why) => {
                self.queue = l.steps.into();
                self.drop_steps(&why);
                if self.trail.0.is_empty() {
                    self.trail.0.push((Mark::Failed, why));
                }
            }
        }
    }

    /// Run `a` as its key does, and hold what needs a yes.
    async fn act<A: ApiLike>(
        &mut self,
        a: Action,
        actor: &Actor<A>,
        app: &mut App,
        layout: &mut Layout,
        ui: &mut Ui,
        now: Instant,
    ) {
        let (jobs, quit) = (std::mem::take(&mut ui.jobs), std::mem::take(&mut ui.quit));
        actor.perform(app, layout, ui, a, now).await;
        self.gate(jobs, quit, app, ui, now);
    }

    /// Press `keys` as the owner would, and hold what needs a yes.
    async fn keys<A: ApiLike>(
        &mut self,
        keys: Vec<KeyEvent>,
        actor: &Actor<A>,
        app: &mut App,
        layout: &mut Layout,
        ui: &mut Ui,
        now: Instant,
    ) {
        let (jobs, quit) = (std::mem::take(&mut ui.jobs), std::mem::take(&mut ui.quit));
        let (first, waiting) = (
            ui.overlay.as_ref().map(boxes::name),
            ui.pending_playbook.is_some(),
        );
        for k in keys {
            // a key that closed the box (another may have opened behind it), or started
            // something, ends it: the rest was not meant for what is there now
            let same = ui.overlay.as_ref().is_some_and(|o| {
                Some(boxes::name(o)) == first
                    && boxes::key_allowed(o, &k)
                    && !boxes::loses_text(o, &k)
            });
            if !same || waiting != ui.pending_playbook.is_some() || !ui.jobs.is_empty() || ui.quit {
                break;
            }
            actor.key(app, layout, ui, k, now).await;
        }
        self.gate(jobs, quit, app, ui, now);
    }

    /// `ui.jobs` and `ui.quit` are what the step just made; `before` was there already.
    fn gate(&mut self, before: Vec<Job>, quit: bool, app: &App, ui: &mut Ui, now: Instant) {
        let mine = std::mem::replace(&mut ui.jobs, before);
        let wants_quit = std::mem::replace(&mut ui.quit, quit);
        if wants_quit {
            return self.question("Quit millhouse?".into(), Need::Yes, Held::Quit, app, now);
        }
        let (mut most, mut text) = (Need::Nothing, String::new());
        for j in &mine {
            let (n, t) = reach::need(j);
            if n > most {
                (most, text) = (n, t);
            }
        }
        let enough = match most {
            Need::Nothing => true,
            Need::Yes => self.given != Need::Nothing,
            n => self.given == n,
        };
        if enough {
            ui.jobs.extend(mine);
        } else {
            self.question(text, most, Held::Jobs(mine), app, now);
        }
    }

    /// What has to be there before a step starts.
    fn before(&self, step: &Step, app: &mut App, layout: &mut Layout, ui: &Ui) -> Check {
        if app.board_request.is_some() || !app.loaded_once && !app.off {
            return Check::Wait(Some("the board is loading".into()));
        }
        if let Step::BoxKeys { .. } | Step::Confirm { .. } = step
            && let Some(Overlay::Mcp(p)) = &ui.overlay
            && p.blocks.get(p.sel).is_some_and(|b| b.busy)
        {
            // it takes no key meanwhile
            return Check::Wait(Some("the computer's state is being read".into()));
        }
        let (ticket, computer) = match step {
            Step::GoAgent { ticket, computer } => (ticket, computer.as_deref()),
            Step::MessageAgent { ticket, .. } | Step::SessionKeys { ticket, .. } => (ticket, None),
            _ => return Check::Done,
        };
        if ui.overlay.is_some() {
            return Check::Fail("a box is open over the agents; close it first".into());
        }
        if in_flight(ui) {
            return Check::Wait(None);
        }
        // the same ticket name can be on two computers: the board's is meant, else the only one
        let mut rows = agent_rows(app);
        rows.retain(|r| r.ticket == *ticket && computer.is_none_or(|c| c == r.computer));
        if let Some(i) = rows.iter().position(|r| r.computer == app.computer) {
            rows.swap(0, i);
        } else if rows.len() > 1 {
            return Check::Fail(format!("{ticket} is on more than one computer; say which"));
        }
        let Some(row) = rows.into_iter().next() else {
            return match app.find(ticket).map(|t| t.status) {
                Some(Status::Queued | Status::Working) => {
                    Check::Wait(Some(format!("waiting for an agent on {ticket}")))
                }
                Some(_) => Check::Fail(format!("{ticket} has no agent")),
                None => Check::Fail(format!("there is no agent on a ticket {ticket}")),
            };
        };
        if row.computer != app.computer {
            choose_ticket(app, &row.computer, ticket);
            return Check::Wait(Some(format!("going to {}", row.computer)));
        }
        if app.agent_sel.as_deref() != Some(ticket.as_str()) {
            select_ticket(app, ticket);
            select_from_board(app);
        }
        show(app, layout, Part::Live);
        if matches!(step, Step::GoAgent { .. }) {
            return Check::Done;
        }
        match app.panes.get(ticket).map(|p| p.state.clone()) {
            Some(PaneState::Live) => Check::Done,
            Some(PaneState::Closed | PaneState::Ended) => {
                app.panes.remove(ticket);
                app.resume.insert(ticket.clone());
                Check::Wait(Some("opening the agent's session again".into()))
            }
            _ => Check::Wait(Some("connecting to the agent's session".into())),
        }
    }

    async fn begin<A: ApiLike>(
        &mut self,
        step: &Step,
        actor: &Actor<A>,
        app: &mut App,
        layout: &mut Layout,
        ui: &mut Ui,
        now: Instant,
    ) -> Result<(), String> {
        match step {
            Step::GoComputer { computer } => {
                let computer = computer_name(app, computer)?;
                close_for_board(ui)?;
                let c = BoardChoice {
                    computer,
                    project: None,
                    ticket: None,
                };
                choose(app, c);
                show(app, layout, Part::Board);
            }
            Step::GoProject { project, computer } => {
                let (computer, name) = find_project(app, project, computer.as_deref())?;
                close_for_board(ui)?;
                choose(
                    app,
                    BoardChoice {
                        computer,
                        project: Some(name),
                        ticket: None,
                    },
                );
                show(app, layout, Part::Board);
            }
            Step::GoTicket { ticket, computer } => {
                close_for_board(ui)?;
                match computer.as_deref().map(|c| computer_name(app, c)) {
                    Some(c) if c.as_ref() != Ok(&app.computer) => {
                        let computer = c?;
                        choose(
                            app,
                            BoardChoice {
                                computer,
                                project: ticket.rsplit_once('/').map(|(p, _)| p.to_string()),
                                ticket: Some(ticket.clone()),
                            },
                        );
                    }
                    _ => {
                        on_board(app, ticket)?;
                        select_ticket(app, ticket);
                    }
                }
                show(app, layout, Part::Board);
            }
            Step::GoAgent { .. } => {}
            Step::Focus { part } => {
                close_for_board(ui)?;
                let p = part_of(*part);
                details_of_project(app, p);
                show(app, layout, p);
            }
            Step::Show { part } => {
                let p = part_of(*part);
                details_of_project(app, p);
                if !layout.visible(p) {
                    layout.zoom = None;
                    layout.toggle(p);
                    save_layout(app, layout, ui, now);
                }
            }
            Step::Hide { part } => {
                let p = part_of(*part);
                layout.zoom = None;
                if layout.visible(p) {
                    layout.toggle(p);
                    if layout.visible(p) {
                        return Err("the last part on screen stays".into());
                    }
                    if p == Part::Live {
                        app.in_session = false;
                    }
                    save_layout(app, layout, ui, now);
                }
            }
            Step::Zoom { part: None } => layout.zoom = None,
            Step::Zoom { part: Some(part) } => {
                let p = part_of(*part);
                details_of_project(app, p);
                show(app, layout, p);
                layout.zoom = Some(p);
            }
            Step::Resize { part, bigger } => {
                let (edge, now_at, up) = match part {
                    PartName::Projects => (Edge::Left, layout.sizes.left.unwrap_or(200), true),
                    PartName::Details => (Edge::Details, layout.sizes.details.unwrap_or(200), true),
                    PartName::Board => (Edge::Board, layout.sizes.board.unwrap_or(450), true),
                    PartName::Agents => (Edge::Board, layout.sizes.board.unwrap_or(450), false),
                };
                let to = if *bigger == up {
                    now_at.saturating_add(100).min(800)
                } else {
                    now_at.saturating_sub(100).max(100)
                };
                layout.resize(edge, to);
                save_layout(app, layout, ui, now);
            }
            Step::Select { direction, count } => {
                let n = (*count).clamp(1, MAX_COUNT);
                let code = match direction {
                    Direction::Up => KeyCode::Up,
                    Direction::Down => KeyCode::Down,
                    Direction::Left => KeyCode::Left,
                    Direction::Right => KeyCode::Right,
                };
                let k = KeyEvent::new(code, KeyModifiers::NONE);
                if ui.overlay.is_some() {
                    self.keys(vec![k; n.into()], actor, app, layout, ui, now)
                        .await;
                } else if app.in_session {
                    let keys = vec![k; n.into()];
                    self.ask_session(app, Typed::Keys(keys), now)?;
                } else {
                    let a = match direction {
                        Direction::Up => Action::Move(Dir::Up),
                        Direction::Down => Action::Move(Dir::Down),
                        Direction::Left => Action::Lane(Dir::Left),
                        Direction::Right => Action::Lane(Dir::Right),
                    };
                    for _ in 0..n {
                        self.act(a.clone(), actor, app, layout, ui, now).await;
                    }
                }
            }
            Step::Scroll {
                part,
                direction,
                count,
            } => {
                let down = match direction {
                    Direction::Down => true,
                    Direction::Up => false,
                    _ => return Err("scrolling goes up or down".into()),
                };
                let n = (*count).clamp(1, MAX_COUNT);
                if ui.overlay.is_some() {
                    let reader = matches!(ui.overlay, Some(Overlay::Reader(_)));
                    let code = match (reader, down) {
                        (true, true) => KeyCode::PageDown,
                        (true, false) => KeyCode::PageUp,
                        (false, true) => KeyCode::Down,
                        (false, false) => KeyCode::Up,
                    };
                    let k = KeyEvent::new(code, KeyModifiers::NONE);
                    self.keys(vec![k; n.into()], actor, app, layout, ui, now)
                        .await;
                } else if *part == PartName::Agents && scroll_session(app, down, n) {
                } else {
                    let n = i32::from(n) * if down { 1 } else { -1 };
                    self.act(
                        Action::Scroll(part_of(*part), n),
                        actor,
                        app,
                        layout,
                        ui,
                        now,
                    )
                    .await;
                }
            }
            Step::MoveTicket { ticket, to } => {
                if let Some(text) = app.off_text() {
                    return Err(text);
                }
                let t = on_board(app, ticket)?;
                let to = status_of(*to);
                if t.status != to {
                    if !moves::targets(t.status, t.pr_url.is_some()).contains(&to) {
                        return Err(moves::fixed_reason(t.status).map_or_else(
                            || "it cannot go there from where it is".into(),
                            String::from,
                        ));
                    }
                    ask(app, ui, Call::Move { ticket: t, to });
                }
            }
            Step::Search { text } => {
                close_for_board(ui)?;
                app.search =
                    Some(boxes::plain(text, false).trim().to_string()).filter(|s| !s.is_empty());
                show(app, layout, Part::Board);
            }
            Step::Act {
                name,
                ticket,
                project,
            } => {
                self.begin_act(*name, ticket, project, actor, app, layout, ui, now)
                    .await?
            }
            Step::RemoveComputer { computer } => {
                let n = computer_name(app, computer)?;
                if n == crate::computers::this_computer() {
                    return Err("this computer stays".into());
                }
                close_for_board(ui)?;
                self.act(Action::RemoveComputer(n), actor, app, layout, ui, now)
                    .await;
            }
            Step::MessageAgent { ticket, text } => {
                let text = boxes::plain(text, true).trim().to_string();
                if text.is_empty() {
                    return Err("there is no text to send".into());
                }
                self.ask_session(app, Typed::Text(text), now)?;
                // what comes after waits for the agent: where its events end before this
                let waits = |s: &Step| matches!(s, Step::WaitAgent { ticket: t } if t == ticket);
                let looks = |s: &Step| matches!(s, Step::LookAgain { .. });
                let marks = if self.queue.iter().any(waits) {
                    Some(true)
                } else {
                    self.queue.iter().any(looks).then_some(false)
                };
                if let (Some(_), Some(r)) = (marks, &mut self.running) {
                    r.marks = marks;
                    app.turns.remove(ticket);
                    ask(app, ui, Call::Turn { id: ticket.clone() });
                }
            }
            Step::SessionKeys { keys, .. } => {
                let keys = parse_keys(keys)?;
                self.ask_session(app, Typed::Keys(keys), now)?;
            }
            Step::Fill {
                r#box,
                field,
                value,
            } => {
                let o = open(ui, *r#box)?;
                boxes::fill(o, field, value)?;
                if let Overlay::Project(f) = o
                    && std::mem::take(&mut f.computer_changed)
                {
                    let computer = f.computer.clone();
                    ask(app, ui, Call::Contexts { computer });
                }
            }
            Step::Toggle { r#box, item } => boxes::toggle(open(ui, *r#box)?, item)?,
            Step::BoxKeys { r#box, keys } => {
                let o = open(ui, *r#box)?;
                let mut keys = parse_keys(keys)?;
                if let (
                    Overlay::Answer(b),
                    [
                        KeyEvent {
                            code: KeyCode::Char(c),
                            ..
                        },
                    ],
                ) = (&mut *o, keys.as_slice())
                    && let Some(n) = c.to_digit(10)
                {
                    // the box opens ready to type, where a number is only text
                    let text = (n as usize)
                        .checked_sub(1)
                        .and_then(|i| b.choices.get(i))
                        .ok_or_else(|| format!("there is no choice {n}"))?
                        .clone();
                    b.editor = super::editor::Editor::with_text(&text);
                    keys = boxes::confirm_keys(o)?;
                }
                if let Overlay::Mcp(p) = &*o
                    && p.confirm.is_none()
                    && let Some(super::mcp_panel::BlockState::Status(s)) =
                        p.blocks.get(p.sel).map(|b| &b.state)
                    && let Some(k) = keys.iter().find(|k| {
                        matches!(k.code, KeyCode::Char(c) if !super::mcp_panel::key_applies(s, c))
                    })
                {
                    return Err(format!("{} does nothing there now", key_name(k)));
                }
                if let Some(k) = keys.iter().find(|k| !boxes::key_allowed(o, k)) {
                    return Err(format!("{} is not a key of this box", key_name(k)));
                }
                // one that throws a text away can come after one that leads to it
                let loses = matches!(
                    o,
                    Overlay::PlaybookError { .. } | Overlay::ContextError { .. }
                ) && keys
                    .iter()
                    .any(|k| boxes::loses_text(o, k) || k.code == KeyCode::Char('y'));
                if loses {
                    self.question(
                        "Throw away the edited text?".into(),
                        Need::Yes,
                        Held::Keys(*r#box, keys),
                        app,
                        now,
                    );
                    return Ok(());
                }
                self.keys(keys, actor, app, layout, ui, now).await;
            }
            Step::Confirm { r#box } => {
                let o = open(ui, *r#box)?;
                let keys = boxes::confirm_keys(o)?;
                if let Overlay::PlaybookError {
                    confirm_discard, ..
                }
                | Overlay::ContextError {
                    confirm_discard, ..
                } = o
                {
                    *confirm_discard = false;
                }
                self.keys(keys, actor, app, layout, ui, now).await;
            }
            Step::Close { r#box } => {
                if let Overlay::PlaybookError { .. } | Overlay::ContextError { .. } =
                    open(ui, *r#box)?
                {
                    return Err("it holds your edited text: edit it again or throw it away".into());
                }
                let esc = KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE);
                // a box may leave what is open in it first
                for _ in 0..3 {
                    if ui.overlay.as_ref().map(boxes::name) != Some(*r#box) {
                        break;
                    }
                    self.keys(vec![esc], actor, app, layout, ui, now).await;
                }
            }
            Step::PasteToken { r#box } => {
                if !matches!(r#box, BoxName::GithubToken | BoxName::ClaudeToken) {
                    return Err("a token is only pasted into a token box".into());
                }
                open(ui, *r#box)?;
                let text = self.clipboard().await?;
                if text.trim().is_empty() {
                    return Err("the clipboard is empty".into());
                }
                actor.paste(app, layout, ui, &text, now).await;
                let there = match &ui.overlay {
                    Some(Overlay::Token(b)) => !b.field.is_empty(),
                    Some(Overlay::ClaudeToken(b)) => !b.field.is_empty(),
                    _ => false,
                };
                if !there {
                    return Err("the box did not take what is on the clipboard".into());
                }
            }
            Step::WaitAgent { ticket } => self.wait_later(ticket, app, now)?,
            Step::StopWaiting => {
                if self.later.is_empty() {
                    return Err("nothing waits for an agent".into());
                }
                self.stop_waiting();
            }
            Step::Ignore => {}
            Step::LookAgain { rest } => {
                self.looks += 1;
                if self.looks > MAX_LOOKS {
                    return Err("this takes too many looks; say it in smaller parts".into());
                }
                self.queue.clear();
                self.understand(rest, From::Rest, app, layout, ui);
            }
            Step::Answer { text } | Step::Ask { text } => {
                let asks = matches!(step, Step::Ask { .. });
                let text: String = clean(&boxes::plain(text, false))
                    .chars()
                    .take(MAX_NOTE)
                    .collect();
                self.note = Some((true, text.clone()));
                self.note_until = None;
                if asks {
                    self.queue.clear();
                    self.mic = None;
                    self.asked = Some(Asked {
                        text,
                        until: now + ASK_LIMIT,
                        keys_from: now + KEYS_AFTER,
                        listened: false,
                    });
                }
            }
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    async fn begin_act<A: ApiLike>(
        &mut self,
        name: Act,
        ticket: &Option<String>,
        project: &Option<String>,
        actor: &Actor<A>,
        app: &mut App,
        layout: &mut Layout,
        ui: &mut Ui,
        now: Instant,
    ) -> Result<(), String> {
        if ui.overlay.is_some() && name != Act::Quit {
            close_for_board(ui)?;
        }
        if name == Act::OpenRepository && (project.is_some() || ticket.is_some()) {
            // the selection stays
            let p = match (project, ticket) {
                (Some(p), _) => {
                    let (computer, p) = find_project(app, p, None)?;
                    if computer != app.computer {
                        return Err(format!("{p} is on {computer}; go there first"));
                    }
                    p
                }
                (_, t) => on_board(app, t.as_deref().unwrap_or_default())?
                    .project
                    .ok_or("the ticket has no project")?,
            };
            super::actions::open_repo(app, ui, &p, super::actions::opens_links(), now);
            return Ok(());
        }
        if let Some(p) = project {
            let (computer, p) = find_project(app, p, None)?;
            if computer != app.computer {
                return Err(format!("{p} is on {computer}; go there first"));
            }
            if app.project.as_deref() != Some(p.as_str()) || ticket.is_none() {
                choose(
                    app,
                    BoardChoice {
                        computer,
                        project: Some(p),
                        ticket: None,
                    },
                );
            }
        }
        if let Some(t) = ticket {
            on_board(app, t)?;
            select_ticket(app, t);
            select_from_board(app);
            if !matches!(name, Act::EnterSession) && layout.visible(Part::Board) {
                show(app, layout, Part::Board);
            }
        }
        let a = match name {
            Act::NewTicket => Action::NewTicket,
            Act::NewProject => Action::NewProject,
            Act::EditTicket => Action::Edit,
            Act::EditPlaybook => Action::EditPlaybook,
            Act::OpenTicket => Action::Open,
            Act::OpenStep => Action::StepEnter,
            Act::NextNeedsYou => Action::NextNeedsYou,
            Act::NextAgent => Action::NextTab,
            Act::EnterSession => {
                show(app, layout, Part::Live);
                Action::EnterSession
            }
            Act::LeaveSession => Action::LeaveSession,
            Act::HandBack => Action::HandBack,
            Act::AskBeforeEachStep => Action::ToggleAskBefore,
            Act::OpenPullRequest => Action::OpenPr,
            Act::OpenRepository => Action::OpenRepo,
            Act::Shell => Action::Shell,
            Act::GithubToken if ticket.is_some() => Action::TokenDialog,
            Act::GithubToken => Action::ProjectToken,
            Act::ClaudeToken => Action::ClaudeToken,
            Act::Toolchains => Action::Toolchains,
            Act::Contexts => Action::Contexts,
            Act::RefreshAgents => Action::RefreshAgents,
            Act::RemoveProject => Action::RemoveProject,
            Act::AddComputer => Action::AddComputer,
            Act::StartServer => Action::StartServer,
            Act::OpenWebPage => {
                super::actions::open_web(app, ui, now);
                return Ok(());
            }
            Act::McpPanel => Action::Mcp,
            Act::KeyList => Action::Keys,
            Act::JumpBox => Action::Jump,
            Act::ResetView => {
                layout.reset();
                save_layout(app, layout, ui, now);
                return Ok(());
            }
            Act::OpenToast => {
                if app.toasts.is_empty() {
                    return Err("there is no toast".into());
                }
                Action::Click(super::view::Hit::Toast(0))
            }
            Act::CloseToasts => {
                app.toasts.clear();
                return Ok(());
            }
            Act::Quit => Action::Quit,
        };
        self.act(a, actor, app, layout, ui, now).await;
        Ok(())
    }

    /// Ask before anything is typed into the selected agent's session.
    fn ask_session(&mut self, app: &App, what: Typed, now: Instant) -> Result<(), String> {
        let ticket = app.agent_sel.clone().ok_or("no agent is selected")?;
        let at = if app.computer == crate::computers::this_computer() {
            String::new()
        } else {
            format!(" ({})", app.computer)
        };
        let text = match &what {
            Typed::Text(t) => format!("Send to Claude on {ticket}{at}: \"{t}\"?"),
            Typed::Keys(k) => {
                let k: Vec<String> = k.iter().map(key_name).collect();
                format!("Press {} in the session of {ticket}{at}?", k.join(", "))
            }
        };
        let held = Held::Session {
            ticket,
            computer: app.computer.clone(),
            what,
        };
        self.question(text, Need::Yes, held, app, now);
        Ok(())
    }

    /// The text on the clipboard, for a token box only.
    async fn clipboard(&self) -> Result<String, String> {
        #[cfg(test)]
        return self.clip.clone().ok_or_else(|| "no clipboard".into());
        #[cfg(not(test))]
        {
            for (p, args) in clipboard_programs() {
                let run = tokio::process::Command::new(p)
                    .args(*args)
                    .stdin(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .kill_on_drop(true)
                    .output();
                if let Ok(Ok(o)) = tokio::time::timeout(Duration::from_secs(2), run).await
                    && o.status.success()
                {
                    return String::from_utf8(o.stdout)
                        .map_err(|_| "the clipboard holds no text".to_string());
                }
            }
            Err(if cfg!(target_os = "macos") {
                "the clipboard could not be read".into()
            } else {
                "the clipboard could not be read (it takes wl-paste, xclip or xsel)".into()
            })
        }
    }

    /// Whether a begun step is done.
    async fn check<A: ApiLike>(
        &mut self,
        step: &Step,
        actor: &Actor<A>,
        app: &mut App,
        layout: &mut Layout,
        ui: &mut Ui,
        now: Instant,
    ) -> Check {
        let new_flash = self
            .running
            .as_ref()
            .filter(|r| r.flash != app.flash)
            .and(app.flash.as_ref())
            .map(|(t, _)| t.clone());
        let fail = |or: &str| Check::Fail(new_flash.clone().unwrap_or_else(|| or.to_string()));
        match step {
            Step::GoComputer { .. } | Step::GoProject { .. } | Step::GoTicket { .. } => {
                if app.board_request.is_some() {
                    return Check::Wait(Some("changing the board".into()));
                }
                if let Some(t) = app.off_text() {
                    return Check::Fail(t);
                }
                if !app.loaded_once {
                    return Check::Wait(Some("the board is loading".into()));
                }
                match step {
                    Step::GoTicket { ticket, .. } if app.find(ticket).is_none() => {
                        Check::Fail(format!("there is no ticket {ticket}"))
                    }
                    Step::GoTicket { ticket, .. } => {
                        // a search that hides it is over
                        if app.find(ticket).is_some_and(|t| !app.matches_search(t)) {
                            app.search = None;
                        }
                        Check::Done
                    }
                    _ => Check::Done,
                }
            }
            Step::MoveTicket { ticket, to } => {
                let there = app.find(ticket).is_some_and(|t| t.status == status_of(*to));
                if in_flight(ui) {
                    Check::Wait(None)
                } else if there {
                    Check::Done
                } else {
                    // a refused queue opens the edit form with the reason
                    match ui.overlay.as_ref().and_then(boxes::error) {
                        Some(e) => Check::Fail(e),
                        // the runner may have taken it already
                        None if *to == Lane::Queued
                            && app
                                .find(ticket)
                                .is_some_and(|t| t.status == Status::Working) =>
                        {
                            Check::Done
                        }
                        None => fail("it was not moved"),
                    }
                }
            }
            Step::MessageAgent { ticket, .. } | Step::SessionKeys { ticket, .. } => {
                let Some(at) = self.running.as_ref().and_then(|r| r.enter_at) else {
                    return Check::Fail("it was not sent".into());
                };
                if matches!(step, Step::SessionKeys { .. }) {
                    return Check::Done;
                }
                // the enter waits until it is known how far the agent's events were before it
                if now < at || in_flight(ui) {
                    return Check::Wait(None);
                }
                let marks = self.running.as_ref().and_then(|r| r.marks);
                if let Some(must) = marks {
                    match app.turns.remove(ticket) {
                        Some(Ok(t)) => {
                            let at = (app.computer.clone(), ticket.clone());
                            self.bases.insert(at, t.events);
                        }
                        Some(Err((_, e))) if must => {
                            return Check::Fail(format!(
                                "the text is in the prompt but was not sent: {e}"
                            ));
                        }
                        None if must => return Check::Wait(None),
                        _ => {}
                    }
                }
                let claim = claims_size(app.focused);
                match app.panes.get(ticket) {
                    Some(p) if p.try_send_typed(vec![b'\r'], claim) => Check::Done,
                    _ => Check::Fail(
                        "the text is in the prompt, but the session did not take the enter".into(),
                    ),
                }
            }
            Step::Act { name, .. } => {
                let opens = match name {
                    Act::NewTicket | Act::EditTicket => Some(BoxName::Ticket),
                    Act::NewProject => Some(BoxName::Project),
                    Act::GithubToken => Some(BoxName::GithubToken),
                    Act::ClaudeToken => Some(BoxName::ClaudeToken),
                    Act::Toolchains => Some(BoxName::Toolchains),
                    Act::Contexts => Some(BoxName::Contexts),
                    Act::RemoveProject => Some(BoxName::RemoveProject),
                    Act::AddComputer => Some(BoxName::Computer),
                    Act::McpPanel => Some(BoxName::Mcp),
                    Act::KeyList => Some(BoxName::KeyList),
                    Act::JumpBox => Some(BoxName::Jump),
                    _ => None,
                };
                if let Some(b) = opens {
                    return if ui.overlay.as_ref().map(boxes::name) == Some(b) {
                        // the new project form's contexts may still come
                        if in_flight(ui) {
                            Check::Wait(None)
                        } else {
                            Check::Done
                        }
                    } else if in_flight(ui) {
                        Check::Wait(Some(format!("opening {}", boxes::title(b))))
                    } else {
                        fail("it did not open")
                    };
                }
                match name {
                    Act::EnterSession => self.entered(actor, app, layout, ui, now).await,
                    Act::HandBack | Act::AskBeforeEachStep | Act::EditPlaybook if in_flight(ui) => {
                        Check::Wait(None)
                    }
                    // these only flash when they cannot do it
                    Act::NextNeedsYou if new_flash.is_some() => fail(""),
                    Act::OpenPullRequest
                    | Act::OpenRepository
                    | Act::Shell
                    | Act::RefreshAgents
                    | Act::StartServer
                    | Act::EditTicket
                    | Act::OpenTicket
                    | Act::OpenStep
                        if new_flash.is_some() && ui.jobs.is_empty() =>
                    {
                        fail("")
                    }
                    Act::HandBack | Act::AskBeforeEachStep | Act::EditPlaybook => match new_flash {
                        Some(t)
                            if !t.starts_with("handed back") && !t.starts_with("ask before") =>
                        {
                            Check::Fail(t)
                        }
                        _ => Check::Done,
                    },
                    _ => Check::Done,
                }
            }
            Step::Confirm { .. } | Step::BoxKeys { .. } => {
                if in_flight(ui) {
                    return Check::Wait(None);
                }
                match ui.overlay.as_ref() {
                    // a check over ssh or a server's answer shows in the box when it comes
                    Some(Overlay::ContextError { .. } | Overlay::PlaybookError { .. }) | None => {
                        Check::Done
                    }
                    Some(o) => match boxes::error(o) {
                        // a reason that stood there before the keys is not theirs
                        Some(e)
                            if matches!(step, Step::BoxKeys { .. })
                                && self
                                    .running
                                    .as_ref()
                                    .is_some_and(|r| r.error.as_deref() == Some(e.as_str())) =>
                        {
                            Check::Done
                        }
                        Some(e) => Check::Fail(e),
                        None => Check::Done,
                    },
                }
            }
            _ => Check::Done,
        }
    }

    /// `enter_session` is done once the keys go to the session.
    async fn entered<A: ApiLike>(
        &mut self,
        actor: &Actor<A>,
        app: &mut App,
        layout: &mut Layout,
        ui: &mut Ui,
        now: Instant,
    ) -> Check {
        if app.in_session {
            return Check::Done;
        }
        let Some(id) = app.agent_sel.clone() else {
            return Check::Fail("no agent is selected".into());
        };
        if app.panes.get(&id).is_some_and(|p| {
            matches!(
                p.state,
                PaneState::Live | PaneState::Ended | PaneState::Closed
            )
        }) {
            self.act(Action::EnterSession, actor, app, layout, ui, now)
                .await;
            if app.in_session {
                return Check::Done;
            }
        }
        Check::Wait(Some("connecting to the agent's session".into()))
    }
}

/// In tmux, and it does not pass on which pane is in front.
fn tmux_is_blind() -> bool {
    if std::env::var_os("TMUX").is_none() {
        return false;
    }
    let out = std::process::Command::new("tmux")
        .args(["show-options", "-gv", "focus-events"])
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output();
    !out.is_ok_and(|o| String::from_utf8_lossy(&o.stdout).trim() == "on")
}

/// The programs that print the clipboard's text.
#[cfg(not(test))]
fn clipboard_programs() -> &'static [(&'static str, &'static [&'static str])] {
    if cfg!(target_os = "macos") {
        &[("pbpaste", &[])]
    } else {
        &[
            ("wl-paste", &["--no-newline", "--type", "text"]),
            ("xclip", &["-selection", "clipboard", "-o"]),
            ("xsel", &["--clipboard", "--output"]),
        ]
    }
}

/// Whether `s` takes the owner out of the session they are in, or may.
fn leaves_session(s: &Step) -> bool {
    !matches!(
        s,
        Step::MoveTicket { .. }
            | Step::Answer { .. }
            | Step::WaitAgent { .. }
            | Step::StopWaiting
            | Step::Ignore
    )
}

fn in_flight(ui: &Ui) -> bool {
    ui.calls > 0 || ui.jobs.iter().any(|j| matches!(j, Job::Call { .. }))
}

fn part_of(p: PartName) -> Part {
    ALL.into_iter()
        .find(|x| context::part_name(*x) == p)
        .unwrap_or(Part::Board)
}

fn status_of(l: Lane) -> Status {
    match l {
        Lane::Backlog => Status::Backlog,
        Lane::Queued => Status::Queued,
        Lane::InReview => Status::InReview,
        Lane::Done => Status::Done,
    }
}

/// Show `p` and focus it, also out of another part's zoom.
///
/// The UI loop looks at the focus once a turn, and several steps run in one: what follows
/// the focus is told here.
fn show(app: &mut App, layout: &mut Layout, p: Part) {
    if layout.zoom.is_some_and(|z| z != p) {
        layout.zoom = None;
    }
    if !layout.visible(p) {
        layout.toggle(p);
    }
    layout.focus = p;
    settle(app, layout);
}

/// What follows the focus: whose details are shown, and that keys go into an agent's
/// session only while the agents part is looked at.
fn settle(app: &mut App, layout: &Layout) {
    app.focus_changed(layout.focus);
    if layout.focus != Part::Live {
        app.in_session = false;
    }
}

/// The details are asked for: with no ticket selected they are the project's.
fn details_of_project(app: &mut App, p: Part) {
    let ticket = app.ticket.as_deref().and_then(|id| app.find(id));
    if p == Part::Details && ticket.is_none() && app.project.is_some() {
        app.focus_changed(Part::Left);
    }
}

/// A step for the board closes a box that holds nothing; one with a text in it stays.
fn close_for_board(ui: &mut Ui) -> Result<(), String> {
    match &ui.overlay {
        None => Ok(()),
        Some(
            Overlay::Keys
            | Overlay::Jump(_)
            | Overlay::Search(_)
            | Overlay::Mcp(_)
            | Overlay::Reader(_)
            | Overlay::RemoveComputer(_)
            | Overlay::Remove(_),
        ) => {
            ui.overlay = None;
            Ok(())
        }
        Some(o) => Err(format!(
            "the {} box is open; save or close it first",
            boxes::title(boxes::name(o))
        )),
    }
}

fn open(ui: &mut Ui, b: BoxName) -> Result<&mut Overlay, String> {
    match &mut ui.overlay {
        Some(o) if boxes::name(o) == b => Ok(o),
        _ => Err(format!("the {} box is not open", boxes::title(b))),
    }
}

fn on_board(app: &App, ticket: &str) -> Result<crate::ticket::Ticket, String> {
    app.find(ticket)
        .cloned()
        .ok_or_else(|| format!("there is no ticket {ticket} on this board"))
}

fn computer_name(app: &App, name: &str) -> Result<String, String> {
    let mut names = app.computer_names.clone();
    names.extend(app.overview.iter().map(|s| s.name.clone()));
    names.push(app.computer.clone());
    boxes::pick(&names, name)
        .map(String::from)
        .ok_or_else(|| format!("no computer named {name}"))
}

/// The computer and the exact name of a project: the board's first, then the only other one.
fn find_project(
    app: &App,
    project: &str,
    computer: Option<&str>,
) -> Result<(String, String), String> {
    let computer = computer.map(|c| computer_name(app, c)).transpose()?;
    if computer.as_ref().is_none_or(|c| *c == app.computer)
        && let Some(p) = boxes::pick(&project_names(app), project)
    {
        return Ok((app.computer.clone(), p.to_string()));
    }
    let found: Vec<(String, String)> = app
        .overview
        .iter()
        .filter(|s| s.name != app.computer && computer.as_ref().is_none_or(|c| *c == s.name))
        .filter_map(|s| {
            let names: Vec<&str> = s.projects.iter().map(|p| p.name.as_str()).collect();
            boxes::pick(&names, project).map(|p| (s.name.clone(), p.to_string()))
        })
        .collect();
    match found.as_slice() {
        [one] => Ok(one.clone()),
        [] => Err(format!("no project named {project}")),
        many => Err(format!(
            "{project} is on {}; say which",
            many.iter()
                .map(|(c, _)| c.as_str())
                .collect::<Vec<_>>()
                .join(" and ")
        )),
    }
}

fn parse_keys(keys: &[String]) -> Result<Vec<KeyEvent>, String> {
    if keys.is_empty() || keys.len() > usize::from(MAX_COUNT) {
        return Err("no keys to press".into());
    }
    keys.iter()
        .map(|k| boxes::key(k).ok_or_else(|| format!("no key \"{}\"", clean(k))))
        .collect()
}

pub fn key_name(k: &KeyEvent) -> String {
    let mut s = String::new();
    if k.modifiers.contains(KeyModifiers::CONTROL) {
        s.push_str("ctrl-");
    }
    if k.modifiers.contains(KeyModifiers::ALT) {
        s.push_str("alt-");
    }
    if k.modifiers.contains(KeyModifiers::SHIFT) {
        s.push_str("shift-");
    }
    match k.code {
        KeyCode::Char(' ') => s.push_str("space"),
        KeyCode::Char(c) => s.push(c),
        KeyCode::BackTab => s.push_str("tab"),
        KeyCode::Esc => s.push_str("escape"),
        c => s.push_str(&format!("{c:?}").to_lowercase()),
    }
    s
}

/// The wheel over the agent's session; false when there is none that takes it.
fn scroll_session(app: &App, down: bool, n: u16) -> bool {
    let Some(p) = app
        .agent_sel
        .as_ref()
        .and_then(|id| app.panes.get(id))
        .filter(|p| p.state == PaneState::Live)
    else {
        return false;
    };
    let origin = app.pane_origin.get();
    let e = MouseEvent {
        kind: if down {
            MouseEventKind::ScrollDown
        } else {
            MouseEventKind::ScrollUp
        },
        column: origin.0,
        row: origin.1,
        modifiers: KeyModifiers::NONE,
    };
    let Some(bytes) = encode_mouse(&e, origin, app.pane_size.get(), p.modes()) else {
        return false;
    };
    // one turn of the wheel is a few lines
    for _ in 0..n.min(50) {
        p.send(bytes.clone());
    }
    true
}

/// A step in the owner's words.
pub fn describe(s: &Step) -> String {
    let part = |p: &PartName| match p {
        PartName::Projects => "projects",
        PartName::Board => "the board",
        PartName::Agents => "the agents",
        PartName::Details => "the details",
    };
    let way = |d: &Direction| format!("{d:?}").to_lowercase();
    let out = match s {
        Step::GoComputer { computer } => format!("go to {computer}"),
        Step::GoProject { project, .. } => format!("go to {project}"),
        Step::GoTicket { ticket, .. } => format!("go to {ticket}"),
        Step::GoAgent { ticket, .. } => format!("go to the agent on {ticket}"),
        Step::Focus { part: p } => format!("go to {}", part(p)),
        Step::Show { part: p } => format!("show {}", part(p)),
        Step::Hide { part: p } => format!("hide {}", part(p)),
        Step::Zoom { part: Some(p) } => format!("zoom {}", part(p)),
        Step::Zoom { part: None } => "leave the zoom".into(),
        Step::Resize { part: p, bigger } => {
            format!("{} {}", part(p), if *bigger { "bigger" } else { "smaller" })
        }
        Step::Select { direction, count } => match count {
            0 | 1 => way(direction),
            n => format!("{} {n}", way(direction)),
        },
        Step::Scroll {
            part: p, direction, ..
        } => format!("scroll {} {}", part(p), way(direction)),
        Step::MoveTicket { ticket, to } => {
            format!(
                "{ticket} to {}",
                format!("{:?}", status_of(*to)).to_lowercase()
            )
        }
        Step::Search { text } if text.trim().is_empty() => "clear the search".into(),
        Step::Search { text } => format!("search \"{text}\""),
        Step::Act {
            name,
            ticket,
            project,
        } => {
            let n = serde_json::to_value(name)
                .ok()
                .and_then(|v| v.as_str().map(|s| s.replace('_', " ")))
                .unwrap_or_default();
            match ticket.as_ref().or(project.as_ref()) {
                Some(t) => format!("{n} ({t})"),
                None => n,
            }
        }
        Step::RemoveComputer { computer } => format!("remove computer {computer}"),
        Step::MessageAgent { ticket, .. } => format!("message the agent on {ticket}"),
        Step::SessionKeys { ticket, keys } => {
            format!("press {} in the session of {ticket}", keys.join(", "))
        }
        Step::Fill { field, value, .. } => format!("{}: {value}", field.replace('_', " ")),
        Step::Toggle { item, .. } => format!("switch {item}"),
        Step::BoxKeys { keys, .. } => format!("press {}", keys.join(", ")),
        Step::Confirm { r#box } => format!("confirm {}", boxes::title(*r#box)),
        Step::Close { r#box } => format!("close {}", boxes::title(*r#box)),
        Step::PasteToken { .. } => "paste the token".into(),
        Step::WaitAgent { ticket } => format!("wait for the agent on {ticket}"),
        Step::StopWaiting => "stop waiting".into(),
        Step::Ignore => "nothing".into(),
        Step::LookAgain { .. } => "look again".into(),
        Step::Answer { .. } => "answer".into(),
        Step::Ask { .. } => "ask".into(),
    };
    let out = clean(&boxes::plain(&out, false));
    match out.char_indices().nth(80) {
        Some((i, _)) => format!("{}…", &out[..i]),
        None => out,
    }
}
