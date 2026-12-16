//! The live part is the agents view: every agent on the left (scrolling), the selected
//! agent's session on the right (spec §1).

use super::super::agents_view::{
    AgentMark, AgentRow, ListLine, agent_rows, last_output_line, list_lines, scroll_for,
};
use super::super::pane::PaneState;
use super::super::state::App;
use super::super::theme::{self, truncate};
use super::{Hit, HitMap, frame, runner_entry, title};
use crate::runner_state::{StepProgress, steering_line};
use ratatui::Frame;
use ratatui::layout::{Alignment, Rect};
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Clear, Paragraph, Scrollbar, ScrollbarOrientation, ScrollbarState};
use serde_json::Value;
use tui_term::widget::{Cursor, PseudoTerminal};

/// Columns of the agents list.
const LIST_WIDTH: u16 = 30;
/// Below this many columns inside the part the list takes 40% instead.
const LIST_WIDE: u16 = 75;
const LIST_MIN: u16 = 18;

/// The columns the list takes in a part `inner` columns wide.
fn list_width(inner: u16) -> u16 {
    let w = if inner >= LIST_WIDE {
        LIST_WIDTH
    } else {
        (inner * 2 / 5).max(LIST_MIN)
    };
    w.min(inner.saturating_sub(2))
}

fn mark(m: AgentMark) -> (char, u32) {
    match m {
        AgentMark::Working => ('●', theme::WORKING),
        AgentMark::NeedsYou => ('◆', theme::NEEDS_YOU),
        AgentMark::Preparing => ('◌', theme::IN_REVIEW),
        AgentMark::Idle => ('○', theme::FAINT),
    }
}

/// `s` cut to at most `n` characters, with `…` where it was cut.
fn ell(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        s.to_string()
    } else {
        let mut t: String = s.chars().take(n.saturating_sub(1)).collect();
        if n > 0 {
            t.push('…');
        }
        t
    }
}

/// `focused`: the live part has the keys (zoomed, or focused with nothing zoomed).
pub fn draw(f: &mut Frame, hits: &mut HitMap, app: &App, area: Rect, focused: bool) {
    let inner = frame(f, hits, area, super::Part::Live, title("agents"), focused);
    if inner.width == 0 || inner.height == 0 {
        return;
    }
    let rows = agent_rows(app);
    let lw = list_width(inner.width);
    let list = Rect::new(inner.x, inner.y, lw, inner.height);
    draw_list(f, hits, app, &rows, list);
    let rule = vec![Line::styled("│", theme::fg(theme::FRAME)); inner.height as usize];
    f.render_widget(
        Paragraph::new(rule),
        Rect::new(list.right(), inner.y, 1, inner.height),
    );
    let x = list.right() + 1;
    let right = Rect::new(x, inner.y, inner.right().saturating_sub(x), inner.height);
    draw_session(f, hits, app, &rows, right);
}

