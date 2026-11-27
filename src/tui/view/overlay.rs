//! The boxes drawn over the screen: answer box, forms, jump box, search and the key list.

use crate::tui::actions::{AnswerBox, MessageBox, Overlay};
use crate::tui::editor::{Editor, Mode};
use crate::tui::forms::{
    COMPUTER_NOTE, JumpBox, JumpItem, ProjectField, ProjectForm, TicketField, TicketForm,
    context_name, priority_name,
};
use crate::tui::input::{keys, newline_key};
use crate::tui::state::App;
use crate::tui::theme;
use crate::tui::token_box::{TokenBox, TokenState};
use crate::tui::view::{Hint, HitMap};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Clear, Paragraph};

const CURSOR: &str = "▏";

/// Draw an overlay. The MCP panel takes over the whole screen (all but the bottom line) and
/// returns what can be clicked in it; the others are boxes over the board and return nothing.
pub fn draw(f: &mut Frame, app: &App, o: &Overlay) -> HitMap {
    if let Overlay::Mcp(p) = o {
        return super::draw_mcp(f, app, p);
    }
    draw_box(f, app, o);
    HitMap::default()
}

fn draw_box(f: &mut Frame, app: &App, o: &Overlay) {
    let (title, lines) = match o {
        // drawn by `draw_message`, over the live part
        Overlay::Mcp(_) | Overlay::Message(_) => return,
        Overlay::Keys => (
            "keys".to_string(),
            keys(app.shift_enter)
                .iter()
                .map(|(k, d)| {
                    Line::from(vec![
                        Span::styled(format!("{k:<14}"), theme::bold(theme::BRIGHT)),
                        Span::styled((*d).to_string(), theme::text()),
                    ])
                })
                .chain([Line::styled("any key closes", theme::faint())])
                .collect(),
        ),
        Overlay::Search(s) => (
            "search".into(),
            vec![Line::from(vec![
                Span::styled("/ ", theme::faint()),
                Span::styled(format!("{s}{CURSOR}"), theme::text()),
            ])],
        ),
        Overlay::Jump(j) => ("jump".into(), jump_lines(app, j)),
        Overlay::Answer(b) => {
            let mut rest = vec![Line::raw("")];
            rest.extend(editor_lines(&b.editor, true));
            if let Some(e) = &b.error {
                rest.push(Line::styled(e.clone(), theme::fg(theme::FAILED)));
            }
            rest.push(Line::styled(
                format!(
                    "enter sends · {} new line · esc normal mode · esc again closes",
                    newline_key(app.shift_enter)
                ),
                theme::faint(),
            ));
            // The question and choices wrap to the box and get what room the rest leaves.
            let room = (f.area().height.saturating_sub(2) as usize).saturating_sub(rest.len());
            let mut v = question_lines(b, text_w(f.area()), room.max(1));
            v.extend(rest);
            (format!("answer {}", b.ticket), v)
        }
        Overlay::Ticket(t) => (
            match &t.id {
                Some(id) => format!("edit {id}"),
                None => "new ticket".into(),
            },
            ticket_lines(t),
        ),
        Overlay::Project(p) => ("new project".into(), project_lines(p)),
        Overlay::Token(b) => (b.title(), token_lines(b, text_w(f.area()))),
    };
    let area = f.area();
    // the key list has long lines
    let w = if matches!(o, Overlay::Keys) {
        area.width.saturating_sub(4).clamp(1, 96)
    } else {
        box_w(area)
    };
    let h = (lines.len() as u16 + 2).min(area.height.saturating_sub(2).max(1));
    let r = Rect::new(
        area.x + (area.width.saturating_sub(w)) / 2,
        area.y + (area.height.saturating_sub(h)) / 2,
        w.min(area.width),
        h.min(area.height),
    );
    f.render_widget(Clear, r);
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(theme::fg(theme::FRAME_FOCUS))
        .style(theme::text().bg(theme::paint(theme::BG)))
        .title_top(Line::styled(
            format!(" {title} "),
            theme::bold(theme::BRIGHT),
        ));
    let inner = block.inner(r);
    f.render_widget(block, r);
    f.render_widget(Paragraph::new(lines), inner);
}

