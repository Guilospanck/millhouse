//! Left part: computers, their projects and the agents working in them, then the usage block.

use super::super::agents::{AgentKey, AgentState};
use super::super::layout::Part;
use super::super::state::App;
use super::super::theme;
use super::{Hit, HitMap, Row, frame, paint_rows, ticket_agent_glyph, title, usage};
use crate::computers::overview::{LinkState, Summary, header_note, project_needs};
use crate::computers::this_computer;
use crate::ticket::Status;
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use serde_json::Value;
use time::OffsetDateTime;

pub fn draw(f: &mut Frame, hits: &mut HitMap, app: &App, area: Rect, focused: bool) {
    let inner = frame(f, hits, area, Part::Left, title("projects"), focused);
    if inner.width == 0 || inner.height == 0 {
        return;
    }
    let want = usage::height(app, inner.width);
    let ub = want.min(inner.height.saturating_sub(inner.height / 3));
    let tree = Rect::new(inner.x, inner.y, inner.width, inner.height - ub);
    paint_rows(f, hits, tree, tree_rows(app, tree.width as usize), 0);
    usage::draw(
        f,
        app,
        Rect::new(inner.x, inner.bottom() - ub, inner.width, ub),
    );
}

/// Project names: the registered ones.
pub fn project_names(app: &App) -> Vec<String> {
    app.projects
        .iter()
        .filter_map(|p| p.get("name").and_then(Value::as_str).map(String::from))
        .collect()
}

/// The groups of the projects part: one per computer of the overview, in its order. Before
/// the first overview arrives, one `this Mac` group says it is connecting.
pub(super) fn tree_rows(app: &App, w: usize) -> Vec<Row> {
    let now = OffsetDateTime::now_utc();
    if app.overview.is_empty() {
        return group_rows(app, &Summary::idle(this_computer()), now, w);
    }
    app.overview
        .iter()
        .flat_map(|s| group_rows(app, s, now, w))
        .collect()
}

/// A computer's header and what it holds. The board's computer, once loaded and not off,
/// shows the board's projects, hints, tokens, agents and sub-agents; any other computer
/// shows what the overview says of it; an off one only its header.
pub(super) fn group_rows(app: &App, s: &Summary, now: OffsetDateTime, w: usize) -> Vec<Row> {
    let off = matches!(s.state, LinkState::Off | LinkState::NotRunning);
    let dot = match s.state {
        LinkState::Local | LinkState::Connected => theme::DONE,
        LinkState::Connecting | LinkState::Idle => theme::WORKING,
        LinkState::Off | LinkState::NotRunning => theme::FAILED,
    };
    // The board's computer (it holds the selected project, if any): `▸` and its name bold
    // bright; the others are drawn with a blank in its place and their name in normal text.
    let holds = s.name == app.computer;
    let mut rows = vec![
        Row::new(Line::from(vec![
            Span::styled(if holds { "▸ " } else { "  " }, theme::bold(theme::BRIGHT)),
            Span::styled("● ", theme::fg(dot)),
            Span::styled(
                s.name.clone(),
                if holds {
                    theme::bold(theme::BRIGHT)
                } else {
                    theme::text()
                },
            ),
            Span::styled(
                format!("  {}", header_note(s, now)),
                if off {
                    theme::fg(theme::FAILED)
                } else {
                    theme::faint()
                },
            ),
        ]))
        .hit(Hit::Computer(s.name.clone()))
        // the computer itself chosen (its whole board, or one with no projects): selected
        .selected(holds && (app.whole || app.project.is_none())),
    ];
    if off {
        return rows;
    }
    if s.name == app.computer && !app.off && !app.projects.is_empty() {
        board_rows(app, &s.name, &mut rows, w);
    } else {
        summary_rows(app, s, &mut rows, w);
    }
    rows
}

