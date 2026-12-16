//! Details part: the selected ticket, its steps, agents, budget; zoomed it adds the history.
//! A step's transcript is read in the reader overlay (`tui::reader`).

use super::super::layout::Part;
use super::super::state::App;
use super::super::theme::{self, meter_cells, meter_color, usd, usd_short, wrap};
use super::{
    HitMap, Row, blocked_hint, blocked_text, frame, paint_rows, pr_number, runner_entry,
    ticket_agent_glyph, title, wait_text,
};
use crate::ticket::Ticket;
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span};
use serde_json::Value;

const BAR: usize = 10;

pub fn draw(f: &mut Frame, hits: &mut HitMap, app: &App, area: Rect, focused: bool, zoomed: bool) {
    let inner = frame(f, hits, area, Part::Details, title("details"), focused);
    if inner.width == 0 || inner.height == 0 {
        return;
    }
    if app.details_project
        && let Some(p) = app.project.as_deref()
    {
        let rows = project_rows(app, p, inner.width as usize);
        return paint_rows(f, hits, inner, rows, app.details_scroll);
    }
    let Some(t) = app.ticket.as_deref().and_then(|id| app.find(id)) else {
        let rows = vec![Row::new(Line::styled("no ticket selected", theme::faint()))];
        return paint_rows(f, hits, inner, rows, 0);
    };
    let rows = rows(app, t, inner.width as usize, zoomed, focused);
    // A step move scrolls the selected row into view; otherwise the scroll is the owner's.
    let mut scroll = app.details_scroll;
    if app.details_follow.replace(false)
        && let Some(line) = app.details_step_line.get()
    {
        let h = inner.height as usize;
        if line < scroll {
            scroll = line;
        } else if line >= scroll + h {
            scroll = line + 1 - h;
        }
        app.details_shown.set(Some(scroll));
    }
    paint_rows(f, hits, inner, rows, scroll);
}

/// The selected project: its playbook file, the steps it gives and the key to change it.
fn project_rows(app: &App, project: &str, w: usize) -> Vec<Row> {
    let mut rows = vec![Row::new(Line::from(vec![
        Span::styled("project ", theme::faint()),
        Span::styled(project.to_string(), theme::bold(theme::BRIGHT)),
    ]))];
    let Some(v) = app.playbooks.get(project) else {
        if let Some(e) = app.playbook_errors.get(project) {
            for l in wrap(&format!("cannot load playbook: {e}"), w.max(1)) {
                rows.push(Row::new(Line::styled(l, theme::fg(theme::FAILED))));
            }
            return rows;
        }
        rows.push(Row::new(Line::styled("loading playbook…", theme::faint())));
        return rows;
    };
    let file = crate::playbooks::file_name(project);
    rows.push(if v.exists {
        Row::new(Line::styled(
            format!("playbook: {file} (in the server's playbooks folder)"),
            theme::text(),
        ))
    } else {
        Row::new(Line::styled(
            "no playbook: built-in steps only",
            theme::faint(),
        ))
    });
    rows.push(blank());
    if let Some(e) = &v.error {
        for l in wrap(e, w.max(1)) {
            rows.push(Row::new(Line::styled(l, theme::fg(theme::FAILED))));
        }
        rows.push(blank());
    }
    if let Some(steps) = &v.steps {
        rows.push(head("steps"));
        for l in steps.lines() {
            rows.push(Row::new(Line::styled(l.to_string(), theme::text())));
        }
        rows.push(blank());
    }
    rows.push(Row::new(Line::from(vec![
        Span::styled("e ", theme::bold(theme::BRIGHT)),
        Span::styled(
            if v.exists {
                "edit playbook"
            } else {
                "create one"
            },
            theme::faint(),
        ),
    ])));
    rows
}

fn kv(label: &str, value: impl Into<String>) -> Row {
    Row::new(Line::from(vec![
        Span::styled(format!("{label:<9}"), theme::faint()),
        Span::styled(value.into(), theme::text()),
    ]))
}

fn head(label: &str) -> Row {
    Row::new(Line::styled(label.to_string(), theme::faint()))
}

fn blank() -> Row {
    Row::new(Line::raw(""))
}

fn date(t: time::OffsetDateTime) -> String {
    format!(
        "{}-{:02}-{:02} {:02}:{:02}",
        t.year(),
        u8::from(t.month()),
        t.day(),
        t.hour(),
        t.minute()
    )
}

