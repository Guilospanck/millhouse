//! Perform an action against the app, the layout and the server.
//!
//! The server is reached through [`ApiLike`] so tests use a fake; tmux through [`Tmux`].
//! Only `ApiErr::message` is ever shown: the client has already kept the token out of it.

use super::claude_token_box::ClaudeTokenBox;
use super::client::{Api, ApiErr, DoneKind, Msg};
use super::clipboard::Clipboard;
use super::computer_box::{ComputerForm, RemoveCompState, RemoveComputerBox};
use super::contexts_box::{ContextsBox, Phase as ContextsPhase};
use super::editor::Editor;
use super::forms::{ContextsKnown, JumpBox, ProjectForm, TicketForm};
use super::image_box::{ImageBox, Phase as ImagePhase};
use super::input::{Action, Dir, KeyCtx, Mouse, key_action};
use super::layout::{Layout, Part};
use super::line_input::LineInput;
use super::mcp_panel::{self, McpPanel, McpWhat, PanelOut};
use super::pane::keys::{encode_key, encode_mouse, encode_paste};
use super::pane::{Pane, PaneState, claims_size, clamp_size, next_conn};
use super::remove_box::{RemoveBox, RemoveState};
use super::state::{App, BoardChoice};
use super::tmux;
use super::toasts::{Kind, Target, Toast};
use super::token_box::{Secret, TokenBox, TokenState};
use super::toolchains_box::{Phase as ToolchainsPhase, ToolchainsBox};
use super::view::{Hit, HitMap, project_names};
use crate::computers::Computer;
use crate::playbooks::PlaybookView;
use crate::runner_state::Turn;
use crate::store::{NewTicket, TicketPatch};
use crate::ticket::{Context, Status, Ticket};
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseEvent, MouseEventKind};
use serde_json::Value;
use std::path::PathBuf;
use std::time::Instant;

pub(crate) mod moves;
mod overlays;
mod select;

pub use select::{
    after_reload, choose, choose_ticket, follow_working, initial_selection, select_ticket,
};

/// Whether the action works on the board's computer (and so says that it is off instead of
/// acting when it is). Moving the selection, the layout and the computers' own forms do
/// not; `StartServer` does not either, so `S` works where the server is not running.
pub fn acts_on_board(a: &Action) -> bool {
    matches!(
        a,
        Action::Open
            | Action::StepEnter
            | Action::OpenReader(_)
            | Action::NewTicket
            | Action::NewProject
            | Action::RefreshAgents
            | Action::RemoveProject
            | Action::MoveCard(_)
            | Action::Edit
            | Action::EditPlaybook
            | Action::Queue
            | Action::Unqueue
            | Action::EnterSession
            | Action::HandBack
            | Action::ToggleAskBefore
            | Action::OpenPr
            | Action::OpenRepo
            | Action::Shell
            | Action::TokenDialog
            | Action::ProjectToken
            | Action::ClaudeToken
            | Action::Toolchains
            | Action::Contexts
            | Action::Search
            | Action::Drag(..)
    )
}

#[allow(async_fn_in_trait)]
pub trait ApiLike {
    async fn answer(&self, id: &str, text: &str) -> Result<Ticket, ApiErr>;
    async fn set_status(&self, id: &str, status: Status) -> Result<Ticket, ApiErr>;
    async fn queue(&self, id: &str) -> Result<Ticket, ApiErr>;
    async fn unqueue(&self, id: &str) -> Result<Ticket, ApiErr>;
    async fn patch(&self, id: &str, p: &TicketPatch) -> Result<Ticket, ApiErr>;
    async fn create(&self, n: &NewTicket) -> Result<Ticket, ApiErr>;
    async fn create_project(&self, p: &Value) -> Result<Value, ApiErr>;
    async fn add_project(&self, p: &Value) -> Result<Value, ApiErr>;
    /// The contexts this computer's config has (`GET /api/contexts`).
    async fn contexts(&self) -> Result<Value, ApiErr>;
    /// Write `[contexts.<name>]` into the computer's config.
    async fn add_context(&self, name: &str, template: &str) -> Result<Value, ApiErr>;
    /// One context: settings, projects using it, the text of its table.
    async fn context(&self, name: &str) -> Result<Value, ApiErr>;
    /// Replace the context's table with `text`.
    async fn save_context(&self, name: &str, text: &str) -> Result<Value, ApiErr>;
    /// Set one setting of the context's table.
    async fn save_context_field(
        &self,
        name: &str,
        field: &str,
        value: &Value,
    ) -> Result<Value, ApiErr>;
    /// Remove the context's table.
    async fn remove_context(&self, name: &str) -> Result<Value, ApiErr>;
    async fn refresh_agent_setup(&self, project: &str) -> Result<Vec<Value>, ApiErr>;
    async fn add_comment(&self, id: &str, text: &str) -> Result<(), ApiErr>;
    /// Store the project's GitHub token; the answer lists the tickets queued.
    async fn store_github_token(&self, project: &str, token: &str) -> Result<Value, ApiErr>;
    /// Store a pasted Claude token (after the server's pre-check, unless `unchecked`),
    /// then check it; the answer is `{state, reason}`.
    async fn store_claude_token(
        &self,
        provider: &str,
        token: &str,
        unchecked: bool,
    ) -> Result<Value, ApiErr>;
    /// Check the Claude token now; the answer is `{state, reason}`.
    async fn check_claude_token(&self, provider: &str) -> Result<Value, ApiErr>;
    async fn removal_preview(&self, project: &str) -> Result<Value, ApiErr>;
    async fn remove_project(&self, project: &str, code: &str) -> Result<Value, ApiErr>;
    /// The project's toolchains with their states and the catalog.
    async fn toolchains(&self, project: &str) -> Result<Value, ApiErr>;
    /// Set the project's toolchains; the answer says what changes and when.
    async fn set_toolchains(&self, project: &str, ids: &[String]) -> Result<Value, ApiErr>;
    /// What building the project's new sandbox image does, with a confirm code.
    async fn image_preview(&self, project: &str) -> Result<Value, ApiErr>;
    /// The owner's answer in the image box, confirmed with the preview's code.
    async fn image_confirm(&self, project: &str, code: &str, answer: &str)
    -> Result<Value, ApiErr>;
    /// `typed` or `cleared`.
    async fn hand_back(&self, id: &str) -> Result<String, ApiErr>;
    async fn ask_before(&self, id: &str, on: bool) -> Result<(), ApiErr>;
    /// Whether the ticket's agent is in the middle of a turn.
    async fn turn(&self, id: &str) -> Result<Turn, ApiErr>;
    /// Upload an image pasted into the session; its path in the sandbox.
    async fn pane_image(&self, id: &str, image: &[u8]) -> Result<String, ApiErr>;
    async fn playbook(&self, project: &str) -> Result<PlaybookView, ApiErr>;
    async fn save_playbook(&self, project: &str, text: &str) -> Result<PlaybookView, ApiErr>;
}

impl ApiLike for Api {
    async fn answer(&self, id: &str, text: &str) -> Result<Ticket, ApiErr> {
        Api::answer(self, id, text).await
    }
    async fn set_status(&self, id: &str, status: Status) -> Result<Ticket, ApiErr> {
        Api::set_status(self, id, status).await
    }
    async fn queue(&self, id: &str) -> Result<Ticket, ApiErr> {
        Api::queue(self, id).await
    }
    async fn unqueue(&self, id: &str) -> Result<Ticket, ApiErr> {
        Api::unqueue(self, id).await
    }
    async fn patch(&self, id: &str, p: &TicketPatch) -> Result<Ticket, ApiErr> {
        Api::patch(self, id, p).await
    }
    async fn create(&self, n: &NewTicket) -> Result<Ticket, ApiErr> {
        Api::create(self, n).await
    }
    async fn create_project(&self, p: &Value) -> Result<Value, ApiErr> {
        Api::create_project(self, p).await
    }
    async fn add_project(&self, p: &Value) -> Result<Value, ApiErr> {
        Api::add_project(self, p).await
    }
    async fn contexts(&self) -> Result<Value, ApiErr> {
        Api::contexts(self).await
    }
    async fn add_context(&self, name: &str, template: &str) -> Result<Value, ApiErr> {
        Api::add_context(self, name, template).await
    }
    async fn context(&self, name: &str) -> Result<Value, ApiErr> {
        Api::context(self, name).await
    }
    async fn save_context(&self, name: &str, text: &str) -> Result<Value, ApiErr> {
        Api::save_context(self, name, text).await
    }
    async fn save_context_field(
        &self,
        name: &str,
        field: &str,
        value: &Value,
    ) -> Result<Value, ApiErr> {
        Api::save_context_field(self, name, field, value).await
    }
    async fn remove_context(&self, name: &str) -> Result<Value, ApiErr> {
        Api::remove_context(self, name).await
    }
    async fn refresh_agent_setup(&self, project: &str) -> Result<Vec<Value>, ApiErr> {
        Api::refresh_agent_setup(self, project).await
    }
    async fn add_comment(&self, id: &str, text: &str) -> Result<(), ApiErr> {
        Api::add_comment(self, id, text).await
    }
    async fn store_github_token(&self, project: &str, token: &str) -> Result<Value, ApiErr> {
        Api::store_github_token(self, project, token).await
    }
    async fn store_claude_token(
        &self,
        provider: &str,
        token: &str,
        unchecked: bool,
    ) -> Result<Value, ApiErr> {
        Api::store_claude_token(self, provider, token, unchecked).await
    }
    async fn check_claude_token(&self, provider: &str) -> Result<Value, ApiErr> {
        Api::check_claude_token(self, provider).await
    }
    async fn removal_preview(&self, project: &str) -> Result<Value, ApiErr> {
        Api::removal_preview(self, project).await
    }
    async fn remove_project(&self, project: &str, code: &str) -> Result<Value, ApiErr> {
        Api::remove_project(self, project, code).await
    }
    async fn toolchains(&self, project: &str) -> Result<Value, ApiErr> {
        Api::toolchains(self, project).await
    }
    async fn set_toolchains(&self, project: &str, ids: &[String]) -> Result<Value, ApiErr> {
        Api::set_toolchains(self, project, ids).await
    }
    async fn image_preview(&self, project: &str) -> Result<Value, ApiErr> {
        Api::image_preview(self, project).await
    }
    async fn image_confirm(
        &self,
        project: &str,
        code: &str,
        answer: &str,
    ) -> Result<Value, ApiErr> {
        Api::image_confirm(self, project, code, answer).await
    }
    async fn hand_back(&self, id: &str) -> Result<String, ApiErr> {
        Api::hand_back(self, id).await
    }
    async fn turn(&self, id: &str) -> Result<Turn, ApiErr> {
        Api::turn(self, id).await
    }
    async fn ask_before(&self, id: &str, on: bool) -> Result<(), ApiErr> {
        Api::ask_before(self, id, on).await
    }
    async fn pane_image(&self, id: &str, image: &[u8]) -> Result<String, ApiErr> {
        Api::pane_image(self, id, image).await
    }
    async fn playbook(&self, project: &str) -> Result<PlaybookView, ApiErr> {
        Api::playbook(self, project).await
    }
    async fn save_playbook(&self, project: &str, text: &str) -> Result<PlaybookView, ApiErr> {
        Api::save_playbook(self, project, text).await
    }
}

/// What the app asks of tmux.
pub trait Tmux {
    fn shell(&self, ticket: &str, project: &str, context: Context) -> Result<(), String>;
}

pub struct RealTmux;

impl Tmux for RealTmux {
    fn shell(&self, ticket: &str, project: &str, context: Context) -> Result<(), String> {
        tmux::shell(ticket, project, context)
    }
}

/// The answer box over the board.
pub struct AnswerBox {
    pub ticket: String,
    pub question: String,
    pub choices: Vec<String>,
    pub editor: Editor,
    pub error: Option<String>,
    /// The answer is on its way: the box says so and takes no second `enter`.
    pub sending: bool,
}

