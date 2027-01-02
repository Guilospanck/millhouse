//! What the terminal app knows: tickets, projects, the runner and the live agents. No I/O.

use super::agents::{AgentKey, Agents};
use super::client::Msg;
use super::toasts::{self, Kind, Target, Toast, Toasts};
use crate::computers::overview::{LinkState, Summary};
use crate::computers::this_computer;
use crate::live::Event;
use crate::ticket::{Context, Status, Ticket};
use crate::transcripts::RunInfo;
use serde_json::Value;
use std::cell::Cell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::{Duration, Instant};

const FLASH: Duration = Duration::from_secs(5);
/// How often the runs are asked for again while an ended step's save is not listed.
pub const SAVE_RETRY_EVERY: Duration = Duration::from_secs(2);
/// How many times they are asked for, at most, for one ended step.
pub const SAVE_RETRIES: u8 = 15;

/// An ended step try whose saved file the runs do not list yet.
#[derive(Debug, Clone, PartialEq)]
pub struct SaveWait {
    /// The run's start stamp, when the runner gave it.
    pub run: Option<String>,
    pub index: u64,
    pub attempt: u64,
    /// Times the runs were marked out of date for it.
    pub tries: u8,
    /// When it is due again (`None`: now).
    pub next: Option<Instant>,
}
/// A board to show: a computer, and the project and ticket selected on it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoardChoice {
    pub computer: String,
    pub project: Option<String>,
    pub ticket: Option<String>,
}

pub struct App {
    /// The computer whose board this is: `this Mac` or a name from `computers.toml`.
    pub computer: String,
    /// Every computer as this Mac's server last summed it up (this Mac first).
    pub overview: Vec<Summary>,
    /// The board's computer is off (or its server is not running): the board is empty and
    /// says so; nothing is loaded until it is back.
    pub off: bool,
    /// The board the UI loop is to show next (it takes it, see `run::switch_board`).
    pub board_request: Option<BoardChoice>,
    /// The computer `tui --computer NAME` named: its first project is chosen at start.
    pub start_computer: Option<String>,
    /// Whether a board was chosen yet (the first overview chooses one, once).
    pub chosen: bool,
    /// Every computer name the jump box can switch to (this Mac first).
    pub computer_names: Vec<String>,
    pub tickets: Vec<Ticket>,
    pub projects: Vec<Value>,
    pub runner: Option<Value>,
    pub computers: Option<Value>,
    pub cost: Option<Value>,
    pub usage: Option<Value>,
    /// Ticket id -> its plan, fetched when first needed.
    pub plans: BTreeMap<String, Value>,
    /// Project name -> its playbook as the server shows it, fetched when first needed.
    pub playbooks: BTreeMap<String, crate::playbooks::PlaybookView>,
    /// Whether the details part shows the selected project (focus last sat on the projects
    /// part) instead of the selected ticket.
    pub details_project: bool,
    /// Project name -> why its playbook could not be fetched; cleared on reload.
    pub playbook_errors: BTreeMap<String, String>,
    pub agents: BTreeMap<String, Agents>,
    pub project: Option<String>,
    pub ticket: Option<String>,
    pub agent: AgentKey,
    pub followed: Option<String>,
    /// The ticket the agents view has selected (always one of `agent_rows`), or none.
    pub agent_sel: Option<String>,
    /// Rows the agents list is scrolled down.
    pub agents_scroll: Cell<usize>,
    /// The selection and list height the list was last scrolled for (set by the drawing).
    pub agents_seen: std::cell::RefCell<(Option<String>, u16)>,
    /// Rows the agents list was last drawn in (set by the drawing).
    pub agents_height: Cell<u16>,
    pub reachable: bool,
    /// `serve --detach` is running for this board (set by `S`, cleared when it ends).
    pub starting: bool,
    pub flash: Option<(String, Instant)>,
    /// Set when a stream came back or the board changed: the UI loop reloads and clears it.
    pub needs_reload: bool,
    /// True once a board load has succeeded; before it the board says "loading...".
    pub loaded_once: bool,
    /// The board's generation: raised when the board is replaced, so a load, fetch or call
    /// that was started for the old board is not applied to the new one.
    pub board_gen: u64,
    /// Animation step for spinners; the UI loop bumps it.
    pub tick: usize,
    /// Ticket id -> its saved runs, fetched when the details show the ticket and again when
    /// its run ends.
    pub runs: BTreeMap<String, Vec<RunInfo>>,
    /// Tickets whose cached runs are out of date (their run ended): fetched again.
    pub runs_stale: std::collections::BTreeSet<String>,
    /// Tickets the runner held at the last check, to see a run end.
    pub running_seen: std::collections::BTreeSet<String>,
    /// The (step, try, run start) the runner had each ticket in at the last check, to see a
    /// step end.
    pub step_seen: BTreeMap<String, (u64, u64, Option<String>)>,
    /// The steps summary's row the details have selected (an index into `step_rows`).
    pub details_step: Option<usize>,
    /// Earlier runs (their start stamps) shown expanded in the steps summary.
    pub runs_open: std::collections::BTreeSet<String>,
    /// Set by a step move: the next drawing scrolls the details to the selected row.
    pub details_follow: Cell<bool>,
    /// The scroll the drawing moved the details to (to show the selected step); the next
    /// scroll or step move takes it as its start.
    pub details_shown: Cell<Option<usize>>,
    /// The line of the selected step row in the details (set by the drawing).
    pub details_step_line: Cell<Option<usize>>,
    /// Lines the details part is scrolled down.
    pub details_scroll: usize,
    /// The board filter kept by `/` then enter (case-insensitive); None shows everything.
    pub search: Option<String>,
    /// The terminal reports shift-enter apart from enter (the keyboard enhancement is on):
    /// the hints name `shift-enter` for a new line, else `alt-enter`.
    pub shift_enter: bool,
    /// Every key goes to the session pane (`ctrl-]` leaves).
    pub in_session: bool,
    /// Ticket id -> its session pane (one per listed ticket, no cap).
    pub panes: BTreeMap<String, super::pane::Pane>,
    /// Set when `agent_sel` changed: the next `sync_panes` starts the rest (`sel_since`).
    pub sel_moved: bool,
    /// When the selection last moved: a pane connects once it has rested (`PANE_REST`).
    pub sel_since: Option<Instant>,
    /// Tickets whose closed session `enter` asked to resume: their next pane may start it.
    pub resume: std::collections::BTreeSet<String>,
    /// Ticket id -> the ended step whose saved file the runs do not list yet.
    pub save_waits: BTreeMap<String, SaveWait>,
    /// Columns and rows the session pane was last drawn with (set by the drawing).
    pub pane_size: Cell<(u16, u16)>,
    /// The top-left cell of the session pane on the screen (set by the drawing).
    pub pane_origin: Cell<(u16, u16)>,
    /// The toasts on screen and waiting.
    pub toasts: Toasts,
    /// Ticket id -> when the owner's own key last changed it (no toast for that change).
    pub touched: HashMap<String, Instant>,
    /// Projects whose token expiry was already announced in this run.
    pub token_warned: HashSet<String>,
    /// The Claude providers whose bad token was toasted (while it stays bad).
    pub claude_warned: HashSet<String>,
    /// (computer, ticket) of the questions a board already toasted: the overview does not
    /// toast them again after a switch. Dropped once the overview has them not asking.
    pub asked_toasted: HashSet<(String, String)>,
    /// Whether the terminal window is in front, from focus events; `None` until one comes.
    pub focused: Option<bool>,
    /// What reading an agent's turn answered last, for voice control (which takes it out).
    pub turns: std::collections::HashMap<String, Result<crate::runner_state::Turn, (bool, String)>>,
    /// The card being dragged on the board, copied from the mouse after each mouse event.
    pub drag: Option<crate::tui::input::CardDrag>,
    /// The cell the pointer rests on (no button down), for the tip over a cut row.
    pub hover: Option<(u16, u16)>,
    /// The board shows every project of its computer (its header was chosen), not only
    /// `project`; `project` then follows the selected card, for the keys that need one.
    pub whole: bool,
}