fn rows(app: &App, t: &Ticket, w: usize, zoomed: bool, focused: bool) -> Vec<Row> {
    let mut rows = vec![];
    let entry = runner_entry(app, &t.id);
    let plan = app.plans.get(&t.id);
    let name = t.title.as_deref().unwrap_or("");
    rows.push(Row::new(Line::from(vec![
        Span::styled(t.id.clone(), theme::bold(theme::BRIGHT)),
        Span::styled(format!("  {name}"), theme::text()),
    ])));
    rows.push(kv(
        "project",
        t.project.clone().unwrap_or_else(|| "–".into()),
    ));
    rows.push(kv("computer", app.computer.clone()));
    let playbook = plan
        .and_then(|p| p.get("files"))
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(", ")
        })
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "–".into());
    rows.push(kv("playbook", playbook));
    let attempt = entry.and_then(|e| e.get("attempt")).and_then(Value::as_u64);
    let attempts = plan.and_then(|p| p.get("attempts")).and_then(Value::as_u64);
    if let (Some(a), Some(n)) = (attempt, attempts) {
        rows.push(kv("try", format!("{a} of {n}")));
    }
    rows.push(kv("branch", branch_of(&t.id)));
    if let Some(pr) = t.pr_url.as_deref().and_then(pr_number) {
        rows.push(kv("PR", format!("#{pr}")));
    }
    if t.status == crate::ticket::Status::Blocked {
        rows.push(blank());
        rows.extend(blocked_box(t.blocked_kind.as_deref(), &blocked_text(t), w));
    } else if let Some(why) = wait_text(app, &t.id) {
        for (i, l) in wrap(&why, w.saturating_sub(9)).into_iter().enumerate() {
            rows.push(kv(if i == 0 { "waiting" } else { "" }, l));
        }
    }

    // budget bar, only with a budget
    if let Some(max) = plan
        .and_then(|p| p.get("run_max_usd"))
        .and_then(Value::as_f64)
    {
        let spent = entry
            .and_then(|e| e.get("spent_usd"))
            .and_then(Value::as_f64)
            .unwrap_or(0.0);
        let used = if max > 0.0 { spent / max } else { 1.0 };
        let (filled, empty) = meter_cells(used, BAR);
        rows.push(blank());
        rows.push(Row::new(Line::from(vec![
            Span::styled(format!("{:<9}", "budget"), theme::faint()),
            Span::styled("█".repeat(filled), theme::fg(meter_color(used))),
            Span::styled("░".repeat(empty), theme::faint()),
            Span::styled(
                format!(" {} / {}", usd(spent), usd_short(max)),
                theme::bright(),
            ),
        ])));
    }

    // steps: the current run, then the earlier runs; the selected step's line counts from
    // the top of the whole list
    let before = rows.len();
    rows.extend(steps_section(app, t, focused));
    if let Some(l) = app.details_step_line.get() {
        app.details_step_line.set(Some(before + l));
    }

    // agents
    if let Some(agents) = app.agents.get(&t.id).filter(|a| !a.list().is_empty()) {
        rows.push(blank());
        rows.push(head("agents"));
        for a in agents.list() {
            let (g, c) = ticket_agent_glyph(app, &t.id, a.state);
            let mut spans = vec![
                Span::styled(format!("{g} "), theme::fg(c)),
                Span::styled(a.label.clone(), theme::text()),
            ];
            if let Some(d) = a.took {
                spans.push(Span::styled(
                    format!("  {}", super::super::agents::took(d)),
                    theme::faint(),
                ));
            }
            rows.push(Row::new(Line::from(spans)));
        }
    }

    // description start
    let desc = wrap(t.description.trim(), w);
    if !desc.is_empty() {
        rows.push(blank());
        let keep = if zoomed { 12 } else { 5 };
        for l in desc.into_iter().take(keep) {
            rows.push(Row::new(Line::styled(l, theme::text())));
        }
    }

    if zoomed {
        rows.push(blank());
        rows.push(head("history"));
        if t.history.is_empty() {
            rows.push(Row::new(Line::styled("empty", theme::faint())));
        }
        // every line of an entry shows (a runtime hint sits on a later line), wrapped under
        // the text of the first one
        for h in &t.history {
            let date = format!("{} ", date(h.at));
            let actor = format!("{} ", h.actor);
            let pw = date.chars().count() + actor.chars().count();
            let body = crate::tui::rich::lines(&h.text, w.saturating_sub(pw).max(1), theme::text());
            if body.is_empty() {
                rows.push(Row::new(Line::from(vec![
                    Span::styled(date, theme::faint()),
                    Span::styled(actor, theme::bright()),
                ])));
                continue;
            }
            let mut first = Some((date, actor));
            for l in body {
                let mut spans = match first.take() {
                    Some((d, a)) => vec![
                        Span::styled(d, theme::faint()),
                        Span::styled(a, theme::bright()),
                    ],
                    None => vec![Span::raw(" ".repeat(pw))],
                };
                spans.extend(l.spans);
                rows.push(Row::new(Line::from(spans)));
            }
        }
    }
    rows
}

