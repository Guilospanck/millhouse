//! The guided setup screen's state and keys. No drawing and no I/O: a key or a report goes
//! in, the [`Effect`]s the runner must carry out come out.

use crate::setup::guided::{CLAUDE_TOKEN_PREFIX, NeedsYou, Outcome, Report, TokenSaid};
use crate::setup_state::{Ran, SetupState, StepId, StepResult};
use crate::tui::forms::FormOut;
use crate::tui::pane::keys::{encode_key, encode_paste};
use crate::tui::pane::{Pane, PaneEv};
use crate::tui::token_box::{Masked, Secret};
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use std::collections::BTreeMap;
use std::sync::OnceLock;
use time::{OffsetDateTime, UtcOffset};

/// This computer's UTC offset, read by [`read_local_offset`].
static LOCAL_OFFSET: OnceLock<UtcOffset> = OnceLock::new();

/// Read this computer's UTC offset for the "last run" times. Call it before a second
/// thread starts (before the tokio runtime): the `time` crate refuses to read it later.
pub fn read_local_offset() {
    if let Ok(o) = UtcOffset::current_local_offset() {
        let _ = LOCAL_OFFSET.set(o);
    }
}

/// The offset read at start, else one read now (refused with more than one thread), else
/// UTC.
fn local_offset(read: Option<UtcOffset>, now: impl FnOnce() -> Option<UtcOffset>) -> UtcOffset {
    read.or_else(now).unwrap_or(UtcOffset::UTC)
}

/// What the bottom line calls the computer the setup runs on.
pub fn this_computer_label() -> &'static str {
    crate::computers::this_computer()
}

/// What a refused token paste says.
pub const BAD_TOKEN: &str = "that does not look like a token from claude setup-token: it starts with sk-ant-oat01- and has only letters, digits, - and _";

/// `sk-ant-oat01-` and then letters, digits, `-` and `_` only, as `claude setup-token`
/// prints it. Anything else (a copy that took the screen's frame or other words with it)
/// is refused before it reaches osh.
pub fn token_shape_ok(t: &str) -> bool {
    t.strip_prefix(CLAUDE_TOKEN_PREFIX).is_some_and(|rest| {
        !rest.is_empty()
            && rest
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    })
}

/// A line of the setup list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Row {
    Welcome,
    Step(StepId),
    Done,
}

#[derive(Debug, Clone, PartialEq)]
pub enum StepView {
    NotYet,
    Running,
    NeedsYou(NeedsYou),
    Passed {
        note: Option<String>,
    },
    Failed {
        error: String,
        at: OffsetDateTime,
        ran: Vec<Ran>,
        /// Read from the state file at start: the screen says "failed last time".
        earlier: bool,
    },
    Skipped,
}

/// What `enter` does on the done screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Then {
    OpenBoard,
    Continue,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Job {
    Verify,
    Act,
    Store,
    /// The check after `osh setup` ended in the pane.
    AfterPane,
    /// The check after an install ended in the pane.
    AfterInstall,
    /// Stop the older server that holds the port, then start the new one.
    Replace,
}

/// What the pane runs. One at a time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaneJob {
    InstallOsh,
    /// Upgrades an osh that is older than millhouse needs.
    UpgradeOsh,
    OshSetup,
    InstallClaude,
    /// `claude setup-token`: the owner signs in and copies the token it prints. millhouse
    /// never reads the token from the pane; the owner pastes it into the field.
    SetupToken,
    /// `millhouse voice setup`.
    SetUpVoice,
}

impl PaneJob {
    /// The step the pane is drawn under.
    pub fn step(self) -> StepId {
        match self {
            PaneJob::InstallOsh | PaneJob::UpgradeOsh | PaneJob::OshSetup => StepId::OshSandboxes,
            PaneJob::InstallClaude => StepId::ClaudeCode,
            PaneJob::SetupToken => StepId::ClaudeAgents,
            PaneJob::SetUpVoice => StepId::Voice,
        }
    }

