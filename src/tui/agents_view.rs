//! The agents view's model: which agents are listed, in what order, with what text, and the
//! selection that keeps the board cursor and the list in step. Pure; no I/O, no drawing.

use super::actions::{choose_ticket, kept_session, on_follow, select_ticket};
use super::state::App;
use super::view::{project_names, runner_entry};
use crate::computers::overview::{AgentSummary, LinkState};
use crate::live::Event;
use crate::ticket::{Status, Ticket};
use serde_json::Value;

/// The mark of a row: `●` working, `◆` needs you, `◌` preparing, `○` in review.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentMark {
    Working,
    NeedsYou,
    Preparing,
    Idle,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AgentRow {
    pub computer: String,
    pub project: String,
    pub ticket: String,
    pub title: String,
    pub mark: AgentMark,
    /// The second line: `<step> <i>/<n> · try <a>`, or `<step> · <last output line>` during
    /// a shell step.
    pub step_line: String,
    pub has_session: bool,
    /// The current step is a Claude step: its session is the one being started.
    pub on_claude_step: bool,
}

/// The step a ticket is on, from the runner's entry, else the last step event of its feed.
struct Current {
    name: String,
    index: u64,
    total: u64,
    attempt: Option<u64>,
    claude: bool,
}

fn current_step(app: &App, id: &str) -> Option<Current> {
    let from_entry = runner_entry(app, id).and_then(|e| {
        Some(Current {
            name: e.get("step")?.as_str()?.to_string(),
            index: e.get("index")?.as_u64()?,
            total: e.get("total")?.as_u64()?,
            attempt: e.get("attempt").and_then(Value::as_u64),
            claude: e.get("claude").and_then(Value::as_bool) == Some(true),
        })
    });
    from_entry.or_else(|| {
        app.agents
            .get(id)?
            .events_for(&super::agents::AgentKey::Main)
            .filter_map(|e| match e {
                Event::Step {
                    index,
                    total,
                    name,
                    attempt,
                    claude,
                    ..
                } => Some(Current {
                    name: name.clone(),
                    index: u64::from(*index),
                    total: u64::from(*total),
                    attempt: Some(u64::from(*attempt)),
                    claude: *claude,
                }),
                _ => None,
            })
            .last()
    })
}

/// The last non-empty line of the latest `Output` event after the last step event, control
/// characters removed.
pub fn last_output_line(app: &App, id: &str) -> Option<String> {
    let events: Vec<&Event> = app
        .agents
        .get(id)?
        .events_for(&super::agents::AgentKey::Main)
        .collect();
    let from = events
        .iter()
        .rposition(|e| matches!(e, Event::Step { .. }))
        .map_or(0, |i| i + 1);
    events[from..].iter().rev().find_map(|e| match e {
        Event::Output { text, .. } => text.lines().rev().find_map(|l| {
            let l: String = l.chars().filter(|c| !c.is_control()).collect();
            let l = l.trim();
            (!l.is_empty()).then(|| l.to_string())
        }),
        _ => None,
    })
}

fn step_line(app: &App, t: &Ticket, mark: AgentMark) -> String {
    // In review the run is over: its feed's last step event is history, not a current step.
    if mark == AgentMark::Idle {
        return "in review".to_string();
    }
    let Some(cur) = current_step(app, &t.id) else {
        return match mark {
            AgentMark::Preparing => "preparing".to_string(),
            AgentMark::Idle => "in review".to_string(),
            _ => String::new(),
        };
    };
    if !cur.claude && t.status == Status::Working {
        return match last_output_line(app, &t.id) {
            Some(l) => format!("{} · {l}", cur.name),
            None => cur.name,
        };
    }
    let mut s = format!("{} {}/{}", cur.name, cur.index, cur.total);
    if let Some(a) = cur.attempt {
        s.push_str(&format!(" · try {a}"));
    }
    s
}