/// The rows of a computer known by the overview only.
fn summary_rows(app: &App, s: &Summary, rows: &mut Vec<Row>, w: usize) {
    if s.projects.is_empty() && matches!(s.state, LinkState::Local | LinkState::Connected) {
        // under the computer's name (past the `▸ ● `), so it reads as that computer's
        rows.push(Row::new(Line::styled("    no projects", theme::faint())));
    }
    for p in &s.projects {
        let sel =
            !app.whole && app.computer == s.name && app.project.as_deref() == Some(p.name.as_str());
        let mut spans = project_spans(&p.name, sel);
        if p.removing {
            spans.push(Span::styled(" removing", theme::faint()));
        }
        marks(&mut spans, p.needs_you, p.working, p.blocked);
        if p.token_blocked {
            spans.push(Span::styled(" 🔑 token", theme::fg(theme::NEEDS_YOU)));
        }
        context_tag(&mut spans, p.context.as_deref(), w);
        rows.push(
            Row::new(Line::from(spans))
                .hit(Hit::Project(s.name.clone(), p.name.clone()))
                .selected(sel),
        );
        if p.token_missing {
            rows.push(status_row(TOKEN_NEEDED.to_string(), theme::faint()));
        }
        if let Some(line) = &p.image {
            let style = if line.warn {
                theme::fg(theme::NEEDS_YOU)
            } else {
                theme::faint()
            };
            rows.push(status_row(line.text.clone(), style));
        }
        if let Some(text) = &p.token_warn {
            rows.push(status_row(text.clone(), theme::fg(theme::NEEDS_YOU)));
        }
        for a in s.agents.iter().filter(|a| {
            a.project == p.name && matches!(a.status, Status::Working | Status::NeedsYou)
        }) {
            let mut spans = vec![Span::raw("    ")];
            if a.status == Status::NeedsYou {
                spans.push(Span::styled("◉ ", theme::fg(theme::NEEDS_YOU)));
                spans.push(Span::styled(a.ticket.clone(), theme::text()));
                spans.push(Span::styled("  agent asks", theme::fg(theme::NEEDS_YOU)));
            } else {
                let (g, c) = super::agent_glyph(AgentState::Working, app.tick);
                spans.push(Span::styled(format!("{g} "), theme::fg(c)));
                spans.push(Span::styled(a.ticket.clone(), theme::text()));
                spans.push(Span::styled("  main", theme::faint()));
            }
            rows.push(
                Row::new(Line::from(spans)).hit(Hit::OtherAgent(s.name.clone(), a.ticket.clone())),
            );
        }
    }
}

/// ` <tile> <name>` of a project row.
fn project_spans(name: &str, sel: bool) -> Vec<Span<'static>> {
    let letter = name
        .chars()
        .next()
        .unwrap_or('?')
        .to_uppercase()
        .to_string();
    let tile = Style::default()
        .fg(theme::paint(theme::BG))
        .bg(theme::tile_color(name));
    vec![
        Span::raw(" "),
        Span::styled(format!(" {letter} "), tile),
        Span::raw(" "),
        Span::styled(
            name.to_string(),
            if sel {
                theme::bold(theme::BRIGHT)
            } else {
                theme::text()
            },
        ),
    ]
}

/// The context of a project of the board's computer, from its entry.
fn entry_context(app: &App, name: &str) -> Option<String> {
    app.projects
        .iter()
        .find(|p| p.get("name").and_then(Value::as_str) == Some(name))
        .and_then(|p| p.get("context").and_then(Value::as_str))
        .filter(|c| !c.is_empty())
        .map(String::from)
}

/// The context's name, in its colour, right after the project's name (the third span
/// after the tile). Narrow: the first letter alone, then nothing; the marks after it keep
/// their room.
fn context_tag(spans: &mut Vec<Span<'static>>, context: Option<&str>, w: usize) {
    let Some(c) = context else { return };
    let used: usize = spans.iter().map(|s| s.content.chars().count()).sum();
    let full = format!(" {c}");
    let short: String = std::iter::once(' ').chain(c.chars().next()).collect();
    let text = [full, short]
        .into_iter()
        .find(|t| used + t.chars().count() <= w);
    if let Some(t) = text {
        spans.insert(4, Span::styled(t, theme::fg(theme::context_hex(c))));
    }
}

/// The `◉n ●n ✕n` marks.
fn marks(spans: &mut Vec<Span<'static>>, asks: usize, work: usize, blocked: usize) {
    for (n, glyph, color) in [
        (asks, '◉', theme::NEEDS_YOU),
        (work, '●', theme::WORKING),
        (blocked, '✕', theme::FAILED),
    ] {
        if n > 0 {
            spans.push(Span::styled(format!(" {glyph}{n}"), theme::fg(color)));
        }
    }
}

