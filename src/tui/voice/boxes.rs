//! What voice control can do in each box: its fields, its checklist, its own way to save and
//! to leave. Filling sets the box's fields; everything that leaves a box goes through its
//! keys, as if the owner pressed them.

use super::super::actions::Overlay;
use super::super::claude_token_box::ClaudeTokenState;
use super::super::computer_box::{COMP_FIELDS, CompField, CompState, RemoveCompState};
use super::super::contexts_box::{FIELDS, Phase as Contexts};
use super::super::editor::Editor;
use super::super::forms::{
    PROJECT_FIELDS, ProjectField, TICKET_FIELDS, TicketField, context_name, priority_name,
};
use super::super::image_box::Phase as Image;
use super::super::line_input::LineInput;
use super::super::remove_box::RemoveState;
use super::super::token_box::TokenState;
use super::super::toolchains_box::Phase as Toolchains;
use crate::ticket::{Context, Priority};
use crate::voice::steps::BoxName;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use serde_json::{Value, json};

/// The boxes, for Claude. `the_catalogue_names_every_field` keeps it complete.
pub const CATALOGUE: &str = r#"- ticket (act new_ticket, edit_ticket): fields title, project (one of the board's), tags (comma separated), description, priority (urgent, high, normal, low). confirm saves.
- project (act new_project): fields computer, name, context (personal, work), clone_url (only for a context the computer lacks), description, repo_url (an existing repository; empty makes a new one), visibility (public, private), toolchains (comma separated ids). toggle switches one toolchain. confirm creates it.
- answer (act open_ticket on a ticket that needs the owner): field text. confirm sends it. With numbered choices: box_keys with the number sends that choice.
- jump (act jump_box): field query. confirm runs the first match. Prefer a step of its own.
- search: field query. Prefer the step search.
- key_list: the list of keys; close.
- github_token (act github_token): paste_token, then confirm stores it. box_keys o opens GitHub's page for a new token, c copies its link.
- claude_token (act claude_token): paste_token, then confirm stores it. box_keys r checks the stored one again, c copies the command that makes one.
- remove_project (act remove_project): confirm removes it.
- toolchains (act toolchains): toggle with the toolchain's name, then confirm saves. box_keys b opens the image box.
- contexts (act contexts): fields context (opens that one), then repo_url_template, image, providers, toolchains, stage_max_secs (fill one, confirm saves it, then the next). box_keys a adds the missing context (field clone_url, confirm), x asks to remove the open one (confirm), e opens its text in the owner's editor.
- context_error, playbook_error: an edited text the server refused. confirm opens the editor again; box_keys d throws the text away.
- image: box_keys with the letter of one of its choices, i for details; field sandbox_name when deleting asks for it, then confirm.
- mcp (act mcp_panel): one block for each computer. select moves between them, box_keys r registers, x removes the registration, s starts osh, o stops osh, S starts the server; confirm answers its question.
- computer (act add_computer): fields name, ssh, millhouse, osh, claude (programs, usually left empty). confirm checks and saves it. After a failed check box_keys a saves it anyway, r tries again, e edits. box_keys ctrl-g shows the ssh guide.
- remove_computer: confirm removes it from the list.
- reader (act open_step): a transcript. scroll with part details; field search; box_keys n, N for the next and previous match, g and G for the start and end. close leaves.
"#;

/// Which box is open.
pub fn name(o: &Overlay) -> BoxName {
    match o {
        Overlay::Answer(_) => BoxName::Answer,
        Overlay::Ticket(_) => BoxName::Ticket,
        Overlay::Project(_) => BoxName::Project,
        Overlay::Jump(_) => BoxName::Jump,
        Overlay::Search(_) => BoxName::Search,
        Overlay::Keys => BoxName::KeyList,
        Overlay::Token(_) => BoxName::GithubToken,
        Overlay::ClaudeToken(_) => BoxName::ClaudeToken,
        Overlay::Remove(_) => BoxName::RemoveProject,
        Overlay::Toolchains(_) => BoxName::Toolchains,
        Overlay::Contexts(_) => BoxName::Contexts,
        Overlay::ContextError { .. } => BoxName::ContextError,
        Overlay::Image(_) => BoxName::Image,
        Overlay::Mcp(_) => BoxName::Mcp,
        Overlay::Computer(_) => BoxName::Computer,
        Overlay::RemoveComputer(_) => BoxName::RemoveComputer,
        Overlay::Reader(_) => BoxName::Reader,
        Overlay::PlaybookError { .. } => BoxName::PlaybookError,
    }
}

