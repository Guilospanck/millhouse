//! Live part: the agents list on the left, the followed agent's transcript on the right
//! (spec §1). Below [`LIST_MIN_WIDTH`] columns the list gives way to a row of tabs.

use super::super::agents::{AgentKey, AgentState, AgentView, Agents, took};
use super::super::layout::Part;
use super::super::markdown::{Block, Inline, blocks};
use super::super::mcp_panel::local_offset_secs;
use super::super::pane::PaneState;
use super::super::state::{App, LiveFocus, LiveTab, SentMsg};
use super::super::theme::{self, truncate, usd};
use super::{
    Hint, Hit, HitMap, frame_with, input_hint, input_target, runner_entry, ticket_agent_glyph,
    title,
};
use crate::images::size_text;
use crate::live::{Event, FirstLine, ImageNote};
use crate::runner_state::{Mode, StepProgress, steering_line};
use crate::ticket::Status;
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Clear, Paragraph, Scrollbar, ScrollbarOrientation, ScrollbarState};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};
use time::format_description::well_known::Rfc3339;
use time::{OffsetDateTime, UtcOffset};
use tui_term::widget::{Cursor, PseudoTerminal};

/// The live part is at least this wide (columns) for the agents list to show.
pub const LIST_MIN_WIDTH: u16 = 60;
/// Columns of the agents list.
pub const LIST_WIDTH: u16 = 20;

/// Which side of the live part `j`/`k` and `enter` go to, if the part has the focus.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Side {
    List,
    Transcript,
}

/// The heading of a side: the accent when the keys go to it, else faint.
fn heading(text: String, on: bool) -> Line<'static> {
    let style = if on {
        theme::bold(theme::YOU)
    } else {
        theme::faint()
    };
    Line::styled(text, style)
}

