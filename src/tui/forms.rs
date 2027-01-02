//! Forms and the jump box: their fields, editing, validation and what they send. No drawing, no I/O.

use super::editor::{Editor, EditorOut};
use super::layout::{Layout, Part};
use super::line_input::LineInput;
use super::state::App;
use crate::computers::this_computer;
use crate::store::{NewTicket, TicketPatch};
use crate::ticket::{Context, Priority, Status, Ticket};
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use serde_json::{Value, json};

/// The grey line under the clone URL of a context the config lacks (the web form says the same).
pub fn template_help(context: &str, config_path: &str) -> String {
    format!(
        "{context} is not in this computer's config: saving adds [contexts.{context}] to {config_path}"
    )
}

/// What the toolchains line says while nothing is picked, for a new repository and for an
/// existing one (the web form's is the same).
pub const TOOLCHAINS_NONE_NEW: &str = "none yet; a run finds them in the files";
pub const TOOLCHAINS_NONE_EXISTING: &str = "detected from the repository";
/// The grey line under the toolchains line while it is focused.
pub const TOOLCHAINS_HELP: &str = "enter picks toolchains";
/// The key line of the toolchains checklist.
pub const PICK_HINT: &str = "j/k move · space toggles · enter done · esc back";
/// The key line of the form while the toolchains line is focused.
pub const FORM_HINT_TOOLCHAINS: &str =
    "tab next field · enter picks toolchains · ctrl+s saves · esc cancels";

/// Why the visibility line is not shown while a repository is given.
pub const VISIBILITY_NOTE: &str = "visibility applies only to a new repository";

/// The grey, not-sent computer line of the new ticket form.
pub const COMPUTER_NOTE: &str = "this computer / any free";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FormOut {
    None,
    Cancel,
    Submit,
}

/// Plain text typing: a character inserts at the cursor, the cursor keys move it and
/// backspace/delete remove (see [`LineInput`]). True when the key was text.
pub fn type_text(s: &mut LineInput, k: KeyEvent) -> bool {
    s.key(k)
}

fn cycle<T: Copy + PartialEq>(all: &[T], cur: T, forward: bool) -> T {
    let i = all.iter().position(|x| *x == cur).unwrap_or(0);
    let n = all.len();
    all[if forward {
        (i + 1) % n
    } else {
        (i + n - 1) % n
    }]
}

fn is_cycle_key(k: KeyEvent) -> Option<bool> {
    match k.code {
        KeyCode::Right | KeyCode::Char(' ') => Some(true),
        KeyCode::Left => Some(false),
        _ => None,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TicketField {
    Title,
    Project,
    Tags,
    Description,
    Priority,
}

pub const TICKET_FIELDS: [TicketField; 5] = [
    TicketField::Title,
    TicketField::Project,
    TicketField::Tags,
    TicketField::Description,
    TicketField::Priority,
];

const PRIORITIES: [Priority; 4] = [
    Priority::Urgent,
    Priority::High,
    Priority::Normal,
    Priority::Low,
];

pub fn priority_name(p: Priority) -> &'static str {
    match p {
        Priority::Urgent => "urgent",
        Priority::High => "high",
        Priority::Normal => "normal",
        Priority::Low => "low",
    }
}

pub fn context_name(c: Context) -> &'static str {
    match c {
        Context::Personal => "personal",
        Context::Work => "work",
    }
}

/// New ticket (`id` is None) or edit of one.
#[derive(Debug, Clone)]
pub struct TicketForm {
    pub id: Option<String>,
    /// A message above the fields: the server's reason for a refused queue.
    pub top: Option<String>,
    /// The last error from the server; the form stays open.
    pub error: Option<String>,
    /// The save is on its way: the form says so and takes no second `enter`.
    pub sending: bool,
    /// The token of this form's last save: its answer is matched to this form by it, so
    /// the answer of a form closed with `esc` never lands in another one.
    pub sent: u64,
    pub title: LineInput,
    pub project: LineInput,
    pub tags: LineInput,
    pub desc: Editor,
    pub priority: Priority,
    pub focus: TicketField,
    pub projects: Vec<String>,
    original: Option<Ticket>,
}

impl TicketForm {
    pub fn new_ticket(projects: Vec<String>, project: Option<&str>) -> TicketForm {
        TicketForm {
            id: None,
            top: None,
            error: None,
            sending: false,
            sent: 0,
            title: LineInput::new(),
            // the project the board shows, else the only one there is
            project: match (project, projects.as_slice()) {
                (Some(p), _) => p.into(),
                (None, [only]) => only.as_str().into(),
                _ => LineInput::new(),
            },
            tags: LineInput::new(),
            desc: Editor::new(),
            priority: Priority::default(),
            focus: TicketField::Title,
            projects,
            original: None,
        }
    }

