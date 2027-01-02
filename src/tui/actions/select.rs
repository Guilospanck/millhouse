//! Moving the selection and the focus: pure changes to `App` and `Layout`.

use crate::computers::overview::LinkState;
use crate::ticket::Status;
use crate::tui::agents::AgentKey;
use crate::tui::input::Dir;
use crate::tui::layout::{Layout, Part};
use crate::tui::state::{App, BoardChoice};
use crate::tui::view::project_names;

/// Select a ticket (and its project); a new choice resets the details scroll. Choosing
/// another ticket than the session's agent leaves the session.
pub fn select_ticket(app: &mut App, id: &str) {
    if app.in_session && app.agent_sel.as_deref() != Some(id) {
        app.in_session = false;
    }
    if app.ticket.as_deref() != Some(id) {
        app.details_scroll = 0;
        app.details_step = None;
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

/// When the followed ticket is not active (none, or it left `working` and `needs_you`),
/// follow a working ticket: the chosen project's first, else any. With nothing working, a
/// finished followed ticket stays, so its transcript can still be read. In the session
/// nothing changes: a reload never takes the owner out of it.
pub fn follow_working(app: &mut App) {
    if app.in_session {
        return;
    }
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
        super::on_follow(app);
    }
}

/// At the start nothing is chosen: pick the first project and follow its first working
/// ticket (else the first working ticket anywhere).
pub fn initial_selection(app: &mut App) {
    if app.whole || app.project.is_some() || app.ticket.is_some() {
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

/// The first card the board shows.
fn first_board_card(app: &App) -> Option<String> {
    app.board_lanes()?
        .iter()
        .find_map(|l| l.first().map(|t| t.id.clone()))
}

/// The selected card as (lane, index in lane), when the board shows it.
fn position(app: &App) -> Option<(usize, usize)> {
    let id = app.ticket.as_deref()?;
    app.board_lanes()?
        .iter()
        .enumerate()
        .find_map(|(i, l)| l.iter().position(|t| t.id == id).map(|k| (i, k)))
}

/// Whether the board shows something; with nothing chosen, the first project.
fn ensure_project(app: &mut App) -> bool {
    if !app.whole && app.project.is_none() {
        app.project = project_names(app).into_iter().next();
    }
    app.whole || app.project.is_some()
}

/// `j/k`: the card above or below in its lane.
pub fn step_card(app: &mut App, down: bool, n: usize) {
    if !ensure_project(app) {
        return;
    }
    let id = match position(app) {
        None => first_board_card(app),
        Some((lane, k)) => {
            let Some(lanes) = app.board_lanes() else {
                return;
            };
            let l = &lanes[lane];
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
    if !ensure_project(app) {
        return;
    }
    let Some((lane, k)) = position(app) else {
        if let Some(id) = first_board_card(app) {
            select_ticket(app, &id);
        }
        return;
    };
    let Some(lanes) = app.board_lanes() else {
        return;
    };
    let order: Vec<usize> = match dir {
        Dir::Left => (0..lane).rev().collect(),
        _ => (lane + 1..6).collect(),
    };
    if let Some(i) = order.into_iter().find(|i| !lanes[*i].is_empty()) {
        let id = lanes[i][k.min(lanes[i].len() - 1)].id.clone();
        select_ticket(app, &id);
    }
}

/// Show a board: on the board's computer the choice is selected here (the ticket, else the
/// project with no ticket); on another computer it is asked of the UI loop, which shows that
/// computer's board and selects the ticket once the board has it. A choice on the board's
/// computer drops a request not yet taken (a quick `j` then `k` does not switch).
pub fn choose(app: &mut App, c: BoardChoice) {
    if c.computer != app.computer {
        app.board_request = Some(c);
        return;
    }
    app.board_request = None;
    // no project and no ticket: the computer itself, all its projects
    app.whole = c.project.is_none() && c.ticket.is_none();
    match (c.ticket, c.project) {
        (Some(id), _) => select_ticket(app, &id),
        (None, Some(p)) => {
            app.project = Some(p);
            app.ticket = None;
            app.details_scroll = 0;
            app.agent_sel = None;
        }
        // the computer itself: every project, no card selected
        (None, None) => {
            app.project = None;
            app.ticket = None;
            app.details_scroll = 0;
            app.agent_sel = None;
        }
    }
}

/// Show project `name` of the board's computer, also when the board showed every project.
pub fn choose_project(app: &mut App, name: String) {
    let c = BoardChoice {
        computer: app.computer.clone(),
        project: Some(name),
        ticket: None,
    };
    choose(app, c);
}

/// Show computer `name` whole: the board shows every project of it. Already shown whole,
/// the selection stays.
pub fn choose_computer(app: &mut App, name: &str) {
    if name == app.computer && app.whole {
        app.board_request = None;
        return;
    }
    choose(
        app,
        BoardChoice {
            computer: name.to_string(),
            project: None,
            ticket: None,
        },
    );
}

/// The choice of ticket `ticket` of computer `computer`, in the project the overview lists
/// it under (the board's own tickets name theirs).
pub fn choose_ticket(app: &mut App, computer: &str, ticket: &str) {
    let project = app
        .summary(computer)
        .and_then(|s| s.agents.iter().find(|a| a.ticket == ticket))
        .map(|a| a.project.clone())
        .or_else(|| {
            (computer == app.computer)
                .then(|| app.find(ticket).and_then(|t| t.project.clone()))
                .flatten()
        });
    choose(
        app,
        BoardChoice {
            computer: computer.to_string(),
            project,
            ticket: Some(ticket.to_string()),
        },
    );
}

/// `J/K`: the next or previous project of the groups in order, wrapping; on the board's
/// computer its first card is selected.
pub fn step_project(app: &mut App, down: bool) {
    let names: Vec<(String, String)> = left_rows(app)
        .into_iter()
        .filter_map(|r| match r {
            LeftRow::Project { computer, name } => Some((computer, name)),
            LeftRow::Agent { .. } | LeftRow::Computer { .. } => None,
        })
        .collect();
    if names.is_empty() {
        return;
    }
    let n = names.len();
    let i = app
        .project
        .as_ref()
        .and_then(|p| names.iter().position(|(c, x)| *c == app.computer && x == p));
    let next = match (i, down) {
        (Some(i), true) => (i + 1) % n,
        (Some(i), false) => (i + n - 1) % n,
        (None, true) => 0,
        (None, false) => n - 1,
    };
    let (computer, name) = names[next].clone();
    let ticket = (computer == app.computer)
        .then(|| first_card(app, &name))
        .flatten();
    choose(
        app,
        BoardChoice {
            computer,
            project: Some(name),
            ticket,
        },
    );
}

/// A row of the left part that the keys walk over.
#[derive(Debug, Clone, PartialEq)]
pub enum LeftRow {
    /// A computer that is on and has no projects: the walk stops on it so it can be chosen.
    Computer {
        computer: String,
    },
    Project {
        computer: String,
        name: String,
    },
    Agent {
        computer: String,
        ticket: String,
        key: AgentKey,
    },
}

/// The rows as drawn, group by group: the board's computer (loaded and on) gives its projects
/// each followed by the agents of its working and asking tickets; another computer gives
/// what the overview says of it; an off one gives none.
pub fn left_rows(app: &App) -> Vec<LeftRow> {
    let mut rows = vec![];
    if app.overview.is_empty() {
        board_left_rows(app, &mut rows);
        return rows;
    }
    for s in &app.overview {
        if matches!(s.state, LinkState::Off | LinkState::NotRunning) {
            continue;
        }
        if s.name == app.computer && !app.off && !app.projects.is_empty() {
            board_left_rows(app, &mut rows);
            continue;
        }
        if s.projects.is_empty() && matches!(s.state, LinkState::Local | LinkState::Connected) {
            rows.push(LeftRow::Computer {
                computer: s.name.clone(),
            });
        }
        for p in &s.projects {
            rows.push(LeftRow::Project {
                computer: s.name.clone(),
                name: p.name.clone(),
            });
            for a in s.agents.iter().filter(|a| {
                a.project == p.name && matches!(a.status, Status::Working | Status::NeedsYou)
            }) {
                rows.push(LeftRow::Agent {
                    computer: s.name.clone(),
                    ticket: a.ticket.clone(),
                    key: AgentKey::Main,
                });
            }
        }
    }
    rows
}

fn board_left_rows(app: &App, rows: &mut Vec<LeftRow>) {
    let computer = &app.computer;
    for name in project_names(app) {
        rows.push(LeftRow::Project {
            computer: computer.clone(),
            name: name.clone(),
        });
        let lanes = app.all_lanes(&name);
        for t in lanes[0].iter().chain(lanes[1].iter()) {
            if !matches!(t.status, Status::Working | Status::NeedsYou) {
                continue;
            }
            rows.push(LeftRow::Agent {
                computer: computer.clone(),
                ticket: t.id.clone(),
                key: AgentKey::Main,
            });
            if let Some(a) = app.agents.get(&t.id) {
                for v in a.list().into_iter().filter(|v| v.key != AgentKey::Main) {
                    rows.push(LeftRow::Agent {
                        computer: computer.clone(),
                        ticket: t.id.clone(),
                        key: v.key,
                    });
                }
            }
        }
    }
}

/// `j/k` in the left part: one row, no wrapping, across computers. Landing on a project row
/// clears the ticket. A step counts from a board asked for and not yet shown, so `j` then `k`
/// comes back and a second `j` goes on.
pub fn step_left(app: &mut App, down: bool, n: usize) {
    let rows = left_rows(app);
    if rows.is_empty() {
        return;
    }
    let asked = app.board_request.as_ref().map(|c| {
        rows.iter().position(|r| match (r, &c.ticket) {
            (
                LeftRow::Agent {
                    computer, ticket, ..
                },
                Some(t),
            ) => *computer == c.computer && ticket == t,
            (LeftRow::Project { computer, name }, None) => {
                *computer == c.computer && c.project.as_ref() == Some(name)
            }
            (LeftRow::Computer { computer }, None) => {
                *computer == c.computer && c.project.is_none()
            }
            _ => false,
        })
    });
    let cur = asked.unwrap_or_else(|| {
        rows.iter().position(|r| match (r, &app.ticket) {
            (
                LeftRow::Agent {
                    computer,
                    ticket,
                    key,
                },
                Some(t),
            ) => *computer == app.computer && ticket == t && *key == app.agent,
            // on the whole board `project` only follows the card: no project row is current
            (LeftRow::Project { computer, name }, None) => {
                !app.whole && *computer == app.computer && app.project.as_ref() == Some(name)
            }
            (LeftRow::Computer { computer }, None) => {
                *computer == app.computer && app.project.is_none()
            }
            _ => false,
        })
    });
    // the whole computer shown (its header chosen): `j` goes to its first row, `k` to the
    // row above it
    let (whole, shown) = match &app.board_request {
        Some(c) => (
            c.project.is_none() && c.ticket.is_none(),
            c.computer.as_str(),
        ),
        None => (app.whole, app.computer.as_str()),
    };
    let start = rows.iter().position(|r| left_row_computer(r) == shown);
    let i = match (cur, down, whole, start) {
        (None, true, true, Some(s)) => s,
        (None, false, true, Some(s)) => s.saturating_sub(1),
        (cur, down, _, _) => match (cur, down) {
            (None, true) => 0,
            (None, false) => rows.len() - 1,
            (Some(i), true) => (i + n).min(rows.len() - 1),
            (Some(i), false) => i.saturating_sub(n),
        },
    };
    match rows[i].clone() {
        LeftRow::Computer { computer } => choose(
            app,
            BoardChoice {
                computer,
                project: None,
                ticket: None,
            },
        ),
        LeftRow::Project { computer, name } => choose(
            app,
            BoardChoice {
                computer,
                project: Some(name),
                ticket: None,
            },
        ),
        LeftRow::Agent {
            computer,
            ticket,
            key,
        } => {
            let here = computer == app.computer;
            choose_ticket(app, &computer, &ticket);
            if here {
                app.agent = key;
            }
        }
    }
}

/// The computer a row of the left part belongs to.
fn left_row_computer(r: &LeftRow) -> &str {
    match r {
        LeftRow::Computer { computer }
        | LeftRow::Project { computer, .. }
        | LeftRow::Agent { computer, .. } => computer,
    }
}

/// `tab`: select the next agent of the agents view, wrapping at the end.
pub fn next_tab(app: &mut App) {
    let rows = crate::tui::agents_view::agent_rows(app);
    if rows.is_empty() {
        return;
    }
    let at = app
        .agent_sel
        .as_deref()
        .and_then(|id| rows.iter().position(|r| r.ticket == id));
    let next = at.map_or(0, |i| (i + 1) % rows.len());
    select_ticket(app, &rows[next].ticket.clone());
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