/// The message box: over the bottom of the live part, as high as its lines, at most half of it.
pub fn draw_message(f: &mut Frame, app: &App, b: &MessageBox, hint: &Hint, live: Rect) {
    let mut lines = vec![message_head(hint)];
    if !b.images.is_empty() {
        let mut chips = vec![];
        for (i, c) in b.images.iter().enumerate() {
            if i > 0 {
                chips.push(Span::raw(" "));
            }
            chips.push(Span::styled(c.label(), theme::bold(theme::YOU)));
        }
        lines.push(Line::from(chips));
    }
    lines.extend(editor_lines(&b.editor, true));
    lines.pop(); // the mode line: esc closes, there is no normal mode to show
    if let Some(e) = &b.error {
        lines.push(Line::styled(e.clone(), theme::fg(theme::FAILED)));
    }
    lines.push(Line::styled(
        format!(
            "enter sends · {} new line · esc closes",
            newline_key(app.shift_enter)
        ),
        theme::faint(),
    ));
    lines.push(Line::styled(
        if b.images.is_empty() {
            IMAGE_HINT
        } else {
            IMAGE_REMOVE_HINT
        },
        theme::faint(),
    ));
    let h = (lines.len() as u16 + 2).min((live.height / 2).max(1));
    let r = Rect::new(
        live.x,
        live.bottom().saturating_sub(h),
        live.width,
        h.min(live.height),
    );
    f.render_widget(Clear, r);
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(theme::fg(theme::FRAME_FOCUS))
        .style(theme::text().bg(theme::paint(theme::BG)))
        .title_top(Line::styled(
            format!(" message {} ", b.ticket),
            theme::bold(theme::BRIGHT),
        ));
    let inner = block.inner(r);
    f.render_widget(block, r);
    // a long text shows its end, where the cursor is
    let skip = (lines.len() as u16).saturating_sub(inner.height);
    f.render_widget(Paragraph::new(lines).scroll((skip, 0)), inner);
}

/// How the message box takes an image.
pub const IMAGE_HINT: &str = "paste or drag in an image path (or type it, then enter) to add it";
/// The same, once it has one.
pub const IMAGE_REMOVE_HINT: &str = "backspace in an empty box removes the last image";

/// The first line of the message box: where the message goes. A running Claude step takes
/// it at once (no choice, no `tab`); with no step running both choices show, the chosen one
/// marked, and `tab` switches them.
fn message_head(hint: &Hint) -> Line<'static> {
    use crate::runner_state::Mode;
    match hint {
        Hint::Running(s) => Line::from(vec![
            Span::styled(s.clone(), theme::bold(theme::YOU)),
            Span::styled(" · goes into the running step", theme::faint()),
        ]),
        Hint::Choose(mode) => {
            let option = |on: bool, text: &str| {
                let (dot, style) = if on {
                    ("●", theme::bold(theme::YOU))
                } else {
                    ("○", theme::faint())
                };
                Span::styled(format!("{dot} {text}"), style)
            };
            Line::from(vec![
                Span::styled("> ", theme::bold(theme::YOU)),
                option(*mode == Mode::FollowUp, "follow-up run"),
                Span::raw("  "),
                option(*mode == Mode::Quick, "type to the session"),
                Span::raw("   "),
                Span::styled("tab", theme::bold(theme::BRIGHT)),
                Span::styled(" switch", theme::faint()),
            ])
        }
        h => Line::styled(h.line(), theme::bold(theme::YOU)),
    }
}

/// Cut `text` into lines of at most `w` characters at spaces; later lines start with `indent`.
fn wrap(text: &str, w: usize, indent: &str) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    let mut line = String::new();
    for word in text.split_whitespace() {
        let fits = line.chars().count() + 1 + word.chars().count() <= w;
        if !line.is_empty() && !fits {
            out.push(std::mem::take(&mut line));
            line.push_str(indent);
            line.push_str(word);
        } else {
            if !line.is_empty() {
                line.push(' ');
            }
            line.push_str(word);
        }
    }
    out.push(line);
    out
}