fn draw_list(f: &mut Frame, hits: &mut HitMap, app: &App, rows: &[AgentRow], r: Rect) {
    let h = r.height as usize;
    app.agents_height.set(r.height);
    if rows.is_empty() {
        let text = truncate("no agents", r.width as usize);
        f.render_widget(Paragraph::new(Line::styled(text, theme::faint())), r);
        return;
    }
    let lines = list_lines(rows);
    let overflow = lines.len() > h;
    // the last column is the scrollbar's, so the text does not move when it shows
    let w = (r.width as usize).saturating_sub(usize::from(overflow));
    // the selection is shown whenever it or the height changed (first draw, resize, unzoom);
    // the wheel moves the view freely in between
    let key = (app.agent_sel.clone(), r.height);
    let mut scroll = app.agents_scroll.get();
    if *app.agents_seen.borrow() != key {
        scroll = scroll_for(rows, app.agent_sel.as_deref(), h, scroll);
        *app.agents_seen.borrow_mut() = key;
    }
    let scroll = scroll.min(lines.len().saturating_sub(h));
    app.agents_scroll.set(scroll);
    for (k, l) in lines.iter().skip(scroll).take(h).enumerate() {
        let y = r.y + k as u16;
        let row_rect = Rect::new(r.x, y, w as u16, 1);
        let (line, idx) = match *l {
            ListLine::Header(i) => (
                Line::styled(
                    ell(&format!("{} › {}", rows[i].computer, rows[i].project), w),
                    theme::faint(),
                ),
                None,
            ),
            ListLine::Title(i) => {
                let a = &rows[i];
                let (g, c) = mark(a.mark);
                let head = format!(" {} {}", a.ticket, a.title);
                let head = ell(&head, w.saturating_sub(2));
                let sel = app.agent_sel.as_deref() == Some(a.ticket.as_str());
                let style = if sel {
                    theme::bold(theme::BRIGHT)
                } else {
                    theme::text()
                };
                // ` <mark> <id> <title>`: the mark takes the place of the leading space
                (
                    Line::from(vec![
                        Span::styled(format!(" {g}"), theme::fg(c)),
                        Span::styled(head, style),
                    ]),
                    Some(i),
                )
            }
            ListLine::Step(i) => (
                Line::styled(ell(&format!("   {}", rows[i].step_line), w), theme::faint()),
                Some(i),
            ),
        };
        let selected =
            idx.is_some_and(|i| app.agent_sel.as_deref() == Some(rows[i].ticket.as_str()));
        let base = if selected {
            Style::default().bg(theme::paint(theme::SELECTION))
        } else {
            Style::default()
        };
        f.render_widget(Paragraph::new(line).style(base), row_rect);
        if let Some(i) = idx {
            hits.push(row_rect, Hit::AgentRow(rows[i].ticket.clone()));
        }
    }
    if overflow {
        let bar = Scrollbar::new(ScrollbarOrientation::VerticalRight)
            .begin_symbol(None)
            .end_symbol(None)
            .track_symbol(Some("│"))
            .track_style(theme::fg(theme::FRAME))
            .thumb_symbol("┃")
            .thumb_style(theme::fg(theme::TEXT));
        let mut state = ScrollbarState::new(lines.len() - h)
            .viewport_content_length(h)
            .position(scroll);
        f.render_stateful_widget(bar, r, &mut state);
    }
}

/// The text in the middle of `area`; it wraps when the area is narrower than it.
fn centred(f: &mut Frame, area: Rect, text: &str) {
    if area.height == 0 || area.width == 0 {
        return;
    }
    let mut lines = theme::wrap(text, area.width as usize);
    lines.truncate(area.height as usize);
    let y = area.y + (area.height - lines.len() as u16) / 2;
    for (i, l) in lines.into_iter().enumerate() {
        f.render_widget(
            Paragraph::new(Line::styled(l, theme::faint())).alignment(Alignment::Center),
            Rect::new(area.x, y + i as u16, area.width, 1),
        );
    }
}

/// The steering banner of the ticket's step, from the runner's entry for it.
fn steering_banner(app: &App, id: &str) -> Option<String> {
    let e = runner_entry(app, id)?;
    let p = StepProgress {
        index: usize::try_from(e.get("index")?.as_u64()?).ok()?,
        steering: e.get("steering").and_then(Value::as_bool).unwrap_or(false),
        held: e.get("held").and_then(Value::as_bool).unwrap_or(false),
        ready: e.get("ready").and_then(Value::as_str).map(str::to_string),
        ..StepProgress::default()
    };
    steering_line(&p)
}

/// The step a row is on, without its count or last output line.
fn step_name(step_line: &str) -> &str {
    let head = step_line.split(" · ").next().unwrap_or(step_line);
    match head.rsplit_once(' ') {
        Some((name, n)) if n.contains('/') => name,
        _ => head,
    }
}

