//! Look 5: draws the four parts and the bottom line, and records what can be clicked.

use super::agents::{AgentKey, AgentState};
use super::layout::{Layout, Part};
use super::state::App;
use super::theme;
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Paragraph};
use serde_json::Value;

mod board;
mod bottom;
mod details;
mod left;
pub use left::project_names;
mod live;
pub mod mcp;
pub use live::{
    FeedView, LIST_MIN_WIDTH, LIST_WIDTH, box_seqs, feed_len, feed_lines, first_visible_box,
    keep_box_in_view, list_or_main, max_scroll,
};
pub mod overlay;
mod usage;

/// A clickable thing, for the mouse input.
#[derive(Debug, Clone, PartialEq)]
pub enum Hit {
    /// A whole part (click focuses it, the wheel scrolls it).
    Part(Part),
    /// A part's title (double click zooms it).
    PartTitle(Part),
    /// A part's hide key at the right of its top border.
    HideKey(Part),
    Project(String),
    /// A lane of the board by index (0 needs you, 1 working, 2 queued, 3 in review, 4 backlog, 5 done).
    Lane(usize),
    Ticket(String),
    Agent(String, AgentKey),
    Tab(AgentKey),
    /// A tab of the live part's top row.
    LiveTab(super::state::LiveTab),
    /// The session pane's area (mouse goes into the session).
    Pane,
    /// A saved step of a run in the zoomed details: ticket, run index, step index.
    RunStep(String, usize, usize),
    /// A block of the MCP panel (by index).
    McpBlock(usize),
    /// A key label of a block of the MCP panel.
    McpKey(usize, char),
}

/// Where each clickable thing was drawn. Later entries sit on top of earlier ones.
#[derive(Debug, Default, Clone)]
pub struct HitMap {
    pub items: Vec<(Rect, Hit)>,
}

impl HitMap {
    pub fn push(&mut self, area: Rect, hit: Hit) {
        if area.width > 0 && area.height > 0 {
            self.items.push((area, hit));
        }
    }

    /// The topmost thing at a cell.
    pub fn at(&self, x: u16, y: u16) -> Option<&Hit> {
        self.items
            .iter()
            .rev()
            .find(|(r, _)| x >= r.x && x < r.right() && y >= r.y && y < r.bottom())
            .map(|(_, h)| h)
    }

    /// The area a part was drawn in.
    pub fn part(&self, p: Part) -> Option<Rect> {
        self.area_of(&Hit::Part(p))
    }

    /// The area of the first thing equal to `hit`.
    pub fn area_of(&self, hit: &Hit) -> Option<Rect> {
        self.items.iter().find(|(_, h)| h == hit).map(|(r, _)| *r)
    }
}

/// The key that hides (or, for the live part, zooms) a part.
pub fn hide_key(p: Part) -> char {
    match p {
        Part::Left => '[',
        Part::Board => '-',
        Part::Details => ']',
        Part::Live => 'z',
    }
}

/// Draw a part's rounded frame: bold title in the top border, the hide key at its right.
/// Records the part, its title and its hide key; returns the inside (empty when too small).
pub(super) fn frame(
    f: &mut Frame,
    hits: &mut HitMap,
    area: Rect,
    part: Part,
    title: Vec<Span<'static>>,
    focused: bool,
) -> Rect {
    frame_with(f, hits, area, part, title, Vec::new(), focused)
}

/// [`frame`] with a second title at the right, before the hide key; it is left out when
/// the two titles and the key do not fit.
pub(super) fn frame_with(
    f: &mut Frame,
    hits: &mut HitMap,
    area: Rect,
    part: Part,
    title: Vec<Span<'static>>,
    right: Vec<Span<'static>>,
    focused: bool,
) -> Rect {
    if area.width < 2 || area.height < 2 {
        return Rect::new(area.x, area.y, 0, 0);
    }
    hits.push(area, Hit::Part(part));
    let border = if focused {
        theme::FRAME_FOCUS
    } else {
        theme::FRAME
    };
    let mut spans = vec![Span::raw(" ")];
    spans.extend(title);
    spans.push(Span::raw(" "));
    let title_line = Line::from(spans);
    let tw = (title_line.width() as u16).min(area.width.saturating_sub(5));
    let mut block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(theme::fg(border))
        .style(theme::text())
        .title_top(title_line.clone().left_aligned());
    if area.width >= 8 {
        let mut spans = vec![];
        let right_w: usize = right.iter().map(Span::width).sum();
        if right_w > 0 && title_line.width() + right_w + 8 <= area.width as usize {
            spans.push(Span::raw(" "));
            spans.extend(right);
        }
        spans.extend([
            Span::raw(" "),
            Span::styled(hide_key(part).to_string(), theme::bold(theme::BRIGHT)),
            Span::raw(" "),
        ]);
        block = block.title_top(Line::from(spans).right_aligned());
        hits.push(
            Rect::new(area.right() - 4, area.y, 3, 1),
            Hit::HideKey(part),
        );
    }
    let inner = block.inner(area);
    f.render_widget(block, area);
    hits.push(Rect::new(area.x + 1, area.y, tw, 1), Hit::PartTitle(part));
    inner
}

