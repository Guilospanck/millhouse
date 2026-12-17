//! The bottom line: counts (and a bad Claude token's warning) on the left, the keys of
//! what is on screen on the right. No background.

use super::super::layout::Part;
use super::super::state::App;
use super::super::theme;
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use std::time::Instant;

/// What fills the screen, which decides the keys the hint shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Screen {
    /// The normal layout of parts, this one focused.
    Focus(Part),
    /// One part zoomed to the whole screen.
    Zoom(Part),
    /// The MCP panel; `confirming` while it asks y/n.
    Mcp { confirming: bool },
}

type Hint = &'static [(&'static str, &'static str)];

/// (key, word) pairs of the hint on the right; the keys are bright. Pairs drop from the
/// front when the line is short, so the last ones stay. Not zoomed, the hint is
/// [`GLOBAL`], the focused part's keys, then [`TAIL_FOCUS`]; zoomed, the part's keys then
/// [`TAIL_ZOOM`].
const GLOBAL: Hint = &[("n", "next needs you"), ("⌘K", "jump")];
const TAIL_FOCUS: Hint = &[("z", "zoom"), ("q", "quit"), ("?", "keys")];
const TAIL_ZOOM: Hint = &[("z/esc", "unzoom"), ("q", "quit"), ("?", "keys")];
const LEFT: Hint = &[
    ("J/K", "project"),
    ("N", "new project"),
    ("C", "add computer"),
    ("e", "playbook"),
];
const BOARD: Hint = &[
    ("H/L", "move card"),
    ("Q", "queue"),
    ("N", "new ticket"),
    ("enter", "open"),
];
const DETAILS: Hint = &[("o", "open PR"), ("e", "edit"), ("enter", "open")];
/// The details with a steps summary: the arrows walk its steps (the wheel scrolls).
const DETAILS_STEPS: Hint = &[("o", "open PR"), ("e", "edit"), ("enter", "open")];
/// The agents view, the part focused (not in the session).
const LIVE: Hint = &[
    ("enter/i", "go in"),
    ("o", "open PR"),
    ("t", "shell"),
    ("p", "hand back"),
    ("a", "ask before each step"),
];
/// In the session every key but `ctrl-]` goes to Claude.
const IN_SESSION: Hint = &[("ctrl-]", "leave the session")];
const MCP: Hint = &[
    ("o", "osh stop"),
    ("s", "osh start"),
    ("x", "remove"),
    ("r", "register"),
    ("S", "start server"),
    ("esc", "close"),
];
const MCP_CONFIRM: Hint = &[("y", "yes"), ("n/esc", "cancel")];

/// The keys of a part: the same zoomed or focused.
fn part_keys(p: Part, app: &App) -> Vec<(&'static str, &'static str)> {
    let steps = || {
        app.ticket
            .as_deref()
            .is_some_and(|id| !crate::tui::steps::step_rows(app, id).is_empty())
    };
    let hint = match p {
        Part::Left => LEFT,
        Part::Board => BOARD,
        Part::Details if steps() => DETAILS_STEPS,
        Part::Details => DETAILS,
        Part::Live => LIVE,
    };
    let mut keys = hint.to_vec();
    // `o` opens the selected ticket's pull request: nothing to open without one
    if !has_pr(p, app) {
        keys.retain(|(k, _)| *k != "o");
    }
    // `D` removes the selected project (it asks first)
    if p == Part::Left && app.project.is_some() {
        let at = keys
            .iter()
            .position(|(k, _)| *k == "N")
            .map_or(0, |i| i + 1);
        keys.insert(at, ("D", "remove project"));
        keys.insert(at + 1, ("T", "toolchains"));
    }
    // `t` opens the token box on a GitHub project row (no ticket selected)
    if p == Part::Left
        && app.ticket.is_none()
        && app
            .project
            .as_deref()
            .is_some_and(|name| crate::tui::token_box::TokenBox::for_project(app, name).is_some())
    {
        let at = keys
            .iter()
            .position(|(k, _)| *k == "e")
            .map_or(0, |i| i + 1);
        keys.insert(at, ("t", "github token"));
    }
    keys
}

/// Whether the ticket the keys of part `p` act on has a pull request.
fn has_pr(p: Part, app: &App) -> bool {
    let (a, b) = if p == Part::Live {
        (app.agent_sel.as_ref(), app.ticket.as_ref())
    } else {
        (app.ticket.as_ref(), app.agent_sel.as_ref())
    };
    a.or(b)
        .and_then(|id| app.find(id))
        .is_some_and(|t| t.pr_url.is_some())
}

fn hint_for(screen: Screen, app: &App) -> Vec<(&'static str, &'static str)> {
    let live = |p| p == Part::Live && app.in_session;
    match screen {
        Screen::Focus(p) | Screen::Zoom(p) if live(p) => IN_SESSION.to_vec(),
        Screen::Focus(p) => {
            let mut global = GLOBAL.to_vec();
            // `n` jumps to a ticket that needs you: nothing to jump to when none does
            if app.needs_you_total() == 0 {
                global.retain(|(k, _)| *k != "n");
            }
            [&global[..], &part_keys(p, app)[..], TAIL_FOCUS].concat()
        }
        Screen::Zoom(p) => [&part_keys(p, app)[..], TAIL_ZOOM].concat(),
        Screen::Mcp { confirming: false } => MCP.to_vec(),
        Screen::Mcp { confirming: true } => MCP_CONFIRM.to_vec(),
    }
}

