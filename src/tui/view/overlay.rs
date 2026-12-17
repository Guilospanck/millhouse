//! The boxes drawn over the screen: answer box, forms, jump box, search and the key list.

use crate::projects::RemovalStep;
use crate::tui::actions::{AnswerBox, Overlay};
use crate::tui::claude_token_box::{self, ClaudeTokenBox, ClaudeTokenState};
use crate::tui::computer_box::{
    CompField, CompState, ComputerForm, RemoveCompState, RemoveComputerBox,
};
use crate::tui::contexts_box::{self, ContextsBox, Phase as ContextsPhase};
use crate::tui::editor::{Editor, Mode};
use crate::tui::forms::{
    COMPUTER_NOTE, FORM_HINT_TOOLCHAINS, JumpBox, JumpItem, JumpRow, PICK_HINT, ProjectField,
    ProjectForm, SHOWN, TOOLCHAINS_HELP, TicketField, TicketForm, ToolchainPick, VISIBILITY_NOTE,
    context_name, priority_name, template_help,
};
use crate::tui::image_box::{ImageBox, Phase as ImagePhase, Sty, wrap_line};
use crate::tui::input::{keys, newline_key};
use crate::tui::line_input::{CURSOR, LineInput, width};
use crate::tui::remove_box::{RemoveBox, RemoveState};
use crate::tui::rich::reflow_all;
use crate::tui::state::App;
use crate::tui::theme;
use crate::tui::token_box::{TokenBox, TokenState};
use crate::tui::toolchains_box::{self, Phase as ToolchainsPhase, ToolchainsBox};
use crate::tui::view::HitMap;
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span};
use ratatui::widgets::{
    Block, BorderType, Clear, Paragraph, Scrollbar, ScrollbarOrientation, ScrollbarState,
};
use serde_json::Value;

/// Draw an overlay. The MCP panel takes over the whole screen (all but the bottom line) and
/// returns what can be clicked in it; the others are boxes over the board and return nothing.
pub fn draw(f: &mut Frame, app: &App, o: &Overlay) -> HitMap {
    if let Overlay::Mcp(p) = o {
        return super::draw_mcp(f, app, p);
    }
    if let Overlay::Reader(r) = o {
        draw_reader(f, app, r);
        return HitMap::default();
    }
    draw_box(f, app, o);
    HitMap::default()
}

fn draw_box(f: &mut Frame, app: &App, o: &Overlay) {
    let (title, lines) = match o {
        Overlay::Mcp(_) | Overlay::Reader(_) => return,
        Overlay::PlaybookError {
            project,
            error,
            confirm_discard,
            ..
        } => (
            format!("playbook not saved ({project})"),
            refused_lines(error, *confirm_discard, text_w(f.area())),
        ),
        Overlay::ContextError {
            name,
            error,
            confirm_discard,
            ..
        } => (
            format!("context not saved ({name})"),
            refused_lines(error, *confirm_discard, text_w(f.area())),
        ),
        Overlay::Contexts(b) => ("contexts".to_string(), contexts_lines(b, text_w(f.area()))),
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
                .chain([keys_line("any key closes")])
                .collect(),
        ),
        Overlay::Search(s) => (
            "search".into(),
            vec![Line::from(vec![
                Span::styled("/ ", theme::faint()),
                Span::styled(s.window(text_w(f.area()).saturating_sub(2)), theme::text()),
            ])],
        ),
        Overlay::Jump(j) => ("jump".into(), jump_lines(app, j, text_w(f.area()))),
        Overlay::Answer(b) => {
            let mut rest = vec![Line::raw("")];
            rest.extend(editor_lines(&b.editor, true));
            if let Some(e) = &b.error {
                rest.push(Line::styled(e.clone(), theme::fg(theme::FAILED)));
            }
            if b.sending {
                rest.push(Line::styled("sending…", theme::faint()));
            }
            rest.push(keys_line(&format!(
                "enter sends · {} new line · esc normal mode · esc again closes",
                newline_key(app.shift_enter)
            )));
            // The question and choices wrap to the box and get what room the rest leaves.
            let rest = reflow_all(rest, text_w(f.area()));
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
        Overlay::Project(p) => match &p.picker {
            Some(k) => (
                "new project · toolchains".into(),
                pick_lines(k, text_w(f.area())),
            ),
            None => ("new project".into(), project_lines(p, text_w(f.area()))),
        },
        Overlay::Computer(c) => (
            if c.guide.is_some() {
                "add computer · ssh setup".into()
            } else {
                "add computer".into()
            },
            computer_lines(
                c,
                if c.guide.is_some() {
                    guide_w(f.area())
                } else {
                    text_w(f.area())
                },
                f.area().height.saturating_sub(4) as usize,
            ),
        ),
        Overlay::RemoveComputer(b) => (
            format!("remove {}", b.name),
            remove_computer_lines(b, text_w(f.area())),
        ),
        Overlay::Token(b) => (b.title(), token_lines(b, text_w(f.area()))),
        Overlay::ClaudeToken(b) => (
            "Claude token for agents".into(),
            claude_token_lines(b, app, text_w(f.area())),
        ),
        Overlay::Toolchains(b) => (
            format!("toolchains of {}", b.project),
            toolchains_lines(b, text_w(f.area())),
        ),
        Overlay::Image(b) => (
            b.title(),
            image_lines(
                b,
                image_text_w(f.area()),
                f.area().height.saturating_sub(4) as usize,
            ),
        ),
        Overlay::Remove(b) => (
            format!("remove {}", b.project),
            remove_lines(
                b,
                app,
                text_w(f.area()),
                f.area().height.saturating_sub(4) as usize,
            ),
        ),
    };
    let area = f.area();
    // A line wider than the box is broken into rows, never cut (the key list and the jump
    // box's rows are shortened with a `…` instead).
    let lines = if matches!(o, Overlay::Keys | Overlay::Jump(_) | Overlay::Image(_)) {
        lines
    } else {
        reflow_all(lines, text_w(area))
    };
    // the key list has long lines
    let w = if matches!(o, Overlay::Keys | Overlay::Image(_)) {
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
    let block = match o {
        // one column of air inside the frame (the text is wrapped to `image_text_w`)
        Overlay::Image(_) => block.padding(ratatui::widgets::Padding::horizontal(1)),
        Overlay::Jump(j) => {
            let (up, down) = jump_more(app, j);
            let mut b = block;
            if up {
                b = b.title_top(Line::styled(" ↑ more ", theme::faint()).right_aligned());
            }
            if down {
                b = b.title_bottom(Line::styled(" ↓ more ", theme::faint()).right_aligned());
            }
            b
        }
        _ => block,
    };
    let inner = block.inner(r);
    f.render_widget(block, r);
    f.render_widget(Paragraph::new(lines), inner);
    if let Overlay::Computer(c) = o
        && let Some(at) = c.guide
    {
        let room = area.height.saturating_sub(4) as usize;
        let (_, s) = guide_lines(at, guide_w(area), room);
        if s.total > s.window {
            // beside the guide's rows, not its key hint
            let bar_area = Rect::new(inner.x, inner.y, inner.width, s.window as u16);
            let bar = Scrollbar::new(ScrollbarOrientation::VerticalRight)
                .begin_symbol(None)
                .end_symbol(None)
                .track_symbol(Some("│"))
                .track_style(theme::fg(theme::FRAME))
                .thumb_symbol("┃")
                .thumb_style(theme::fg(theme::TEXT));
            let mut state = ScrollbarState::new(s.max)
                .viewport_content_length(s.window)
                .position(s.start);
            f.render_stateful_widget(bar, bar_area, &mut state);
        }
    }
}

/// The reader's hint row.
pub const READER_HINT: &str = "j/k scroll · g/G top/end · / search · n/N next/prev · esc close";

/// The transcript reader: the whole screen, the title on top, the hint row at the bottom.
pub fn draw_reader(f: &mut Frame, app: &App, r: &crate::tui::reader::Reader) {
    let area = f.area();
    f.render_widget(
        Block::new().style(theme::text().bg(theme::paint(theme::BG))),
        area,
    );
    if area.width == 0 || area.height < 3 {
        return;
    }
    let w = area.width as usize;
    f.render_widget(
        Paragraph::new(Line::styled(
            theme::truncate(&r.title, w),
            theme::bold(theme::BRIGHT),
        )),
        Rect::new(area.x, area.y, area.width, 1),
    );
    let body = Rect::new(area.x, area.y + 1, area.width, area.height - 2);
    let rows = r.frame(app, w, body.height as usize).rows;
    f.render_widget(Paragraph::new(rows), body);
    let foot = match &r.typing {
        Some(t) => Line::from(vec![
            Span::styled("/ ", theme::faint()),
            Span::styled(t.window(w.saturating_sub(2)), theme::text()),
        ]),
        None => {
            let mut spans = vec![];
            if !r.query.is_empty() {
                let n = r.found.get();
                let at = r.rank.get().map_or(String::new(), |k| format!("{k}/"));
                spans.push(Span::styled(
                    format!("/{} · {at}{n}   ", r.query),
                    theme::fg(theme::AMBER),
                ));
            }
            spans.push(Span::styled(READER_HINT, theme::faint()));
            Line::from(spans)
        }
    };
    f.render_widget(
        Paragraph::new(foot),
        Rect::new(area.x, area.bottom() - 1, area.width, 1),
    );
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

/// `wrap`, but never splits a word that fits on a full row (a URL): such a word goes on a row
/// of its own, without the indent if it needs the room. Only a word longer than `w` is cut.
fn wrap_hard(text: &str, w: usize, indent: &str) -> Vec<String> {
    let w = w.max(1);
    let mut rows: Vec<String> = vec![];
    let mut cur = String::new();
    let mut started = false;
    for word in text.split_whitespace() {
        let len = word.chars().count();
        if started && cur.chars().count() + 1 + len <= w {
            cur.push(' ');
            cur.push_str(word);
            continue;
        }
        if started {
            rows.push(std::mem::take(&mut cur));
        }
        if len > w {
            let cs: Vec<char> = word.chars().collect();
            let mut chunks = cs.chunks(w);
            let last = chunks.next_back().map(|c| c.iter().collect::<String>());
            rows.extend(chunks.map(|c| c.iter().collect::<String>()));
            cur = last.unwrap_or_default();
        } else {
            let pre = if rows.is_empty() { "" } else { indent };
            cur = if pre.chars().count() + len <= w {
                format!("{pre}{word}")
            } else {
                word.to_string()
            };
        }
        started = true;
    }
    if started || rows.is_empty() {
        rows.push(cur);
    }
    rows
}

/// The remove-project popup: what goes, what stays, and the prompt or the progress. Every
/// line wraps to `w`; when the box has only `room` lines, the deletes and keeps are cut
/// (with a `…` row) so the prompt or the progress at the bottom stays in view.
fn remove_lines(b: &RemoveBox, app: &App, w: usize, room: usize) -> Vec<Line<'static>> {
    let mut v = Vec::new();
    if let Some(u) = &b.unfinished {
        for l in wrap_hard(u, w, "") {
            v.push(Line::styled(l, theme::fg(theme::FAILED)));
        }
    }
    for (head, items) in [("deletes:", &b.deletes), ("keeps:", &b.keeps)] {
        v.push(Line::styled(head, theme::text()));
        for l in items {
            for row in wrap_hard(&format!("- {l}"), w.saturating_sub(2).max(1), "  ") {
                v.push(Line::styled(format!("  {row}"), theme::text()));
            }
        }
    }
    let mut tail = remove_tail(b, app, w);
    let keep = room.saturating_sub(tail.len());
    if v.len() > keep {
        v.truncate(keep.saturating_sub(1));
        if keep > 0 {
            v.push(Line::styled("  …", theme::faint()));
        }
    }
    v.append(&mut tail);
    v
}

/// The bottom of the remove popup: a blank row, then the prompt or the progress or the failure.
fn remove_tail(b: &RemoveBox, app: &App, w: usize) -> Vec<Line<'static>> {
    let mut v = Vec::new();
    v.push(Line::raw(""));
    match &b.state {
        RemoveState::Asking => {
            let style = if b.wrong {
                theme::fg(theme::FAILED)
            } else {
                theme::text()
            };
            let prompt = format!("type {} to remove it: {}", b.project, b.typed.with_cursor());
            for l in wrap_hard(&prompt, w, "") {
                v.push(Line::styled(l, style));
            }
            v.push(keys_line(b.hint()));
        }
        RemoveState::Removing => {
            let steps = [
                RemovalStep::StopRuns,
                RemovalStep::Sandbox,
                RemovalStep::Secret,
                RemovalStep::Files,
            ];
            let at = app
                .projects
                .iter()
                .find(|p| p.get("name").and_then(Value::as_str) == Some(b.project.as_str()))
                .and_then(|p| p.get("removing")?.get("step").cloned())
                .and_then(|s| serde_json::from_value::<RemovalStep>(s).ok())
                .unwrap_or(RemovalStep::StopRuns);
            let now = steps.iter().position(|s| *s == at).unwrap_or(0);
            for (i, s) in steps.iter().enumerate() {
                let (mark, style) = match i.cmp(&now) {
                    std::cmp::Ordering::Less => ("✓", theme::fg(theme::DONE)),
                    std::cmp::Ordering::Equal => ("…", theme::text()),
                    std::cmp::Ordering::Greater => (" ", theme::faint()),
                };
                v.push(Line::styled(format!("{mark} {}", s.label()), style));
            }
            v.push(keys_line("esc closes; the removal goes on"));
        }
        RemoveState::Failed(m) => {
            for l in wrap_hard(m, w, "") {
                v.push(Line::styled(l, theme::fg(theme::FAILED)));
            }
            v.push(keys_line("any key closes"));
        }
    }
    v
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
    // the link itself, so it can be selected by hand (`c` copies all of it)
    v.push(Line::styled(theme::ellipsize(&b.link, w), theme::faint()));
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
    v.push(keys_line(&b.hint()));
    v
}

