//! Two lists without a wildcard, so that something new does not compile until it is placed:
//! how voice reaches each action, and what each request needs before it runs.

use super::super::actions::{Call, Job};
use super::super::forms::JumpCmd;
use super::super::image_box::DELETE_ANSWER;
use super::super::input::Action;
use super::super::mcp_panel::McpWhat;
use super::super::view::Hit;

/// What the owner has to say before a request runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Need {
    Nothing,
    Yes,
    /// "yes, replace it".
    Replace,
    /// "yes, remove it".
    Remove,
}

/// What `job` needs, and the question to ask.
pub fn need(job: &Job) -> (Need, String) {
    let free = (Need::Nothing, String::new());
    let yes = |s: String| (Need::Yes, s);
    match job {
        Job::Project { name, computer, .. } => yes(format!("Create project {name} on {computer}?")),
        Job::RefreshAgents { .. }
        | Job::Shell { .. }
        | Job::StartServer { .. }
        | Job::OpenWeb
        | Job::CheckClaudeToken { .. }
        | Job::Copy { .. }
        | Job::OpenLink { .. }
        | Job::OpenRepo { .. }
        | Job::EditPlaybook { .. }
        | Job::EditContext { .. } => free,
        Job::Mcp { computer, what } => match what {
            McpWhat::Status | McpWhat::StartServer | McpWhat::OshStart => free,
            McpWhat::Register => yes(format!("Register millhouse with Claude on {computer}?")),
            McpWhat::Remove => yes(format!("Remove millhouse from Claude on {computer}?")),
            McpWhat::OshStop => yes(format!("Stop osh's server on {computer}?")),
        },
        Job::PanePaste { ticket } => yes(format!("Paste the clipboard to Claude on {ticket}?")),
        Job::StoreToken { project, .. } => (
            Need::Replace,
            format!("Replace the GitHub token of {project}?"),
        ),
        Job::StoreClaudeToken { .. } => (Need::Replace, "Replace the agents' Claude token?".into()),
        Job::RemoveProject { project, .. } => (Need::Remove, format!("Remove project {project}?")),
        Job::AddComputer { new, anyway } => yes(if *anyway {
            format!("Save computer {} although its check failed?", new.name)
        } else {
            format!("Check computer {} over ssh and save it?", new.name)
        }),
        Job::RemoveComputer { name } => (
            Need::Remove,
            format!("Remove computer {name} from the list?"),
        ),
        Job::Call { call, .. } => match call {
            Call::Answer { id, text } => yes(format!("Answer {id}: \"{text}\"?")),
            Call::Patch { id, .. } => yes(format!("Save the changes to {id}?")),
            Call::Create { new, .. } => yes(format!(
                "Create the ticket \"{}\" in {}?",
                new.title, new.project
            )),
            Call::HandBack { id } => yes(format!("Hand {id} back to millhouse?")),
            Call::SetToolchains { project, ids } => yes(format!(
                "Set the toolchains of {project} to {}?",
                if ids.is_empty() {
                    "none".to_string()
                } else {
                    ids.join(", ")
                }
            )),
            Call::ImageConfirm {
                project, answer, ..
            } if answer == DELETE_ANSWER => (
                Need::Remove,
                format!("Delete the sandbox of {project} and make it again?"),
            ),
            Call::ImageConfirm {
                project, answer, ..
            } => yes(format!("Image of {project}: {answer}?")),
            Call::SaveContext { name, .. } => yes(format!("Save context {name}?")),
            Call::SaveContextField { name, field, value } => {
                yes(format!("Set {field} of context {name} to {value}?"))
            }
            Call::AddContext { name, .. } => yes(format!("Add context {name}?")),
            Call::RemoveContext { name } => (Need::Remove, format!("Remove context {name}?")),
            Call::SavePlaybook { project, .. } => yes(format!("Save the playbook of {project}?")),
            Call::Move { .. }
            | Call::Turn { .. }
            | Call::AskBefore { .. }
            | Call::RemovalPreview { .. }
            | Call::Toolchains { .. }
            | Call::ImagePreview { .. }
            | Call::Contexts { .. }
            | Call::ContextsBox
            | Call::ContextText { .. }
            | Call::PlaybookText { .. } => free,
        },
    }
}