/// The token dialog: why, the steps, the masked field and the state. The field shows a `•`
/// for each character and never the text.
fn token_lines(b: &TokenBox, w: usize) -> Vec<Line<'static>> {
    let mut v = vec![
        Line::styled(b.why_line(), theme::fg(theme::FAILED)),
        Line::raw(""),
    ];
    for step in b.steps() {
        for l in wrap(&step, w, "   ") {
            v.push(Line::styled(l, theme::text()));
        }
    }
    v.push(Line::raw(""));
    let dots = b.field.dots(w.saturating_sub(9));
    v.push(Line::from(vec![
        Span::styled("token  ", theme::faint()),
        Span::styled(format!("{dots}{CURSOR}"), theme::text()),
    ]));
    match &b.state {
        TokenState::Idle => {}
        TokenState::Checking => v.push(Line::styled("checking the token…", theme::faint())),
        TokenState::Failed(e) => {
            for l in wrap(e, w, "") {
                v.push(Line::styled(l, theme::fg(theme::FAILED)));
            }
        }
    }
    v.push(Line::styled(
        "o opens the page · paste only (typing is off) · backspace clears · enter stores · esc cancels",
        theme::faint(),
    ));
    v
}

fn box_w(area: Rect) -> u16 {
    area.width.saturating_sub(4).clamp(1, 72)
}

/// The width of the text inside the box.
fn text_w(area: Rect) -> usize {
    box_w(area).saturating_sub(2).max(1) as usize
}

/// The question (every line of it wrapped) and the numbered choices, cut to `room` lines.
fn question_lines(b: &AnswerBox, w: usize, room: usize) -> Vec<Line<'static>> {
    let mut v: Vec<Line<'static>> = vec![];
    for para in b.question.lines() {
        let wrapped = theme::wrap(para, w);
        if wrapped.is_empty() {
            v.push(Line::raw(""));
        }
        v.extend(
            wrapped
                .into_iter()
                .map(|l| Line::styled(l, theme::bold(theme::NEEDS_YOU))),
        );
    }
    for (i, c) in b.choices.iter().enumerate() {
        let lead = format!("{} ", i + 1);
        let pad = " ".repeat(lead.chars().count());
        for (k, l) in theme::wrap(c, w.saturating_sub(lead.chars().count()).max(1))
            .into_iter()
            .enumerate()
        {
            let head = if k == 0 { lead.clone() } else { pad.clone() };
            v.push(Line::from(vec![
                Span::styled(head, theme::bold(theme::BRIGHT)),
                Span::styled(l, theme::text()),
            ]));
        }
    }
    if v.len() > room {
        v.truncate(room);
        if let Some(last) = v.last_mut() {
            *last = Line::styled("…", theme::faint());
        }
    }
    v
}

fn editor_lines(e: &Editor, focused: bool) -> Vec<Line<'static>> {
    let (row, col) = e.cursor();
    let mode = if e.mode() == Mode::Insert {
        "INSERT"
    } else {
        "NORMAL"
    };
    let mut v: Vec<Line<'static>> = e
        .lines()
        .iter()
        .enumerate()
        .map(|(i, l)| {
            if focused && i == row {
                let before: String = l.chars().take(col).collect();
                let after: String = l.chars().skip(col).collect();
                Line::styled(format!("{before}{CURSOR}{after}"), theme::text())
            } else {
                Line::styled(l.clone(), theme::text())
            }
        })
        .collect();
    if focused {
        v.push(Line::styled(mode, theme::faint()));
    }
    v
}

fn field(label: &str, value: String, focused: bool) -> Line<'static> {
    let mark = if focused { "> " } else { "  " };
    let shown = if focused {
        format!("{value}{CURSOR}")
    } else {
        value
    };
    Line::from(vec![
        Span::styled(mark, theme::bold(theme::BRIGHT)),
        Span::styled(format!("{label:<12}"), theme::faint()),
        Span::styled(
            shown,
            if focused {
                theme::bright()
            } else {
                theme::text()
            },
        ),
    ])
}