/// A bold part title in the text colour.
pub(super) fn title(text: impl Into<String>) -> Vec<Span<'static>> {
    vec![Span::styled(text.into(), theme::bold(theme::BRIGHT))]
}

/// One line of a scrolling list, with what a click on it means and an optional row style.
pub(super) struct Row {
    pub line: Line<'static>,
    pub hit: Option<Hit>,
    pub style: Option<Style>,
}

impl Row {
    pub fn new(line: Line<'static>) -> Row {
        Row {
            line,
            hit: None,
            style: None,
        }
    }
    pub fn hit(mut self, h: Hit) -> Row {
        self.hit = Some(h);
        self
    }
    pub fn selected(mut self, on: bool) -> Row {
        if on {
            self.style = Some(Style::default().bg(theme::paint(theme::SELECTION)));
        }
        self
    }
}

/// Paint rows top down in `area`, skipping the first `skip`; record their hits.
pub(super) fn paint_rows(
    f: &mut Frame,
    hits: &mut HitMap,
    area: Rect,
    rows: Vec<Row>,
    skip: usize,
) {
    for (i, row) in rows
        .into_iter()
        .skip(skip)
        .take(area.height as usize)
        .enumerate()
    {
        let r = Rect::new(area.x, area.y + i as u16, area.width, 1);
        let p = Paragraph::new(row.line).style(row.style.unwrap_or_default());
        f.render_widget(p, r);
        if let Some(h) = row.hit {
            hits.push(r, h);
        }
    }
}

/// The runner's entry for a ticket (`GET /api/runner` `tickets`).
pub(super) fn runner_entry<'a>(app: &'a App, id: &str) -> Option<&'a Value> {
    app.runner
        .as_ref()?
        .get("tickets")?
        .as_array()?
        .iter()
        .find(|t| t.get("id").and_then(Value::as_str) == Some(id))
}

/// Whether the ticket's Claude step is running now: the ticket is `working` and the runner's
/// entry for it says a Claude job runs.
fn agent_runs(app: &App, id: &str) -> bool {
    app.find(id)
        .is_some_and(|t| t.status == crate::ticket::Status::Working)
        && runner_entry(app, id).is_some_and(|e| {
            e.get("claude").and_then(Value::as_bool) == Some(true)
                && e.get("job").is_some_and(Value::is_string)
        })
}

/// What a message typed now would do (spec §2); the input line says it.
#[derive(Debug, Clone, PartialEq)]
pub enum Hint {
    /// A Claude step runs: the message goes into it; the line to show.
    Running(String),
    /// It can be sent and waits in the queue; the line to show.
    Send(String),
    /// No Claude step runs: the owner chooses a follow-up run or typing into the session.
    Choose(crate::runner_state::Mode),
    /// The ticket waits for an answer: the answer box.
    Answer,
    /// It cannot be sent; why.
    Refused(String),
}

impl Hint {
    /// The text of the input line.
    pub fn line(&self) -> String {
        use crate::runner_state::Mode;
        match self {
            Hint::Running(s) | Hint::Send(s) | Hint::Refused(s) => s.clone(),
            Hint::Choose(Mode::FollowUp) => "> follow-up run (tab: type to the session)".into(),
            Hint::Choose(Mode::Quick) => "> type to the session (tab: follow-up run)".into(),
            Hint::Answer => "> answer the question".into(),
        }
    }

    /// The input line while it is not being typed in: how to start (`i`), and what a
    /// message would do. `tab` is not offered: until `i` opens the box it picks agents.
    pub fn idle_line(&self) -> String {
        match self {
            Hint::Refused(s) => s.clone(),
            Hint::Choose(_) => "> i to type · a follow-up run, or typed to the session".into(),
            Hint::Answer => "> i to answer the question".into(),
            Hint::Running(s) | Hint::Send(s) => match s.strip_prefix("> ").unwrap_or(s) {
                "type to the agent" => "> i to type to the agent".into(),
                rest => format!("> i to type · {rest}"),
            },
        }
    }
}

