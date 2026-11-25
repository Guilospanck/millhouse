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
use std::collections::{BTreeMap, BTreeSet};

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
            agent_id: None,
            tool_calls: 0,
            took: None,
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
    app.live_width.set(feed.width);
    app.live_height.set(feed.height);
    let lines = feed_window(
        &all_feed_lines(app, agents),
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
fn all_feed_lines(app: &App, agents: &Agents) -> Vec<Line<'static>> {
    let events: Vec<&Event> = agents.events_for(&app.agent).collect();
    let lines = feed_lines(&events, feed_width(app), &app.live_open, app.live_cursor);
    let needle = app
        .search
        .as_deref()
        .filter(|s| !s.is_empty())
        .map(str::to_lowercase);
    match needle {
        None => lines,
        Some(n) => lines
            .into_iter()
            .filter(|l| {
                l.spans
                    .iter()
                    .map(|s| s.content.as_ref())
                    .collect::<String>()
                    .to_lowercase()
                    .contains(&n)
            })
            .collect(),
    }
}

/// The width the feed was last drawn at (80 before the first drawing).
fn feed_width(app: &App) -> usize {
    match app.live_width.get() {
        0 => 80,
        w => w as usize,
    }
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
    app.agents
        .get(id)
        .map_or(0, |a| all_feed_lines(app, a).len())
}

/// The `seq` of every tool box the chosen agent shows, oldest first.
pub fn box_seqs(app: &App) -> Vec<u64> {
    let Some(a) = app.followed.as_deref().and_then(|id| app.agents.get(id)) else {
        return vec![];
    };
    a.events_for(&app.agent)
        .filter_map(|e| match e {
            Event::Tool { seq, .. } => Some(*seq),
            _ => None,
        })
        .collect()
}

/// Scroll the live feed so the box `seq` is in view (no-op while a search filters it).
pub fn keep_box_in_view(app: &mut App, seq: u64) {
    if app.search.is_some() {
        return;
    }
    let Some(a) = app.followed.as_deref().and_then(|id| app.agents.get(id)) else {
        return;
    };
    let events: Vec<&Event> = a.events_for(&app.agent).collect();
    let (lines, spans) = build(&events, feed_width(app), &app.live_open, app.live_cursor);
    let Some(&(top, bottom)) = spans.get(&seq) else {
        return;
    };
    let h = (app.live_height.get() as usize).max(1);
    let len = lines.len();
    let end = len.saturating_sub(app.live_scroll);
    let start = end.saturating_sub(h);
    if bottom - top > h {
        // taller than the window: the header goes at the top
        app.live_scroll = len.saturating_sub(top + h);
    } else if bottom > end {
        app.live_scroll = len - bottom;
    } else if top < start {
        app.live_scroll = len.saturating_sub(top + h);
    }
}

/// The box a pick starts from when none is picked: `newer` takes the oldest box that
/// reaches the view's top or lies below it, else the newest box that starts above the
/// view's bottom.
pub fn first_visible_box(app: &App, newer: bool) -> Option<u64> {
    let a = app.followed.as_deref().and_then(|id| app.agents.get(id))?;
    let events: Vec<&Event> = a.events_for(&app.agent).collect();
    let (lines, spans) = build(&events, feed_width(app), &app.live_open, app.live_cursor);
    let h = (app.live_height.get() as usize).max(1);
    let end = lines.len().saturating_sub(app.live_scroll);
    let start = end.saturating_sub(h);
    let mut boxes: Vec<(u64, (usize, usize))> = spans.into_iter().collect();
    boxes.sort_by_key(|(_, (top, _))| *top);
    if newer {
        boxes.iter().find(|(_, (_, b))| *b > start).map(|(s, _)| *s)
    } else {
        boxes
            .iter()
            .rev()
            .find(|(_, (t, _))| *t < end)
            .map(|(s, _)| *s)
    }
}

fn first_lines(text: &str) -> impl Iterator<Item = String> + '_ {
    text.lines().take(20).map(|l| truncate(l, 400))
}

fn plural(n: usize) -> &'static str {
    if n == 1 { "line" } else { "lines" }
}

const BODY_LEAD: &str = "  ⎿ ";
const BODY_PAD: &str = "    ";
/// Lines of a tool result shown until the box is opened.
const COLLAPSED: usize = 3;

/// The feed as Claude Code draws it: a `Tool` and its `ToolResult` (matched by id) are one
/// box, keyed by the tool's `seq`; `open` boxes show all of their output; the `cursor` box
/// is highlighted.
pub fn feed_lines(
    events: &[&Event],
    width: usize,
    open: &BTreeSet<u64>,
    cursor: Option<u64>,
) -> Vec<Line<'static>> {
    build(events, width, open, cursor).0
}

type Spans = BTreeMap<u64, (usize, usize)>;