pub enum Overlay {
    Answer(AnswerBox),
    Ticket(Box<TicketForm>),
    Project(ProjectForm),
    Jump(JumpBox),
    Search(LineInput),
    Keys,
    /// The GitHub token dialog.
    Token(TokenBox),
    /// The Claude token box (`A`).
    ClaudeToken(ClaudeTokenBox),
    /// The remove-project popup.
    Remove(RemoveBox),
    /// The project's toolchains box.
    Toolchains(ToolchainsBox),
    /// The contexts view.
    Contexts(ContextsBox),
    /// A context's save the server refused: like [`Overlay::PlaybookError`], for the table
    /// of `name` in `computer`'s config.
    ContextError {
        computer: String,
        name: String,
        text: String,
        error: String,
        confirm_discard: bool,
    },
    /// The box of a project's new sandbox image.
    Image(ImageBox),
    /// The MCP panel.
    Mcp(McpPanel),
    /// The add computer form.
    Computer(Box<ComputerForm>),
    /// "Remove this computer from the list?"
    RemoveComputer(RemoveComputerBox),
    /// The transcript reader of a step (full screen).
    Reader(Box<super::reader::Reader>),
    /// A playbook save the server refused (or could not take): the edited text is kept here
    /// for a reopen.
    /// A refused save of `computer`'s playbook of `project`, with the edited text.
    PlaybookError {
        computer: String,
        project: String,
        text: String,
        error: String,
        confirm_discard: bool,
    },
}

/// What is open over the screen, and the few facts the UI loop sets.
#[derive(Default)]
pub struct Ui {
    pub overlay: Option<Overlay>,
    pub quit: bool,
    /// Slow actions the UI loop has yet to start in the background.
    pub jobs: Vec<Job>,
    /// `computers.toml` changed: the UI loop reads it again.
    pub reload_computers: bool,
    /// The project form while its request runs, to reopen with the error if it fails.
    pub pending_project: Option<ProjectForm>,
    /// Where the layout is saved; None keeps it in memory only.
    pub home: Option<PathBuf>,
    pub mouse: Mouse,
    /// The computers of `computers.toml` (this Mac first), set by the UI loop; the MCP panel
    /// has one block for each. Empty means just this Mac.
    pub computers: Vec<Computer>,
    /// Computers with an MCP command running, kept here so closing and reopening the
    /// panel does not start a second one.
    pub mcp_running: std::collections::BTreeSet<String>,
    /// Tickets whose token dialog opened on its own already: it opens once for each.
    pub token_seen: std::collections::BTreeSet<String>,
    /// Tickets waiting for a new image whose image box opened on its own already.
    pub image_seen: std::collections::BTreeSet<String>,
    /// The Claude token box opened on its own for the warning that is on: once per
    /// warning.
    pub claude_token_seen: bool,
    /// The last token given to a sent ticket form ([`TicketForm::sent`]).
    pub form_sends: u64,
    /// A refused playbook save that came back while another box was open: it opens when
    /// that box closes, so neither the typing in the box nor the edited playbook is lost.
    pub pending_playbook: Option<Overlay>,
    /// Requests to the board's server ([`Job::Call`]) that have not come back.
    pub calls: usize,
}

impl Ui {
    /// Open the refused playbook save that waited ([`Ui::pending_playbook`]) once no box
    /// is open.
    pub fn open_pending(&mut self) {
        if self.overlay.is_none() {
            self.overlay = self.pending_playbook.take();
        }
    }
}