/// The Claude token box: the provider, its state, reason and time of the last check, how
/// to get a token, the masked field (this Mac's board only) and the box's state.
fn claude_token_lines(b: &ClaudeTokenBox, app: &App, w: usize) -> Vec<Line<'static>> {
    let state = b.state_word(app);
    let style = match state.as_str() {
        "ok" => theme::fg(theme::DONE),
        "bad" => theme::fg(theme::FAILED),
        _ => theme::faint(),
    };
    let mut head = vec![
        Span::styled(format!("{}  ", b.provider), theme::text()),
        Span::styled(state, style),
    ];
    if let Some(t) = b
        .checked_at(app)
        .and_then(|t| crate::tui::view::feed_hhmm(&t))
    {
        head.push(Span::styled(format!(" · checked {t}"), theme::faint()));
    }
    let mut v = vec![Line::from(head)];
    if let Some(r) = b.reason(app) {
        for l in wrap(&r, w, "") {
            v.push(Line::styled(l, theme::faint()));
        }
    }
    v.push(Line::raw(""));
    let how = if b.local() {
        claude_token_box::HOW.to_string()
    } else {
        b.elsewhere()
    };
    for l in wrap(&how, w, "") {
        v.push(Line::styled(l, theme::text()));
    }
    if b.local() {
        v.push(Line::raw(""));
        let dots = b.field.dots(w.saturating_sub(9));
        v.push(Line::from(vec![
            Span::styled("token  ", theme::faint()),
            Span::styled(format!("{dots}{CURSOR}"), theme::text()),
        ]));
    }
    match &b.state {
        ClaudeTokenState::Idle => {}
        ClaudeTokenState::Checking => {
            v.push(Line::styled(claude_token_box::CHECKING, theme::faint()))
        }
        ClaudeTokenState::Done(t) => {
            for l in wrap(t, w, "") {
                v.push(Line::styled(l, theme::fg(theme::DONE)));
            }
        }
        ClaudeTokenState::Failed(e) | ClaudeTokenState::Unchecked(e) => {
            for l in wrap(e, w, "") {
                v.push(Line::styled(l, theme::fg(theme::FAILED)));
            }
        }
    }
    v.push(keys_line(&b.hint()));
    v
}

/// The width of the image box's text: its box (up to 96 columns) less the frame and a column
/// of air on each side.
fn image_text_w(area: Rect) -> usize {
    area.width
        .saturating_sub(4)
        .clamp(1, 96)
        .saturating_sub(4)
        .max(1) as usize
}

/// How a piece of the image box's text is drawn.
fn image_style(s: Sty) -> ratatui::style::Style {
    match s {
        Sty::Text => theme::text(),
        Sty::Bright => theme::bold(theme::BRIGHT),
        Sty::Faint => theme::faint(),
        Sty::Failed => theme::fg(theme::FAILED),
        Sty::Keyword => theme::bold(theme::YOU),
        Sty::Str => theme::fg(theme::CODE),
    }
}

/// The image box: the box's text, wrapped, from `b.scroll` on, as many rows as `room` leaves
/// after the error, the progress and the key line, which always show.
fn image_lines(b: &ImageBox, w: usize, room: usize) -> Vec<Line<'static>> {
    let mut foot: Vec<Line<'static>> = Vec::new();
    if let Some(e) = &b.error {
        foot.extend(rows(e, w, "", theme::fg(theme::FAILED)));
    }
    match &b.phase {
        ImagePhase::Choosing => foot.extend(keys_lines(&b.hint(), w)),
        ImagePhase::Armed { .. } => {
            for l in b.armed_lines() {
                let style = if l.starts_with("> ") {
                    theme::text()
                } else {
                    theme::fg(theme::FAILED)
                };
                foot.extend(rows(&l, w, "  ", style));
            }
            foot.extend(keys_lines(&b.hint(), w));
        }
        ImagePhase::Sending(a) => foot.push(Line::styled(format!("sending {a}…"), theme::faint())),
        ImagePhase::Sent(lines) => {
            for l in lines {
                for row in wrap_hard(l, w, "  ") {
                    foot.push(Line::styled(row, theme::text()));
                }
            }
            foot.push(keys_line("any key closes"));
        }
    }
    let body: Vec<Line<'static>> = b
        .body()
        .iter()
        .flat_map(|l| wrap_line(l, w))
        .map(|row| {
            Line::from(
                row.into_iter()
                    .map(|(s, t)| Span::styled(t, image_style(s)))
                    .collect::<Vec<_>>(),
            )
        })
        .collect();
    // a blank row sets the keys apart
    let room = room.saturating_sub(foot.len() + 1).max(1);
    let top = b.scroll.min(body.len().saturating_sub(room));
    let mut v: Vec<Line<'static>> = body.into_iter().skip(top).take(room).collect();
    v.push(Line::raw(""));
    v.extend(foot);
    v
}

/// What a refused save shows: the reason (the toml crate's shape has the location first and
/// the cause last) and the keys.
fn refused_lines(error: &str, confirm_discard: bool, w: usize) -> Vec<Line<'static>> {
    let mut shown: Vec<String> = Vec::new();
    let mut it = error
        .lines()
        .map(crate::tui::actions::clean)
        .filter(|l| !l.is_empty());
    if let Some(first) = it.next() {
        shown.push(first);
    }
    if let Some(last) = it.next_back() {
        shown.push(last);
    }
    let mut v: Vec<Line<'static>> = shown
        .iter()
        .flat_map(|l| wrap(l, w, ""))
        .map(|l| Line::styled(l, theme::fg(theme::FAILED)))
        .collect();
    v.push(Line::raw(""));
    v.push(keys_line(if confirm_discard {
        "discard your edits? y/n"
    } else {
        "enter/r reopen the editor  d discard  esc discard…"
    }));
    v
}

/// The contexts view: the list (a line per context), or the details of the selected one
/// (a row per setting), then the keys that work now (or the add field, or the removal
/// question).
fn contexts_lines(b: &ContextsBox, w: usize) -> Vec<Line<'static>> {
    let mut v = Vec::new();
    faint_wrapped(&mut v, contexts_box::TITLE_NOTE, w);
    v.push(Line::raw(""));
    match b.selected().filter(|_| b.details) {
        Some(r) => context_details(&mut v, b, r, w),
        None => {
            for (i, r) in b.rows.iter().enumerate() {
                v.push(context_row(r, i == b.cursor, w));
            }
            if b.rows.is_empty() {
                v.push(Line::styled("no contexts in the config", theme::faint()));
            }
        }
    }
    if let Some(m) = &b.message {
        v.push(Line::raw(""));
        v.extend(rows(m, w, "", theme::fg(theme::NEEDS_YOU)));
    }
    v.push(Line::raw(""));
    match &b.phase {
        ContextsPhase::Adding { name, field } => {
            v.push(Line::from(vec![
                Span::styled("clone URL for the new ", theme::faint()),
                Span::styled(name.clone(), theme::context_style(name)),
                Span::styled(" context", theme::faint()),
            ]));
            v.push(Line::from(vec![
                Span::styled("url  ", theme::faint()),
                Span::styled(field.window(w.saturating_sub(5)), theme::text()),
            ]));
            v.extend(keys_lines(&b.hint(), w));
        }
        ContextsPhase::ConfirmRemove(name) => v.extend(rows(
            &format!("remove [contexts.{name}] from config.toml? y/n"),
            w,
            "",
            theme::fg(theme::NEEDS_YOU),
        )),
        ContextsPhase::Waiting(t) => v.push(Line::styled(t.clone(), theme::faint())),
        _ => v.extend(keys_lines(&b.hint(), w)),
    }
    v
}

/// One line of the contexts list: the marker column, the name in its colour, then the
/// faint "used by" words, which are the only part cut (with a `…`) when the line is too wide.
fn context_row(r: &contexts_box::Row, at: bool, w: usize) -> Line<'static> {
    theme::fit_line(
        Line::from(vec![
            Span::styled(if at { "> " } else { "  " }, theme::bold(theme::BRIGHT)),
            Span::styled(r.name.clone(), theme::context_style(&r.name)),
            Span::styled(format!("  {}", r.used_short()), theme::faint()),
        ]),
        w,
    )
}