/// What a message to ticket `id` would do now, from the ticket's status and the runner's
/// entry and chat for it. `target` is the sub-agent chosen in the agents list; it is
/// offered only while its agent id is known and a Claude step runs.
pub fn input_hint(
    app: &App,
    id: &str,
    mode: crate::runner_state::Mode,
    target: Option<&super::agents::AgentView>,
) -> Hint {
    use crate::ticket::Status;
    let Some(t) = app.find(id) else {
        return Hint::Refused("no such ticket".into());
    };
    let chat = app
        .runner
        .as_ref()
        .and_then(|r| r.get("chat"))
        .and_then(|c| c.get(id));
    let session = chat.and_then(|c| c.get("session")).and_then(Value::as_bool) == Some(true);
    let start_pending = chat
        .and_then(|c| c.get("start"))
        .is_some_and(|s| !s.is_null());
    let after_start = || Hint::Send("> queued: goes in after the follow-up starts".into());
    let when_run_starts = || Hint::Send("> queued: goes in when the run starts".into());
    match t.status {
        Status::Done => Hint::Refused("the ticket is done; its worktree is gone".into()),
        Status::NeedsYou => Hint::Answer,
        Status::Working if agent_runs(app, id) => {
            let sub = target.filter(|a| a.key != AgentKey::Main && a.agent_id.is_some());
            Hint::Running(match sub {
                Some(a) => format!("> to {} (via main)", a.label),
                None => "> type to the agent".into(),
            })
        }
        Status::Working => {
            let step = runner_entry(app, id)
                .and_then(|e| e.get("step"))
                .and_then(Value::as_str);
            match step {
                Some(s) => Hint::Send(format!("> queued: goes in after \"{s}\"")),
                None if start_pending => after_start(),
                None => when_run_starts(),
            }
        }
        _ if start_pending => after_start(),
        Status::Queued => when_run_starts(),
        _ if !session => Hint::Refused("no agent has worked on this ticket yet; queue it".into()),
        _ => Hint::Choose(mode),
    }
}

/// The sub-agent chosen in the agents list, if the followed ticket has one chosen.
pub fn input_target(app: &App, id: &str) -> Option<super::agents::AgentView> {
    if app.agent == AgentKey::Main {
        return None;
    }
    app.agents
        .get(id)?
        .list()
        .into_iter()
        .find(|a| a.key == app.agent)
}

/// The hint of an open message box, from its own mode and target.
pub fn box_hint(app: &App, b: &super::actions::MessageBox) -> Hint {
    let target = input_target(app, &b.ticket).filter(|a| a.agent_id == b.target);
    input_hint(app, &b.ticket, b.mode, target.as_ref())
}

/// The name of the first computer, else "this Mac".
pub(super) fn computer_name(app: &App) -> String {
    app.computers
        .as_ref()
        .and_then(|c| c.get(0))
        .and_then(|c| c.get("name"))
        .and_then(Value::as_str)
        .unwrap_or("this Mac")
        .to_string()
}

/// Glyph and colour of an agent's state; the working one spins.
pub(super) fn agent_glyph(s: AgentState, tick: usize) -> (char, u32) {
    match s {
        AgentState::Idle => ('·', theme::FAINT),
        AgentState::Working => (theme::spinner(tick), theme::WORKING),
        AgentState::Asks => ('◉', theme::NEEDS_YOU),
        AgentState::Done => ('✓', theme::DONE),
        AgentState::Failed => ('✗', theme::FAILED),
    }
}

/// Whether the runner has the ticket now: it is `working` and the runner lists it.
pub(super) fn ticket_runs(app: &App, id: &str) -> bool {
    app.find(id)
        .is_some_and(|t| t.status == crate::ticket::Status::Working)
        && runner_entry(app, id).is_some()
}

/// The glyph of an agent of a ticket. An agent still `Working` in a ticket the runner is not
/// running (it stopped, blocked, or the feed is old) does not spin: it is drawn stopped.
pub(super) fn ticket_agent_glyph(app: &App, id: &str, s: AgentState) -> (char, u32) {
    if s == AgentState::Working && !ticket_runs(app, id) {
        return ('·', theme::FAINT);
    }
    agent_glyph(s, app.tick)
}

/// The pull request number at the end of a `pr_url`.
pub(super) fn pr_number(url: &str) -> Option<String> {
    let n = url.trim_end_matches('/').rsplit('/').next()?;
    (!n.is_empty() && n.chars().all(|c| c.is_ascii_digit())).then(|| n.to_string())
}

/// Why a blocked ticket is blocked: the note of the history entry that blocked it, without
/// the "set status … → blocked: " head; all its lines.
pub(super) fn blocked_text(t: &crate::ticket::Ticket) -> String {
    let r = t.blocked_reason();
    let first = r.lines().next().unwrap_or("");
    let text = match first.find("→ blocked") {
        Some(i) if r.starts_with("set status ") => {
            let rest = &r[i + "→ blocked".len()..];
            rest.strip_prefix(':').unwrap_or(rest).trim().to_string()
        }
        _ => r.trim().to_string(),
    };
    if text.is_empty() {
        "no reason given".into()
    } else {
        text
    }
}