impl Default for App {
    fn default() -> App {
        App {
            computer: this_computer().to_string(),
            overview: vec![],
            off: false,
            board_request: None,
            start_computer: None,
            chosen: false,
            computer_names: vec![],
            tickets: vec![],
            projects: vec![],
            runner: None,
            computers: None,
            cost: None,
            usage: None,
            plans: BTreeMap::new(),
            playbooks: BTreeMap::new(),
            details_project: false,
            playbook_errors: BTreeMap::new(),
            agents: BTreeMap::new(),
            project: None,
            ticket: None,
            agent: AgentKey::Main,
            followed: None,
            agent_sel: None,
            agents_scroll: Cell::new(0),
            agents_seen: Default::default(),
            agents_height: Cell::new(0),
            reachable: true,
            starting: false,
            flash: None,
            needs_reload: false,
            loaded_once: false,
            board_gen: 0,
            tick: 0,
            runs: BTreeMap::new(),
            runs_stale: Default::default(),
            step_seen: Default::default(),
            running_seen: Default::default(),
            details_step: None,
            runs_open: Default::default(),
            details_follow: Cell::new(false),
            details_shown: Cell::new(None),
            details_step_line: Cell::new(None),
            details_scroll: 0,
            search: None,
            in_session: false,
            panes: BTreeMap::new(),
            sel_moved: false,
            sel_since: None,
            resume: Default::default(),
            save_waits: BTreeMap::new(),
            pane_size: Cell::new((120, 40)),
            pane_origin: Cell::new((0, 0)),
            shift_enter: false,
            toasts: Toasts::default(),
            touched: HashMap::new(),
            token_warned: HashSet::new(),
            claude_warned: HashSet::new(),
            asked_toasted: HashSet::new(),
            focused: None,
            turns: Default::default(),
            drag: None,
            hover: None,
            whole: false,
        }
    }
}

impl App {
    pub fn new() -> App {
        App::default()
    }

    pub fn set_tickets(&mut self, t: Vec<Ticket>) {
        self.tickets = t;
    }
    pub fn set_projects(&mut self, p: Vec<Value>) {
        self.projects = p;
    }

    /// Remember that the owner's own key just changed ticket `id`: its change raises no toast.
    pub fn touch(&mut self, id: &str, now: Instant) {
        self.touched.insert(id.to_string(), now);
    }

    /// After a reload: queue toasts for what changed from `old` to the tickets now held,
    /// for tokens about to expire, and for a Claude token not accepted. Nothing for the first list (`first`). Returns the
    /// toasts that were pushed, for whoever also announces them elsewhere.
    pub fn note_changes(&mut self, old: &[Ticket], first: bool, now: Instant) -> Vec<Toast> {
        self.touched
            .retain(|_, at| now.saturating_duration_since(*at) < Duration::from_secs(60));
        let mut new = if first {
            vec![]
        } else {
            toasts::unowned_changes(old, &self.tickets, &self.touched, now)
        };
        new.extend(toasts::token_warnings(
            &self.projects,
            &mut self.token_warned,
        ));
        new.extend(toasts::claude_token_warnings(
            self.runner.as_ref(),
            &mut self.claude_warned,
        ));
        for t in &new {
            if let (Kind::NeedsYou, Target::Ticket(id)) = (&t.kind, &t.target) {
                self.asked_toasted
                    .insert((self.computer.clone(), id.clone()));
            }
            self.toasts.push(t.clone(), now);
        }
        new
    }

    /// The context of registered project `name`, as the project list gives it; a ticket
    /// runs in its project's context.
    pub fn project_context(&self, name: &str) -> Option<Context> {
        let p = self
            .projects
            .iter()
            .find(|p| p.get("name").and_then(Value::as_str) == Some(name))?;
        serde_json::from_value(p.get("context")?.clone()).ok()
    }
    pub fn set_runner(&mut self, r: Value) {
        self.runner = Some(r);
    }
    pub fn set_computers(&mut self, c: Value) {
        self.computers = Some(c);
    }
    pub fn set_cost(&mut self, c: Value) {
        self.cost = Some(c);
    }
    pub fn set_usage(&mut self, u: Value) {
        self.usage = Some(u);
    }
    pub fn set_runs(&mut self, id: &str, r: Vec<RunInfo>) {
        self.runs_stale.remove(id);
        self.runs.insert(id.to_string(), r);
    }

