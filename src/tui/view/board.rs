//! Board part: the lanes of the selected project and their cards.

use super::super::agents::AgentState;
use super::super::layout::{Layout, Part};
use super::super::state::App;
use super::super::theme::{self, truncate};
use super::{
    Hit, HitMap, blocked_text, frame, pr_number, runner_entry, ticket_runs, title, wait_text,
};
use crate::computers::overview::LinkState;
use crate::ticket::{Status, Ticket};
use crate::tui::actions::moves::{drop_target, lane_of};
use crate::tui::input::CardDrag;
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Paragraph, Wrap};

const LANES: [(&str, u32); 6] = [
    ("needs you", theme::NEEDS_YOU),
    ("working", theme::WORKING),
    ("queued", theme::TEXT),
    ("in review", theme::IN_REVIEW),
    ("backlog", theme::TEXT),
    ("done", theme::DONE),
];
/// How much a card shows, chosen per lane from the room it has.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum CardSize {
    /// One row: the state bar and the title.
    Compact,
    /// Today's card: title and state line in a box.
    Normal,
    /// Title on up to two lines, state line and a meta line (id, tags, PR).
    Wide,
}

impl CardSize {
    fn height(self) -> u16 {
        match self {
            CardSize::Compact => 1,
            CardSize::Normal => 4,
            CardSize::Wide => 6,
        }
    }

    /// The size for a column whose card text is `inner` cells wide, stepping down while
    /// `count` cards do not all fit `room` rows. Compact is the floor (the lane scrolls).
    fn pick(inner: u16, count: usize, room: u16) -> CardSize {
        let mut size = match inner {
            0..=15 => CardSize::Compact,
            16..=29 => CardSize::Normal,
            _ => CardSize::Wide,
        };
        while size != CardSize::Compact && count * size.height() as usize > room as usize {
            size = if size == CardSize::Wide {
                CardSize::Normal
            } else {
                CardSize::Compact
            };
        }
        size
    }
}
const MIN_COL: u16 = 8;
/// The order lanes get a column as the board widens: done before backlog.
const LANE_PRIORITY: [usize; 6] = [0, 1, 2, 3, 5, 4];

/// `board · <computer> / <project>`; `board · <computer> · all projects` when it shows the
/// whole computer (`board · <computer>` with no project selected): this computer is `this`.
/// When the width is short the computer part is ellipsized first (down to 4 cells), then the
/// project's.
fn board_title(app: &App, width: u16) -> String {
    let computer = if app.computer == crate::computers::this_computer() {
        "this"
    } else {
        app.computer.as_str()
    };
    if app.whole {
        let room = (width as usize).saturating_sub(10 + "board ·  · all projects".chars().count());
        return format!("board · {} · all projects", truncate(computer, room.max(4)));
    }
    let Some(p) = app.project.as_deref() else {
        let room = (width as usize).saturating_sub(10 + "board · ".chars().count());
        return format!("board · {}", truncate(computer, room.max(1)));
    };
    // " " + title + " " and the corners, plus room for the hide key.
    let room = (width as usize).saturating_sub(10);
    let fixed = "board · ".chars().count() + " / ".chars().count();
    let (c, p) = (computer.chars().count(), p.chars().count());
    let c_room = room.saturating_sub(fixed + p).clamp(4.min(c), c);
    let p_room = room.saturating_sub(fixed + c_room).max(1);
    format!(
        "board · {} / {}",
        truncate(computer, c_room),
        truncate(app.project.as_deref().unwrap_or(""), p_room)
    )
}