    pub fn edit(t: &Ticket, projects: Vec<String>, top: Option<String>) -> TicketForm {
        TicketForm {
            id: Some(t.id.clone()),
            top,
            error: None,
            sending: false,
            sent: 0,
            title: t.title.clone().unwrap_or_default().into(),
            project: t.project.clone().unwrap_or_default().into(),
            tags: t.tags.join(", ").into(),
            desc: Editor::with_text(&t.description),
            priority: t.priority,
            focus: TicketField::Title,
            projects,
            original: Some(t.clone()),
        }
    }

    /// Projects whose name contains what is typed in the project field.
    pub fn suggestions(&self) -> Vec<&str> {
        let q = self.project.to_lowercase();
        self.projects
            .iter()
            .map(String::as_str)
            .filter(|p| p.to_lowercase().contains(&q))
            .collect()
    }

    fn step(&mut self, forward: bool) {
        self.focus = cycle(&TICKET_FIELDS, self.focus, forward);
    }

    fn description(&self) -> String {
        self.desc.lines().join("\n")
    }

    pub fn key(&mut self, k: KeyEvent) -> FormOut {
        if k.kind == KeyEventKind::Release {
            return FormOut::None;
        }
        if k.modifiers == KeyModifiers::CONTROL && k.code == KeyCode::Char('s') {
            return FormOut::Submit;
        }
        match k.code {
            KeyCode::Tab => return self.step_out(true),
            KeyCode::BackTab => return self.step_out(false),
            _ => {}
        }
        match self.focus {
            TicketField::Description => {
                if k.code == KeyCode::Enter && self.description().trim().is_empty() {
                    return FormOut::Submit;
                }
                match self.desc.key(k) {
                    EditorOut::Send(_) => FormOut::Submit,
                    EditorOut::Cancel => FormOut::Cancel,
                    _ => FormOut::None,
                }
            }
            f => {
                if k.code == KeyCode::Esc {
                    return FormOut::Cancel;
                }
                if k.code == KeyCode::Enter {
                    return FormOut::Submit;
                }
                match f {
                    TicketField::Title => {
                        type_text(&mut self.title, k);
                    }
                    TicketField::Tags => {
                        type_text(&mut self.tags, k);
                    }
                    TicketField::Project => {
                        if !type_text(&mut self.project, k) {
                            self.pick_project(k);
                        }
                    }
                    TicketField::Priority => {
                        if let Some(fw) = is_cycle_key(k) {
                            self.priority = cycle(&PRIORITIES, self.priority, fw);
                        }
                    }
                    TicketField::Description => {}
                }
                FormOut::None
            }
        }
    }

    fn step_out(&mut self, fw: bool) -> FormOut {
        self.step(fw);
        FormOut::None
    }

    /// Left/Right/Down/Up in the project field walk through the known projects.
    fn pick_project(&mut self, k: KeyEvent) {
        let fw = match k.code {
            KeyCode::Right | KeyCode::Down => true,
            KeyCode::Left | KeyCode::Up => false,
            _ => return,
        };
        if self.projects.is_empty() {
            return;
        }
        let i = self.projects.iter().position(|p| self.project == *p);
        let n = self.projects.len();
        let next = match (i, fw) {
            (Some(i), true) => (i + 1) % n,
            (Some(i), false) => (i + n - 1) % n,
            (None, true) => 0,
            (None, false) => n - 1,
        };
        self.project = self.projects[next].clone().into();
    }

    fn tag_list(&self) -> Vec<String> {
        self.tags
            .split([',', ' '])
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .map(String::from)
            .collect()
    }

    fn checked(&self) -> Result<(String, String), String> {
        let title = self.title.trim();
        let project = self.project.trim();
        if title.is_empty() {
            return Err("the title is empty".into());
        }
        if project.is_empty() {
            return Err("pick a project".into());
        }
        Ok((title.to_string(), project.to_string()))
    }

    /// The body of a new ticket. The computer is not part of it.
    pub fn to_new(&self) -> Result<NewTicket, String> {
        let (title, project) = self.checked()?;
        Ok(NewTicket {
            title,
            project,
            tags: self.tag_list(),
            description: self.description(),
            priority: Some(self.priority),
        })
    }