/// A box's name in words.
pub fn title(b: BoxName) -> String {
    serde_json::to_value(b)
        .ok()
        .and_then(|v| v.as_str().map(|s| s.replace('_', " ")))
        .unwrap_or_default()
}

pub fn ticket_field(f: TicketField) -> &'static str {
    match f {
        TicketField::Title => "title",
        TicketField::Project => "project",
        TicketField::Tags => "tags",
        TicketField::Description => "description",
        TicketField::Priority => "priority",
    }
}

pub fn project_field(f: ProjectField) -> &'static str {
    match f {
        ProjectField::Computer => "computer",
        ProjectField::Name => "name",
        ProjectField::Context => "context",
        ProjectField::Template => "clone_url",
        ProjectField::Description => "description",
        ProjectField::RepoUrl => "repo_url",
        ProjectField::Visibility => "visibility",
        ProjectField::Toolchains => "toolchains",
    }
}

pub fn comp_field(f: CompField) -> &'static str {
    match f {
        CompField::Name => "name",
        CompField::Ssh => "ssh",
        CompField::Millhouse => "millhouse",
        CompField::Osh => "osh",
        CompField::Claude => "claude",
    }
}

/// The one of `offered` that `v` names, whatever its case.
pub fn pick<'a, S: AsRef<str>>(offered: &'a [S], v: &str) -> Option<&'a str> {
    let v = v.trim();
    offered
        .iter()
        .map(AsRef::as_ref)
        .find(|o| *o == v)
        .or_else(|| {
            offered
                .iter()
                .map(AsRef::as_ref)
                .find(|o| o.eq_ignore_ascii_case(v))
        })
}

fn no_field(field: &str) -> String {
    format!("this box has no field \"{field}\"")
}

/// Characters that take no place on the screen: the owner could not see them in a question.
fn unseen(c: char) -> bool {
    matches!(c,
        '\u{ad}' | '\u{34f}' | '\u{61c}' | '\u{115f}' | '\u{1160}' | '\u{17b4}' | '\u{17b5}'
        | '\u{180b}'..='\u{180f}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}'
        | '\u{2060}'..='\u{206f}' | '\u{3164}' | '\u{fe00}'..='\u{fe0f}' | '\u{feff}'
        | '\u{ffa0}' | '\u{fff0}'..='\u{fffb}' | '\u{1d173}'..='\u{1d17a}'
        | '\u{e0000}'..='\u{e0fff}')
}

/// A text without control characters or ones that cannot be seen; line breaks stay when `lines`.
pub fn plain(s: &str, lines: bool) -> String {
    s.chars()
        .filter_map(|c| match c {
            '\n' if lines => Some('\n'),
            '\n' | '\t' => Some(' '),
            c if c.is_control() || unseen(c) => None,
            c => Some(c),
        })
        .collect()
}

fn toolchain_ids(value: &str) -> Result<Vec<String>, String> {
    let ids: Vec<&str> = crate::toolchains::CATALOG.iter().map(|e| e.id).collect();
    value
        .split(',')
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(|t| {
            pick(&ids, t)
                .map(String::from)
                .ok_or_else(|| format!("no toolchain \"{t}\"; there are {}", ids.join(", ")))
        })
        .collect()
}