/// A slow action that runs in the background so the screen and the keys stay alive. The UI
/// loop starts each one and sends back a [`Msg::Done`].
// A job is made once per key and moved, not kept: the size gap (a ticket in a call) is fine.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq)]
pub enum Job {
    /// Create (or add an existing) project; it can take a minute.
    Project {
        existing: bool,
        body: Value,
        name: String,
        /// A context this computer's config lacks: its name and clone URL, written first.
        context: Option<(String, String)>,
        /// The computer the project is made on, reached through this Mac's server.
        computer: String,
    },
    /// `R`: refresh the Claude setup in a project's sandboxes; it can take minutes. A
    /// failed sandbox is also left as a comment on `ticket`.
    RefreshAgents {
        project: String,
        ticket: Option<String>,
    },
    Shell {
        ticket: String,
        project: String,
        context: Context,
    },
    /// `serve --detach` on the named computer (the board's).
    StartServer { computer: String },
    /// The web page of this computer's board, in the browser (`millhouse web`).
    OpenWeb,
    /// A command of the MCP panel on the named computer.
    Mcp { computer: String, what: McpWhat },
    /// `ctrl-v` in the session: an image on the clipboard goes up to the ticket's share and
    /// its path is typed; with none, the key goes to Claude as it is.
    PanePaste { ticket: String },
    /// Send the project's GitHub token to the server (which checks and stores it). The
    /// token shows nothing in `Debug` and is zeroed when the job is dropped.
    StoreToken { project: String, token: Secret },
    /// Send a pasted Claude token to this Mac's server (which stores it with osh and
    /// checks it). Zeroed when the job is dropped; `Debug` shows nothing of it.
    /// `unchecked`: without the server's pre-check (`y` after one that could not tell).
    StoreClaudeToken {
        provider: String,
        token: Secret,
        unchecked: bool,
    },
    /// `r` in the Claude token box: check the token again.
    CheckClaudeToken { provider: String },
    /// `c` in a box: this text (a link or a command, never a secret) onto the clipboard.
    /// The UI loop runs it inline: OSC 52 goes through the terminal writer between frames.
    Copy { text: String },
    /// Remove a project on the server (after the typed confirmation).
    RemoveProject { project: String, code: String },
    /// Check a computer over ssh, then add it to `computers.toml` when the check passed
    /// (or `anyway`). The UI loop runs it with the home folder.
    AddComputer {
        new: crate::computers::file::NewComputer,
        anyway: bool,
    },
    /// Take a computer off `computers.toml`.
    RemoveComputer { name: String },
    /// `o` in the token dialog: open GitHub's token page in the browser.
    OpenLink { url: String },
    /// `O`: open the page of a project's repository, made by [`repo_page`].
    ///
    /// [`repo_page`]: crate::repo_page::repo_page
    OpenRepo { url: String },
    /// `e` on a project: its playbook in the owner's editor, with the text a
    /// [`Call::PlaybookText`] fetched or the text of a refused save. The UI loop runs it
    /// inline (it owns the terminal while the editor runs). The save goes to `computer`,
    /// the playbook's own computer, whatever board is shown by then.
    EditPlaybook {
        computer: String,
        project: String,
        text: String,
    },
    /// `e` in the contexts view: the context's table in the owner's editor, run like
    /// [`Job::EditPlaybook`]; the save goes to `computer`.
    EditContext {
        computer: String,
        name: String,
        text: String,
    },
    /// A request to the board's server that a key asked for. The UI loop runs it in a task
    /// and sends back a [`Msg::Called`]; `gen` is the board's generation when it was asked.
    Call { r#gen: u64, call: Call },
}

/// A request to the board's server that a key asked for (see [`run_call`] and [`called`]).
// Made once per key and moved, not kept: the size gap (a whole ticket in `Move`) is fine.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq)]
pub enum Call {
    /// Whether the agent of ticket `id` is in the middle of a turn.
    Turn {
        id: String,
    },
    Answer {
        id: String,
        text: String,
    },
    /// `form` is the sending form's token ([`TicketForm::sent`]).
    Patch {
        id: String,
        patch: TicketPatch,
        form: u64,
    },
    Create {
        new: NewTicket,
        form: u64,
    },
    /// A card move: queue, unqueue, or a status (see [`run_call`]).
    Move {
        ticket: Ticket,
        to: Status,
    },
    HandBack {
        id: String,
    },
    AskBefore {
        id: String,
        on: bool,
    },
    RemovalPreview {
        project: String,
    },
    /// The project's toolchains, for the box.
    Toolchains {
        project: String,
    },
    /// Save the box's list.
    SetToolchains {
        project: String,
        ids: Vec<String>,
    },
    /// The image box's preview.
    ImagePreview {
        project: String,
    },
    /// The owner's answer in the image box.
    ImageConfirm {
        project: String,
        code: String,
        answer: String,
    },
    /// `computer`'s contexts, for the new project form (asked of that computer's own server).
    Contexts {
        computer: String,
    },
    /// The contexts view: the same answer, for the box.
    ContextsBox,
    /// A context's table text, for the editor.
    ContextText {
        name: String,
    },
    /// Sent to `computer` (the context's own), not to the board's: see [`api_for`].
    SaveContext {
        computer: String,
        name: String,
        text: String,
    },
    /// `enter` on a setting typed in place in the details.
    SaveContextField {
        name: String,
        field: String,
        value: Value,
    },
    /// `enter` in the view's add field.
    AddContext {
        name: String,
        template: String,
    },
    /// `y` on the view's removal question.
    RemoveContext {
        name: String,
    },
    /// The playbook's text, for the editor.
    PlaybookText {
        project: String,
    },
    /// Sent to `computer` (the playbook's own), not to the board's: see [`api_for`].
    SavePlaybook {
        computer: String,
        project: String,
        text: String,
    },
}

/// What a [`Call`] answered.
// Made once per answer and moved, not kept: the size gap (a whole ticket) is fine.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq)]
pub enum CallOk {
    Turn(Turn),
    Ticket(Ticket),
    Value(Value),
    Text(String),
    Unit,
}

/// Run a [`Call`] against the server (in a task: never in the UI loop).
pub async fn run_call<A: ApiLike>(api: &A, call: &Call) -> Result<CallOk, ApiErr> {
    let as_value = |v: PlaybookView| {
        serde_json::to_value(v)
            .map(CallOk::Value)
            .map_err(|_| ApiErr {
                status: None,
                message: "the playbook could not be read".into(),
            })
    };
    match call {
        Call::Answer { id, text } => api.answer(id, text).await.map(CallOk::Ticket),
        Call::Patch { id, patch, .. } => api.patch(id, patch).await.map(CallOk::Ticket),
        Call::Create { new, .. } => api.create(new).await.map(CallOk::Ticket),
        Call::Move { ticket, to } => run_move(api, ticket, *to).await.map(CallOk::Ticket),
        Call::HandBack { id } => api.hand_back(id).await.map(CallOk::Text),
        Call::Turn { id } => api.turn(id).await.map(CallOk::Turn),
        Call::AskBefore { id, on } => api.ask_before(id, *on).await.map(|()| CallOk::Unit),
        Call::RemovalPreview { project } => api.removal_preview(project).await.map(CallOk::Value),
        Call::Toolchains { project } => api.toolchains(project).await.map(CallOk::Value),
        Call::SetToolchains { project, ids } => {
            api.set_toolchains(project, ids).await.map(CallOk::Value)
        }
        Call::ImagePreview { project } => api.image_preview(project).await.map(CallOk::Value),
        Call::ImageConfirm {
            project,
            code,
            answer,
        } => api
            .image_confirm(project, code, answer)
            .await
            .map(CallOk::Value),
        Call::Contexts { .. } | Call::ContextsBox => api.contexts().await.map(CallOk::Value),
        Call::ContextText { name } => api.context(name).await.map(CallOk::Value),
        Call::SaveContext { name, text, .. } => {
            api.save_context(name, text).await.map(CallOk::Value)
        }
        Call::SaveContextField { name, field, value } => api
            .save_context_field(name, field, value)
            .await
            .map(CallOk::Value),
        Call::AddContext { name, template } => {
            api.add_context(name, template).await.map(CallOk::Value)
        }
        Call::RemoveContext { name } => api.remove_context(name).await.map(CallOk::Value),
        Call::PlaybookText { project } => api.playbook(project).await.and_then(as_value),
        Call::SavePlaybook { project, text, .. } => {
            api.save_playbook(project, text).await.and_then(as_value)
        }
    }
}

/// A move of `t` to `to`: a queue, an unqueue (then a status for done), or a status.
async fn run_move<A: ApiLike>(api: &A, t: &Ticket, to: Status) -> Result<Ticket, ApiErr> {
    match (t.status, to) {
        (_, Status::Queued) => api.queue(&t.id).await,
        (Status::Queued, Status::Done) => {
            api.unqueue(&t.id).await?;
            api.set_status(&t.id, Status::Done).await
        }
        (Status::Queued, _) => api.unqueue(&t.id).await,
        _ => api.set_status(&t.id, to).await,
    }
}

/// The computers a project can be made on now: this Mac and those the overview has linked or
/// ready to link (not off, not connecting, no server running), in the overview's order.
pub fn reachable_computers(app: &App) -> Vec<String> {
    use crate::computers::overview::LinkState::{Connected, Idle, Local};
    app.overview
        .iter()
        .filter(|s| matches!(s.state, Local | Connected | Idle))
        .map(|s| s.name.clone())
        .collect()
}

/// Ask for a call to the board's server; the UI loop runs it in a task.
pub(crate) fn ask(app: &App, ui: &mut Ui, call: Call) {
    ui.jobs.push(Job::Call {
        r#gen: app.board_gen,
        call,
    });
}

/// A [`Call`] came back: do what the key would have done after the answer. A result for an
/// older board (`gen`) stores nothing; only its error is flashed.
pub fn called(
    app: &mut App,
    ui: &mut Ui,
    call: Call,
    result: Result<CallOk, ApiErr>,
    r#gen: u64,
    now: Instant,
) {
    // a playbook's save went to its own computer: its outcome holds for any board
    if let Call::SavePlaybook {
        computer,
        project,
        text,
    } = call
    {
        return playbook_saved(
            app,
            ui,
            (computer, project, text),
            result,
            r#gen == app.board_gen,
            now,
        );
    }
    if let Call::SaveContext {
        computer,
        name,
        text,
    } = call
    {
        return context_saved(
            app,
            ui,
            (computer, name, text),
            result,
            r#gen == app.board_gen,
            now,
        );
    }
    if r#gen != app.board_gen {
        if let Err(e) = result
            && !matches!(call, Call::Turn { .. })
        {
            app.set_flash(clean(&e.message), now);
        }
        return;
    }
    match (call, result) {
        (Call::Turn { id }, r) => {
            let r = match r {
                Ok(CallOk::Turn(t)) => Ok(t),
                Ok(_) => return,
                // a server from before this was asked of it
                Err(e) if matches!(e.status, Some(404 | 405)) => {
                    Err((true, "its server is older than this app; restart it".into()))
                }
                // true: asking again does not help
                Err(e) => Err((false, e.message)),
            };
            app.turns.insert(id, r);
        }
        (Call::Answer { id, .. }, r) => {
            let mine = |ui: &Ui| matches!(&ui.overlay, Some(Overlay::Answer(b)) if b.sending && b.ticket == id);
            match r {
                Ok(CallOk::Ticket(t)) => {
                    if mine(ui) {
                        ui.overlay = None;
                    }
                    store(app, t);
                }
                Ok(_) => {}
                Err(e) => match &mut ui.overlay {
                    Some(Overlay::Answer(b)) if b.sending && b.ticket == id => {
                        b.sending = false;
                        b.error = Some(e.message);
                    }
                    _ => app.set_flash(e.message, now),
                },
            }
        }
        (Call::Patch { form, .. } | Call::Create { form, .. }, r) => {
            // only the form that sent this call: one closed with `esc` is gone
            let mine = |f: &TicketForm| f.sending && f.sent == form;
            let sending = matches!(&ui.overlay, Some(Overlay::Ticket(f)) if mine(f));
            match r {
                Ok(CallOk::Ticket(t)) => {
                    if sending {
                        ui.overlay = None;
                    }
                    let id = t.id.clone();
                    store(app, t);
                    select::select_ticket(app, &id);
                }
                Ok(_) => {}
                Err(e) => match &mut ui.overlay {
                    Some(Overlay::Ticket(f)) if mine(f) => {
                        f.sending = false;
                        f.error = Some(e.message);
                    }
                    _ => app.set_flash(e.message, now),
                },
            }
        }
        (Call::Move { ticket, to }, r) => match r {
            Ok(CallOk::Ticket(new)) => store(app, new),
            Ok(_) => {}
            // A refused queue opens the edit form with the server's reason.
            Err(e)
                if to == Status::Queued
                    && matches!(e.status, Some(400 | 409 | 422))
                    && ui.overlay.is_none() =>
            {
                let f = TicketForm::edit(&ticket, project_names(app), Some(e.message));
                ui.overlay = Some(Overlay::Ticket(Box::new(f)));
            }
            Err(e) => app.set_flash(e.message, now),
        },
        (Call::HandBack { .. }, r) => {
            match r {
                Ok(CallOk::Text(how)) if how == "typed" => {
                    app.set_flash("handed back: /next typed", now)
                }
                Ok(_) => app.set_flash(
                    "handed back: the next step starts when the agent stops",
                    now,
                ),
                Err(e) => app.set_flash(e.message, now),
            }
            app.needs_reload = true;
        }
        (Call::AskBefore { on, .. }, r) => {
            match r {
                Ok(_) => app.set_flash(
                    if on {
                        "ask before each step: on"
                    } else {
                        "ask before each step: off"
                    },
                    now,
                ),
                Err(e) => app.set_flash(e.message, now),
            }
            app.needs_reload = true;
        }
        (Call::Contexts { computer }, r) => {
            // The form may be gone, another overlay open or another computer chosen by
            // now: then nothing changes.
            if let (Ok(CallOk::Value(v)), Some(Overlay::Project(f))) = (&r, ui.overlay.as_mut())
                && f.computer == computer
                && let Some(k) = ContextsKnown::from_value(v)
            {
                f.set_known(k);
            }
        }
        (Call::RemovalPreview { .. }, r) => match r {
            Ok(CallOk::Value(v)) => match RemoveBox::from_preview(&v) {
                Some(b) if ui.overlay.is_none() => ui.overlay = Some(Overlay::Remove(b)),
                Some(_) => {}
                None => app.set_flash("the server's preview was incomplete", now),
            },
            Ok(_) => app.set_flash("the server's preview was incomplete", now),
            Err(e) => app.set_flash(clean(&e.message), now),
        },
        (Call::Toolchains { .. }, r) => match r {
            Ok(CallOk::Value(v)) => match ToolchainsBox::from_info(&v) {
                Some(b) if ui.overlay.is_none() => ui.overlay = Some(Overlay::Toolchains(b)),
                Some(_) => {}
                None => app.set_flash("the server's toolchains answer was incomplete", now),
            },
            Ok(_) => app.set_flash("the server's toolchains answer was incomplete", now),
            Err(e) => app.set_flash(clean(&e.message), now),
        },
        (Call::SetToolchains { project, .. }, r) => {
            let lines = r.as_ref().ok().and_then(|ok| match ok {
                CallOk::Value(v) => Some(super::toolchains_box::saved_lines(v)),
                _ => None,
            });
            let mine = matches!(
                &ui.overlay,
                Some(Overlay::Toolchains(b)) if b.project == project && b.phase == ToolchainsPhase::Saving
            );
            match (r, lines) {
                (Ok(_), Some(lines)) => {
                    if let (true, Some(Overlay::Toolchains(b))) = (mine, ui.overlay.as_mut()) {
                        b.phase = ToolchainsPhase::Saved(lines);
                    } else {
                        app.set_flash(
                            format!("toolchains of {project} saved: {}", lines.join("; ")),
                            now,
                        );
                    }
                    app.needs_reload = true;
                }
                (Ok(_), None) => {
                    app.set_flash("the server's toolchains answer was incomplete", now)
                }
                (Err(e), _) => match (mine, ui.overlay.as_mut()) {
                    (true, Some(Overlay::Toolchains(b))) => {
                        b.phase = ToolchainsPhase::Editing;
                        b.error = Some(clean(&e.message));
                    }
                    _ => app.set_flash(clean(&e.message), now),
                },
            }
        }
        (Call::ImagePreview { project }, r) => match r {
            Ok(CallOk::Value(v)) => match ImageBox::from_preview(&v) {
                // From `b`, the toolchains box of the project gives way to it.
                Some(b)
                    if ui.overlay.is_none()
                        || matches!(&ui.overlay, Some(Overlay::Toolchains(t)) if t.project == project) =>
                {
                    ui.overlay = Some(Overlay::Image(b))
                }
                Some(_) => {}
                None => app.set_flash("the server's image preview was incomplete", now),
            },
            Ok(_) => app.set_flash("the server's image preview was incomplete", now),
            Err(e) => app.set_flash(clean(&e.message), now),
        },
        (Call::ImageConfirm { project, .. }, r) => {
            let mine = matches!(
                &ui.overlay,
                Some(Overlay::Image(b)) if b.project == project && matches!(b.phase, ImagePhase::Sending(_))
            );
            match (r, ui.overlay.as_mut()) {
                (Ok(CallOk::Value(v)), Some(Overlay::Image(b))) if mine => {
                    b.phase = ImagePhase::Sent(super::image_box::sent_lines(&v));
                }
                (Ok(CallOk::Value(v)), _) => app.set_flash(
                    format!(
                        "image of {project}: {}",
                        super::image_box::sent_lines(&v).join("; ")
                    ),
                    now,
                ),
                (Ok(_), _) => app.set_flash("the server's image answer was incomplete", now),
                (Err(e), Some(Overlay::Image(b))) if mine => {
                    b.phase = ImagePhase::Choosing;
                    b.error = Some(clean(&e.message));
                }
                (Err(e), _) => app.set_flash(clean(&e.message), now),
            }
            app.needs_reload = true;
        }
        (Call::PlaybookText { project }, r) => match r {
            Ok(CallOk::Value(v)) => match v.get("text").and_then(Value::as_str) {
                Some(text) => ui.jobs.push(Job::EditPlaybook {
                    computer: app.computer.clone(),
                    project,
                    text: text.to_string(),
                }),
                None => app.set_flash("the playbook could not be read", now),
            },
            Ok(_) => app.set_flash("the playbook could not be read", now),
            Err(e) => app.set_flash(clean(&e.message), now),
        },
        (Call::ContextsBox, r) => match r {
            Ok(CallOk::Value(v)) => match ContextsBox::from_value(&v) {
                Some(b) => match ui.overlay.as_mut() {
                    // a refresh after a save, an add or a removal
                    Some(Overlay::Contexts(old)) => old.refresh(b, None),
                    None => ui.overlay = Some(Overlay::Contexts(b)),
                    Some(_) => {}
                },
                None => app.set_flash("the server's contexts answer was incomplete", now),
            },
            Ok(_) => app.set_flash("the server's contexts answer was incomplete", now),
            Err(e) => app.set_flash(clean(&e.message), now),
        },
        (Call::ContextText { name }, r) => match r {
            Ok(CallOk::Value(v)) if v["editable"] == false => app.set_flash(
                format!(
                    "[contexts.{name}] is not its own table in config.toml: edit it there by hand"
                ),
                now,
            ),
            Ok(CallOk::Value(v)) => match v.get("text").and_then(Value::as_str) {
                Some(text) => ui.jobs.push(Job::EditContext {
                    computer: app.computer.clone(),
                    name,
                    text: text.to_string(),
                }),
                None => app.set_flash("the context could not be read", now),
            },
            Ok(_) => app.set_flash("the context could not be read", now),
            Err(e) => app.set_flash(clean(&e.message), now),
        },
        (Call::SaveContextField { name, .. }, r) => match r {
            Ok(_) => {
                if let Some(Overlay::Contexts(b)) = ui.overlay.as_mut() {
                    b.phase = ContextsPhase::Waiting("reading…".into());
                    b.last_input = None;
                }
                app.set_flash(
                    format!("context {name} saved: live at once, for the next run"),
                    now,
                );
                ask(app, ui, Call::ContextsBox);
            }
            // the typed text comes back under the field with the server's reason
            Err(e) => match ui.overlay.as_mut() {
                Some(Overlay::Contexts(b)) => {
                    let input = b.last_input.take().unwrap_or_default();
                    b.phase = ContextsPhase::Editing {
                        input,
                        error: Some(clean(&e.message)),
                    };
                }
                _ => app.set_flash(clean(&e.message), now),
            },
        },
        (Call::AddContext { name, .. }, r) => match r {
            Ok(_) => {
                if let Some(Overlay::Contexts(b)) = ui.overlay.as_mut() {
                    b.phase = ContextsPhase::Waiting("reading…".into());
                }
                app.set_flash(format!("context {name} added: live at once"), now);
                ask(app, ui, Call::ContextsBox);
            }
            Err(e) => match ui.overlay.as_mut() {
                Some(Overlay::Contexts(b)) => {
                    b.phase = ContextsPhase::Viewing;
                    b.message = Some(clean(&e.message));
                }
                _ => app.set_flash(clean(&e.message), now),
            },
        },
        (Call::RemoveContext { name }, r) => match r {
            Ok(_) => {
                app.set_flash(format!("context {name} removed"), now);
                ask(app, ui, Call::ContextsBox);
            }
            Err(e) => match ui.overlay.as_mut() {
                Some(Overlay::Contexts(b)) => {
                    b.phase = ContextsPhase::Viewing;
                    b.message = Some(clean(&e.message));
                }
                _ => app.set_flash(clean(&e.message), now),
            },
        },
        // answered above
        (Call::SavePlaybook { .. } | Call::SaveContext { .. }, _) => {}
    }
}

