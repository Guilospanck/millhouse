//! Look 5: draws the four parts and the bottom line, and records what can be clicked.

use super::agents::{AgentKey, AgentState};
use super::layout::{Edge, Layout, Part};
use super::state::App;
use super::theme;
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Clear, Padding, Paragraph};
use serde_json::Value;
use std::time::Instant;

mod board;
mod bottom;
pub(crate) use bottom::fit_hint;

/// `HH:MM` (local time) of an RFC 3339 timestamp.
pub(crate) fn feed_hhmm(s: &str) -> Option<String> {
    feed::hhmm(s, None)
}

/// Whether the bottom line warns of an agents' Claude token (`⚠ Claude token · A`).
pub(crate) fn bottom_claude_token_warning(app: &App) -> bool {
    bottom::claude_token_warning(app).is_some()
}
mod details;
mod left;
pub use left::project_names;
mod feed;
mod live;
pub mod mcp;
pub use feed::{FeedView, feed_lines};
pub mod overlay;
mod usage;
pub mod voice;

/// A clickable thing, for the mouse input.
#[derive(Debug, Clone, PartialEq)]
pub enum Hit {
    /// A whole part (click focuses it, the wheel scrolls it).
    Part(Part),
    /// A part's title (double click zooms it).
    PartTitle(Part),
    /// A part's hide key at the right of its top border.
    HideKey(Part),
    /// A computer's header row.
    Computer(String),
    /// A project of a computer: (computer, project).
    Project(String, String),
    /// A lane of the board by index (0 needs you, 1 working, 2 queued, 3 in review, 4 backlog, 5 done).
    Lane(usize),
    Ticket(String),
    Agent(String, AgentKey),
    /// A main agent of another computer: (computer, ticket).
    OtherAgent(String, String),
    /// A row of the agents view: the ticket.
    AgentRow(String),
    /// The session pane's area (mouse goes into the session).
    Pane,
    /// A block of the MCP panel (by index).
    McpBlock(usize),
    /// A key label of a block of the MCP panel.
    McpKey(usize, char),
    /// A toast in the top-right corner, by its place in `Toasts::shown` (0 is the top one).
    Toast(usize),
    /// An edge between two parts, for dragging. `start..start + len` is the span its
    /// fraction is measured over: the main width for the side edges, the middle height for
    /// the board's. `at` is the column (row for the board) of the border that is drawn, so a
    /// drag keeps it under the pointer.
    Edge {
        edge: Edge,
        start: u16,
        len: u16,
        at: u16,
    },
}