/// Set a field of the open box.
pub fn fill(o: &mut Overlay, field: &str, value: &str) -> Result<(), String> {
    let line = || LineInput::from(plain(value, false).trim());
    match o {
        Overlay::Answer(b) if field == "text" && !b.sending => {
            b.editor = Editor::with_text(&plain(value, true));
        }
        Overlay::Ticket(f) if !f.sending => {
            let at = TICKET_FIELDS
                .into_iter()
                .find(|x| ticket_field(*x) == field)
                .ok_or_else(|| no_field(field))?;
            f.focus = at;
            match at {
                TicketField::Title => f.title = line(),
                TicketField::Project => {
                    let p = pick(&f.projects, value)
                        .ok_or_else(|| format!("no project \"{value}\" on this board"))?
                        .to_string();
                    f.project = p.into();
                }
                TicketField::Tags => f.tags = line(),
                TicketField::Description => f.desc = Editor::with_text(&plain(value, true)),
                TicketField::Priority => {
                    f.priority = [
                        Priority::Urgent,
                        Priority::High,
                        Priority::Normal,
                        Priority::Low,
                    ]
                    .into_iter()
                    .find(|p| priority_name(*p).eq_ignore_ascii_case(value.trim()))
                    .ok_or("the priority is urgent, high, normal or low")?;
                }
            }
        }
        Overlay::Project(f) => {
            let at = PROJECT_FIELDS
                .into_iter()
                .find(|x| project_field(*x) == field)
                .ok_or_else(|| no_field(field))?;
            f.picker = None;
            match at {
                ProjectField::Computer => {
                    let c = pick(&f.computers, value)
                        .ok_or_else(|| {
                            format!("a project can be made on {}", f.computers.join(", "))
                        })?
                        .to_string();
                    if c != f.computer {
                        f.computer = c;
                        f.known = None;
                        f.template = LineInput::new();
                        f.computer_changed = true;
                    }
                }
                ProjectField::Name => f.name = line(),
                ProjectField::Context => {
                    let c = [Context::Personal, Context::Work]
                        .into_iter()
                        .find(|c| context_name(*c).eq_ignore_ascii_case(value.trim()))
                        .ok_or("the context is personal or work")?;
                    f.set_context(c);
                }
                ProjectField::Template if !f.needs_template() => {
                    return Err("this context has its clone URL already".into());
                }
                ProjectField::Template => f.template = line(),
                ProjectField::Description => f.description = line(),
                ProjectField::RepoUrl => f.repo_url = line(),
                ProjectField::Visibility => {
                    f.public = match value.trim().to_lowercase().as_str() {
                        "public" => true,
                        "private" => false,
                        _ => return Err("the visibility is public or private".into()),
                    }
                }
                ProjectField::Toolchains => f.toolchains = toolchain_ids(value)?,
            }
        }
        Overlay::Computer(f) if matches!(f.state, CompState::Editing) => {
            let at = COMP_FIELDS
                .into_iter()
                .find(|x| comp_field(*x) == field)
                .ok_or_else(|| no_field(field))?;
            f.focus = at;
            f.error = None;
            *match at {
                CompField::Name => &mut f.name,
                CompField::Ssh => &mut f.ssh,
                CompField::Millhouse => &mut f.millhouse,
                CompField::Osh => &mut f.osh,
                CompField::Claude => &mut f.claude,
            } = line();
        }
        Overlay::Jump(j) if field == "query" => {
            j.query = line();
            (j.sel, j.top) = (0, 0);
        }
        Overlay::Search(s) if field == "query" => *s = line(),
        Overlay::Contexts(b) => match (&mut b.phase, field) {
            (Contexts::Adding { field, .. }, "clone_url") => *field = line(),
            (Contexts::Viewing | Contexts::Editing { .. }, "context") => {
                let names: Vec<&str> = b.rows.iter().map(|r| r.name.as_str()).collect();
                let n = pick(&names, value).ok_or_else(|| format!("no context \"{value}\""))?;
                let at = names.iter().position(|x| *x == n).unwrap_or(0);
                (b.cursor, b.details, b.field) = (at, true, 0);
                b.phase = Contexts::Viewing;
            }
            (Contexts::Viewing | Contexts::Editing { .. }, _) => {
                b.field = FIELDS
                    .iter()
                    .position(|(k, _, _)| *k == field)
                    .ok_or_else(|| no_field(field))?;
                b.details = true;
                b.phase = Contexts::Editing {
                    input: line(),
                    error: None,
                };
            }
            _ => return Err(no_field(field)),
        },
        Overlay::Image(b) => match &mut b.phase {
            Image::Armed { typed, wrong } if field == "sandbox_name" => {
                *typed = line();
                *wrong = false;
            }
            _ => return Err(no_field(field)),
        },
        Overlay::Reader(r) if field == "search" => {
            r.typing = Some(line());
            r.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        }
        Overlay::Token(_) | Overlay::ClaudeToken(_) => {
            return Err("a token is only pasted: copy it, then say \"paste the token\"".into());
        }
        _ => return Err(no_field(field)),
    }
    Ok(())
}

