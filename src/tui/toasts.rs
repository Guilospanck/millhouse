//! Toasts: small boxes in the top-right corner when a ticket needs you, is blocked, reaches
//! review or is done, a project's GitHub token is about to expire, or the agents' Claude
//! token is not accepted. The diffing and the
//! queue are here, with no drawing and no I/O.

use super::theme;
use super::view::blocked_text;
use crate::computers::overview::{LinkState, Summary};
use crate::ticket::{Status, Ticket};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

/// Most toasts shown at once; the rest wait in the queue.
pub const SHOW: usize = 3;
/// How long a toast stays once it is shown.
pub const LIFE: Duration = Duration::from_secs(6);
/// A ticket the owner's own key changed this recently raises no toast.
pub const OWN: Duration = Duration::from_secs(5);
/// Days left at which a token's expiry is announced.
pub const WARN_DAYS: i64 = 7;

/// What a click on a toast selects.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    Ticket(String),
    Project(String),
    /// A ticket of another computer.
    Remote {
        computer: String,
        ticket: String,
    },
    /// The token of this Claude provider (the agents' login).
    ClaudeToken(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kind {
    NeedsYou,
    Blocked,
    InReview,
    Done,
    TokenExpiring,
    /// The agents' Claude token is not accepted.
    ClaudeToken,
    /// A project was removed.
    Removed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Toast {
    pub kind: Kind,
    pub text: String,
    pub target: Target,
}

/// One toast per ticket present in both lists whose status changed into needs you,
/// blocked, in review or done. New and removed tickets, and other statuses, give none.
pub fn ticket_changes(old: &[Ticket], new: &[Ticket]) -> Vec<Toast> {
    let before: HashMap<&str, Status> = old.iter().map(|t| (t.id.as_str(), t.status)).collect();
    new.iter()
        .filter_map(|t| ticket_toast(t, &before))
        .collect()
}

/// The toast for ticket `t` when its status differs from the one in `before`.
fn ticket_toast(t: &Ticket, before: &HashMap<&str, Status>) -> Option<Toast> {
    let was = *before.get(t.id.as_str())?;
    if was == t.status {
        return None;
    }
    let title = t.title.clone().unwrap_or_else(|| t.id.clone());
    let (kind, text) = match t.status {
        Status::NeedsYou => (Kind::NeedsYou, format!("{} needs you: {title}", t.id)),
        Status::Blocked => (
            Kind::Blocked,
            format!("{} blocked: {}", t.id, blocked_text(t)),
        ),
        Status::InReview => (Kind::InReview, format!("{} in review: {title}", t.id)),
        Status::Done => (Kind::Done, format!("{} done: {title}", t.id)),
        _ => return None,
    };
    Some(Toast {
        kind,
        text,
        target: Target::Ticket(t.id.clone()),
    })
}

/// One toast for each agent of a computer other than `board` that needs you in `new` and
/// was listed with another status in `old`. A computer that was not on (this Mac or
/// connected) in `old` gives none: a first load or a reconnect is no news.
pub fn overview_changes(old: &[Summary], new: &[Summary], board: &str) -> Vec<Toast> {
    let mut out = vec![];
    for s in new.iter().filter(|s| s.name != board) {
        let Some(was) = old
            .iter()
            .find(|o| o.name == s.name)
            .filter(|o| matches!(o.state, LinkState::Local | LinkState::Connected))
        else {
            continue;
        };
        for a in s.agents.iter().filter(|a| a.status == Status::NeedsYou) {
            if !was
                .agents
                .iter()
                .any(|b| b.ticket == a.ticket && b.status != Status::NeedsYou)
            {
                continue;
            }
            let title = if a.title.is_empty() {
                &a.ticket
            } else {
                &a.title
            };
            out.push(Toast {
                kind: Kind::NeedsYou,
                text: format!("{} › {} needs you: {title}", s.name, a.ticket),
                target: Target::Remote {
                    computer: s.name.clone(),
                    ticket: a.ticket.clone(),
                },
            });
        }
    }
    out
}

/// How a token with `days` days left is worded, in the project row and in the toast.
pub fn expiry_phrase(days: i64) -> String {
    match days {
        ..=0 => "expired".to_string(),
        1 => "expires in 1 day".to_string(),
        d => format!("expires in {d} days"),
    }
}

/// A toast for each project whose token has `WARN_DAYS` days or fewer left, once per
/// project (`warned` remembers which).
pub fn token_warnings(projects: &[Value], warned: &mut HashSet<String>) -> Vec<Toast> {
    let mut out = vec![];
    for p in projects {
        let Some(name) = p.get("name").and_then(Value::as_str) else {
            continue;
        };
        let days = p
            .get("github_token")
            .and_then(|g| g.get("days_left"))
            .and_then(Value::as_i64);
        let Some(days) = days.filter(|d| *d <= WARN_DAYS) else {
            continue;
        };
        if warned.insert(name.to_string()) {
            out.push(Toast {
                kind: Kind::TokenExpiring,
                text: format!("GitHub token for {name} {}", expiry_phrase(days)),
                target: Target::Project(name.to_string()),
            });
        }
    }
    out
}

/// Whether a provider's token health (an entry of `claude_tokens`) is warned of: `bad`,
/// or `warn` (from a `bad` result until an `ok` one; a server without the field warns of
/// `bad` only).
pub fn claude_token_warns(h: &Value) -> bool {
    h.get("state").and_then(Value::as_str) == Some("bad")
        || h.get("warn").and_then(Value::as_bool) == Some(true)
}

/// A toast for each Claude provider of the runner's status (`/api/runner`) whose token
/// the last check found not accepted, once each time its warning starts (`warned`
/// remembers the providers warned of and told), not again for an `unknown` result between.
pub fn claude_token_warnings(runner: Option<&Value>, warned: &mut HashSet<String>) -> Vec<Toast> {
    let Some(tokens) = runner
        .and_then(|r| r.get("claude_tokens"))
        .and_then(Value::as_object)
    else {
        return vec![];
    };
    warned.retain(|p| tokens.get(p).is_some_and(claude_token_warns));
    let bad = |h: &Value| h.get("state").and_then(Value::as_str) == Some("bad");
    let mut out = vec![];
    for (name, h) in tokens.iter().filter(|(_, h)| bad(h)) {
        if warned.insert(name.clone()) {
            let reason = h.get("reason").and_then(Value::as_str).unwrap_or("");
            out.push(Toast {
                kind: Kind::ClaudeToken,
                text: format!("Claude token for agents is not accepted: {reason}"),
                target: Target::ClaudeToken(name.clone()),
            });
        }
    }
    out
}

/// The tickets in `new` that `ticket_changes` would announce, minus those in `touched`
/// within `OWN` of `now`.
pub fn unowned_changes(
    old: &[Ticket],
    new: &[Ticket],
    touched: &HashMap<String, Instant>,
    now: Instant,
) -> Vec<Toast> {
    let before: HashMap<&str, Status> = old.iter().map(|t| (t.id.as_str(), t.status)).collect();
    let own = |t: &Ticket| {
        touched
            .get(&t.id)
            .is_some_and(|at| now.saturating_duration_since(*at) < OWN)
    };
    new.iter()
        .filter(|t| !own(t))
        .filter_map(|t| ticket_toast(t, &before))
        .collect()
}

#[derive(Debug, Default)]
pub struct Toasts {
    items: Vec<(Toast, Option<Instant>)>,
}

impl Toasts {
    pub fn push(&mut self, t: Toast, now: Instant) {
        self.items.push((t, None));
        self.tick(now);
    }
    /// Drop the expired ones and show queued ones in the freed places; each starts its
    /// `LIFE` when it starts to show.
    pub fn tick(&mut self, now: Instant) {
        self.items
            .retain(|(_, at)| at.is_none_or(|at| now.saturating_duration_since(at) < LIFE));
        let on = self.items.iter().filter(|(_, at)| at.is_some()).count();
        for (_, at) in self
            .items
            .iter_mut()
            .filter(|(_, at)| at.is_none())
            .take(SHOW.saturating_sub(on))
        {
            *at = Some(now);
        }
    }
    /// The toasts on screen, newest first.
    pub fn shown(&self, now: Instant) -> Vec<&Toast> {
        self.items
            .iter()
            .rev()
            .filter(|(_, at)| at.is_some_and(|at| now.saturating_duration_since(at) < LIFE))
            .map(|(t, _)| t)
            .collect()
    }
    pub fn clear(&mut self) {
        self.items.clear();
    }
    /// Remove the `i`th of `shown`.
    pub fn remove(&mut self, i: usize) {
        let started: Vec<usize> = (0..self.items.len())
            .rev()
            .filter(|&n| self.items[n].1.is_some())
            .collect();
        if let Some(&n) = started.get(i) {
            self.items.remove(n);
        }
    }
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }
}

/// The lines a toast's text takes in a box with `inner` columns: broken at newlines and
/// spaces, at most two, the second ending in `…` when the text goes on.
pub fn lines(text: &str, inner: usize) -> Vec<String> {
    let inner = inner.max(2);
    let mut all = theme::wrap(text, inner);
    if all.len() > 2 {
        all.truncate(2);
        let last = all.pop().unwrap_or_default();
        all.push(format!("{}…", theme::truncate(&last, inner - 1)));
    }
    all
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::forms::tests::ticket;
    use serde_json::json;

    fn tk(id: &str, s: Status) -> Ticket {
        ticket(id, &format!("title {id}"), s)
    }
    fn toast(n: usize) -> Toast {
        Toast {
            kind: Kind::Done,
            text: format!("T-{n} done: x"),
            target: Target::Ticket(format!("T-{n}")),
        }
    }

    #[test]
    fn a_ticket_entering_one_of_the_four_statuses_gives_a_toast() {
        let old = vec![
            tk("T-1", Status::Working),
            tk("T-2", Status::Working),
            tk("T-3", Status::Working),
            tk("T-4", Status::Working),
        ];
        let mut blocked = tk("T-2", Status::Blocked);
        blocked.history.push(crate::ticket::HistoryEntry {
            at: blocked.created_at,
            actor: "x".into(),
            text: "set status working → blocked: no disk".into(),
        });
        let new = vec![
            tk("T-1", Status::NeedsYou),
            blocked,
            tk("T-3", Status::InReview),
            tk("T-4", Status::Done),
        ];
        let got = ticket_changes(&old, &new);
        let texts: Vec<_> = got.iter().map(|t| t.text.as_str()).collect();
        assert_eq!(
            texts,
            [
                "T-1 needs you: title T-1",
                "T-2 blocked: no disk",
                "T-3 in review: title T-3",
                "T-4 done: title T-4"
            ]
        );
        assert_eq!(got[0].kind, Kind::NeedsYou);
        assert_eq!(got[1].kind, Kind::Blocked);
        assert_eq!(got[2].kind, Kind::InReview);
        assert_eq!(got[3].kind, Kind::Done);
        assert_eq!(got[0].target, Target::Ticket("T-1".into()));
    }

    #[test]
    fn nothing_for_unchanged_new_removed_or_other_statuses() {
        let old = vec![
            tk("T-1", Status::NeedsYou),
            tk("T-2", Status::Working),
            tk("T-3", Status::Done),
            tk("T-4", Status::Working),
        ];
        let new = vec![
            tk("T-1", Status::NeedsYou), // unchanged
            tk("T-2", Status::Queued),   // into queued
            tk("T-3", Status::Backlog),  // into backlog
            tk("T-5", Status::Done),     // new; T-4 removed
        ];
        assert!(ticket_changes(&old, &new).is_empty());
        let back = vec![tk("T-4", Status::Working)];
        let working = vec![tk("T-4", Status::Working)];
        assert!(ticket_changes(&back, &working).is_empty());
    }

    #[test]
    fn a_ticket_that_left_and_came_back_between_reloads_is_one_change_or_none() {
        // needs you -> working -> needs you between two reloads: the lists agree
        let a = vec![tk("T-1", Status::NeedsYou)];
        assert!(ticket_changes(&a, &a.clone()).is_empty());
    }

    #[test]
    fn five_pushed_show_three_newest_first_and_the_queue_drains() {
        let t0 = Instant::now();
        let mut q = Toasts::default();
        for n in 1..=5 {
            q.push(toast(n), t0);
        }
        let ids = |q: &Toasts, now| -> Vec<String> {
            q.shown(now).iter().map(|t| t.text.clone()).collect()
        };
        assert_eq!(ids(&q, t0), ["T-3 done: x", "T-2 done: x", "T-1 done: x"]);
        q.tick(t0 + Duration::from_secs(5));
        assert_eq!(q.shown(t0 + Duration::from_secs(5)).len(), 3);
        let t6 = t0 + LIFE;
        q.tick(t6);
        assert_eq!(ids(&q, t6), ["T-5 done: x", "T-4 done: x"]);
        // the queued ones started at t6: still there 5 s later, gone after 6 s
        q.tick(t6 + Duration::from_secs(5));
        assert_eq!(q.shown(t6 + Duration::from_secs(5)).len(), 2);
        q.tick(t6 + LIFE);
        assert!(q.shown(t6 + LIFE).is_empty() && q.is_empty());
    }

    #[test]
    fn clear_and_remove() {
        let t0 = Instant::now();
        let mut q = Toasts::default();
        for n in 1..=5 {
            q.push(toast(n), t0);
        }
        q.remove(0); // T-3, the top one
        q.tick(t0);
        let texts: Vec<_> = q.shown(t0).iter().map(|t| t.text.clone()).collect();
        assert_eq!(texts, ["T-4 done: x", "T-2 done: x", "T-1 done: x"]);
        q.clear();
        assert!(q.shown(t0).is_empty() && q.is_empty());
        q.remove(7); // out of range: nothing
    }

    #[test]
    fn token_warnings_once_per_project() {
        let ps = vec![
            json!({"name": "a", "github_token": {"link": "l", "days_left": 3}}),
            json!({"name": "b", "github_token": {"link": "l", "days_left": 20}}),
            json!({"name": "c", "github_token": {"link": "l"}}),
            json!({"name": "d"}),
            json!({"name": "e", "github_token": {"link": "l", "days_left": 7}}),
        ];
        let mut warned = HashSet::new();
        let got = token_warnings(&ps, &mut warned);
        let texts: Vec<_> = got.iter().map(|t| t.text.as_str()).collect();
        assert_eq!(
            texts,
            [
                "GitHub token for a expires in 3 days",
                "GitHub token for e expires in 7 days"
            ]
        );
        assert_eq!(got[0].kind, Kind::TokenExpiring);
        assert_eq!(got[0].target, Target::Project("a".into()));
        assert!(token_warnings(&ps, &mut warned).is_empty());
    }

    #[test]
    fn claude_token_warnings_once_per_bad_spell() {
        let bad = json!({"claude_tokens": {
            "claude-code": {"state": "bad", "checked_at": null, "reason": "401 OAuth access token is invalid"},
            "x": {"state": "ok", "checked_at": null, "reason": "OK"}
        }});
        let mut warned = HashSet::new();
        assert!(claude_token_warnings(None, &mut warned).is_empty());
        let got = claude_token_warnings(Some(&bad), &mut warned);
        assert_eq!(got.len(), 1);
        assert_eq!(
            got[0].text,
            "Claude token for agents is not accepted: 401 OAuth access token is invalid"
        );
        assert_eq!(got[0].kind, Kind::ClaudeToken);
        assert_eq!(got[0].target, Target::ClaudeToken("claude-code".into()));
        assert!(claude_token_warnings(Some(&bad), &mut warned).is_empty());
        // An unknown result that keeps the warning (`warn`) is no new spell.
        let still = json!({"claude_tokens": {"claude-code": {"state": "unknown", "reason": "x", "warn": true}}});
        assert!(claude_token_warnings(Some(&still), &mut warned).is_empty());
        assert!(claude_token_warnings(Some(&bad), &mut warned).is_empty());
        // Out of the warning (ok) and bad again: told again.
        let ok = json!({"claude_tokens": {"claude-code": {"state": "ok", "reason": "OK", "warn": false}}});
        assert!(claude_token_warnings(Some(&ok), &mut warned).is_empty());
        assert_eq!(claude_token_warnings(Some(&bad), &mut warned).len(), 1);
    }

    #[test]
    fn the_expiry_text_reads_right_for_every_count_of_days() {
        let ps: Vec<_> = [5, 1, 0, -3]
            .iter()
            .enumerate()
            .map(|(i, d)| json!({"name": format!("p{i}"), "github_token": {"link": "l", "days_left": d}}))
            .collect();
        let got = token_warnings(&ps, &mut HashSet::new());
        let texts: Vec<_> = got.iter().map(|t| t.text.as_str()).collect();
        assert_eq!(
            texts,
            [
                "GitHub token for p0 expires in 5 days",
                "GitHub token for p1 expires in 1 day",
                "GitHub token for p2 expired",
                "GitHub token for p3 expired"
            ]
        );
    }

    #[test]
    fn own_changes_are_skipped_for_five_seconds() {
        let now = Instant::now();
        let old = vec![tk("T-1", Status::Working), tk("T-2", Status::Working)];
        let new = vec![tk("T-1", Status::Done), tk("T-2", Status::Done)];
        let mut touched = HashMap::new();
        touched.insert("T-1".to_string(), now);
        let got = unowned_changes(&old, &new, &touched, now + Duration::from_secs(4));
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].target, Target::Ticket("T-2".into()));
        let got = unowned_changes(&old, &new, &touched, now + OWN);
        assert_eq!(got.len(), 2);
    }

    #[test]
    fn text_wraps_to_two_lines_at_most() {
        assert_eq!(lines("short", 20), ["short"]);
        assert_eq!(lines("a\nb", 20), ["a", "b"]);
        assert_eq!(lines("a\nb\nc\nd", 20), ["a", "b…"]);
        let long = "word ".repeat(40);
        let l = lines(&long, 20);
        assert_eq!(l.len(), 2);
        assert!(l[1].ends_with('…') && l.iter().all(|s| s.chars().count() <= 20));
        assert!(lines("", 20).is_empty() || lines("", 20) == [""]);
        // quotes and backslashes pass through untouched
        assert_eq!(lines("say \"hi\" \\ there", 30), ["say \"hi\" \\ there"]);
    }

    fn agent(ticket: &str, status: Status) -> crate::computers::overview::AgentSummary {
        crate::computers::overview::AgentSummary {
            ticket: ticket.into(),
            project: "api".into(),
            title: format!("title {ticket}"),
            status,
            since: "2026-01-01T00:00:00Z".into(),
            step: None,
            index: None,
            total: None,
            attempt: None,
            claude: false,
            has_session: true,
        }
    }
    fn comp(
        name: &str,
        state: LinkState,
        agents: Vec<crate::computers::overview::AgentSummary>,
    ) -> Summary {
        Summary {
            state,
            agents,
            ..Summary::idle(name)
        }
    }

    #[test]
    fn a_question_on_another_computer_toasts() {
        let old = vec![
            comp(crate::computers::this_computer(), LinkState::Local, vec![]),
            comp(
                "mini",
                LinkState::Connected,
                vec![agent("api/T-1", Status::Working)],
            ),
        ];
        let new = vec![
            comp(crate::computers::this_computer(), LinkState::Local, vec![]),
            comp(
                "mini",
                LinkState::Connected,
                vec![agent("api/T-1", Status::NeedsYou)],
            ),
        ];
        let got = overview_changes(&old, &new, crate::computers::this_computer());
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].kind, Kind::NeedsYou);
        assert_eq!(got[0].text, "mini › api/T-1 needs you: title api/T-1");
        assert_eq!(
            got[0].target,
            Target::Remote {
                computer: "mini".into(),
                ticket: "api/T-1".into()
            }
        );
        // this Mac toasts too when the board shows another computer
        let old = vec![comp(
            crate::computers::this_computer(),
            LinkState::Local,
            vec![agent("web/T-2", Status::Working)],
        )];
        let new = vec![comp(
            crate::computers::this_computer(),
            LinkState::Local,
            vec![agent("web/T-2", Status::NeedsYou)],
        )];
        assert_eq!(overview_changes(&old, &new, "mini").len(), 1);
    }

    #[test]
    fn no_toast_for_the_board_computer_or_a_first_load() {
        let working = vec![comp(
            "mini",
            LinkState::Connected,
            vec![agent("api/T-1", Status::Working)],
        )];
        let asking = vec![comp(
            "mini",
            LinkState::Connected,
            vec![agent("api/T-1", Status::NeedsYou)],
        )];
        // the board's own computer is toasted from its board
        assert!(overview_changes(&working, &asking, "mini").is_empty());
        // a first load, a computer that was not on, and an agent never listed before
        assert!(overview_changes(&[], &asking, crate::computers::this_computer()).is_empty());
        let off = vec![comp("mini", LinkState::Off, vec![])];
        assert!(overview_changes(&off, &asking, crate::computers::this_computer()).is_empty());
        let none = vec![comp("mini", LinkState::Connected, vec![])];
        assert!(overview_changes(&none, &asking, crate::computers::this_computer()).is_empty());
        // already asking: no news
        assert!(overview_changes(&asking, &asking, crate::computers::this_computer()).is_empty());
    }
}
