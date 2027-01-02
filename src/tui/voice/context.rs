//! What is on the screen, as JSON for Claude. Everything in it is data; a token never is.

use super::super::actions::{Ui, clean};
use super::super::agents_view::{AgentMark, agent_rows, last_output_line};
use super::super::layout::{ALL, Layout, Part};
use super::super::state::App;
use super::super::view::project_names;
use super::boxes;
use crate::ticket::Status;
use crate::voice::steps::PartName;
use serde_json::{Value, json};

const MAX_TICKETS: usize = 100;
const MAX_TITLE: usize = 120;
const SCREEN_LINES: usize = 40;

pub fn part_name(p: Part) -> PartName {
    match p {
        Part::Left => PartName::Projects,
        Part::Board => PartName::Board,
        Part::Live => PartName::Agents,
        Part::Details => PartName::Details,
    }
}

/// `s` with everything shaped like a secret replaced.
pub fn mask(s: &str) -> String {
    const STARTS: [&str; 14] = [
        "sk-",
        "ghp_",
        "gho_",
        "ghu_",
        "ghs_",
        "ghr_",
        "github_pat_",
        "glpat-",
        "xox",
        "AKIA",
        "eyJ",
        "npm_",
        "hvs.",
        "ya29.",
    ];
    let secret = |w: &str| {
        let t = w.trim_matches(|c: char| !c.is_ascii_alphanumeric());
        let long = t.len() >= 24
            && t.chars()
                .all(|c| c.is_ascii_alphanumeric() || "-_+=".contains(c))
            && t.chars().any(|c| c.is_ascii_digit())
            && t.chars().any(|c| c.is_ascii_alphabetic())
            && !t.contains("--");
        long || t.len() >= 12 && STARTS.iter().any(|p| t.starts_with(p))
    };
    // an AWS secret key: 40 characters that may hold slashes
    let aws = |w: &str| {
        w.len() == 40
            && w.contains(['/', '+'])
            && w.chars().any(|c| c.is_ascii_digit())
            && w.chars().any(|c| c.is_ascii_uppercase())
            && w.chars().any(|c| c.is_ascii_lowercase())
    };
    let keyish = |c: char| c.is_ascii_alphanumeric() || c == '/' || c == '+';
    let mut s = s.to_string();
    let found: Vec<String> = s
        .split(|c| !keyish(c))
        .filter(|w| aws(w))
        .map(String::from)
        .collect();
    for w in found {
        s = s.replace(&w, "<hidden>");
    }
    s.split_inclusive(|c: char| c.is_whitespace() || "\"'`=:/,;()<>[]{}|".contains(c))
        .map(|piece| {
            let word = piece
                .trim_end_matches(|c: char| c.is_whitespace() || "\"'`=:/,;()<>[]{}|".contains(c));
            if secret(word) {
                format!("<hidden>{}", &piece[word.len()..])
            } else {
                piece.to_string()
            }
        })
        .collect()
}

fn masked(v: Value) -> Value {
    match v {
        Value::String(s) => Value::String(mask(&s)),
        Value::Array(a) => a.into_iter().map(masked).collect(),
        Value::Object(o) => o.into_iter().map(|(k, v)| (k, masked(v))).collect(),
        v => v,
    }
}

fn short(s: &str) -> String {
    mask(&clean(s)).chars().take(MAX_TITLE).collect()
}

/// The names speech recognition should expect: the board's projects first.
pub fn names(app: &App) -> Vec<String> {
    let mut v = project_names(app);
    for s in &app.overview {
        for p in &s.projects {
            if !v.contains(&p.name) {
                v.push(p.name.clone());
            }
        }
    }
    v
}

