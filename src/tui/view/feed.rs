//! The transcript of an agent as Claude Code draws it, as display lines. The agents view
//! does not show it; the details part and the reader do.

use super::super::agents::{AgentKey, AgentState, Agents, took};
use super::super::markdown::{Block, Inline, blocks};
use super::super::mcp_panel::local_offset_secs;
use super::super::theme::{self, truncate, usd};
use crate::images::size_text;
use crate::live::{Event, FirstLine, ImageNote};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};
use time::format_description::well_known::Rfc3339;
use time::{OffsetDateTime, UtcOffset};

/// What a drawing of the transcript needs besides the events.
pub struct FeedView<'a> {
    pub width: usize,
    /// Blocks (by `seq`) opened to show all of their output.
    pub open: &'a BTreeSet<u64>,
    /// The block picked, highlighted.
    pub cursor: Option<u64>,
    pub now: Instant,
    /// The runner's queued messages for the ticket (`chat.queued`).
    pub queued: &'a [Value],
    /// The runner's note on the ticket's chat (`chat.notice`), drawn last.
    pub notice: Option<&'a str>,
    /// Seconds east of UTC that message times show in; `None` is this machine's local time.
    pub offset_secs: Option<i32>,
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

/// The transcript of `key` as Claude Code draws it. A `Tool` and its `ToolResult` (matched
/// by id) are one block, keyed by the tool's `seq`, like the prompt row; `open` blocks show
/// all of their output; the `cursor` block is highlighted.
pub fn feed_lines(agents: &Agents, key: &AgentKey, v: &FeedView) -> Vec<Line<'static>> {
    build(agents, key, v).0
}

type Spans = BTreeMap<u64, (usize, usize)>;

/// `HH:MM` of an RFC 3339 timestamp in the offset `off` (seconds east of UTC), else this
/// machine's local time.
fn hhmm(s: &str, off: Option<i32>) -> Option<String> {
    let t = OffsetDateTime::parse(s, &Rfc3339).ok()?;
    Some(hm(t, off))
}

fn hm(t: OffsetDateTime, off: Option<i32>) -> String {
    let secs = off.unwrap_or_else(|| local_offset_secs(t.unix_timestamp()));
    let t = t.to_offset(UtcOffset::from_whole_seconds(secs).unwrap_or(UtcOffset::UTC));
    format!("{:02}:{:02}", t.hour(), t.minute())
}

/// The owner's message on a shaded row, then its status line.
fn owner_rows(
    out: &mut Vec<Line<'static>>,
    width: usize,
    text: &str,
    to: Option<&str>,
    images: &[ImageNote],
    at: Option<String>,
    status: &str,
) {
    let shown = match to {
        Some(n) => format!("to {n}: {text}"),
        None => text.to_string(),
    };
    let mut rows = theme::wrap(&shown, width.saturating_sub(2));
    if rows.is_empty() && images.is_empty() {
        rows.push(String::new());
    }
    for i in images {
        rows.extend(theme::wrap(
            &format!("[image: {} {}]", i.name, size_text(i.bytes)),
            width.saturating_sub(2),
        ));
    }
    let shade = Style::default().bg(theme::paint(theme::SHADE));
    for (i, l) in rows.into_iter().enumerate() {
        let lead = if i == 0 { "> " } else { "  " };
        out.push(
            Line::from(vec![
                Span::styled(lead, theme::bold(theme::YOU)),
                Span::styled(l, theme::bright()),
            ])
            .style(shade),
        );
    }
    let when = at.map(|t| format!("{t} · ")).unwrap_or_default();
    out.push(Line::styled(
        format!("  you · {when}{status}"),
        theme::faint(),
    ));
}

/// A tool call's head, wrapped: `⏺ Tool(summary)`, the tool name bold.
fn tool_head(glyph: char, colour: u32, tool: &str, arg: &str, width: usize) -> Vec<Line<'static>> {
    let text = if arg.is_empty() {
        tool.to_string()
    } else {
        format!("{tool}({arg})")
    };
    let rows = theme::wrap(&text, width.saturating_sub(2));
    let mut out = vec![];
    for (i, l) in rows.into_iter().enumerate() {
        let mut sp = vec![];
        if i == 0 {
            sp.push(Span::styled(format!("{glyph} "), theme::fg(colour)));
            let n = tool.chars().count().min(l.chars().count());
            let (a, b) = l.split_at(l.char_indices().nth(n).map_or(l.len(), |(i, _)| i));
            sp.push(Span::styled(a.to_string(), theme::bold(theme::BRIGHT)));
            sp.push(Span::styled(b.to_string(), theme::text()));
        } else {
            sp.push(Span::raw("  "));
            sp.push(Span::styled(l, theme::text()));
        }
        out.push(Line::from(sp));
    }
    if out.is_empty() {
        out.push(Line::from(Span::styled(
            glyph.to_string(),
            theme::fg(colour),
        )));
    }
    out
}