/// What to do about a blocked ticket, by its kind and reason.
pub(super) fn blocked_hint(kind: Option<&str>, reason: &str) -> &'static str {
    let r = reason.to_lowercase();
    if kind == Some(crate::github_token::GITHUB_TOKEN_KIND) {
        "t: set the GitHub token"
    } else if r.contains("provider already exists") {
        "a provider left from an earlier sandbox: delete it with `openshell provider delete <name>`, then q to queue again"
    } else if r.contains(&crate::runner::LOST_RUN.to_lowercase()) {
        "the server restarted during the run: q to run it again"
    } else if r.contains("still being created") {
        "q to queue it again once osh has finished creating the sandbox"
    } else {
        "fix the cause, then q to queue it again"
    }
}

/// Why a run waits, in words, while it waits: before its first step (the runner's own
/// reason) or between steps (a free slot, the usage limit, your answer).
pub(super) fn wait_text(app: &App, id: &str) -> Option<String> {
    let why = runner_entry(app, id)?.get("waiting")?.as_str()?;
    Some(match why {
        "slot" => "waiting for a free slot".into(),
        "usage_limit" => "waiting for the usage limit to reset".into(),
        "question" => "waiting for your answer".into(),
        other => other.to_string(),
    })
}

/// The MCP panel in place of the board, the details and the live parts; the bottom line stays.
pub fn draw_mcp(f: &mut Frame, app: &App, p: &crate::tui::mcp_panel::McpPanel) -> HitMap {
    let area = f.area();
    f.render_widget(
        Block::new().style(theme::text().bg(theme::paint(theme::BG))),
        area,
    );
    if area.width == 0 || area.height < 2 {
        return HitMap::default();
    }
    let screen = bottom::Screen::Mcp {
        confirming: p.confirm.is_some(),
    };
    bottom::draw(
        f,
        app,
        Rect::new(area.x, area.bottom() - 1, area.width, 1),
        screen,
    );
    mcp::draw(f, Rect::new(area.x, area.y, area.width, area.height - 1), p)
}

pub fn draw(f: &mut Frame, app: &App, layout: &Layout) -> HitMap {
    let area = f.area();
    let mut hits = HitMap::default();
    f.render_widget(
        Block::new().style(theme::text().bg(theme::paint(theme::BG))),
        area,
    );
    if area.width == 0 || area.height == 0 {
        return hits;
    }
    let main = Rect::new(area.x, area.y, area.width, area.height - 1);
    let screen = match layout.zoom.filter(|z| layout.visible(*z)) {
        Some(z) => bottom::Screen::Zoom(z),
        None => bottom::Screen::Focus(layout.focus),
    };
    bottom::draw(
        f,
        app,
        Rect::new(area.x, area.bottom() - 1, area.width, 1),
        screen,
    );

    let focus = |p: Part| layout.focus == p;
    let part = |f: &mut Frame, hits: &mut HitMap, p: Part, r: Rect| {
        let all_lanes = layout.zoom == Some(Part::Board) || !layout.visible(Part::Left);
        match p {
            Part::Left => left::draw(f, hits, app, r, focus(p)),
            Part::Board => board::draw(f, hits, app, layout, r, focus(p), all_lanes),
            Part::Live => live::draw(f, hits, app, r, focus(p)),
            Part::Details => details::draw(f, hits, app, r, focus(p), layout.zoom == Some(p)),
        }
    };

    if let Some(z) = layout.zoom.filter(|z| layout.visible(*z)) {
        part(f, &mut hits, z, main);
        return hits;
    }

    let w = main.width;
    let (left_w, det_w) = if w >= 60 {
        let side = (w * 3 / 10).clamp(20, 36);
        (
            if layout.visible(Part::Left) {
                side.min(34)
            } else {
                0
            },
            if layout.visible(Part::Details) {
                side
            } else {
                0
            },
        )
    } else {
        (0, 0)
    };
    let center = Rect::new(main.x + left_w, main.y, w - left_w - det_w, main.height);
    if left_w > 0 {
        part(
            f,
            &mut hits,
            Part::Left,
            Rect::new(main.x, main.y, left_w, main.height),
        );
    }
    if det_w > 0 {
        let x = main.right() - det_w;
        part(
            f,
            &mut hits,
            Part::Details,
            Rect::new(x, main.y, det_w, main.height),
        );
    }
    if layout.visible(Part::Board) {
        let mut bh = center.height * 9 / 20;
        if center.height >= 10 {
            bh = bh.max(6);
        }
        part(
            f,
            &mut hits,
            Part::Board,
            Rect::new(center.x, center.y, center.width, bh),
        );
        let live = Rect::new(center.x, center.y + bh, center.width, center.height - bh);
        part(f, &mut hits, Part::Live, live);
    } else {
        part(f, &mut hits, Part::Live, center);
    }
    hits
}

#[cfg(test)]
mod tests;
