//! The voice strip: what was heard, the steps, and the question that waits. It lies above
//! the bottom line, over whatever is on the screen.

use super::super::state::App;
use super::super::theme;
use super::super::voice::reach::Need;
use super::super::voice::{Mark, Voice};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::Line;
use ratatui::widgets::{Block, BorderType, Clear, Padding, Paragraph};
use std::time::Instant;
use unicode_width::UnicodeWidthChar;

fn add(out: &mut Vec<Line<'static>>, s: &str, w: usize, style: Style) {
    for l in theme::wrap(s, w) {
        // it counts characters, and some take two columns: nothing may be cut off unseen
        let (mut row, mut used) = (String::new(), 0);
        for c in l.chars() {
            let n = c.width().unwrap_or(0);
            if used + n > w {
                out.push(Line::styled(std::mem::take(&mut row), style));
                used = 0;
            }
            row.push(c);
            used += n;
        }
        out.push(Line::styled(row, style));
    }
}

fn rows(v: &Voice, w: usize) -> Vec<Line<'static>> {
    let mut out = vec![];
    if let Some(s) = v.state_text() {
        let s = if v.listening() {
            format!("● {s} · {} ends · esc cancels", v.key_name())
        } else {
            format!("● {s} · esc cancels")
        };
        add(&mut out, &s, w, theme::bold(theme::BRIGHT));
    }
    if let Some(s) = &v.said {
        add(&mut out, &format!("\"{s}\""), w, theme::faint());
    }
    for (m, s) in &v.trail.0 {
        let (sign, style) = match m {
            Mark::Done => ("✓", theme::text()),
            Mark::Failed => ("✗", theme::bright()),
            Mark::Declined => ("–", theme::faint()),
        };
        add(&mut out, &format!("{sign} {s}"), w, style);
    }
    for (now, s) in v.ahead() {
        if now {
            add(&mut out, &format!("▸ {s}"), w, theme::bright());
        } else {
            add(&mut out, &format!("· {s}"), w, theme::faint());
        }
    }
    if let Some((_, s)) = &v.note {
        add(&mut out, s, w, theme::bright());
    }
    if v.asks() {
        add(
            &mut out,
            "just say your answer · y / n · esc leaves it",
            w,
            theme::text(),
        );
    }
    out
}

/// The question, whole: it holds the exact text that would be sent.
fn question(v: &Voice, w: usize) -> Vec<Line<'static>> {
    let Some(q) = &v.question else { return vec![] };
    let mut out = vec![];
    for l in q.text.split('\n') {
        add(&mut out, l, w, theme::bold(theme::BRIGHT));
    }
    let how = match q.need {
        Need::Nothing | Need::Yes => "say yes or no · y / n",
        Need::Replace => "say \"yes, replace it\" or no · y / n",
        Need::Remove => "say \"yes, remove it\" or no · y / n",
    };
    add(&mut out, how, w, theme::text());
    out
}

/// The microphone's state, and what waits for an agent: one line at the right, on the row
/// above the bottom line (the parts' lower border).
fn corner(f: &mut Frame, v: &Voice, app: &App) {
    let area = f.area();
    let Some((on, s)) = v.corner(app) else { return };
    // what waits may be long; the microphone's state is its end, and stays
    let room = usize::from(area.width).saturating_sub(4);
    let n = s.chars().count();
    let s: String = if n > room {
        std::iter::once('…')
            .chain(s.chars().skip(n + 1 - room))
            .collect()
    } else {
        s
    };
    let w = Line::raw(&*s).width() as u16 + 2;
    let at = Rect::new(
        area.right().saturating_sub(w + 1),
        area.bottom() - 2,
        w.min(area.width),
        1,
    );
    let style = if on {
        theme::bold(theme::DONE)
    } else {
        theme::text()
    };
    f.render_widget(Clear, at);
    f.render_widget(
        Paragraph::new(format!(" {s} ")).style(style.bg(theme::paint(theme::BG))),
        at,
    );
}

pub fn draw(f: &mut Frame, v: &Voice, app: &App, now: Instant) {
    let area = f.area();
    if area.width < 20 || area.height < 6 {
        return;
    }
    corner(f, v, app);
    if !v.visible(now) {
        return;
    }
    let w = area.width.min(100);
    let inner = usize::from(w) - 4;
    // the row above the bottom line is the corner's
    let room = usize::from(area.height) - 4;
    let mut ask = question(v, inner);
    if ask.len() > room {
        // the last row says how to answer: it stays, and the cut is said
        let how = ask.pop();
        let more = ask.len() - (room - 2);
        ask.truncate(room - 2);
        ask.push(Line::styled(
            format!("… {more} more lines"),
            theme::bold(theme::BRIGHT),
        ));
        ask.extend(how);
    }
    // the newest rows count when not all fit
    let mut lines = rows(v, inner);
    let left = (room - ask.len()).min((room / 2).max(1));
    let cut = lines.len().saturating_sub(left);
    lines.drain(..cut);
    lines.extend(ask);
    if lines.is_empty() {
        return;
    }
    let h = lines.len() as u16 + 2;
    let at = Rect::new(area.x + (area.width - w) / 2, area.bottom() - 2 - h, w, h);
    f.render_widget(Clear, at);
    f.render_widget(
        Paragraph::new(lines).block(
            Block::bordered()
                .border_type(BorderType::Rounded)
                .border_style(theme::bright())
                .title(" voice ")
                .padding(Padding::horizontal(1))
                .style(theme::text().bg(theme::paint(theme::BG))),
        ),
        at,
    );
}