/// The second line of another computer's agent, from the overview.
pub fn summary_step_line(a: &AgentSummary) -> String {
    if a.status == Status::InReview {
        return "in review".to_string();
    }
    let (Some(step), Some(i), Some(n)) = (&a.step, a.index, a.total) else {
        return if a.has_session {
            String::new()
        } else {
            "preparing".to_string()
        };
    };
    let mut s = format!("{step} {i}/{n}");
    if let Some(t) = a.attempt {
        s.push_str(&format!(" · try {t}"));
    }
    s
}

/// Every listed agent, grouped by project (the left part's order), within a project: needs
/// you, working, preparing, in review; within each, board order. A ticket is listed when it
/// is `working`, `needs_you` or `in_review` and has a kept session, or is `working` without
/// one yet (preparing).
pub fn agent_rows(app: &App) -> Vec<AgentRow> {
    if app.overview.is_empty() {
        return board_agent_rows(app);
    }
    let mut rows = vec![];
    for s in &app.overview {
        if s.name == app.computer {
            rows.extend(board_agent_rows(app));
        } else if !matches!(s.state, LinkState::Off | LinkState::NotRunning) {
            rows.extend(
                s.agents
                    .iter()
                    .filter_map(|a| other_row(s.name.as_str(), a)),
            );
        }
    }
    rows
}

/// A row of another computer's agent; none when it is not listed.
fn other_row(computer: &str, a: &AgentSummary) -> Option<AgentRow> {
    let mark = match (a.status, a.has_session) {
        (Status::NeedsYou, true) => AgentMark::NeedsYou,
        (Status::Working, true) => AgentMark::Working,
        (Status::Working, false) => AgentMark::Preparing,
        (Status::InReview, true) => AgentMark::Idle,
        _ => return None,
    };
    Some(AgentRow {
        computer: computer.to_string(),
        project: a.project.clone(),
        ticket: a.ticket.clone(),
        title: a.title.clone(),
        mark,
        step_line: summary_step_line(a),
        has_session: a.has_session,
        on_claude_step: a.claude,
    })
}

/// The agents of the board's computer, from the board.
fn board_agent_rows(app: &App) -> Vec<AgentRow> {
    let mut projects = project_names(app);
    for t in &app.tickets {
        let p = t.project.clone().unwrap_or_default();
        if !projects.contains(&p) {
            projects.push(p);
        }
    }
    let mut rows = vec![];
    for project in projects {
        let mut mine: Vec<(u8, AgentRow)> = vec![];
        for t in app
            .tickets
            .iter()
            .filter(|t| t.project.clone().unwrap_or_default() == project)
        {
            let has_session = kept_session(app, &t.id).is_some();
            let mark = match (t.status, has_session) {
                (Status::NeedsYou, true) => AgentMark::NeedsYou,
                (Status::Working, true) => AgentMark::Working,
                (Status::Working, false) => AgentMark::Preparing,
                (Status::InReview, true) => AgentMark::Idle,
                _ => continue,
            };
            let rank = match mark {
                AgentMark::NeedsYou => 0,
                AgentMark::Working => 1,
                AgentMark::Preparing => 2,
                AgentMark::Idle => 3,
            };
            mine.push((
                rank,
                AgentRow {
                    computer: app.computer.clone(),
                    project: project.clone(),
                    ticket: t.id.clone(),
                    title: t.title.clone().unwrap_or_default(),
                    mark,
                    step_line: step_line(app, t, mark),
                    has_session,
                    on_claude_step: current_step(app, &t.id).is_some_and(|c| c.claude),
                },
            ));
        }
        mine.sort_by_key(|(r, _)| *r); // stable: board order within each
        rows.extend(mine.into_iter().map(|(_, r)| r));
    }
    rows
}

/// The board cursor moved: the list selects that ticket when it is an agent, else nothing.
/// The agents view shows `agent_sel`, so the followed ticket is kept the same. In the
/// session the selection stays on the session's agent while it is listed (a reload never
/// takes the owner out of it); once that agent leaves the list, the session is left.
pub fn select_from_board(app: &mut App) {
    let rows = agent_rows(app);
    let listed = |id: &String| rows.iter().any(|r| &r.ticket == id);
    if app.in_session {
        if app.agent_sel.as_ref().is_some_and(listed) {
            return reveal(app);
        }
        app.in_session = false;
    }
    let sel = app.ticket.clone().filter(listed);
    let old = std::mem::replace(&mut app.agent_sel, sel);
    if old != app.agent_sel {
        app.sel_moved = true;
    }
    if let Some(id) = app.agent_sel.clone()
        && app.followed.as_deref() != Some(id.as_str())
    {
        app.followed = Some(id);
        app.agent = super::agents::AgentKey::Main;
        on_follow(app);
    }
    reveal(app);
}