/// Switch a row of the open box's checklist.
pub fn toggle(o: &mut Overlay, item: &str) -> Result<(), String> {
    match o {
        Overlay::Toolchains(b) if b.phase == Toolchains::Editing => {
            let item = item.trim();
            let at = b
                .rows
                .iter()
                .position(|r| r.id.eq_ignore_ascii_case(item) || r.label.eq_ignore_ascii_case(item))
                .ok_or_else(|| format!("no toolchain \"{item}\""))?;
            b.cursor = at;
            b.rows[at].selected = !b.rows[at].selected;
        }
        Overlay::Project(f) => {
            let id = toolchain_ids(item)?.pop().ok_or("no toolchain named")?;
            if !f.toolchains.contains(&id) {
                f.toolchains.push(id);
            } else {
                f.toolchains.retain(|t| *t != id);
            }
        }
        _ => return Err("this box has no list to switch".into()),
    }
    Ok(())
}

fn k(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

/// The keys that save the open box, or give it its go-ahead.
pub fn confirm_keys(o: &Overlay) -> Result<Vec<KeyEvent>, String> {
    let enter = || Ok(vec![k(KeyCode::Enter)]);
    let y = || Ok(vec![k(KeyCode::Char('y'))]);
    let save = || {
        Ok(vec![KeyEvent::new(
            KeyCode::Char('s'),
            KeyModifiers::CONTROL,
        )])
    };
    let typed = |s: &str| {
        let mut v = vec![
            k(KeyCode::End),
            KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL),
        ];
        v.extend(s.chars().map(|c| k(KeyCode::Char(c))));
        v.push(k(KeyCode::Enter));
        v
    };
    match o {
        Overlay::Answer(b) if b.editor.lines().iter().all(|l| l.trim().is_empty()) => {
            Err("there is no answer in the box yet".into())
        }
        Overlay::Ticket(_) => save(),
        Overlay::Project(f) if f.picker.is_some() => enter(),
        Overlay::Project(_) => save(),
        Overlay::Computer(f) => match &f.state {
            CompState::Editing => save(),
            CompState::Checked { saved: true, .. } => enter(),
            CompState::Checked { .. } => {
                Err("the check failed: say \"save it anyway\" or \"try again\"".into())
            }
            CompState::Checking => Err("the check is still running".into()),
        },
        Overlay::Answer(_)
        | Overlay::Jump(_)
        | Overlay::Search(_)
        | Overlay::Token(_)
        | Overlay::Toolchains(_)
        | Overlay::ContextError { .. }
        | Overlay::PlaybookError { .. } => enter(),
        Overlay::ClaudeToken(b) if matches!(b.state, ClaudeTokenState::Unchecked(_)) => y(),
        Overlay::ClaudeToken(_) => enter(),
        Overlay::Remove(b) if b.state == RemoveState::Asking => Ok(typed(&b.project)),
        Overlay::RemoveComputer(b) if b.state == RemoveCompState::Asking => y(),
        Overlay::Remove(_) | Overlay::RemoveComputer(_) => Err("it is not asking now".into()),
        Overlay::Contexts(b) => match b.phase {
            Contexts::ConfirmRemove(_) => y(),
            _ => enter(),
        },
        Overlay::Image(b) => match b.phase {
            Image::Armed { .. } => Ok(typed(&b.sandbox)),
            _ => Err(format!("say which: {}", image_choices(o).join(", "))),
        },
        Overlay::Mcp(p) if p.confirm.is_some() => y(),
        Overlay::Mcp(_) | Overlay::Keys | Overlay::Reader(_) => {
            Err("there is nothing to confirm here".into())
        }
    }
}