/// A playbook's save came back. `current` is false when the board changed meanwhile (another
/// board, or its computer went off). A refused save keeps the edited text in the
/// failed-save box, which waits for an open box to close instead of replacing it.
fn playbook_saved(
    app: &mut App,
    ui: &mut Ui,
    (computer, project, text): (String, String, String),
    result: Result<CallOk, ApiErr>,
    current: bool,
    now: Instant,
) {
    let e = match result {
        Ok(r) => {
            if let (true, CallOk::Value(v)) = (current, r)
                && let Ok(view) = serde_json::from_value::<PlaybookView>(v)
            {
                app.playbooks.insert(project, view);
            }
            return app.set_flash("playbook saved", now);
        }
        Err(e) => e,
    };
    let name = clean(&computer);
    if !current {
        app.set_flash(
            format!("playbook not saved: {name} changed while it was saving"),
            now,
        );
    } else if e.status != Some(422) {
        // 422 is the parser's reason, shown in the box; any other failure also keeps the text
        app.set_flash(clean(&e.message), now);
    }
    let refused = Overlay::PlaybookError {
        computer,
        project,
        text,
        error: e.message,
        confirm_discard: false,
    };
    if ui.overlay.is_none() {
        ui.overlay = Some(refused);
    } else {
        if current {
            app.set_flash("playbook not saved: it opens when this box closes", now);
        }
        ui.pending_playbook = Some(refused);
    }
}

/// A context's save came back (see [`playbook_saved`]): a refused one keeps the edited text
/// in the failed-save box. A saved one refreshes the view when it is open.
fn context_saved(
    app: &mut App,
    ui: &mut Ui,
    (computer, name, text): (String, String, String),
    result: Result<CallOk, ApiErr>,
    current: bool,
    now: Instant,
) {
    let e = match result {
        Ok(_) => {
            app.set_flash(
                format!("context {name} saved: live at once, for the next run"),
                now,
            );
            if current && matches!(ui.overlay, Some(Overlay::Contexts(_))) {
                ask(app, ui, Call::ContextsBox);
            }
            return;
        }
        Err(e) => e,
    };
    if !current {
        app.set_flash(
            format!(
                "context not saved: {} changed while it was saving",
                clean(&computer)
            ),
            now,
        );
    } else if e.status != Some(422) {
        app.set_flash(clean(&e.message), now);
    }
    let refused = Overlay::ContextError {
        computer,
        name,
        text,
        error: e.message,
        confirm_discard: false,
    };
    if ui.overlay.is_none() {
        ui.overlay = Some(refused);
    } else {
        if current {
            app.set_flash("context not saved: it opens when this box closes", now);
        }
        ui.pending_playbook = Some(refused);
    }
}

/// How a `ctrl-v` in the session goes on (see [`Job::PanePaste`]).
#[derive(Debug, Clone, PartialEq)]
pub enum PasteStep {
    /// An image was found and goes up.
    Uploading,
    /// No image: send `ctrl-v` to the pane as it was.
    Plain,
    /// The image is kept; type its path.
    Path(String),
    Failed(String),
}

/// Run a [`Job::PanePaste`]: read the clipboard off the UI loop, upload an image, and tell
/// `tx` each step; the last message is the result.
pub async fn run_pane_paste<A: ApiLike, C: Clipboard + Clone + Send + 'static>(
    api: &A,
    clip: &C,
    ticket: &str,
    tx: &tokio::sync::mpsc::Sender<Msg>,
) {
    let say = |step| Msg::PanePaste {
        ticket: ticket.to_string(),
        step,
    };
    let clip = clip.clone();
    let image = tokio::task::spawn_blocking(move || clip.image())
        .await
        .ok()
        .flatten();
    let Some(image) = image else {
        let _ = tx.send(say(PasteStep::Plain)).await;
        return;
    };
    let _ = tx.send(say(PasteStep::Uploading)).await;
    let last = match api.pane_image(ticket, &image).await {
        Ok(path) => PasteStep::Path(path),
        Err(e) => PasteStep::Failed(e.message),
    };
    let _ = tx.send(say(last)).await;
}

/// Apply a step of a paste: type into the ticket's pane if it is still live, else flash.
pub fn paste_step(app: &mut App, ticket: &str, step: PasteStep, now: Instant) {
    let bytes = |p: &Pane, step: &PasteStep| match step {
        PasteStep::Plain => vec![0x16],
        PasteStep::Path(path) => encode_paste(&format!("{path} "), p.modes()),
        _ => Vec::new(),
    };
    match step {
        PasteStep::Uploading => app.set_flash("uploading the image...", now),
        PasteStep::Failed(why) => app.set_flash(format!("image paste failed: {why}"), now),
        step => match app.panes.get(ticket) {
            Some(p) if p.state == PaneState::Live => p.send(bytes(p, &step)),
            _ => app.set_flash("the agent's session is no longer connected", now),
        },
    }
}

/// What `R` flashes for the rows the server answered, and the first failure to keep as a
/// comment (a message that starts `runner: agent setup:`).
fn refresh_summary(rows: &[Value]) -> (String, Option<String>) {
    let msg = |r: &Value| r["message"].as_str().map(clean).filter(|m| !m.is_empty());
    let flash = rows
        .first()
        .and_then(msg)
        .unwrap_or_else(|| format!("{} sandboxes refreshed", rows.len()));
    let failed = rows
        .iter()
        .filter_map(msg)
        .find(|m| m.starts_with("runner: agent setup:"));
    (flash, failed)
}

/// Run a [`Job::Project`] or [`Job::RefreshAgents`] against the server.
pub async fn run_api_job<A: ApiLike>(api: &A, job: &Job) -> Msg {
    if let Job::RefreshAgents { project, ticket } = job {
        let result = match api.refresh_agent_setup(project).await {
            Ok(rows) => {
                let (flash, failed) = refresh_summary(&rows);
                if let (Some(id), Some(text)) = (ticket, failed) {
                    // the flash already says it; the comment is a bonus
                    let _ = api.add_comment(id, &text).await;
                }
                Ok(flash)
            }
            Err(e) => Err(e.message),
        };
        return Msg::Done {
            kind: DoneKind::Refresh,
            result,
        };
    }
    if let Job::StoreToken { project, token } = job {
        let result = api
            .store_github_token(project, token.expose())
            .await
            .map(|r| token_summary(&r))
            .map_err(|e| clean(&e.message));
        return Msg::Done {
            kind: DoneKind::Token,
            result,
        };
    }
    if let Job::StoreClaudeToken {
        provider,
        token,
        unchecked,
    } = job
    {
        let result = match api
            .store_claude_token(provider, token.expose(), *unchecked)
            .await
        {
            Ok(v) => Ok(v.to_string()),
            // The pre-check could not tell: nothing stored, the box offers `y`.
            Err(e) if e.status == Some(crate::tui::claude_token_box::UNCHECKED_STATUS) => {
                Ok(crate::tui::claude_token_box::unchecked_answer(&clean(&e.message)).to_string())
            }
            Err(e) => Err(clean(&e.message)),
        };
        return Msg::Done {
            kind: DoneKind::ClaudeTokenStored,
            result,
        };
    }
    if let Job::CheckClaudeToken { provider } = job {
        let result = api
            .check_claude_token(provider)
            .await
            .map(|v| v.to_string())
            .map_err(|e| clean(&e.message));
        return Msg::Done {
            kind: DoneKind::ClaudeTokenChecked,
            result,
        };
    }
    if let Job::RemoveProject { project, code } = job {
        let result = api
            .remove_project(project, code)
            .await
            .map(|_| project.clone())
            .map_err(|e| clean(&e.message));
        return Msg::Done {
            kind: DoneKind::Remove,
            result,
        };
    }
    let Job::Project {
        existing,
        body,
        name,
        context,
        ..
    } = job
    else {
        return Msg::Done {
            kind: DoneKind::Tmux,
            result: Err("not a server job".into()),
        };
    };
    if let Some((c, t)) = context
        && let Err(e) = api.add_context(c, t).await
    {
        return Msg::Done {
            kind: DoneKind::Project,
            result: Err(e.message),
        };
    }
    let r = if *existing {
        api.add_project(body).await
    } else {
        api.create_project(body).await
    };
    Msg::Done {
        kind: DoneKind::Project,
        result: r.map(|_| name.clone()).map_err(|e| e.message),
    }
}

/// What storing a token flashes: how many tickets were queued, and any that were not.
fn token_summary(r: &Value) -> String {
    let n = r["queued"].as_array().map_or(0, Vec::len);
    let mut text = match n {
        0 => "token stored".to_string(),
        1 => "token stored · ticket queued".to_string(),
        n => format!("token stored · {n} tickets queued"),
    };
    let skipped = r["not_queued"].as_array().map_or(0, Vec::len);
    if skipped > 0 {
        text.push_str(&format!(" · {skipped} not queued"));
    }
    text
}

/// Whether this computer can open a page in a browser: a Mac, or Linux with a desktop.
pub(crate) fn opens_links() -> bool {
    let set = |v: &str| std::env::var_os(v).is_some_and(|v| !v.is_empty());
    cfg!(target_os = "macos")
        || cfg!(target_os = "linux") && (set("DISPLAY") || set("WAYLAND_DISPLAY"))
}

/// Run a [`Job::OpenLink`] (GitHub's own pages only) or [`Job::OpenRepo`] (blocking: call it
/// off the UI loop): `open <url>`, on Linux `xdg-open <url>`.
pub fn run_open_job(job: &Job) -> Msg {
    let opener = if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    let page = match job {
        Job::OpenLink { url } => url.starts_with("https://github.com/").then_some(url),
        Job::OpenRepo { url } => {
            (crate::repo_page::repo_page(url).as_ref() == Some(url)).then_some(url)
        }
        _ => None,
    };
    let result = match page {
        Some(url) => std::process::Command::new(opener)
            .arg(url)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .map_err(|e| format!("could not open the page: {e}"))
            .and_then(|st| {
                st.success()
                    .then(String::new)
                    .ok_or_else(|| "could not open the page".to_string())
            }),
        None => Err("not a page that is opened from here".into()),
    };
    Msg::Done {
        kind: DoneKind::Tmux,
        result,
    }
}