pub fn draw(
    f: &mut Frame,
    hits: &mut HitMap,
    app: &App,
    _layout: &Layout,
    area: Rect,
    focused: bool,
) {
    let name = board_title(app, area.width);
    let inner = frame(f, hits, area, Part::Board, title(name), focused);
    if inner.width == 0 || inner.height == 0 {
        return;
    }
    // a message too long for the board wraps between words, so none of it is lost
    let msg = |f: &mut Frame, lines: Vec<Line<'static>>| {
        f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: true }), inner);
    };
    // Off: nothing of before is shown, whatever was loaded.
    let off = app
        .summary(&app.computer)
        .map(|s| s.state)
        .filter(|_| app.off);
    if let Some(state @ (LinkState::Off | LinkState::Connecting | LinkState::Idle)) = off
        && let Some(t) = app.off_text()
    {
        let colour = match state {
            LinkState::Off => theme::FAILED,
            _ => theme::WORKING,
        };
        return msg(f, vec![Line::styled(t, theme::bold(colour))]);
    }
    if !app.reachable || off == Some(LinkState::NotRunning) {
        let second = if app.starting {
            "starting server...".to_string()
        } else {
            format!(
                "server not running on {}  S start it",
                crate::tui::actions::clean(&app.computer)
            )
        };
        return msg(
            f,
            vec![
                Line::styled("server not reachable", theme::bold(theme::FAILED)),
                Line::styled(second, theme::faint()),
            ],
        );
    }
    if !app.loaded_once {
        return msg(f, vec![Line::styled("loading...", theme::faint())]);
    }
    let Some(lanes) = app.board_lanes() else {
        return msg(f, vec![Line::styled("no project selected", theme::faint())]);
    };
    if app.whole && app.projects.is_empty() {
        return msg(f, vec![Line::styled("no projects", theme::faint())]);
    }
    let dragged = dragged(app).map(|(_, t)| t.id.clone());
    let target = drop_colour(app);

    // all six lanes; fewer only when MIN_COL per lane does not fit
    let mut n: u16 = 6;
    while n > 1 && inner.width / n < MIN_COL {
        n -= 1;
    }
    let mut shown: Vec<usize> = LANE_PRIORITY[..n as usize].to_vec();
    shown.sort_unstable();
    let summary_row = n < 6;
    let col_w = inner.width / n;
    let cards_h = inner.height.saturating_sub(1 + u16::from(summary_row));
    for (c, &i) in shown.iter().enumerate() {
        let x = inner.x + col_w * c as u16;
        let last = c as u16 == n - 1;
        let w = if last { inner.right() - x } else { col_w };
        let lane = &lanes[i];
        let (label, color) = LANES[i];
        hits.push(Rect::new(x, inner.y, w, 1 + cards_h), Hit::Lane(i));
        // the lane a dragged card is over: its name and outline turn green when a drop
        // moves it there, red when not
        let over = target.filter(|(l, _)| *l == i).map(|(_, c)| c);
        let head = Line::from(vec![
            Span::styled(label.to_string(), theme::bold(over.unwrap_or(color))),
            Span::styled(format!(" {}", lane.len()), theme::faint()),
        ]);
        f.render_widget(Paragraph::new(head), Rect::new(x, inner.y, w, 1));

        if let Some(colour) = over
            && cards_h > 0
        {
            // drawn before the cards, so they stay whole on top of it
            let block = Block::bordered()
                .border_type(BorderType::Rounded)
                .border_style(theme::fg(colour));
            f.render_widget(block, Rect::new(x, inner.y + 1, w, cards_h));
        }
        let cw = if last { w } else { w.saturating_sub(1) };
        let size = CardSize::pick(cw.saturating_sub(2), lane.len(), cards_h);
        let ch = size.height();
        let visible = (cards_h / ch) as usize;
        if visible == 0 {
            continue;
        }
        let sel = lane
            .iter()
            .position(|t| app.ticket.as_deref() == Some(t.id.as_str()));
        let first = sel.map_or(0, |s| (s + 1).saturating_sub(visible));
        for (k, t) in lane.iter().skip(first).take(visible).enumerate() {
            let r = Rect::new(x, inner.y + 1 + k as u16 * ch, cw, ch);
            card(
                f,
                hits,
                app,
                t,
                r,
                size,
                app.ticket.as_deref() == Some(t.id.as_str()),
                dragged.as_deref() == Some(t.id.as_str()),
            );
        }
    }
    if summary_row {
        // backlog and done (and any lane too narrow to show) collapse into one line
        // and each name is a drop region for its lane
        let y = inner.bottom() - 1;
        let mut x = inner.x;
        let mut spans = vec![];
        for (k, i) in (0..6).filter(|i| !shown.contains(i)).enumerate() {
            if k > 0 {
                spans.push(Span::styled(" · ", theme::faint()));
                x += 3;
            }
            let text = format!("{} {}", LANES[i].0, lanes[i].len());
            let w = (text.chars().count() as u16).min(inner.right().saturating_sub(x));
            if w > 0 {
                hits.push(Rect::new(x, y, w, 1), Hit::Lane(i));
            }
            x += text.chars().count() as u16;
            let style = match target.filter(|(l, _)| *l == i) {
                Some((_, colour)) => theme::bold(colour),
                None => theme::faint(),
            };
            spans.push(Span::styled(text, style));
        }
        f.render_widget(
            Paragraph::new(Line::from(spans)),
            Rect::new(inner.x, y, inner.width, 1),
        );
    }
}