    /// Only the fields that differ from the ticket as it was opened.
    pub fn to_patch(&self) -> Result<TicketPatch, String> {
        let (title, project) = self.checked()?;
        let Some(o) = &self.original else {
            return Err("not an edit".into());
        };
        let mut p = TicketPatch::default();
        if o.title.as_deref() != Some(title.as_str()) {
            p.title = Some(title);
        }
        if o.project.as_deref() != Some(project.as_str()) {
            p.project = Some(project);
        }
        let tags = self.tag_list();
        if tags != o.tags {
            p.tags = Some(tags);
        }
        let d = self.description();
        if d != o.description {
            p.description = Some(d);
        }
        if self.priority != o.priority {
            p.priority = Some(self.priority);
        }
        let none = p.title.is_none()
            && p.project.is_none()
            && p.tags.is_none()
            && p.description.is_none()
            && p.priority.is_none();
        if none {
            return Err("nothing changed".into());
        }
        Ok(p)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProjectField {
    /// The computer the project is made on (a choice, only while more than one is offered).
    Computer,
    Name,
    Context,
    /// The clone URL of a context this computer's config does not have yet.
    Template,
    Description,
    RepoUrl,
    Visibility,
    Toolchains,
}

pub const PROJECT_FIELDS: [ProjectField; 8] = [
    ProjectField::Computer,
    ProjectField::Name,
    ProjectField::Context,
    ProjectField::Template,
    ProjectField::Description,
    ProjectField::RepoUrl,
    ProjectField::Visibility,
    ProjectField::Toolchains,
];

/// The toolchains checklist of the new project form: a row per catalog entry. It works on a
/// copy, so `esc` leaves the form's picks as they were.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolchainPick {
    pub rows: Vec<(&'static str, bool)>,
    pub cursor: usize,
}

impl ToolchainPick {
    pub fn new(picked: &[String]) -> ToolchainPick {
        ToolchainPick {
            rows: crate::toolchains::CATALOG
                .iter()
                .map(|e| (e.id, picked.iter().any(|p| p == e.id)))
                .collect(),
            cursor: 0,
        }
    }

    pub fn ids(&self) -> Vec<String> {
        self.rows
            .iter()
            .filter(|r| r.1)
            .map(|r| r.0.to_string())
            .collect()
    }
}

/// New project: with a repository address it adds an existing repository, without one it
/// creates a new repository.
#[derive(Debug, Clone)]
pub struct ProjectForm {
    pub error: Option<String>,
    /// The computer the project is made on: one of `computers`.
    pub computer: String,
    /// The computers that can be reached now, to choose from; with one, it is only shown.
    pub computers: Vec<String>,
    /// The computer was changed: the contexts shown are another computer's, and the UI
    /// loop asks for the new one's (it clears this).
    pub computer_changed: bool,
    pub name: LineInput,
    pub context: Context,
    pub description: LineInput,
    pub repo_url: LineInput,
    pub public: bool,
    /// The toolchain ids picked, in catalog order; empty detects them (an existing
    /// repository) or leaves them out (a new, empty one).
    pub toolchains: Vec<String>,
    /// The checklist, while it is open.
    pub picker: Option<ToolchainPick>,
    pub focus: ProjectField,
    /// What this computer's server said about contexts (`GET /api/contexts`); `None` until it
    /// answers, and then nothing is asked beyond the form's own fields.
    pub known: Option<ContextsKnown>,
    /// The clone URL for a context the config lacks (prefilled from `known`).
    pub template: LineInput,
}

/// The server's answer to `GET /api/contexts`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContextsKnown {
    pub contexts: Vec<String>,
    pub config_path: String,
    pub default_template: String,
}

impl ContextsKnown {
    pub fn from_value(v: &Value) -> Option<ContextsKnown> {
        let names = v.get("contexts")?.as_array()?;
        Some(ContextsKnown {
            contexts: names
                .iter()
                .filter_map(|n| n.as_str().map(str::to_string))
                .collect(),
            config_path: v.get("config_path")?.as_str()?.to_string(),
            default_template: v.get("default_template")?.as_str()?.to_string(),
        })
    }
}

impl Default for ProjectForm {
    fn default() -> Self {
        ProjectForm::new()
    }
}

impl ProjectForm {
    /// The form for a user who came from a project of `context` (that one is the default).
    pub fn in_context(context: Option<Context>) -> ProjectForm {
        ProjectForm {
            context: context.unwrap_or(Context::Personal),
            ..ProjectForm::new()
        }
    }

    /// The form for a user who came from a project of `context` on computer `from`: it
    /// starts on `from` when that is one of `offered` (else on this computer).
    pub fn on_computer(context: Option<Context>, from: &str, offered: Vec<String>) -> ProjectForm {
        let mut f = ProjectForm::in_context(context);
        let here = this_computer();
        let mut offered = offered;
        if !offered.iter().any(|c| c == here) {
            offered.insert(0, here.to_string());
        }
        f.computer = if offered.iter().any(|c| c == from) {
            from.to_string()
        } else {
            here.to_string()
        };
        f.computers = offered;
        // the computer comes first: it decides the contexts the rest of the form offers
        if f.computers.len() > 1 {
            f.focus = ProjectField::Computer;
        }
        f
    }

    pub fn new() -> ProjectForm {
        ProjectForm {
            error: None,
            computer: this_computer().to_string(),
            computers: vec![this_computer().to_string()],
            computer_changed: false,
            name: LineInput::new(),
            context: Context::Personal,
            description: LineInput::new(),
            repo_url: LineInput::new(),
            public: false,
            toolchains: Vec::new(),
            picker: None,
            focus: ProjectField::Name,
            known: None,
            template: LineInput::new(),
        }
    }

