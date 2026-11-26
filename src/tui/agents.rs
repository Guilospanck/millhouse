//! The agents of one ticket, built from its live events. No I/O.

use crate::live::Event;
use std::collections::VecDeque;
use std::time::{Duration, Instant};

/// Events kept for the feed; the oldest go first.
pub const FEED_EVENTS_MAX: usize = 5000;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Default)]
pub enum AgentKey {
    #[default]
    Main,
    /// The id of the `Agent` (or `Task`) tool call that started the sub-agent.
    SubAgent(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentState {
    /// Not started yet: no Claude step has run (only drawn for the placeholder `main`).
    Idle,
    Working,
    Asks,
    Done,
    Failed,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AgentView {
    pub key: AgentKey,
    pub label: String,
    pub state: AgentState,
    /// The sub-agent's own id, from its result; the target of a message to it.
    pub agent_id: Option<String>,
    pub tool_calls: usize,
    /// First event to last event; `None` while the agent is still working.
    pub took: Option<Duration>,
}

#[derive(Debug, Clone)]
struct Sub {
    id: String,
    label: String,
    state: AgentState,
    agent_id: Option<String>,
    tool_calls: usize,
    start: Instant,
    end: Option<Instant>,
}

#[derive(Debug, Clone, Default)]
pub struct Agents {
    events: VecDeque<Event>,
    subs: Vec<Sub>,
    main_state: Option<AgentState>,
    main_start: Option<Instant>,
    main_end: Option<Instant>,
    main_tool_calls: usize,
    /// Events that carry no real timing (a saved transcript): no durations are shown.
    untimed: bool,
    /// The last Claude step event: (index, attempt, name, job, steering, held, ready). The
    /// same step and job told again with other steering is an update, not a new start.
    last_step: Option<StepKey>,
}

type StepKey = (u32, u32, String, String, (bool, bool, Option<String>));

/// `38s`, `2m14s`.
pub fn took(d: Duration) -> String {
    let s = d.as_secs();
    if s < 60 {
        format!("{s}s")
    } else {
        format!("{}m{}s", s / 60, s % 60)
    }
}

fn is_sub_agent_tool(tool: &str) -> bool {
    tool == "Agent" || tool == "Task"
}

impl Agents {
    pub fn new() -> Agents {
        Agents::default()
    }

    /// Agents built from saved events: they were all applied at once, so no time is real.
    pub fn untimed() -> Agents {
        Agents {
            untimed: true,
            ..Agents::default()
        }
    }

    pub fn apply(&mut self, e: &Event) {
        self.apply_at(e, Instant::now());
    }

    pub fn apply_at(&mut self, e: &Event, now: Instant) {
        self.main_start.get_or_insert(now);
        match e {
            // Only a Claude step runs the main agent; `prepare` and the checks leave it as it was.
            Event::Step {
                claude: true,
                index,
                attempt,
                name,
                job,
                steering,
                held,
                ready,
                ..
            } => {
                let steer = (*steering, *held, ready.clone());
                let this = job
                    .as_ref()
                    .map(|j| (*index, *attempt, name.clone(), j.clone(), steer.clone()));
                // The same step and job told again with other steering is an update.
                let update = this
                    .as_ref()
                    .zip(self.last_step.as_ref())
                    .is_some_and(|(t, l)| {
                        t.0 == l.0 && t.1 == l.1 && t.2 == l.2 && t.3 == l.3 && t.4 != l.4
                    });
                if !update {
                    self.main_state = Some(AgentState::Working);
                    self.main_end = None;
                }
                self.last_step = this;
            }
            Event::Tool {
                id,
                parent,
                tool,
                description,
                ..
            } => match parent {
                None => {
                    // a tool call of main: it runs, even in a feed that lost its step
                    self.main_state.get_or_insert(AgentState::Working);
                    self.main_tool_calls += 1;
                    if is_sub_agent_tool(tool) && !self.subs.iter().any(|s| &s.id == id) {
                        let label = match description.as_deref().map(str::trim) {
                            Some(d) if !d.is_empty() => d.to_string(),
                            _ => format!("sub-agent {}", self.subs.len() + 1),
                        };
                        self.subs.push(Sub {
                            id: id.clone(),
                            label,
                            state: AgentState::Working,
                            agent_id: None,
                            tool_calls: 0,
                            start: now,
                            end: None,
                        });
                    }
                }
                Some(p) => {
                    if let Some(s) = self.subs.iter_mut().find(|s| &s.id == p) {
                        s.tool_calls += 1;
                    }
                }
            },
            Event::ToolResult {
                r#for,
                ok,
                agent_id,
                ..
            } => {
                if let Some(s) = self.subs.iter_mut().find(|s| &s.id == r#for) {
                    s.state = if *ok {
                        AgentState::Done
                    } else {
                        AgentState::Failed
                    };
                    s.end = Some(now);
                    if agent_id.is_some() {
                        s.agent_id = agent_id.clone();
                    }
                }
            }
            Event::User { .. } => {
                self.main_state = Some(AgentState::Working);
                self.main_end = None;
            }
            Event::End { outcome, .. } => {
                for s in &mut self.subs {
                    if s.state == AgentState::Working {
                        s.state = AgentState::Done;
                        s.end = Some(now);
                    }
                }
                self.main_state = Some(if outcome == "success" {
                    AgentState::Done
                } else {
                    AgentState::Failed
                });
                self.main_end = Some(now);
            }
            _ => {}
        }
        self.events.push_back(e.clone());
        while self.events.len() > FEED_EVENTS_MAX {
            self.events.pop_front();
        }
    }

    pub fn is_empty(&self) -> bool {
        self.events.is_empty()
    }

    pub fn list(&self) -> Vec<AgentView> {
        // before any Claude step main has no state, and is not listed
        let mut v: Vec<AgentView> = self
            .main_state
            .map(|state| AgentView {
                key: AgentKey::Main,
                label: "main".into(),
                state,
                agent_id: None,
                tool_calls: self.main_tool_calls,
                took: match (self.main_start, self.main_end) {
                    (Some(a), Some(b)) if !self.untimed => Some(b.saturating_duration_since(a)),
                    _ => None,
                },
            })
            .into_iter()
            .collect();
        for s in &self.subs {
            v.push(AgentView {
                key: AgentKey::SubAgent(s.id.clone()),
                label: s.label.clone(),
                state: s.state,
                agent_id: s.agent_id.clone(),
                tool_calls: s.tool_calls,
                took: s
                    .end
                    .filter(|_| !self.untimed)
                    .map(|e| e.saturating_duration_since(s.start)),
            });
        }
        v
    }

    /// How long the agent has worked: from its first event to its end, or to `now` while it
    /// runs. `None` before any event (and for an unknown sub-agent).
    pub fn elapsed(&self, key: &AgentKey, now: Instant) -> Option<Duration> {
        if self.untimed {
            return None;
        }
        let (start, end) = match key {
            AgentKey::Main => (self.main_start, self.main_end),
            AgentKey::SubAgent(id) => {
                let s = self.subs.iter().find(|s| &s.id == id)?;
                (Some(s.start), s.end)
            }
        };
        start.map(|s| end.unwrap_or(now).saturating_duration_since(s))
    }

    /// Sub-agents not yet done plus the main agent while it runs.
    pub fn active_count(&self) -> usize {
        self.list()
            .iter()
            .filter(|a| matches!(a.state, AgentState::Working | AgentState::Asks))
            .count()
    }

    pub fn events_for<'a>(&'a self, key: &'a AgentKey) -> impl Iterator<Item = &'a Event> + 'a {
        self.events.iter().filter(move |e| {
            let parent = match e {
                Event::Tool { parent, .. }
                | Event::ToolResult { parent, .. }
                | Event::Text { parent, .. } => parent.as_deref(),
                _ => None,
            };
            match key {
                AgentKey::Main => parent.is_none(),
                AgentKey::SubAgent(id) => parent == Some(id.as_str()),
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tool_d(id: &str, name: &str, description: Option<&str>) -> Event {
        Event::Tool {
            seq: 1,
            id: id.into(),
            parent: None,
            tool: name.into(),
            summary: "the prompt".into(),
            diff: None,
            todos: None,
            to: None,
            description: description.map(String::from),
        }
    }
    fn result_with(f: &str, ok: bool, agent_id: Option<&str>) -> Event {
        Event::ToolResult {
            seq: 5,
            r#for: f.into(),
            parent: None,
            ok,
            head: String::new(),
            lines: 0,
            agent_id: agent_id.map(String::from),
        }
    }
    fn tool(seq: u64, id: &str, parent: Option<&str>, name: &str) -> Event {
        Event::Tool {
            seq,
            id: id.into(),
            parent: parent.map(String::from),
            tool: name.into(),
            summary: String::new(),
            diff: None,
            todos: None,
            to: None,
            description: None,
        }
    }
    fn result(seq: u64, f: &str, parent: Option<&str>) -> Event {
        Event::ToolResult {
            seq,
            r#for: f.into(),
            parent: parent.map(String::from),
            ok: true,
            head: String::new(),
            lines: 0,
            agent_id: None,
        }
    }
    fn text(seq: u64, parent: Option<&str>) -> Event {
        Event::Text {
            seq,
            parent: parent.map(String::from),
            text: "t".into(),
        }
    }
    fn end() -> Event {
        Event::End {
            seq: 99,
            turns: None,
            cost_usd: Some(1.5),
            outcome: "success".into(),
            duration_ms: None,
        }
    }
    fn step() -> Event {
        Event::Step {
            index: 1,
            total: 2,
            name: "s".into(),
            attempt: 1,
            job: None,
            claude: false,
            first_line: Default::default(),
            steering: false,
            held: false,
            ready: None,
        }
    }

    fn claude_step() -> Event {
        Event::Step {
            index: 2,
            total: 3,
            name: "work".into(),
            attempt: 1,
            job: Some("j".into()),
            claude: true,
            first_line: Default::default(),
            steering: false,
            held: false,
            ready: None,
        }
    }

    #[test]
    fn a_step_that_is_not_claude_does_not_make_main_work() {
        let mut a = Agents::new();
        a.apply(&step());
        assert!(a.list().is_empty());
        assert_eq!(a.active_count(), 0);
        a.apply(&claude_step());
        assert_eq!(a.list()[0].state, AgentState::Working);
    }

    #[test]
    fn a_claude_step_told_again_does_not_restart_main() {
        let mut a = Agents::new();
        a.apply(&claude_step());
        a.apply(&end());
        // the steering changed: the same step and job are announced again
        let mut steered = claude_step();
        if let Event::Step { steering, .. } = &mut steered {
            *steering = true;
        }
        a.apply(&steered);
        assert_eq!(a.list()[0].state, AgentState::Done);
        // a new job for the step is a new start
        let mut again = claude_step();
        if let Event::Step { job, .. } = &mut again {
            *job = Some("j2".into());
        }
        a.apply(&again);
        assert_eq!(a.list()[0].state, AgentState::Working);
    }

    #[test]
    fn a_feed_of_non_claude_steps_lists_no_agents() {
        let mut a = Agents::new();
        a.apply(&step());
        a.apply(&Event::Note {
            seq: 1,
            text: "n".into(),
        });
        a.apply(&step());
        assert!(a.list().is_empty());
    }

    #[test]
    fn a_non_claude_step_after_the_end_leaves_main_done() {
        let mut a = Agents::new();
        a.apply(&claude_step());
        a.apply(&end());
        a.apply(&step());
        assert_eq!(a.list()[0].state, AgentState::Done);
        assert_eq!(a.active_count(), 0);
    }

    #[test]
    fn a_claude_step_after_the_end_makes_main_work_again() {
        let mut a = Agents::new();
        a.apply(&claude_step());
        a.apply(&end());
        a.apply(&claude_step());
        assert_eq!(a.list()[0].state, AgentState::Working);
    }

    #[test]
    fn untimed_agents_have_no_durations() {
        let t0 = Instant::now();
        let mut a = Agents::untimed();
        a.apply_at(&tool(1, "h1", None, "Agent"), t0);
        a.apply_at(&result_with("h1", true, None), t0);
        assert!(a.list().iter().all(|v| v.took.is_none()));
        assert_eq!(a.elapsed(&AgentKey::Main, t0), None);
        assert_eq!(a.list()[1].state, AgentState::Done);
    }

    #[test]
    fn elapsed_runs_to_now_while_working_and_stops_at_the_end() {
        let t0 = Instant::now();
        let at = |s| t0 + Duration::from_secs(s);
        let mut a = Agents::new();
        assert_eq!(a.elapsed(&AgentKey::Main, at(5)), None);
        a.apply_at(&tool(1, "h1", None, "Agent"), at(0));
        assert_eq!(
            a.elapsed(&AgentKey::Main, at(134)),
            Some(Duration::from_secs(134))
        );
        let sub = AgentKey::SubAgent("h1".into());
        assert_eq!(a.elapsed(&sub, at(62)), Some(Duration::from_secs(62)));
        a.apply_at(&result_with("h1", true, None), at(38));
        assert_eq!(a.elapsed(&sub, at(500)), Some(Duration::from_secs(38)));
        assert_eq!(a.elapsed(&AgentKey::SubAgent("nope".into()), at(1)), None);
    }

    #[test]
    fn a_message_after_the_end_makes_the_main_agent_work_again() {
        let mut a = Agents::new();
        a.apply(&end());
        a.apply(&Event::User {
            seq: 100,
            text: "go on".into(),
            at: None,
            to: None,
            images: vec![],
        });
        assert_eq!(a.list()[0].state, AgentState::Working);
    }

    #[test]
    fn an_agent_tool_starts_a_sub_agent_named_by_its_description() {
        for name in ["Agent", "Task"] {
            let mut a = Agents::new();
            a.apply(&tool_d("t1", name, Some("review the diff")));
            a.apply(&tool_d("t2", name, None));
            a.apply(&tool(3, "x", None, "Bash"));
            let l = a.list();
            assert_eq!(l.len(), 3, "{name}");
            assert_eq!(l[1].label, "review the diff");
            assert_eq!(l[2].label, "sub-agent 2");
            assert_eq!(l[1].key, AgentKey::SubAgent("t1".into()));
            assert_eq!(l[1].state, AgentState::Working);
            a.apply(&result(4, "t1", None));
            let l = a.list();
            assert_eq!(l[1].state, AgentState::Done);
            assert_eq!(l[2].state, AgentState::Working);
            assert_eq!(l[0].state, AgentState::Working);
        }
    }

    #[test]
    fn a_sub_agent_result_gives_its_agent_id() {
        let mut a = Agents::new();
        a.apply(&tool_d("t1", "Agent", None));
        assert_eq!(a.list()[1].agent_id, None);
        a.apply(&result_with("t1", true, Some("a1b2c3")));
        assert_eq!(a.list()[1].agent_id.as_deref(), Some("a1b2c3"));
    }

    #[test]
    fn a_failed_result_marks_the_sub_agent_failed() {
        let mut a = Agents::new();
        a.apply(&tool_d("t1", "Agent", None));
        a.apply(&result_with("t1", false, None));
        assert_eq!(a.list()[1].state, AgentState::Failed);
        assert_eq!(a.active_count(), 1);
    }

    #[test]
    fn a_run_that_does_not_succeed_fails_the_main_agent() {
        let mut a = Agents::new();
        a.apply(&Event::End {
            seq: 9,
            turns: None,
            cost_usd: None,
            outcome: "error_max_turns".into(),
            duration_ms: None,
        });
        assert_eq!(a.list()[0].state, AgentState::Failed);
    }

    #[test]
    fn steps_keep_the_earlier_events() {
        let mut a = Agents::new();
        a.apply(&tool_d("t1", "Agent", None));
        a.apply(&text(2, None));
        a.apply(&end());
        a.apply(&claude_step());
        let l = a.list();
        assert_eq!(l.len(), 2);
        assert_eq!(l[0].state, AgentState::Working);
        assert_eq!(a.events_for(&AgentKey::Main).count(), 4);
    }

    #[test]
    fn the_feed_drops_the_oldest_events_past_the_cap() {
        let mut a = Agents::new();
        for i in 0..(FEED_EVENTS_MAX as u64 + 3) {
            a.apply(&text(i, None));
        }
        let k = AgentKey::Main;
        assert_eq!(a.events_for(&k).count(), FEED_EVENTS_MAX);
        assert!(matches!(
            a.events_for(&k).next(),
            Some(Event::Text { seq: 3, .. })
        ));
    }

    #[test]
    fn times_run_from_first_to_last_event() {
        let t0 = Instant::now();
        let mut a = Agents::new();
        a.apply_at(&step(), t0);
        a.apply_at(&tool_d("t1", "Agent", None), t0 + Duration::from_secs(10));
        a.apply_at(
            &tool(2, "u", Some("t1"), "Read"),
            t0 + Duration::from_secs(12),
        );
        assert_eq!(a.list()[0].took, None);
        a.apply_at(&result(3, "t1", None), t0 + Duration::from_secs(48));
        a.apply_at(&end(), t0 + Duration::from_secs(134));
        let l = a.list();
        assert_eq!(took(l[0].took.unwrap()), "2m14s");
        assert_eq!(took(l[1].took.unwrap()), "38s");
        assert_eq!(l[1].tool_calls, 1);
    }

    #[test]
    fn end_closes_open_sub_agents() {
        let mut a = Agents::new();
        a.apply(&tool(1, "t1", None, "Task"));
        a.apply(&end());
        let l = a.list();
        assert_eq!(l[1].state, AgentState::Done);
        assert_eq!(l[0].state, AgentState::Done);
    }

    #[test]
    fn main_shows_unparented_events_only() {
        let mut a = Agents::new();
        a.apply(&step());
        a.apply(&tool(1, "t1", None, "Task"));
        a.apply(&text(2, Some("t1")));
        a.apply(&text(3, None));
        a.apply(&Event::Note {
            seq: 4,
            text: "n".into(),
        });
        a.apply(&Event::Waiting { why: "w".into() });
        a.apply(&Event::Output {
            seq: 5,
            stream: "stdout".into(),
            text: "o".into(),
        });
        assert_eq!(a.events_for(&AgentKey::Main).count(), 6);
    }

    #[test]
    fn sub_agent_events_filtered_by_parent() {
        let mut a = Agents::new();
        a.apply(&tool(1, "t1", None, "Task"));
        a.apply(&tool(2, "u", Some("t1"), "Read"));
        a.apply(&result(3, "u", Some("t1")));
        a.apply(&text(4, Some("t2")));
        a.apply(&text(5, None));
        let k = AgentKey::SubAgent("t1".into());
        assert_eq!(a.events_for(&k).count(), 2);
    }
}