/// The rows of one context: name, its settings (the cursor on an editable one, which is
/// typed in place while editing), the projects using it and the file.
fn context_details(v: &mut Vec<Line<'static>>, b: &ContextsBox, r: &contexts_box::Row, w: usize) {
    const LABEL: usize = 14;
    let room = w.saturating_sub(2 + LABEL).max(8);
    let row = |v: &mut Vec<Line<'static>>, mark: &str, label: &str, value: &str, style| {
        for (i, l) in wrap_hard(value, room, "").into_iter().enumerate() {
            let (m, lab) = if i == 0 {
                (mark, format!("{label:<LABEL$}"))
            } else {
                ("  ", " ".repeat(LABEL))
            };
            v.push(Line::from(vec![
                Span::styled(m.to_string(), theme::bold(theme::BRIGHT)),
                Span::styled(lab, theme::faint()),
                Span::styled(l, style),
            ]));
        }
    };
    row(v, "  ", "name", &r.name, theme::context_style(&r.name));
    for (i, (_, label, help)) in contexts_box::FIELDS.iter().enumerate() {
        let at = i == b.field;
        match &b.phase {
            ContextsPhase::Editing { input, error } if at => {
                v.push(Line::from(vec![
                    Span::styled("> ", theme::bold(theme::BRIGHT)),
                    Span::styled(format!("{label:<LABEL$}"), theme::faint()),
                    Span::styled(input.window(room), theme::bright()),
                ]));
                if let Some(e) = error {
                    for l in wrap_hard(e, room, "") {
                        v.push(Line::styled(
                            format!("{}{l}", " ".repeat(2 + LABEL)),
                            theme::fg(theme::NEEDS_YOU),
                        ));
                    }
                }
                for l in wrap_hard(help, room, "") {
                    v.push(Line::styled(
                        format!("{}{l}", " ".repeat(2 + LABEL)),
                        theme::faint(),
                    ));
                }
            }
            _ => row(
                v,
                if at { "> " } else { "  " },
                label,
                &r.shown(i),
                if at { theme::bright() } else { theme::text() },
            ),
        }
    }
    row(v, "  ", "used by", &r.used_by(), theme::faint());
    row(v, "  ", "saved in", &b.config_path, theme::faint());
    v.push(Line::raw(""));
    faint_wrapped(v, contexts_box::APPLIES_NOW, w);
    faint_wrapped(v, contexts_box::APPLIES_KEEP, w);
}

/// The toolchains box: a row per catalog entry, the images, then what the keys do (or what
/// a save does, once it is saved).
fn toolchains_lines(b: &ToolchainsBox, w: usize) -> Vec<Line<'static>> {
    let mut v = Vec::new();
    for (i, r) in b.rows.iter().enumerate() {
        let at = i == b.cursor && matches!(b.phase, ToolchainsPhase::Editing);
        let text = format!(
            "{} {}",
            if at { ">" } else { " " },
            toolchains_box::row_text(r)
        );
        let style = if at {
            theme::bold(theme::BRIGHT)
        } else {
            theme::text()
        };
        for l in wrap_hard(&text, w, "    ") {
            v.push(Line::styled(l, style));
        }
    }
    v.push(Line::raw(""));
    let image = b.image.as_deref().unwrap_or("the context's");
    v.push(Line::styled(format!("image: {image}"), theme::faint()));
    if let (Some(own), Some(ctx)) = (&b.image, &b.context_image) {
        v.push(Line::styled(
            format!("context image: {ctx} (hidden by the project's: {own})"),
            theme::faint(),
        ));
    } else if let Some(ctx) = &b.context_image {
        v.push(Line::styled(
            format!("context image: {ctx}"),
            theme::faint(),
        ));
    }
    if let Some(n) = &b.note {
        v.extend(rows(n, w, "", theme::fg(theme::NEEDS_YOU)));
    }
    if let Some(e) = &b.error {
        v.extend(rows(e, w, "", theme::fg(theme::FAILED)));
    }
    match &b.phase {
        ToolchainsPhase::Editing => v.push(keys_line(toolchains_box::HINT)),
        ToolchainsPhase::Saving => v.push(Line::styled("saving…", theme::faint())),
        ToolchainsPhase::Saved(lines) => {
            v.push(Line::styled("saved:", theme::text()));
            for l in lines {
                for row in wrap_hard(&format!("- {l}"), w.saturating_sub(2).max(1), "  ") {
                    v.push(Line::styled(format!("  {row}"), theme::text()));
                }
            }
            v.push(keys_line("b new image · any other key closes"));
        }
    }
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
    let shown = if focused {
        format!("{value}{CURSOR}")
    } else {
        value
    };
    field_shown(label, shown, focused)
}

/// A text field: the value with the cursor at its place while focused (a long value is
/// wrapped by the box, so the cursor is always in sight).
fn text_field(label: &str, value: &LineInput, focused: bool) -> Line<'static> {
    let shown = if focused {
        value.with_cursor()
    } else {
        value.to_string()
    };
    field_shown(label, shown, focused)
}

fn field_shown(label: &str, shown: String, focused: bool) -> Line<'static> {
    let mark = if focused { "> " } else { "  " };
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
    v.push(text_field("title", &t.title, at(TicketField::Title)));
    let mut project = if at(TicketField::Project) {
        t.project.with_cursor()
    } else {
        t.project.to_string()
    };
    if at(TicketField::Project) {
        let s = t.suggestions();
        if !s.is_empty() && s.len() < t.projects.len() {
            project = format!("{project}  ({})", s.join(", "));
        }
    }
    v.push(field_shown("project", project, at(TicketField::Project)));
    v.push(text_field("tags", &t.tags, at(TicketField::Tags)));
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
    if t.sending {
        v.push(Line::styled("sending…", theme::faint()));
    }
    v.push(keys_line(
        "tab next field · enter saves · ctrl-s saves · esc cancels",
    ));
    v
}

/// `text` in rows of at most `w` columns in `style`: a text with line breaks or commands in
/// backticks (a hint) through `rich`, any other wrapped at spaces with `indent` under the first row.
fn rows(text: &str, w: usize, indent: &str, style: ratatui::style::Style) -> Vec<Line<'static>> {
    if text.contains('`') || text.contains('\n') {
        crate::tui::rich::lines(text, w, style)
    } else {
        wrap_hard(text, w, indent)
            .into_iter()
            .map(|l| Line::styled(l, style))
            .collect()
    }
}

/// Grey help text wrapped to the box's width, never cut.
fn faint_wrapped(v: &mut Vec<Line<'static>>, text: &str, w: usize) {
    for l in wrap_hard(text, w, "") {
        v.push(Line::styled(l, theme::faint()));
    }
}

fn project_lines(p: &ProjectForm, w: usize) -> Vec<Line<'static>> {
    let at = |f| p.focus == f;
    let mut v = vec![];
    if p.computers.len() > 1 {
        v.push(field(
            "computer",
            format!("< {} >", p.computer),
            at(ProjectField::Computer),
        ));
    } else {
        // the only computer there is: plain text, nothing to choose
        v.push(field_shown("computer", p.computer.clone(), false));
    }
    v.extend([
        text_field("name", &p.name, at(ProjectField::Name)),
        field(
            "context",
            format!("< {} >", context_name(p.context)),
            at(ProjectField::Context),
        ),
    ]);
    if let (true, Some(k)) = (p.needs_template(), &p.known) {
        v.push(text_field(
            "clone url",
            &p.template,
            at(ProjectField::Template),
        ));
        faint_wrapped(
            &mut v,
            &template_help(context_name(p.context), &k.config_path),
            w,
        );
    }
    v.push(text_field(
        "description",
        &p.description,
        at(ProjectField::Description),
    ));
    v.push(text_field(
        "repository",
        &p.repo_url,
        at(ProjectField::RepoUrl),
    ));
    if p.adds_existing() {
        faint_wrapped(&mut v, VISIBILITY_NOTE, w);
    } else {
        v.push(field(
            "visibility",
            format!("< {} >", if p.public { "public" } else { "private" }),
            at(ProjectField::Visibility),
        ));
    }
    v.push(field_shown(
        "toolchains",
        p.toolchains_text(),
        at(ProjectField::Toolchains),
    ));
    if at(ProjectField::Toolchains) {
        faint_wrapped(&mut v, TOOLCHAINS_HELP, w);
    }
    faint_wrapped(
        &mut v,
        if p.adds_existing() {
            "adds the existing repository"
        } else {
            "creates a new repository (leave repository empty)"
        },
        w,
    );
    if let Some(e) = &p.error {
        for l in wrap_hard(e, w, "") {
            v.push(Line::styled(l, theme::fg(theme::FAILED)));
        }
    }
    v.extend(keys_lines(
        if at(ProjectField::Toolchains) {
            FORM_HINT_TOOLCHAINS
        } else {
            "tab next field · enter saves · esc cancels"
        },
        w,
    ));
    v
}

/// The toolchains checklist of the new project form: `[x] go` / `[ ] zig`.
fn pick_lines(k: &ToolchainPick, w: usize) -> Vec<Line<'static>> {
    let mut v: Vec<Line<'static>> = k
        .rows
        .iter()
        .enumerate()
        .map(|(i, (id, on))| {
            let at = i == k.cursor;
            Line::styled(
                format!(
                    "{} [{}] {id}",
                    if at { ">" } else { " " },
                    if *on { "x" } else { " " }
                ),
                if at {
                    theme::bold(theme::BRIGHT)
                } else {
                    theme::text()
                },
            )
        })
        .collect();
    v.push(Line::raw(""));
    v.extend(keys_lines(PICK_HINT, w));
    v
}