    /// Takes the server's contexts; fills the clone URL when the picked context needs one.
    pub fn set_known(&mut self, k: ContextsKnown) {
        self.known = Some(k);
        self.prefill_template();
    }

    /// Picks a context, as its keys do.
    pub fn set_context(&mut self, c: Context) {
        self.context = c;
        self.prefill_template();
    }

    /// Whether the picked context is one this computer's config does not have, so the form
    /// asks for its clone URL and the server writes the table.
    pub fn needs_template(&self) -> bool {
        self.known
            .as_ref()
            .is_some_and(|k| !k.contexts.iter().any(|n| n == context_name(self.context)))
    }

    fn prefill_template(&mut self) {
        if self.needs_template()
            && self.template.is_empty()
            && let Some(k) = &self.known
        {
            self.template = k.default_template.as_str().into();
        }
    }

    /// The fields Tab goes through: the clone URL only while it is asked for.
    fn fields(&self) -> Vec<ProjectField> {
        PROJECT_FIELDS
            .iter()
            .copied()
            .filter(|f| *f != ProjectField::Computer || self.computers.len() > 1)
            .filter(|f| *f != ProjectField::Template || self.needs_template())
            .filter(|f| *f != ProjectField::Visibility || !self.adds_existing())
            .collect()
    }

    /// The context to add to the config and its clone URL, when the form asks for one.
    pub fn new_context(&self) -> Option<(String, String)> {
        self.needs_template().then(|| {
            (
                context_name(self.context).to_string(),
                self.template.trim().to_string(),
            )
        })
    }

    /// What the toolchains line shows: the picks, or what happens with none.
    pub fn toolchains_text(&self) -> String {
        if !self.toolchains.is_empty() {
            self.toolchains.join(", ")
        } else if self.adds_existing() {
            TOOLCHAINS_NONE_EXISTING.into()
        } else {
            TOOLCHAINS_NONE_NEW.into()
        }
    }

    pub fn adds_existing(&self) -> bool {
        !self.repo_url.trim().is_empty()
    }

    pub fn key(&mut self, k: KeyEvent) -> FormOut {
        if k.kind == KeyEventKind::Release {
            return FormOut::None;
        }
        if k.modifiers == KeyModifiers::CONTROL && k.code == KeyCode::Char('s') {
            return FormOut::Submit;
        }
        if let Some(p) = self.picker.as_mut() {
            let last = p.rows.len() - 1;
            match k.code {
                KeyCode::Esc => self.picker = None,
                KeyCode::Enter => {
                    self.toolchains = p.ids();
                    self.picker = None;
                }
                KeyCode::Down | KeyCode::Char('j') => p.cursor = (p.cursor + 1).min(last),
                KeyCode::Up | KeyCode::Char('k') => p.cursor = p.cursor.saturating_sub(1),
                KeyCode::Char(' ') => p.rows[p.cursor].1 = !p.rows[p.cursor].1,
                _ => {}
            }
            return FormOut::None;
        }
        if self.focus == ProjectField::Toolchains
            && matches!(k.code, KeyCode::Enter | KeyCode::Char(' '))
            && k.modifiers.is_empty()
        {
            self.picker = Some(ToolchainPick::new(&self.toolchains));
            return FormOut::None;
        }
        match k.code {
            KeyCode::Tab => self.focus = cycle(&self.fields(), self.focus, true),
            KeyCode::BackTab => self.focus = cycle(&self.fields(), self.focus, false),
            KeyCode::Esc => return FormOut::Cancel,
            KeyCode::Enter => return FormOut::Submit,
            _ => match self.focus {
                ProjectField::Name => {
                    type_text(&mut self.name, k);
                }
                ProjectField::Computer => {
                    if let Some(fw) = is_cycle_key(k) {
                        let at = self
                            .computers
                            .iter()
                            .position(|c| *c == self.computer)
                            .unwrap_or(0);
                        let n = self.computers.len();
                        self.computer = self.computers
                            [if fw { (at + 1) % n } else { (at + n - 1) % n }]
                        .clone();
                        // the other computer has its own contexts: ask it again
                        self.known = None;
                        self.template = LineInput::new();
                        self.computer_changed = true;
                    }
                }
                ProjectField::Template => {
                    type_text(&mut self.template, k);
                }
                ProjectField::Description => {
                    type_text(&mut self.description, k);
                }
                ProjectField::RepoUrl => {
                    type_text(&mut self.repo_url, k);
                }
                ProjectField::Toolchains => {}
                ProjectField::Context => {
                    if let Some(fw) = is_cycle_key(k) {
                        self.context = cycle(&[Context::Personal, Context::Work], self.context, fw);
                        self.prefill_template();
                    }
                }
                ProjectField::Visibility => {
                    if is_cycle_key(k).is_some() {
                        self.public = !self.public;
                    }
                }
            },
        }
        FormOut::None
    }