    /// The pane's title.
    pub fn label(self) -> &'static str {
        match self {
            PaneJob::InstallOsh => "osh install",
            PaneJob::UpgradeOsh => "osh upgrade",
            PaneJob::OshSetup => "osh setup",
            PaneJob::InstallClaude => "Claude Code install",
            PaneJob::SetupToken => "claude setup-token",
            PaneJob::SetUpVoice => "voice setup",
        }
    }
}

/// Work for the runner.
#[derive(Debug)]
pub enum Effect {
    Run(StepId, Job),
    /// The pasted token, and whether it is stored without the pre-check (`y` after one
    /// that could not tell).
    StoreToken(Secret, bool),
    RunPane(PaneJob),
    Record(StepId, Option<StepResult>),
    Finish,
    Quit,
}

pub struct Guided {
    pub views: BTreeMap<StepId, StepView>,
    /// The row on show (j/k only look).
    pub shown: Row,
    /// The row the work is at.
    pub current: Row,
    pub pane: Option<Pane>,
    /// What the pane runs, or ran last.
    pub pane_job: Option<PaneJob>,
    /// How the last pane ended: its job and exit code.
    pub last_exit: Option<(PaneJob, Option<i32>)>,
    pub pane_running: bool,
    pub in_pane: bool,
    pub token: Masked,
    pub token_focus: bool,
    /// A copy of the token sent, kept until its answer: only a pre-check that could not
    /// tell keeps it longer (for `y`). Zeroed when dropped.
    pub pending: Option<Secret>,
    pub flash: Option<String>,
    pub help: bool,
    pub quit_armed: bool,
    pub then: Then,
    /// Only voice control is on offer, to an owner whose setup is done: nothing else is
    /// checked, and a skip goes straight on.
    pub offer: bool,
    /// The owner is at another computer, where the microphone is too.
    pub ssh: bool,
    pub port: u16,
    pub tz: UtcOffset,
    pub tick: usize,
}

fn position(r: Row) -> usize {
    match r {
        Row::Welcome => 0,
        Row::Step(s) => 1 + StepId::ALL.iter().position(|x| *x == s).unwrap_or(0),
        Row::Done => StepId::ALL.len() + 1,
    }
}

fn is_ctrl_bracket(k: &KeyEvent) -> bool {
    (k.modifiers.contains(KeyModifiers::CONTROL) && matches!(k.code, KeyCode::Char(']' | '5')))
        || k.code == KeyCode::Char('\u{1d}')
}

impl Guided {
    pub fn new(
        state: &SetupState,
        start: Option<StepId>,
        then: Then,
        port: u16,
    ) -> (Guided, Vec<Effect>) {
        let mut views = BTreeMap::new();
        let mut effects = Vec::new();
        let offer = start == Some(StepId::Voice);
        for id in StepId::ALL {
            let view = match state.steps.get(&id) {
                Some(StepResult::Passed { .. }) => {
                    if !offer {
                        effects.push(Effect::Run(id, Job::Verify));
                    }
                    StepView::Passed { note: None }
                }
                Some(StepResult::Failed { at, error, ran }) => StepView::Failed {
                    error: error.clone(),
                    at: *at,
                    ran: ran.clone(),
                    earlier: true,
                },
                Some(StepResult::Skipped { .. }) => StepView::Skipped,
                None => StepView::NotYet,
            };
            views.insert(id, view);
        }
        let mut g = Guided {
            views,
            shown: Row::Welcome,
            current: Row::Welcome,
            pane: None,
            pane_job: None,
            last_exit: None,
            pane_running: false,
            in_pane: false,
            token: Masked::default(),
            token_focus: false,
            pending: None,
            flash: None,
            help: false,
            quit_armed: false,
            then,
            offer,
            ssh: false,
            port,
            tz: local_offset(LOCAL_OFFSET.get().copied(), || {
                UtcOffset::current_local_offset().ok()
            }),
            tick: 0,
        };
        g.current = match start {
            Some(s) => Row::Step(s),
            None if state.steps.is_empty() => Row::Welcome,
            None => g.next_row(),
        };
        g.shown = g.current;
        effects.extend(g.arrive());
        (g, effects)
    }

