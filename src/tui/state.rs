//! What the terminal app knows: tickets, projects, the runner and the live agents. No I/O.

use super::agents::{AgentKey, Agents};
use super::client::Msg;
use crate::live::Event;
use crate::ticket::{Status, Ticket};
use crate::transcripts::RunInfo;
use serde_json::Value;
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

const FLASH: Duration = Duration::from_secs(5);

pub struct App {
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
    pub reachable: bool,
    pub flash: Option<(String, Instant)>,
    /// Set when a stream came back or the board changed: the UI loop reloads and clears it.
    pub needs_reload: bool,
    /// True once a board load has succeeded; before it the board says "loading...".
    pub loaded_once: bool,
    /// Animation step for spinners; the UI loop bumps it.
    pub tick: usize,
    /// Ticket id -> its saved runs, fetched when the details are zoomed.
    pub runs: BTreeMap<String, Vec<RunInfo>>,
    /// The saved step chosen in the zoomed details: (run, step).
    pub run_sel: Option<(usize, usize)>,
    /// Lines the details part is scrolled down.
    pub details_scroll: usize,
}

impl Default for App {
    fn default() -> App {
        App {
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
            reachable: true,
            flash: None,
            needs_reload: false,
            loaded_once: false,
            tick: 0,
            runs: BTreeMap::new(),
            run_sel: None,
            details_scroll: 0,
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
        self.runs.insert(id.to_string(), r);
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
            Msg::Live { ticket, event, .. } => self.apply_live(&ticket, &event),
            Msg::StreamDown { .. } => self.reachable = false,
            Msg::StreamUp { .. } => {
                self.reachable = true;
                self.needs_reload = true;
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

    /// Lanes of a project: needs you (with blocked), working, queued, in review, backlog, done.
    pub fn lanes(&self, project: &str) -> [Vec<&Ticket>; 6] {
        let mut l: [Vec<&Ticket>; 6] = Default::default();
        for t in self
            .tickets
            .iter()
            .filter(|t| t.project.as_deref() == Some(project))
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
            .filter(|t| t.status == Status::NeedsYou)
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
        assert_eq!(a.needs_you_count(), 1);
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
        assert_eq!(a.agents["T"].list().len(), 1);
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