fn image_choices(o: &Overlay) -> Vec<String> {
    match o {
        Overlay::Image(b) => b
            .choices
            .iter()
            .filter(|c| c.refused.is_none())
            .map(|c| format!("{} ({})", c.answer, c.key))
            .collect(),
        _ => vec![],
    }
}

/// The box waits for a yes or a no of its own, so a spoken one is for it.
pub fn asks(o: &Overlay) -> bool {
    match o {
        Overlay::Remove(b) => b.state == RemoveState::Asking,
        Overlay::RemoveComputer(b) => b.state == RemoveCompState::Asking,
        Overlay::Contexts(b) => matches!(b.phase, Contexts::ConfirmRemove(_)),
        Overlay::Mcp(p) => p.confirm.is_some(),
        Overlay::ClaudeToken(b) => matches!(b.state, ClaudeTokenState::Unchecked(_)),
        _ => false,
    }
}

/// Why a key must be asked about before it is pressed: it throws away a text the owner
/// wrote, and nothing of that shows in what the key starts.
pub fn loses_text(o: &Overlay, key: &KeyEvent) -> bool {
    match o {
        Overlay::PlaybookError {
            confirm_discard, ..
        }
        | Overlay::ContextError {
            confirm_discard, ..
        } => match key.code {
            KeyCode::Char('d') => !*confirm_discard,
            KeyCode::Char('y') => *confirm_discard,
            _ => false,
        },
        _ => false,
    }
}

/// Whether `key` may be pressed by voice in the box: no character reaches a token field.
pub fn key_allowed(o: &Overlay, key: &KeyEvent) -> bool {
    match (o, key.code) {
        (Overlay::Token(_), KeyCode::Char(c)) => matches!(c, 'o' | 'c'),
        (Overlay::ClaudeToken(_), KeyCode::Char(c)) => matches!(c, 'r' | 'c' | 'y'),
        _ => true,
    }
}

/// What the box says went wrong.
pub fn error(o: &Overlay) -> Option<String> {
    match o {
        Overlay::Answer(b) => b.error.clone(),
        Overlay::Ticket(f) => f.error.clone().or_else(|| f.top.clone()),
        Overlay::Project(f) => f.error.clone(),
        Overlay::Token(b) => match &b.state {
            TokenState::Failed(m) => Some(m.clone()),
            _ => None,
        },
        Overlay::ClaudeToken(b) => match &b.state {
            ClaudeTokenState::Failed(m) | ClaudeTokenState::Unchecked(m) => Some(m.clone()),
            _ => None,
        },
        Overlay::Remove(b) => match &b.state {
            RemoveState::Failed(m) => Some(m.clone()),
            _ if b.wrong => Some("the typed name is not the project's".into()),
            _ => None,
        },
        Overlay::RemoveComputer(b) => match &b.state {
            RemoveCompState::Failed(m) => Some(m.clone()),
            _ => None,
        },
        Overlay::Toolchains(b) => b.error.clone(),
        Overlay::Image(b) => b.error.clone(),
        Overlay::Computer(f) => f.error.clone(),
        Overlay::Contexts(b) => match &b.phase {
            Contexts::Editing { error, .. } => error.clone(),
            _ => b.message.clone(),
        },
        Overlay::ContextError { error, .. } | Overlay::PlaybookError { error, .. } => {
            Some(error.clone())
        }
        Overlay::Jump(_)
        | Overlay::Search(_)
        | Overlay::Keys
        | Overlay::Mcp(_)
        | Overlay::Reader(_) => None,
    }
}