/// `inlines` broken into lines of at most `width` characters at spaces (a longer word is
/// broken); each line's spans keep their style.
fn wrap_inlines(inl: &[Inline], width: usize, base: Style) -> Vec<Vec<Span<'static>>> {
    let width = width.max(1);
    let mut cells: Vec<(char, Style)> = vec![];
    for i in inl {
        let (t, st) = match i {
            Inline::Text(t) => (t, base),
            Inline::Bold(t) => (t, base.add_modifier(Modifier::BOLD)),
            Inline::Code(t) => (t, theme::fg(theme::CODE)),
        };
        cells.extend(t.chars().map(|c| (c, st)));
    }
    let mut lines: Vec<Vec<(char, Style)>> = vec![];
    let mut cur: Vec<(char, Style)> = vec![];
    for mut word in cells
        .split(|(c, _)| c.is_whitespace())
        .filter(|w| !w.is_empty())
    {
        while word.len() > width {
            if !cur.is_empty() {
                lines.push(std::mem::take(&mut cur));
            }
            lines.push(word[..width].to_vec());
            word = &word[width..];
        }
        if !cur.is_empty() && cur.len() + 1 + word.len() > width {
            lines.push(std::mem::take(&mut cur));
        }
        if !cur.is_empty() {
            cur.push((' ', base));
        }
        cur.extend_from_slice(word);
    }
    if !cur.is_empty() {
        lines.push(cur);
    }
    lines
        .into_iter()
        .map(|cells| {
            let mut spans: Vec<Span<'static>> = vec![];
            let mut text = String::new();
            let mut style: Option<Style> = None;
            for (c, st) in cells {
                if let Some(s) = style.filter(|s| *s != st) {
                    spans.push(Span::styled(std::mem::take(&mut text), s));
                }
                style = Some(st);
                text.push(c);
            }
            if let Some(s) = style {
                spans.push(Span::styled(text, s));
            }
            spans
        })
        .collect()
}

/// `inl` wrapped behind `lead` (the continuation lines are indented as far).
fn led_rows(rows: &mut Vec<Vec<Span<'static>>>, lead: &str, inl: &[Inline], room: usize) {
    let n = lead.chars().count();
    for (i, mut r) in wrap_inlines(inl, room.saturating_sub(n), theme::text())
        .into_iter()
        .enumerate()
    {
        let l = if i == 0 {
            lead.to_string()
        } else {
            " ".repeat(n)
        };
        r.insert(0, Span::styled(l, theme::text()));
        rows.push(r);
    }
}

/// The agent's text as markdown, behind a `⏺`.
fn text_lines(text: &str, width: usize) -> Vec<Line<'static>> {
    let room = width.saturating_sub(2).max(1);
    let mut rows: Vec<Vec<Span<'static>>> = vec![];
    for b in blocks(text) {
        match b {
            Block::Para(inl) => rows.extend(wrap_inlines(&inl, room, theme::text())),
            Block::Heading(_, inl) => {
                rows.extend(wrap_inlines(&inl, room, theme::bold(theme::BRIGHT)));
            }
            Block::Bullet(ind, inl) => {
                led_rows(&mut rows, &format!("{}• ", "  ".repeat(ind)), &inl, room);
            }
            Block::Numbered(n, inl) => led_rows(&mut rows, &format!("{n}. "), &inl, room),
            Block::Code(lines) => {
                let inner = room.saturating_sub(2).max(1);
                for l in lines {
                    let cs: Vec<char> = l.chars().collect();
                    if cs.is_empty() {
                        rows.push(vec![Span::raw("  ")]);
                    }
                    for chunk in cs.chunks(inner) {
                        rows.push(vec![Span::styled(
                            format!("  {}", chunk.iter().collect::<String>()),
                            theme::fg(theme::CODE),
                        )]);
                    }
                }
            }
        }
    }
    if rows.is_empty() {
        rows.push(vec![]);
    }
    rows.into_iter()
        .enumerate()
        .map(|(i, mut r)| {
            let lead = if i == 0 { "⏺ " } else { "  " };
            r.insert(0, Span::styled(lead, theme::text()));
            Line::from(r)
        })
        .collect()
}