/// The context of an utterance. `titles`: also texts others wrote (see
/// `Settings::titles`).
pub fn context(app: &App, layout: &Layout, ui: &Ui, titles: bool) -> Value {
    let title = |s: &str| titles.then(|| short(s));
    let here =
        |t: &crate::ticket::Ticket| app.whole || t.project.is_some() && t.project == app.project;
    let mut tickets: Vec<&crate::ticket::Ticket> = app.tickets.iter().collect();
    // the whole board, as far as it fits: what the owner looks at first, then what waits
    // for them, and what is done last
    tickets.sort_by_key(|t| {
        (
            app.ticket.as_deref() != Some(t.id.as_str()),
            t.status == Status::Done,
            !here(t),
            !matches!(t.status, Status::NeedsYou | Status::Blocked),
        )
    });
    let more = tickets.len().saturating_sub(MAX_TICKETS);
    let tickets: Vec<Value> = tickets
        .into_iter()
        .take(MAX_TICKETS)
        .map(|t| {
            json!({
                "id": t.id, "title": title(t.title.as_deref().unwrap_or("")),
                "status": t.status, "pull_request": t.pr_url.is_some(),
                "question": t.question.as_ref().and_then(|q| title(&q.text)),
            })
        })
        .collect();
    let agents: Vec<Value> = agent_rows(app)
        .into_iter()
        .map(|r| {
            let doing = match r.mark {
                AgentMark::Working => "working",
                AgentMark::NeedsYou => "needs you",
                AgentMark::Preparing => "preparing",
                AgentMark::Idle => "in review",
            };
            let board = r.computer == app.computer;
            json!({
                "ticket": r.ticket, "title": title(&r.title), "state": doing,
                "step": title(&r.step_line),
                "last_output": board.then(|| last_output_line(app, &r.ticket)).flatten()
                    .and_then(|l| title(&l)),
                "computer": (!board).then_some(&r.computer),
            })
        })
        .collect();
    let computers: Vec<Value> = app
        .overview
        .iter()
        .map(|s| {
            json!({
                "name": s.name, "state": s.state,
                "projects": s.projects.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(),
            })
        })
        .collect();
    let agent_in_view = app.in_session || layout.zoom.unwrap_or(layout.focus) == Part::Live;
    let screen = (titles && agent_in_view && ui.overlay.is_none())
        .then(|| app.agent_sel.as_ref().and_then(|id| app.panes.get(id)))
        .flatten()
        .map(|p| {
            let text = p.parser.screen().contents();
            let lines: Vec<&str> = text.lines().map(str::trim_end).collect();
            let end = lines
                .iter()
                .rposition(|l| !l.is_empty())
                .map_or(0, |i| i + 1);
            mask(&lines[end.saturating_sub(SCREEN_LINES)..end].join("\n"))
        });
    json!({
        "board": {
            "computer": app.computer,
            "projects": project_names(app),
            "shows": if app.whole { None } else { app.project.as_ref() },
            "search": app.search,
        },
        "computers": computers,
        "tickets": tickets,
        "tickets_not_listed": more,
        "agents": agents,
        "selected": {
            "project": app.project, "ticket": app.ticket, "agent": app.agent_sel,
            "in_agent_session": app.in_session,
        },
        "screen": {
            "focused": part_name(layout.focus),
            "details_show": if app.details_project { "project" } else { "ticket" },
            "zoomed": layout.zoom.map(part_name),
            "hidden": ALL.into_iter().filter(|p| !layout.visible(*p)).map(part_name)
                .collect::<Vec<_>>(),
        },
        "open_box": ui.overlay.as_ref().map(|o| {
            if titles {
                masked(boxes::context(o))
            } else {
                json!({"box": boxes::name(o)})
            }
        }),
        "agent_screen": screen,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secrets_are_hidden_and_words_are_not() {
        // put together here, so that no scanner takes them for real ones
        let claude = format!("sk-{}-oat01-{}", "ant", "abcDEF123");
        let hub = format!("ghp{}{}", "_", "0123456789abcdef");
        let long = "a1b2c3d4e5f6a7b8c9d0e1f2a3b4";
        let aws = format!("{}/{}+x", "aB3dE6gH9".repeat(2), "kL2nP5rT8".repeat(2));
        assert_eq!(aws.len(), 39);
        for s in [&claude, &hub, &long.to_string(), &format!("{aws}Z")] {
            let m = mask(&format!("export TOKEN=\"{s}\" now"));
            assert_eq!(m, "export TOKEN=\"<hidden>\" now");
        }
        for s in [
            "fix the login of project-alpha-and-beta-together",
            "src/tui/actions/overlays.rs:120 ok",
            "------------------------------",
        ] {
            assert_eq!(mask(s), s);
        }
    }
}