fn state_color(s: Status) -> u32 {
    match s {
        Status::NeedsYou => theme::NEEDS_YOU,
        Status::Working => theme::WORKING,
        Status::InReview => theme::IN_REVIEW,
        Status::Done => theme::DONE,
        Status::Blocked => theme::FAILED,
        Status::Queued | Status::Backlog => theme::FAINT,
    }
}

/// The card being dragged and its ticket; None when nothing is dragged or the ticket is gone.
fn dragged(app: &App) -> Option<(&CardDrag, &Ticket)> {
    let d = app.drag.as_ref()?;
    Some((d, app.find(&d.id)?))
}

/// The lane the dragged card is over and its colour: green when a drop there moves the
/// ticket, red when it does not. None over the lane it was picked up in (a drop there does
/// nothing) and over the lane it is in now (the runner may have moved it mid-drag).
fn drop_colour(app: &App) -> Option<(usize, u32)> {
    let (d, t) = dragged(app)?;
    let lane = d
        .over
        .filter(|l| Some(*l) != d.from && *l != lane_of(t.status))?;
    let moves = drop_target(t.status, lane, t.pr_url.is_some()).is_some();
    Some((lane, if moves { theme::DONE } else { theme::FAILED }))
}

/// The copy of the dragged card that follows the pointer, drawn over everything else: a
/// one-line box as wide as the card (`width`), kept inside `board`, and above row `keep`
/// when that row must stay visible.
pub fn draw_drag_copy(f: &mut Frame, app: &App, board: Rect, width: u16, keep: Option<u16>) {
    let Some((d, t)) = dragged(app) else {
        return;
    };
    let (w, h) = (width.max(8).min(board.width), 3u16.min(board.height));
    if w < 4 || h < 3 {
        return;
    }
    let x =
        d.x.saturating_sub(d.grab.0)
            .clamp(board.x, board.right() - w);
    let mut y =
        d.y.saturating_sub(d.grab.1)
            .clamp(board.y, board.bottom() - h);
    if let Some(row) = keep
        && y <= row
        && y + h > row
    {
        // no room above the row: the row's colour matters more than the copy
        if row < board.y + h {
            return;
        }
        y = row - h;
    }
    let r = Rect::new(x, y, w, h);
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(theme::fg(theme::WORKING))
        .style(theme::text().bg(theme::paint(theme::BG)));
    let inner = block.inner(r);
    f.render_widget(ratatui::widgets::Clear, r);
    f.render_widget(block, r);
    let name = t.title.clone().unwrap_or_else(|| t.id.clone());
    f.render_widget(
        Paragraph::new(Line::styled(
            truncate(&name, inner.width as usize),
            theme::bold(theme::BRIGHT),
        )),
        inner,
    );
}