    /// Mark the saved runs of every ticket whose run just ended as out of date. A run ends
    /// when the runner held the ticket (or it was `working`) at the last check and does not
    /// now.
    pub fn note_run_ends(&mut self) {
        let now: std::collections::BTreeSet<String> = self
            .tickets
            .iter()
            .filter(|t| super::view::ticket_runs(self, &t.id))
            .map(|t| t.id.clone())
            .collect();
        for id in self.running_seen.difference(&now) {
            self.runs_stale.insert(id.clone());
        }
        self.running_seen = now;
        // A step ends when the runner has the ticket in another step (or none): its saved
        // transcript is listed now.
        let steps: BTreeMap<String, (u64, u64, Option<String>)> = self
            .tickets
            .iter()
            .filter_map(|t| {
                let e = super::view::runner_entry(self, &t.id)?;
                let at = |k: &str| e.get(k).and_then(Value::as_u64);
                let run = e
                    .get("run_start")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string);
                Some((
                    t.id.clone(),
                    (at("index")?, at("attempt").unwrap_or(1), run),
                ))
            })
            .collect();
        for (id, (index, attempt, run)) in &self.step_seen {
            if steps.get(id).map(|(i, a, _)| (i, a)) != Some((index, attempt)) {
                self.runs_stale.insert(id.clone());
                // its save runs on its own after it: asked for again until it is listed
                self.save_waits.insert(
                    id.clone(),
                    SaveWait {
                        run: run.clone(),
                        index: *index,
                        attempt: *attempt,
                        tries: 0,
                        next: None,
                    },
                );
            }
        }
        self.step_seen = steps;
    }

    /// Wait for the saved file of step try (`index`, `attempt`) of ticket `id`'s run `run`
    /// (any run when `None`), unless that step is already waited for.
    pub fn expect_save(&mut self, id: &str, run: Option<String>, index: u64, attempt: u64) {
        let same = self
            .save_waits
            .get(id)
            .is_some_and(|w| (w.index, w.attempt) == (index, attempt));
        if !same {
            self.save_waits.insert(
                id.to_string(),
                SaveWait {
                    run,
                    index,
                    attempt,
                    tries: 0,
                    next: None,
                },
            );
        }
    }

    /// For each ended step whose saved file the runs do not list yet, mark its ticket's
    /// runs out of date: now, then every `SAVE_RETRY_EVERY`, at most `SAVE_RETRIES` times.
    /// A step's save runs on its own after it, so the runs fetched at the step change
    /// often miss it.
    pub fn retry_saves(&mut self, now: Instant) {
        let runs = &self.runs;
        let stale = &mut self.runs_stale;
        self.save_waits.retain(|id, w| {
            let listed = runs.get(id).is_some_and(|rs| {
                rs.iter()
                    .filter(|r| w.run.as_ref().is_none_or(|s| *s == r.started))
                    .any(|r| {
                        r.steps
                            .iter()
                            .any(|s| (s.index as u64, u64::from(s.attempt)) == (w.index, w.attempt))
                    })
            });
            if listed || w.tries >= SAVE_RETRIES {
                return false;
            }
            if w.next.is_none_or(|t| now >= t) {
                stale.insert(id.clone());
                w.tries += 1;
                w.next = Some(now + SAVE_RETRY_EVERY);
            }
            true
        });
    }

    /// Whether the selected ticket's saved runs are wanted: not fetched yet, or out of date.
    pub fn runs_wanted(&self) -> bool {
        self.ticket
            .as_ref()
            .is_some_and(|id| !self.runs.contains_key(id) || self.runs_stale.contains(id))
    }
    /// Focus moved to `to`: the details part follows the last list part, the projects part
    /// (its project) or the board and agents (their ticket); moving to details changes nothing.
    pub fn focus_changed(&mut self, to: crate::tui::layout::Part) {
        use crate::tui::layout::Part;
        let was = self.details_project;
        match to {
            Part::Left => self.details_project = true,
            Part::Board | Part::Live => self.details_project = false,
            Part::Details => {}
        }
        if was != self.details_project {
            // The two views do not share a scroll or a selected step.
            self.details_scroll = 0;
            self.details_step = None;
            self.details_shown.set(None);
        }
    }

    /// The server's data changed: what was fetched on demand is fetched again.
    pub fn drop_fetched(&mut self) {
        self.playbooks.clear();
        self.playbook_errors.clear();
        if let Some(id) = &self.ticket {
            self.plans.remove(id);
        }
    }

    pub fn set_playbook(&mut self, project: &str, v: crate::playbooks::PlaybookView) {
        self.playbooks.insert(project.to_string(), v);
    }

    pub fn set_plan(&mut self, id: &str, p: Value) {
        self.plans.insert(id.to_string(), p);
    }

    /// A loaded board proves the server answered.
    pub fn loaded(&mut self) {
        self.loaded_once = true;
        self.reachable = true;
        self.needs_reload = false;
    }

    /// A ticket moved to another project, so it has a new name: keep the same ticket
    /// selected and drop what was cached under the old name (it is fetched again).
    pub fn follow_move(&mut self, from: &str, to: &str) {
        for sel in [&mut self.ticket, &mut self.agent_sel, &mut self.followed] {
            if sel.as_deref() == Some(from) {
                *sel = Some(to.to_string());
            }
        }
        self.plans.remove(from);
        self.agents.remove(from);
        self.runs.remove(from);
        self.runs_stale.remove(from);
        self.running_seen.remove(from);
        self.step_seen.remove(from);
        self.save_waits.remove(from);
        self.panes.remove(from);
        self.resume.remove(from);
    }

    pub fn apply_live(&mut self, ticket: &str, e: &Event) {
        self.agents.entry(ticket.to_string()).or_default().apply(e);
    }

    /// Apply a stream message. `StreamDown` marks the server unreachable; `StreamUp` marks
    /// it reachable and asks for a reload (the UI loop checks `needs_reload`).
    pub fn apply(&mut self, m: Msg) {
        match m {
            Msg::Changed => self.needs_reload = true,
            Msg::Moved { from, to } => self.follow_move(&from, &to),
            Msg::Pane { ticket, conn, ev } => {
                if let Some(p) = self.panes.get_mut(&ticket)
                    && p.conn() == conn
                {
                    p.apply(ev);
                }
            }
            Msg::Live { ticket, event, .. } => {
                self.apply_live(&ticket, &event);
            }
            // Only the board's own stream tells whether the server is there: a live
            // stream can fail by itself (it answers 409 while the runner is off).
            Msg::StreamDown { what } if what == "events" => self.reachable = false,
            Msg::StreamUp { what } if what == "events" => {
                self.reachable = true;
                self.needs_reload = true;
            }
            Msg::StreamDown { .. } | Msg::StreamUp { .. } => {}
            // The UI loop handles these with the overlay state (see `actions::finish`).
            Msg::Done { .. }
            | Msg::ComputerCheck { .. }
            | Msg::McpStatus { .. }
            | Msg::PanePaste { .. }
            | Msg::ReaderPage { .. }
            | Msg::Loaded(_)
            | Msg::Fetched(_)
            | Msg::Called { .. }
            | Msg::ComputerChanged { .. } => {}
            Msg::Overview(v) => self.set_overview(v),
        }
    }

    /// What the overview says of computer `name`.
    pub fn summary(&self, name: &str) -> Option<&Summary> {
        self.overview.iter().find(|s| s.name == name)
    }

    /// Computer `name`'s board with its first project selected (none when the overview
    /// lists no project for it).
    pub fn first_project_of(&self, name: &str) -> BoardChoice {
        BoardChoice {
            computer: name.to_string(),
            project: self
                .summary(name)
                .and_then(|s| s.projects.first())
                .map(|p| p.name.clone()),
            ticket: None,
        }
    }

    /// Whether the overview has computer `name` off or with its server not running.
    fn is_off(&self, name: &str) -> bool {
        self.summary(name)
            .is_some_and(|s| matches!(s.state, LinkState::Off | LinkState::NotRunning))
    }

    /// Take a new overview. The board follows it: a board whose computer left the list
    /// goes to this Mac's first project; a board whose computer went off is cleared (the
    /// selection stays) and is loaded again when it is back; the first overview chooses
    /// the start computer's first project.
    pub fn set_overview(&mut self, v: Vec<Summary>) {
        self.overview = v;
        let state = self.summary(&self.computer).map(|s| s.state);
        match state {
            None if self.chosen => {
                self.board_request = Some(self.first_project_of(this_computer()))
            }
            None => {}
            Some(LinkState::Off | LinkState::NotRunning) if !self.off => self.go_off(),
            Some(LinkState::Local | LinkState::Connected) if self.off => {
                self.off = false;
                self.needs_reload = true;
            }
            Some(_) => {}
        }
        if !self.chosen && self.board_request.is_none() {
            let start = self.start_computer.as_deref().unwrap_or(this_computer());
            self.board_request = Some(self.first_project_of(start));
            self.chosen = true;
        }
    }

    /// Empty everything shown of the board's computer, for another board or while it is
    /// off. The overview, toasts, focus and the keys' state stay.
    fn clear_board(&mut self) {
        self.tickets.clear();
        self.projects.clear();
        self.runner = None;
        self.cost = None;
        self.usage = None;
        self.plans.clear();
        self.playbooks.clear();
        self.playbook_errors.clear();
        self.agents.clear();
        self.runs.clear();
        self.runs_stale.clear();
        self.running_seen.clear();
        self.step_seen.clear();
        self.save_waits.clear();
        self.panes.clear();
        self.resume.clear();
        self.followed = None;
        self.agent_sel = None;
        self.in_session = false;
        self.details_step = None;
        self.details_scroll = 0;
        self.loaded_once = false;
        self.board_gen += 1;
    }

    /// Show board `c`: nothing of the old board stays, and what was asked of it is not
    /// applied to this one (`board_gen`). It is loaded unless its computer is off.
    pub fn reset_board(&mut self, c: &BoardChoice) {
        self.clear_board();
        self.computer = c.computer.clone();
        self.project = c.project.clone();
        self.ticket = c.ticket.clone();
        // no project and no ticket: the computer itself, all its projects
        self.whole = c.project.is_none() && c.ticket.is_none();
        self.chosen = true;
        self.reachable = true;
        self.off = self.is_off(&c.computer);
        self.needs_reload = !self.off;
    }

    /// The board's computer went off: the board, details and session pane clear at once;
    /// the selected project and ticket stay.
    pub fn go_off(&mut self) {
        self.clear_board();
        self.off = true;
        self.needs_reload = false;
    }

    /// What the board (and a key that acts on it) says while its computer is off. The
    /// board stays off until the overview has it up again, so a computer that is connecting
    /// again after going off says so too (the web page's `offText`, board-follow.ts).
    pub fn off_text(&self) -> Option<String> {
        if !self.off {
            return None;
        }
        let name = super::actions::clean(&self.computer);
        match self.summary(&self.computer)?.state {
            LinkState::Off => Some(format!("{name} is off")),
            LinkState::NotRunning => Some(format!("server not running on {name}")),
            LinkState::Connecting | LinkState::Idle => Some(format!("{name} is connecting…")),
            LinkState::Local | LinkState::Connected => None,
        }
    }

    /// Whether a ticket's title or id contains the search text (always true without one).
    pub fn matches_search(&self, t: &Ticket) -> bool {
        match self.search.as_deref() {
            None | Some("") => true,
            Some(q) => {
                let q = q.to_lowercase();
                t.id.to_lowercase().contains(&q)
                    || t.title.as_deref().unwrap_or("").to_lowercase().contains(&q)
            }
        }
    }

    pub fn set_flash(&mut self, text: impl Into<String>, now: Instant) {
        self.flash = Some((text.into(), now));
    }

    /// The flash text while it is under 5 seconds old.
    pub fn flash_text(&self, now: Instant) -> Option<&str> {
        match &self.flash {
            Some((t, at)) if now.saturating_duration_since(*at) < FLASH => Some(t),
            _ => None,
        }
    }

    pub fn find(&self, id: &str) -> Option<&Ticket> {
        self.tickets.iter().find(|t| t.id == id)
    }

    /// In the session but the selected agent's pane is not live (lost, ended, connecting or
    /// gone): the keys are paused, never taken as millhouse keys, until `ctrl-]` leaves.
    pub fn session_paused(&self) -> bool {
        self.in_session
            && !self
                .agent_sel
                .as_ref()
                .and_then(|id| self.panes.get(id))
                .is_some_and(|p| p.state == super::pane::PaneState::Live)
    }

    /// Lanes of a project: needs you (with blocked), working, queued, in review, backlog, done.
    /// Cards that do not match the search are left out.
    pub fn lanes(&self, project: &str) -> [Vec<&Ticket>; 6] {
        self.lanes_where(Some(project), |t| self.matches_search(t))
    }

    /// The lanes with every card, whatever the search.
    pub fn all_lanes(&self, project: &str) -> [Vec<&Ticket>; 6] {
        self.lanes_where(Some(project), |_| true)
    }

    /// The lanes the board shows: every project's when it shows the whole computer, else
    /// the chosen project's; `None` with neither.
    pub fn board_lanes(&self) -> Option<[Vec<&Ticket>; 6]> {
        if self.whole {
            return Some(self.lanes_where(None, |t| self.matches_search(t)));
        }
        self.project.as_deref().map(|p| self.lanes(p))
    }

    fn lanes_where(
        &self,
        project: Option<&str>,
        keep: impl Fn(&Ticket) -> bool,
    ) -> [Vec<&Ticket>; 6] {
        let mut l: [Vec<&Ticket>; 6] = Default::default();
        for t in self
            .tickets
            .iter()
            .filter(|t| project.is_none_or(|p| t.project.as_deref() == Some(p)) && keep(t))
        {
            let i = match t.status {
                Status::NeedsYou | Status::Blocked => 0,
                Status::Working => 1,
                Status::Queued => 2,
                Status::InReview => 3,
                Status::Backlog => 4,
                Status::Done => 5,
            };
            l[i].push(t);
        }
        l
    }

    /// Tickets waiting for an answer, oldest question first, across projects.
    fn asking(&self) -> Vec<&Ticket> {
        let mut v: Vec<&Ticket> = self
            .tickets
            .iter()
            // blocked tickets are drawn in the needs-you lane and wait for the owner too
            .filter(|t| matches!(t.status, Status::NeedsYou | Status::Blocked))
            .collect();
        v.sort_by_key(|t| {
            (
                t.question
                    .as_ref()
                    .map(|q| q.asked_at)
                    .unwrap_or(t.created_at),
                t.id.clone(),
            )
        });
        v
    }

    /// The next ticket that needs an answer after the selected one, oldest first, cycling.
    pub fn next_needs_you(&self) -> Option<String> {
        let v = self.asking();
        if v.is_empty() {
            return None;
        }
        let next = match self
            .ticket
            .as_deref()
            .and_then(|s| v.iter().position(|t| t.id == s))
        {
            Some(i) => v[(i + 1) % v.len()],
            None => v[0],
        };
        Some(next.id.clone())
    }

    /// Every agent waiting for an answer on a computer that is on, as (computer, ticket),
    /// oldest question first (ties: the overview's order). The board's computer is listed
    /// from the board once it has tickets, else from the overview like the others.
    fn asking_anywhere(&self) -> Vec<(String, String)> {
        use time::OffsetDateTime;
        use time::format_description::well_known::Rfc3339;
        let mut v: Vec<(OffsetDateTime, usize, String, String)> = vec![];
        if self.overview.is_empty() {
            let at = |t: &Ticket| t.question.as_ref().map_or(t.created_at, |q| q.asked_at);
            v.extend(
                self.asking()
                    .into_iter()
                    .map(|t| (at(t), 0, self.computer.clone(), t.id.clone())),
            );
        }
        for (n, s) in self.overview.iter().enumerate() {
            if !matches!(s.state, LinkState::Local | LinkState::Connected) {
                continue;
            }
            if s.name == self.computer && !self.off && !self.tickets.is_empty() {
                let at = |t: &Ticket| t.question.as_ref().map_or(t.created_at, |q| q.asked_at);
                v.extend(
                    self.asking()
                        .into_iter()
                        .map(|t| (at(t), n, s.name.clone(), t.id.clone())),
                );
                continue;
            }
            for a in s.agents.iter().filter(|a| a.status == Status::NeedsYou) {
                let at =
                    OffsetDateTime::parse(&a.since, &Rfc3339).unwrap_or(OffsetDateTime::UNIX_EPOCH);
                v.push((at, n, s.name.clone(), a.ticket.clone()));
            }
        }
        v.sort();
        v.into_iter().map(|(_, _, c, t)| (c, t)).collect()
    }

    /// The next agent that needs an answer on any computer that is on, after the selected
    /// ticket of the board's computer, oldest first, cycling: (computer, ticket).
    pub fn next_needs_you_anywhere(&self) -> Option<(String, String)> {
        let v = self.asking_anywhere();
        let at = self
            .ticket
            .as_deref()
            .and_then(|s| v.iter().position(|(c, t)| *c == self.computer && t == s));
        match at {
            Some(i) => v.get((i + 1) % v.len()).cloned(),
            None => v.first().cloned(),
        }
    }

    /// Take a new overview and raise the toasts of questions that came up on other
    /// computers (see [`toasts::overview_changes`]).
    pub fn note_overview(&mut self, v: Vec<Summary>, now: Instant) -> Vec<Toast> {
        let old = std::mem::take(&mut self.overview);
        self.set_overview(v);
        let mut new = toasts::overview_changes(&old, &self.overview, &self.computer);
        // a question a board toasted already (before a switch) is not news
        new.retain(|t| match &t.target {
            Target::Remote { computer, ticket } => !self
                .asked_toasted
                .contains(&(computer.clone(), ticket.clone())),
            _ => true,
        });
        let overview = &self.overview;
        let board = &self.computer;
        self.asked_toasted.retain(|(computer, ticket)| {
            computer == board
                || overview.iter().any(|s| {
                    &s.name == computer
                        && s.agents
                            .iter()
                            .any(|a| &a.ticket == ticket && a.status == Status::NeedsYou)
                })
        });
        for t in &new {
            self.toasts.push(t.clone(), now);
        }
        new
    }

    pub fn needs_you_count(&self) -> usize {
        self.asking().len()
    }

    /// Tickets that need the owner, across every computer of the overview (before the
    /// first overview: the board's).
    pub fn needs_you_total(&self) -> usize {
        if self.overview.is_empty() {
            return self.needs_you_count();
        }
        self.overview
            .iter()
            .flat_map(|s| &s.projects)
            .map(|p| p.needs_you)
            .sum()
    }

    /// Tickets being worked on, across every computer of the overview (before the first
    /// overview: the board's).
    pub fn working_total(&self) -> usize {
        if self.overview.is_empty() {
            return self.working_count();
        }
        self.overview
            .iter()
            .flat_map(|s| &s.projects)
            .map(|p| p.working)
            .sum()
    }

    /// Today's cost across the computers that are on (before the first overview: the
    /// board's).
    pub fn cost_total(&self) -> f64 {
        if self.overview.is_empty() {
            return self
                .cost
                .as_ref()
                .and_then(|c| c.get("total_usd"))
                .and_then(Value::as_f64)
                .unwrap_or(0.0);
        }
        self.overview
            .iter()
            .filter(|s| matches!(s.state, LinkState::Local | LinkState::Connected))
            .filter_map(|s| s.cost_today_usd)
            .sum()
    }

    pub fn working_count(&self) -> usize {
        self.tickets
            .iter()
            .filter(|t| t.status == Status::Working)
            .count()
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_move_keeps_the_same_ticket_selected() {
        let mut a = App::new();
        a.ticket = Some("a/T-0003".into());
        a.plans.insert("a/T-0003".into(), serde_json::json!({}));
        a.apply(Msg::Moved {
            from: "a/T-0003".into(),
            to: "b/T-0001".into(),
        });
        assert_eq!(a.ticket.as_deref(), Some("b/T-0001"));
        assert!(a.plans.is_empty());
        a.ticket = Some("a/T-0004".into());
        a.apply(Msg::Moved {
            from: "a/T-0003".into(),
            to: "b/T-0002".into(),
        });
        assert_eq!(a.ticket.as_deref(), Some("a/T-0004"));
    }

    use super::*;
    use crate::ticket::{Priority, Question};

    #[test]
    fn the_first_list_gives_no_toasts_and_a_later_change_does() {
        let now = Instant::now();
        let mut a = App::new();
        a.set_tickets(vec![t("p/T-1", "p", Status::Working, 1)]);
        assert!(a.note_changes(&[], true, now).is_empty());
        let old = a.tickets.clone();
        a.set_tickets(vec![t("p/T-1", "p", Status::Done, 1)]);
        let got = a.note_changes(&old, false, now);
        assert_eq!(got.len(), 1);
        assert_eq!(a.toasts.shown(now).len(), 1);
    }

    #[test]
    fn a_ticket_the_owner_just_changed_gives_no_toast_until_five_seconds_pass() {
        let now = Instant::now();
        let mut a = App::new();
        a.set_tickets(vec![t("p/T-1", "p", Status::Working, 1)]);
        let old = a.tickets.clone();
        a.set_tickets(vec![t("p/T-1", "p", Status::Done, 1)]);
        a.touch("p/T-1", now);
        assert!(
            a.note_changes(&old, false, now + Duration::from_secs(2))
                .is_empty()
        );
        assert!(a.toasts.is_empty());
        assert_eq!(
            a.note_changes(&old, false, now + Duration::from_secs(5))
                .len(),
            1
        );
    }

    #[test]
    fn an_expiring_token_gives_one_toast_even_on_the_first_list() {
        let now = Instant::now();
        let mut a = App::new();
        a.set_projects(vec![
            serde_json::json!({"name": "p", "github_token": {"link": "l", "days_left": 2}}),
        ]);
        assert_eq!(a.note_changes(&[], true, now).len(), 1);
        assert!(a.note_changes(&[], false, now).is_empty());
    }
    use time::OffsetDateTime;

    fn t(id: &str, project: &str, status: Status, at: i64) -> Ticket {
        let when = OffsetDateTime::from_unix_timestamp(at).unwrap();
        Ticket {
            id: id.into(),
            title: None,
            project: Some(project.into()),
            tags: vec![],
            priority: Priority::default(),
            status,
            created_at: when,
            attachments: vec![],
            history: vec![],
            description: String::new(),
            pr_url: None,
            question: (status == Status::NeedsYou).then(|| Question {
                text: "q".into(),
                choices: vec![],
                step: "s".into(),
                asked_at: when,
            }),
            blocked_kind: None,
            extra: toml::Table::new(),
        }
    }

    #[test]
    fn lanes_put_blocked_with_needs_you() {
        let mut a = App::new();
        a.set_tickets(vec![
            t("A", "p", Status::NeedsYou, 1),
            t("B", "p", Status::Blocked, 2),
            t("C", "p", Status::Working, 3),
            t("D", "q", Status::Queued, 4),
            t("E", "p", Status::Done, 5),
            t("F", "p", Status::InReview, 6),
            t("G", "p", Status::Backlog, 7),
        ]);
        let l = a.lanes("p");
        let ids = |i: usize| l[i].iter().map(|t| t.id.as_str()).collect::<Vec<_>>();
        assert_eq!(ids(0), ["A", "B"]);
        assert_eq!(ids(1), ["C"]);
        assert!(l[2].is_empty());
        assert_eq!(ids(3), ["F"]);
        assert_eq!(ids(4), ["G"]);
        assert_eq!(ids(5), ["E"]);
        // blocked waits for the owner too: counted with the lane it is drawn in
        assert_eq!(a.needs_you_count(), 2);
        assert_eq!(a.working_count(), 1);
    }

    #[test]
    fn next_needs_you_cycles_oldest_first() {
        let mut a = App::new();
        a.set_tickets(vec![
            t("N2", "p", Status::NeedsYou, 20),
            t("N1", "q", Status::NeedsYou, 10),
            t("N3", "p", Status::NeedsYou, 30),
            t("W", "p", Status::Working, 1),
        ]);
        assert_eq!(a.next_needs_you().as_deref(), Some("N1"));
        a.ticket = Some("N1".into());
        assert_eq!(a.next_needs_you().as_deref(), Some("N2"));
        a.ticket = Some("N3".into());
        assert_eq!(a.next_needs_you().as_deref(), Some("N1"));
        a.ticket = Some("W".into());
        assert_eq!(a.next_needs_you().as_deref(), Some("N1"));
        a.set_tickets(vec![]);
        assert_eq!(a.next_needs_you(), None);
    }

    #[test]
    fn next_needs_you_finds_a_blocked_ticket() {
        let mut a = App::new();
        a.set_tickets(vec![
            t("B", "p", Status::Blocked, 10),
            t("R", "p", Status::InReview, 5),
        ]);
        assert_eq!(a.next_needs_you().as_deref(), Some("B"));
    }

    #[test]
    fn stream_messages_update_reachability_and_agents() {
        let mut a = App::new();
        a.apply(Msg::StreamDown {
            what: "events".into(),
        });
        assert!(!a.reachable);
        a.apply(Msg::StreamUp {
            what: "events".into(),
        });
        assert!(a.reachable && a.needs_reload);
        assert!(!a.loaded_once);
        a.loaded();
        assert!(!a.needs_reload && a.loaded_once);
        a.apply(Msg::Live {
            ticket: "T".into(),
            event: Event::Note {
                seq: 1,
                text: "x".into(),
            },
            job: None,
        });
        assert_eq!(a.agents["T"].events_for(&AgentKey::Main).count(), 1);
        assert!(a.agents["T"].list().is_empty(), "a note is not an agent");
    }

    #[test]
    fn a_live_stream_going_down_does_not_make_the_server_unreachable() {
        let mut a = App::new();
        a.apply(Msg::StreamDown {
            what: "live T-1".into(),
        });
        assert!(a.reachable);
        a.apply(Msg::StreamUp {
            what: "live T-1".into(),
        });
        assert!(!a.needs_reload);
        a.apply(Msg::StreamDown {
            what: "events".into(),
        });
        a.apply(Msg::StreamUp {
            what: "live T-1".into(),
        });
        assert!(!a.reachable, "only the events stream brings it back");
    }

    #[test]
    fn a_step_end_makes_the_saved_runs_out_of_date() {
        let mut a = App::new();
        a.set_tickets(vec![crate::tui::forms::tests::ticket(
            "T-1",
            "x",
            Status::Working,
        )]);
        let entry =
            |i: u64| serde_json::json!({"tickets": [{"id": "T-1", "index": i, "attempt": 1}]});
        a.set_runner(entry(1));
        a.note_run_ends();
        a.set_runs("T-1", vec![]);
        a.note_run_ends();
        assert!(a.runs_stale.is_empty(), "same step: nothing changed");
        a.set_runner(entry(2));
        a.note_run_ends();
        assert!(a.runs_stale.contains("T-1"), "step 1 ended");
    }

    #[test]
    fn an_ended_steps_save_is_asked_for_until_it_is_listed() {
        use crate::transcripts::StepMeta;
        let mut a = App::new();
        a.set_tickets(vec![crate::tui::forms::tests::ticket(
            "T-1",
            "x",
            Status::Working,
        )]);
        let entry = |i: u64| {
            serde_json::json!({"tickets": [{"id": "T-1", "index": i, "attempt": 1,
                "run_start": "20261121T101010"}]})
        };
        let t0 = Instant::now();
        a.set_runner(entry(1));
        a.note_run_ends();
        a.set_runner(entry(2));
        a.note_run_ends();
        a.retry_saves(t0);
        // fetched at the step change: the save of step 1 is not there yet
        a.set_runs(
            "T-1",
            vec![RunInfo {
                started: "20261121T101010".into(),
                steps: vec![],
            }],
        );
        a.retry_saves(t0 + Duration::from_secs(1));
        assert!(a.runs_stale.is_empty(), "not again at once");
        a.retry_saves(t0 + Duration::from_secs(2));
        assert!(a.runs_stale.contains("T-1"), "asked again 2 s later");
        // now listed: no more asking
        let step = StepMeta {
            index: 1,
            name: "a".into(),
            attempt: 1,
            job: "j".into(),
            file: "00-j.jsonl".into(),
            bytes: 0,
            turns: None,
            cost_usd: None,
            outcome: None,
            marks: vec![],
            format: "session".into(),
            secs: None,
        };
        a.set_runs(
            "T-1",
            vec![RunInfo {
                started: "20261121T101010".into(),
                steps: vec![step],
            }],
        );
        a.retry_saves(t0 + Duration::from_secs(4));
        assert!(a.runs_stale.is_empty() && a.save_waits.is_empty());
        // the run ends with its last step's save missing: bounded tries
        a.set_runner(serde_json::json!({"tickets": []}));
        a.note_run_ends();
        let mut n = 0;
        for k in 0..40 {
            a.runs_stale.clear();
            a.retry_saves(t0 + Duration::from_secs(10 + 2 * k));
            n += usize::from(a.runs_stale.contains("T-1"));
        }
        assert_eq!(n, usize::from(SAVE_RETRIES));
        assert!(a.save_waits.is_empty());
    }

    #[test]
    fn flash_lasts_five_seconds() {
        let mut a = App::new();
        let now = Instant::now();
        a.set_flash("hi", now);
        assert_eq!(a.flash_text(now + Duration::from_secs(4)), Some("hi"));
        assert_eq!(a.flash_text(now + Duration::from_secs(5)), None);
    }
}

