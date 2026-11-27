//! Keys while an overlay is open.

use super::{Actor, ApiLike, Job, MessageBox, Overlay, Tmux, Ui, open_link, select, store};
use crate::images::Sent;
use crate::runner_state::Mode;
use crate::tui::editor::{Editor, EditorOut};
use crate::tui::forms::{FormOut, JumpCmd, JumpItem, JumpOut};
use crate::tui::images;
use crate::tui::input::typable;
use crate::tui::layout::{Layout, Part};
use crate::tui::mcp_panel::PanelOut;
use crate::tui::state::{App, SentMsg};
use crate::tui::token_box::TokenState;
use crate::tui::view::Hint;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use std::time::Instant;

/// What a message did: flash it, and remember a sent or started one until the transcript
/// replays it (a queued or held one shows from the runner's queue instead).
fn sent_message(app: &mut App, b: &MessageBox, text: String, sent: Sent, now: Instant) {
    let flash = match (sent, b.mode) {
        (Sent::Sent, _) => "message sent",
        (Sent::Queued, _) => "message queued",
        (Sent::Held, _) => "held: it will be typed when the agent stops",
        (Sent::Started, Mode::FollowUp) => "follow-up run started",
        (Sent::Started, Mode::Quick) => "message typed into the session",
    };
    app.set_flash(flash, now);
    // the runner's chat (queue, pending start) changed: fetch it now
    app.needs_reload = true;
    if !matches!(sent, Sent::Queued | Sent::Held) {
        app.sent.entry(b.ticket.clone()).or_default().push(SentMsg {
            text,
            at: time::OffsetDateTime::now_utc(),
            images: b.images.iter().map(|c| c.note()).collect(),
        });
    }
}

/// The user's home folder, for a `~/` path.
fn home() -> Option<std::path::PathBuf> {
    std::env::var_os("HOME").map(Into::into)
}

/// At `enter`: when the whole text of the box is paths to image files (typed, or dragged
/// in by a terminal without bracketed paste, which types it), they become images, the
/// text goes, and true is returned (nothing is sent yet). Only then, so a path being
/// typed never turns into an image early.
fn take_typed_images(b: &mut MessageBox) -> bool {
    let text = b.editor.lines().join("\n");
    let Some(paths) = images::image_paths(&text, home().as_deref()) else {
        return false;
    };
    match images::add_chips(&mut b.images, &paths) {
        Ok(()) => {
            b.editor = Editor::new();
            b.error = None;
        }
        Err(e) => b.error = Some(e),
    }
    true
}

/// Text pasted into the message box: paths to image files become images; any other text
/// goes in as typed, its line breaks as new lines.
pub(super) fn paste_into(b: &mut MessageBox, text: &str) {
    if let Some(paths) = images::image_paths(text, home().as_deref()) {
        b.error = images::add_chips(&mut b.images, &paths).err();
        return;
    }
    // A terminal may break lines with CR LF or a lone CR: each is one new line.
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    for c in text.chars() {
        match c {
            '\n' => b.editor.newline(),
            c => {
                b.editor
                    .key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));
            }
        }
    }
}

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
                    open_link(app, ui, &link, cfg!(target_os = "macos"), now);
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
                if k.code == KeyCode::Tab {
                    // follow-up run / type to the session, only where there is a choice
                    if matches!(crate::tui::view::box_hint(app, &b), Hint::Choose(_)) {
                        b.mode = match b.mode {
                            Mode::FollowUp => Mode::Quick,
                            Mode::Quick => Mode::FollowUp,
                        };
                    }
                } else if line_break {
                    b.editor.newline();
                } else if k.code == KeyCode::Enter && take_typed_images(&mut b) {
                    // typed paths became images; the next enter sends
                } else if k.code == KeyCode::Enter {
                    let mut text = b.editor.lines().join("\n");
                    if crate::live::is_blank(&text) {
                        text.clear();
                    }
                    if !text.is_empty() || !b.images.is_empty() {
                        let images: Vec<_> = b.images.iter().map(|c| c.to_api()).collect();
                        match self
                            .api
                            .message(&b.ticket, &text, b.mode, b.target.as_deref(), &images)
                            .await
                        {
                            Ok(sent) => {
                                sent_message(app, &b, text, sent, now);
                                return;
                            }
                            Err(e) => b.error = Some(e.message),
                        }
                    }
                } else if k.code == KeyCode::Backspace
                    && !b.images.is_empty()
                    && b.editor.lines().iter().all(|l| l.is_empty())
                {
                    // backspace in an empty box removes the last image
                    b.images.pop();
                    b.error = None;
                } else {
                    b.editor.key(k);
                }
                ui.overlay = Some(Overlay::Message(b));
            }
            Overlay::Answer(mut b) => {
                // a new line, as in the message box (alt-enter always; shift-enter where
                // the terminal reports it)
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
            app.agent_sel = None;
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