    /// Whether it adds an existing repository, and the JSON to send.
    pub fn payload(&self) -> Result<(bool, Value), String> {
        let name = self.name.trim();
        if name.is_empty() {
            return Err("the name is empty".into());
        }
        let context = context_name(self.context);
        if let Some((n, t)) = self.new_context() {
            crate::config::check_new_context(&n, &t)?;
        }
        let desc = self.description.trim();
        let ids = crate::toolchains::check_ids(&self.toolchains)?;
        if self.adds_existing() {
            let mut v = json!({"name": name, "context": context, "repo_url": self.repo_url.trim()});
            if !desc.is_empty() {
                v["description"] = json!(desc);
            }
            if !ids.is_empty() {
                v["toolchains"] = json!(ids);
            }
            Ok((true, v))
        } else {
            let vis = if self.public { "public" } else { "private" };
            let mut v =
                json!({"name": name, "context": context, "description": desc, "visibility": vis});
            if !ids.is_empty() {
                v["toolchains"] = json!(ids);
            }
            Ok((false, v))
        }
    }
}

// ---- jump box

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JumpCmd {
    Hide(Part),
    Show(Part),
    Zoom(Part),
    Unzoom,
    LayoutReset,
    StartServer,
    OpenWeb,
    Mcp,
    /// What a key does, run as if the key was pressed.
    Act(JumpAct),
}

/// The key actions the jump box offers, each listed only when it can act now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JumpAct {
    NewTicket,
    NewProject,
    Open,
    Edit,
    EditPlaybook,
    Queue,
    Unqueue,
    MoveLeft,
    MoveRight,
    OpenPr,
    OpenRepo,
    NextNeedsYou,
    EnterSession,
    HandBack,
    AskBefore,
    Shell,
    TokenDialog,
    ProjectToken,
    Toolchains,
    Contexts,
    RefreshAgents,
    Search,
    Keys,
    AddComputer,
    ClaudeToken,
}

impl JumpAct {
    pub fn action(self) -> super::input::Action {
        use super::input::{Action, Dir};
        match self {
            JumpAct::NewTicket => Action::NewTicket,
            JumpAct::NewProject => Action::NewProject,
            JumpAct::Open => Action::Open,
            JumpAct::Edit => Action::Edit,
            JumpAct::EditPlaybook => Action::EditPlaybook,
            JumpAct::Queue => Action::Queue,
            JumpAct::Unqueue => Action::Unqueue,
            JumpAct::MoveLeft => Action::MoveCard(Dir::Left),
            JumpAct::MoveRight => Action::MoveCard(Dir::Right),
            JumpAct::OpenPr => Action::OpenPr,
            JumpAct::OpenRepo => Action::OpenRepo,
            JumpAct::NextNeedsYou => Action::NextNeedsYou,
            JumpAct::EnterSession => Action::EnterSession,
            JumpAct::HandBack => Action::HandBack,
            JumpAct::AskBefore => Action::ToggleAskBefore,
            JumpAct::Shell => Action::Shell,
            JumpAct::TokenDialog => Action::TokenDialog,
            JumpAct::ProjectToken => Action::ProjectToken,
            JumpAct::Toolchains => Action::Toolchains,
            JumpAct::Contexts => Action::Contexts,
            JumpAct::RefreshAgents => Action::RefreshAgents,
            JumpAct::Search => Action::Search,
            JumpAct::Keys => Action::Keys,
            JumpAct::AddComputer => Action::AddComputer,
            JumpAct::ClaudeToken => Action::ClaudeToken,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JumpItem {
    Ticket(String),
    Project(String),
    Command(JumpCmd),
    /// Switch the board to this computer.
    Computer(String),
    /// Take this computer off the list (asks first).
    RemoveComputer(String),
    Quit,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JumpOut {
    None,
    Cancel,
    Run(JumpItem),
}

/// How many rows of the list the jump box shows under the query line (headers count).
pub const SHOWN: usize = 12;

/// The groups the jump box lists its items under, in the order shown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Section {
    View,
    Ticket(String),
    Project,
    GoTo,
    Millhouse,
}

impl Section {
    pub fn name(&self) -> String {
        match self {
            Section::View => "View".into(),
            Section::Ticket(id) => format!("Ticket {id}"),
            Section::Project => "Project".into(),
            Section::GoTo => "Go to".into(),
            Section::Millhouse => "Millhouse".into(),
        }
    }

    fn rank(&self) -> u8 {
        match self {
            Section::View => 0,
            Section::Ticket(_) => 1,
            Section::Project => 2,
            Section::GoTo => 3,
            Section::Millhouse => 4,
        }
    }
}

/// A row of the jump box's list: a section header, or the result at this index.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JumpRow {
    Header(String),
    Item(usize),
}

/// The words of the jump box that quit, as in Vim (text trimmed, exact match).
pub fn quit_word(query: &str) -> bool {
    matches!(query.trim(), "q" | "wq" | "q!" | "qa" | "qa!" | "wqa" | "x")
}

fn part_name(p: Part) -> &'static str {
    match p {
        Part::Left => "projects",
        Part::Board => "board",
        Part::Live => "agents",
        Part::Details => "details",
    }
}

/// The ticket the keys act on: the agents view's when it has the keys, else the board's.
fn keyed_ticket<'a>(app: &'a App, layout: &Layout) -> Option<&'a Ticket> {
    let live = layout.zoom.unwrap_or(layout.focus) == Part::Live;
    let (a, b) = if live {
        (app.agent_sel.as_ref(), app.ticket.as_ref())
    } else {
        (app.ticket.as_ref(), app.agent_sel.as_ref())
    };
    a.or(b).and_then(|id| app.find(id))
}

