//! Keys while an overlay is open.

use super::{Actor, ApiLike, Call, Job, Overlay, Ui, ask, copy_text, open_link, select};
use crate::tui::claude_token_box::BoxOut;
use crate::tui::computer_box::{CompOut, CompState, RemoveCompState, RemoveComputerBox};
use crate::tui::contexts_box::{Out as ContextsOut, Phase as ContextsPhase};
use crate::tui::editor::EditorOut;
use crate::tui::forms::{FormOut, JumpCmd, JumpItem, JumpOut};
use crate::tui::image_box::{Out as ImageOut, Phase as ImagePhase};
use crate::tui::layout::{Layout, Part};
use crate::tui::mcp_panel::PanelOut;
use crate::tui::reader::Out;
use crate::tui::remove_box::{RemoveOut, RemoveState};
use crate::tui::state::App;
use crate::tui::token_box::TokenState;
use crate::tui::toolchains_box::{Out as ToolchainsOut, Phase as ToolchainsPhase};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use std::time::Instant;

impl<A: ApiLike> Actor<A> {
    pub(super) async fn overlay_key(
        &self,
        app: &mut App,
        layout: &mut Layout,
        ui: &mut Ui,
        k: KeyEvent,
        now: Instant,
    ) {
        let Some(o) = ui.overlay.take() else { return };
        match o {
            // any key closes the list
            Overlay::Keys => {}
            Overlay::PlaybookError {
                computer,
                project,
                text,
                error,
                confirm_discard,
            } => {
                let again = |confirm_discard| Overlay::PlaybookError {
                    computer: computer.clone(),
                    project: project.clone(),
                    text: text.clone(),
                    error: error.clone(),
                    confirm_discard,
                };
                if confirm_discard {
                    match k.code {
                        KeyCode::Char('y') => {}
                        _ => ui.overlay = Some(again(false)),
                    }
                    return;
                }
                match k.code {
                    KeyCode::Enter | KeyCode::Char('r') => ui.jobs.push(Job::EditPlaybook {
                        computer,
                        project,
                        text,
                    }),
                    KeyCode::Char('d') => {}
                    KeyCode::Esc => ui.overlay = Some(again(true)),
                    _ => ui.overlay = Some(again(false)),
                }
            }
            Overlay::ContextError {
                computer,
                name,
                text,
                error,
                confirm_discard,
            } => {
                let again = |confirm_discard| Overlay::ContextError {
                    computer: computer.clone(),
                    name: name.clone(),
                    text: text.clone(),
                    error: error.clone(),
                    confirm_discard,
                };
                if confirm_discard {
                    match k.code {
                        KeyCode::Char('y') => {}
                        _ => ui.overlay = Some(again(false)),
                    }
                    return;
                }
                match k.code {
                    KeyCode::Enter | KeyCode::Char('r') => ui.jobs.push(Job::EditContext {
                        computer,
                        name,
                        text,
                    }),
                    KeyCode::Char('d') => {}
                    KeyCode::Esc => ui.overlay = Some(again(true)),
                    _ => ui.overlay = Some(again(false)),
                }
            }
            Overlay::Contexts(mut b) => match b.key(k) {
                ContextsOut::None => ui.overlay = Some(Overlay::Contexts(b)),
                ContextsOut::Close => {}
                // the box stays under the editor, which the loop runs
                ContextsOut::Edit(name) => {
                    ask(app, ui, Call::ContextText { name });
                    ui.overlay = Some(Overlay::Contexts(b));
                }
                ContextsOut::Add { name, template } => {
                    ask(app, ui, Call::AddContext { name, template });
                    b.phase = ContextsPhase::Waiting("adding…".into());
                    ui.overlay = Some(Overlay::Contexts(b));
                }
                ContextsOut::SaveField { name, field, value } => {
                    let field = field.to_string();
                    ask(app, ui, Call::SaveContextField { name, field, value });
                    ui.overlay = Some(Overlay::Contexts(b));
                }
                ContextsOut::Remove(name) => {
                    ask(app, ui, Call::RemoveContext { name });
                    b.phase = ContextsPhase::Waiting("removing…".into());
                    ui.overlay = Some(Overlay::Contexts(b));
                }
            },
            Overlay::Reader(mut r) => match r.key(k) {
                Out::Close => {
                    layout.focus = r.focus;
                    app.in_session = false;
                }
                Out::Stay => ui.overlay = Some(Overlay::Reader(r)),
            },
            Overlay::Search(mut s) => match k.code {
                KeyCode::Esc => app.search = None,
                KeyCode::Enter => app.search = Some(s.to_string()).filter(|s| !s.is_empty()),
                _ => {
                    s.key(k);
                    ui.overlay = Some(Overlay::Search(s));
                }
            },
            Overlay::Token(mut b) => {
                if b.state == TokenState::Checking {
                    // the check runs on; only `esc` closes (its answer is then flashed)
                    if k.code != KeyCode::Esc {
                        ui.overlay = Some(Overlay::Token(b));
                    }
                    return;
                }
                if k.code == KeyCode::Char('o') && k.modifiers.is_empty() {
                    let link = b.link.clone();
                    open_link(
                        app,
                        ui,
                        &link,
                        "opening GitHub's token page...",
                        super::opens_links(),
                        now,
                    );
                    ui.overlay = Some(Overlay::Token(b));
                    return;
                }
                if k.code == KeyCode::Char('c') && k.modifiers.is_empty() {
                    let link = b.link.clone();
                    copy_text(app, ui, &link, "the link", now);
                    ui.overlay = Some(Overlay::Token(b));
                    return;
                }
                let out = b.field.key(k);
                if b.field.take_refused() {
                    app.set_flash("that is too long for a token", now);
                }
                match out {
                    FormOut::Cancel => return,
                    FormOut::Submit if b.field.is_empty() => {
                        b.state = TokenState::Failed("paste the token first".into());
                    }
                    FormOut::Submit => {
                        ui.jobs.push(Job::StoreToken {
                            project: b.project.clone(),
                            token: b.field.take(),
                        });
                        b.state = TokenState::Checking;
                    }
                    FormOut::None => {
                        if matches!(b.state, TokenState::Failed(_)) {
                            b.state = TokenState::Idle;
                        }
                    }
                }
                ui.overlay = Some(Overlay::Token(b));
            }
            Overlay::ClaudeToken(mut b) => {
                match b.key(k) {
                    BoxOut::Close => return,
                    BoxOut::Stay => {}
                    BoxOut::Copy => {
                        copy_text(
                            app,
                            ui,
                            crate::tui::claude_token_box::SETUP_COMMAND,
                            crate::tui::claude_token_box::SETUP_COMMAND,
                            now,
                        );
                    }
                    BoxOut::Check => ui.jobs.push(Job::CheckClaudeToken {
                        provider: b.provider.clone(),
                    }),
                    BoxOut::Send(token) => ui.jobs.push(Job::StoreClaudeToken {
                        provider: b.provider.clone(),
                        token,
                        unchecked: false,
                    }),
                    BoxOut::StoreAnyway(token) => ui.jobs.push(Job::StoreClaudeToken {
                        provider: b.provider.clone(),
                        token,
                        unchecked: true,
                    }),
                }
                if b.field.take_refused() {
                    app.set_flash("that is too long for a token", now);
                }
                ui.overlay = Some(Overlay::ClaudeToken(b));
            }
            Overlay::Remove(mut b) => match b.key(k) {
                RemoveOut::None => ui.overlay = Some(Overlay::Remove(b)),
                RemoveOut::Cancel => {}
                RemoveOut::Confirm => {
                    ui.jobs.push(Job::RemoveProject {
                        project: b.project.clone(),
                        code: b.code.clone(),
                    });
                    b.state = RemoveState::Removing;
                    ui.overlay = Some(Overlay::Remove(b));
                }
            },
            Overlay::Toolchains(mut b) => match b.key(k) {
                ToolchainsOut::None => ui.overlay = Some(Overlay::Toolchains(b)),
                ToolchainsOut::Close => {}
                ToolchainsOut::Image => {
                    ask(
                        app,
                        ui,
                        Call::ImagePreview {
                            project: b.project.clone(),
                        },
                    );
                    ui.overlay = Some(Overlay::Toolchains(b));
                }
                ToolchainsOut::Save(ids) => {
                    ask(
                        app,
                        ui,
                        Call::SetToolchains {
                            project: b.project.clone(),
                            ids,
                        },
                    );
                    b.phase = ToolchainsPhase::Saving;
                    ui.overlay = Some(Overlay::Toolchains(b));
                }
            },
            Overlay::Image(mut b) => match b.key(k) {
                ImageOut::None => ui.overlay = Some(Overlay::Image(b)),
                ImageOut::Close => {}
                ImageOut::Confirm(answer) => {
                    ask(
                        app,
                        ui,
                        Call::ImageConfirm {
                            project: b.project.clone(),
                            code: b.code.clone(),
                            answer: answer.clone(),
                        },
                    );
                    b.phase = ImagePhase::Sending(answer);
                    ui.overlay = Some(Overlay::Image(b));
                }
            },
            Overlay::Computer(mut f) => match f.key(k) {
                CompOut::None => ui.overlay = Some(Overlay::Computer(f)),
                CompOut::Cancel => {}
                CompOut::Show(name) => select::choose_computer(app, &name),
                CompOut::Submit { anyway } => {
                    let new = f.new_computer();
                    let known = if ui.computers.is_empty() {
                        vec![crate::computers::Computer::this_mac()]
                    } else {
                        ui.computers.clone()
                    };
                    // A bad field is told at once, before any ssh runs.
                    match new.validate(&known) {
                        Err(m) => {
                            f.state = CompState::Editing;
                            f.error = Some(m);
                        }
                        Ok(_) => {
                            f.state = CompState::Checking;
                            f.error = None;
                            ui.jobs.push(Job::AddComputer { new, anyway });
                        }
                    }
                    ui.overlay = Some(Overlay::Computer(f));
                }
            },
            Overlay::RemoveComputer(mut b) => match b.key(k) {
                FormOut::None => ui.overlay = Some(Overlay::RemoveComputer(b)),
                FormOut::Cancel => {}
                FormOut::Submit => {
                    ui.jobs.push(Job::RemoveComputer {
                        name: b.name.clone(),
                    });
                    b.state = RemoveCompState::Removing;
                    ui.overlay = Some(Overlay::RemoveComputer(b));
                }
            },
            Overlay::Mcp(mut p) => match p.key(k) {
                PanelOut::None => ui.overlay = Some(Overlay::Mcp(p)),
                PanelOut::Close => {}
                PanelOut::Run(job) => {
                    super::queue_mcp(ui, job);
                    ui.overlay = Some(Overlay::Mcp(p));
                }
            },
            Overlay::Jump(mut j) => match j.key(k, app) {
                JumpOut::None => ui.overlay = Some(Overlay::Jump(j)),
                JumpOut::Cancel => {}
                JumpOut::Run(JumpItem::Command(JumpCmd::Act(a))) => {
                    // as if its key was pressed, with the box closed
                    Box::pin(self.perform(app, layout, ui, a.action(), now)).await;
                }
                JumpOut::Run(item) => run_jump(app, layout, ui, item, now),
            },
            Overlay::Answer(mut b) => {
                // the answer is on its way: only `esc` closes (its outcome is then flashed)
                if b.sending {
                    if k.code != KeyCode::Esc {
                        ui.overlay = Some(Overlay::Answer(b));
                    }
                    return;
                }
                // a new line (alt-enter always; shift-enter where the terminal reports it)
                if k.code == KeyCode::Enter
                    && k.modifiers
                        .intersects(KeyModifiers::SHIFT | KeyModifiers::ALT)
                {
                    b.editor.newline();
                    ui.overlay = Some(Overlay::Answer(b));
                    return;
                }
                let text = match b.editor.key(k) {
                    EditorOut::None => None,
                    EditorOut::Cancel => return,
                    EditorOut::Send(t) => Some(t),
                    EditorOut::Choice(n) => b.choices.get(n - 1).cloned(),
                };
                let Some(text) = text else {
                    ui.overlay = Some(Overlay::Answer(b));
                    return;
                };
                let id = b.ticket.clone();
                ask(app, ui, Call::Answer { id, text });
                b.sending = true;
                b.error = None;
                ui.overlay = Some(Overlay::Answer(b));
            }
            // the save is on its way: only `esc` closes (its outcome is then flashed)
            Overlay::Ticket(f) if f.sending => {
                if k.code != KeyCode::Esc {
                    ui.overlay = Some(Overlay::Ticket(f));
                }
            }
            Overlay::Ticket(mut f) => match f.key(k) {
                FormOut::None => ui.overlay = Some(Overlay::Ticket(f)),
                FormOut::Cancel => {}
                FormOut::Submit => {
                    let form = ui.form_sends + 1;
                    let call = match &f.id {
                        Some(id) => f.to_patch().map(|patch| Call::Patch {
                            id: id.clone(),
                            patch,
                            form,
                        }),
                        None => f.to_new().map(|new| Call::Create { new, form }),
                    };
                    match call {
                        Ok(call) => {
                            ask(app, ui, call);
                            ui.form_sends = form;
                            f.sent = form;
                            f.sending = true;
                            f.error = None;
                        }
                        Err(m) => f.error = Some(m),
                    }
                    ui.overlay = Some(Overlay::Ticket(f));
                }
            },
            Overlay::Project(mut f) => match f.key(k) {
                FormOut::None => {
                    if std::mem::take(&mut f.computer_changed) {
                        // another computer, another config: its contexts
                        let computer = f.computer.clone();
                        ask(app, ui, Call::Contexts { computer });
                    }
                    ui.overlay = Some(Overlay::Project(f));
                }
                FormOut::Cancel => {}
                FormOut::Submit => match f.payload() {
                    Err(m) => {
                        f.error = Some(m);
                        ui.overlay = Some(Overlay::Project(f));
                    }
                    Ok((existing, body)) => {
                        app.set_flash("creating project...", now);
                        ui.jobs.push(Job::Project {
                            existing,
                            body,
                            name: f.name.trim().to_string(),
                            context: f.new_context(),
                            computer: f.computer.clone(),
                        });
                        ui.pending_project = Some(f);
                    }
                },
            },
        }
    }
}