/// Run a [`Job::Shell`] (blocking: call it off the UI loop).
pub fn run_tmux_job<T: Tmux>(tmux: &T, job: &Job) -> Msg {
    let result = match job {
        Job::Shell {
            ticket,
            project,
            context,
        } => tmux
            .shell(ticket, project, *context)
            .map(|()| String::new()),
        Job::Project { .. }
        | Job::RefreshAgents { .. }
        | Job::StartServer { .. }
        | Job::OpenWeb
        | Job::PanePaste { .. }
        | Job::StoreToken { .. }
        | Job::StoreClaudeToken { .. }
        | Job::CheckClaudeToken { .. }
        | Job::Copy { .. }
        | Job::RemoveProject { .. }
        | Job::OpenLink { .. }
        | Job::OpenRepo { .. }
        | Job::EditPlaybook { .. }
        | Job::EditContext { .. }
        | Job::AddComputer { .. }
        | Job::RemoveComputer { .. }
        | Job::Call { .. }
        | Job::Mcp { .. } => Err("not a tmux job".into()),
    };
    Msg::Done {
        kind: DoneKind::Tmux,
        result,
    }
}

/// A finished background action: reload and flash, or show why it failed (a failed project
/// reopens its form with the reason).
pub fn finish(
    app: &mut App,
    ui: &mut Ui,
    kind: DoneKind,
    result: Result<String, String>,
    now: Instant,
) {
    match (kind, result) {
        (DoneKind::Project, Ok(name)) => {
            let made_on = ui.pending_project.take().map(|f| f.computer);
            app.needs_reload = true;
            app.set_flash(format!("project {name} added"), now);
            // the new project is shown under the computer it was made on, and selected
            if let Some(computer) = made_on {
                select::choose(
                    app,
                    BoardChoice {
                        computer,
                        project: Some(name),
                        ticket: None,
                    },
                );
            }
        }
        (DoneKind::Project, Err(m)) => match ui.pending_project.take() {
            Some(mut f) if ui.overlay.is_none() => {
                f.error = Some(m);
                ui.overlay = Some(Overlay::Project(f));
            }
            _ => app.set_flash(m, now),
        },
        (DoneKind::Refresh, r) => app.set_flash(clean(&r.unwrap_or_else(|m| m)), now),
        (DoneKind::Server, r) => {
            app.starting = false;
            match r {
                Ok(note) => {
                    app.needs_reload = true;
                    app.set_flash(format!("server {}", clean(&note)), now);
                }
                Err(m) => app.set_flash(clean(&m), now),
            }
        }
        (DoneKind::Mcp, r) => {
            let (computer, note) = mcp_panel::split_done(&r);
            let text = match note {
                Ok(n) | Err(n) => clean(n),
            };
            ui.mcp_running.remove(computer);
            if let Some(Overlay::Mcp(p)) = &mut ui.overlay
                && let Some(j) = p.action_done(computer)
            {
                queue_mcp(ui, j);
            }
            app.set_flash(format!("{}: {text}", clean(computer)), now);
        }
        (DoneKind::Token, r) => match (&mut ui.overlay, r) {
            (Some(Overlay::Token(b)), Ok(note)) if b.state == TokenState::Checking => {
                ui.overlay = None;
                app.needs_reload = true;
                app.set_flash(note, now);
            }
            (Some(Overlay::Token(b)), Err(m)) if b.state == TokenState::Checking => {
                b.state = TokenState::Failed(m);
            }
            // the box was closed meanwhile (or another one is open): flash the outcome
            (_, r) => {
                app.needs_reload = true;
                app.set_flash(r.unwrap_or_else(|m| m), now);
            }
        },
        (DoneKind::ClaudeTokenStored | DoneKind::ClaudeTokenChecked, r) => {
            app.needs_reload = true;
            let stored = kind == DoneKind::ClaudeTokenStored;
            let r = r.map(|t| serde_json::from_str::<Value>(&t).unwrap_or_default());
            match &mut ui.overlay {
                Some(Overlay::ClaudeToken(b))
                    if b.state == crate::tui::claude_token_box::ClaudeTokenState::Checking =>
                {
                    b.done(stored, r)
                }
                // The box was closed meanwhile: flash what it found.
                _ => {
                    let mut b = ClaudeTokenBox::open(app);
                    b.done(stored, r);
                    use crate::tui::claude_token_box::ClaudeTokenState as S;
                    if let S::Done(t) | S::Failed(t) | S::Unchecked(t) = b.state {
                        app.set_flash(format!("Claude token: {t}"), now);
                    }
                }
            }
        }
        (DoneKind::Remove, Ok(name)) => finish_remove(app, ui, &name, now),
        (DoneKind::Remove, Err(m)) => match &mut ui.overlay {
            Some(Overlay::Remove(b)) if b.state == RemoveState::Removing => {
                app.needs_reload = true;
                b.state = RemoveState::Failed(m);
            }
            _ => {
                app.needs_reload = true;
                app.set_flash(m, now);
            }
        },
        (DoneKind::ComputerRemoved, Ok(name)) => {
            if matches!(&ui.overlay, Some(Overlay::RemoveComputer(b)) if b.name == name) {
                ui.overlay = None;
            }
            ui.reload_computers = true;
            // Its board cannot stay: back to this Mac's first project.
            if app.computer == name {
                let c = app.first_project_of(crate::computers::this_computer());
                select::choose(app, c);
            }
            app.set_flash(format!("removed computer {}", clean(&name)), now);
        }
        (DoneKind::ComputerRemoved, Err(m)) => match &mut ui.overlay {
            Some(Overlay::RemoveComputer(b)) if b.state == RemoveCompState::Removing => {
                b.state = RemoveCompState::Failed(clean(&m));
            }
            _ => app.set_flash(clean(&m), now),
        },
        (DoneKind::Tmux, Ok(_)) => {}
        (DoneKind::Tmux, Err(m)) => app.set_flash(m, now),
    }
}

/// The add computer form's check came back: shown in the form when it is still open,
/// else flashed. A saved computer makes the UI loop read the list again.
pub fn computer_checked(
    app: &mut App,
    ui: &mut Ui,
    name: &str,
    result: Result<(crate::computers::check::Check, bool), String>,
    now: Instant,
) {
    use super::computer_box::CompState;
    let saved = matches!(result, Ok((_, true)));
    match (&mut ui.overlay, result) {
        (Some(Overlay::Computer(f)), r) if f.state == CompState::Checking => match r {
            Ok((check, saved)) => f.state = CompState::Checked { check, saved },
            Err(m) => {
                f.state = CompState::Editing;
                f.error = Some(clean(&m));
            }
        },
        (_, Ok((_, true))) => app.set_flash(format!("added computer {}", clean(name)), now),
        (_, Ok((_, false))) => app.set_flash(
            format!("{}: the check failed; nothing was saved", clean(name)),
            now,
        ),
        (_, Err(m)) => app.set_flash(clean(&m), now),
    }
    if saved {
        ui.reload_computers = true;
    }
}

/// A project is gone: close its popup, toast, and move the board off it.
fn finish_remove(app: &mut App, ui: &mut Ui, name: &str, now: Instant) {
    if matches!(&ui.overlay, Some(Overlay::Remove(b)) if b.project == name) {
        ui.overlay = None;
    }
    app.toasts.push(
        Toast {
            kind: Kind::Removed,
            text: format!("removed {name}"),
            target: Target::Project(name.to_string()),
        },
        now,
    );
    app.needs_reload = true;
    if app.project.as_deref() == Some(name) {
        let names = project_names(app);
        let at = names.iter().position(|n| n == name);
        app.project = at.and_then(|i| {
            names
                .get(i + 1)
                .or_else(|| i.checked_sub(1).and_then(|j| names.get(j)))
                .cloned()
        });
        app.ticket = None;
    }
}

/// Text from a computer, safe to show: no control characters, no edge spaces.
/// `clean`, but a text of several lines keeps its line breaks (a hint is shown as lines).
pub fn clean_lines(s: &str) -> String {
    s.lines()
        .map(clean)
        .collect::<Vec<_>>()
        .join("\n")
        .trim()
        .to_string()
}

pub fn clean(s: &str) -> String {
    s.chars()
        .filter(|c| !c.is_control())
        .collect::<String>()
        .trim()
        .to_string()
}

/// Open the MCP panel (the board's computer first) and read every block's status.
fn open_mcp(app: &App, ui: &mut Ui, now: Instant) {
    let list = if ui.computers.is_empty() {
        vec![Computer::this_mac()]
    } else {
        ui.computers.clone()
    };
    let mut p = McpPanel::new(&list, &app.computer);
    p.seed_busy(&ui.mcp_running);
    ui.overlay = Some(Overlay::Mcp(p));
    mcp_tick(ui, now);
}

/// While the panel is open: queue the status reads that are due (every 5 s per computer).
pub fn mcp_tick(ui: &mut Ui, now: Instant) {
    if let Some(Overlay::Mcp(p)) = &mut ui.overlay {
        let jobs = p.refresh(now);
        for j in jobs {
            queue_mcp(ui, j);
        }
    }
}

/// Queue a panel job and remember its computer as busy.
pub(super) fn queue_mcp(ui: &mut Ui, job: Job) {
    if let Job::Mcp { computer, .. } = &job {
        ui.mcp_running.insert(computer.clone());
    }
    ui.jobs.push(job);
}

/// A status read for the panel came back.
pub fn apply_mcp(ui: &mut Ui, m: Msg, now: Instant) {
    if let Msg::McpStatus {
        computer,
        state,
        calls,
    } = m
    {
        ui.mcp_running.remove(&computer);
        if let Some(Overlay::Mcp(p)) = &mut ui.overlay {
            p.status_in(&computer, state, calls, now);
        }
    }
}

/// A click on a block or a key label of the open panel.
fn mcp_click(ui: &mut Ui, h: &Hit) {
    if let Some(Overlay::Mcp(p)) = &mut ui.overlay
        && let PanelOut::Run(j) = p.click(h)
    {
        queue_mcp(ui, j);
    }
}

/// `S`: start the server of the board's computer, unless that is already going on.
fn start_server(app: &mut App, ui: &mut Ui, now: Instant) {
    if app.starting {
        return;
    }
    app.starting = true;
    ui.jobs.push(Job::StartServer {
        computer: app.computer.clone(),
    });
    app.set_flash("starting server...", now);
}

/// The web page of this computer's board, in the browser.
pub(crate) fn open_web(app: &mut App, ui: &mut Ui, now: Instant) {
    ui.jobs.push(Job::OpenWeb);
    app.set_flash("opening the web page...", now);
}

pub struct Actor<A> {
    pub api: A,
}

fn selected_id(app: &App) -> Option<String> {
    app.ticket.clone()
}

/// The ticket `t` acts on: the live part's keys act on the ticket it shows.
fn shell_ticket(app: &App, zoomed_live: bool) -> Option<Ticket> {
    let (first, then) = if zoomed_live {
        (app.agent_sel.clone(), selected_id(app))
    } else {
        (selected_id(app), app.agent_sel.clone())
    };
    first.or(then).and_then(|id| app.find(&id).cloned())
}

/// The left part on a project row: its token box when the token expires soon or is not
/// recorded.
fn project_token_box(app: &App, layout: &Layout) -> Option<TokenBox> {
    if layout.focus != Part::Left || app.ticket.is_some() {
        return None;
    }
    TokenBox::for_project(app, app.project.as_deref()?)
}

/// Open the token dialog on its own: once for each ticket that is blocked on the token and
/// followed or selected, and never over another overlay or while the owner is in the
/// agent's session (a second box waits until the first closes).
pub fn auto_open_token(app: &App, ui: &mut Ui) {
    // a ticket that left the token block may open the box again if it fails again
    ui.token_seen.retain(|id| {
        app.find(id).is_some_and(|t| {
            t.status == Status::Blocked
                && t.blocked_kind.as_deref() == Some(crate::github_token::GITHUB_TOKEN_KIND)
        })
    });
    if ui.overlay.is_some() || app.in_session {
        return;
    }
    for id in [app.followed.clone(), app.ticket.clone()]
        .into_iter()
        .flatten()
    {
        if ui.token_seen.contains(&id) {
            continue;
        }
        if let Some(b) = app.find(&id).and_then(|t| TokenBox::for_ticket(app, t)) {
            ui.token_seen.insert(id);
            ui.overlay = Some(Overlay::Token(b));
            return;
        }
    }
}