#[allow(clippy::too_many_arguments)]
fn card(
    f: &mut Frame,
    hits: &mut HitMap,
    app: &App,
    t: &Ticket,
    r: Rect,
    size: CardSize,
    selected: bool,
    dimmed: bool,
) {
    if r.width < 4 || r.height < size.height() {
        return;
    }
    if size == CardSize::Compact {
        let name = t.title.clone().unwrap_or_else(|| t.id.clone());
        let style = if selected {
            theme::bold(theme::BRIGHT)
        } else {
            theme::text()
        };
        f.buffer_mut()[(r.x, r.y)]
            .set_symbol("▌")
            .set_style(theme::fg(state_color(t.status)));
        f.render_widget(
            Paragraph::new(name_line(app, t, &name, r.width as usize - 1, style)),
            Rect::new(r.x + 1, r.y, r.width - 1, 1),
        );
        if dimmed {
            f.buffer_mut().set_style(r, theme::faint());
        }
        hits.push(r, Hit::Ticket(t.id.clone()));
        return;
    }
    let border = if selected {
        theme::WORKING
    } else {
        theme::FRAME
    };
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(theme::fg(border));
    let inner = block.inner(r);
    f.render_widget(block, r);
    // the state colour takes the whole left border, a heavy line from corner to corner that
    // joins the light top and bottom borders (as the web card's thick left border does)
    let bar = theme::fg(state_color(t.status));
    let last = r.bottom().saturating_sub(1);
    for y in r.y..r.bottom() {
        let symbol = match y {
            y if y == r.y => "┎",
            y if y == last => "┖",
            _ => "┃",
        };
        f.buffer_mut()[(r.x, y)].set_symbol(symbol).set_style(bar);
    }
    let w = inner.width as usize;
    let name = t.title.clone().unwrap_or_else(|| t.id.clone());
    let name_style = if selected {
        theme::bold(theme::BRIGHT)
    } else {
        theme::text()
    };
    let mut y = inner.y;
    if size == CardSize::Wide {
        let tag = project_tag(app, t);
        let tw: usize = tag.iter().map(|s| s.content.chars().count()).sum();
        let (first, rest) = split_title(&name, w.saturating_sub(tw));
        let lines = [Some(first), rest];
        for (k, line) in lines.into_iter().flatten().enumerate() {
            let mut spans = if k == 0 { tag.clone() } else { vec![] };
            let room = if k == 0 { w.saturating_sub(tw) } else { w };
            spans.push(Span::styled(truncate(&line, room), name_style));
            f.render_widget(
                Paragraph::new(Line::from(spans)),
                Rect::new(inner.x, y, inner.width, 1),
            );
            y += 1;
        }
        y = inner.y + 2;
    } else {
        f.render_widget(
            Paragraph::new(name_line(app, t, &name, w, name_style)),
            Rect::new(inner.x, y, inner.width, 1),
        );
        y += 1;
    }
    f.render_widget(
        Paragraph::new(state_line(app, t, w)),
        Rect::new(inner.x, y, inner.width, 1),
    );
    if size == CardSize::Wide {
        f.render_widget(
            Paragraph::new(Line::styled(truncate(&meta_line(t), w), theme::faint())),
            Rect::new(inner.x, y + 1, inner.width, 1),
        );
    }
    if dimmed {
        // the card being dragged stays in its lane, faint, until the drop
        f.buffer_mut().set_style(r, theme::faint());
    }
    hits.push(r, Hit::Ticket(t.id.clone()));
}

/// The tile of a card's project (its letter on the project's colour, as in the projects part)
/// when the board shows every project of its computer; nothing otherwise.
fn project_tag(app: &App, t: &Ticket) -> Vec<Span<'static>> {
    let Some(p) = t.project.as_deref().filter(|_| app.whole) else {
        return vec![];
    };
    let letter = p.chars().next().unwrap_or('?').to_uppercase().to_string();
    let tile = ratatui::style::Style::default()
        .fg(theme::paint(theme::BG))
        .bg(theme::tile_color(p));
    vec![Span::styled(letter, tile), Span::raw(" ")]
}

/// A card's name in `w` cells, after its project's tile when the board shows every project.
fn name_line(
    app: &App,
    t: &Ticket,
    name: &str,
    w: usize,
    style: ratatui::style::Style,
) -> Line<'static> {
    let mut spans = project_tag(app, t);
    let tw: usize = spans.iter().map(|s| s.content.chars().count()).sum();
    spans.push(Span::styled(truncate(name, w.saturating_sub(tw)), style));
    Line::from(spans)
}

/// The title cut into a first line of at most `w` cells and the rest, if any.
fn split_title(name: &str, w: usize) -> (String, Option<String>) {
    let chars: Vec<char> = name.chars().collect();
    if chars.len() <= w {
        return (name.to_string(), None);
    }
    // break at the last space that fits, else mid-word
    let cut = chars[..=w]
        .iter()
        .rposition(|c| *c == ' ')
        .filter(|i| *i > 0)
        .unwrap_or(w);
    let first: String = chars[..cut].iter().collect();
    let rest: String = chars[cut..].iter().collect();
    (first, Some(rest.trim_start().to_string()))
}

/// `T-0003 · tag tag · PR #17`; the PR is left out for a card in review, whose state line
/// already shows it, and the id for a card without a title, whose title line already is it.
fn meta_line(t: &Ticket) -> String {
    let mut parts = vec![];
    if t.title.is_some() {
        parts.push(t.id.clone());
    }
    if !t.tags.is_empty() {
        parts.push(t.tags.join(" "));
    }
    if t.status != Status::InReview
        && let Some(n) = t.pr_url.as_deref().and_then(pr_number)
    {
        parts.push(format!("PR #{n}"));
    }
    parts.join(" · ")
}

