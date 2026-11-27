//! What the terminal app knows: tickets, projects, the runner and the live agents. No I/O.

use super::agents::{AgentKey, Agents};
use super::client::Msg;
use crate::live::Event;
use crate::ticket::{Status, Ticket};
use crate::transcripts::RunInfo;
use serde_json::Value;
use std::cell::Cell;
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

const FLASH: Duration = Duration::from_secs(5);
/// Events fetched per page of a saved step.
pub const SAVED_PAGE: usize = 200;

/// A saved step's events as fetched so far, page by page, for the zoomed details.
#[derive(Debug, Clone, PartialEq)]
pub struct Saved {
    pub ticket: String,
    pub run: usize,
    pub step: usize,
    pub events: Vec<Event>,
    /// The `after` of the next page; None when everything is loaded (or a page failed).
    pub next: Option<u64>,
    pub loading: bool,
    pub error: Option<String>,
}

impl Saved {
    pub fn new(ticket: &str, run: usize, step: usize) -> Saved {
        Saved {
            ticket: ticket.to_string(),
            run,
            step,
            events: vec![],
            next: Some(0),
            loading: false,
            error: None,
        }
    }
}

pub struct App {
    /// The computer whose board this is: `this Mac` or a name from `computers.toml`.
    pub computer: String,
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
    /// Animation step for spinners; the UI loop bumps it.
    pub tick: usize,
    /// Ticket id -> its saved runs, fetched when the details show the ticket and again when
    /// its run ends.
    pub runs: BTreeMap<String, Vec<RunInfo>>,
    /// Tickets whose cached runs are out of date (their run ended): fetched again.
    pub runs_stale: std::collections::BTreeSet<String>,
    /// Tickets the runner held at the last check, to see a run end.
    pub running_seen: std::collections::BTreeSet<String>,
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
    /// The saved step chosen in the zoomed details: (run, step).
    pub run_sel: Option<(usize, usize)>,
    /// Lines the details part is scrolled down.
    pub details_scroll: usize,
    /// The board filter kept by `/` then enter (case-insensitive); None shows everything.
    pub search: Option<String>,
    /// The saved step shown in the zoomed details.
    pub saved: Option<Saved>,
    /// Set by the drawing when the zoomed details show their last line: the next page of
    /// the saved step is wanted.
    pub saved_at_end: Cell<bool>,
    /// The terminal reports shift-enter apart from enter (the keyboard enhancement is on):
    /// the hints name `shift-enter` for a new line, else `alt-enter`.
    pub shift_enter: bool,
    /// Every key goes to the session pane (`ctrl-]` leaves).
    pub in_session: bool,
    /// Ticket id -> its session pane (one per listed ticket, no cap).
    pub panes: BTreeMap<String, super::pane::Pane>,
    /// Columns and rows the session pane was last drawn with (set by the drawing).
    pub pane_size: Cell<(u16, u16)>,
    /// The top-left cell of the session pane on the screen (set by the drawing).
    pub pane_origin: Cell<(u16, u16)>,
}