/// The add computer form: its fields, then while it checks a note, and after the check
/// each step, what to do on that computer, and the keys that go on. With the ssh guide
/// open, the guide instead, scrolled to fit `room` lines.
fn computer_lines(c: &ComputerForm, w: usize, room: usize) -> Vec<Line<'static>> {
    if let Some(at) = c.guide {
        let (v, scroll) = guide_lines(at, w, room);
        c.guide_max.set(scroll.max);
        return v;
    }
    let editing = c.state == CompState::Editing;
    let at = |f| editing && c.focus == f;
    // Each field is an input box (a shaded row with a hint in it while empty, the same
    // hints as the web page's), set apart from the help text below by a rule.
    let mut v = vec![
        input("name", &c.name, "mini", at(CompField::Name), w),
        input("ssh", &c.ssh, "me@mini.local", at(CompField::Ssh), w),
    ];
    for l in wrap_hard(&format!("  {PROGRAMS_NOTE}"), w, "  ") {
        v.push(Line::styled(l, theme::faint()));
    }
    for (label, value, field) in [
        ("millhouse", &c.millhouse, CompField::Millhouse),
        ("osh", &c.osh, CompField::Osh),
        ("claude", &c.claude, CompField::Claude),
    ] {
        v.push(input(label, value, PROGRAM_HINT, at(field), w));
    }
    v.push(Line::styled("─".repeat(w), theme::fg(theme::FRAME)));
    let wrapped = |v: &mut Vec<Line<'static>>, text: &str, style| {
        for l in wrap_hard(text, w, "") {
            v.push(Line::styled(l, style));
        }
    };
    match &c.state {
        CompState::Editing => {
            wrapped(
                &mut v,
                "ssh: user@host or a Host of ~/.ssh/config, with a key.",
                theme::faint(),
            );
            if let Some(e) = &c.error {
                wrapped(&mut v, e, theme::fg(theme::FAILED));
            }
            v.push(keys_line(
                "tab next field · ←/→ move · enter checks and adds · esc cancels",
            ));
            v.push(keys_line(GUIDE_HINT));
        }
        CompState::Checking => {
            v.push(Line::raw(""));
            v.push(Line::styled("checking over ssh...", theme::text()));
            v.push(keys_line("esc closes (the answer is flashed)"));
        }
        CompState::Checked { check, saved } => {
            v.push(Line::raw(""));
            for s in &check.steps {
                let (mark, style) = match s.ok {
                    Some(true) => ("✓", theme::fg(theme::DONE)),
                    Some(false) => ("✗", theme::fg(theme::FAILED)),
                    None => ("·", theme::faint()),
                };
                wrapped(&mut v, &format!("{mark} {}", s.text), style);
            }
            if let Some(a) = &check.advice {
                v.push(Line::raw(""));
                wrapped(&mut v, a, theme::text());
            }
            v.push(Line::raw(""));
            if *saved {
                v.push(Line::styled(
                    if check.ok {
                        "saved"
                    } else {
                        "saved, although the check failed"
                    },
                    theme::bold(theme::BRIGHT),
                ));
                v.push(keys_line("enter shows its board · esc closes"));
            } else {
                v.push(Line::styled(
                    "not saved: the check failed",
                    theme::fg(theme::FAILED),
                ));
                v.push(keys_line(
                    "a saves anyway · r checks again · e edits · esc closes",
                ));
            }
            // the ssh guide helps with a failed check, not after a good one
            if !check.ok {
                v.push(keys_line(GUIDE_HINT));
            }
        }
    }
    v
}

const GUIDE_HINT: &str = "ctrl-g shows how to set up ssh";

/// A line of key hints (`tab next field · enter saves · esc cancels`) drawn like the
/// bottom line: each part's key in bold white, the rest faint. A part that does not
/// start with a key (`paste only (typing is off)`) stays faint.
/// `keys_line`, broken between the ` · ` parts into rows of at most `w` characters.
fn keys_lines(text: &str, w: usize) -> Vec<Line<'static>> {
    let mut rows: Vec<String> = vec![];
    for part in text.split(" · ") {
        match rows.last_mut() {
            Some(r) if r.chars().count() + 3 + part.chars().count() <= w => {
                r.push_str(" · ");
                r.push_str(part);
            }
            _ => rows.push(part.to_string()),
        }
    }
    rows.iter().map(|r| keys_line(r)).collect()
}

fn keys_line(text: &str) -> Line<'static> {
    let mut spans = vec![];
    for (i, part) in text.split(" · ").enumerate() {
        if i > 0 {
            spans.push(Span::styled(" · ", theme::faint()));
        }
        // the old discard line parts its keys with two spaces
        for (j, chunk) in part.split("  ").enumerate() {
            if j > 0 {
                spans.push(Span::styled("  ", theme::faint()));
            }
            let (key, rest) = split_key(chunk);
            if !key.is_empty() {
                spans.push(Span::styled(key.to_string(), theme::bold(theme::BRIGHT)));
            }
            if !rest.is_empty() {
                spans.push(Span::styled(rest.to_string(), theme::faint()));
            }
        }
    }
    Line::from(spans)
}

/// A hint part's leading key (`esc`, `ctrl-g`, `j/k`, `esc or ctrl-g`, `any key`) and
/// the rest; no key gives an empty key.
fn split_key(part: &str) -> (&str, &str) {
    for phrase in ["any other key", "any key"] {
        if part.starts_with(phrase) {
            return part.split_at(phrase.len());
        }
    }
    let words: Vec<&str> = part.split(' ').collect();
    if words.is_empty() || !is_key(words[0]) {
        return ("", part);
    }
    // `esc or ctrl-g`: keys joined by `or`
    let mut n = 1;
    while n + 1 < words.len() && words[n] == "or" && is_key(words[n + 1]) {
        n += 2;
    }
    let end: usize = words[..n].iter().map(|w| w.len()).sum::<usize>() + n - 1;
    part.split_at(end)
}

fn is_key(w: &str) -> bool {
    let n = w.chars().count();
    n == 1
        || matches!(w, "enter" | "esc" | "tab" | "backspace" | "space")
        || (n <= 12 && (w.contains('-') || w.contains('/') || w.contains('⌘')))
}

/// What the millhouse, osh and claude fields are for (the web page says the same).
const PROGRAMS_NOTE: &str = "optional: where each program is on that computer. Leave empty \
                             when ssh finds it there by itself; else give the path that \
                             `command -v <program>` prints there.";
/// The hint inside an empty program field.
const PROGRAM_HINT: &str = "empty: ssh finds it";

/// A form field drawn as an input box: the label, then a shaded row `w` wide holding the
/// value (with the cursor while focused) or, while empty, `hint` in faint text.
fn input(label: &str, value: &LineInput, hint: &str, focused: bool, w: usize) -> Line<'static> {
    let mark = if focused { "> " } else { "  " };
    let label = format!("{label:<11}");
    let room = w.saturating_sub(mark.chars().count() + label.chars().count() + 1);
    let bg = theme::paint(theme::SELECTION);
    // a long value is cut with a `…` where text is hidden; the cursor stays in sight
    let (shown, style) = if value.is_empty() && !focused {
        (theme::ellipsize(hint, room.max(1)), theme::faint())
    } else if focused {
        (value.window(room.saturating_sub(1).max(1)), theme::bright())
    } else {
        (theme::ellipsize(value, room.max(1)), theme::text())
    };
    let pad = room.saturating_sub(width(&shown));
    Line::from(vec![
        Span::styled(mark, theme::bold(theme::BRIGHT)),
        Span::styled(
            label,
            if focused {
                theme::bright()
            } else {
                theme::text()
            },
        ),
        Span::styled(format!(" {shown}{}", " ".repeat(pad)), style.bg(bg)),
    ])
}

/// The ssh setup guide from row `at` on, wrapped to `w`, in `room` lines with its key
/// hint last. The window is always as tall as it can be (a scroll past the end shows the
/// last rows), so the box keeps its height; the drawing puts a scrollbar beside it.
fn guide_lines(at: usize, w: usize, room: usize) -> (Vec<Line<'static>>, GuideScroll) {
    let mut all = vec![];
    for (i, l) in crate::computers::guide::SSH_GUIDE.iter().enumerate() {
        let (text, heading) = crate::computers::guide::line(l);
        if heading && i > 0 {
            all.push(Line::raw(""));
        }
        let style = if heading {
            theme::bold(theme::BRIGHT)
        } else {
            theme::text()
        };
        // a line's own leading spaces indent all its rows (a command under its step)
        let body = text.trim_start();
        let lead = &text[..text.len() - body.len()];
        for part in wrap_hard(body, w.saturating_sub(lead.len()).max(1), "   ") {
            all.push(Line::styled(format!("{lead}{part}"), style));
        }
    }
    let total = all.len();
    let window = room.saturating_sub(1).max(1).min(total);
    let max = total - window;
    let start = at.min(max);
    let mut v: Vec<Line<'static>> = all.into_iter().skip(start).take(window).collect();
    v.push(keys_line("j/k scroll · esc or ctrl-g back to the form"));
    (
        v,
        GuideScroll {
            total,
            window,
            start,
            max,
        },
    )
}

/// Where the guide's window is: for its scrollbar and for the keys' stop.
struct GuideScroll {
    total: usize,
    window: usize,
    start: usize,
    max: usize,
}

/// The guide's text width: one column less than the box's, for the scrollbar.
fn guide_w(area: Rect) -> usize {
    text_w(area).saturating_sub(1).max(1)
}

fn remove_computer_lines(b: &RemoveComputerBox, w: usize) -> Vec<Line<'static>> {
    let mut v = vec![];
    for l in wrap_hard(
        &format!(
            "Remove {} from this computer's list of computers (computers.toml)? Its server, \
             tickets and agents over there are not touched.",
            b.name
        ),
        w,
        "",
    ) {
        v.push(Line::styled(l, theme::text()));
    }
    v.push(Line::raw(""));
    match &b.state {
        RemoveCompState::Asking => v.push(keys_line("y removes · esc cancels")),
        RemoveCompState::Removing => v.push(Line::styled("removing...", theme::text())),
        RemoveCompState::Failed(m) => {
            for l in wrap_hard(m, w, "") {
                v.push(Line::styled(l, theme::fg(theme::FAILED)));
            }
            v.push(keys_line("esc closes"));
        }
    }
    v
}

fn jump_lines(app: &App, j: &JumpBox, w: usize) -> Vec<Line<'static>> {
    let mut v = vec![Line::from(vec![
        Span::styled(": ", theme::faint()),
        Span::styled(j.query.window(w.saturating_sub(2)), theme::bright()),
    ])];
    let results = j.results(app);
    if results.is_empty() {
        v.push(Line::styled("nothing found", theme::faint()));
    }
    let sel = j.sel.min(results.len().saturating_sub(1));
    for row in JumpBox::rows_of(&results)
        .into_iter()
        .skip(j.top)
        .take(SHOWN)
    {
        match row {
            JumpRow::Header(name) => v.push(Line::styled(name, theme::faint())),
            JumpRow::Item(i) => {
                let (_, item, label) = &results[i];
                let base = if *item == JumpItem::Quit {
                    theme::bold(theme::AMBER)
                } else {
                    theme::text()
                };
                let style = if i == sel {
                    base.bg(theme::paint(theme::SELECTION))
                } else {
                    base
                };
                v.push(Line::styled(
                    theme::ellipsize(&format!("  {label}"), w),
                    style,
                ));
            }
        }
    }
    v
}