/// `j/k` in the list: the next or previous agent (no wrapping; with none selected, the first
/// or the last). The board cursor goes to that ticket, and its project.
pub fn select_agent(app: &mut App, dir: i32) {
    let rows = agent_rows(app);
    if rows.is_empty() {
        return;
    }
    let cur = app
        .agent_sel
        .as_deref()
        .and_then(|id| rows.iter().position(|r| r.ticket == id));
    let i = match (cur, dir >= 0) {
        (None, true) => 0,
        (None, false) => rows.len() - 1,
        (Some(i), true) => (i + 1).min(rows.len() - 1),
        (Some(i), false) => i.saturating_sub(1),
    };
    let row = &rows[i];
    if row.computer == app.computer {
        select_ticket(app, &row.ticket.clone());
    } else {
        let (computer, ticket) = (row.computer.clone(), row.ticket.clone());
        choose_ticket(app, &computer, &ticket);
    }
    reveal(app);
}

/// One display line of the list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListLine {
    /// `<computer> › <project>` of the agent row `n` (the first of its group).
    Header(usize),
    /// The ` <mark> <id> <title>` line of agent row `n`.
    Title(usize),
    /// The step line of agent row `n`.
    Step(usize),
}

/// The lines of the list for `rows`: a header at the start of each computer and project
/// group, then two lines for each agent.
pub fn list_lines(rows: &[AgentRow]) -> Vec<ListLine> {
    let mut out = vec![];
    for (i, r) in rows.iter().enumerate() {
        if i == 0 || (&rows[i - 1].computer, &rows[i - 1].project) != (&r.computer, &r.project) {
            out.push(ListLine::Header(i));
        }
        out.push(ListLine::Title(i));
        out.push(ListLine::Step(i));
    }
    out
}

/// The most the list can scroll with `height` rows to show it in.
pub fn max_scroll(lines: usize, height: usize) -> usize {
    lines.saturating_sub(height)
}

/// The wheel: scroll the list `n` lines down (or up), within its lines.
pub fn scroll_list(app: &mut App, down: bool, n: usize) {
    let lines = list_lines(&agent_rows(app)).len();
    let max = max_scroll(lines, app.agents_height.get() as usize);
    let at = app.agents_scroll.get().min(max);
    app.agents_scroll.set(if down {
        (at + n).min(max)
    } else {
        at.saturating_sub(n)
    });
}

/// `scroll` moved the least that shows the selected agent's two lines (its header too when
/// that fits) in `h` rows, and within the list.
pub fn scroll_for(rows: &[AgentRow], sel: Option<&str>, h: usize, scroll: usize) -> usize {
    let lines = list_lines(rows);
    let mut scroll = scroll;
    if h > 0
        && let Some(i) = sel.and_then(|id| rows.iter().position(|r| r.ticket == id))
    {
        let at = lines
            .iter()
            .position(|l| *l == ListLine::Title(i))
            .unwrap_or(0);
        // the header sits just above the first agent of its group
        let top = match at.checked_sub(1).and_then(|p| lines.get(p)) {
            Some(ListLine::Header(_)) if h >= 3 => at - 1,
            _ => at,
        };
        let bottom = at + 1; // its step line
        if top < scroll {
            scroll = top;
        } else if bottom >= scroll + h {
            scroll = bottom + 1 - h;
        }
    }
    scroll.min(max_scroll(lines.len(), h))
}

