//! The bottom line: counts on the left, the keys of what is on screen on the right. No
//! background.

use super::super::layout::Part;
use super::super::state::{App, LiveFocus};
use super::super::theme;
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use serde_json::Value;
use std::time::Instant;

/// What fills the screen, which decides the keys the hint shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Screen {
    /// The normal layout of parts.
    Main,
    /// One part zoomed to the whole screen.
    Zoom(Part),
    /// The MCP panel; `confirming` while it asks y/n.
    Mcp { confirming: bool },
}

type Hint = &'static [(&'static str, &'static str)];

/// (key, word) pairs of the hint on the right; the keys are bright. Pairs drop from the
/// front when the line is short, so the last ones stay.
const MAIN: Hint = &[
    ("[", "projects"),
    ("-", "board"),
    ("]", "details"),
    ("z", "zoom"),
    ("n", "next needs you"),
    ("⌘K", "jump"),
    (":q", "quit"),
    ("?", "keys"),
];
const ZOOM_LEFT: Hint = &[
    ("J/K", "project"),
    ("N", "new project"),
    ("j/k", "move"),
    ("z/esc", "unzoom"),
    (":q", "quit"),
    ("?", "keys"),
];
const ZOOM_BOARD: Hint = &[
    ("H/L", "move card"),
    ("q", "queue"),
    ("c", "new"),
    ("enter", "open"),
    ("h/l", "lane"),
    ("j/k", "card"),
    ("z/esc", "unzoom"),
    (":q", "quit"),
    ("?", "keys"),
];
const ZOOM_DETAILS: Hint = &[
    ("e", "edit"),
    ("enter", "open"),
    ("j/k", "scroll"),
    ("z/esc", "unzoom"),
    (":q", "quit"),
    ("?", "keys"),
];
/// The zoomed live part with the keys on the transcript.
const ZOOM_LIVE: Hint = &[
    ("t", "shell"),
    ("L", "split"),
    ("i", "type"),
    ("G", "follow end"),
    ("enter", "fold"),
    ("{/}", "block"),
    ("j/k", "scroll"),
    ("h", "agents"),
    ("z/esc", "unzoom"),
    (":q", "quit"),
    ("?", "keys"),
];
/// The zoomed live part with the keys on the agents list.
const ZOOM_LIVE_LIST: Hint = &[
    ("t", "shell"),
    ("L", "split"),
    ("i", "type"),
    ("enter", "show"),
    ("j/k", "agent"),
    ("l", "transcript"),
    ("z/esc", "unzoom"),
    (":q", "quit"),
    ("?", "keys"),
];
const MCP: Hint = &[
    ("o", "osh stop"),
    ("s", "osh start"),
    ("x", "remove"),
    ("r", "register"),
    ("S", "start server"),
    ("j/k", "computer"),
    ("esc", "close"),
];
const MCP_CONFIRM: Hint = &[("y", "yes"), ("n/esc", "cancel")];

fn hint_for(screen: Screen, app: &App) -> Hint {
    match screen {
        Screen::Zoom(Part::Live) if app.live_focus == LiveFocus::List => ZOOM_LIVE_LIST,
        Screen::Main => MAIN,
        Screen::Zoom(Part::Left) => ZOOM_LEFT,
        Screen::Zoom(Part::Board) => ZOOM_BOARD,
        Screen::Zoom(Part::Details) => ZOOM_DETAILS,
        Screen::Zoom(Part::Live) => ZOOM_LIVE,
        Screen::Mcp { confirming: false } => MCP,
        Screen::Mcp { confirming: true } => MCP_CONFIRM,
    }
}

pub fn draw(f: &mut Frame, app: &App, area: Rect, screen: Screen) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let needs = app.needs_you_count();
    let today = app
        .cost
        .as_ref()
        .and_then(|c| c.get("total_usd"))
        .and_then(Value::as_f64)
        .unwrap_or(0.0);
    let mut left = vec![
        Span::styled(
            format!("{needs} need you"),
            if needs > 0 {
                theme::bold(theme::NEEDS_YOU)
            } else {
                theme::faint()
            },
        ),
        Span::raw("  "),
        Span::styled(
            format!("{} working", app.working_count()),
            theme::fg(theme::WORKING),
        ),
        Span::raw("  "),
        Span::styled(format!("{} today", theme::usd(today)), theme::text()),
        Span::raw("  "),
        Span::styled(app.computer.clone(), theme::faint()),
    ];
    if let Some(t) = app.flash_text(Instant::now()) {
        left.push(Span::raw("  "));
        left.push(Span::styled(t.to_string(), theme::bright()));
    }
    if let Some(q) = app.search.as_deref().filter(|q| !q.is_empty()) {
        left.push(Span::raw("  "));
        left.push(Span::styled(format!("/ {q}"), theme::fg(theme::AMBER)));
    }
    let left_w: usize = left.iter().map(Span::width).sum();

    let room = (area.width as usize).saturating_sub(left_w + 2);
    let hint = fit_hint(hint_for(screen, app), room);

    f.render_widget(Paragraph::new(Line::from(left)), area);
    if !hint.is_empty() {
        f.render_widget(Paragraph::new(Line::from(hint).right_aligned()), area);
    }
}

/// The hint pairs that fit in `room` columns: pairs are dropped from the front, so the
/// last ones (`? keys`, `esc close`) stay. Empty when not even the last fits.
fn fit_hint(pairs: Hint, room: usize) -> Vec<Span<'static>> {
    for first in 0..pairs.len() {
        let mut hint = vec![];
        for (i, (k, w)) in pairs[first..].iter().enumerate() {
            if i > 0 {
                hint.push(Span::raw(" "));
            }
            hint.push(Span::styled(*k, theme::bold(theme::BRIGHT)));
            hint.push(Span::styled(format!(" {w}"), theme::faint()));
        }
        if hint.iter().map(Span::width).sum::<usize>() <= room {
            return hint;
        }
    }
    vec![]
}
