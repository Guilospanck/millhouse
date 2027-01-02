//! The steps voice control can take: the only things Claude can choose from. Nothing here
//! can say "yes" to a question of millhouse; only the owner can (see `phrases`).

use schemars::{JsonSchema, generate::SchemaSettings};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// More steps than this in one utterance is a mistake, not a wish.
pub const MAX_STEPS: usize = 20;
/// The most a selection or a scroll moves at once.
pub const MAX_COUNT: u16 = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PartName {
    Projects,
    Board,
    Agents,
    Details,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    Up,
    Down,
    Left,
    Right,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Lane {
    Backlog,
    Queued,
    InReview,
    Done,
}

/// The actions without a step of their own.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Act {
    NewTicket,
    NewProject,
    EditTicket,
    EditPlaybook,
    /// What `enter` does on the ticket: answer its question, follow it, or show its details.
    OpenTicket,
    /// `enter` on the selected step of the details: its transcript.
    OpenStep,
    NextNeedsYou,
    NextAgent,
    EnterSession,
    LeaveSession,
    HandBack,
    AskBeforeEachStep,
    OpenPullRequest,
    /// The page of a project's repository, on whatever git provider it is.
    OpenRepository,
    Shell,
    GithubToken,
    ClaudeToken,
    Toolchains,
    Contexts,
    RefreshAgents,
    RemoveProject,
    AddComputer,
    StartServer,
    /// This computer's board in the browser.
    OpenWebPage,
    McpPanel,
    KeyList,
    JumpBox,
    ResetView,
    /// Act on the newest toast, as a click on it does.
    OpenToast,
    CloseToasts,
    Quit,
}

/// The boxes that can be open over the board.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum BoxName {
    Answer,
    Ticket,
    Project,
    Jump,
    Search,
    KeyList,
    GithubToken,
    ClaudeToken,
    RemoveProject,
    Toolchains,
    Contexts,
    ContextError,
    Image,
    Mcp,
    Computer,
    RemoveComputer,
    Reader,
    PlaybookError,
}

fn one() -> u16 {
    1
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "do", rename_all = "snake_case", deny_unknown_fields)]
pub enum Step {
    GoComputer {
        computer: String,
    },
    GoProject {
        project: String,
        #[serde(default)]
        computer: Option<String>,
    },
    GoTicket {
        ticket: String,
        #[serde(default)]
        computer: Option<String>,
    },
    GoAgent {
        ticket: String,
        #[serde(default)]
        computer: Option<String>,
    },
    Focus {
        part: PartName,
    },
    Show {
        part: PartName,
    },
    Hide {
        part: PartName,
    },
    /// Without a part: leave the zoom.
    Zoom {
        #[serde(default)]
        part: Option<PartName>,
    },
    Resize {
        part: PartName,
        bigger: bool,
    },
    Select {
        direction: Direction,
        #[serde(default = "one")]
        count: u16,
    },
    Scroll {
        part: PartName,
        direction: Direction,
        #[serde(default = "one")]
        count: u16,
    },
    MoveTicket {
        ticket: String,
        to: Lane,
    },
    /// An empty text shows every ticket again.
    Search {
        text: String,
    },
    Act {
        name: Act,
        #[serde(default)]
        ticket: Option<String>,
        #[serde(default)]
        project: Option<String>,
    },
    RemoveComputer {
        computer: String,
    },
    MessageAgent {
        ticket: String,
        text: String,
    },
    SessionKeys {
        ticket: String,
        keys: Vec<String>,
    },
    Fill {
        r#box: BoxName,
        field: String,
        value: String,
    },
    Toggle {
        r#box: BoxName,
        item: String,
    },
    BoxKeys {
        r#box: BoxName,
        keys: Vec<String>,
    },
    Confirm {
        r#box: BoxName,
    },
    Close {
        r#box: BoxName,
    },
    PasteToken {
        r#box: BoxName,
    },
    /// The steps after it run once the agent has finished what it is doing.
    WaitAgent {
        ticket: String,
    },
    /// Forget what waits for an agent.
    StopWaiting,
    LookAgain {
        rest: String,
    },
    /// What was heard was not meant for millhouse.
    Ignore,
    Answer {
        text: String,
    },
    Ask {
        text: String,
    },
}

#[derive(Debug, Clone, PartialEq, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Plan {
    pub steps: Vec<Step>,
}

/// The JSON schema of a [`Plan`], for `claude --json-schema`.
pub fn schema() -> Value {
    let s = SchemaSettings::draft07()
        .with(|s| s.inline_subschemas = true)
        .into_generator()
        .into_root_schema_for::<Plan>();
    let mut v = serde_json::to_value(s).unwrap_or_default();
    if let Some(o) = v.as_object_mut() {
        o.remove("$schema");
    }
    v
}

/// The steps in `v`, all of them or none.
pub fn parse(v: Value) -> Result<Vec<Step>, String> {
    let plan: Plan = serde_json::from_value(v).map_err(|e| format!("not a list of steps: {e}"))?;
    if plan.steps.is_empty() {
        return Err("nothing to do".into());
    }
    if plan.steps.len() > MAX_STEPS {
        return Err(format!("more than {MAX_STEPS} steps"));
    }
    Ok(plan.steps)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_plan_is_read_whole_or_not_at_all() {
        let ok = parse(json!({"steps": [
            {"do": "go_project", "project": "a"},
            {"do": "move_ticket", "ticket": "a/T-1", "to": "queued"},
            {"do": "select", "direction": "down"},
        ]}))
        .unwrap();
        assert_eq!(
            ok[2],
            Step::Select {
                direction: Direction::Down,
                count: 1
            }
        );
        for bad in [
            json!({"steps": []}),
            json!({"steps": [{"do": "go_project", "project": "a"}, {"do": "yes"}]}),
            json!({"steps": [{"do": "go_project"}]}),
            json!({"steps": [{"do": "go_project", "project": "a", "force": true}]}),
            json!({"steps": [{"do": "move_ticket", "ticket": "a", "to": "working"}]}),
            json!({"steps": vec![json!({"do": "zoom"}); MAX_STEPS + 1]}),
            json!("go"),
        ] {
            assert!(parse(bad.clone()).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_schema_names_every_step_and_no_yes() {
        let text = schema().to_string();
        for s in [
            "go_agent",
            "message_agent",
            "look_again",
            "open_pull_request",
        ] {
            assert!(text.contains(s), "{s}");
        }
        assert!(!text.contains("\"yes\""), "Claude cannot say yes");
        assert!(!text.contains("$ref"), "{text}");
    }
}