#[cfg(test)]
mod overview_tests {
    use super::*;
    use crate::computers::overview::{LinkState, ProjectSummary, Summary};
    use crate::computers::this_computer;
    use crate::ticket::Status;

    fn project(name: &str) -> ProjectSummary {
        serde_json::from_value(serde_json::json!({
            "name": name, "needs_you": 0, "working": 0, "blocked": 0
        }))
        .unwrap()
    }

    fn summary(name: &str, state: LinkState, projects: &[&str]) -> Summary {
        Summary {
            state,
            projects: projects.iter().map(|p| project(p)).collect(),
            ..Summary::idle(name)
        }
    }

    fn choice(computer: &str, project: Option<&str>) -> BoardChoice {
        BoardChoice {
            computer: computer.into(),
            project: project.map(str::to_string),
            ticket: None,
        }
    }

    /// An app showing mini's board, project `api`, ticket `api/T-1`, with a board loaded.
    fn on_mini() -> App {
        let mut a = App::new();
        a.overview = vec![
            summary(this_computer(), LinkState::Local, &["web"]),
            summary("mini", LinkState::Connected, &["api", "ops"]),
        ];
        a.reset_board(&BoardChoice {
            ticket: Some("api/T-1".into()),
            ..choice("mini", Some("api"))
        });
        a.set_tickets(vec![crate::tui::forms::tests::ticket(
            "api/T-1",
            "x",
            Status::Working,
        )]);
        a.set_plan("api/T-1", serde_json::json!({}));
        a.panes
            .insert("api/T-1".into(), crate::tui::pane::Pane::new((80, 24)));
        a.loaded();
        a
    }