fn ticket_lines(t: &TicketForm) -> Vec<Line<'static>> {
    let mut v = vec![];
    if let Some(top) = &t.top {
        v.push(Line::styled(top.clone(), theme::bold(theme::NEEDS_YOU)));
    }
    let at = |f| t.focus == f;
    v.push(field("title", t.title.clone(), at(TicketField::Title)));
    let mut project = t.project.clone();
    if at(TicketField::Project) {
        let s = t.suggestions();
        if !s.is_empty() && s.len() < t.projects.len() {
            project = format!("{project}  ({})", s.join(", "));
        }
    }
    v.push(field("project", project, at(TicketField::Project)));
    v.push(field(
        "context",
        format!("< {} >", context_name(t.context)),
        at(TicketField::Context),
    ));
    v.push(field("tags", t.tags.clone(), at(TicketField::Tags)));
    v.push(field("description", String::new(), false));
    v.extend(editor_lines(&t.desc, at(TicketField::Description)));
    v.push(field(
        "priority",
        format!("< {} >", priority_name(t.priority)),
        at(TicketField::Priority),
    ));
    if t.id.is_none() {
        v.push(Line::from(vec![
            Span::raw("  "),
            Span::styled(format!("{:<12}", "computer"), theme::faint()),
            Span::styled(COMPUTER_NOTE, theme::faint()),
        ]));
    }
    if let Some(e) = &t.error {
        v.push(Line::styled(e.clone(), theme::fg(theme::FAILED)));
    }
    v.push(Line::styled(
        "tab next field · enter saves · ctrl-s saves · esc cancels",
        theme::faint(),
    ));
    v
}

fn project_lines(p: &ProjectForm) -> Vec<Line<'static>> {
    let at = |f| p.focus == f;
    let mut v = vec![
        field("name", p.name.clone(), at(ProjectField::Name)),
        field(
            "context",
            format!("< {} >", context_name(p.context)),
            at(ProjectField::Context),
        ),
        field(
            "description",
            p.description.clone(),
            at(ProjectField::Description),
        ),
        field("repository", p.repo_url.clone(), at(ProjectField::RepoUrl)),
        field(
            "visibility",
            format!("< {} >", if p.public { "public" } else { "private" }),
            at(ProjectField::Visibility),
        ),
        Line::styled(
            if p.adds_existing() {
                "adds the existing repository"
            } else {
                "creates a new repository (leave repository empty)"
            },
            theme::faint(),
        ),
    ];
    if let Some(e) = &p.error {
        v.push(Line::styled(e.clone(), theme::fg(theme::FAILED)));
    }
    v.push(Line::styled(
        "tab next field · enter saves · esc cancels",
        theme::faint(),
    ));
    v
}

