//! Left part: computers, their projects and the agents working in them, then the usage block.

use super::super::agents::{AgentKey, AgentState};
use super::super::layout::Part;
use super::super::state::App;
use super::super::theme;
use super::{Hit, HitMap, Row, computer_name, frame, paint_rows, ticket_agent_glyph, title, usage};
use crate::ticket::Status;
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use serde_json::Value;
use std::collections::BTreeSet;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

pub fn draw(f: &mut Frame, hits: &mut HitMap, app: &App, area: Rect, focused: bool) {
    let inner = frame(f, hits, area, Part::Left, title("projects"), focused);
    if inner.width == 0 || inner.height == 0 {
        return;
    }
    let want = usage::height(app, inner.width);
    let ub = want.min(inner.height.saturating_sub(inner.height / 3));
    let tree = Rect::new(inner.x, inner.y, inner.width, inner.height - ub);
    paint_rows(f, hits, tree, tree_rows(app), 0);
    usage::draw(
        f,
        app,
        Rect::new(inner.x, inner.bottom() - ub, inner.width, ub),
    );
}

/// Project names: the registered ones, else those the tickets name.
pub fn project_names(app: &App) -> Vec<String> {
    let mut v: Vec<String> = app
        .projects
        .iter()
        .filter_map(|p| p.get("name").and_then(Value::as_str).map(String::from))
        .collect();
    if v.is_empty() {
        let set: BTreeSet<_> = app
            .tickets
            .iter()
            .filter_map(|t| t.project.clone())
            .collect();
        v = set.into_iter().collect();
    }
    v
}

/// Is the computer seen in the last 2 minutes? Unknown counts as seen.
fn computer_on(c: Option<&Value>) -> bool {
    let seen = c
        .and_then(|c| c.get("seen"))
        .and_then(Value::as_str)
        .and_then(|s| OffsetDateTime::parse(s, &Rfc3339).ok());
    match seen {
        Some(t) => (OffsetDateTime::now_utc() - t).whole_seconds() < 120,
        None => true,
    }
}

fn tree_rows(app: &App) -> Vec<Row> {
    let mut rows = vec![];
    let comp = app.computers.as_ref().and_then(|c| c.get(0));
    let on = computer_on(comp);
    let local = comp
        .and_then(|c| c.get("local"))
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let mut spans = vec![
        Span::styled(
            "● ",
            theme::fg(if on { theme::DONE } else { theme::FAILED }),
        ),
        Span::styled(computer_name(app), theme::bold(theme::BRIGHT)),
        Span::styled(
            if !on {
                "  off"
            } else if local {
                "  local"
            } else {
                "  ssh"
            },
            if on {
                theme::faint()
            } else {
                theme::fg(theme::FAILED)
            },
        ),
    ];
    if spans.is_empty() {
        spans.push(Span::raw(""));
    }
    rows.push(Row::new(Line::from(spans)));

    let names = project_names(app);
    if names.is_empty() {
        rows.push(Row::new(Line::styled("  no projects", theme::faint())));
    }
    for name in names {
        let lanes = app.all_lanes(&name);
        let count = |s: Status| {
            lanes[0]
                .iter()
                .chain(lanes[1].iter())
                .filter(|t| t.status == s)
                .count()
        };
        let (asks, work, blocked) = (
            count(Status::NeedsYou),
            count(Status::Working),
            count(Status::Blocked),
        );
        let letter = name
            .chars()
            .next()
            .unwrap_or('?')
            .to_uppercase()
            .to_string();
        let tile = Style::default()
            .fg(theme::paint(theme::BG))
            .bg(theme::tile_color(&name));
        let sel = app.project.as_deref() == Some(name.as_str());
        let mut spans = vec![
            Span::raw(" "),
            Span::styled(format!(" {letter} "), tile),
            Span::raw(" "),
            Span::styled(
                name.clone(),
                if sel {
                    theme::bold(theme::BRIGHT)
                } else {
                    theme::text()
                },
            ),
        ];
        for (n, glyph, color) in [
            (asks, '◉', theme::NEEDS_YOU),
            (work, '●', theme::WORKING),
            (blocked, '✕', theme::FAILED),
        ] {
            if n > 0 {
                spans.push(Span::styled(format!(" {glyph}{n}"), theme::fg(color)));
            }
        }
        let token = lanes[0].iter().chain(lanes[1].iter()).any(|t| {
            t.status == Status::Blocked
                && t.blocked_kind.as_deref() == Some(crate::github_token::GITHUB_TOKEN_KIND)
        });
        if token {
            spans.push(Span::styled(" 🔑 token", theme::fg(theme::NEEDS_YOU)));
        }
        rows.push(
            Row::new(Line::from(spans))
                .hit(Hit::Project(name.clone()))
                .selected(sel),
        );

        if sel && app.ticket.is_none() {
            if let Some(h) = crate::tui::token_box::project_hint(app, &name) {
                rows.push(Row::new(Line::from(vec![
                    Span::raw("    "),
                    Span::styled(h, theme::faint()),
                ])));
            }
        }
        if let Some(d) = app
            .projects
            .iter()
            .find(|p| p.get("name").and_then(Value::as_str) == Some(name.as_str()))
            .and_then(|p| p.get("github_token")?.get("days_left")?.as_i64())
            .filter(|d| *d <= 7)
        {
            let text = match d {
                ..=0 => "⚠ token expired".to_string(),
                1 => "⚠ token expires in 1 day".to_string(),
                d => format!("⚠ token expires in {d} days"),
            };
            rows.push(Row::new(Line::from(vec![
                Span::raw("    "),
                Span::styled(text, theme::fg(theme::NEEDS_YOU)),
            ])));
        }

        for t in lanes[0].iter().chain(lanes[1].iter()) {
            if !matches!(t.status, Status::Working | Status::NeedsYou) {
                continue;
            }
            let asking = t.status == Status::NeedsYou;
            let key = AgentKey::Main;
            let sel = app.ticket.as_deref() == Some(t.id.as_str()) && app.agent == key;
            let mut spans = vec![Span::raw("    ")];
            if asking {
                spans.push(Span::styled("◉ ", theme::fg(theme::NEEDS_YOU)));
                spans.push(Span::styled(t.id.clone(), theme::text()));
                spans.push(Span::styled("  agent asks", theme::fg(theme::NEEDS_YOU)));
            } else {
                let (g, c) = ticket_agent_glyph(app, &t.id, AgentState::Working);
                spans.push(Span::styled(format!("{g} "), theme::fg(c)));
                spans.push(Span::styled(t.id.clone(), theme::text()));
                spans.push(Span::styled("  main", theme::faint()));
            }
            rows.push(
                Row::new(Line::from(spans))
                    .hit(Hit::Agent(t.id.clone(), key))
                    .selected(sel),
            );
            let Some(agents) = app.agents.get(&t.id) else {
                continue;
            };
            for a in agents
                .list()
                .into_iter()
                .filter(|a| a.key != AgentKey::Main)
            {
                let (g, c) = ticket_agent_glyph(app, &t.id, a.state);
                let sel = app.ticket.as_deref() == Some(t.id.as_str()) && app.agent == a.key;
                let line = Line::from(vec![
                    Span::raw("      "),
                    Span::styled(format!("{g} "), theme::fg(c)),
                    Span::styled(a.label.clone(), theme::text()),
                ]);
                rows.push(
                    Row::new(line)
                        .hit(Hit::Agent(t.id.clone(), a.key.clone()))
                        .selected(sel),
                );
            }
        }
    }
    rows
}
