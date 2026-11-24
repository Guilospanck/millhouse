//! Keys while an overlay is open.

use super::{Actor, ApiLike, Job, Overlay, Tmux, Ui, select, store};
use crate::tui::editor::EditorOut;
use crate::tui::forms::{FormOut, JumpCmd, JumpItem, JumpOut};
use crate::tui::input::typable;
use crate::tui::layout::{Layout, Part};
use crate::tui::mcp_panel::PanelOut;
use crate::tui::state::App;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use std::time::Instant;

impl<A: ApiLike, T: Tmux> Actor<A, T> {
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
            Overlay::Search(mut s) => match k.code {
                KeyCode::Esc => app.search = None,
                KeyCode::Enter => app.search = Some(s).filter(|s| !s.is_empty()),
                KeyCode::Backspace => {
                    s.pop();
                    ui.overlay = Some(Overlay::Search(s));
                }
                KeyCode::Char(c) if !k.modifiers.contains(KeyModifiers::CONTROL) && typable(c) => {
                    s.push(c);
                    ui.overlay = Some(Overlay::Search(s));
                }
                _ => ui.overlay = Some(Overlay::Search(s)),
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
                JumpOut::Run(item) => run_jump(app, layout, ui, item, now),
            },
            Overlay::Message(mut b) => {
                let line_break = k.code == KeyCode::Enter
                    && k.modifiers
                        .intersects(KeyModifiers::SHIFT | KeyModifiers::ALT);
                if k.code == KeyCode::Esc {
                    return;
                }
                if line_break {
                    b.editor.newline();
                } else if k.code == KeyCode::Enter {
                    let text = b.editor.lines().join("\n");
                    if !crate::live::is_blank(&text) {
                        match self.api.message(&b.ticket, &text).await {
                            Ok(()) => {
                                app.set_flash("message sent", now);
                                return;
                            }
                            Err(e) => b.error = Some(e.message),
                        }
                    }
                } else {
                    b.editor.key(k);
                }
                ui.overlay = Some(Overlay::Message(b));
            }
            Overlay::Answer(mut b) => {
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
                match self.api.answer(&b.ticket, &text).await {
                    Ok(t) => store(app, t),
                    Err(e) => {
                        b.error = Some(e.message);
                        ui.overlay = Some(Overlay::Answer(b));
                    }
                }
            }
            Overlay::Ticket(mut f) => match f.key(k) {
                FormOut::None => ui.overlay = Some(Overlay::Ticket(f)),
                FormOut::Cancel => {}
                FormOut::Submit => {
                    let sent = match &f.id {
                        Some(id) => match f.to_patch() {
                            Ok(p) => Some(self.api.patch(id, &p).await),
                            Err(m) => {
                                f.error = Some(m);
                                None
                            }
                        },
                        None => match f.to_new() {
                            Ok(n) => Some(self.api.create(&n).await),
                            Err(m) => {
                                f.error = Some(m);
                                None
                            }
                        },
                    };
                    match sent {
                        Some(Ok(t)) => {
                            let id = t.id.clone();
                            store(app, t);
                            select::select_ticket(app, &id);
                        }
                        Some(Err(e)) => {
                            f.error = Some(e.message);
                            ui.overlay = Some(Overlay::Ticket(f));
                        }
                        None => ui.overlay = Some(Overlay::Ticket(f)),
                    }
                }
            },
            Overlay::Project(mut f) => match f.key(k) {
                FormOut::None => ui.overlay = Some(Overlay::Project(f)),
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
        JumpItem::Computer(n) => ui.switch = Some(n),
        JumpItem::Ticket(id) => {
            select::select_ticket(app, &id);
            layout.focus = if layout.visible(Part::Board) {
                Part::Board
            } else {
                Part::Live
            };
        }
        JumpItem::Project(p) => {
            app.project = Some(p);
            app.ticket = None;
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
                JumpCmd::LayoutReset => {
                    layout.hidden.clear();
                    layout.zoom = None;
                    layout.focus = Part::Board;
                }
                JumpCmd::StartServer => super::start_server(app, ui, now),
                JumpCmd::Mcp => super::open_mcp(app, ui, now),
            }
            super::save_layout(app, layout, ui, now);
        }
    }
}