    #[test]
    fn the_first_overview_selects_the_start_computers_first_project() {
        let mut a = App::new();
        a.start_computer = Some("mini".into());
        a.set_overview(vec![
            summary(this_computer(), LinkState::Local, &["web"]),
            summary("mini", LinkState::Connected, &["api", "ops"]),
        ]);
        assert_eq!(a.board_request.take(), Some(choice("mini", Some("api"))));
        // once: a later overview chooses nothing
        a.set_overview(a.overview.clone());
        assert_eq!(a.board_request, None);
        // without a start computer: this Mac's first project
        let mut a = App::new();
        a.set_overview(vec![summary(this_computer(), LinkState::Local, &["web"])]);
        assert_eq!(a.board_request, Some(choice(this_computer(), Some("web"))));
    }

    #[test]
    fn going_off_clears_the_board_and_keeps_the_selection() {
        let mut a = on_mini();
        let r#gen = a.board_gen;
        a.set_overview(vec![
            summary(this_computer(), LinkState::Local, &["web"]),
            summary("mini", LinkState::Off, &[]),
        ]);
        assert!(a.off);
        assert!(a.tickets.is_empty() && a.plans.is_empty() && a.panes.is_empty());
        assert_eq!(a.project.as_deref(), Some("api"));
        assert_eq!(a.ticket.as_deref(), Some("api/T-1"));
        assert!(a.board_gen > r#gen);
        assert_eq!(a.off_text().as_deref(), Some("mini is off"));
        assert_eq!(a.board_request, None, "the selection stays");
        // not running: its own words
        a.overview[1].state = LinkState::NotRunning;
        assert_eq!(a.off_text().as_deref(), Some("server not running on mini"));
        // back
        a.needs_reload = false;
        a.set_overview(vec![
            summary(this_computer(), LinkState::Local, &["web"]),
            summary("mini", LinkState::Connected, &["api"]),
        ]);
        assert!(!a.off && a.needs_reload);
        assert_eq!(a.project.as_deref(), Some("api"));
        assert_eq!(a.off_text(), None);
    }

    #[test]
    fn an_off_board_that_is_connecting_again_still_says_so() {
        let mut a = on_mini();
        let overview = |mini| {
            vec![
                summary(this_computer(), LinkState::Local, &["web"]),
                summary("mini", mini, &[]),
            ]
        };
        a.set_overview(overview(LinkState::Off));
        for state in [LinkState::Idle, LinkState::Connecting] {
            a.set_overview(overview(state));
            assert!(a.off && !a.needs_reload, "{state:?}: nothing loads");
            assert_eq!(a.off_text().as_deref(), Some("mini is connecting…"));
        }
    }

    #[test]
    fn a_board_computer_that_left_the_overview_goes_to_this_mac() {
        let mut a = on_mini();
        a.set_overview(vec![summary(
            this_computer(),
            LinkState::Local,
            &["web", "x"],
        )]);
        assert_eq!(a.board_request, Some(choice(this_computer(), Some("web"))));
    }

    #[test]
    fn reset_board_keeps_the_overview_and_toasts() {
        let mut a = on_mini();
        let now = Instant::now();
        a.toasts.push(
            crate::tui::toasts::Toast {
                kind: crate::tui::toasts::Kind::Done,
                text: "t".into(),
                target: crate::tui::toasts::Target::Ticket("api/T-1".into()),
            },
            now,
        );
        a.focused = Some(true);
        a.shift_enter = true;
        a.touch("api/T-1", now);
        a.in_session = true;
        a.agent_sel = Some("api/T-1".into());
        a.followed = Some("api/T-1".into());
        let r#gen = a.board_gen;
        a.reset_board(&choice(this_computer(), Some("web")));
        assert_eq!(a.overview.len(), 2);
        assert_eq!(a.toasts.shown(now).len(), 1);
        assert_eq!(a.focused, Some(true));
        assert!(a.shift_enter && a.touched.contains_key("api/T-1"));
        assert!(a.tickets.is_empty() && a.plans.is_empty() && a.panes.is_empty());
        assert!(!a.in_session && a.agent_sel.is_none() && a.followed.is_none());
        assert_eq!(a.computer, this_computer());
        assert_eq!(
            (a.project.as_deref(), a.ticket.as_deref()),
            (Some("web"), None)
        );
        assert!(!a.loaded_once && !a.off && a.needs_reload);
        assert!(a.board_gen > r#gen);
        // a computer that is off: no load
        a.overview[1].state = LinkState::Off;
        a.reset_board(&choice("mini", None));
        assert!(a.off && !a.needs_reload);
    }

    #[test]
    fn next_needs_you_anywhere_goes_oldest_first_across_computers() {
        use crate::computers::overview::AgentSummary;
        let ask = |ticket: &str, project: &str, since: &str| AgentSummary {
            ticket: ticket.into(),
            project: project.into(),
            title: "t".into(),
            status: Status::NeedsYou,
            since: since.into(),
            step: None,
            index: None,
            total: None,
            attempt: None,
            claude: false,
            has_session: true,
        };
        let mut a = App::new();
        a.overview = vec![
            Summary {
                agents: vec![ask("web/T-2", "web", "2026-01-01T10:05:00Z")],
                ..summary(this_computer(), LinkState::Local, &["web"])
            },
            Summary {
                agents: vec![ask("api/T-1", "api", "2026-01-01T10:00:00Z")],
                ..summary("mini", LinkState::Connected, &["api"])
            },
            Summary {
                agents: vec![ask("x/T-9", "x", "2026-01-01T09:00:00Z")],
                ..summary("box", LinkState::Off, &["x"])
            },
        ];
        let t = |c: &str, id: &str| Some((c.to_string(), id.to_string()));
        assert_eq!(a.next_needs_you_anywhere(), t("mini", "api/T-1"));
        a.computer = "mini".into();
        a.ticket = Some("api/T-1".into());
        assert_eq!(a.next_needs_you_anywhere(), t(this_computer(), "web/T-2"));
        a.computer = this_computer().into();
        a.ticket = Some("web/T-2".into());
        assert_eq!(a.next_needs_you_anywhere(), t("mini", "api/T-1"));
        a.overview.clear();
        assert_eq!(a.next_needs_you_anywhere(), None);
    }

    #[test]
    fn a_new_overview_toasts_a_question_on_another_computer() {
        use crate::computers::overview::AgentSummary;
        let agent = |status| AgentSummary {
            ticket: "api/T-1".into(),
            project: "api".into(),
            title: "t".into(),
            status,
            since: "2026-01-01T00:00:00Z".into(),
            step: None,
            index: None,
            total: None,
            attempt: None,
            claude: false,
            has_session: true,
        };
        let mini = |status| Summary {
            agents: vec![agent(status)],
            ..summary("mini", LinkState::Connected, &["api"])
        };
        let mut a = App::new();
        a.chosen = true;
        a.set_overview(vec![
            summary(this_computer(), LinkState::Local, &["web"]),
            mini(Status::Working),
        ]);
        let now = Instant::now();
        let got = a.note_overview(
            vec![
                summary(this_computer(), LinkState::Local, &["web"]),
                mini(Status::NeedsYou),
            ],
            now,
        );
        assert_eq!(got.len(), 1);
        assert_eq!(a.toasts.shown(now).len(), 1);
    }

    #[test]
    fn a_question_the_board_toasted_is_not_toasted_again_after_a_switch() {
        use crate::computers::overview::AgentSummary;
        use crate::tui::forms::tests::ticket;
        let agent = |status| AgentSummary {
            ticket: "api/T-1".into(),
            project: "api".into(),
            title: "t".into(),
            status,
            since: "2026-01-01T00:00:00Z".into(),
            step: None,
            index: None,
            total: None,
            attempt: None,
            claude: false,
            has_session: true,
        };
        let all = |status| {
            vec![
                summary(this_computer(), LinkState::Local, &["web"]),
                Summary {
                    agents: vec![agent(status)],
                    ..summary("mini", LinkState::Connected, &["api"])
                },
            ]
        };
        let mut a = App::new();
        a.chosen = true;
        a.set_overview(all(Status::Working));
        a.reset_board(&choice("mini", Some("api")));
        let now = Instant::now();
        let old = vec![ticket("api/T-1", "t", Status::Working)];
        a.set_tickets(vec![ticket("api/T-1", "t", Status::NeedsYou)]);
        assert_eq!(
            a.note_changes(&old, false, now).len(),
            1,
            "the board toasts it"
        );
        // the board moves to this Mac before the overview has the question
        a.reset_board(&choice(this_computer(), Some("web")));
        let got = a.note_overview(all(Status::NeedsYou), now);
        assert!(got.is_empty(), "{got:?}");
        // asked again later: a toast again
        a.note_overview(all(Status::Working), now);
        assert_eq!(a.note_overview(all(Status::NeedsYou), now).len(), 1);
    }
}

#[cfg(test)]
mod focus_tests {
    use super::*;
    use crate::tui::layout::Part;

    #[test]
    fn details_follow_the_last_list_part() {
        let mut a = App::new();
        a.focus_changed(Part::Left);
        assert!(a.details_project);
        a.focus_changed(Part::Details);
        assert!(a.details_project, "unchanged");
        a.focus_changed(Part::Board);
        assert!(!a.details_project);
        a.focus_changed(Part::Details);
        assert!(!a.details_project, "unchanged");
        a.focus_changed(Part::Left);
        a.focus_changed(Part::Live);
        assert!(!a.details_project);
    }

    #[test]
    fn a_flip_resets_the_details_scroll_and_step() {
        let mut a = App::new();
        a.focus_changed(Part::Board);
        a.details_scroll = 7;
        a.details_step = Some(2);
        a.focus_changed(Part::Details);
        assert_eq!((a.details_scroll, a.details_step), (7, Some(2)));
        a.focus_changed(Part::Left);
        assert_eq!((a.details_scroll, a.details_step), (0, None));
    }
}