/// The right side: a header line, then the selected agent's session pane.
fn draw_session(f: &mut Frame, hits: &mut HitMap, app: &App, rows: &[AgentRow], r: Rect) {
    if r.width == 0 || r.height == 0 {
        return;
    }
    let Some(row) = app
        .agent_sel
        .as_deref()
        .and_then(|id| rows.iter().find(|a| a.ticket == id))
    else {
        // a board ticket that is not an agent says so (with its prepare line, if any)
        let Some(id) = app.ticket.as_deref() else {
            return centred(f, r, "no agent selected");
        };
        let head = Rect::new(r.x, r.y, r.width, 1);
        let text = ell(&format!(" {id} · no agent"), r.width as usize);
        f.render_widget(
            Paragraph::new(Line::styled(text, theme::bold(theme::BRIGHT))),
            head,
        );
        if let Some(l) = last_output_line(app, id) {
            let body = Rect::new(r.x, r.y + 1, r.width, r.height - 1);
            centred(f, body, &ell(&format!("prepare · {l}"), r.width as usize));
        }
        return;
    };
    let head = Rect::new(r.x, r.y, r.width, 1);
    let body = Rect::new(r.x, r.y + 1, r.width, r.height - 1);
    let name = if row.has_session {
        "claude"
    } else {
        "no session yet"
    };
    let mut left = format!(" {} · {name}", row.ticket);
    if let Some(b) = steering_banner(app, &row.ticket) {
        left.push_str(" · ");
        left.push_str(&b);
    }
    let note = if !row.has_session {
        String::new()
    } else if app.session_paused() {
        "● keys paused · ctrl-] leaves".to_string()
    } else if app.in_session {
        "● in session · ctrl-] leaves".to_string()
    } else {
        "enter: go in".to_string()
    };
    let room = head.width as usize;
    let in_session = app.in_session;
    // the banner wins over the `enter: go in` hint; in the session the note says how to leave
    let note = if (in_session && note.chars().count() > room)
        || (!in_session && left.chars().count() + 1 + note.chars().count() > room)
    {
        if in_session {
            "ctrl-] leaves".to_string()
        } else {
            String::new()
        }
    } else {
        note
    };
    let note_w = note.chars().count();
    let left = ell(&left, room.saturating_sub(note_w + usize::from(note_w > 0)));
    let pad = room.saturating_sub(left.chars().count() + note_w);
    let note_style = if in_session {
        theme::bold(theme::YOU)
    } else {
        theme::faint()
    };
    let mut spans = vec![Span::styled(left, theme::bold(theme::BRIGHT))];
    if note_w > 0 && note_w <= room {
        spans.push(Span::raw(" ".repeat(pad)));
        spans.push(Span::styled(note, note_style));
    }
    f.render_widget(Paragraph::new(Line::from(spans)), head);
    if body.height == 0 {
        return;
    }
    if !row.has_session {
        let text = if row.on_claude_step {
            "the agent's session is starting…".to_string()
        } else {
            format!(
                "the agent starts when {} is done",
                step_name(&row.step_line)
            )
        };
        return centred(f, body, &text);
    }
    app.pane_size.set((body.width, body.height));
    app.pane_origin.set((body.x, body.y));
    hits.push(body, Hit::Pane);
    let Some(pane) = app.panes.get(&row.ticket) else {
        return centred(f, body, "connecting to the agent's session…");
    };
    match &pane.state {
        PaneState::Connecting => centred(f, body, "connecting to the agent's session…"),
        PaneState::Ended => centred(f, body, "the session's terminal closed · enter to reopen"),
        PaneState::Closed => centred(f, body, "session closed · enter to resume"),
        state => {
            let cursor = Cursor::default().visibility(app.in_session);
            f.render_widget(
                PseudoTerminal::new(pane.parser.screen()).cursor(cursor),
                body,
            );
            if let PaneState::Lost(why) = state {
                let row = Rect::new(body.x, body.bottom() - 1, body.width, 1);
                let text = truncate(
                    &format!("connection lost ({why}) · retrying"),
                    row.width as usize,
                );
                f.render_widget(Clear, row);
                f.render_widget(
                    Paragraph::new(Line::styled(text, theme::fg(theme::FAILED))),
                    row,
                );
            }
        }
    }
}
