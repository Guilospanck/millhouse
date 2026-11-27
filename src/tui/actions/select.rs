//! Moving the selection and the focus: pure changes to `App` and `Layout`.

use crate::ticket::Status;
use crate::tui::agents::AgentKey;
use crate::tui::input::Dir;
use crate::tui::layout::{Layout, Part};
use crate::tui::state::App;
use crate::tui::view::project_names;

/// Select a ticket (and its project); a new choice resets the details scroll.
pub fn select_ticket(app: &mut App, id: &str) {
    if app.ticket.as_deref() != Some(id) {
        app.details_scroll = 0;
        app.run_sel = None;
        app.saved = None;
    }
    app.ticket = Some(id.to_string());
    if let Some(p) = app.find(id).and_then(|t| t.project.clone()) {
        app.project = Some(p);
    }
    crate::tui::agents_view::select_from_board(app);
}

/// On every reload, after the board data is in: follow a working ticket, then drop an
/// agent selection that is no longer listed.
pub fn after_reload(app: &mut App) {
    follow_working(app);
    crate::tui::agents_view::select_from_board(app);
}

/// When the followed ticket is not active (see `after_reload`): when the followed ticket is not active (none, or it left `working` and
/// `needs_you`), follow a working ticket, the chosen project's first, else any. With nothing
/// working, a finished followed ticket stays, so its transcript can still be read.
pub fn follow_working(app: &mut App) {
    let active = |s: &Status| matches!(s, Status::Working | Status::NeedsYou);
    if app
        .followed
        .as_deref()
        .and_then(|id| app.find(id))
        .is_some_and(|t| active(&t.status))
    {
        return;
    }
    let pick = app
        .project
        .clone()
        .and_then(|p| app.all_lanes(&p)[1].first().map(|t| t.id.clone()))
        .or_else(|| {
            app.tickets
                .iter()
                .find(|t| t.status == Status::Working)
                .map(|t| t.id.clone())
        });
    if let Some(id) = pick
        && app.followed.as_deref() != Some(id.as_str())
    {
        app.followed = Some(id);
        app.agent = AgentKey::Main;
        app.live_scroll = 0;
        app.clear_boxes();
        super::on_follow(app);
    }
}

/// At the start nothing is chosen: pick the first project and follow its first working
/// ticket (else the first working ticket anywhere).
pub fn initial_selection(app: &mut App) {
    if app.project.is_some() || app.ticket.is_some() {
        return;
    }
    let Some(p) = project_names(app).into_iter().next() else {
        return;
    };
    if app.followed.is_none() {
        app.followed = app.all_lanes(&p)[1]
            .first()
            .map(|t| t.id.clone())
            .or_else(|| {
                app.tickets
                    .iter()
                    .find(|t| t.status == Status::Working)
                    .map(|t| t.id.clone())
            });
    }
    app.project = Some(p);
}

fn first_card(app: &App, project: &str) -> Option<String> {
    app.lanes(project)
        .iter()
        .find_map(|l| l.first().map(|t| t.id.clone()))
}

/// The selected card as (lane, index in lane), when it is in the current project.
fn position(app: &App) -> Option<(usize, usize)> {
    let (p, id) = (app.project.as_deref()?, app.ticket.as_deref()?);
    app.lanes(p)
        .iter()
        .enumerate()
        .find_map(|(i, l)| l.iter().position(|t| t.id == id).map(|k| (i, k)))
}

fn ensure_project(app: &mut App) -> Option<String> {
    if app.project.is_none() {
        app.project = project_names(app).into_iter().next();
    }
    app.project.clone()
}

/// `j/k`: the card above or below in its lane.
pub fn step_card(app: &mut App, down: bool, n: usize) {
    let Some(p) = ensure_project(app) else { return };
    let id = match position(app) {
        None => first_card(app, &p),
        Some((lane, k)) => {
            let l = &app.lanes(&p)[lane];
            let k = if down {
                (k + n).min(l.len() - 1)
            } else {
                k.saturating_sub(n)
            };
            Some(l[k].id.clone())
        }
    };
    if let Some(id) = id {
        select_ticket(app, &id);
    }
}

/// `h/l`: the nearest lane with cards on that side, at the same height when it can.
pub fn step_lane(app: &mut App, dir: Dir) {
    let Some(p) = ensure_project(app) else { return };
    let Some((lane, k)) = position(app) else {
        if let Some(id) = first_card(app, &p) {
            select_ticket(app, &id);
        }
        return;
    };
    let lanes = app.lanes(&p);
    let order: Vec<usize> = match dir {
        Dir::Left => (0..lane).rev().collect(),
        _ => (lane + 1..6).collect(),
    };
    if let Some(i) = order.into_iter().find(|i| !lanes[*i].is_empty()) {
        let id = lanes[i][k.min(lanes[i].len() - 1)].id.clone();
        select_ticket(app, &id);
    }
}