/// Where each clickable thing was drawn. Later entries sit on top of earlier ones.
#[derive(Debug, Default, Clone)]
pub struct HitMap {
    pub items: Vec<(Rect, Hit)>,
    /// Rows drawn cut short (ending in `…`), with their whole text: the pointer resting on
    /// one shows that text in a tip.
    pub clipped: Vec<(Rect, String)>,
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
        Part::Live => '=',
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
        if row.line.width() > area.width as usize {
            let text: String = row.line.spans.iter().map(|s| s.content.as_ref()).collect();
            hits.clipped.push((r, text.trim().to_string()));
        }
        let line = theme::fit_line(row.line, area.width as usize);
        let p = Paragraph::new(line).style(row.style.unwrap_or_default());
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

/// Glyph and colour of an agent's state; the working one spins.
pub(super) fn agent_glyph(s: AgentState, tick: usize) -> (char, u32) {
    match s {
        AgentState::Working => (theme::spinner(tick), theme::WORKING),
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
    } else if kind == Some(crate::toolchains::IMAGE_KIND) {
        "the image box opens by itself; or T on the project, then b"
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
        "claude_token" => "waiting for a new Claude token".into(),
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
    let part = |f: &mut Frame, hits: &mut HitMap, p: Part, r: Rect| match p {
        Part::Left => left::draw(f, hits, app, r, focus(p)),
        Part::Board => board::draw(f, hits, app, layout, r, focus(p)),
        Part::Live => live::draw(f, hits, app, r, focus(p)),
        Part::Details => details::draw(f, hits, app, r, focus(p), layout.zoom == Some(p)),
    };

    if let Some(z) = layout.zoom.filter(|z| layout.visible(*z)) {
        part(f, &mut hits, z, main);
        drag_copy(f, &hits, app);
        draw_toasts(f, &mut hits, app);
        draw_tip(f, &hits, app);
        return hits;
    }

    let ar = areas(layout, main);
    if let Some(r) = ar.left {
        part(f, &mut hits, Part::Left, r);
    }
    if let Some(r) = ar.details {
        part(f, &mut hits, Part::Details, r);
    }
    if let Some(r) = ar.board {
        part(f, &mut hits, Part::Board, r);
    }
    if let Some(r) = ar.live {
        part(f, &mut hits, Part::Live, r);
    }
    // the edges between parts, on top of everything drawn
    let middle = match (ar.board, ar.live) {
        (Some(b), Some(l)) => Some(Rect::new(b.x, b.y, b.width, b.height + l.height)),
        (b, l) => b.or(l),
    };
    if let Some(m) = middle {
        let rows = main.height.saturating_sub(1);
        if let Some(l) = ar.left {
            let edge = Hit::Edge {
                edge: Edge::Left,
                start: main.x,
                len: main.width,
                at: l.right() - 1,
            };
            hits.push(Rect::new(l.right() - 1, main.y + 1, 2, rows), edge);
        }
        if let Some(d) = ar.details {
            let edge = Hit::Edge {
                edge: Edge::Details,
                start: main.x,
                len: main.width,
                at: d.x,
            };
            hits.push(Rect::new(d.x.saturating_sub(1), main.y + 1, 2, rows), edge);
        }
        if let (Some(b), Some(l)) = (ar.board.filter(|b| b.height > 0), ar.live) {
            let edge = Hit::Edge {
                edge: Edge::Board,
                start: m.y,
                len: m.height,
                at: b.bottom() - 1,
            };
            // the board's bottom border and the agents part's top border, as the side
            // edges take both border columns; the agents title and hide key stay on top
            hits.push(Rect::new(b.x, b.bottom() - 1, b.width, 2), edge);
            let keep: Vec<_> = hits
                .items
                .iter()
                .filter(|(r, h)| {
                    r.y == l.y && matches!(h, Hit::PartTitle(Part::Live) | Hit::HideKey(Part::Live))
                })
                .cloned()
                .collect();
            hits.items.extend(keep);
        }
    }
    drag_copy(f, &hits, app);
    // the toasts come last: over the edges too, so a click on one reaches the toast
    draw_toasts(f, &mut hits, app);
    draw_tip(f, &hits, app);
    hits
}

/// The widest the hover tip gets, in columns, border and padding included.
const TIP_MAX: u16 = 60;

/// The whole text of a cut row the pointer rests on, in a box just under it (above it when
/// there is no room below). Not a hit: a click goes to what is under it.
fn draw_tip(f: &mut Frame, hits: &HitMap, app: &App) {
    let Some((x, y)) = app.hover else { return };
    if app.drag.is_some() {
        return;
    }
    let Some((row, text)) = hits
        .clipped
        .iter()
        .rev()
        .find(|(r, _)| x >= r.x && x < r.right() && y >= r.y && y < r.bottom())
    else {
        return;
    };
    let area = f.area();
    let max_w = TIP_MAX.min(area.width.saturating_sub(2));
    if max_w < 5 {
        return;
    }
    let wrapped = super::toasts::lines(text, usize::from(max_w - 4));
    let wide = wrapped.iter().map(|l| l.chars().count()).max().unwrap_or(0);
    let w = (wide as u16 + 4).clamp(5, max_w);
    let h = wrapped.len().max(1) as u16 + 2;
    let below = row.bottom();
    let ty = if below + h <= area.bottom() {
        below
    } else if row.y >= area.y + h {
        row.y - h
    } else {
        return;
    };
    let tx = row.x.min(area.right().saturating_sub(w));
    let r = Rect::new(tx, ty, w, h);
    f.render_widget(Clear, r);
    let lines: Vec<Line> = wrapped
        .into_iter()
        .map(|l| Line::from(Span::styled(l, theme::text())))
        .collect();
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(theme::fg(theme::FRAME_FOCUS))
        .padding(Padding::horizontal(1))
        .style(Style::new().bg(theme::paint(theme::BG)));
    f.render_widget(Paragraph::new(lines).block(block), r);
}

/// The dragged card's copy, over every part, inside the board; as wide as the card is drawn.
fn drag_copy(f: &mut Frame, hits: &HitMap, app: &App) {
    let Some(d) = &app.drag else {
        return;
    };
    let Some(board) = hits.area_of(&Hit::Part(Part::Board)) else {
        return;
    };
    let width = hits
        .area_of(&Hit::Ticket(d.id.clone()))
        .map_or(24, |r| r.width);
    // over a one-line target (the backlog · done line) the copy stays above it, so its
    // colour shows
    let keep = d
        .over
        .and_then(|l| hits.area_of(&Hit::Lane(l)))
        .filter(|r| r.height == 1)
        .map(|r| r.y);
    board::draw_drag_copy(f, app, board, width, keep);
}

/// The widest a toast gets, in columns, border and padding included.
const TOAST_MAX: u16 = 50;

/// The toasts that are shown, stacked in the top-right corner (the newest on top), each in a
/// rounded box in its kind's color; pushes their hits.
fn draw_toasts(f: &mut Frame, hits: &mut HitMap, app: &App) {
    use super::toasts::Kind;
    let area = f.area();
    let max_w = TOAST_MAX.min(area.width.saturating_sub(2));
    if max_w < 5 {
        return;
    }
    let mut y = area.y;
    for (i, t) in app.toasts.shown(Instant::now()).into_iter().enumerate() {
        let wrapped = super::toasts::lines(&t.text, usize::from(max_w - 4));
        let wide = wrapped.iter().map(|l| l.chars().count()).max().unwrap_or(0);
        let w = (wide as u16 + 4).clamp(5, max_w);
        let h = wrapped.len().max(1) as u16 + 2;
        if y + h > area.bottom() {
            break;
        }
        let r = Rect::new(area.right() - w - 1, y, w, h);
        let color = match t.kind {
            Kind::NeedsYou | Kind::Blocked | Kind::TokenExpiring | Kind::ClaudeToken => {
                theme::NEEDS_YOU
            }
            Kind::InReview => theme::IN_REVIEW,
            Kind::Done | Kind::Removed => theme::DONE,
        };
        f.render_widget(Clear, r);
        let lines: Vec<Line> = wrapped
            .into_iter()
            .map(|l| Line::from(Span::styled(l, theme::text())))
            .collect();
        let block = Block::bordered()
            .border_type(BorderType::Rounded)
            .border_style(theme::fg(color))
            .padding(Padding::horizontal(1))
            .style(Style::new().bg(theme::paint(theme::BG)));
        f.render_widget(Paragraph::new(lines).block(block), r);
        hits.push(r, Hit::Toast(i));
        y += h;
    }
}

/// Where each part goes when nothing is zoomed; `None` for a part that is not shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Areas {
    pub left: Option<Rect>,
    pub board: Option<Rect>,
    pub live: Option<Rect>,
    pub details: Option<Rect>,
}

/// Split `main` between the shown parts, using the saved sizes where there are any.
pub fn areas(layout: &Layout, main: Rect) -> Areas {
    let w = main.width;
    let permille = |p: u16| ((u32::from(w) * u32::from(p.min(1000)) + 500) / 1000) as u16;
    let shown_l = w >= 60 && layout.visible(Part::Left);
    let shown_d = w >= 60 && layout.visible(Part::Details);
    let (mut left_w, mut det_w) = if w >= 60 {
        let side = (w * 3 / 10).clamp(20, 36);
        (
            if layout.visible(Part::Left) {
                layout.sizes.left.map_or(side.min(34), permille)
            } else {
                0
            },
            if layout.visible(Part::Details) {
                layout.sizes.details.map_or(side, permille)
            } else {
                0
            },
        )
    } else {
        (0, 0)
    };
    // with neither the board nor the agents part shown, the side parts share the width
    let middle = layout.visible(Part::Board) || layout.visible(Part::Live);
    match (middle, shown_l, shown_d) {
        (false, true, true) => (left_w, det_w) = (w / 2, w - w / 2),
        (false, true, false) => (left_w, det_w) = (w, 0),
        (false, false, true) => (left_w, det_w) = (0, w),
        _ => {
            // the sides keep at least 12 columns and the middle at least 20, the details
            // part giving way first
            left_w = left_w.min(w);
            det_w = det_w.min(w);
            if shown_l {
                left_w = left_w.max(12);
            }
            if shown_d {
                det_w = det_w.max(12);
            }
            let mut need = (left_w + det_w).saturating_sub(w.saturating_sub(20));
            for floor in [12, 0] {
                let t = need.min(det_w.saturating_sub(floor));
                det_w -= t;
                need -= t;
                let t = need.min(left_w.saturating_sub(floor));
                left_w -= t;
                need -= t;
            }
        }
    }
    let center = Rect::new(main.x + left_w, main.y, w - left_w - det_w, main.height);
    let side = |shown: bool, x: u16, width: u16| {
        (shown && width > 0).then(|| Rect::new(x, main.y, width, main.height))
    };
    let left = side(shown_l || left_w > 0, main.x, left_w);
    let details = side(shown_d || det_w > 0, main.right() - det_w, det_w);
    let (board, live) = match (layout.visible(Part::Board), layout.visible(Part::Live)) {
        (true, true) => {
            let h = center.height;
            let bh = match layout.sizes.board {
                None => {
                    let bh = h * 9 / 20;
                    if h >= 10 { bh.max(6) } else { bh }
                }
                Some(p) => {
                    let bh = ((u32::from(h) * u32::from(p.min(1000)) + 500) / 1000) as u16;
                    if h >= 8 { bh.clamp(4, h - 4) } else { bh }
                }
            };
            (
                Some(Rect::new(center.x, center.y, center.width, bh)),
                Some(Rect::new(center.x, center.y + bh, center.width, h - bh)),
            )
        }
        (true, false) => (Some(center), None),
        (false, true) => (None, Some(center)),
        (false, false) => (None, None),
    };
    Areas {
        left,
        board,
        live,
        details,
    }
}

#[cfg(test)]
mod tests;