    /// The first required step not passed, else the first optional one neither passed nor
    /// skipped, else done.
    fn next_row(&self) -> Row {
        if self.offer {
            return Row::Done;
        }
        let passed = |s: StepId| matches!(self.views.get(&s), Some(StepView::Passed { .. }));
        if let Some(s) = StepId::REQUIRED.iter().find(|s| !passed(**s)) {
            return Row::Step(*s);
        }
        StepId::OPTIONAL
            .into_iter()
            .find(|s| !passed(*s) && *self.view(*s) != StepView::Skipped)
            .map_or(Row::Done, Row::Step)
    }

    fn advance(&mut self) -> Vec<Effect> {
        self.current = self.next_row();
        self.shown = self.current;
        self.arrive()
    }

    /// Voice control says at once what it lacks, or passes: its check changes nothing.
    fn arrive(&mut self) -> Vec<Effect> {
        if self.current == Row::Step(StepId::Voice) && *self.view(StepId::Voice) == StepView::NotYet
        {
            return self.act(StepId::Voice);
        }
        Vec::new()
    }

    /// The step's view; `NotYet` for a step missing from the map (`new` puts every step in).
    pub fn view(&self, s: StepId) -> &StepView {
        static NOT_YET: StepView = StepView::NotYet;
        self.views.get(&s).unwrap_or(&NOT_YET)
    }

    pub fn required_done(&self) -> usize {
        StepId::REQUIRED
            .iter()
            .filter(|s| matches!(self.view(**s), StepView::Passed { .. }))
            .count()
    }

    fn current_step(&self) -> Option<StepId> {
        match self.current {
            Row::Step(s) => Some(s),
            _ => None,
        }
    }

    pub fn report(
        &mut self,
        step: StepId,
        job: Job,
        r: Report,
        now: OffsetDateTime,
    ) -> Vec<Effect> {
        let mut fx = Vec::new();
        // The copy of a sent token outlives the answer only for `y` (store it anyway).
        if job == Job::Store && !Self::unchecked(&r.outcome) {
            self.pending = None;
        }
        match r.outcome {
            Outcome::Passed { note } => {
                self.views.insert(step, StepView::Passed { note });
                if job != Job::Verify {
                    fx.push(Effect::Record(step, Some(StepResult::Passed { at: now })));
                    fx.extend(self.advance());
                }
            }
            Outcome::NeedsYou(n) => {
                // After an install, osh setup follows in the same pane: one step for the owner.
                if matches!(job, Job::Act | Job::AfterInstall)
                    && matches!(n, NeedsYou::RunOshSetup { .. })
                {
                    self.views.insert(step, StepView::NeedsYou(n));
                    // One pane at a time: a second would kill the first.
                    if !self.pane_running {
                        fx.extend(self.start_pane(PaneJob::OshSetup));
                    }
                    return fx;
                }
                // The optional step's check itself failing (`claude` timed out, say) does
                // not say it is undone: its record stays.
                let check_failed = matches!(n, NeedsYou::NotConnected { why: Some(_) });
                self.views.insert(step, StepView::NeedsYou(n));
                if job == Job::Verify {
                    if !check_failed {
                        fx.push(Effect::Record(step, None));
                    }
                    self.step_back(step);
                }
            }
            Outcome::Failed(e) if e.is_empty() => {
                self.views.insert(step, StepView::NotYet);
                // The server step's fix is automatic (any gated command starts the server),
                // so a server that is merely not running now keeps its record.
                if step != StepId::MillhouseServer {
                    fx.push(Effect::Record(step, None));
                }
                self.step_back(step);
            }
            Outcome::Failed(error) => {
                // A step that passed before and now fails its check goes back, as above.
                if job == Job::Verify {
                    self.step_back(step);
                }
                self.views.insert(
                    step,
                    StepView::Failed {
                        error: error.clone(),
                        at: now,
                        ran: r.ran.clone(),
                        earlier: false,
                    },
                );
                // A verify whose check itself errored or timed out does not say the step
                // is undone: its Passed record stays.
                if job != Job::Verify {
                    fx.push(Effect::Record(
                        step,
                        Some(StepResult::Failed {
                            at: now,
                            error,
                            ran: r.ran,
                        }),
                    ));
                }
            }
        }
        fx
    }

    /// A step that no longer holds, before the current one: go back to it.
    fn step_back(&mut self, step: StepId) {
        if position(Row::Step(step)) < position(self.current) {
            self.current = Row::Step(step);
            self.shown = self.current;
        }
    }