/// `focused`: the live part has the keys (zoomed, or focused with nothing zoomed); the side
/// that takes them has its heading in the accent.
pub fn draw(f: &mut Frame, hits: &mut HitMap, app: &App, area: Rect, focused: bool) {
    let followed = app.followed.as_deref().and_then(|id| app.find(id));
    let mut name = match followed {
        Some(t) => live_title(app, &t.id, t.title.as_deref()),
        None => "live".to_string(),
    };
    if followed.is_some() && app.live_tab == LiveTab::Claude {
        if app.session_paused() {
            name = format!("● in session · keys paused · ctrl-] leaves · {name}");
        } else if app.in_session {
            name = format!("● in session · ctrl-] leaves · {name}");
        } else if focused {
            name.push_str(" · enter: go in · v: steps");
        }
    }
    let empty = Agents::new();
    let agents = followed
        .and_then(|t| app.agents.get(&t.id))
        .unwrap_or(&empty);
    let right = match followed.and_then(|t| step_info(app, &t.id, agents)) {
        Some(s) => vec![Span::styled(s, theme::faint())],
        None => vec![],
    };
    let inner = frame_with(f, hits, area, Part::Live, title(name), right, focused);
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
    let (tabs, inner) = (
        Rect::new(inner.x, inner.y, inner.width, 1),
        Rect::new(
            inner.x,
            inner.y + 1,
            inner.width,
            inner.height.saturating_sub(1),
        ),
    );
    draw_live_tabs(f, hits, app.live_tab, tabs);
    if inner.height == 0 {
        return;
    }
    if app.live_tab == LiveTab::Claude {
        return draw_claude(f, hits, app, &t.id, inner);
    }
    // the input line takes the bottom row: it always says what a message would do now
    let inner = if inner.height >= 3 {
        let row = Rect::new(inner.x, inner.bottom() - 1, inner.width, 1);
        draw_input(f, app, &t.id, row);
        Rect::new(inner.x, inner.y, inner.width, inner.height - 1)
    } else {
        inner
    };
    // a Claude step's keys: the agent works in its own session
    let inner = if inner.height >= 5 && claude_step(app, &t.id) {
        let row = Rect::new(inner.x, inner.bottom() - 1, inner.width, 1);
        let text = truncate(&session_keys(held(app, &t.id)), row.width as usize);
        f.render_widget(Paragraph::new(Line::styled(text, theme::faint())), row);
        Rect::new(inner.x, inner.y, inner.width, inner.height - 1)
    } else {
        inner
    };
    let now = Instant::now();
    let list = list_or_main(agents);
    let side = match app.live_focus {
        _ if !focused => None,
        LiveFocus::List => Some(Side::List),
        _ => Some(Side::Transcript),
    };

    let feed = if area.width >= LIST_MIN_WIDTH && inner.width > LIST_WIDTH + 2 {
        let r = Rect::new(inner.x, inner.y, LIST_WIDTH, inner.height);
        draw_list(
            f,
            hits,
            app,
            agents,
            &list,
            r,
            now,
            side == Some(Side::List),
        );
        let rule = vec![Line::styled("│", theme::fg(theme::FRAME)); inner.height as usize];
        f.render_widget(
            Paragraph::new(rule),
            Rect::new(r.right(), inner.y, 1, inner.height),
        );
        let x = r.right() + 2;
        let feed = Rect::new(x, inner.y, inner.right().saturating_sub(x), inner.height);
        // the transcript's heading, beside the list's: whose transcript, and whether the
        // keys go to it
        let shown = list
            .iter()
            .find(|a| a.key == app.agent)
            .map_or("main", |a| a.label.as_str());
        let text = truncate(&format!("transcript · {shown}"), feed.width as usize);
        f.render_widget(
            Paragraph::new(heading(text, side == Some(Side::Transcript))),
            Rect::new(feed.x, feed.y, feed.width, 1),
        );
        Rect::new(
            feed.x,
            feed.y + 1,
            feed.width,
            feed.height.saturating_sub(1),
        )
    } else {
        draw_tabs(f, hits, app, &t.id, &list, inner);
        Rect::new(
            inner.x,
            inner.y + 1,
            inner.width,
            inner.height.saturating_sub(1),
        )
    };
    if feed.height == 0 || feed.width < 2 {
        return;
    }
    // the last column is the scrollbar's, so the text does not move when it shows
    let text = Rect::new(feed.x, feed.y, feed.width - 1, feed.height);
    app.live_width.set(text.width);
    app.live_height.set(text.height);
    let lines = all_feed_lines(app, &t.id, agents, now);
    let h = text.height as usize;
    let (start, window) = feed_window(&lines, h, app.live_scroll);
    f.render_widget(Paragraph::new(window), text);
    if lines.len() > h {
        let bar = Scrollbar::new(ScrollbarOrientation::VerticalRight)
            .begin_symbol(None)
            .end_symbol(None)
            .track_symbol(Some("│"))
            .track_style(theme::fg(theme::FRAME))
            .thumb_symbol("┃")
            .thumb_style(theme::fg(theme::TEXT));
        let mut state = ScrollbarState::new(lines.len() - h)
            .viewport_content_length(h)
            .position(start);
        f.render_stateful_widget(bar, feed, &mut state);
    }
}

/// The row `claude │ steps`: the active tab bold, each one clickable.
fn draw_live_tabs(f: &mut Frame, hits: &mut HitMap, active: LiveTab, row: Rect) {
    let mut x = row.x;
    for (i, (tab, label)) in [(LiveTab::Claude, " claude "), (LiveTab::Steps, " steps ")]
        .into_iter()
        .enumerate()
    {
        if i == 1 {
            f.render_widget(
                Paragraph::new(Line::styled("│", theme::fg(theme::FRAME))),
                Rect::new(x, row.y, 1.min(row.right().saturating_sub(x)), 1),
            );
            x += 1;
        }
        let w = (label.len() as u16).min(row.right().saturating_sub(x));
        if w == 0 {
            return;
        }
        let style = if tab == active {
            theme::bold(theme::BRIGHT)
        } else {
            theme::faint()
        };
        let r = Rect::new(x, row.y, w, 1);
        f.render_widget(Paragraph::new(Line::styled(label, style)), r);
        hits.push(r, Hit::LiveTab(tab));
        x += w;
    }
}

/// A line of text in the middle of `area`.
fn centred(f: &mut Frame, area: Rect, text: &str) {
    let y = area.y + area.height / 2;
    f.render_widget(
        Paragraph::new(Line::styled(text.to_string(), theme::faint()))
            .alignment(ratatui::layout::Alignment::Center),
        Rect::new(area.x, y, area.width, 1),
    );
}