/// The step that does what an action does.
pub fn action(a: &Action) -> &'static str {
    match a {
        Action::Move(_) | Action::Lane(_) => "select",
        Action::Project(_) => "go_project",
        Action::NextTab => "next_agent",
        Action::FocusPart(_) => "focus",
        Action::NextNeedsYou => "next_needs_you",
        Action::Open => "open_ticket",
        Action::StepEnter | Action::OpenReader(_) => "open_step",
        Action::NewTicket => "new_ticket",
        Action::NewProject => "new_project",
        Action::RefreshAgents => "refresh_agents",
        Action::RemoveProject => "remove_project",
        Action::MoveCard(_) | Action::Queue | Action::Unqueue | Action::Drag(..) => "move_ticket",
        Action::Edit => "edit_ticket",
        Action::EditPlaybook => "edit_playbook",
        Action::Hide(_) => "hide",
        Action::Zoom => "zoom",
        Action::EnterSession => "enter_session",
        Action::LeaveSession => "leave_session",
        Action::SessionKey(_) => "session_keys",
        Action::HandBack => "hand_back",
        Action::ToggleAskBefore => "ask_before_each_step",
        Action::OpenPr => "open_pull_request",
        Action::OpenRepo => "open_repository",
        Action::Shell => "shell",
        Action::TokenDialog | Action::ProjectToken => "github_token",
        Action::ClaudeToken => "claude_token",
        Action::Toolchains => "toolchains",
        Action::Contexts => "contexts",
        Action::Search => "search",
        Action::Keys => "key_list",
        Action::Jump => "jump_box",
        Action::Quit => "quit",
        Action::StartServer => "start_server",
        Action::Mcp => "mcp_panel",
        Action::AddComputer => "add_computer",
        Action::RemoveComputer(_) => "remove_computer",
        Action::Click(h) | Action::DoubleClick(h) => hit(h),
        Action::Scroll(..) => "scroll",
        Action::Resize(..) | Action::ResizeEnd => "resize",
    }
}

/// The step that does what a click on `h` does.
pub fn hit(h: &Hit) -> &'static str {
    match h {
        Hit::Part(_) | Hit::PartTitle(_) | Hit::Pane => "focus",
        Hit::HideKey(_) => "hide",
        Hit::Computer(_) => "go_computer",
        Hit::Project(..) => "go_project",
        Hit::Lane(_) | Hit::Ticket(_) => "go_ticket",
        // a main agent, or a helper of it, by its row in the projects part
        Hit::Agent(..) => "select",
        Hit::OtherAgent(..) | Hit::AgentRow(_) => "go_agent",
        Hit::McpBlock(_) | Hit::McpKey(..) => "box_keys",
        Hit::Toast(_) => "open_toast",
        Hit::Edge { .. } => "resize",
    }
}

/// The step that does what a command of the jump box does.
pub fn jump(c: &JumpCmd) -> &'static str {
    match c {
        JumpCmd::Hide(_) => "hide",
        JumpCmd::Show(_) => "show",
        JumpCmd::Zoom(_) | JumpCmd::Unzoom => "zoom",
        JumpCmd::LayoutReset => "reset_view",
        JumpCmd::StartServer => "start_server",
        JumpCmd::OpenWeb => "open_web_page",
        JumpCmd::Mcp => "mcp_panel",
        JumpCmd::Act(a) => action(&a.action()),
    }
}

#[cfg(test)]
mod tests {
    /// Every step named in this file is one Claude can choose.
    #[test]
    fn every_named_step_exists() {
        let schema = crate::voice::steps::schema().to_string();
        let src = include_str!("reach.rs");
        let src = &src[src.find("pub fn action(").unwrap()..src.find("#[cfg(test)]").unwrap()];
        let mut n = 0;
        for l in src.lines().filter(|l| l.contains("=> \"")) {
            let s = l.split("=> \"").nth(1).unwrap().split('"').next().unwrap();
            assert!(schema.contains(&format!("\"{s}\"")), "{s} is not a step");
            n += 1;
        }
        assert!(n > 40, "{n}");
    }
}