/// The lines, and for each box the line range `[top, bottom)` it fills.
fn build(
    events: &[&Event],
    width: usize,
    open: &BTreeSet<u64>,
    cursor: Option<u64>,
) -> (Vec<Line<'static>>, Spans) {
    let width = width.max(8);
    let tools: BTreeSet<&str> = events
        .iter()
        .filter_map(|e| match e {
            Event::Tool { id, .. } => Some(id.as_str()),
            _ => None,
        })
        .collect();
    let mut results: BTreeMap<&str, &Event> = BTreeMap::new();
    for e in events {
        if let Event::ToolResult { r#for, .. } = e {
            results.entry(r#for.as_str()).or_insert(e);
        }
    }
    let mut out: Vec<Line<'static>> = vec![];
    let mut spans = Spans::new();
    let mut prompt = true;
    for e in events {
        match e {
            Event::Tool {
                seq,
                id,
                tool,
                summary,
                diff,
                todos,
                ..
            } => {
                let top = out.len();
                let mut head = Line::from(vec![
                    Span::styled("● ", theme::text()),
                    Span::styled(truncate(tool, width), theme::bold(theme::BRIGHT)),
                    Span::styled(
                        format!(
                            " {}",
                            truncate(summary, width.saturating_sub(tool.chars().count() + 3))
                        ),
                        theme::text(),
                    ),
                ]);
                if cursor == Some(*seq) {
                    head = head.style(Style::default().bg(theme::paint(theme::SELECTION)));
                }
                out.push(head);
                let mut body: Vec<Line<'static>> = vec![];
                let room = width.saturating_sub(BODY_PAD.chars().count());
                if let Some(d) = diff.as_ref().filter(|d| !d.lines.is_empty()) {
                    for l in &d.lines {
                        let (mark, c) = if l.added {
                            ('+', theme::DONE)
                        } else {
                            ('-', theme::FAILED)
                        };
                        body.push(Line::styled(
                            format!("{mark} {}", truncate(&l.text, room.saturating_sub(2))),
                            theme::fg(c),
                        ));
                    }
                    if d.more > 0 {
                        body.push(Line::styled(format!("+{} more", d.more), theme::faint()));
                    }
                }
                for t in todos.iter().flatten() {
                    let (g, st) = match t.status.as_str() {
                        "completed" => ('☑', theme::faint()),
                        "in_progress" => ('◐', theme::text()),
                        _ => ('☐', theme::text()),
                    };
                    body.push(Line::styled(
                        format!("{g} {}", truncate(&t.text, room.saturating_sub(2))),
                        st,
                    ));
                }
                if let Some(Event::ToolResult {
                    ok, head, lines, ..
                }) = results.get(id.as_str())
                {
                    let c = if *ok { theme::TEXT } else { theme::FAILED };
                    let all: Vec<&str> = if head.is_empty() {
                        vec![]
                    } else {
                        head.split('\n').collect()
                    };
                    let shown = if open.contains(seq) {
                        all.len()
                    } else {
                        all.len().min(COLLAPSED)
                    };
                    for l in &all[..shown] {
                        body.push(Line::styled(truncate(l, room), theme::fg(c)));
                    }
                    let left = (*lines as usize).saturating_sub(shown);
                    if left > 0 {
                        body.push(Line::styled(
                            format!("+{left} {}", plural(left)),
                            theme::faint(),
                        ));
                    }
                }
                for (i, l) in body.into_iter().enumerate() {
                    let lead = if i == 0 { BODY_LEAD } else { BODY_PAD };
                    let mut sp = vec![Span::styled(lead, theme::faint())];
                    let st = l.style;
                    sp.extend(
                        l.spans
                            .into_iter()
                            .map(|x| Span::styled(x.content, st.patch(x.style))),
                    );
                    out.push(Line::from(sp));
                }
                spans.insert(*seq, (top, out.len()));
            }
            Event::ToolResult {
                r#for, ok, head, ..
            } => {
                // a result whose tool is not in view: draw it alone
                if !tools.contains(r#for.as_str()) {
                    let c = if *ok { theme::TEXT } else { theme::FAILED };
                    for (i, l) in first_lines(head).enumerate() {
                        let lead = if i == 0 { BODY_LEAD } else { BODY_PAD };
                        out.push(Line::styled(format!("{lead}{l}"), theme::fg(c)));
                    }
                }
            }
            Event::Text { text, .. } => {
                for l in theme::wrap(text, width) {
                    out.push(Line::styled(l, theme::text()));
                }
            }
            Event::User { text, .. } => {
                let you = theme::fg(theme::YOU);
                if prompt {
                    prompt = false;
                    let n = text.lines().count();
                    let first = text.lines().next().unwrap_or_default();
                    out.push(Line::styled(
                        format!("› {}", truncate(first, width.saturating_sub(2))),
                        you,
                    ));
                    if n > 1 {
                        out.push(Line::styled(
                            format!("  +{} {}", n - 1, plural(n - 1)),
                            theme::faint(),
                        ));
                    }
                } else {
                    for (i, l) in theme::wrap(text, width.saturating_sub(2))
                        .into_iter()
                        .enumerate()
                    {
                        let lead = if i == 0 { "› " } else { "  " };
                        out.push(Line::styled(format!("{lead}{l}"), you));
                    }
                }
            }
            Event::Output { text, .. } => out
                .extend(first_lines(text).map(|l| Line::styled(format!("  {l}"), theme::faint()))),
            Event::Note { text, .. } => out
                .extend(first_lines(text).map(|l| Line::styled(format!("· {l}"), theme::faint()))),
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
                out.push(Line::styled(s, theme::fg(c)));
            }
            Event::Step {
                index,
                total,
                name,
                attempt,
                ..
            } => {
                prompt = true;
                out.push(Line::styled(
                    format!("── step {name} {index}/{total} · try {attempt}"),
                    theme::fg(theme::WORKING),
                ));
            }
            Event::Waiting { why } => out.push(Line::styled(
                format!("waiting: {why}"),
                theme::fg(theme::NEEDS_YOU),
            )),
        }
    }
    (out, spans)
}