    pub fn pane_event(&mut self, conn: u64, ev: PaneEv) -> Vec<Effect> {
        let Some(p) = self.pane.as_mut() else {
            return Vec::new();
        };
        if p.conn() != conn {
            return Vec::new();
        }
        let code = match ev {
            PaneEv::Exit(c) => Some(c),
            _ => None,
        };
        p.apply(ev);
        let Some(code) = code else {
            return Vec::new();
        };
        self.pane_running = false;
        self.in_pane = false;
        let job = self.pane_kind();
        self.last_exit = Some((job, code));
        let check = match job {
            PaneJob::OshSetup => Job::AfterPane,
            PaneJob::InstallOsh
            | PaneJob::UpgradeOsh
            | PaneJob::InstallClaude
            | PaneJob::SetUpVoice => Job::AfterInstall,
            PaneJob::SetupToken => {
                // The field opens for the token the owner copies from the pane; a failed or
                // stopped run printed none (the screen says how it ended).
                if code == Some(0)
                    && self.current == Row::Step(StepId::ClaudeAgents)
                    && matches!(
                        self.view(StepId::ClaudeAgents),
                        StepView::NeedsYou(NeedsYou::ClaudeToken { .. })
                    )
                {
                    self.token_focus = true;
                }
                return Vec::new();
            }
        };
        // Running until the check answers, so `enter` cannot start a second pane meanwhile.
        self.views.insert(job.step(), StepView::Running);
        vec![Effect::Run(job.step(), check)]
    }

    /// Run `job` in the pane, and put the keys there.
    fn start_pane(&mut self, job: PaneJob) -> Vec<Effect> {
        self.pane_running = true;
        self.in_pane = true;
        self.pane_job = Some(job);
        self.last_exit = None;
        vec![Effect::RunPane(job)]
    }

    /// What the pane runs, or ran last (`osh setup` when nothing says).
    pub fn pane_kind(&self) -> PaneJob {
        self.pane_job.unwrap_or(PaneJob::OshSetup)
    }

