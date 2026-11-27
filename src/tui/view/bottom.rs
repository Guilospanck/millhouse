//! The bottom line: counts on the left, the keys of what is on screen on the right. No
//! background.

use super::super::layout::Part;
use super::super::state::{App, LiveFocus, LiveTab};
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
    /// The normal layout of parts, this one focused.
    Focus(Part),
    /// One part zoomed to the whole screen.
    Zoom(Part),
    /// The MCP panel; `confirming` while it asks y/n.
    Mcp { confirming: bool },
}

type Hint = &'static [(&'static str, &'static str)];

/// (key, word) pairs of the hint on the right; the keys are bright. Pairs drop from the
/// front when the line is short, so the last ones stay. Not zoomed, the hint is
/// [`GLOBAL`], the focused part's keys, then [`TAIL_FOCUS`]; zoomed, the part's keys then
/// [`TAIL_ZOOM`].
const GLOBAL: Hint = &[
    ("[", "projects"),
    ("-", "board"),
    ("]", "details"),
    ("n", "next needs you"),
    ("⌘K", "jump"),
];
const TAIL_FOCUS: Hint = &[("z", "zoom"), (":q", "quit"), ("?", "keys")];
const TAIL_ZOOM: Hint = &[("z/esc", "unzoom"), (":q", "quit"), ("?", "keys")];
const LEFT: Hint = &[("J/K", "project"), ("N", "new project"), ("j/k", "move")];
const BOARD: Hint = &[
    ("H/L", "move card"),
    ("q", "queue"),
    ("c", "new"),
    ("enter", "open"),
    ("h/l", "lane"),
    ("j/k", "card"),
];
const DETAILS: Hint = &[("e", "edit"), ("enter", "open"), ("j/k", "scroll")];
/// The live part, `claude` tab, the part focused (not in the session).
const LIVE_CLAUDE: Hint = &[
    ("enter/i", "go in"),
    ("v", "steps"),
    ("tab", "next session"),
    ("t", "shell"),
    ("p", "hand back"),
];
/// In the session every key but `ctrl-]` goes to Claude.
const IN_SESSION: Hint = &[("ctrl-]", "leave the session")];
/// The live part, `steps` tab, with the keys on the transcript.
const LIVE: Hint = &[
    ("v", "claude"),
    ("t", "shell"),
    ("i", "type"),
    ("G", "follow end"),
    ("enter", "fold"),
    ("{/}", "block"),
    ("j/k", "scroll"),
    ("h", "agents"),
];
/// The live part, `steps` tab, with the keys on the agents list.
const LIVE_LIST: Hint = &[
    ("v", "claude"),
    ("i", "type"),
    ("enter", "open"),
    ("j/k", "agent"),
    ("l", "transcript"),
    ("t", "shell"),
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

/// The keys of a part: the same zoomed or focused.
fn part_keys(p: Part, app: &App) -> Hint {
    match p {
        Part::Left => LEFT,
        Part::Board => BOARD,
        Part::Details => DETAILS,
        Part::Live if app.live_tab == LiveTab::Claude => LIVE_CLAUDE,
        Part::Live if app.live_focus == LiveFocus::List => LIVE_LIST,
        Part::Live => LIVE,
    }
}

fn hint_for(screen: Screen, app: &App) -> Vec<(&'static str, &'static str)> {
    let live = |p| p == Part::Live && app.in_session;
    match screen {
        Screen::Focus(p) | Screen::Zoom(p) if live(p) => IN_SESSION.to_vec(),
        Screen::Focus(p) => [GLOBAL, part_keys(p, app), TAIL_FOCUS].concat(),
        Screen::Zoom(p) => [part_keys(p, app), TAIL_ZOOM].concat(),
        Screen::Mcp { confirming: false } => MCP.to_vec(),
        Screen::Mcp { confirming: true } => MCP_CONFIRM.to_vec(),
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
    let hint = fit_hint(&hint_for(screen, app), room);

    f.render_widget(Paragraph::new(Line::from(left)), area);
    if !hint.is_empty() {
        f.render_widget(Paragraph::new(Line::from(hint).right_aligned()), area);
    }
}

/// The hint pairs that fit in `room` columns: pairs are dropped from the front, so the
/// last ones (`? keys`, `esc close`) stay. Empty when not even the last fits.
fn fit_hint(pairs: &[(&'static str, &'static str)], room: usize) -> Vec<Span<'static>> {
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