/// The `claude` tab: the ticket's session pane fills `area`; its size is kept in
/// `app.pane_size` for the connection. The cursor shows only while in the session.
fn draw_claude(f: &mut Frame, hits: &mut HitMap, app: &App, id: &str, area: Rect) {
    let area = if area.height >= 5 && claude_step(app, id) {
        let row = Rect::new(area.x, area.bottom() - 1, area.width, 1);
        let text = truncate(&session_keys(held(app, id)), row.width as usize);
        f.render_widget(Paragraph::new(Line::styled(text, theme::faint())), row);
        Rect::new(area.x, area.y, area.width, area.height - 1)
    } else {
        area
    };
    app.pane_size.set((area.width, area.height));
    app.pane_origin.set((area.x, area.y));
    hits.push(area, Hit::Pane);
    let kept = super::super::actions::kept_session(app, id).is_some();
    let Some(pane) = app.panes.get(id) else {
        let done = app.find(id).is_some_and(|t| t.status == Status::Done);
        let text = if done {
            "the ticket is done: its worktree is gone"
        } else if kept {
            "connecting to the agent's session…"
        } else {
            "no agent session yet"
        };
        return centred(f, area, text);
    };
    match &pane.state {
        PaneState::Connecting => centred(f, area, "connecting to the agent's session…"),
        PaneState::Ended => centred(f, area, "the session's terminal closed · enter to reopen"),
        state => {
            let cursor = Cursor::default().visibility(app.in_session);
            f.render_widget(
                PseudoTerminal::new(pane.parser.screen()).cursor(cursor),
                area,
            );
            if let PaneState::Lost(why) = state {
                let row = Rect::new(area.x, area.bottom() - 1, area.width, 1);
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

/// The agents of a ticket; before any Claude step, `main` alone and idle (no spinner).
pub fn list_or_main(agents: &Agents) -> Vec<AgentView> {
    let mut list = agents.list();
    if list.is_empty() {
        list.push(AgentView {
            key: AgentKey::Main,
            label: "main".into(),
            state: AgentState::Idle,
            agent_id: None,
            tool_calls: 0,
            took: None,
        });
    }
    list
}

/// The input line: how to start typing, and what a message would do now (the box `i`
/// opens says what `tab` and `enter` do in it).
fn draw_input(f: &mut Frame, app: &App, id: &str, r: Rect) {
    let target = input_target(app, id);
    let hint = input_hint(app, id, Mode::FollowUp, target.as_ref());
    let style = match hint {
        Hint::Refused(_) => theme::faint(),
        _ => theme::text(),
    };
    let text = truncate(&hint.idle_line(), r.width as usize);
    f.render_widget(Paragraph::new(Line::styled(text, style)), r);
}

/// The row of tabs of a narrow live part.
fn draw_tabs(
    f: &mut Frame,
    hits: &mut HitMap,
    app: &App,
    id: &str,
    list: &[AgentView],
    inner: Rect,
) {
    let mut x = inner.x;
    for a in list {
        let (g, c) = ticket_agent_glyph(app, id, a.state);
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
}

/// The glyph and colour of an agent in the list.
fn list_glyph(app: &App, id: &str, s: AgentState) -> (char, u32) {
    match s {
        AgentState::Idle => ('·', theme::FAINT),
        AgentState::Working if !super::ticket_runs(app, id) => ('·', theme::FAINT),
        AgentState::Working => ('◐', theme::WORKING),
        AgentState::Asks => ('◉', theme::NEEDS_YOU),
        AgentState::Done => ('✓', theme::DONE),
        AgentState::Failed => ('✕', theme::FAILED),
    }
}

/// The agents list: `main`, its sub-agents indented, then a note and the keys. `on`: the
/// keys go to the list; only then its cursor row is highlighted.
#[allow(clippy::too_many_arguments)]
fn draw_list(
    f: &mut Frame,
    hits: &mut HitMap,
    app: &App,
    agents: &Agents,
    list: &[AgentView],
    r: Rect,
    now: Instant,
    on: bool,
) {
    let id = app.followed.as_deref().unwrap_or_default();
    let w = r.width as usize;
    f.render_widget(
        Paragraph::new(heading(" agents".into(), on)),
        Rect::new(r.x, r.y, r.width, 1),
    );
    let picked = match app.live_focus {
        LiveFocus::List if on => list.get(app.agent_cursor).map(|a| &a.key),
        _ => None,
    }
    .unwrap_or(&app.agent);
    for (i, a) in list.iter().enumerate() {
        let y = r.y + 1 + i as u16;
        if y >= r.bottom() {
            break;
        }
        let indent = if a.key == AgentKey::Main { 0 } else { 2 };
        let (g, c) = list_glyph(app, id, a.state);
        let time = agents.elapsed(&a.key, now).map(took).unwrap_or_default();
        let tail = if time.is_empty() { 1 } else { time.len() + 2 };
        let label = truncate(&a.label, w.saturating_sub(1 + indent + 2 + tail));
        let pad = w
            .saturating_sub(1 + indent + 2 + label.chars().count() + time.len() + 1)
            .max(usize::from(!time.is_empty()));
        let sel = &a.key == picked;
        let line = Line::from(vec![
            Span::raw(format!(" {}", " ".repeat(indent))),
            Span::styled(g.to_string(), theme::fg(c)),
            Span::styled(
                format!(" {label}"),
                if sel {
                    theme::bold(theme::BRIGHT)
                } else {
                    theme::text()
                },
            ),
            Span::raw(" ".repeat(pad)),
            Span::styled(time, theme::faint()),
        ]);
        let row = Rect::new(r.x, y, r.width, 1);
        let base = if sel && on {
            Style::default().bg(theme::paint(theme::SELECTION))
        } else {
            Style::default()
        };
        f.render_widget(Paragraph::new(line).style(base), row);
        hits.push(row, Hit::Tab(a.key.clone()));
    }
    let mut notes: Vec<Line> = theme::wrap("sub-agents run inside main", w.saturating_sub(2))
        .into_iter()
        .map(|l| Line::styled(format!(" {l}"), theme::faint()))
        .collect();
    notes.push(Line::styled(" j/k agent · enter", theme::faint()));
    notes.push(Line::styled(" h/l list/transcript", theme::faint()));
    let h = notes.len() as u16;
    // only where they do not cover a row of the list
    if r.height >= 1 + list.len() as u16 + h {
        f.render_widget(
            Paragraph::new(notes),
            Rect::new(r.x, r.bottom() - h, r.width, h),
        );
    }
}

/// Whether the runner says the ticket's current step is a Claude step.
fn claude_step(app: &App, id: &str) -> bool {
    runner_entry(app, id)
        .and_then(|e| e.get("claude"))
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

/// Whether "ask before each step" is on for the ticket, as the runner says.
fn held(app: &App, id: &str) -> bool {
    runner_entry(app, id)
        .and_then(|e| e.get("held"))
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

/// What the keys of a Claude step do; `held` is the switch's state.
fn session_keys(held: bool) -> String {
    format!(
        "p: hand back (/next) · a: ask before each step [{}]",
        if held { "on" } else { "off" }
    )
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

fn live_title(app: &App, id: &str, name: Option<&str>) -> String {
    // the spinner only while the ticket works; afterwards the glyph of where it ended up
    let glyph = match app.find(id).map(|t| t.status) {
        Some(Status::Working) if !super::ticket_runs(app, id) => '·',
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
    if let Some(line) = steering_banner(app, id) {
        s.push_str(" · ");
        s.push_str(&line);
    }
    if app.live_tab == LiveTab::Steps && app.live_scroll > 0 {
        s.push_str(" · scrolled (G follows)");
    }
    s
}

/// `{step} {i}/{n} · try {a} · {usd}`: from the runner's entry for the ticket, else from
/// the last step event of the feed.
fn step_info(app: &App, id: &str, agents: &Agents) -> Option<String> {
    let entry = runner_entry(app, id);
    let from_entry = entry.and_then(|e| {
        Some((
            e.get("step")?.as_str()?.to_string(),
            e.get("index")?.as_u64()?,
            e.get("total")?.as_u64()?,
            e.get("attempt").and_then(Value::as_u64),
        ))
    });
    let (name, i, n, attempt) = match from_entry {
        Some(x) => x,
        None => agents
            .events_for(&AgentKey::Main)
            .filter_map(|e| match e {
                Event::Step {
                    index,
                    total,
                    name,
                    attempt,
                    ..
                } => Some((
                    name.clone(),
                    u64::from(*index),
                    u64::from(*total),
                    Some(u64::from(*attempt)),
                )),
                _ => None,
            })
            .last()?,
    };
    let mut s = format!("{name} {i}/{n}");
    if let Some(a) = attempt {
        s.push_str(&format!(" · try {a}"));
    }
    if let Some(c) = entry
        .and_then(|e| e.get("spent_usd"))
        .and_then(Value::as_f64)
    {
        s.push_str(&format!(" · {}", usd(c)));
    }
    Some(s)
}

/// What a drawing of the transcript needs besides the events.
pub struct FeedView<'a> {
    pub width: usize,
    /// Blocks (by `seq`) opened to show all of their output.
    pub open: &'a BTreeSet<u64>,
    /// The block picked, highlighted.
    pub cursor: Option<u64>,
    pub now: Instant,
    /// Messages sent that the feed has not replayed yet.
    pub sent: &'a [SentMsg],
    /// The runner's queued messages for the ticket (`chat.queued`).
    pub queued: &'a [Value],
    /// The runner's note on the ticket's chat (`chat.notice`), drawn last.
    pub notice: Option<&'a str>,
    /// Seconds east of UTC that message times show in; `None` is this machine's local time.
    pub offset_secs: Option<i32>,
}

/// The inputs of the followed ticket's transcript, from the app.
fn feed_view<'a>(app: &'a App, id: &str, width: usize, now: Instant) -> FeedView<'a> {
    let chat = app
        .runner
        .as_ref()
        .and_then(|r| r.get("chat"))
        .and_then(|c| c.get(id));
    FeedView {
        width,
        open: &app.live_open,
        cursor: app.live_cursor,
        now,
        sent: app.sent.get(id).map_or(&[][..], Vec::as_slice),
        queued: chat
            .and_then(|c| c.get("queued"))
            .and_then(Value::as_array)
            .map_or(&[][..], Vec::as_slice),
        notice: chat.and_then(|c| c.get("notice")).and_then(Value::as_str),
        offset_secs: None,
    }
}

/// Every display line of the chosen agent's events; with a search, only the lines that
/// contain it (case-insensitive).
fn all_feed_lines(app: &App, id: &str, agents: &Agents, now: Instant) -> Vec<Line<'static>> {
    let view = feed_view(app, id, feed_width(app), now);
    let lines = feed_lines(agents, &app.agent, &view);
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

/// The `max` lines that end `scroll` lines before the end of `lines`, and the index of
/// the first. A scroll past the top keeps the view full: the first line stays at the top.
fn feed_window(lines: &[Line<'static>], max: usize, scroll: usize) -> (usize, Vec<Line<'static>>) {
    let end = lines.len().saturating_sub(scroll).max(max.min(lines.len()));
    let start = end.saturating_sub(max);
    (start, lines[start..end].to_vec())
}

/// How far up the followed feed scrolls: until its first line is at the top of the view.
pub fn max_scroll(app: &App) -> usize {
    feed_len(app).saturating_sub((app.live_height.get() as usize).max(1))
}

/// How many lines the followed ticket's feed has now (what the live scroll is bounded by).
pub fn feed_len(app: &App) -> usize {
    let Some(id) = app.followed.as_deref() else {
        return 0;
    };
    app.agents
        .get(id)
        .map_or(0, |a| all_feed_lines(app, id, a, Instant::now()).len())
}

/// The feed of the followed ticket and the line range of each block, without a search.
fn built(app: &App) -> Option<(Vec<Line<'static>>, Spans)> {
    let id = app.followed.as_deref()?;
    let agents = app.agents.get(id)?;
    let view = feed_view(app, id, feed_width(app), Instant::now());
    Some(build(agents, &app.agent, &view))
}

/// The `seq` of every block (tool box or prompt row) the chosen agent shows, oldest first.
pub fn box_seqs(app: &App) -> Vec<u64> {
    let Some((_, spans)) = built(app) else {
        return vec![];
    };
    let mut v: Vec<(usize, u64)> = spans.into_iter().map(|(s, (top, _))| (top, s)).collect();
    v.sort();
    v.into_iter().map(|(_, s)| s).collect()
}

/// Scroll the live feed so the box `seq` is in view (no-op while a search filters it).
pub fn keep_box_in_view(app: &mut App, seq: u64) {
    if app.search.is_some() {
        return;
    }
    let Some((lines, spans)) = built(app) else {
        return;
    };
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
    let (lines, spans) = built(app)?;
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
        for m in v.sent {
            let at = Some(hm(m.at, v.offset_secs));
            owner_rows(&mut out, width, &m.text, None, &m.images, at, "sent");
        }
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