/// The box goes back to how it was before the request that was declined.
pub fn back(o: &mut Overlay) {
    match o {
        Overlay::Answer(b) => b.sending = false,
        Overlay::Ticket(f) => f.sending = false,
        Overlay::Token(b) => b.state = TokenState::Idle,
        Overlay::ClaudeToken(b) => b.state = ClaudeTokenState::Idle,
        Overlay::Remove(b) => b.state = RemoveState::Asking,
        Overlay::RemoveComputer(b) => b.state = RemoveCompState::Asking,
        Overlay::Toolchains(b) => b.phase = Toolchains::Editing,
        Overlay::Image(b) => b.phase = Image::Choosing,
        Overlay::Computer(f) => f.state = CompState::Editing,
        Overlay::Contexts(b) => {
            b.phase = match b.last_input.take() {
                Some(input) => Contexts::Editing { input, error: None },
                None => Contexts::Viewing,
            }
        }
        Overlay::Mcp(p) => p.confirm = None,
        Overlay::Project(_)
        | Overlay::Jump(_)
        | Overlay::Search(_)
        | Overlay::Keys
        | Overlay::ContextError { .. }
        | Overlay::Reader(_)
        | Overlay::PlaybookError { .. } => {}
    }
}

/// The open box for Claude: what it holds, never a token.
pub fn context(o: &Overlay) -> Value {
    let list = |v: &[(&str, bool)]| -> Vec<Value> {
        v.iter()
            .map(|(n, on)| json!({"item": n, "on": on}))
            .collect()
    };
    let mut v = match o {
        Overlay::Answer(b) => json!({
            "ticket": b.ticket, "question": b.question, "choices": b.choices,
            "text": b.editor.lines().join("\n"),
        }),
        Overlay::Ticket(f) => json!({
            "editing": f.id, "title": f.title.to_string(), "project": f.project.to_string(),
            "tags": f.tags.to_string(), "description": f.desc.lines().join("\n"),
            "priority": priority_name(f.priority),
        }),
        Overlay::Project(f) => json!({
            "computer": f.computer, "computers": f.computers, "name": f.name.to_string(),
            "context": context_name(f.context), "description": f.description.to_string(),
            "repo_url": f.repo_url.to_string(), "public": f.public, "toolchains": f.toolchains,
            "clone_url_asked": f.needs_template(),
        }),
        Overlay::Jump(j) => json!({"query": j.query.to_string()}),
        Overlay::Search(s) => json!({"query": s.to_string()}),
        Overlay::Token(b) => json!({"project": b.project, "pasted": !b.field.is_empty()}),
        Overlay::ClaudeToken(b) => json!({"pasted": !b.field.is_empty()}),
        Overlay::Remove(b) => json!({"project": b.project}),
        Overlay::RemoveComputer(b) => json!({"computer": b.name}),
        Overlay::Toolchains(b) => json!({
            "project": b.project,
            "items": list(&b.rows.iter().map(|r| (r.id.as_str(), r.selected)).collect::<Vec<_>>()),
        }),
        Overlay::Contexts(b) => json!({
            "contexts": b.rows.iter().map(|r| r.name.as_str()).collect::<Vec<_>>(),
            "open": b.details.then(|| b.selected().map(|r| r.name.clone())).flatten(),
            "can_add": b.available,
            "asks_to_remove": matches!(b.phase, Contexts::ConfirmRemove(_)),
        }),
        Overlay::Image(b) => json!({
            "project": b.project, "choices": image_choices(o),
            "asks_sandbox_name": matches!(b.phase, Image::Armed { .. }),
        }),
        Overlay::Mcp(p) => json!({
            "computers": p.blocks.iter().map(|b| b.name.as_str()).collect::<Vec<_>>(),
            "selected": p.blocks.get(p.sel).map(|b| b.name.as_str()),
            "asks": p.confirm.is_some(),
        }),
        Overlay::Computer(f) => json!({
            "name": f.name.to_string(), "ssh": f.ssh.to_string(),
            "check_failed": matches!(f.state, CompState::Checked { saved: false, .. }),
        }),
        Overlay::Reader(r) => json!({"title": r.title}),
        Overlay::ContextError { name, .. } => json!({"context": name}),
        Overlay::PlaybookError { project, .. } => json!({"project": project}),
        Overlay::Keys => json!({}),
    };
    v["box"] = json!(name(o));
    if let Some(e) = error(o) {
        v["error"] = json!(e);
    }
    v
}