pub fn draw(f: &mut Frame, app: &App, area: Rect, screen: Screen) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let needs = app.needs_you_total();
    let today = app.cost_total();
    let mut left = vec![
        Span::styled(
            format!("{needs} need you"),
            if needs > 0 {
                theme::bold(theme::NEEDS_YOU)
            } else {
                theme::faint()
            },
        ),
        Span::raw("  "),
        Span::styled(
            format!("{} working", app.working_total()),
            theme::fg(theme::WORKING),
        ),
        Span::raw("  "),
        Span::styled(format!("{} today", theme::usd(today)), theme::text()),
        Span::raw("  "),
        Span::styled(app.computer.clone(), theme::faint()),
    ];
    if let Some(w) = claude_token_warning(app) {
        left.push(Span::raw("  "));
        left.push(Span::styled(w, theme::bold(theme::NEEDS_YOU)));
    }
    if let Some(t) = app.flash_text(Instant::now()) {
        left.push(Span::raw("  "));
        left.push(Span::styled(t.to_string(), theme::bright()));
    }
    if let Some(q) = app.search.as_deref().filter(|q| !q.is_empty()) {
        left.push(Span::raw("  "));
        left.push(Span::styled(format!("/ {q}"), theme::fg(theme::AMBER)));
    }
    // the left side never runs into the width (a long flash ends in a `…`)
    let left = theme::fit_line(Line::from(left), area.width as usize).spans;
    let left_w: usize = left.iter().map(Span::width).sum();

    let room = (area.width as usize).saturating_sub(left_w + 2);
    let hint = fit_hint(&hint_for(screen, app), room);

    f.render_widget(Paragraph::new(Line::from(left)), area);
    if !hint.is_empty() {
        f.render_widget(Paragraph::new(Line::from(hint).right_aligned()), area);
    }
}

/// The warning from a check that found an agents' Claude token not accepted until one
/// finds it `ok` (`A` opens the Claude token box); nothing for `ok` or a plain `unknown`.
pub(crate) fn claude_token_warning(app: &App) -> Option<&'static str> {
    let tokens = app.runner.as_ref()?.get("claude_tokens")?.as_object()?;
    tokens
        .values()
        .any(crate::tui::toasts::claude_token_warns)
        .then_some("⚠ Claude token · A")
}