/// `J/K`: the next or previous project, wrapping; selects its first card.
pub fn step_project(app: &mut App, down: bool) {
    let names = project_names(app);
    if names.is_empty() {
        return;
    }
    let n = names.len();
    let i = app
        .project
        .as_ref()
        .and_then(|p| names.iter().position(|x| x == p));
    let next = match (i, down) {
        (Some(i), true) => (i + 1) % n,
        (Some(i), false) => (i + n - 1) % n,
        (None, true) => 0,
        (None, false) => n - 1,
    };
    let name = names[next].clone();
    app.ticket = first_card(app, &name);
    app.details_scroll = 0;
    app.run_sel = None;
    app.saved = None;
    app.project = Some(name);
    crate::tui::agents_view::select_from_board(app);
}

/// A row of the left part that the keys walk over.
#[derive(Debug, Clone, PartialEq)]
pub enum LeftRow {
    Project(String),
    Agent(String, AgentKey),
}

/// Projects, each followed by the agents of its working and asking tickets, as drawn.
pub fn left_rows(app: &App) -> Vec<LeftRow> {
    let mut rows = vec![];
    for name in project_names(app) {
        rows.push(LeftRow::Project(name.clone()));
        let lanes = app.all_lanes(&name);
        for t in lanes[0].iter().chain(lanes[1].iter()) {
            if !matches!(t.status, Status::Working | Status::NeedsYou) {
                continue;
            }
            rows.push(LeftRow::Agent(t.id.clone(), AgentKey::Main));
            if let Some(a) = app.agents.get(&t.id) {
                for v in a.list().into_iter().filter(|v| v.key != AgentKey::Main) {
                    rows.push(LeftRow::Agent(t.id.clone(), v.key));
                }
            }
        }
    }
    rows
}

/// `j/k` in the left part: one row, no wrapping. Landing on a project row clears the ticket.
pub fn step_left(app: &mut App, down: bool, n: usize) {
    let rows = left_rows(app);
    if rows.is_empty() {
        return;
    }
    let cur = rows.iter().position(|r| match (r, &app.ticket) {
        (LeftRow::Agent(id, k), Some(t)) => id == t && *k == app.agent,
        (LeftRow::Project(p), None) => app.project.as_ref() == Some(p),
        _ => false,
    });
    let i = match (cur, down) {
        (None, true) => 0,
        (None, false) => rows.len() - 1,
        (Some(i), true) => (i + n).min(rows.len() - 1),
        (Some(i), false) => i.saturating_sub(n),
    };
    match rows[i].clone() {
        LeftRow::Project(p) => {
            app.project = Some(p);
            app.ticket = None;
            app.details_scroll = 0;
            app.run_sel = None;
            app.saved = None;
            app.agent_sel = None;
        }
        LeftRow::Agent(id, key) => {
            select_ticket(app, &id);
            app.agent = key;
            app.live_scroll = 0;
        }
    }
}

/// `tab`: follow the next ticket of the current project that has a kept session and is
/// working, needs you or is in review, in board order (wrapping).
pub fn next_tab(app: &mut App) {
    let project = app.project.clone().or_else(|| {
        app.followed
            .as_deref()
            .and_then(|id| app.find(id))
            .and_then(|t| t.project.clone())
    });
    let live = |t: &&crate::ticket::Ticket| {
        t.project == project
            && matches!(
                t.status,
                Status::Working | Status::NeedsYou | Status::InReview
            )
            && super::kept_session(app, &t.id).is_some()
    };
    let at = app
        .followed
        .as_deref()
        .or(app.ticket.as_deref())
        .and_then(|id| app.tickets.iter().position(|t| t.id == id));
    let after = at.map_or(0, |i| i + 1);
    let next = app
        .tickets
        .iter()
        .skip(after)
        .find(live)
        .or_else(|| app.tickets.iter().find(live))
        .map(|t| t.id.clone());
    if let Some(id) = next
        && app.followed.as_deref() != Some(id.as_str())
    {
        app.followed = Some(id);
        app.agent = AgentKey::Main;
        app.live_scroll = 0;
    }
}

/// `ctrl-h/j/k/l`: the visible part in that direction. Nothing while a part is zoomed.
pub fn focus_part(layout: &mut Layout, dir: Dir) {
    if layout.zoom.is_some() {
        return;
    }
    let centre = |l: &Layout| {
        if l.visible(Part::Board) {
            Part::Board
        } else {
            Part::Live
        }
    };
    let to = match (layout.focus, dir) {
        (Part::Board | Part::Live, Dir::Left) => Part::Left,
        (Part::Details, Dir::Left) => centre(layout),
        (Part::Left, Dir::Right) => centre(layout),
        (Part::Board | Part::Live, Dir::Right) => Part::Details,
        (Part::Board, Dir::Down) => Part::Live,
        (Part::Live, Dir::Up) => Part::Board,
        _ => return,
    };
    if layout.visible(to) {
        layout.focus = to;
    }
}