/// A key by its spoken name.
pub fn key(s: &str) -> Option<KeyEvent> {
    let (mut m, mut s) = (KeyModifiers::NONE, s.trim());
    while let Some((p, rest)) = s.split_once('-').filter(|(_, r)| !r.is_empty()) {
        m |= match p.to_lowercase().as_str() {
            "ctrl" => KeyModifiers::CONTROL,
            "shift" => KeyModifiers::SHIFT,
            "alt" => KeyModifiers::ALT,
            _ => return None,
        };
        s = rest;
    }
    let code = match s.to_lowercase().as_str() {
        "enter" | "return" => KeyCode::Enter,
        "esc" | "escape" => KeyCode::Esc,
        "tab" if m.contains(KeyModifiers::SHIFT) => KeyCode::BackTab,
        "tab" => KeyCode::Tab,
        "space" => KeyCode::Char(' '),
        "backspace" => KeyCode::Backspace,
        "delete" => KeyCode::Delete,
        "up" => KeyCode::Up,
        "down" => KeyCode::Down,
        "left" => KeyCode::Left,
        "right" => KeyCode::Right,
        "home" => KeyCode::Home,
        "end" => KeyCode::End,
        "pageup" => KeyCode::PageUp,
        "pagedown" => KeyCode::PageDown,
        _ => {
            let mut it = s.chars();
            let c = it.next().filter(|c| !c.is_control())?;
            if it.next().is_some() {
                return None;
            }
            KeyCode::Char(c)
        }
    };
    Some(KeyEvent::new(code, m))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_catalogue_names_every_field() {
        let line = |b: &str| {
            CATALOGUE
                .lines()
                .find(|l| l.starts_with(&format!("- {b}")))
                .unwrap_or_else(|| panic!("{b} is not in the catalogue"))
        };
        for f in TICKET_FIELDS {
            assert!(line("ticket").contains(ticket_field(f)), "{f:?}");
        }
        for f in PROJECT_FIELDS {
            assert!(line("project").contains(project_field(f)), "{f:?}");
        }
        for f in COMP_FIELDS {
            assert!(line("computer").contains(comp_field(f)), "{f:?}");
        }
        for (f, _, _) in FIELDS {
            assert!(line("contexts").contains(f), "{f}");
        }
        let all = crate::voice::steps::schema().to_string();
        let at = all
            .find("\"answer\",\"ticket\",\"project\"")
            .expect("the boxes");
        for b in all[at..all[at..].find(']').unwrap() + at].split(',') {
            let b = b.trim_matches('"');
            assert!(CATALOGUE.contains(b), "{b} is not in the catalogue");
        }
    }

    #[test]
    fn keys_by_name() {
        assert_eq!(key("enter").unwrap().code, KeyCode::Enter);
        assert_eq!(key("shift-tab").unwrap().code, KeyCode::BackTab);
        assert_eq!(
            key("ctrl-c").unwrap(),
            KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL)
        );
        assert_eq!(key("-").unwrap().code, KeyCode::Char('-'));
        assert_eq!(key("S").unwrap().code, KeyCode::Char('S'));
        for bad in ["", "rm -rf", "hyper-x", "\u{1b}"] {
            assert!(key(bad).is_none(), "{bad:?}");
        }
    }
}