fn jump_lines(app: &App, j: &JumpBox) -> Vec<Line<'static>> {
    let mut v = vec![Line::from(vec![
        Span::styled(": ", theme::faint()),
        Span::styled(format!("{}{CURSOR}", j.query), theme::bright()),
    ])];
    let results = j.results(app);
    if results.is_empty() {
        v.push(Line::styled("nothing found", theme::faint()));
    }
    for (i, (item, label)) in results.into_iter().enumerate() {
        let base = if item == JumpItem::Quit {
            theme::bold(theme::AMBER)
        } else {
            theme::text()
        };
        let style = if i == j.sel {
            base.bg(theme::paint(theme::SELECTION))
        } else {
            base
        };
        v.push(Line::styled(format!("  {label}"), style));
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::actions::{AnswerBox, Overlay};
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    fn screen(o: &Overlay, w: u16, h: u16) -> String {
        let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
        let app = App::new();
        term.draw(|f| {
            draw(f, &app, o);
        })
        .unwrap();
        let b = term.backend().buffer().clone();
        (0..h)
            .map(|y| {
                (0..w)
                    .map(|x| b[(x, y)].symbol().to_string())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn masked_field_never_draws_the_text() {
        use crate::tui::token_box::{Masked, TokenState, TokenWhy};
        let mut field = Masked::default();
        field.paste("tok-test-zq");
        let b = TokenBox {
            project: "proj".into(),
            owner_repo: "acme/widgets".into(),
            link: "https://github.com/x".into(),
            why: TokenWhy::Refused,
            field,
            state: TokenState::Idle,
        };
        let s = screen(&Overlay::Token(b), 100, 30);
        assert!(s.contains("GitHub token for acme/widgets"), "{s}");
        assert!(s.contains("4. paste it here and press enter"), "{s}");
        assert!(s.contains(&"•".repeat(11)), "{s}");
        for c in ['z', 'q', '-'] {
            // the title and the steps hold letters, so look at the field's row alone
            let row = s.lines().find(|l| l.contains('•')).unwrap();
            assert!(!row.contains(c), "{row}");
        }
    }

    #[test]
    fn question_mark_lists_every_key() {
        let s = screen(&Overlay::Keys, 100, 40);
        for (k, d) in crate::tui::input::KEYS {
            assert!(s.contains(k), "missing key {k}");
            assert!(s.contains(d), "missing text {d}");
        }
        assert!(
            s.contains("paste a path") && s.contains("adds the image"),
            "{s}"
        );
    }

    #[test]
    fn forms_show_fields_the_reason_and_the_greyed_computer() {
        let mut f = TicketForm::new_ticket(vec!["proj".into()], Some("proj"));
        f.error = Some("the title is empty".into());
        let s = screen(&Overlay::Ticket(Box::new(f)), 90, 30);
        for w in [
            "new ticket",
            "title",
            "project",
            "context",
            "tags",
            "description",
            "priority",
            "this Mac",
            "any free",
            "the title is empty",
        ] {
            assert!(s.contains(w), "missing {w}");
        }
        let mut t = crate::tui::forms::tests::ticket("T-5", "x", crate::ticket::Status::Backlog);
        t.title = Some("x".into());
        let e = TicketForm::edit(&t, vec![], Some("needs a context".into()));
        let s = screen(&Overlay::Ticket(Box::new(e)), 90, 30);
        assert!(s.contains("edit T-5") && s.contains("needs a context") && !s.contains("any free"));
    }

    #[test]
    fn answer_box_shows_question_choices_and_error() {
        let b = AnswerBox {
            ticket: "T-2".into(),
            question: "which branch?".into(),
            choices: vec!["main".into(), "dev".into()],
            editor: Editor::with_text("hi"),
            error: Some("not waiting".into()),
        };
        let s = screen(&Overlay::Answer(b), 80, 24);
        for w in [
            "answer T-2",
            "which branch?",
            "main",
            "dev",
            "hi",
            "INSERT",
            "not waiting",
        ] {
            assert!(s.contains(w), "missing {w}");
        }
    }

    #[test]
    fn the_message_box_sits_in_the_live_part() {
        let b = MessageBox {
            ticket: "T-1".into(),
            mode: crate::runner_state::Mode::FollowUp,
            target: None,
            label: None,
            editor: Editor::with_text("hi"),
            error: None,
            images: vec![],
        };
        let live = Rect::new(5, 2, 70, 16);
        let mut term = Terminal::new(TestBackend::new(80, 24)).unwrap();
        let app = App::new();
        term.draw(|f| draw_message(f, &app, &b, &Hint::Send("> type to the agent".into()), live))
            .unwrap();
        let buf = term.backend().buffer().clone();
        let mut rows = vec![];
        for y in 0..24 {
            let s: String = (0..80).map(|x| buf[(x, y)].symbol().to_string()).collect();
            if !s.trim().is_empty() {
                rows.push(y);
            }
        }
        assert!(
            rows.iter().all(|y| *y >= live.y && *y < live.bottom()),
            "{rows:?}"
        );
        let all: String = (0..24)
            .map(|y| {
                (0..80)
                    .map(|x| buf[(x, y)].symbol().to_string())
                    .collect::<String>()
            })
            .collect();
        assert!(all.contains(" message T-1 ") && all.contains("hi"));
        assert!(
            all.contains("enter sends · alt-enter new line · esc closes"),
            "{all}"
        );
        assert!(all.contains(IMAGE_HINT), "{all}");
    }

    #[test]
    fn the_message_box_shows_its_images_and_how_to_remove_them() {
        let chip = |n: &str| crate::tui::images::Chip {
            name: n.into(),
            media_type: "image/png",
            data: vec![1],
        };
        let b = MessageBox {
            ticket: "T-1".into(),
            mode: crate::runner_state::Mode::FollowUp,
            target: None,
            label: None,
            editor: Editor::new(),
            error: None,
            images: vec![chip("a.png"), chip("b.png")],
        };
        let live = Rect::new(0, 0, 70, 16);
        let mut term = Terminal::new(TestBackend::new(70, 16)).unwrap();
        let app = App::new();
        term.draw(|f| draw_message(f, &app, &b, &Hint::Send("> type".into()), live))
            .unwrap();
        let buf = term.backend().buffer().clone();
        let all: String = (0..16)
            .map(|y| {
                (0..70)
                    .map(|x| buf[(x, y)].symbol().to_string())
                    .collect::<String>()
            })
            .collect();
        assert!(all.contains("[image: a.png] [image: b.png]"), "{all}");
        assert!(all.contains(IMAGE_REMOVE_HINT), "{all}");
    }

    fn screen_of(app: &App, o: &Overlay, w: u16, h: u16) -> String {
        let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
        term.draw(|f| {
            draw(f, app, o);
        })
        .unwrap();
        let b = term.backend().buffer().clone();
        (0..h)
            .map(|y| {
                (0..w)
                    .map(|x| b[(x, y)].symbol().to_string())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn every_hint_names_only_the_new_line_key_this_terminal_reports() {
        for (shift, want, other) in [
            (false, "alt-enter", "shift-enter"),
            (true, "shift-enter", "alt-enter"),
        ] {
            let mut app = App::new();
            app.shift_enter = shift;
            // the message box
            let b = MessageBox {
                ticket: "T-1".into(),
                mode: crate::runner_state::Mode::FollowUp,
                target: None,
                label: None,
                editor: Editor::with_text("hi"),
                error: None,
                images: vec![],
            };
            let mut term = Terminal::new(TestBackend::new(80, 24)).unwrap();
            let hint = Hint::Send("> type to the agent".into());
            term.draw(|f| draw_message(f, &app, &b, &hint, Rect::new(0, 4, 80, 20)))
                .unwrap();
            let buf = term.backend().buffer().clone();
            let msg: String = (0..24)
                .map(|y| {
                    (0..80)
                        .map(|x| buf[(x, y)].symbol().to_string())
                        .collect::<String>()
                })
                .collect::<Vec<_>>()
                .join("\n");
            // the answer box and the key list
            let answer = AnswerBox {
                ticket: "T-2".into(),
                question: "which branch?".into(),
                choices: vec![],
                editor: Editor::new(),
                error: None,
            };
            let ans = screen_of(&app, &Overlay::Answer(answer), 80, 24);
            let keys = screen_of(&app, &Overlay::Keys, 100, 45);
            let row = format!("{want:<14}new line");
            for (what, s, want) in [
                ("message", &msg, format!("{want} new line")),
                ("answer", &ans, format!("{want} new line")),
                ("keys", &keys, row),
            ] {
                assert!(s.contains(&want), "{what} {shift}:\n{s}");
                assert!(!s.contains(other), "{what} {shift} names {other}:\n{s}");
            }
        }
    }

    fn message_screen(hint: &Hint) -> String {
        let b = MessageBox {
            ticket: "T-1".into(),
            mode: crate::runner_state::Mode::FollowUp,
            target: None,
            label: None,
            editor: Editor::with_text("hi"),
            error: None,
            images: vec![],
        };
        let app = App::new();
        let mut term = Terminal::new(TestBackend::new(80, 24)).unwrap();
        term.draw(|f| draw_message(f, &app, &b, hint, Rect::new(0, 4, 80, 20)))
            .unwrap();
        let buf = term.backend().buffer().clone();
        (0..24)
            .map(|y| {
                (0..80)
                    .map(|x| buf[(x, y)].symbol().to_string())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn the_message_box_says_where_a_message_goes_and_shows_the_choice() {
        use crate::runner_state::Mode;
        // a Claude step runs: no choice, the message goes into it
        let s = message_screen(&Hint::Running("> type to the agent".into()));
        assert!(s.contains("goes into the running step"), "{s}");
        assert!(!s.contains("tab"), "{s}");
        // no step runs: both options, the chosen one marked, and tab
        let s = message_screen(&Hint::Choose(Mode::FollowUp));
        assert!(
            s.contains("● follow-up run  ○ type to the session   tab switch"),
            "{s}"
        );
        let s = message_screen(&Hint::Choose(Mode::Quick));
        assert!(
            s.contains("○ follow-up run  ● type to the session   tab switch"),
            "{s}"
        );
        // a queued message says when it goes in, and offers no tab
        let s = message_screen(&Hint::Send("> queued: goes in after \"tests\"".into()));
        assert!(s.contains("queued: goes in after \"tests\""), "{s}");
        assert!(!s.contains("tab") && !s.contains("running step"), "{s}");
    }

    #[test]
    fn tiny_screens_do_not_panic() {
        for (w, h) in [(1, 1), (5, 3), (20, 4)] {
            screen(&Overlay::Keys, w, h);
            screen(&Overlay::Project(ProjectForm::new()), w, h);
            screen(&Overlay::Search("x".into()), w, h);
        }
    }
}