/// Ask for the image box on its own: once for each ticket that waits for a new image and
/// is followed or selected, never over another box or while the owner is in an agent's
/// session.
pub fn auto_open_image(app: &App, ui: &mut Ui) {
    // a ticket that left the block may open the box again if it is blocked again
    ui.image_seen
        .retain(|id| app.find(id).is_some_and(super::image_box::waits_for_image));
    if ui.overlay.is_some() || app.in_session {
        return;
    }
    for id in [app.followed.clone(), app.ticket.clone()]
        .into_iter()
        .flatten()
    {
        if ui.image_seen.contains(&id) {
            continue;
        }
        let Some(t) = app
            .find(&id)
            .filter(|t| super::image_box::waits_for_image(t))
        else {
            continue;
        };
        let Some(project) = t.project.clone() else {
            continue;
        };
        ui.image_seen.insert(id);
        ask(app, ui, Call::ImagePreview { project });
        return;
    }
}

/// Open the Claude token box on its own once each time a warning starts (a check found
/// the token not accepted), never over another box or while the owner is in an agent's
/// session (it waits until then).
pub fn auto_open_claude_token(app: &App, ui: &mut Ui) {
    let warned = crate::tui::view::bottom_claude_token_warning(app);
    if !warned {
        ui.claude_token_seen = false;
        return;
    }
    if ui.claude_token_seen || ui.overlay.is_some() || app.in_session {
        return;
    }
    ui.claude_token_seen = true;
    ui.overlay = Some(Overlay::ClaudeToken(ClaudeTokenBox::open(app)));
}

/// Copy `text` (a link or a command): queue the job and flash the outcome, or say it is too
/// long (over [`crate::tui::copy::MAX_COPY`]).
pub fn copy_text(app: &mut App, ui: &mut Ui, text: &str, what: &str, now: Instant) {
    if text.len() > crate::tui::copy::MAX_COPY {
        app.set_flash("too long to copy", now);
        return;
    }
    ui.jobs.push(Job::Copy { text: text.into() });
    app.set_flash(format!("{} {what}", crate::tui::copy::done_word()), now);
}

/// Open a GitHub link on a Mac (off the UI loop), saying `opening`; elsewhere flash the
/// link. `o` in the token dialog and `o` on a ticket with a pull request.
fn open_link(app: &mut App, ui: &mut Ui, link: &str, opening: &str, mac: bool, now: Instant) {
    if mac && link.starts_with("https://github.com/") {
        ui.jobs.push(Job::OpenLink { url: link.into() });
        app.set_flash(opening.to_string(), now);
    } else {
        app.set_flash(link.to_string(), now);
    }
}

/// Open the page of the repository of `project`, on whatever provider it is; where no
/// browser can be opened, flash its address.
pub(crate) fn open_repo(app: &mut App, ui: &mut Ui, project: &str, can: bool, now: Instant) {
    let url = app
        .projects
        .iter()
        .find(|p| p.get("name").and_then(Value::as_str) == Some(project))
        .and_then(|p| p.get("repo_url"))
        .and_then(Value::as_str);
    match url.map(crate::repo_page::repo_page) {
        Some(Some(url)) if can => {
            app.set_flash(format!("opening {url}..."), now);
            ui.jobs.push(Job::OpenRepo { url });
        }
        Some(Some(url)) => app.set_flash(url, now),
        Some(None) => app.set_flash(
            format!("the repository of {project} has no web page that is known"),
            now,
        ),
        None => app.set_flash(format!("no repository is known for {project}"), now),
    }
}

impl<A: ApiLike> Actor<A> {
    /// A key press: the open overlay takes it, else it is looked up in the key map.
    pub async fn key(
        &self,
        app: &mut App,
        layout: &mut Layout,
        ui: &mut Ui,
        k: KeyEvent,
        now: Instant,
    ) {
        if k.kind == KeyEventKind::Release {
            return;
        }
        if ui.overlay.is_some() {
            self.overlay_key(app, layout, ui, k, now).await;
            return ui.open_pending();
        }
        // `esc` during a card drag cancels the drag: the release then moves nothing
        if k.code == KeyCode::Esc && app.drag.is_some() && !app.in_session {
            ui.mouse.cancel_drag();
            app.drag = None;
            return;
        }
        // `esc` first closes the toasts, if there are any; the agent's session gets every key
        if k.code == KeyCode::Esc
            && k.modifiers.is_empty()
            && !app.in_session
            && !app.toasts.is_empty()
        {
            return app.toasts.clear();
        }
        let zoomed_live = layout.zoom.unwrap_or(layout.focus) == Part::Live;
        let ctx = KeyCtx {
            token_blocked: shell_ticket(app, zoomed_live)
                .and_then(|t| TokenBox::for_ticket(app, &t))
                .is_some(),
            token_project: project_token_box(app, layout).is_some(),
            focus: layout.focus,
            zoomed: layout.zoom.is_some(),
            in_session: app.in_session,
        };
        if let Some(a) = key_action(k, ctx) {
            self.perform(app, layout, ui, a, now).await;
        }
    }

    /// Text the terminal pasted (bracketed paste). Into the session it is one paste for the
    /// pane; anywhere else it is the keys it would have been without bracketed paste.
    pub async fn paste(
        &self,
        app: &mut App,
        layout: &mut Layout,
        ui: &mut Ui,
        text: &str,
        now: Instant,
    ) {
        // the reader takes no paste (and the pane below it none either)
        if matches!(ui.overlay, Some(Overlay::Reader(_))) {
            return;
        }
        if let Some(Overlay::ClaudeToken(b)) = ui.overlay.as_mut() {
            if b.paste(text) {
                app.set_flash("that is too long for a token", now);
            }
            return;
        }
        if let Some(Overlay::Token(b)) = ui.overlay.as_mut() {
            if b.paste(text) {
                app.set_flash("that is too long for a token", now);
            }
            return;
        }
        // in the session, or the agents view focused: one paste for the pane (never replayed
        // as keys); with no live pane it is dropped
        if app.in_session || layout.focus == Part::Live {
            if let Some(p) = app
                .agent_sel
                .as_ref()
                .and_then(|id| app.panes.get(id))
                .filter(|p| p.state == PaneState::Live)
            {
                p.send_typed(encode_paste(text, p.modes()), claims_size(app.focused));
                app.in_session = true;
            }
            return;
        }
        // in a one-line text field a line break or a tab is a space, never `enter` or `tab`
        // (which would save the form or leave the field)
        let one_line = match &ui.overlay {
            Some(
                Overlay::Jump(_) | Overlay::Search(_) | Overlay::Project(_) | Overlay::Computer(_),
            ) => true,
            Some(Overlay::Remove(_)) => true,
            Some(Overlay::Ticket(t)) => t.focus != super::forms::TicketField::Description,
            Some(Overlay::Image(b)) => matches!(b.phase, ImagePhase::Armed { .. }),
            _ => false,
        };
        for c in text.chars() {
            let code = match c {
                '\n' | '\r' | '\t' if one_line => crossterm::event::KeyCode::Char(' '),
                '\n' | '\r' => crossterm::event::KeyCode::Enter,
                '\t' => crossterm::event::KeyCode::Tab,
                c => crossterm::event::KeyCode::Char(c),
            };
            let k = KeyEvent::new(code, crossterm::event::KeyModifiers::NONE);
            self.key(app, layout, ui, k, now).await;
        }
    }

    /// A mouse event; ignored while an overlay is open.
    pub async fn mouse(
        &self,
        app: &mut App,
        layout: &mut Layout,
        ui: &mut Ui,
        e: MouseEvent,
        hits: &HitMap,
        now: Instant,
    ) {
        // a resting pointer shows the whole text of a cut row; any press or wheel hides it
        app.hover = (matches!(e.kind, MouseEventKind::Moved) && ui.overlay.is_none())
            .then_some((e.column, e.row));
        if let Some(Overlay::Reader(r)) = &ui.overlay {
            match e.kind {
                MouseEventKind::ScrollDown => r.wheel(true),
                MouseEventKind::ScrollUp => r.wheel(false),
                _ => {}
            }
            return end_drag(app, ui);
        }
        if let Some(Overlay::Jump(j)) = &mut ui.overlay {
            match e.kind {
                MouseEventKind::ScrollDown => j.wheel(app, true),
                MouseEventKind::ScrollUp => j.wheel(app, false),
                _ => {}
            }
            return end_drag(app, ui);
        }
        if ui.overlay.is_some() && !matches!(ui.overlay, Some(Overlay::Mcp(_))) {
            return end_drag(app, ui);
        }
        // an edge drag keeps the pointer, also over the session pane or while it is paused
        // and so does a card held on the board: the release must reach the board
        if !ui.mouse.resizing() && !ui.mouse.holding_card() && pane_mouse(app, layout, &e, hits) {
            return;
        }
        let a = ui.mouse.event(e, hits, now);
        app.drag = ui.mouse.card_drag().cloned();
        if let Some(a) = a {
            self.perform(app, layout, ui, a, now).await;
        }
    }

    pub async fn perform(
        &self,
        app: &mut App,
        layout: &mut Layout,
        ui: &mut Ui,
        a: Action,
        now: Instant,
    ) {
        if acts_on_board(&a)
            && let Some(text) = app.off_text()
        {
            return app.set_flash(text, now);
        }
        let followed = app.followed.clone();
        self.perform_inner(app, layout, ui, a, now).await;
        if app.followed != followed {
            on_follow(app);
        }
    }

