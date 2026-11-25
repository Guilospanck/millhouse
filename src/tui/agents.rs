//! The agents of one ticket's current step, built from its live events. No I/O.

use crate::live::Event;
use time::OffsetDateTime;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Default)]
pub enum AgentKey {
    #[default]
    Main,
    /// The id of the Task tool call that started the helper.
    Helper(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentState {
    Working,
    Asks,
    Done,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AgentView {
    pub key: AgentKey,
    pub label: String,
    pub state: AgentState,
    pub cost_usd: Option<f64>,
    /// Live events carry no time, so this stays unset until the engine reports one.
    pub started: Option<OffsetDateTime>,
}

#[derive(Debug, Clone, Default)]
pub struct Agents {
    events: Vec<Event>,
    /// Helpers in order of first appearance, with whether each is done.
    helpers: Vec<(String, bool)>,
    main_done: bool,
    main_cost: Option<f64>,
}

impl Agents {
    pub fn new() -> Agents {
        Agents::default()
    }

    pub fn apply(&mut self, e: &Event) {
        match e {
            Event::Step { .. } => {
                *self = Agents::default();
            }
            Event::Tool {
                id,
                parent: None,
                tool,
                ..
            } if tool == "Task" => {
                if !self.helpers.iter().any(|(h, _)| h == id) {
                    self.helpers.push((id.clone(), false));
                }
            }
            Event::ToolResult { r#for, .. } => {
                if let Some(h) = self.helpers.iter_mut().find(|(h, _)| h == r#for) {
                    h.1 = true;
                }
            }
            Event::User { .. } => self.main_done = false,
            Event::End { cost_usd, .. } => {
                for h in &mut self.helpers {
                    h.1 = true;
                }
                self.main_done = true;
                self.main_cost = *cost_usd;
            }
            _ => {}
        }
        self.events.push(e.clone());
    }

    pub fn is_empty(&self) -> bool {
        self.events.is_empty()
    }

    pub fn list(&self) -> Vec<AgentView> {
        let main_state = if self.main_done {
            AgentState::Done
        } else {
            AgentState::Working
        };
        let mut v = vec![AgentView {
            key: AgentKey::Main,
            label: "main".into(),
            state: main_state,
            cost_usd: self.main_cost,
            started: None,
        }];
        for (n, (id, done)) in self.helpers.iter().enumerate() {
            v.push(AgentView {
                key: AgentKey::Helper(id.clone()),
                label: format!("helper {}", n + 1),
                state: if *done {
                    AgentState::Done
                } else {
                    AgentState::Working
                },
                cost_usd: None,
                started: None,
            });
        }
        v
    }

    /// Helpers not yet done plus the main agent while it runs.
    pub fn active_count(&self) -> usize {
        self.list()
            .iter()
            .filter(|a| a.state != AgentState::Done)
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
                AgentKey::Helper(id) => parent == Some(id.as_str()),
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
            outcome: "ok".into(),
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
        }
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
        });
        assert_eq!(a.list()[0].state, AgentState::Working);
    }

    #[test]
    fn task_tool_starts_helper_and_result_ends_it() {
        let mut a = Agents::new();
        a.apply(&tool(1, "t1", None, "Task"));
        a.apply(&tool(2, "t2", None, "Task"));
        a.apply(&tool(3, "x", None, "Bash"));
        let l = a.list();
        assert_eq!(l.len(), 3);
        assert_eq!(l[1].label, "helper 1");
        assert_eq!(l[2].label, "helper 2");
        assert_eq!(l[1].key, AgentKey::Helper("t1".into()));
        assert_eq!(l[1].state, AgentState::Working);
        a.apply(&result(4, "t1", None));
        let l = a.list();
        assert_eq!(l[1].state, AgentState::Done);
        assert_eq!(l[2].state, AgentState::Working);
        assert_eq!(l[0].state, AgentState::Working);
    }

    #[test]
    fn end_closes_open_helpers() {
        let mut a = Agents::new();
        a.apply(&tool(1, "t1", None, "Task"));
        a.apply(&end());
        let l = a.list();
        assert_eq!(l[1].state, AgentState::Done);
        assert_eq!(l[0].state, AgentState::Done);
        assert_eq!(l[0].cost_usd, Some(1.5));
    }

    #[test]
    fn new_step_resets_agents() {
        let mut a = Agents::new();
        a.apply(&tool(1, "t1", None, "Task"));
        a.apply(&end());
        a.apply(&step());
        let l = a.list();
        assert_eq!(l.len(), 1);
        assert_eq!(l[0].state, AgentState::Working);
        assert_eq!(a.events_for(&AgentKey::Main).count(), 1);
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
    fn helper_events_filtered_by_parent() {
        let mut a = Agents::new();
        a.apply(&tool(1, "t1", None, "Task"));
        a.apply(&tool(2, "u", Some("t1"), "Read"));
        a.apply(&result(3, "u", Some("t1")));
        a.apply(&text(4, Some("t2")));
        a.apply(&text(5, None));
        let k = AgentKey::Helper("t1".into());
        assert_eq!(a.events_for(&k).count(), 2);
    }
}