fn state_line(app: &App, t: &Ticket, w: usize) -> Line<'static> {
    match t.status {
        Status::NeedsYou => {
            let q = t
                .question
                .as_ref()
                .map(|q| q.text.as_str())
                .unwrap_or("needs you");
            let q = q.lines().next().unwrap_or("");
            Line::from(vec![
                Span::styled("◉ ", theme::fg(theme::NEEDS_YOU)),
                Span::styled(
                    truncate(q, w.saturating_sub(2)),
                    theme::fg(theme::NEEDS_YOU),
                ),
            ])
        }
        Status::Blocked => {
            let r = blocked_text(t);
            let r = r.lines().next().unwrap_or("");
            let mut spans = vec![Span::styled("✕ ", theme::fg(theme::FAILED))];
            let mut room = w.saturating_sub(2);
            if t.blocked_kind.as_deref() == Some(crate::github_token::GITHUB_TOKEN_KIND) {
                // the key is two cells wide
                spans.push(Span::styled("🔑 token ", theme::fg(theme::NEEDS_YOU)));
                room = room.saturating_sub(9);
            } else if t.blocked_kind.as_deref() == Some(crate::toolchains::IMAGE_KIND) {
                // the toolbox is two cells wide
                spans.push(Span::styled("🧰 image ", theme::fg(theme::NEEDS_YOU)));
                room = room.saturating_sub(9);
            }
            spans.push(Span::styled(truncate(r, room), theme::fg(theme::FAILED)));
            Line::from(spans)
        }
        Status::Working if has_no_step(app, t) && wait_text(app, &t.id).is_some() => {
            waiting_line(app, t, w)
        }
        Status::Working => working_line(app, t),
        Status::Queued if wait_text(app, &t.id).is_some() => waiting_line(app, t, w),
        Status::Queued => Line::from(vec![
            Span::styled("◌ ", theme::faint()),
            Span::styled("any free computer", theme::faint()),
        ]),
        Status::InReview => {
            let pr = t.pr_url.as_deref().and_then(pr_number);
            Line::from(vec![
                Span::styled("◆ ", theme::fg(theme::IN_REVIEW)),
                Span::styled(
                    pr.map_or("in review".to_string(), |n| format!("PR #{n}")),
                    theme::fg(theme::IN_REVIEW),
                ),
            ])
        }
        Status::Backlog => Line::styled("· backlog", theme::faint()),
        Status::Done => Line::styled("✓ done", theme::fg(theme::DONE)),
    }
}

/// A run with no step yet: it waits before its first one.
fn has_no_step(app: &App, t: &Ticket) -> bool {
    runner_entry(app, &t.id).is_none_or(|e| e.get("step").is_none_or(|s| s.is_null()))
}

fn waiting_line(app: &App, t: &Ticket, w: usize) -> Line<'static> {
    let why = wait_text(app, &t.id).unwrap_or_default();
    Line::from(vec![
        Span::styled("◌ ", theme::faint()),
        Span::styled(truncate(&why, w.saturating_sub(2)), theme::faint()),
    ])
}

fn working_line(app: &App, t: &Ticket) -> Line<'static> {
    let agents = app.agents.get(&t.id).map(|a| a.list()).unwrap_or_default();
    let mut spans = vec![];
    for a in &agents {
        let (glyph, color) = match a.state {
            AgentState::Working if !ticket_runs(app, &t.id) => ("●", theme::FAINT),
            AgentState::Working => ("●", theme::WORKING),
            AgentState::Done => ("●", theme::DONE),
            AgentState::Failed => ("●", theme::FAILED),
        };
        spans.push(Span::styled(glyph, theme::fg(color)));
    }
    if !spans.is_empty() {
        spans.push(Span::raw(" "));
    }
    let step = runner_entry(app, &t.id).and_then(|e| {
        let name = e.get("step")?.as_str()?;
        let i = e.get("index")?.as_u64()?;
        let n = e.get("total")?.as_u64()?;
        Some(format!("{name} {i}/{n}"))
    });
    let text = if agents.len() > 1 {
        format!("{} agents", agents.len())
    } else {
        step.unwrap_or_else(|| "working".into())
    };
    spans.push(Span::styled(text, theme::text()));
    Line::from(spans)
}
