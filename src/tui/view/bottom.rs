//! The bottom line: counts on the left, the main keys on the right. No background.

use super::super::state::App;
use super::super::theme;
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use serde_json::Value;
use std::time::Instant;

/// (key, word) pairs of the hint on the right; the keys are bright.
const HINT: [(&str, &str); 7] = [
    ("[", "projects"),
    ("-", "board"),
    ("]", "details"),
    ("z", "zoom"),
    ("n", "next needs you"),
    ("⌘K", "jump"),
    ("?", "keys"),
];

pub fn draw(f: &mut Frame, app: &App, area: Rect) {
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
    ];
    if let Some(t) = app.flash_text(Instant::now()) {
        left.push(Span::raw("  "));
        left.push(Span::styled(t.to_string(), theme::bright()));
    }
    let left_w: usize = left.iter().map(Span::width).sum();

    let mut hint = vec![];
    for (i, (k, w)) in HINT.iter().enumerate() {
        if i > 0 {
            hint.push(Span::raw(" "));
        }
        hint.push(Span::styled(*k, theme::bold(theme::BRIGHT)));
        hint.push(Span::styled(format!(" {w}"), theme::faint()));
    }
    let hint_w: usize = hint.iter().map(Span::width).sum();

    f.render_widget(Paragraph::new(Line::from(left)), area);
    if left_w + hint_w + 2 <= area.width as usize {
        f.render_widget(Paragraph::new(Line::from(hint).right_aligned()), area);
    }
}