/// The hint under `⚠ needs an image`, in normal text with its keys bold bright, indented
/// under the warning's text (past the `⚠ `). A row too narrow for it wraps between words;
/// a key is never cut.
fn hint_rows(w: usize) -> Vec<Row> {
    let indent = 6;
    let room = w.saturating_sub(indent).max(1);
    let mut words: Vec<(String, bool)> = vec![];
    for (text, key) in crate::tui::image_box::NEEDS_IMAGE_HINT {
        for word in text.split_whitespace() {
            words.push((word.to_string(), *key));
        }
    }
    let mut lines: Vec<Vec<(String, bool)>> = vec![vec![]];
    let mut used = 0;
    for (word, key) in words {
        let n = word.chars().count();
        let cur = lines.last_mut().expect("one line");
        if !cur.is_empty() && used + 1 + n > room {
            lines.push(vec![(word, key)]);
            used = n;
        } else {
            used += n + usize::from(!cur.is_empty());
            cur.push((word, key));
        }
    }
    lines
        .into_iter()
        .map(|l| {
            let mut spans = vec![Span::raw(" ".repeat(indent))];
            for (i, (word, key)) in l.into_iter().enumerate() {
                if i > 0 {
                    spans.push(Span::styled(" ", theme::text()));
                }
                spans.push(Span::styled(
                    word,
                    if key {
                        theme::bold(theme::BRIGHT)
                    } else {
                        theme::text()
                    },
                ));
            }
            Row::new(Line::from(spans))
        })
        .collect()
}

/// The status under a project that has no token stored, for the projects not selected.
const TOKEN_NEEDED: &str = "GitHub token needed";

/// A status row under a project: indented; `paint_rows` ellipsizes it to the column and
/// keeps its whole text for the hover tip.
fn status_row(text: String, style: Style) -> Row {
    Row::new(Line::from(vec![
        Span::raw("    "),
        Span::styled(text, style),
    ]))
}

/// The rows of the board's computer, from the board itself.
fn board_rows(app: &App, computer: &str, rows: &mut Vec<Row>, w: usize) {
    let names = project_names(app);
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
        // the whole computer shown: no project row is the selected one
        let sel = !app.whole && app.project.as_deref() == Some(name.as_str());
        let mut spans = project_spans(&name, sel);
        let removing = app
            .projects
            .iter()
            .find(|p| p.get("name").and_then(Value::as_str) == Some(name.as_str()))
            .is_some_and(|p| p.get("removing").is_some_and(|r| !r.is_null()));
        if removing {
            spans.push(Span::styled(" removing", theme::faint()));
        }
        marks(&mut spans, asks, work, blocked);
        let token = lanes[0].iter().chain(lanes[1].iter()).any(|t| {
            t.status == Status::Blocked
                && t.blocked_kind.as_deref() == Some(crate::github_token::GITHUB_TOKEN_KIND)
        });
        if token {
            spans.push(Span::styled(" 🔑 token", theme::fg(theme::NEEDS_YOU)));
        }
        context_tag(&mut spans, entry_context(app, &name).as_deref(), w);
        rows.push(
            Row::new(Line::from(spans))
                .hit(Hit::Project(computer.to_string(), name.clone()))
                .selected(sel),
        );

        let entry = app
            .projects
            .iter()
            .find(|p| p.get("name").and_then(Value::as_str) == Some(name.as_str()));
        let waits = lanes[0]
            .iter()
            .chain(lanes[1].iter())
            .any(|t| crate::tui::image_box::waits_for_image(t));
        let (image, token_missing, token_warn) = entry
            .map(|p| project_needs(p, waits))
            .unwrap_or((None, false, None));
        // The key hints act on the selected project: only it shows them; the others show the
        // status itself.
        let hint = (sel && app.ticket.is_none())
            .then(|| crate::tui::token_box::project_hint(app, &name))
            .flatten();
        if let Some(h) = hint {
            rows.push(status_row(h.to_string(), theme::faint()));
        } else if token_missing {
            rows.push(status_row(TOKEN_NEEDED.to_string(), theme::faint()));
        }
        if let Some(line) = image {
            let style = if line.warn {
                theme::fg(theme::NEEDS_YOU)
            } else {
                theme::faint()
            };
            let hinted = line.text == crate::tui::image_box::NEEDS_IMAGE;
            rows.push(status_row(line.text, style));
            if sel && hinted {
                rows.extend(hint_rows(w));
            }
        }
        if let Some(text) = token_warn {
            rows.push(status_row(text, theme::fg(theme::NEEDS_YOU)));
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
}