    async fn perform_inner(
        &self,
        app: &mut App,
        layout: &mut Layout,
        ui: &mut Ui,
        a: Action,
        now: Instant,
    ) {
        // the live part has the keys when it is zoomed, or focused with nothing zoomed
        let zoomed_live = layout.zoom.unwrap_or(layout.focus) == Part::Live;
        match a {
            Action::Move(d) => {
                let down = d == Dir::Down;
                match layout.focus {
                    Part::Board => select::step_card(app, down, 1),
                    Part::Left => select::step_left(app, down, 1),
                    Part::Details => details_move(app, down),
                    Part::Live => super::agents_view::select_agent(app, if down { 1 } else { -1 }),
                }
            }
            Action::Lane(d) => select::step_lane(app, d),
            Action::Project(d) => select::step_project(app, d == Dir::Down),
            Action::NextTab => select::next_tab(app),
            Action::FocusPart(d) => {
                app.in_session = false;
                select::focus_part(layout, d)
            }
            Action::NextNeedsYou => match app.next_needs_you_anywhere() {
                Some((computer, id)) => {
                    select::choose_ticket(app, &computer, &id);
                    layout.focus = if layout.visible(Part::Board) {
                        Part::Board
                    } else {
                        Part::Live
                    };
                }
                None => app.set_flash("nothing needs you", now),
            },
            Action::Open => self.open(app, layout, ui),
            Action::StepEnter => {
                if let Some(a) = step_enter(app, now) {
                    Box::pin(self.perform(app, layout, ui, a, now)).await;
                }
            }
            Action::OpenReader(row) => {
                if let Some(id) = app.ticket.clone() {
                    // Over everything: the pane gets no keys, and `esc` gives the focus back.
                    app.in_session = false;
                    let r = crate::tui::reader::Reader::open(app, &id, &row, layout.focus);
                    ui.overlay = Some(Overlay::Reader(Box::new(r)));
                }
            }
            Action::NewTicket => {
                let f = TicketForm::new_ticket(project_names(app), app.project.as_deref());
                ui.overlay = Some(Overlay::Ticket(Box::new(f)));
            }
            Action::StartServer => start_server(app, ui, now),
            Action::Mcp => open_mcp(app, ui, now),
            Action::AddComputer => ui.overlay = Some(Overlay::Computer(Box::default())),
            Action::RemoveComputer(name) => {
                ui.overlay = Some(Overlay::RemoveComputer(RemoveComputerBox::new(&name)))
            }
            Action::NewProject => {
                let f = ProjectForm::on_computer(
                    app.project.as_deref().and_then(|p| app.project_context(p)),
                    &app.computer,
                    reachable_computers(app),
                );
                let computer = f.computer.clone();
                ui.overlay = Some(Overlay::Project(f));
                ask(app, ui, Call::Contexts { computer });
            }
            Action::RemoveProject => {
                let Some(p) = app.project.clone() else {
                    return app.set_flash("no project selected", now);
                };
                ask(app, ui, Call::RemovalPreview { project: p });
            }
            Action::Toolchains => {
                let Some(p) = app.project.clone() else {
                    return app.set_flash("no project selected", now);
                };
                ask(app, ui, Call::Toolchains { project: p });
            }
            Action::Contexts => ask(app, ui, Call::ContextsBox),
            Action::RefreshAgents => {
                let ticket = selected_id(app);
                let project = ticket
                    .as_ref()
                    .and_then(|id| app.find(id).and_then(|t| t.project.clone()))
                    .or_else(|| app.project.clone());
                let Some(project) = project else {
                    return app.set_flash("no project selected", now);
                };
                app.set_flash(
                    format!("Refreshing the Claude setup in {project}'s sandboxes..."),
                    now,
                );
                ui.jobs.push(Job::RefreshAgents { project, ticket });
            }
            Action::Edit => match selected_id(app).and_then(|id| app.find(&id).cloned()) {
                Some(t) => {
                    let f = TicketForm::edit(&t, project_names(app), None);
                    ui.overlay = Some(Overlay::Ticket(Box::new(f)));
                }
                None => app.set_flash("no ticket selected", now),
            },
            Action::EditPlaybook => match app.project.clone() {
                Some(project) => ask(app, ui, Call::PlaybookText { project }),
                None => app.set_flash("no project selected", now),
            },
            Action::MoveCard(d) => {
                let Some(t) = selected_id(app).and_then(|id| app.find(&id).cloned()) else {
                    return app.set_flash("no ticket selected", now);
                };
                match moves::step_target(t.status, d, t.pr_url.is_some()) {
                    Ok(to) => ask(app, ui, Call::Move { ticket: t, to }),
                    Err(why) => app.set_flash(why, now),
                }
            }
            Action::Queue => {
                let Some(t) = selected_id(app).and_then(|id| app.find(&id).cloned()) else {
                    return app.set_flash("no ticket selected", now);
                };
                if t.status == Status::Queued {
                    return app.set_flash("already queued", now);
                }
                match moves::targets(t.status, t.pr_url.is_some()).contains(&Status::Queued) {
                    true => ask(
                        app,
                        ui,
                        Call::Move {
                            ticket: t,
                            to: Status::Queued,
                        },
                    ),
                    false => app.set_flash(
                        moves::fixed_reason(t.status).unwrap_or("it cannot be queued from here"),
                        now,
                    ),
                }
            }
            Action::Unqueue => {
                let Some(t) = selected_id(app).and_then(|id| app.find(&id).cloned()) else {
                    return app.set_flash("no ticket selected", now);
                };
                if t.status == Status::Queued {
                    let to = Status::Backlog;
                    ask(app, ui, Call::Move { ticket: t, to });
                } else {
                    app.set_flash(moves::fixed_reason(t.status).unwrap_or("not queued"), now);
                }
            }
            Action::Drag(id, lane) => {
                if let Some(t) = app.find(&id).cloned()
                    && let Some(to) = moves::drop_target(t.status, lane, t.pr_url.is_some())
                {
                    ask(app, ui, Call::Move { ticket: t, to });
                }
            }
            Action::Hide(p) => {
                layout.toggle(p);
                if !layout.visible(Part::Live) {
                    // the agent's session is not on screen any more
                    app.in_session = false;
                }
                save_layout(app, layout, ui, now);
            }
            Action::Resize(edge, permille) => layout.resize(edge, permille),
            Action::ResizeEnd => save_layout(app, layout, ui, now),
            Action::Zoom => layout.zoom_toggle(),
            Action::EnterSession => {
                let Some(id) = app.agent_sel.clone() else {
                    return app.set_flash("no agent selected", now);
                };
                match app.panes.get(&id).map(|p| p.state.clone()) {
                    Some(PaneState::Live) => {
                        app.in_session = true;
                        layout.focus = Part::Live;
                    }
                    Some(PaneState::Lost(why)) => {
                        app.set_flash(format!("the agent's session is not connected: {why}"), now)
                    }
                    Some(PaneState::Ended) => {
                        // gone: the next sync opens a fresh one
                        app.panes.remove(&id);
                        app.set_flash("reopening the agent's session...", now);
                    }
                    Some(PaneState::Closed) => {
                        // the session is not running: the next sync resumes it
                        app.panes.remove(&id);
                        app.resume.insert(id);
                        app.set_flash("resuming the agent's session...", now);
                    }
                    _ => app.set_flash("the agent's session is not connected yet", now),
                }
            }
            Action::LeaveSession => app.in_session = false,
            Action::SessionKey(k) => {
                let Some(id) = app.agent_sel.clone() else {
                    return;
                };
                match app.panes.get(&id) {
                    Some(p)
                        if p.state == PaneState::Live
                            && k.code == KeyCode::Char('v')
                            && k.modifiers == KeyModifiers::CONTROL =>
                    {
                        ui.jobs.push(Job::PanePaste { ticket: id });
                    }
                    Some(p) if p.state == PaneState::Live => {
                        if let Some(bytes) = encode_key(&k, p.modes()) {
                            p.send_typed(bytes, claims_size(app.focused));
                        }
                    }
                    // the one key that acts while paused: `enter` reopens an ended session
                    Some(p)
                        if p.state == PaneState::Ended
                            && k.code == KeyCode::Enter
                            && k.modifiers.is_empty() =>
                    {
                        app.panes.remove(&id);
                        app.set_flash("reopening the agent's session...", now);
                    }
                    // not live: the key is dropped, never taken as a millhouse key
                    _ => app.set_flash("the agent's session is not connected · ctrl-] leaves", now),
                }
            }
            Action::HandBack => {
                let Some(t) = live_ticket(app) else {
                    return app.set_flash("no ticket in the live part", now);
                };
                app.touch(&t.id, now);
                ask(app, ui, Call::HandBack { id: t.id });
            }
            Action::ToggleAskBefore => {
                let Some(t) = live_ticket(app) else {
                    return app.set_flash("no ticket in the live part", now);
                };
                let on = !crate::tui::view::runner_entry(app, &t.id)
                    .and_then(|e| e.get("held"))
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                ask(app, ui, Call::AskBefore { id: t.id, on });
            }
            Action::TokenDialog => {
                let found = shell_ticket(app, zoomed_live)
                    .and_then(|t| TokenBox::for_ticket(app, &t))
                    .or_else(|| project_token_box(app, layout));
                match found {
                    Some(b) => ui.overlay = Some(Overlay::Token(b)),
                    None => app.set_flash("nothing here needs a GitHub token", now),
                }
            }
            Action::ClaudeToken => {
                ui.overlay = Some(Overlay::ClaudeToken(ClaudeTokenBox::open(app)));
            }
            // the jump box's `github token for <project>`: whatever is selected
            Action::ProjectToken => {
                let found = app
                    .project
                    .as_deref()
                    .and_then(|p| TokenBox::for_project(app, p));
                match found {
                    Some(b) => ui.overlay = Some(Overlay::Token(b)),
                    None => app.set_flash("nothing here needs a GitHub token", now),
                }
            }
            Action::OpenPr => {
                let Some(t) = shell_ticket(app, zoomed_live) else {
                    return app.set_flash("no ticket selected", now);
                };
                match t.pr_url.as_deref() {
                    Some(url) => {
                        let n = url.rsplit('/').next().unwrap_or(url);
                        open_link(
                            app,
                            ui,
                            url,
                            &format!("opening PR #{n}..."),
                            opens_links(),
                            now,
                        );
                    }
                    None => app.set_flash(format!("{} has no pull request", t.id), now),
                }
            }
            Action::OpenRepo => {
                // the project in view: the agent's in the agents view, else the selected one
                let of = |t: Option<Ticket>| t.and_then(|t| t.project);
                let project = if zoomed_live {
                    of(shell_ticket(app, true)).or_else(|| app.project.clone())
                } else {
                    app.project.clone().or_else(|| of(shell_ticket(app, false)))
                };
                match project {
                    Some(p) => open_repo(app, ui, &p, opens_links(), now),
                    None => app.set_flash("no project selected", now),
                }
            }
            Action::Shell => {
                let Some(t) = shell_ticket(app, zoomed_live) else {
                    return app.set_flash("no ticket selected", now);
                };
                let Some(project) = t.project else {
                    return app.set_flash("ticket has no project", now);
                };
                let Some(c) = app.project_context(&project) else {
                    return app
                        .set_flash(format!("no project named \"{project}\"; add it first"), now);
                };
                app.set_flash("opening shell...", now);
                ui.jobs.push(Job::Shell {
                    ticket: t.id,
                    project,
                    context: c,
                });
            }
            Action::Search => ui.overlay = Some(Overlay::Search(LineInput::new())),
            Action::Keys => ui.overlay = Some(Overlay::Keys),
            Action::Jump => ui.overlay = Some(Overlay::Jump(JumpBox::new(layout))),
            Action::Quit => ui.quit = true,
            Action::Click(h) => click(app, layout, ui, h, now),
            Action::DoubleClick(h) => match h {
                Hit::Ticket(id) => {
                    click(app, layout, ui, Hit::Ticket(id), now);
                    self.open(app, layout, ui);
                }
                Hit::PartTitle(p) => {
                    layout.focus = p;
                    layout.zoom_toggle();
                }
                // the first click already took the toast away: the toast under the
                // pointer now is another one
                Hit::Toast(_) => {}
                h => click(app, layout, ui, h, now),
            },
            Action::Scroll(p, n) => {
                let down = n > 0;
                let n = n.unsigned_abs() as usize;
                match p {
                    Part::Details => {
                        if let Some(s) = app.details_shown.take() {
                            app.details_scroll = s;
                        }
                        app.details_scroll = if down {
                            app.details_scroll + n
                        } else {
                            app.details_scroll.saturating_sub(n)
                        }
                    }
                    Part::Board => select::step_card(app, down, n),
                    Part::Left => select::step_left(app, down, n),
                    Part::Live => super::agents_view::scroll_list(app, down, n * WHEEL_LINES),
                }
            }
        }
    }

    /// `enter`: answer a question, or follow the ticket's agents.
    fn open(&self, app: &mut App, layout: &mut Layout, ui: &mut Ui) {
        let Some(t) = selected_id(app).and_then(|id| app.find(&id).cloned()) else {
            // the left part on a project row: show its board
            if layout.focus == Part::Left && app.project.is_some() && layout.visible(Part::Board) {
                layout.focus = Part::Board;
            }
            return;
        };
        match (&t.status, &t.question) {
            (Status::NeedsYou, Some(q)) => {
                ui.overlay = Some(Overlay::Answer(AnswerBox {
                    ticket: t.id.clone(),
                    question: q.text.clone(),
                    choices: q.choices.clone(),
                    editor: Editor::new(),
                    error: None,
                    sending: false,
                }));
            }
            (Status::Working, _) => {
                app.followed = Some(t.id.clone());
                if layout.zoom.is_some() {
                    // the zoom hides the live part: zoom it instead
                    layout.focus = Part::Live;
                    layout.zoom = Some(Part::Live);
                } else if layout.focus != Part::Left {
                    layout.focus = Part::Live;
                }
            }
            _ => {
                if !layout.visible(Part::Details) {
                    layout.toggle(Part::Details);
                }
                // the ticket's, also when the projects part was used last
                app.focus_changed(Part::Board);
                layout.focus = Part::Details;
                if layout.zoom.is_some() {
                    layout.zoom = Some(Part::Details);
                }
            }
        }
    }
}

/// The ticket the agents view shows: the selected agent, else the board's selected ticket.
fn live_ticket(app: &App) -> Option<Ticket> {
    app.agent_sel
        .clone()
        .or_else(|| selected_id(app))
        .and_then(|id| app.find(&id).cloned())
}