fn status_word(s: Status) -> String {
    serde_json::to_value(s)
        .ok()
        .and_then(|v| v.as_str().map(|s| s.replace('_', " ")))
        .unwrap_or_default()
}

/// Every command that can act now, with the words it is typed as: the layout's (only
/// the ones that change something), then what the keys do on the selected ticket and
/// project, then the rest.
pub fn commands(app: &App, layout: &Layout) -> Vec<(Section, String, JumpCmd)> {
    use super::layout::ALL;
    let mut v = vec![];
    let shown = ALL.iter().filter(|p| layout.visible(**p)).count();
    for p in ALL {
        if layout.visible(p) && shown > 1 {
            v.push((
                Section::View,
                format!("hide {}", part_name(p)),
                JumpCmd::Hide(p),
            ));
        }
        if !layout.visible(p) {
            v.push((
                Section::View,
                format!("show {}", part_name(p)),
                JumpCmd::Show(p),
            ));
        }
    }
    for p in ALL {
        if layout.visible(p) && layout.zoom != Some(p) {
            v.push((
                Section::View,
                format!("zoom {}", part_name(p)),
                JumpCmd::Zoom(p),
            ));
        }
    }
    if layout.zoom.is_some() {
        v.push((Section::View, "unzoom".into(), JumpCmd::Unzoom));
    }
    if !layout.is_default() {
        v.push((
            Section::View,
            "reset view to default".into(),
            JumpCmd::LayoutReset,
        ));
    }
    let act = |v: &mut Vec<(Section, String, JumpCmd)>, sec: Section, name: String, a: JumpAct| {
        v.push((sec, name, JumpCmd::Act(a)));
    };
    act(
        &mut v,
        Section::Project,
        "new ticket".into(),
        JumpAct::NewTicket,
    );
    act(
        &mut v,
        Section::Project,
        "new project".into(),
        JumpAct::NewProject,
    );
    if app.project.is_some() {
        act(
            &mut v,
            Section::Project,
            "edit playbook".into(),
            JumpAct::EditPlaybook,
        );
    }
    if let Some(p) = app.project.as_deref() {
        act(
            &mut v,
            Section::Project,
            format!("toolchains for {p}"),
            JumpAct::Toolchains,
        );
        act(
            &mut v,
            Section::Project,
            format!("open the repository of {p}"),
            JumpAct::OpenRepo,
        );
    }
    if let Some(p) = app.project.as_deref()
        && super::token_box::TokenBox::for_project(app, p).is_some()
    {
        act(
            &mut v,
            Section::Project,
            format!("github token for {p}"),
            JumpAct::ProjectToken,
        );
    }
    if let Some(t) = keyed_ticket(app, layout) {
        let id = &t.id;
        act(
            &mut v,
            Section::Ticket(id.clone()),
            format!("open {id}"),
            JumpAct::Open,
        );
        act(
            &mut v,
            Section::Ticket(id.clone()),
            format!("edit {id}"),
            JumpAct::Edit,
        );
        if matches!(t.status, Status::Backlog | Status::Blocked) {
            act(
                &mut v,
                Section::Ticket(id.clone()),
                format!("queue {id}"),
                JumpAct::Queue,
            );
        }
        if t.status == Status::Queued {
            act(
                &mut v,
                Section::Ticket(id.clone()),
                format!("unqueue {id}"),
                JumpAct::Unqueue,
            );
        }
        let has_pr = t.pr_url.is_some();
        for (d, a) in [
            (super::input::Dir::Left, JumpAct::MoveLeft),
            (super::input::Dir::Right, JumpAct::MoveRight),
        ] {
            if let Ok(to) = super::actions::moves::step_target(t.status, d, has_pr) {
                act(
                    &mut v,
                    Section::Ticket(id.clone()),
                    format!("move {id} to {}", status_word(to)),
                    a,
                );
            }
        }
        if has_pr {
            act(
                &mut v,
                Section::Ticket(id.clone()),
                format!("open the pull request of {id}"),
                JumpAct::OpenPr,
            );
        }
        if t.project.is_some() {
            act(
                &mut v,
                Section::Ticket(id.clone()),
                format!("shell in {id}'s sandbox"),
                JumpAct::Shell,
            );
        }
        if super::token_box::TokenBox::for_ticket(app, t).is_some() {
            act(
                &mut v,
                Section::Ticket(id.clone()),
                format!("github token for {id}"),
                JumpAct::TokenDialog,
            );
        }
        if matches!(t.status, Status::Working | Status::NeedsYou) {
            act(
                &mut v,
                Section::Ticket(id.clone()),
                format!("hand {id} back to millhouse"),
                JumpAct::HandBack,
            );
            let on = super::view::runner_entry(app, id)
                .and_then(|e| e.get("held"))
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let word = if on { "off" } else { "on" };
            act(
                &mut v,
                Section::Ticket(id.clone()),
                format!("ask before each step {word} ({id})"),
                JumpAct::AskBefore,
            );
        }
    }
    if let Some(id) = &app.agent_sel
        && super::actions::kept_session(app, id).is_some()
    {
        act(
            &mut v,
            Section::Ticket(id.clone()),
            format!("go into {id}'s session"),
            JumpAct::EnterSession,
        );
    }
    if app.tickets.iter().any(|t| t.status == Status::NeedsYou) {
        act(
            &mut v,
            Section::GoTo,
            "next ticket that needs you".into(),
            JumpAct::NextNeedsYou,
        );
    }
    if app.project.is_some() || keyed_ticket(app, layout).is_some_and(|t| t.project.is_some()) {
        act(
            &mut v,
            Section::Project,
            "refresh the claude setup in the sandboxes".into(),
            JumpAct::RefreshAgents,
        );
    }
    act(&mut v, Section::GoTo, "search".into(), JumpAct::Search);
    act(
        &mut v,
        Section::Millhouse,
        "contexts".into(),
        JumpAct::Contexts,
    );
    act(&mut v, Section::Millhouse, "keys".into(), JumpAct::Keys);
    v.push((
        Section::Millhouse,
        "start server".into(),
        JumpCmd::StartServer,
    ));
    v.push((
        Section::Millhouse,
        "open the web page".into(),
        JumpCmd::OpenWeb,
    ));
    v.push((Section::Millhouse, "mcp".into(), JumpCmd::Mcp));
    act(
        &mut v,
        Section::Millhouse,
        "claude token".into(),
        JumpAct::ClaudeToken,
    );
    act(
        &mut v,
        Section::Millhouse,
        "add computer".into(),
        JumpAct::AddComputer,
    );
    // While the board's computer is off, what acts on its board only says so (so it is not
    // listed) and its server can be started; while it is on, `start server` has nothing to do.
    if app.off_text().is_some() {
        v.retain(|(_, _, c)| match c {
            JumpCmd::Act(a) => !super::actions::acts_on_board(&a.action()),
            _ => true,
        });
    } else {
        v.retain(|(_, _, c)| *c != JumpCmd::StartServer);
    }
    v
}