    /// What the pane runs now, when it runs.
    fn running_label(&self) -> &'static str {
        self.pane_kind().label()
    }

    /// What `r`, `s` and `y` say while the pane still runs.
    fn pane_still_runs(&self) -> String {
        format!(
            "{} is still running: enter goes back to it",
            self.running_label()
        )
    }

    pub fn paste(&mut self, text: &str) -> Vec<Effect> {
        if self.in_pane {
            if let Some(p) = &self.pane {
                p.send_typed(encode_paste(text, p.modes()), true);
            }
        } else if self.token_focus {
            self.token.paste_copied(text);
            self.flash = None;
            if self.token.take_refused() {
                self.flash = Some("that paste is too long for a token".into());
            }
        }
        Vec::new()
    }

    /// `now` stamps what a key records (a skip).
    pub fn key(&mut self, k: KeyEvent, now: OffsetDateTime) -> Vec<Effect> {
        if k.kind == KeyEventKind::Release {
            return Vec::new();
        }
        if self.in_pane {
            if is_ctrl_bracket(&k) {
                self.in_pane = false;
            } else if let Some(p) = &self.pane
                && let Some(bytes) = encode_key(&k, p.modes())
            {
                p.send_typed(bytes, true);
            }
            return Vec::new();
        }
        self.flash = None;
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        if ctrl && k.code == KeyCode::Char('c') {
            return vec![Effect::Quit];
        }
        if self.help {
            self.help = false;
            return Vec::new();
        }
        if self.token_focus {
            return self.token_key(k);
        }
        if ctrl
            || k.modifiers
                .intersects(KeyModifiers::ALT | KeyModifiers::SUPER)
        {
            return Vec::new();
        }
        if k.code != KeyCode::Char('q') {
            self.quit_armed = false;
        }
        match k.code {
            KeyCode::Char('?') => self.help = true,
            // "not now": the board opens, and it is not asked at every start
            KeyCode::Char('q') | KeyCode::Esc if self.offers_now() => return self.skip(now),
            KeyCode::Char('q') => {
                if self.pane_running && !self.quit_armed {
                    self.quit_armed = true;
                    self.flash = Some(format!(
                        "{} is still running: q again stops it and quits",
                        self.running_label()
                    ));
                } else {
                    return vec![Effect::Quit];
                }
            }
            KeyCode::Char('j') | KeyCode::Down => self.look(1),
            KeyCode::Char('k') | KeyCode::Up => self.look(-1),
            KeyCode::Esc => self.shown = self.current,
            KeyCode::Enter => return self.enter(),
            KeyCode::Char('r') => return self.retry(),
            KeyCode::Char('s') => return self.skip(now),
            KeyCode::Char('y') => return self.yes(),
            _ => {}
        }
        Vec::new()
    }

    fn look(&mut self, d: isize) {
        let rows = StepId::ALL.len() as isize;
        let at = position(self.shown) as isize;
        let to = (at + d).clamp(1, rows);
        // from the welcome or done screen, k stays out of the way: j goes to step one,
        // k from done goes to the last step
        self.shown = Row::Step(StepId::ALL[(to - 1) as usize]);
    }

    fn running(&self) -> bool {
        self.current_step()
            .is_some_and(|s| *self.view(s) == StepView::Running)
    }

    fn enter(&mut self) -> Vec<Effect> {
        if let Some(s) = self.skipped_before() {
            self.current = self.shown;
            return self.act(s);
        }
        if self.shown != self.current {
            self.shown = self.current;
            return Vec::new();
        }
        if self.current == Row::Welcome {
            self.current = Row::Step(StepId::OshSandboxes);
            self.shown = self.current;
            return Vec::new();
        }
        let Some(step) = self.current_step() else {
            return vec![Effect::Finish];
        };
        if self.running() {
            return Vec::new();
        }
        if self.pane_running {
            // Back into the pane of this step; never a second pane.
            if self.pane_kind().step() == step {
                self.in_pane = true;
            } else {
                self.flash = Some(self.pane_still_runs());
            }
            return Vec::new();
        }
        match self.view(step).clone() {
            StepView::NotYet => self.act(step),
            StepView::NeedsYou(NeedsYou::RunOshSetup { .. }) => self.start_pane(PaneJob::OshSetup),
            StepView::NeedsYou(NeedsYou::ClaudeToken { .. }) => {
                // A new paste: the offer to store the last one anyway ends.
                self.pending = None;
                self.token_focus = true;
                Vec::new()
            }
            StepView::NeedsYou(_) => self.act(step),
            _ => Vec::new(),
        }
    }

    /// Skipped voice control on show, when everything else is done: `enter` takes it up again.
    fn skipped_before(&self) -> Option<StepId> {
        match self.shown {
            Row::Step(s @ StepId::Voice)
                if self.current == Row::Done && *self.view(s) == StepView::Skipped =>
            {
                Some(s)
            }
            _ => None,
        }
    }

    /// Voice control is on offer, and nothing runs for it.
    pub fn offers_now(&self) -> bool {
        self.offer
            && !self.pane_running
            && self.shown == self.current
            && self.current == Row::Step(StepId::Voice)
            && !self.running()
    }

    fn act(&mut self, step: StepId) -> Vec<Effect> {
        self.views.insert(step, StepView::Running);
        vec![Effect::Run(step, Job::Act)]
    }

    fn retry(&mut self) -> Vec<Effect> {
        let Some(step) = self.current_step() else {
            return Vec::new();
        };
        // Only on the step the work is at: r/s on a row just looked at would act on a step
        // the owner cannot see the state of.
        if self.shown != self.current || self.running() {
            return Vec::new();
        }
        // The pane still runs: as `enter`, never a second one.
        if self.pane_running {
            self.flash = Some(self.pane_still_runs());
            return Vec::new();
        }
        match self.view(step) {
            StepView::Failed { .. } | StepView::NeedsYou(_) => self.act(step),
            _ => Vec::new(),
        }
    }

    /// `y`: install what is missing, or run `claude setup-token`, in the pane.
    fn yes(&mut self) -> Vec<Effect> {
        let Some(step) = self.current_step() else {
            return Vec::new();
        };
        if self.shown != self.current || self.running() {
            return Vec::new();
        }
        // Not a pane: the older server is stopped and the new one started in the background.
        if let StepView::NeedsYou(NeedsYou::OldServer { pid: Some(_), .. }) = self.view(step) {
            if self.pane_running {
                self.flash = Some(self.pane_still_runs());
                return Vec::new();
            }
            self.views.insert(step, StepView::Running);
            return vec![Effect::Run(step, Job::Replace)];
        }
        // After a pre-check that could not tell: store the kept token anyway.
        if step == StepId::ClaudeAgents
            && Self::unchecked_view(self.view(step))
            && let Some(t) = self.pending.take()
        {
            self.views.insert(step, StepView::Running);
            return vec![Effect::StoreToken(t, true)];
        }
        let job = match self.view(step) {
            StepView::NeedsYou(NeedsYou::InstallOsh { .. }) => PaneJob::InstallOsh,
            StepView::NeedsYou(NeedsYou::UpgradeOsh { .. }) => PaneJob::UpgradeOsh,
            StepView::NeedsYou(NeedsYou::InstallClaude { .. }) => PaneJob::InstallClaude,
            StepView::NeedsYou(NeedsYou::ClaudeToken { .. }) => PaneJob::SetupToken,
            StepView::NeedsYou(NeedsYou::SetUpVoice { .. }) => PaneJob::SetUpVoice,
            _ => return Vec::new(),
        };
        if self.pane_running {
            self.flash = Some(self.pane_still_runs());
            return Vec::new();
        }
        self.start_pane(job)
    }

    fn skip(&mut self, now: OffsetDateTime) -> Vec<Effect> {
        // As in `retry`: only on the step the work is at.
        if self.pane_running {
            self.flash = Some(self.pane_still_runs());
            return Vec::new();
        }
        let Some(step) = self.current_step().filter(|s| !s.required()) else {
            return Vec::new();
        };
        if self.shown != self.current
            || self.running()
            || matches!(self.view(step), StepView::Passed { .. })
        {
            return Vec::new();
        }
        self.views.insert(step, StepView::Skipped);
        let mut fx = vec![Effect::Record(step, Some(StepResult::Skipped { at: now }))];
        fx.extend(self.advance());
        if self.offer {
            fx.push(Effect::Finish);
        }
        fx
    }

    fn token_key(&mut self, k: KeyEvent) -> Vec<Effect> {
        match self.token.key(k) {
            FormOut::None => Vec::new(),
            FormOut::Cancel => {
                self.token_focus = false;
                Vec::new()
            }
            FormOut::Submit => {
                // keep only the trimmed text in the field
                let taken = self.token.take();
                let t = taken.expose().trim();
                if t.is_empty() {
                    self.flash = Some("paste the token first".into());
                    return Vec::new();
                }
                let good = token_shape_ok(t);
                self.token.paste(t);
                drop(taken);
                if !good {
                    self.flash = Some(BAD_TOKEN.into());
                    return Vec::new();
                }
                self.token_focus = false;
                // The ended `claude setup-token` pane shows the token: forget it too.
                if self.pane_job == Some(PaneJob::SetupToken) && !self.pane_running {
                    self.pane = None;
                }
                self.views.insert(StepId::ClaudeAgents, StepView::Running);
                let t = self.token.take();
                self.pending = Some(t.copy());
                vec![Effect::StoreToken(t, false)]
            }
        }
    }

    /// Whether a store's answer is a pre-check that could not tell.
    fn unchecked(o: &Outcome) -> bool {
        matches!(
            o,
            Outcome::NeedsYou(NeedsYou::ClaudeToken {
                said: Some(TokenSaid::Unchecked(_))
            })
        )
    }

    fn unchecked_view(v: &StepView) -> bool {
        matches!(
            v,
            StepView::NeedsYou(NeedsYou::ClaudeToken {
                said: Some(TokenSaid::Unchecked(_))
            })
        )
    }

    /// The bottom line: its left words and its key pairs.
    pub fn hint(&self) -> (Vec<String>, Vec<(&'static str, &'static str)>) {
        let mut left = vec![
            format!(
                "{} of {} required done",
                self.required_done(),
                StepId::REQUIRED.len()
            ),
            this_computer_label().to_string(),
        ];
        if self.in_pane {
            left.insert(0, format!("keys go to {}", self.running_label()));
            return (left, vec![("ctrl-]", "leave the pane")]);
        }
        let keys = if self.token_focus {
            if self.token.is_empty() {
                vec![("esc", "back")]
            } else {
                vec![("enter", "store"), ("backspace", "clear"), ("esc", "back")]
            }
        } else {
            match self.shown {
                Row::Welcome => vec![
                    ("j/k", "step"),
                    ("enter", "start"),
                    ("q", "quit"),
                    ("?", "keys"),
                ],
                Row::Done => vec![
                    (
                        "enter",
                        match self.then {
                            Then::OpenBoard => "open the board",
                            Then::Continue => "continue",
                        },
                    ),
                    ("q", "quit"),
                ],
                Row::Step(s) => match self.view(s) {
                    StepView::Failed { .. } => vec![
                        ("r", "try again"),
                        ("j/k", "step"),
                        ("q", "quit"),
                        ("?", "keys"),
                    ],
                    StepView::Skipped if self.skipped_before().is_some() => vec![
                        ("enter", "set it up"),
                        ("j/k", "step"),
                        ("esc", "back"),
                        ("q", "quit"),
                    ],
                    StepView::Running | StepView::Passed { .. } | StepView::Skipped => {
                        vec![("j/k", "step"), ("q", "quit"), ("?", "keys")]
                    }
                    StepView::NeedsYou(
                        NeedsYou::InstallOsh { .. }
                        | NeedsYou::UpgradeOsh { .. }
                        | NeedsYou::InstallClaude { .. },
                    ) if !self.pane_running => {
                        let upgrade = matches!(
                            self.view(s),
                            StepView::NeedsYou(NeedsYou::UpgradeOsh { .. })
                        );
                        vec![
                            ("y", if upgrade { "upgrade it" } else { "install it" }),
                            ("r", "check again"),
                            ("j/k", "step"),
                            ("q", "quit"),
                        ]
                    }
                    StepView::NeedsYou(NeedsYou::SetUpVoice { .. }) if self.offers_now() => vec![
                        ("y", "set it up"),
                        ("s", "not now, open the board"),
                        ("r", "check again"),
                    ],
                    StepView::NeedsYou(NeedsYou::SetUpVoice { .. }) if !self.pane_running => vec![
                        ("y", "set it up"),
                        ("s", "skip, do it later"),
                        ("r", "check again"),
                        ("q", "quit"),
                    ],
                    StepView::NeedsYou(NeedsYou::OldServer { pid, .. }) if !self.pane_running => {
                        let mut keys = Vec::new();
                        if pid.is_some() {
                            keys.push(("y", "stop it and start the new one"));
                        }
                        keys.extend([("r", "check again"), ("j/k", "step"), ("q", "quit")]);
                        keys
                    }
                    StepView::NeedsYou(NeedsYou::PortTaken { .. }) if !self.pane_running => {
                        vec![("r", "check again"), ("j/k", "step"), ("q", "quit")]
                    }
                    v @ StepView::NeedsYou(NeedsYou::ClaudeToken { .. })
                        if !self.pane_running
                            && self.pending.is_some()
                            && Self::unchecked_view(v) =>
                    {
                        vec![
                            ("y", "store it anyway"),
                            ("enter", "paste another token"),
                            ("j/k", "step"),
                            ("q", "quit"),
                        ]
                    }
                    StepView::NeedsYou(NeedsYou::ClaudeToken { .. }) if !self.pane_running => vec![
                        ("y", "run claude setup-token"),
                        ("enter", "paste the token"),
                        ("j/k", "step"),
                        ("q", "quit"),
                    ],
                    _ if s == StepId::ConnectClaude => vec![
                        ("enter", "connect"),
                        ("s", "skip, do it later"),
                        ("esc", "back"),
                        ("q", "quit"),
                    ],
                    _ => vec![
                        ("enter", "go"),
                        ("j/k", "step"),
                        ("q", "quit"),
                        ("?", "keys"),
                    ],
                },
            }
        };
        (left, keys)
    }
}

#[cfg(test)]
mod tests;