fn run_jump(app: &mut App, layout: &mut Layout, ui: &mut Ui, item: JumpItem, now: Instant) {
    match item {
        JumpItem::Quit => ui.quit = true,
        JumpItem::Computer(n) => select::choose_computer(app, &n),
        JumpItem::RemoveComputer(n) => {
            ui.overlay = Some(Overlay::RemoveComputer(RemoveComputerBox::new(&n)))
        }
        JumpItem::Ticket(id) => {
            select::select_ticket(app, &id);
            layout.focus = if layout.visible(Part::Board) {
                Part::Board
            } else {
                Part::Live
            };
        }
        JumpItem::Project(p) => {
            select::choose_project(app, p);
            layout.focus = if layout.visible(Part::Board) {
                Part::Board
            } else {
                Part::Live
            };
        }
        JumpItem::Command(c) => {
            match c {
                JumpCmd::Hide(p) => {
                    if layout.visible(p) {
                        layout.toggle(p);
                    }
                }
                JumpCmd::Show(p) => {
                    if !layout.visible(p) {
                        layout.toggle(p);
                    }
                }
                JumpCmd::Zoom(p) => {
                    if layout.visible(p) {
                        layout.focus = p;
                        layout.zoom = Some(p);
                    }
                }
                JumpCmd::Unzoom => layout.zoom = None,
                JumpCmd::LayoutReset => layout.reset(),
                JumpCmd::StartServer => super::start_server(app, ui, now),
                JumpCmd::OpenWeb => super::open_web(app, ui, now),
                JumpCmd::Mcp => super::open_mcp(app, ui, now),
                // run by the caller, which can reach the server
                JumpCmd::Act(_) => {}
            }
            super::save_layout(app, layout, ui, now);
        }
    }
}