#[derive(Debug, Clone, Default)]
pub struct JumpBox {
    pub query: LineInput,
    pub sel: usize,
    /// The first row of the list that is shown (the list is `SHOWN` rows high).
    pub top: usize,
    /// The layout when the box opened: which parts can be hidden, shown or zoomed, and
    /// which ticket the keys act on.
    pub layout: Layout,
}

impl JumpBox {
    pub fn new(layout: &Layout) -> JumpBox {
        JumpBox {
            layout: layout.clone(),
            ..JumpBox::default()
        }
    }
}

impl JumpBox {
    /// What the query finds, every match, grouped by section in the order View, Ticket,
    /// Project, Go to, Millhouse. Every word of the query must appear in the line (case does
    /// not matter); a section's name counts for the commands, computers and projects in it.
    pub fn results(&self, app: &App) -> Vec<(Section, JumpItem, String)> {
        let words: Vec<String> = self
            .query
            .split_whitespace()
            .map(str::to_lowercase)
            .collect();
        let ok = |line: &str| {
            let l = line.to_lowercase();
            words.iter().all(|w| l.contains(w))
        };
        let in_sec = |sec: &Section, line: &str| ok(&format!("{} {line}", sec.name()));
        let mut out = vec![];
        if quit_word(&self.query) || (!words.is_empty() && ok("quit")) {
            out.push((Section::Millhouse, JumpItem::Quit, "quit".to_string()));
        }
        for (sec, name, c) in commands(app, &self.layout) {
            if in_sec(&sec, &name) {
                out.push((sec, JumpItem::Command(c), name));
            }
        }
        for n in &app.computer_names {
            let line = format!("computer {n}");
            if in_sec(&Section::GoTo, &line) {
                out.push((Section::GoTo, JumpItem::Computer(n.clone()), line));
            }
        }
        for n in app
            .computer_names
            .iter()
            .filter(|n| *n != crate::computers::this_computer())
        {
            let line = format!("remove computer {n}");
            if in_sec(&Section::Millhouse, &line) {
                out.push((
                    Section::Millhouse,
                    JumpItem::RemoveComputer(n.clone()),
                    line,
                ));
            }
        }
        for p in super::view::project_names(app) {
            if in_sec(&Section::GoTo, &p) {
                out.push((
                    Section::GoTo,
                    JumpItem::Project(p.clone()),
                    format!("project {p}"),
                ));
            }
        }
        if !words.is_empty() {
            for t in &app.tickets {
                let line = format!(
                    "{} {} {}",
                    t.id,
                    t.title.as_deref().unwrap_or(""),
                    t.project.as_deref().unwrap_or("")
                );
                if ok(&line) {
                    let title = t.title.as_deref().unwrap_or("(no title)");
                    out.push((
                        Section::GoTo,
                        JumpItem::Ticket(t.id.clone()),
                        format!("{}  {title}", t.id),
                    ));
                }
            }
        }
        // stable: inside a section the order above stays
        out.sort_by_key(|(s, _, _)| s.rank());
        out
    }