/// Scroll the list so the selected agent is shown, using the height it was last drawn at.
pub fn reveal(app: &mut App) {
    let h = app.agents_height.get() as usize;
    if h == 0 {
        return;
    }
    let rows = agent_rows(app);
    let to = scroll_for(&rows, app.agent_sel.as_deref(), h, app.agents_scroll.get());
    app.agents_scroll.set(to);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::live::FirstLine;
    use crate::ticket::{Priority, Question};
    use serde_json::json;
    use time::OffsetDateTime;

    fn t(id: &str, project: &str, status: Status) -> Ticket {
        let when = OffsetDateTime::from_unix_timestamp(1).unwrap();
        Ticket {
            id: id.into(),
            title: Some(format!("title {id}")),
            project: Some(project.into()),
            tags: vec![],
            priority: Priority::default(),
            status,
            created_at: when,
            attachments: vec![],
            history: vec![],
            description: String::new(),
            pr_url: None,
            question: (status == Status::NeedsYou).then(|| Question {
                text: "q".into(),
                choices: vec![],
                step: "s".into(),
                asked_at: when,
            }),
            blocked_kind: None,
            extra: toml::Table::new(),
        }
    }

    fn step(name: &str, claude: bool) -> Event {
        Event::Step {
            index: 1,
            total: 3,
            name: name.into(),
            attempt: 1,
            job: None,
            claude,
            first_line: FirstLine::default(),
            steering: false,
            held: false,
            ready: None,
        }
    }

    fn output(text: &str) -> Event {
        Event::Output {
            seq: 1,
            stream: "stdout".into(),
            text: text.into(),
        }
    }

    fn entry(id: &str, step: &str, claude: bool) -> Value {
        json!({"id": id, "step": step, "index": 2, "total": 4, "attempt": 1, "claude": claude})
    }

    /// Runner state: `tickets` entries, and the `chat` map for those with a session.
    fn runner(entries: &[(&str, &str, bool, bool)]) -> Value {
        let tickets: Vec<Value> = entries
            .iter()
            .map(|(id, s, c, _)| entry(id, s, *c))
            .collect();
        let chat: serde_json::Map<String, Value> = entries
            .iter()
            .filter(|e| e.3)
            .map(|e| (e.0.to_string(), json!({"session_id": "sess"})))
            .collect();
        json!({"tickets": tickets, "chat": chat})
    }

    fn ids(app: &App) -> Vec<String> {
        agent_rows(app).into_iter().map(|r| r.ticket).collect()
    }

    #[test]
    fn rows_follow_membership_and_order() {
        let mut a = App::new();
        a.tickets = vec![
            t("R1", "p", Status::InReview),
            t("W1", "p", Status::Working),
            t("P1", "p", Status::Working),
            t("N1", "p", Status::NeedsYou),
            t("W2", "p", Status::Working),
            t("B1", "p", Status::Backlog),
            t("Q1", "p", Status::Queued),
            t("D1", "p", Status::Done),
            t("R2", "p", Status::InReview), // in review without a session: not listed
            t("X1", "q", Status::Working),
        ];
        a.runner = Some(runner(&[
            ("R1", "agent", true, true),
            ("W1", "agent", true, true),
            ("P1", "prepare", false, false),
            ("N1", "agent", true, true),
            ("W2", "agent", true, true),
            ("X1", "prepare", false, false),
        ]));
        assert_eq!(ids(&a), ["N1", "W1", "W2", "P1", "R1", "X1"]);
        let rows = agent_rows(&a);
        assert_eq!(rows[0].mark, AgentMark::NeedsYou);
        assert_eq!(rows[1].mark, AgentMark::Working);
        assert_eq!(rows[3].mark, AgentMark::Preparing);
        assert!(!rows[3].has_session);
        assert_eq!(rows[4].mark, AgentMark::Idle);
        assert_eq!(
            (rows[0].computer.as_str(), rows[0].project.as_str()),
            (crate::computers::this_computer(), "p")
        );
        assert_eq!(rows[0].title, "title N1");
        assert_eq!(rows[0].step_line, "agent 2/4 · try 1");
    }

    #[test]
    fn in_review_says_in_review_even_with_a_step_left_in_its_feed() {
        let mut a = App::new();
        a.tickets = vec![t("R1", "p", Status::InReview)];
        a.runner = Some(runner(&[]));
        a.runner.as_mut().unwrap()["chat"] = json!({"R1": {"session_id": "sess"}});
        a.apply_live("R1", &step("instruction", true));
        let rows = agent_rows(&a);
        assert_eq!(rows[0].mark, AgentMark::Idle);
        assert_eq!(rows[0].step_line, "in review");
    }

    #[test]
    fn preparing_ticket_shows_its_prepare_line() {
        let mut a = App::new();
        a.tickets = vec![t("P1", "p", Status::Working)];
        // nothing known yet
        assert_eq!(agent_rows(&a)[0].step_line, "preparing");
        a.runner = Some(runner(&[("P1", "prepare", false, false)]));
        a.apply_live("P1", &step("prepare", false));
        a.apply_live(
            "P1",
            &output("cloning repo\u{1b}[0m\nresolving deltas 40%\r\n"),
        );
        let r = &agent_rows(&a)[0];
        assert_eq!(r.mark, AgentMark::Preparing);
        assert_eq!(r.step_line, "prepare · resolving deltas 40%");
    }

    #[test]
    fn shell_step_shows_its_last_output_line() {
        let mut a = App::new();
        a.tickets = vec![t("W1", "p", Status::Working)];
        a.runner = Some(runner(&[("W1", "check", false, true)]));
        a.apply_live("W1", &step("check", false));
        assert_eq!(agent_rows(&a)[0].step_line, "check");
        a.apply_live("W1", &output("running 3 tests\n\ntest a ... ok\n\n"));
        a.apply_live("W1", &output("test b ... ok\n"));
        assert_eq!(agent_rows(&a)[0].step_line, "check · test b ... ok");
        // output of the earlier step is not shown for the next one
        a.apply_live("W1", &step("lint", false));
        assert_eq!(agent_rows(&a)[0].step_line, "check");
    }

    #[test]
    fn board_cursor_on_backlog_selects_nothing() {
        let mut a = App::new();
        a.tickets = vec![t("W1", "p", Status::Working), t("B1", "p", Status::Backlog)];
        a.runner = Some(runner(&[("W1", "agent", true, true)]));
        select_ticket(&mut a, "W1");
        assert_eq!(a.agent_sel.as_deref(), Some("W1"));
        assert_eq!(a.followed.as_deref(), Some("W1"));
        select_ticket(&mut a, "B1");
        assert_eq!(a.agent_sel, None);
        assert_eq!(a.ticket.as_deref(), Some("B1"));
    }

    #[test]
    fn j_moves_list_and_board_together() {
        let mut a = App::new();
        a.tickets = vec![
            t("W1", "p", Status::Working),
            t("N1", "q", Status::NeedsYou),
            t("R1", "p", Status::InReview),
        ];
        a.runner = Some(runner(&[
            ("W1", "agent", true, true),
            ("N1", "agent", true, true),
            ("R1", "agent", true, true),
        ]));
        assert_eq!(ids(&a), ["W1", "R1", "N1"]);
        select_agent(&mut a, 1);
        assert_eq!(a.agent_sel.as_deref(), Some("W1"));
        select_agent(&mut a, 1);
        assert_eq!(a.agent_sel.as_deref(), Some("R1"));
        assert_eq!(a.ticket.as_deref(), Some("R1"));
        select_agent(&mut a, 1);
        assert_eq!(a.agent_sel.as_deref(), Some("N1"));
        assert_eq!(a.ticket.as_deref(), Some("N1"));
        assert_eq!(a.project.as_deref(), Some("q"));
        assert_eq!(a.followed.as_deref(), Some("N1"));
        select_agent(&mut a, 1); // no wrapping
        assert_eq!(a.agent_sel.as_deref(), Some("N1"));
        select_agent(&mut a, -1);
        assert_eq!(a.agent_sel.as_deref(), Some("R1"));
        assert_eq!(a.ticket.as_deref(), Some("R1"));
    }

    #[test]
    fn preparing_to_session_keeps_the_selection() {
        let mut a = App::new();
        a.tickets = vec![t("W1", "p", Status::Working), t("P1", "p", Status::Working)];
        a.runner = Some(runner(&[
            ("W1", "agent", true, true),
            ("P1", "prepare", false, false),
        ]));
        select_ticket(&mut a, "P1");
        assert_eq!(a.agent_sel.as_deref(), Some("P1"));
        assert!(!agent_rows(&a)[1].has_session);
        // the session appears: a reload brings new runner data
        a.set_runner(runner(&[
            ("W1", "agent", true, true),
            ("P1", "agent", true, true),
        ]));
        crate::tui::actions::after_reload(&mut a);
        let rows = agent_rows(&a);
        assert_eq!(rows[1].ticket, "P1");
        assert_eq!(rows[1].mark, AgentMark::Working);
        assert!(rows[1].has_session);
        assert_eq!(a.agent_sel.as_deref(), Some("P1"));
        assert_eq!(a.followed.as_deref(), Some("P1"));
    }

    #[test]
    fn a_selected_ticket_that_becomes_done_is_dropped_on_reload() {
        let mut a = App::new();
        a.tickets = vec![t("W1", "p", Status::Working)];
        a.set_runner(runner(&[("W1", "agent", true, true)]));
        select_ticket(&mut a, "W1");
        assert_eq!(a.agent_sel.as_deref(), Some("W1"));
        a.set_tickets(vec![t("W1", "p", Status::Done)]);
        crate::tui::actions::after_reload(&mut a);
        assert_eq!(a.agent_sel, None);
        assert_eq!(a.ticket.as_deref(), Some("W1"));
    }

    fn summaries() -> Vec<crate::computers::overview::Summary> {
        use crate::computers::overview::{AgentSummary, LinkState, Summary};
        let agent = |project: &str, ticket: &str, status, step: Option<&str>| AgentSummary {
            ticket: ticket.into(),
            project: project.into(),
            title: format!("title {ticket}"),
            status,
            since: "2026-01-01T00:00:00Z".into(),
            step: step.map(String::from),
            index: step.map(|_| 2),
            total: step.map(|_| 5),
            attempt: step.map(|_| 1),
            claude: false,
            has_session: true,
        };
        let mut mini = Summary::idle("mini");
        mini.state = LinkState::Connected;
        mini.agents = vec![
            agent("api", "api/T-1", Status::Working, Some("build")),
            agent("api", "api/T-2", Status::InReview, None),
            agent("web", "web/T-3", Status::NeedsYou, None),
        ];
        let mut boxed = Summary::idle("box");
        boxed.state = LinkState::Off;
        boxed.agents = mini.agents.clone();
        let mut mac = Summary::idle(crate::computers::this_computer());
        mac.state = LinkState::Local;
        vec![mac, mini, boxed]
    }

    #[test]
    fn agents_of_every_computer_are_grouped() {
        let mut a = App::new();
        a.overview = summaries();
        let rows = agent_rows(&a);
        let keys: Vec<_> = rows
            .iter()
            .map(|r| (r.computer.as_str(), r.project.as_str(), r.ticket.as_str()))
            .collect();
        assert_eq!(
            keys,
            [
                ("mini", "api", "api/T-1"),
                ("mini", "api", "api/T-2"),
                ("mini", "web", "web/T-3")
            ]
        );
        assert_eq!(rows[0].step_line, "build 2/5 · try 1");
        assert_eq!(rows[1].step_line, "in review");
        assert_eq!(rows[1].mark, AgentMark::Idle);
        assert_eq!(rows[2].mark, AgentMark::NeedsYou);
    }

    #[test]
    fn an_off_computer_has_no_agents() {
        let mut a = App::new();
        a.overview = summaries();
        assert!(agent_rows(&a).iter().all(|r| r.computer != "box"));
        a.overview[1].state = crate::computers::overview::LinkState::NotRunning;
        assert!(agent_rows(&a).is_empty());
    }

    #[test]
    fn a_working_agent_without_a_session_is_preparing() {
        let mut s = summaries();
        let mut x = s[1].agents[0].clone();
        x.step = None;
        x.has_session = false;
        assert_eq!(summary_step_line(&x), "preparing");
        s.clear();
    }
}