/// The id of the Claude session the runner keeps for ticket `id` (`/api/runner`
/// `chat[id].session_id`).
pub(crate) fn kept_session(app: &App, id: &str) -> Option<String> {
    app.runner
        .as_ref()?
        .get("chat")?
        .get(id)?
        .get("session_id")?
        .as_str()
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// The followed ticket changed: the session is left, unless the followed ticket is the
/// session's own agent.
pub(crate) fn on_follow(app: &mut App) {
    if app.followed != app.agent_sel {
        app.in_session = false;
    }
}

/// A mouse event over the session pane (or a click elsewhere that leaves the session).
/// True when the pane took it. A click on a live pane enters the session; what the pane
/// gets is what its program asked for (`encode_mouse`), the wheel included.
fn pane_mouse(app: &mut App, layout: &mut Layout, e: &MouseEvent, hits: &HitMap) -> bool {
    let click = matches!(e.kind, MouseEventKind::Down(_));
    let over = matches!(hits.at(e.column, e.row), Some(Hit::Pane));
    if click && !over {
        let in_live = hits.part(Part::Live).is_some_and(|r| {
            e.column >= r.x && e.column < r.right() && e.row >= r.y && e.row < r.bottom()
        });
        if !in_live {
            app.in_session = false;
        }
    }
    // paused: only a click off the pane goes on (it may leave the session); the rest is dropped
    if app.session_paused() {
        return !click || over;
    }
    if !over {
        return false;
    }
    let Some(id) = app.agent_sel.clone() else {
        return false;
    };
    let Some(pane) = app.panes.get(&id) else {
        return false;
    };
    if click && pane.state == PaneState::Live {
        app.in_session = true;
        layout.focus = Part::Live;
    }
    if !(app.in_session || layout.focus == Part::Live) {
        return false;
    }
    if let Some(bytes) = encode_mouse(e, app.pane_origin.get(), app.pane_size.get(), pane.modes()) {
        pane.send(bytes);
    }
    true
}

/// Decide which session panes to have, after each draw. The selected agent, when it has a
/// kept session and is not done, gets a pane sized to `app.pane_size`;
/// a lost pane of it is due again after its backoff. There is no cap: a pane is never evicted
/// while its ticket is listed (an agent row with a session, see `agent_rows`); panes of
/// tickets that left the list are closed. A new pane connects only once the selection has
/// rested `PANE_REST` on its agent, so moving the cursor across the board connects nothing.
/// An `in_review` session that is closed is not resumed on its own (the pane says so, and
/// `enter` resumes it). Returns the `(ticket, connection id, size, start)` the caller must
/// `pane::connect` (`start`: the server may start the session) and attach with `set_input`.
pub fn sync_panes(app: &mut App, now: Instant) -> Vec<(String, u64, (u16, u16), bool)> {
    if std::mem::take(&mut app.sel_moved) {
        app.sel_since = Some(now);
    }
    let listed: std::collections::BTreeSet<String> = super::agents_view::agent_rows(app)
        .into_iter()
        .filter(|r| r.has_session)
        .map(|r| r.ticket)
        .collect();
    // connect on first selection; the pane then stays while the agent is listed
    let wanted = app
        .agent_sel
        .as_deref()
        .filter(|id| listed.contains(*id))
        .and_then(|id| app.find(id))
        .filter(|t| t.status != Status::Done)
        .map(|t| t.id.clone());
    let gone: Vec<String> = app
        .panes
        .iter()
        .filter(|(id, p)| {
            let in_review = app.find(id).is_some_and(|t| t.status == Status::InReview);
            !listed.contains(id.as_str())
                || (p.state == PaneState::Ended && wanted.as_deref() != Some(id))
                // a closed session is looked at again when selected again, or once the
                // ticket left review (the runner may have started it)
                || (p.state == PaneState::Closed
                    && (wanted.as_deref() != Some(id) || !in_review))
        })
        .map(|(id, _)| id.clone())
        .collect();
    for id in gone {
        app.panes.remove(&id);
    }
    // only the pane of the agent being looked at, inside the session, has focus, and only
    // while the terminal window is in front: the owner may be in the session here and in the
    // web page, and types in whichever is in front (a terminal that sends no focus events
    // counts as in front, and typing in it takes the size back). A focus event wakes the loop,
    // so this runs again after it.
    let focused = app.in_session && app.focused != Some(false);
    for (id, p) in app.panes.iter_mut() {
        p.set_focus(focused && wanted.as_deref() == Some(id.as_str()));
    }
    let Some(id) = wanted else { return vec![] };
    let size = app.pane_size.get();
    let size = clamp_size(size);
    // a closed in-review session starts only when `enter` asked for it
    let in_review = app.find(&id).is_some_and(|t| t.status == Status::InReview);
    if let Some(p) = app.panes.get_mut(&id) {
        p.resize(size.0, size.1);
        if p.due(now) {
            p.state = PaneState::Connecting;
            let conn = next_conn();
            p.begin(conn);
            return vec![(id, conn, size, !in_review)];
        }
        return vec![];
    }
    let resume = app.resume.remove(&id);
    if !resume
        && app
            .sel_since
            .is_some_and(|t| now.saturating_duration_since(t) < PANE_REST)
    {
        return vec![];
    }
    let conn = next_conn();
    let mut p = Pane::new(size);
    p.begin(conn);
    app.panes.insert(id.clone(), p);
    vec![(id, conn, size, resume || !in_review)]
}

/// How long the selection rests on an agent before its pane connects.
pub const PANE_REST: std::time::Duration = std::time::Duration::from_millis(400);

/// Put a ticket the server returned into the board and ask for a reload.
pub(crate) fn store(app: &mut App, new: Ticket) {
    // the owner's own change: its toast would only repeat what they just did
    app.touch(&new.id, Instant::now());
    match app.tickets.iter_mut().find(|t| t.id == new.id) {
        Some(slot) => *slot = new,
        None => app.tickets.push(new),
    }
    app.needs_reload = true;
}

/// Lines the wheel moves the agents list.
const WHEEL_LINES: usize = 3;

pub(crate) fn save_layout(app: &mut App, layout: &Layout, ui: &Ui, now: Instant) {
    if let Some(home) = &ui.home
        && layout.save(home).is_err()
    {
        app.set_flash("could not save the layout", now);
    }
}

fn click(app: &mut App, layout: &mut Layout, ui: &mut Ui, h: Hit, now: Instant) {
    match h {
        Hit::AgentRow(id) => {
            app.in_session = false;
            select_ticket(app, &id);
            layout.focus = Part::Live;
        }
        Hit::Pane => layout.focus = Part::Live,
        Hit::Part(p) | Hit::PartTitle(p) => {
            if layout.visible(p) {
                layout.focus = p;
            }
        }
        Hit::HideKey(p) => {
            if p == Part::Live && layout.zoom.is_none_or(|z| z == Part::Live) {
                layout.focus = Part::Live;
                layout.zoom_toggle();
            } else {
                layout.toggle(p);
            }
            save_layout(app, layout, ui, now);
        }
        Hit::Computer(n) => {
            select::choose_computer(app, &n);
            layout.focus = Part::Left;
        }
        Hit::Project(computer, p) => {
            select::choose(
                app,
                BoardChoice {
                    computer,
                    project: Some(p),
                    ticket: None,
                },
            );
            layout.focus = Part::Left;
        }
        Hit::OtherAgent(computer, id) => {
            select::choose_ticket(app, &computer, &id);
            layout.focus = Part::Left;
        }
        Hit::Lane(i) => {
            layout.focus = Part::Board;
            if let Some(id) = app
                .board_lanes()
                .and_then(|l| l.get(i).and_then(|l| l.first()).map(|t| t.id.clone()))
            {
                select_ticket(app, &id);
            }
        }
        Hit::Ticket(id) => {
            select_ticket(app, &id);
            layout.focus = Part::Board;
        }
        Hit::Agent(id, key) => {
            select_ticket(app, &id);
            app.agent = key;
            app.followed = Some(id);
            layout.focus = Part::Left;
        }
        Hit::Toast(i) => {
            let target = app.toasts.shown(now).get(i).map(|t| t.target.clone());
            if let Some(target) = target {
                app.toasts.remove(i);
                match target {
                    Target::Ticket(id) => {
                        select_ticket(app, &id);
                        focus_if_shown(layout, Part::Board);
                    }
                    Target::Project(p) => {
                        select::choose_project(app, p);
                        focus_if_shown(layout, Part::Left);
                    }
                    Target::Remote { computer, ticket } => {
                        select::choose_ticket(app, &computer, &ticket);
                        focus_if_shown(layout, Part::Board);
                    }
                    Target::ClaudeToken(_) => {
                        if ui.overlay.is_none() {
                            ui.overlay = Some(Overlay::ClaudeToken(ClaudeTokenBox::open(app)));
                        }
                    }
                }
            }
        }
        Hit::McpBlock(_) | Hit::McpKey(..) => mcp_click(ui, &h),
        // edges only start a drag; the mouse state handles them
        Hit::Edge { .. } => {}
    }
}

/// A toast is drawn over every layout, so its click proves nothing about what is on
/// screen: the focus moves only to a part that is shown and, when zoomed, is the zoomed one.
fn focus_if_shown(layout: &mut Layout, p: Part) {
    if layout.visible(p) && layout.zoom.is_none_or(|z| z == p) {
        layout.focus = p;
    }
}

/// The details part shows a project's playbook, not the ticket.
fn shows_project(app: &App) -> bool {
    app.details_project && app.project.is_some()
}

/// `j`/`k` in the details: over the steps summary's rows, else scroll.
fn details_move(app: &mut App, down: bool) {
    if let Some(s) = app.details_shown.take() {
        app.details_scroll = s;
    }
    let n = if shows_project(app) {
        0
    } else {
        app.ticket
            .as_deref()
            .map_or(0, |id| crate::tui::steps::step_rows(app, id).len())
    };
    if n == 0 {
        app.details_scroll = if down {
            app.details_scroll + 1
        } else {
            app.details_scroll.saturating_sub(1)
        };
        return;
    }
    app.details_step = Some(match app.details_step {
        None if down => 0,
        None => n - 1,
        Some(at) if down => (at + 1).min(n - 1),
        Some(at) => at.min(n - 1).saturating_sub(1),
    });
    app.details_follow.set(true);
}

/// `enter` on a row of the steps summary: an earlier run expands or folds; a step asks for
/// its reader; a Claude step that is running points to its session instead.
fn step_enter(app: &mut App, now: Instant) -> Option<Action> {
    use crate::tui::steps::{StepState, step_rows};
    if shows_project(app) {
        return None;
    }
    // No row selected (or none to select): `enter` is what it was, the ticket's `Open`.
    let (Some(sel), Some(id)) = (app.details_step, app.ticket.clone()) else {
        return Some(Action::Open);
    };
    let rows = step_rows(app, &id);
    let Some(row) = rows.get(sel.min(rows.len().saturating_sub(1))).cloned() else {
        return Some(Action::Open);
    };
    if let crate::tui::steps::RunRef::Earlier(started) = &row.run
        && row.index == 0
    {
        if !app.runs_open.remove(started) {
            app.runs_open.insert(started.clone());
        }
        return None;
    }
    match row.state {
        StepState::Running if row.claude => {
            app.set_flash(
                "this step is running: go into its session (enter on the agents view)",
                now,
            );
            crate::tui::agents_view::select_from_board(app);
            None
        }
        StepState::NotStarted => {
            app.set_flash("this step has not started", now);
            None
        }
        _ => Some(Action::OpenReader(row)),
    }
}

/// A mouse event that does not reach the board ends a card drag, and forgets the press: the
/// release it may carry is not seen, so a later one must not move the card.
fn end_drag(app: &mut App, ui: &mut Ui) {
    ui.mouse.cancel_drag();
    app.drag = None;
}

#[cfg(test)]
mod tests;