    /// The list as rows: a header where a section starts, then its items.
    pub fn rows(&self, app: &App) -> Vec<JumpRow> {
        Self::rows_of(&self.results(app))
    }

    pub fn rows_of(results: &[(Section, JumpItem, String)]) -> Vec<JumpRow> {
        let mut rows = vec![];
        let mut last: Option<&Section> = None;
        for (i, (sec, _, _)) in results.iter().enumerate() {
            if last != Some(sec) {
                rows.push(JumpRow::Header(sec.name()));
                last = Some(sec);
            }
            rows.push(JumpRow::Item(i));
        }
        rows
    }

    /// Keep `sel` on a result and the window on it: when it is above the window it
    /// becomes the first row (with its header when it starts a section), when below, the last.
    fn fit(&mut self, app: &App) {
        let rows = self.rows(app);
        let n = rows
            .iter()
            .filter(|r| matches!(r, JumpRow::Item(_)))
            .count();
        self.sel = self.sel.min(n.saturating_sub(1));
        let Some(r) = rows.iter().position(|x| *x == JumpRow::Item(self.sel)) else {
            self.top = 0;
            return;
        };
        let head = r > 0 && matches!(rows[r - 1], JumpRow::Header(_));
        // On the window's first row, a section's first item still shows its header.
        if r < self.top || (head && r == self.top) {
            self.top = if head { r - 1 } else { r };
        } else if r >= self.top + SHOWN {
            self.top = r + 1 - SHOWN;
        }
        self.top = self.top.min(rows.len().saturating_sub(SHOWN));
    }

    /// The mouse wheel: three items at a time.
    pub fn wheel(&mut self, app: &App, down: bool) {
        let n = self.results(app).len();
        self.sel = if down {
            (self.sel + 3).min(n.saturating_sub(1))
        } else {
            self.sel.saturating_sub(3)
        };
        self.fit(app);
    }

    pub fn key(&mut self, k: KeyEvent, app: &App) -> JumpOut {
        if k.kind == KeyEventKind::Release {
            return JumpOut::None;
        }
        let n = self.results(app).len();
        self.sel = self.sel.min(n.saturating_sub(1));
        match k.code {
            KeyCode::Esc => return JumpOut::Cancel,
            KeyCode::Enter => {
                if quit_word(&self.query) {
                    return JumpOut::Run(JumpItem::Quit);
                }
                return match self.results(app).into_iter().nth(self.sel) {
                    Some((_, item, _)) => JumpOut::Run(item),
                    None => JumpOut::None,
                };
            }
            KeyCode::Down | KeyCode::Tab => self.sel = (self.sel + 1).min(n.saturating_sub(1)),
            KeyCode::Up | KeyCode::BackTab => self.sel = self.sel.saturating_sub(1),
            KeyCode::PageDown => self.sel = (self.sel + SHOWN).min(n.saturating_sub(1)),
            KeyCode::PageUp => self.sel = self.sel.saturating_sub(SHOWN),
            KeyCode::Home => self.sel = 0,
            KeyCode::End => self.sel = n.saturating_sub(1),
            _ => {
                if type_text(&mut self.query, k) {
                    self.sel = 0;
                    self.top = 0;
                }
            }
        }
        self.fit(app);
        JumpOut::None
    }
}

#[cfg(test)]
pub(crate) mod tests;