/// The full reason a ticket is blocked, wrapped in a red box, and what to do about it.
fn blocked_box(kind: Option<&str>, reason: &str, w: usize) -> Vec<Row> {
    let red = theme::fg(theme::FAILED);
    if w < 6 {
        return wrap(reason, w.max(1))
            .into_iter()
            .map(|l| Row::new(Line::styled(l, red)))
            .collect();
    }
    let inner = w - 4;
    let label = "─ blocked ";
    let mut rows = vec![Row::new(Line::styled(
        format!(
            "╭{label}{}╮",
            "─".repeat(w.saturating_sub(2 + label.chars().count()))
        ),
        red,
    ))];
    let side = |l: Line<'static>| {
        let used: usize = l.spans.iter().map(|s| s.content.chars().count()).sum();
        let mut spans = vec![Span::styled("│ ", red)];
        spans.extend(l.spans);
        spans.push(Span::styled(
            format!("{} │", " ".repeat(inner.saturating_sub(used))),
            red,
        ));
        Row::new(Line::from(spans))
    };
    // the reason may carry a hint: its commands show bright
    for l in crate::tui::rich::lines(reason, inner, theme::text()) {
        rows.push(side(l));
    }
    rows.push(side(Line::raw("")));
    for l in wrap(blocked_hint(kind, reason), inner) {
        rows.push(side(Line::styled(l, theme::faint())));
    }
    rows.push(Row::new(Line::styled(
        format!("╰{}╯", "─".repeat(w - 2)),
        red,
    )));
    rows
}

/// The `steps` section: `steps · run N (now)` with the current run's steps, then
/// `earlier runs` with one line per run (its steps under it when expanded).
fn steps_section(app: &App, t: &Ticket, focused: bool) -> Vec<Row> {
    use super::super::steps::{RunRef, StepState, current_run_number, step_rows};
    let list = step_rows(app, &t.id);
    app.details_step_line.set(None);
    if list.is_empty() {
        return vec![];
    }
    let sel = app.details_step.map(|s| s.min(list.len() - 1));
    let mut out = vec![blank()];
    let (mut cur_head, mut old_head) = (false, false);
    for (k, r) in list.iter().enumerate() {
        match &r.run {
            RunRef::Current if !cur_head => {
                cur_head = true;
                out.push(head(&format!(
                    "steps · run {} (now)",
                    current_run_number(app, &t.id)
                )));
            }
            RunRef::Earlier(_) if !old_head => {
                old_head = true;
                out.push(head("earlier runs"));
            }
            _ => {}
        }
        let (mark, color) = match r.state {
            StepState::Done => ("✓", theme::DONE),
            StepState::Failed => ("✗", theme::FAILED),
            StepState::Running => ("●", theme::WORKING),
            StepState::NotStarted => ("·", theme::FAINT),
        };
        let indent = if matches!(r.run, RunRef::Earlier(_)) && r.index > 0 {
            "   "
        } else {
            " "
        };
        let name_style = match r.state {
            StepState::NotStarted => theme::faint(),
            StepState::Running => theme::bright(),
            _ => theme::text(),
        };
        let mut spans = vec![
            Span::styled(format!("{indent}{mark} "), theme::fg(color)),
            Span::styled(r.name.clone(), name_style),
        ];
        if r.attempt > 1 {
            spans.push(Span::styled(format!("  ↻ t{}", r.attempt), theme::faint()));
        }
        if let Some(s) = r.secs {
            spans.push(Span::styled(
                format!(
                    "  {}",
                    super::super::agents::took(std::time::Duration::from_secs(s))
                ),
                theme::faint(),
            ));
        }
        if let Some(c) = r.cost_usd {
            spans.push(Span::styled(format!("  {}", usd(c)), theme::faint()));
        }
        if Some(k) == sel {
            // within this section; `rows` adds the lines above it
            app.details_step_line.set(Some(out.len()));
        }
        out.push(Row::new(Line::from(spans)).selected(focused && Some(k) == sel));
    }
    out
}

/// The git branch of a ticket named by its full id.
fn branch_of(id: &str) -> String {
    id.parse::<crate::ticket_id::TicketId>()
        .map(|t| t.branch())
        .unwrap_or_else(|_| format!("millhouse/{id}"))
}