/// The hint pairs that fit in `room` columns: pairs are dropped from the front, so the
/// last ones (`? keys`, `esc close`) stay. Empty when not even the last fits.
pub(crate) fn fit_hint(pairs: &[(&'static str, &'static str)], room: usize) -> Vec<Span<'static>> {
    for first in 0..pairs.len() {
        let mut hint = vec![];
        for (i, (k, w)) in pairs[first..].iter().enumerate() {
            if i > 0 {
                hint.push(Span::raw(" "));
            }
            hint.push(Span::styled(*k, theme::bold(theme::BRIGHT)));
            hint.push(Span::styled(format!(" {w}"), theme::faint()));
        }
        if hint.iter().map(Span::width).sum::<usize>() <= room {
            return hint;
        }
    }
    vec![]
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn app(repo: &str) -> App {
        let mut a = App::new();
        a.set_projects(vec![json!({"name": "proj", "repo_url": repo,
            "github_token": {"link": "l", "days_left": 20}})]);
        a.project = Some("proj".into());
        a
    }

    fn has_t(a: &App) -> bool {
        hint_for(Screen::Focus(Part::Left), a).contains(&("t", "github token"))
    }

    #[test]
    fn left_part_hints_the_token_on_a_github_project_row_only() {
        let mut a = app("https://github.com/acme/widgets.git");
        assert!(has_t(&a));
        assert!(hint_for(Screen::Zoom(Part::Left), &a).contains(&("t", "github token")));
        assert!(!hint_for(Screen::Focus(Part::Board), &a).contains(&("t", "github token")));
        a.ticket = Some("T-1".into());
        assert!(!has_t(&a));
        assert!(!has_t(&app("git@gitlab.com:acme/widgets.git")));
    }

    #[test]
    fn left_part_hints_remove_project_when_one_is_selected() {
        let d = ("D", "remove project");
        let mut a = app("https://github.com/acme/widgets.git");
        assert!(hint_for(Screen::Focus(Part::Left), &a).contains(&d));
        assert!(hint_for(Screen::Zoom(Part::Left), &a).contains(&d));
        assert!(!hint_for(Screen::Focus(Part::Board), &a).contains(&d));
        a.project = None;
        assert!(!hint_for(Screen::Focus(Part::Left), &a).contains(&d));
    }

    #[test]
    fn left_part_hints_toolchains_when_a_project_is_selected() {
        let t = ("T", "toolchains");
        let mut a = app("https://github.com/acme/widgets.git");
        assert!(hint_for(Screen::Focus(Part::Left), &a).contains(&t));
        assert!(hint_for(Screen::Zoom(Part::Left), &a).contains(&t));
        assert!(!hint_for(Screen::Focus(Part::Board), &a).contains(&t));
        a.project = None;
        assert!(!hint_for(Screen::Focus(Part::Left), &a).contains(&t));
    }

    #[test]
    fn left_part_hints_add_computer_and_only_there() {
        let c = ("C", "add computer");
        let mut a = app("https://github.com/acme/widgets.git");
        assert!(hint_for(Screen::Focus(Part::Left), &a).contains(&c));
        assert!(hint_for(Screen::Zoom(Part::Left), &a).contains(&c));
        a.project = None;
        assert!(hint_for(Screen::Focus(Part::Left), &a).contains(&c));
        for p in [Part::Board, Part::Details, Part::Live] {
            assert!(!hint_for(Screen::Focus(p), &a).contains(&c), "{p:?}");
        }
        // after new project and remove project, before the playbook
        a.project = Some("proj".into());
        let keys: Vec<_> = hint_for(Screen::Focus(Part::Left), &a)
            .into_iter()
            .map(|(k, _)| k)
            .collect();
        let at = |k: &str| keys.iter().position(|x| *x == k).unwrap();
        assert!(at("N") < at("D") && at("D") < at("C") && at("C") < at("e"));
    }

    #[test]
    fn hints_have_no_move_pairs_or_part_toggles() {
        let a = app("https://github.com/acme/widgets.git");
        for p in [Part::Left, Part::Board, Part::Details, Part::Live] {
            for s in [Screen::Focus(p), Screen::Zoom(p)] {
                for (k, _) in hint_for(s, &a) {
                    assert!(!["j/k", "h/l", "[", "-", "]"].contains(&k), "{k} in {s:?}");
                }
            }
        }
        let h = hint_for(Screen::Focus(Part::Board), &a);
        assert!(h.contains(&("⌘K", "jump")));
    }

    #[test]
    fn the_bottom_line_warns_of_a_bad_claude_token_until_ok() {
        let line = |a: &App| {
            let mut term =
                ratatui::Terminal::new(ratatui::backend::TestBackend::new(140, 1)).unwrap();
            term.draw(|f| draw(f, a, f.area(), Screen::Focus(Part::Board)))
                .unwrap();
            (0..140)
                .map(|x| term.backend().buffer()[(x, 0)].symbol().to_string())
                .collect::<String>()
        };
        let mut a = App::new();
        assert!(!line(&a).contains("Claude token"));
        for state in ["ok", "unknown"] {
            a.set_runner(
                json!({"claude_tokens": {"claude-code": {"state": state, "reason": "r"}}}),
            );
            assert!(!line(&a).contains("Claude token"), "{state}");
        }
        a.set_runner(json!({"claude_tokens": {"claude-code": {"state": "bad", "reason": "r"}}}));
        assert_eq!(claude_token_warning(&a), Some("⚠ Claude token · A"));
        assert!(line(&a).contains("⚠ Claude token · A"), "{}", line(&a));
        // From bad until ok: an unknown recheck keeps it (`warn`).
        a.set_runner(json!({"claude_tokens": {"claude-code": {"state": "unknown", "reason": "r", "warn": true}}}));
        assert_eq!(claude_token_warning(&a), Some("⚠ Claude token · A"));
        a.set_runner(json!({"claude_tokens": {"claude-code": {"state": "bad", "reason": "r", "warn": false}}}));
        assert_eq!(claude_token_warning(&a), Some("⚠ Claude token · A"));
    }

    #[test]
    fn the_bottom_line_counts_across_computers() {
        use crate::computers::overview::{LinkState, ProjectSummary, Summary};
        let mk = |name: &str, state, needs, work, cost| {
            let mut s = Summary::idle(name);
            s.state = state;
            s.cost_today_usd = cost;
            s.projects = vec![ProjectSummary {
                name: "p".into(),
                needs_you: needs,
                working: work,
                blocked: 0,
                token_blocked: false,
                removing: false,
                ..Default::default()
            }];
            s
        };
        let mut a = App::new();
        a.overview = vec![
            mk(
                crate::computers::this_computer(),
                LinkState::Local,
                1,
                2,
                Some(1.0),
            ),
            mk("mini", LinkState::Connected, 2, 1, Some(0.5)),
            mk("box", LinkState::Off, 0, 0, Some(9.0)),
        ];
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(120, 1)).unwrap();
        term.draw(|f| draw(f, &a, f.area(), Screen::Focus(Part::Left)))
            .unwrap();
        let line: String = (0..120)
            .map(|x| term.backend().buffer()[(x, 0)].symbol().to_string())
            .collect();
        assert!(line.contains("3 need you"), "{line}");
        assert!(line.contains("3 working"), "{line}");
        assert!(line.contains("$1.50 today"), "{line}");
    }
}