/// The lines, and for each block the line range `[top, bottom)` it fills.
fn build(agents: &Agents, key: &AgentKey, v: &FeedView) -> (Vec<Line<'static>>, Spans) {
    let width = v.width.max(8);
    let views = agents.list();
    let events: Vec<&Event> = agents.events_for(key).collect();
    let tools: BTreeSet<&str> = events
        .iter()
        .filter_map(|e| match e {
            Event::Tool { id, .. } => Some(id.as_str()),
            _ => None,
        })
        .collect();
    let mut results: BTreeMap<&str, &Event> = BTreeMap::new();
    for e in &events {
        if let Event::ToolResult { r#for, .. } = e {
            results.entry(r#for.as_str()).or_insert(e);
        }
    }
    let highlight = Style::default().bg(theme::paint(theme::SELECTION));
    let mut out: Vec<Line<'static>> = vec![];
    let mut spans = Spans::new();
    let mut prompt = false;
    // The step whose separator was drawn last, while nothing but waits has come since: the
    // server announces a step again once its job is known (and for each new job of it),
    // which is still the same step.
    let mut step_shown: Option<(u32, u32, &str)> = None;
    for e in &events {
        match e {
            Event::Step { .. } | Event::Waiting { .. } => {}
            _ => step_shown = None,
        }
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
                let sub = views
                    .iter()
                    .find(|a| matches!(&a.key, AgentKey::SubAgent(s) if s == id));
                let result = results.get(id.as_str()).copied();
                let running = result.is_none()
                    && sub
                        .is_some_and(|a| matches!(a.state, AgentState::Working | AgentState::Asks));
                let (glyph, gc) = match result {
                    _ if running => ('◐', theme::WORKING),
                    Some(Event::ToolResult { ok: false, .. }) => ('⏺', theme::FAILED),
                    Some(_) => ('⏺', theme::DONE),
                    None => ('⏺', theme::TEXT),
                };
                let arg = sub.map_or(summary.as_str(), |a| a.label.as_str());
                let mut head = tool_head(glyph, gc, tool, arg, width);
                if running
                    && let (Some(last), Some(t)) = (
                        head.last_mut(),
                        agents.elapsed(&AgentKey::SubAgent(id.clone()), v.now),
                    )
                {
                    last.spans.push(Span::styled(
                        format!(" · running {}", took(t)),
                        theme::faint(),
                    ));
                }
                if v.cursor == Some(*seq) {
                    head = head.into_iter().map(|l| l.style(highlight)).collect();
                }
                out.extend(head);
                let room = width.saturating_sub(BODY_PAD.chars().count());
                let mut body: Vec<Line<'static>> = vec![];
                if let (Some(a), true) = (sub, running) {
                    // its own calls, behind a rule; the newest one is still going
                    let calls: Vec<(&String, &String)> = agents
                        .events_for(&a.key)
                        .filter_map(|e| match e {
                            Event::Tool { tool, summary, .. } => Some((tool, summary)),
                            _ => None,
                        })
                        .collect();
                    for (i, (t, s)) in calls.iter().enumerate() {
                        let (g, c) = if i + 1 == calls.len() {
                            ('◐', theme::WORKING)
                        } else {
                            ('⏺', theme::DONE)
                        };
                        // `tool_head` indents its own continuation rows by 2
                        for mut l in tool_head(g, c, t, s, width.saturating_sub(4)) {
                            l.spans
                                .insert(0, Span::styled("  │ ", theme::fg(theme::FRAME)));
                            out.push(l);
                        }
                    }
                } else if let Some(a) = sub {
                    let (ok, answer): (bool, Vec<&str>) = match result {
                        Some(Event::ToolResult { ok, head, .. }) => {
                            (*ok, head.lines().collect::<Vec<_>>())
                        }
                        _ => (true, vec![]),
                    };
                    let n = a.tool_calls;
                    let mut tail = format!("{n} tool {}", if n == 1 { "call" } else { "calls" });
                    if let Some(t) = a.took {
                        tail.push_str(&format!(" · {}", took(t)));
                    }
                    let c = if ok { theme::TEXT } else { theme::FAILED };
                    let shown = if v.open.contains(seq) {
                        answer.len()
                    } else {
                        answer.len().min(1)
                    };
                    for l in &answer[..shown.saturating_sub(1)] {
                        body.push(Line::styled(truncate(l, room), theme::fg(c)));
                    }
                    let mut sp = vec![];
                    if shown > 0 {
                        let l = truncate(
                            answer[shown - 1],
                            room.saturating_sub(tail.chars().count() + 3),
                        );
                        sp.push(Span::styled(l, theme::fg(c)));
                        sp.push(Span::styled(" · ", theme::faint()));
                    }
                    sp.push(Span::styled(tail, theme::faint()));
                    body.push(Line::from(sp));
                } else {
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
                    }) = result
                    {
                        let c = if *ok { theme::TEXT } else { theme::FAILED };
                        let all: Vec<&str> = if head.is_empty() {
                            vec![]
                        } else {
                            head.split('\n').collect()
                        };
                        let shown = if v.open.contains(seq) {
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
                                format!("… +{left} {}", plural(left)),
                                theme::faint(),
                            ));
                        }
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
            Event::Text { text, .. } => out.extend(text_lines(text, width)),
            Event::User {
                seq,
                text,
                at,
                images,
            } => {
                if prompt {
                    prompt = false;
                    let top = out.len();
                    let n = text.lines().count();
                    let mut head =
                        Line::styled(format!("▸ step prompt ({n} {})", plural(n)), theme::faint());
                    if v.cursor == Some(*seq) {
                        head = head.style(highlight);
                    }
                    out.push(head);
                    if v.open.contains(seq) {
                        for l in text.lines() {
                            let rows = theme::wrap(l, width.saturating_sub(2));
                            if rows.is_empty() {
                                out.push(Line::styled("", theme::faint()));
                            }
                            for r in rows {
                                out.push(Line::styled(format!("  {r}"), theme::faint()));
                            }
                        }
                    }
                    spans.insert(*seq, (top, out.len()));
                } else {
                    owner_rows(
                        &mut out,
                        width,
                        text,
                        None,
                        images,
                        at.as_deref().and_then(|t| hhmm(t, v.offset_secs)),
                        "read",
                    );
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
                duration_ms,
                ..
            } => {
                let ok = outcome == "success";
                let mut parts = vec![if ok {
                    "✓ step passed".to_string()
                } else {
                    format!("✕ {outcome}")
                }];
                if let Some(t) = turns {
                    parts.push(format!("{t} turn{}", if *t == 1 { "" } else { "s" }));
                }
                if let Some(ms) = duration_ms {
                    parts.push(took(Duration::from_millis(*ms)));
                }
                if let Some(c) = cost_usd {
                    parts.push(usd(*c));
                }
                let c = if ok { theme::DONE } else { theme::FAILED };
                out.push(Line::styled(parts.join(" · "), theme::fg(c)));
            }
            Event::Step {
                index,
                name,
                attempt,
                first_line,
                ..
            } => {
                prompt = *first_line == FirstLine::Prompt;
                let this = (*index, *attempt, name.as_str());
                if step_shown != Some(this) {
                    step_shown = Some(this);
                    out.push(Line::styled(
                        format!("── {name} · try {attempt} ──"),
                        theme::fg(theme::WORKING),
                    ));
                }
            }
            Event::Waiting { why } => out.push(Line::styled(
                format!("waiting: {why}"),
                theme::fg(theme::NEEDS_YOU),
            )),
        }
    }
    if *key == AgentKey::Main {
        for q in v.queued {
            let text = q.get("text").and_then(Value::as_str).unwrap_or_default();
            let to = q.get("target").and_then(Value::as_str).map(|t| {
                views
                    .iter()
                    .find(|a| a.agent_id.as_deref() == Some(t))
                    .map_or("sub-agent", |a| a.label.as_str())
            });
            let at = q
                .get("queued_at")
                .and_then(Value::as_str)
                .and_then(|t| hhmm(t, v.offset_secs));
            let images: Vec<ImageNote> = q
                .get("images")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .map(|i| ImageNote {
                    name: i
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or("image")
                        .to_string(),
                    bytes: i.get("bytes").and_then(Value::as_u64).unwrap_or(0),
                })
                .collect();
            owner_rows(&mut out, width, text, to, &images, at, "queued");
        }
        if let Some(n) = v.notice.filter(|n| !n.is_empty()) {
            for l in theme::wrap(n, width) {
                out.push(Line::styled(l, theme::faint()));
            }
        }
    }
    (out, spans)
}
