//! Live part: the agent you follow, as tabs over a feed of its events.

use super::super::agents::{AgentKey, AgentState, Agents};
use super::super::layout::Part;
use super::super::state::App;
use super::super::theme::{self, truncate, usd};
use super::{Hit, HitMap, agent_glyph, computer_name, frame, runner_entry, title};
use crate::live::Event;
use crate::ticket::Status;
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use serde_json::Value;

pub fn draw(f: &mut Frame, hits: &mut HitMap, app: &App, area: Rect, focused: bool) {
    let followed = app.followed.as_deref().and_then(|id| app.find(id));
    let name = match followed {
        Some(t) => live_title(app, &t.id, t.title.as_deref()),
        None => "live".to_string(),
    };
    let inner = frame(f, hits, area, Part::Live, title(name), focused);
    if inner.width == 0 || inner.height == 0 {
        return;
    }
    let Some(t) = followed else {
        let text = match &app.project {
            Some(p) => format!("no agent working in {p}"),
            None => "no agent working".to_string(),
        };
        f.render_widget(Paragraph::new(Line::styled(text, theme::faint())), inner);
        return;
    };
    let empty = Agents::new();
    let agents = app.agents.get(&t.id).unwrap_or(&empty);
    let mut list = agents.list();
    if list.is_empty() {
        list.push(super::super::agents::AgentView {
            key: AgentKey::Main,
            label: "main".into(),
            state: AgentState::Working,
            cost_usd: None,
            started: None,
        });
    }

    // tabs
    let mut x = inner.x;
    for a in &list {
        let (g, c) = agent_glyph(a.state, app.tick);
        let label = format!(" {g} {} ", a.label);
        let w = (label.chars().count() as u16).min(inner.right().saturating_sub(x));
        if w == 0 {
            break;
        }
        let sel = a.key == app.agent;
        let base = if sel {
            Style::default().bg(theme::paint(theme::SELECTION))
        } else {
            Style::default()
        };
        let line = Line::from(vec![
            Span::raw(" "),
            Span::styled(g.to_string(), theme::fg(c)),
            Span::styled(
                format!(" {} ", a.label),
                if sel {
                    theme::bold(theme::BRIGHT)
                } else {
                    theme::text()
                },
            ),
        ]);
        let r = Rect::new(x, inner.y, w, 1);
        f.render_widget(Paragraph::new(line).style(base), r);
        hits.push(r, Hit::Tab(a.key.clone()));
        x += w;
    }

    // feed: the newest lines that fit
    let feed = Rect::new(
        inner.x,
        inner.y + 1,
        inner.width,
        inner.height.saturating_sub(1),
    );
    if feed.height == 0 {
        return;
    }
    let lines = feed_window(
        &all_feed_lines(agents, &app.agent, app.search.as_deref()),
        feed.height as usize,
        app.live_scroll,
    );
    let pad = feed.height as usize - lines.len();
    let r = Rect::new(
        feed.x,
        feed.y + pad as u16,
        feed.width,
        feed.height - pad as u16,
    );
    f.render_widget(Paragraph::new(lines), r);
}

fn live_title(app: &App, id: &str, name: Option<&str>) -> String {
    // the spinner only while the ticket works; afterwards the glyph of where it ended up
    let glyph = match app.find(id).map(|t| t.status) {
        Some(Status::Working) | None => theme::spinner(app.tick),
        Some(Status::NeedsYou) => '◉',
        Some(Status::Blocked) => '✕',
        Some(Status::InReview) => '◆',
        Some(Status::Done) => '✓',
        Some(Status::Queued | Status::Backlog) => '◌',
    };
    let mut s = format!("{glyph} {id}");
    if let Some(n) = name {
        s.push(' ');
        s.push_str(n);
    }
    if app.live_scroll > 0 {
        s.push_str(" · scrolled (G follows)");
    }
    if let Some(e) = runner_entry(app, id) {
        if let (Some(step), Some(i), Some(n)) = (
            e.get("step").and_then(Value::as_str),
            e.get("index").and_then(Value::as_u64),
            e.get("total").and_then(Value::as_u64),
        ) {
            s.push_str(&format!(" · {step} {i}/{n}"));
        }
        s.push_str(&format!(" · {}", computer_name(app)));
        if let Some(c) = e.get("spent_usd").and_then(Value::as_f64) {
            s.push_str(&format!(" · {}", usd(c)));
        }
    }
    s
}