/// Whether the jump box's list goes on above and below the rows shown.
fn jump_more(app: &App, j: &JumpBox) -> (bool, bool) {
    let n = j.rows(app).len();
    (j.top > 0, j.top + SHOWN < n)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::actions::{AnswerBox, Overlay};
    use crate::tui::rich::reflow;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    fn screen(o: &Overlay, w: u16, h: u16) -> String {
        screen_app(&App::new(), o, w, h)
    }

    fn screen_app(app: &App, o: &Overlay, w: u16, h: u16) -> String {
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
    fn long_help_and_hint_lines_keep_their_last_word_at_60_columns() {
        use crate::tui::token_box::{Masked, TokenState, TokenWhy};
        let mut p = ProjectForm::new();
        p.error = Some("this is a long error that must wrap and never lose its lastword".into());
        let s = screen(&Overlay::Project(p), 60, 30);
        for last in ["repository", "lastword", "cancels"] {
            assert!(s.contains(last), "{last}: {s}");
        }
        p = ProjectForm::new();
        p.repo_url = "x".into();
        let s = screen(&Overlay::Project(p), 60, 30);
        assert!(s.contains("visibility applies only"), "{s}");
        assert!(!s.contains("< private >"), "{s}");
        let b = TokenBox {
            project: "proj".into(),
            owner_repo: "acme/widgets".into(),
            link: "https://github.com/x".into(),
            why: TokenWhy::Refused,
            field: Masked::default(),
            state: TokenState::Failed("a long failure ".repeat(8) + "endword"),
        };
        let s = screen(&Overlay::Token(b), 60, 40);
        for last in ["endword", "cancels"] {
            assert!(s.contains(last), "{last}: {s}");
        }
    }

    #[test]
    fn the_token_box_shows_the_link_in_one_line_cut_with_a_mark() {
        use crate::tui::token_box::{Masked, TokenState, TokenWhy};
        let mk = |link: &str| TokenBox {
            project: "proj".into(),
            owner_repo: "acme/widgets".into(),
            link: link.into(),
            why: TokenWhy::Refused,
            field: Masked::default(),
            state: TokenState::Idle,
        };
        let s = screen(&Overlay::Token(mk("https://github.com/short")), 80, 30);
        assert!(s.contains("https://github.com/short"), "{s}");
        let long = format!("https://github.com/settings/{}", "x".repeat(200));
        let s = screen(&Overlay::Token(mk(&long)), 80, 30);
        assert!(s.contains("https://github.com/settings/xxx"), "{s}");
        assert!(s.contains('…'), "{s}");
        assert!(!s.contains(&long), "{s}");
    }

    #[test]
    fn a_runtime_hint_shows_on_its_own_lines_and_keeps_its_last_word_at_60_columns() {
        let v = serde_json::json!({
            "project": "bob",
            "toolchains": [],
            "catalog": [{"id": "rust", "label": "Rust", "install": "image"}],
            "runtime_note": "image builds need Docker or Podman running on this computer; it is not running\nstart it:\n`colima start` (Colima)\n`sudo systemctl enable --now docker` (Docker)",
        });
        let b = ToolchainsBox::from_info(&v).unwrap();
        let s = screen(&Overlay::Toolchains(b), 60, 30);
        assert!(s.contains("start it:"), "{s}");
        assert!(s.contains("colima start (Colima)"), "{s}");
        assert!(s.contains("(Docker)") && s.contains("not running"), "{s}");
        assert!(!s.contains('`'), "{s}");
    }

    #[test]
    fn reflow_keeps_every_character() {
        let l = Line::from(vec![
            Span::raw("  ab "),
            Span::raw("c".repeat(25)),
            Span::raw(" end"),
        ]);
        let rows = reflow(l, 10);
        let all: String = rows
            .iter()
            .flat_map(|r| r.spans.iter().map(|s| s.content.to_string()))
            .collect();
        assert!(all.contains(&"c".repeat(25)) || all.matches('c').count() == 25);
        assert!(all.ends_with("end"));
        assert!(rows.iter().all(|r| {
            r.spans
                .iter()
                .map(|s| s.content.chars().count())
                .sum::<usize>()
                <= 10
        }));
    }

    fn contexts_sample() -> ContextsBox {
        ContextsBox::from_value(&serde_json::json!({
            "contexts": ["personal", "work"], "available": [], "config_path": "/h/config.toml",
            "default_template": "u", "applies": "x",
            "details": [
                {"name": "personal", "repo_url_template": "https://github.com/me/{project}.git",
                 "image": "claude-code:latest", "providers": ["claude-code"], "toolchains": ["go"],
                 "stage_max_secs": 900, "projects": ["app", "lib"]},
                {"name": "work", "repo_url_template": "git@x:o/{project}.git", "image": "i",
                 "providers": ["claude-code"], "toolchains": [], "stage_max_secs": null,
                 "projects": []},
            ],
        }))
        .unwrap()
    }

    #[test]
    fn the_contexts_list_has_a_row_per_context_and_no_settings() {
        let b = contexts_sample();
        let s = screen(&Overlay::Contexts(b), 70, 30);
        for want in [
            "shared settings for a group of projects",
            "> personal  used by: 2 projects",
            "  work  (no project)",
            "j/k move",
            "enter opens",
            "e edit as text",
        ] {
            assert!(s.contains(want), "{want}\n{s}");
        }
        assert!(
            !s.contains("claude-code:latest") && !s.contains("x remove"),
            "{s}"
        );
    }

    #[test]
    fn a_context_row_keeps_its_indent_gap_and_colours() {
        let b = contexts_sample();
        let at = context_row(&b.rows[0], true, 70);
        let un = context_row(&b.rows[1], false, 70);
        let text = |l: &Line| {
            l.spans
                .iter()
                .map(|s| s.content.to_string())
                .collect::<String>()
        };
        assert_eq!(text(&at), "> personal  used by: 2 projects");
        assert_eq!(text(&un), "  work  (no project)");
        assert_eq!(un.spans[0].style, theme::bold(theme::BRIGHT));
        assert_eq!(at.spans[1].style, theme::bold(theme::CONTEXT_PERSONAL));
        assert_eq!(un.spans[1].style, theme::bold(theme::CONTEXT_WORK));
        assert_eq!(un.spans[2].style, theme::faint());
    }

    #[test]
    fn a_wide_context_row_cuts_only_the_used_by_words() {
        let b = contexts_sample();
        for w in [60usize, 80, 14] {
            let l = context_row(&b.rows[0], true, w);
            let t: String = l.spans.iter().map(|s| s.content.to_string()).collect();
            assert!(t.chars().count() <= w, "{w}: {t}");
            assert!(t.starts_with("> personal"), "{w}: {t}");
        }
        let l = context_row(&b.rows[0], true, 14);
        assert_eq!(l.spans[1].content, "personal");
        assert!(l.spans.last().unwrap().content.ends_with('…'));
    }

    #[test]
    fn the_contexts_details_show_plain_labels_and_what_a_change_means() {
        let mut b = contexts_sample();
        b.details = true;
        let s = screen(&Overlay::Contexts(b.clone()), 70, 30);
        for want in [
            "name",
            "> code from",
            "https://github.com/me/{project}.git",
            "agent runs in",
            "claude-code:latest",
            "agent login",
            "languages",
            "go",
            "time limit",
            "900 s per step",
            "used by",
            "app, lib",
            "saved in",
            "/h/config.toml",
            "Changes apply to work that starts after you save.",
            "Projects that already have a sandbox keep their old one.",
            "enter edits",
            "esc back",
        ] {
            assert!(s.contains(want), "{want}\n{s}");
        }
        assert!(!s.contains("x remove"), "{s}");
        // typing in place, with the server's reason under the field
        b.phase = ContextsPhase::Editing {
            input: "https://nope".into(),
            error: Some("repo_url_template needs {project}".into()),
        };
        let s = screen(&Overlay::Contexts(b), 70, 30);
        assert!(s.contains("https://nope"), "{s}");
        assert!(s.contains("repo_url_template needs {project}"), "{s}");
        assert!(s.contains("enter saves"), "{s}");
    }

    #[test]
    fn the_contexts_view_loses_no_text_at_60_and_80_columns() {
        let mut b = contexts_sample();
        b.rows[0].repo_url_template =
            "https://git.example.com/some/very/long/group/path/{project}.git".into();
        b.config_path = "/Users/someone/.config/millhouse/with/a/long/path/config.toml".into();
        b.details = true;
        for w in [60, 80] {
            let s = screen(&Overlay::Contexts(b.clone()), w, 40);
            let flat: String = s
                .chars()
                .filter(|c| !c.is_whitespace() && !"|│┃".contains(*c))
                .collect();
            for want in [
                "{project}.git",
                "some/very/long/group/path",
                "with/a/long/path/config.toml",
                "Projectsthatalreadyhaveasandboxkeeptheiroldone.",
            ] {
                assert!(flat.contains(want), "{w}: {want}\n{s}");
            }
        }
    }

    #[test]
    fn a_refused_context_save_shows_the_reason_and_the_keys() {
        let o = Overlay::ContextError {
            computer: "x".into(),
            name: "work".into(),
            text: "t".into(),
            error: "the table is [contexts.work]: it cannot be renamed".into(),
            confirm_discard: false,
        };
        let s = screen(&o, 70, 20);
        assert!(s.contains("context not saved (work)"), "{s}");
        assert!(s.contains("cannot be renamed"), "{s}");
        assert!(s.contains("enter/r reopen the editor"), "{s}");
    }

    #[test]
    fn the_claude_token_box_shows_the_check_and_never_the_token() {
        let mut a = App::new();
        a.set_runner(
            serde_json::json!({"claude_tokens": {"claude-code": {"state": "bad",
            "checked_at": "2026-12-14T10:00:00Z", "reason": "401 OAuth access token is invalid",
            "warn": true}}}),
        );
        let mut b = ClaudeTokenBox::open(&a);
        b.paste("tok-test-zq");
        let s = screen_app(&a, &Overlay::ClaudeToken(b), 120, 30);
        assert!(s.contains("Claude token for agents"), "{s}");
        assert!(s.contains("claude-code  bad · checked"), "{s}");
        assert!(s.contains("401 OAuth access token is invalid"), "{s}");
        assert!(s.contains("On this computer run claude setup-token"), "{s}");
        assert!(s.contains("r checks again"), "{s}");
        let row = s.lines().find(|l| l.contains('•')).unwrap();
        assert!(row.contains(&"•".repeat(11)), "{row}");
        for c in ['z', 'q', '-'] {
            assert!(!row.contains(c), "{row}");
        }
        // Another computer's board: no field, where to paste instead.
        a.computer = "mini".into();
        let s = screen_app(&a, &Overlay::ClaudeToken(ClaudeTokenBox::open(&a)), 120, 30);
        assert!(s.contains("paste its token on mini"), "{s}");
        assert!(!s.contains("token  "), "{s}");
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
    fn the_failed_save_box_names_the_error_and_the_keys() {
        let o = Overlay::PlaybookError {
            computer: "mini".into(),
            project: "x".into(),
            text: "t".into(),
            error: "line 3: bad key\nmore detail".into(),
            confirm_discard: false,
        };
        let s = screen(&o, 100, 30);
        assert!(s.contains("playbook not saved"), "{s}");
        assert!(s.contains("line 3: bad key"), "{s}");
        assert!(s.contains("more detail"), "{s}");
        assert!(s.contains("enter/r reopen the editor  d discard"), "{s}");
        let o = Overlay::PlaybookError {
            computer: "mini".into(),
            project: "x".into(),
            text: "t".into(),
            error: "e".into(),
            confirm_discard: true,
        };
        assert!(screen(&o, 100, 30).contains("discard your edits? y/n"));
    }

    #[test]
    fn the_failed_save_box_shows_the_reason_of_a_real_parse_error() {
        for (text, reason) in [
            ("colour = \"red\"\n", "unknown field"),
            ("[[before]\nrun = \"x\"\n", "unclosed array table"),
        ] {
            let error = crate::playbooks::parse("p.toml", text).expect_err("must not parse");
            let o = Overlay::PlaybookError {
                computer: "mini".into(),
                project: "x".into(),
                text: text.into(),
                error: error.clone(),
                confirm_discard: false,
            };
            let s = screen(&o, 120, 30);
            assert!(s.contains("line"), "{s}");
            assert!(s.contains(reason), "{reason}: {s}\n{error}");
        }
    }

    #[test]
    fn question_mark_lists_every_key() {
        let s = screen(&Overlay::Keys, 100, 40);
        for (k, d) in crate::tui::input::KEYS {
            assert!(s.contains(k), "missing key {k}");
            assert!(s.contains(d), "missing text {d}");
        }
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
            "tags",
            "description",
            "priority",
            "this computer",
            "any free",
            "the title is empty",
        ] {
            assert!(s.contains(w), "missing {w}");
        }
        let mut t = crate::tui::forms::tests::ticket("T-5", "x", crate::ticket::Status::Backlog);
        t.title = Some("x".into());
        let e = TicketForm::edit(&t, vec![], Some("needs a project".into()));
        let s = screen(&Overlay::Ticket(Box::new(e)), 90, 30);
        assert!(s.contains("edit T-5") && s.contains("needs a project") && !s.contains("any free"));
        assert!(!s.contains("context"), "{s}");
    }

    #[test]
    fn answer_box_shows_question_choices_and_error() {
        let b = AnswerBox {
            ticket: "T-2".into(),
            question: "which branch?".into(),
            choices: vec!["main".into(), "dev".into()],
            editor: Editor::with_text("hi"),
            error: Some("not waiting".into()),
            sending: false,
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
            // the answer box and the key list
            let answer = AnswerBox {
                ticket: "T-2".into(),
                question: "which branch?".into(),
                choices: vec![],
                editor: Editor::new(),
                error: None,
                sending: false,
            };
            let ans = screen_of(&app, &Overlay::Answer(answer), 80, 24);
            let keys = screen_of(&app, &Overlay::Keys, 100, 45);
            let row = format!("{want:<14}new line");
            for (what, s, want) in [
                ("answer", &ans, format!("{want} new line")),
                ("keys", &keys, row),
            ] {
                assert!(s.contains(&want), "{what} {shift}:\n{s}");
                assert!(!s.contains(other), "{what} {shift} names {other}:\n{s}");
            }
        }
    }

    #[test]
    fn project_form_toolchains_line_and_checklist_fit_60_and_80_columns() {
        for w in [60, 80] {
            let mut p = ProjectForm::new();
            let s = screen(&Overlay::Project(p.clone()), w, 30);
            assert!(s.contains("none yet; a run finds them in the files"), "{s}");
            assert!(!s.contains("separate them with commas"), "{s}");
            assert!(!s.contains("enter picks toolchains"), "{s}");
            p.repo_url = "x".into();
            let s = screen(&Overlay::Project(p.clone()), w, 30);
            assert!(s.contains("detected from the repository"), "{s}");
            p.toolchains = vec!["go".into(), "rust".into()];
            p.focus = ProjectField::Toolchains;
            let s = screen(&Overlay::Project(p.clone()), w, 30);
            assert!(s.contains("go, rust"), "{s}");
            assert!(s.contains("enter picks toolchains"), "{s}");
            assert!(s.contains("ctrl+s saves"), "{s}");
            p.key(crossterm::event::KeyEvent::new(
                crossterm::event::KeyCode::Enter,
                crossterm::event::KeyModifiers::NONE,
            ));
            let s = screen(&Overlay::Project(p), w, 30);
            assert!(s.contains("[x] go"), "{s}");
            assert!(s.contains("[ ] zig"), "{s}");
            assert!(s.contains("[x] rust"), "{s}");
            assert!(s.contains("esc back"), "{s}");
        }
    }

    #[test]
    fn the_computer_is_a_cycle_with_several_and_plain_text_with_one() {
        let mut p = ProjectForm::new();
        let s = screen(&Overlay::Project(p.clone()), 80, 30);
        assert!(s.contains("computer"), "{s}");
        assert!(s.contains(crate::computers::this_computer()), "{s}");
        assert!(
            !s.contains(&format!("< {} >", crate::computers::this_computer())),
            "{s}"
        );
        p.computers.push("mini".into());
        p.computer = "mini".into();
        let s = screen(&Overlay::Project(p), 80, 30);
        assert!(s.contains("< mini >"), "{s}");
    }

    #[test]
    fn tiny_screens_do_not_panic() {
        for (w, h) in [(1, 1), (5, 3), (20, 4)] {
            screen(&Overlay::Keys, w, h);
            screen(&Overlay::Project(ProjectForm::new()), w, h);
            screen(&Overlay::Search("x".into()), w, h);
        }
    }

    fn remove_box(state: crate::tui::remove_box::RemoveState) -> crate::tui::remove_box::RemoveBox {
        let mut b = crate::tui::remove_box::RemoveBox::from_preview(&serde_json::json!({
            "project": "bob", "confirm_code": "3f9c1a7e",
            "deletes": ["12 tickets and their attachments"],
            "keeps": ["the GitHub repository"],
        }))
        .unwrap();
        b.state = state;
        b
    }

    #[test]
    fn remove_box_shows_deletes_keeps_and_the_prompt() {
        let b = remove_box(crate::tui::remove_box::RemoveState::Asking);
        let s = screen(&Overlay::Remove(b), 100, 30);
        assert!(s.contains("remove bob"), "{s}");
        assert!(s.contains("12 tickets and their attachments"), "{s}");
        assert!(s.contains("the GitHub repository"), "{s}");
        assert!(s.contains("type bob to remove it:"), "{s}");
    }

    #[test]
    fn toolchains_box_shows_rows_images_and_the_keys() {
        use crate::tui::toolchains_box::{Phase, ToolchainsBox};
        let mut b = ToolchainsBox::from_info(&serde_json::json!({
            "project": "bob",
            "toolchains": [{"id": "zig", "source": "detected", "found_in": ["build.zig.zon"], "state": "home"}],
            "catalog": [
                {"id": "go", "label": "Go", "install": "home"},
                {"id": "zig", "label": "Zig", "install": "home"},
            ],
            "context_image": "claude-code:latest",
        }))
        .unwrap();
        let s = screen(&Overlay::Toolchains(b.clone()), 100, 30);
        assert!(s.contains("toolchains of bob"), "{s}");
        assert!(s.contains("> [ ] Go"), "{s}");
        assert!(
            s.contains("[x] Zig installs at the next run · found in build.zig.zon"),
            "{s}"
        );
        assert!(s.contains("context image: claude-code:latest"), "{s}");
        assert!(s.contains("space toggles"), "{s}");
        b.phase = Phase::Saved(vec!["installs go at the next run".into()]);
        let s = screen(&Overlay::Toolchains(b), 100, 30);
        assert!(s.contains("installs go at the next run"), "{s}");
        assert!(s.contains("b new image · any other key closes"), "{s}");
    }

    /// The preview of a project `tessera` that needs Rust (the server's own texts).
    fn tessera(exists: bool) -> crate::tui::image_box::ImageBox {
        let mut choices = vec![];
        if exists {
            choices.push(serde_json::json!({"answer": "build and move", "key": "y",
                "steps": ["build the image mh-tc-85b2fe00:latest (downloads a lot)",
                          "stop every agent of mh-p-tessera (none runs now); its open sessions close"],
                "blurb": ["Builds a new sandbox image with a C compiler (downloads a lot). Stops the agents of mh-p-tessera, moves its home into mh-p-tessera made again from it, and starts them again.",
                          "Tickets, worktrees and conversations come along; the waiting tickets are queued again."],
                "keeps": ["questions waiting for you"],
                "loses": ["anything installed outside /sandbox in mh-p-tessera (system packages, /tmp)"]}));
            choices.push(serde_json::json!({"answer": "delete and recreate", "key": "d",
                "steps": ["build the image mh-tc-85b2fe00:latest (downloads a lot)", "delete mh-p-tessera"],
                "blurb": ["Builds a new sandbox image with a C compiler (downloads a lot). Deletes mh-p-tessera with everything in it, then queues the waiting tickets again.",
                          "The next run creates mh-p-tessera from it."],
                "keeps": ["branches already pushed and their pull requests"],
                "loses": ["everything in /sandbox of mh-p-tessera: the clone of tessera, every ticket's worktree and unpushed branch"]}));
        } else {
            choices.push(serde_json::json!({"answer": "build", "key": "y",
                "steps": ["build the image mh-tc-85b2fe00:latest (downloads a lot)",
                          "write mh-tc-85b2fe00:latest as the image of tessera",
                          "queue the tickets that waited for it again",
                          "the first run creates mh-p-tessera from mh-tc-85b2fe00:latest"],
                "blurb": ["Builds a new sandbox image with a C compiler (downloads a lot). Then queues the waiting tickets again.",
                          "The first run creates mh-p-tessera from it."],
                "keeps": ["the old image claude-code:latest (other sandboxes may use it)"], "loses": []}));
        }
        choices.push(serde_json::json!({"answer": "run without it", "key": "n",
            "steps": ["stop asking for rust: it goes on the ignored list of tessera (T adds it back)",
                      "queue the tickets that waited for it again; the agents work without rust"],
            "blurb": ["Stops asking for rust (T adds it back) and queues the waiting tickets again; the agents work without it."],
            "keeps": ["mh-p-tessera as it is"], "loses": []}));
        let v = serde_json::json!({
            "project": "tessera", "sandbox": "mh-p-tessera", "sandbox_exists": exists,
            "summary": "tessera's agents need Rust. Rust needs a C compiler, which the standard sandbox does not have.",
            "needs": [{"id": "rust", "why": "cargo needs a C linker (cc), which needs root"}],
            "tag": "mh-tc-85b2fe00:latest", "base": "claude-code:latest", "built": false,
            "dockerfile": "# millhouse: the toolchains c\nFROM claude-code:latest\nUSER root\nRUN apt-get update \\\n && apt-get install --yes --no-install-recommends build-essential cmake pkg-config \\\n && rm -rf /var/lib/apt/lists/*\nUSER node\n",
            "verify": ["cc --version", "cmake --version"], "notes": [],
            "choices": choices, "confirm_code": "c0de1234",
        });
        crate::tui::image_box::ImageBox::from_preview(&v).unwrap()
    }

    fn image_screen(b: &crate::tui::image_box::ImageBox, w: u16, h: u16) -> String {
        screen(&Overlay::Image(b.clone()), w, h)
    }

    /// The rows of a screen between the frame's sides, trimmed.
    fn inside(s: &str) -> String {
        s.lines()
            .map(|l| l.trim_matches(|c: char| c == '│' || c.is_whitespace()))
            .collect::<Vec<_>>()
            .join(" ")
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
    }

    #[test]
    fn image_box_no_sandbox_leads_with_the_decision_and_each_answer_in_plain_words() {
        let b = tessera(false);
        for w in [80, 100] {
            let s = inside(&image_screen(&b, w, 40));
            for want in [
                "new image for tessera",
                "tessera's agents need Rust. Rust needs a C compiler, which the standard",
                "y Build",
                "Builds a new sandbox image with a C compiler (downloads a lot). Then queues",
                "The first run creates mh-p-tessera from it.",
                "n Run without it",
                "Stops asking for rust (T adds it back) and queues the waiting tickets",
                "y build · n run without it · i details · j/k scroll · esc closes",
            ] {
                assert!(s.contains(want), "{w}: {want}\n{s}");
            }
            // the details are hidden until `i`
            assert!(!s.contains("Dockerfile"), "{w}\n{s}");
            assert!(!s.contains("cc --version"), "{w}\n{s}");
        }
    }

    #[test]
    fn image_box_grows_past_72_columns_on_a_wide_screen() {
        let b = tessera(false);
        let s = image_screen(&b, 120, 40);
        let top = s.lines().find(|l| l.contains("new image for")).unwrap();
        let width = top.trim().chars().count();
        assert_eq!(width, 96, "{s}");
        let s = image_screen(&b, 80, 40);
        let top = s.lines().find(|l| l.contains("new image for")).unwrap();
        assert_eq!(top.trim().chars().count(), 76, "{s}");
    }

    #[test]
    fn image_box_details_open_in_place_with_the_dockerfile_highlighted_and_its_indent_kept() {
        use crossterm::event::KeyCode;
        let mut b = tessera(false);
        b.key(crossterm::event::KeyEvent::new(
            KeyCode::Char('i'),
            crossterm::event::KeyModifiers::NONE,
        ));
        for w in [80, 100] {
            let s = image_screen(&b, w, 50);
            let t = inside(&s);
            for want in [
                "image mh-tc-85b2fe00:latest (not built yet), from claude-code:latest",
                "sandbox mh-p-tessera does not exist yet",
                "checks cc --version ; cmake --version",
                "# millhouse: the toolchains c",
                "FROM claude-code:latest",
                "1. build the image mh-tc-85b2fe00:latest (downloads a lot)",
                "keeps: the old image claude-code:latest",
                "y build · n run without it · i hide · j/k scroll · esc closes",
            ] {
                assert!(t.contains(want), "{w}: {want}\n{s}");
            }
            // the Dockerfile's own indent: the continuation line has one more space than
            // the instruction above it
            let col = |needle: &str| {
                s.lines()
                    .find(|l| l.contains(needle))
                    .map(|l| l.chars().take_while(|c| !needle.starts_with(*c)).count())
            };
            let from = s.lines().find(|l| l.contains("FROM claude-code")).unwrap();
            let and = s
                .lines()
                .find(|l| l.contains("&& apt-get update") || l.contains("&& apt-get install"))
                .unwrap();
            let lead = |l: &str| {
                l.chars()
                    .skip(1)
                    .take_while(|c| *c == ' ' || *c == '│')
                    .count()
            };
            assert_eq!(lead(and), lead(from) + 1, "{w}\n{s}");
            let _ = col;
        }
        // `i` again hides them
        b.key(crossterm::event::KeyEvent::new(
            KeyCode::Char('i'),
            crossterm::event::KeyModifiers::NONE,
        ));
        assert!(!image_screen(&b, 100, 40).contains("Dockerfile"));
    }

    #[test]
    fn image_box_colours_the_dockerfile_from_the_theme() {
        let mut b = tessera(false);
        b.details = true;
        let mut term = Terminal::new(TestBackend::new(100, 50)).unwrap();
        term.draw(|f| {
            draw(f, &App::new(), &Overlay::Image(b.clone()));
        })
        .unwrap();
        let buf = term.backend().buffer().clone();
        let find = |word: &str| -> (u16, u16) {
            for y in 0..50u16 {
                let row: String = (0..100u16)
                    .map(|x| buf[(x, y)].symbol().to_string())
                    .collect();
                if let Some(i) = row.find(word) {
                    return (row[..i].chars().count() as u16, y);
                }
            }
            panic!("{word}");
        };
        let (x, y) = find("FROM claude-code");
        let kw = &buf[(x, y)];
        assert_eq!(kw.fg, theme::paint(theme::YOU));
        assert!(kw.modifier.contains(ratatui::style::Modifier::BOLD));
        assert_eq!(buf[(x + 5, y)].fg, theme::paint(theme::TEXT));
        let (x, y) = find("# millhouse");
        assert_eq!(buf[(x, y)].fg, theme::paint(theme::FAINT));
        let (x, y) = find("&& apt-get install");
        assert_eq!(buf[(x, y)].fg, theme::paint(theme::FAINT));
        assert_eq!(buf[(x + 3, y)].fg, theme::paint(theme::TEXT));
    }

    #[test]
    fn image_box_sandbox_exists_offers_three_answers_and_shows_what_each_loses_in_the_failed_colour()
     {
        let b = tessera(true);
        for w in [80, 100] {
            let s = image_screen(&b, w, 50);
            let t = inside(&s);
            for want in [
                "y Build and move",
                "Tickets, worktrees and conversations come along; the waiting tickets are",
                "d Delete and recreate",
                "The next run creates mh-p-tessera from it.",
                "loses: anything installed outside /sandbox in mh-p-tessera",
                "loses: everything in /sandbox of mh-p-tessera",
                "n Run without it",
            ] {
                assert!(t.contains(want), "{w}: {want}\n{s}");
            }
            assert!(
                t.contains(
                    "y build and move · d delete and recreate · n run without it · i details"
                ),
                "{w}\n{s}"
            );
        }
        let mut term = Terminal::new(TestBackend::new(100, 50)).unwrap();
        term.draw(|f| {
            draw(f, &App::new(), &Overlay::Image(b.clone()));
        })
        .unwrap();
        let buf = term.backend().buffer().clone();
        let row = (0..50u16)
            .find(|y| {
                (0..100u16)
                    .map(|x| buf[(x, *y)].symbol().to_string())
                    .collect::<String>()
                    .contains("loses: everything")
            })
            .unwrap();
        let x = (0..100u16)
            .find(|x| buf[(*x, row)].symbol() == "l" && buf[(*x + 1, row)].symbol() == "o")
            .unwrap();
        assert_eq!(buf[(x, row)].fg, theme::paint(theme::FAILED));
    }

    #[test]
    fn image_box_armed_delete_asks_for_the_typed_name() {
        let mut armed = tessera(true);
        armed.phase = crate::tui::image_box::Phase::Armed {
            typed: "mh-p".into(),
            wrong: true,
        };
        for w in [80, 100] {
            let s = inside(&image_screen(&armed, w, 50));
            assert!(
                s.contains("type mh-p-tessera and enter to delete it:"),
                "{s}"
            );
            assert!(s.contains("> mh-p"), "{s}");
            assert!(s.contains("that is not mh-p-tessera"), "{s}");
            assert!(s.contains("type the sandbox's name · esc goes back"), "{s}");
            assert!(s.contains("loses: everything in /sandbox"), "{s}");
        }
    }

    #[test]
    fn image_box_a_move_that_stopped_work_running_and_an_error() {
        let mut b = tessera(true);
        b.choices.remove(1);
        b.choices.remove(1);
        b.work = crate::tui::image_box::work_line(&serde_json::json!({
            "step": "import", "running": false, "image": "i",
            "error": "the import failed: manifest differs"}));
        b.work_failed = true;
        let s = inside(&image_screen(&b, 100, 40));
        assert!(
            s.contains("stopped while unpacking the archive into the new sandbox: the import failed: manifest differs"),
            "{s}"
        );
        // work running: the line says so
        let mut r = tessera(false);
        r.choices.clear();
        r.work = crate::tui::image_box::work_line(&serde_json::json!({
            "step": "build", "running": true, "image": "mh-tc-85b2fe00:latest"}));
        for w in [80, 100] {
            let s = inside(&image_screen(&r, w, 40));
            assert!(
                s.contains("building the image mh-tc-85b2fe00:latest…"),
                "{s}"
            );
            assert!(!s.contains("no answer is open now"), "{s}");
        }
        // an error from a refused answer shows above the keys
        let mut e = tessera(true);
        e.error = Some("not now: bob/T-0002 uses mh-p-tessera".into());
        let s = inside(&image_screen(&e, 100, 50));
        assert!(s.contains("not now: bob/T-0002 uses mh-p-tessera"), "{s}");
        assert!(s.contains("esc closes"), "{s}");
    }

    #[test]
    fn image_box_an_older_server_without_summary_or_blurb_shows_today_s_texts() {
        let v = serde_json::json!({
            "project": "bob", "sandbox": "mh-p-bob", "sandbox_exists": false,
            "needs": [{"id": "rust", "why": "cargo needs a C linker (cc), which needs root"}],
            "tag": "t:latest", "base": "claude-code:latest", "built": false,
            "dockerfile": "FROM claude-code:latest\n",
            "verify": [], "notes": [],
            "choices": [{"answer": "build", "key": "y", "steps": ["build the image t:latest"],
                         "keeps": [], "loses": []}],
            "confirm_code": "c0de1234",
        });
        let b = crate::tui::image_box::ImageBox::from_preview(&v).unwrap();
        let s = inside(&image_screen(&b, 100, 30));
        assert!(
            s.contains("needs rust: cargo needs a C linker (cc), which needs root"),
            "{s}"
        );
        assert!(s.contains("1. build the image t:latest"), "{s}");
    }

    #[test]
    fn image_box_a_short_screen_keeps_the_keys_and_scrolls_the_rest() {
        let mut b = tessera(true);
        let s = image_screen(&b, 100, 12);
        assert!(s.contains("esc closes"), "{s}");
        assert!(s.contains("tessera's agents need Rust"), "{s}");
        b.scroll = 5;
        let s = image_screen(&b, 100, 12);
        assert!(!s.contains("tessera's agents need Rust"), "{s}");
        assert!(s.contains("esc closes"), "{s}");
    }

    #[test]
    fn remove_box_shows_progress_while_removing() {
        let mut app = App::new();
        app.set_projects(vec![serde_json::json!({
            "name": "bob",
            "removing": {"step": "sandbox", "started_at": "2026-12-08T10:00:00Z"}
        })]);
        let b = remove_box(crate::tui::remove_box::RemoveState::Removing);
        let s = screen_app(&app, &Overlay::Remove(b), 100, 30);
        assert!(s.contains("✓ stopping agents"), "{s}");
        assert!(s.contains("… deleting the sandbox"), "{s}");
    }

    #[test]
    fn remove_box_wraps_a_long_url_instead_of_cutting_it() {
        let url = format!("https://github.com/settings/{}", "t".repeat(80));
        let mut b = remove_box(crate::tui::remove_box::RemoveState::Asking);
        b.keeps = vec![format!("revoke it at {url}")];
        let s = screen(&Overlay::Remove(b), 100, 30);
        let joined: String = s
            .lines()
            .map(|l| l.trim_matches(|c: char| c == '│' || c.is_whitespace()))
            .collect();
        assert!(joined.contains(&url), "{s}");
    }

    #[test]
    fn wrap_hard_keeps_a_url_that_fits_a_row_in_one_piece() {
        let url = "https://github.com/settings/personal-access-tokens";
        let rows = wrap_hard(&format!("- revoke it at {url}"), 50, "  ");
        assert!(rows.iter().any(|r| r.trim() == url), "{rows:?}");
        assert!(rows.iter().all(|r| r.chars().count() <= 50), "{rows:?}");
        let rows = wrap_hard(&format!("- {}", "x".repeat(120)), 50, "  ");
        assert!(
            rows.len() >= 3 && rows.iter().all(|r| r.chars().count() <= 50),
            "{rows:?}"
        );
    }

    #[test]
    fn remove_box_wraps_the_prompt_for_a_long_name() {
        let name = "n".repeat(70);
        let mut b = remove_box(crate::tui::remove_box::RemoveState::Asking);
        b.project = name.clone();
        let s = screen(&Overlay::Remove(b), 60, 30);
        let joined: String = s
            .lines()
            .map(|l| l.trim_matches(|c: char| c == '│' || c.is_whitespace()))
            .collect();
        assert!(joined.contains(&name), "{s}");
        assert!(s.contains("to remove it:"), "{s}");
    }

    #[test]
    fn remove_box_wraps_a_long_failure_reason() {
        let reason = "osh refused to delete the sandbox because it is busy with another job and will not stop";
        let b = remove_box(crate::tui::remove_box::RemoveState::Failed(reason.into()));
        let s = screen(&Overlay::Remove(b), 100, 30);
        assert!(s.contains("any key closes"), "{s}");
        assert!(s.contains("will not stop"), "{s}");
        assert!(s.contains("osh refused to delete the sandbox"), "{s}");
    }

    #[test]
    fn remove_box_keeps_the_prompt_on_a_short_screen() {
        let mut b = remove_box(crate::tui::remove_box::RemoveState::Asking);
        b.deletes = (0..12).map(|i| format!("thing {i}")).collect();
        let s = screen(&Overlay::Remove(b.clone()), 100, 9);
        assert!(s.contains("type bob to remove it:"), "{s}");
        assert!(s.contains("type the project's name"), "{s}");
        assert!(!s.contains("enter removes"), "{s}");
        b.typed = "bob".into();
        let s = screen(&Overlay::Remove(b), 100, 9);
        assert!(s.contains("enter removes"), "{s}");
    }

    #[test]
    fn the_add_computer_form_shows_its_fields_then_the_check() {
        use crate::computers::check::{Check, Step};
        use crate::tui::computer_box::{CompState, ComputerForm};
        let mut f = ComputerForm::new();
        f.name = "mini".into();
        f.ssh = "me@mini".into();
        let s = screen(&Overlay::Computer(Box::new(f.clone())), 100, 30);
        assert!(s.contains("add computer"), "{s}");
        assert!(s.contains("> name") && s.contains("mini"), "{s}");
        assert!(s.contains("enter checks and adds"), "{s}");
        // the cursor is drawn where it is, and a long value keeps it in sight
        let mut g = ComputerForm::new();
        g.name = "mini".into();
        g.key(crossterm::event::KeyEvent::new(
            crossterm::event::KeyCode::Left,
            crossterm::event::KeyModifiers::NONE,
        ));
        let s = screen(&Overlay::Computer(Box::new(g.clone())), 100, 30);
        assert!(s.contains(&format!("min{CURSOR}i")), "{s}");
        g.name = "n".repeat(120).into();
        g.name.key(crossterm::event::KeyEvent::new(
            crossterm::event::KeyCode::Home,
            crossterm::event::KeyModifiers::NONE,
        ));
        let s = screen(&Overlay::Computer(Box::new(g)), 100, 30);
        assert!(s.contains(CURSOR) && s.contains('…'), "{s}");
        f.state = CompState::Checked {
            check: Check {
                ok: false,
                steps: vec![
                    Step {
                        what: "ssh",
                        ok: Some(false),
                        text: "ssh needs a key".into(),
                    },
                    Step {
                        what: "millhouse",
                        ok: None,
                        text: "find `millhouse` there".into(),
                    },
                ],
                advice: Some("Set up key login".into()),
            },
            saved: false,
        };
        let s = screen(&Overlay::Computer(Box::new(f)), 100, 30);
        assert!(s.contains("✗ ssh needs a key"), "{s}");
        assert!(s.contains("· find `millhouse` there"), "{s}");
        assert!(s.contains("Set up key login"), "{s}");
        assert!(s.contains("a saves anyway"), "{s}");
        assert!(s.contains("ctrl-g shows how to set up ssh"), "{s}");
        // a good check has no use for the ssh guide
        let mut ok = ComputerForm::new();
        ok.state = CompState::Checked {
            check: Check {
                ok: true,
                steps: vec![],
                advice: None,
            },
            saved: true,
        };
        let s = screen(&Overlay::Computer(Box::new(ok)), 100, 30);
        assert!(s.contains("enter shows its board"), "{s}");
        assert!(!s.contains("ctrl-g"), "{s}");
    }

    #[test]
    fn the_ssh_guide_shows_both_computers_steps_and_scrolls() {
        use crate::tui::computer_box::ComputerForm;
        let mut f = ComputerForm::new();
        f.guide = Some(0);
        let s = screen(&Overlay::Computer(Box::new(f.clone())), 100, 40);
        assert!(s.contains("add computer · ssh setup"), "{s}");
        assert!(s.contains("On the other computer"), "{s}");
        assert!(s.contains("On this computer"), "{s}");
        assert!(s.contains("ssh-copy-id"), "{s}");
        assert!(s.contains("esc or ctrl-g back to the form"), "{s}");
        // the Linux commands sit indented under step 1, each whole on its own row
        assert!(
            s.contains("   Debian or Ubuntu: `sudo apt install -y openssh-server`"),
            "{s}"
        );
        assert!(
            s.contains("      then `sudo systemctl enable --now ssh`"),
            "{s}"
        );
        // on a short screen the hint stays and scrolling shows the rest
        let s = screen(&Overlay::Computer(Box::new(f.clone())), 100, 12);
        assert!(!s.contains("Tailscale"), "{s}");
        assert!(s.contains("back to the form"), "{s}");
        f.guide = Some(999);
        let s = screen(&Overlay::Computer(Box::new(f)), 100, 12);
        assert!(s.contains("Tailscale"), "{s}");
    }

    /// The row of the box's bottom border.
    fn bottom_row(s: &str) -> usize {
        s.lines()
            .position(|l| l.contains('╰'))
            .expect("a bottom border")
    }

    #[test]
    fn the_ssh_guide_keeps_its_height_and_shows_a_scrollbar_while_it_scrolls() {
        use crate::tui::computer_box::ComputerForm;
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
        let mut f = ComputerForm::new();
        f.guide = Some(0);
        let top = screen(&Overlay::Computer(Box::new(f.clone())), 100, 16);
        assert!(top.contains('┃'), "a scrollbar thumb: {top}");
        // scrolled to the end, the box is as tall as at the top
        f.guide = Some(999);
        let o = Overlay::Computer(Box::new(f));
        let end = screen(&o, 100, 16);
        assert_eq!(bottom_row(&top), bottom_row(&end), "{top}\n{end}");
        assert!(end.contains("Tailscale"), "{end}");
        // drawing sets where the keys stop: j at the end does not run on, so one k moves
        let Overlay::Computer(mut f) = o else {
            unreachable!()
        };
        let max = f.guide_max.get();
        assert!(max > 0 && max < 999, "{max}");
        f.guide = Some(max);
        f.key(KeyEvent::new(KeyCode::Char('j'), KeyModifiers::NONE));
        assert_eq!(f.guide, Some(max));
        f.key(KeyEvent::new(KeyCode::Char('k'), KeyModifiers::NONE));
        assert_eq!(f.guide, Some(max - 1));
    }

    #[test]
    fn the_add_computer_form_tells_its_fields_from_its_help() {
        let f = crate::tui::computer_box::ComputerForm::new();
        let s = screen(&Overlay::Computer(Box::new(f)), 100, 30);
        // empty fields carry a hint, and the program fields say what they are for
        assert!(s.contains("me@mini.local"), "{s}");
        assert!(
            s.contains("optional: where each program is on that computer"),
            "{s}"
        );
        assert_eq!(s.matches("empty: ssh finds it").count(), 3, "{s}");
        // a rule sets the help apart from the fields
        assert!(s.contains("────────"), "{s}");
        assert!(
            s.contains("ssh: user@host or a Host of ~/.ssh/config"),
            "{s}"
        );
    }

    #[test]
    fn the_remove_computer_box_asks() {
        let b = crate::tui::computer_box::RemoveComputerBox::new("mini");
        let s = screen(&Overlay::RemoveComputer(b), 100, 30);
        assert!(s.contains("remove mini"), "{s}");
        assert!(s.contains("y removes"), "{s}");
    }

    #[test]
    fn hint_lines_light_up_their_keys_like_the_bottom_line() {
        let parts = |t: &str| -> Vec<(String, bool)> {
            keys_line(t)
                .spans
                .iter()
                .map(|sp| {
                    let bright = sp.style == theme::bold(theme::BRIGHT);
                    (sp.content.to_string(), bright)
                })
                .collect()
        };
        let keys = |t: &str| -> Vec<String> {
            parts(t)
                .into_iter()
                .filter(|(_, b)| *b)
                .map(|(s, _)| s)
                .collect()
        };
        assert_eq!(
            keys("tab next field · enter checks and adds · esc cancels"),
            ["tab", "enter", "esc"]
        );
        assert_eq!(
            keys("j/k scroll · esc or ctrl-g back to the form"),
            ["j/k", "esc or ctrl-g"]
        );
        assert_eq!(keys("ctrl-g shows how to set up ssh"), ["ctrl-g"]);
        assert_eq!(
            keys("b new image · any other key closes"),
            ["b", "any other key"]
        );
        assert_eq!(keys("esc closes; the removal goes on"), ["esc"]);
        // a part with no key stays faint
        assert_eq!(
            keys("o opens the page · paste only (typing is off) · enter stores"),
            ["o", "enter"]
        );
        assert_eq!(keys("discard your edits? y/n"), Vec::<String>::new());
        // the text itself is unchanged
        let t = "a saves anyway · r checks again · e edits · esc closes";
        let joined: String = parts(t).into_iter().map(|(s, _)| s).collect();
        assert_eq!(joined, t);
    }
}