impl Default for App {
    fn default() -> App {
        App {
            computer: "this Mac".to_string(),
            computer_names: vec![],
            tickets: vec![],
            projects: vec![],
            runner: None,
            computers: None,
            cost: None,
            usage: None,
            plans: BTreeMap::new(),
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
            tick: 0,
            runs: BTreeMap::new(),
            runs_stale: Default::default(),
            running_seen: Default::default(),
            details_step: None,
            runs_open: Default::default(),
            details_follow: Cell::new(false),
            details_shown: Cell::new(None),
            details_step_line: Cell::new(None),
            run_sel: None,
            details_scroll: 0,
            search: None,
            in_session: false,
            panes: BTreeMap::new(),
            pane_size: Cell::new((120, 40)),
            pane_origin: Cell::new((0, 0)),
            saved: None,
            saved_at_end: Cell::new(false),
            shift_enter: false,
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
    }

    /// Whether the selected ticket's saved runs are wanted: not fetched yet, or out of date.
    pub fn runs_wanted(&self) -> bool {
        self.ticket
            .as_ref()
            .is_some_and(|id| !self.runs.contains_key(id) || self.runs_stale.contains(id))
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

    pub fn apply_live(&mut self, ticket: &str, e: &Event) {
        self.agents.entry(ticket.to_string()).or_default().apply(e);
    }

    /// Apply a stream message. `StreamDown` marks the server unreachable; `StreamUp` marks
    /// it reachable and asks for a reload (the UI loop checks `needs_reload`).
    pub fn apply(&mut self, m: Msg) {
        match m {
            Msg::Changed => self.needs_reload = true,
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
            Msg::Done { .. } | Msg::McpStatus { .. } | Msg::PanePaste { .. } => {}
            Msg::SavedPage {
                ticket,
                run,
                step,
                after,
                result,
            } => {
                let Some(s) = self.saved.as_mut().filter(|s| {
                    (&s.ticket, s.run, s.step, Some(after)) == (&ticket, run, step, s.next)
                }) else {
                    return;
                };
                s.loading = false;
                match result {
                    Ok((events, next)) => {
                        s.events.extend(events);
                        s.next = next;
                    }
                    Err(m) => {
                        s.error = Some(m);
                        s.next = None;
                    }
                }
            }
        }
    }

    /// The next page of the saved step to fetch: (ticket, run, step, after). Wanted for a
    /// step with nothing loaded yet, and again whenever the details show their last line.
    pub fn saved_wanted(&self) -> Option<(String, usize, usize, u64)> {
        let s = self.saved.as_ref()?;
        let after = s.next?;
        (!s.loading && (s.events.is_empty() || self.saved_at_end.get()))
            .then(|| (s.ticket.clone(), s.run, s.step, after))
    }

    /// The fetch of that page has started.
    pub fn saved_started(&mut self) {
        self.saved_at_end.set(false);
        if let Some(s) = self.saved.as_mut() {
            s.loading = true;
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
        self.lanes_where(project, |t| self.matches_search(t))
    }

    /// The lanes with every card, whatever the search.
    pub fn all_lanes(&self, project: &str) -> [Vec<&Ticket>; 6] {
        self.lanes_where(project, |_| true)
    }

    fn lanes_where(&self, project: &str, keep: impl Fn(&Ticket) -> bool) -> [Vec<&Ticket>; 6] {
        let mut l: [Vec<&Ticket>; 6] = Default::default();
        for t in self
            .tickets
            .iter()
            .filter(|t| t.project.as_deref() == Some(project) && keep(t))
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

    pub fn needs_you_count(&self) -> usize {
        self.asking().len()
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
    use super::*;
    use crate::ticket::{Priority, Question};
    use time::OffsetDateTime;

    fn t(id: &str, project: &str, status: Status, at: i64) -> Ticket {
        let when = OffsetDateTime::from_unix_timestamp(at).unwrap();
        Ticket {
            id: id.into(),
            title: None,
            project: Some(project.into()),
            context: None,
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
        assert!(!a.agents["T"].is_empty());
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
    fn saved_pages_append_in_order_and_ask_for_more_at_the_end() {
        let mut a = App::new();
        a.saved = Some(Saved::new("T", 0, 1));
        assert_eq!(a.saved_wanted(), Some(("T".into(), 0, 1, 0)));
        a.saved_started();
        assert_eq!(a.saved_wanted(), None, "one page at a time");
        let ev = |seq| Event::Note {
            seq,
            text: "x".into(),
        };
        a.apply(Msg::SavedPage {
            ticket: "T".into(),
            run: 0,
            step: 1,
            after: 0,
            result: Ok((vec![ev(1), ev(2)], Some(2))),
        });
        // loaded, but the last line is not on screen yet
        assert_eq!(a.saved_wanted(), None);
        a.saved_at_end.set(true);
        assert_eq!(a.saved_wanted(), Some(("T".into(), 0, 1, 2)));
        a.saved_started();
        // a page for another step, or an old `after`, is dropped
        a.apply(Msg::SavedPage {
            ticket: "T".into(),
            run: 0,
            step: 1,
            after: 0,
            result: Ok((vec![ev(9)], None)),
        });
        assert_eq!(a.saved.as_ref().unwrap().events.len(), 2);
        a.apply(Msg::SavedPage {
            ticket: "T".into(),
            run: 0,
            step: 1,
            after: 2,
            result: Ok((vec![ev(3)], None)),
        });
        let s = a.saved.as_ref().unwrap();
        assert_eq!((s.events.len(), s.next, s.loading), (3, None, false));
        a.saved_at_end.set(true);
        assert_eq!(a.saved_wanted(), None, "everything is loaded");
    }

    #[test]
    fn a_failed_saved_page_stops_the_fetching_and_shows_the_reason() {
        let mut a = App::new();
        a.saved = Some(Saved::new("T", 0, 0));
        a.saved_started();
        a.apply(Msg::SavedPage {
            ticket: "T".into(),
            run: 0,
            step: 0,
            after: 0,
            result: Err("no such step".into()),
        });
        assert_eq!(a.saved_wanted(), None);
        assert_eq!(a.saved.unwrap().error.as_deref(), Some("no such step"));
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