/// Every display line of the chosen agent's events; with a search, only the lines that
/// contain it (case-insensitive).
fn all_feed_lines(agents: &Agents, key: &AgentKey, search: Option<&str>) -> Vec<Line<'static>> {
    let needle = search.filter(|s| !s.is_empty()).map(str::to_lowercase);
    agents
        .events_for(key)
        .flat_map(event_lines)
        .filter(|l| {
            needle.as_ref().is_none_or(|n| {
                l.spans
                    .iter()
                    .map(|s| s.content.as_ref())
                    .collect::<String>()
                    .to_lowercase()
                    .contains(n)
            })
        })
        .collect()
}

/// The `max` lines that end `scroll` lines before the end of `lines`.
fn feed_window(lines: &[Line<'static>], max: usize, scroll: usize) -> Vec<Line<'static>> {
    let end = lines.len().saturating_sub(scroll);
    lines[end.saturating_sub(max)..end].to_vec()
}

/// How many lines the followed ticket's feed has now (what the live scroll is bounded by).
pub fn feed_len(app: &App) -> usize {
    let Some(id) = app.followed.as_deref() else {
        return 0;
    };
    app.agents.get(id).map_or(0, |a| {
        all_feed_lines(a, &app.agent, app.search.as_deref()).len()
    })
}

fn first_lines(text: &str) -> impl Iterator<Item = String> + '_ {
    text.lines().take(20).map(|l| truncate(l, 400))
}

pub fn event_lines(e: &Event) -> Vec<Line<'static>> {
    match e {
        Event::Tool { tool, summary, .. } => vec![Line::from(vec![
            Span::styled(tool.clone(), theme::bold(theme::BRIGHT)),
            Span::styled(format!(" {summary}"), theme::text()),
        ])],
        Event::ToolResult { ok, head, .. } => {
            let c = if *ok { theme::DONE } else { theme::FAILED };
            let mark = if *ok { "↳ " } else { "✕ " };
            first_lines(head)
                .enumerate()
                .map(|(i, l)| {
                    let lead = if i == 0 { mark } else { "  " };
                    Line::styled(format!("  {lead}{l}"), theme::fg(c))
                })
                .collect()
        }
        Event::Text { text, .. } => first_lines(text)
            .map(|l| Line::styled(l, theme::text()))
            .collect(),
        Event::Output { text, .. } => first_lines(text)
            .map(|l| Line::styled(format!("  {l}"), theme::faint()))
            .collect(),
        Event::Note { text, .. } => first_lines(text)
            .map(|l| Line::styled(format!("· {l}"), theme::faint()))
            .collect(),
        Event::User { text, .. } => vec![Line::styled(
            format!("› {}", first_lines(text).next().unwrap_or_default()),
            theme::fg(theme::WORKING),
        )],
        Event::End {
            outcome,
            turns,
            cost_usd,
            ..
        } => {
            let mut s = format!("end: {outcome}");
            if let Some(t) = turns {
                s.push_str(&format!(" · {t} turns"));
            }
            if let Some(c) = cost_usd {
                s.push_str(&format!(" · {}", usd(*c)));
            }
            let c = if outcome == "success" {
                theme::DONE
            } else {
                theme::FAILED
            };
            vec![Line::styled(s, theme::fg(c))]
        }
        Event::Step {
            index,
            total,
            name,
            attempt,
            ..
        } => vec![Line::styled(
            format!("── step {name} {index}/{total} · try {attempt}"),
            theme::fg(theme::WORKING),
        )],
        Event::Waiting { why } => vec![Line::styled(
            format!("waiting: {why}"),
            theme::fg(theme::NEEDS_YOU),
        )],
    }
}
