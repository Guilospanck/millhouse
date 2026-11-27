//! The steps summary of the details part: the rows of the current run, then the earlier runs
//! (one collapsed line each until expanded). Pure; no I/O, no drawing.

use super::state::App;
use super::view::runner_entry;
use crate::ticket::Status;
use crate::transcripts::{RunInfo, StepMeta};
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepState {
    Done,
    Failed,
    Running,
    NotStarted,
}

/// Which run a row belongs to: the one running now, or a saved one (its start stamp).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunRef {
    Current,
    Earlier(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct StepRow {
    pub run: RunRef,
    /// The step's place in the plan, counted from 1. 0 is the line of an earlier run itself.
    pub index: usize,
    pub name: String,
    pub attempt: u32,
    pub state: StepState,
    /// Wall-clock seconds of the step. Not known: neither the runner's JSON nor the saved
    /// step meta carry step times.
    pub secs: Option<u64>,
    /// Only a Claude step has one (the saved step's `cost_usd`).
    pub cost_usd: Option<f64>,
    /// (run started, transcript file) of the saved step.
    pub saved: Option<(String, String)>,
    /// A step of the current run that the runner runs now and that is a Claude step.
    pub claude: bool,
}

fn ok(o: &Option<String>) -> bool {
    o.as_deref().is_none_or(|o| o == "ok" || o == "success")
}

/// `20261121T101010` as `2026-11-21 10:10`.
pub fn run_time(started: &str) -> String {
    let b = started.as_bytes();
    if b.len() < 13 || !started.is_ascii() {
        return started.to_string();
    }
    format!(
        "{}-{}-{} {}:{}",
        &started[0..4],
        &started[4..6],
        &started[6..8],
        &started[9..11],
        &started[11..13]
    )
}

/// Whether `run` is the run running now: the newest saved one, when the runner holds the
/// ticket and that run has no step past the one the runner is on.
fn is_current_saved(app: &App, id: &str, run: &RunInfo) -> bool {
    let Some(e) = runner_entry(app, id) else {
        return false;
    };
    let c = e.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
    let attempt = e.get("attempt").and_then(Value::as_u64).unwrap_or(1) as u32;
    let newest = app
        .runs
        .get(id)
        .and_then(|r| r.first())
        .is_some_and(|r| r.started == run.started);
    // A step that did not end well belongs to a run still going only when it was tried again.
    let retried = |s: &StepMeta| {
        run.steps
            .iter()
            .any(|o| o.index == s.index && o.attempt > s.attempt && ok(&o.outcome))
            || (s.index == c && s.attempt < attempt)
    };
    newest
        && run
            .steps
            .iter()
            .all(|s| s.index <= c && (ok(&s.outcome) || retried(s)))
}

/// Whether the ticket has a run going on (or paused) now.
fn has_current(app: &App, id: &str) -> bool {
    runner_entry(app, id).is_some() || app.find(id).is_some_and(|t| t.status == Status::Working)
}

/// The saved runs of a ticket that are earlier than the current one, newest first.
fn earlier<'a>(app: &'a App, id: &str) -> Vec<&'a RunInfo> {
    let all = app.runs.get(id).map(Vec::as_slice).unwrap_or(&[]);
    all.iter()
        .filter(|r| !(has_current(app, id) && is_current_saved(app, id, r)))
        .collect()
}

/// The number of the run running now (the saved earlier ones count first).
pub fn current_run_number(app: &App, id: &str) -> usize {
    earlier(app, id).len() + 1
}

/// Whether the ticket has current-run rows (its first `step_rows` are `RunRef::Current`).
pub fn has_current_run(app: &App, id: &str) -> bool {
    has_current(app, id)
}

fn saved_row(run: &RunInfo, s: &StepMeta, who: RunRef) -> StepRow {
    StepRow {
        run: who,
        index: s.index,
        name: s.name.clone(),
        attempt: s.attempt,
        state: if ok(&s.outcome) {
            StepState::Done
        } else {
            StepState::Failed
        },
        secs: None,
        cost_usd: s.cost_usd,
        saved: Some((run.started.clone(), s.file.clone())),
        claude: false,
    }
}

fn current_rows(app: &App, id: &str) -> Vec<StepRow> {
    let entry = runner_entry(app, id);
    let cur = entry
        .and_then(|e| e.get("index"))
        .and_then(Value::as_u64)
        .map(|i| i as usize);
    let cur_attempt = entry
        .and_then(|e| e.get("attempt"))
        .and_then(Value::as_u64)
        .unwrap_or(1) as u32;
    let cur_name = entry
        .and_then(|e| e.get("step"))
        .and_then(Value::as_str)
        .map(String::from);
    let cur_claude = entry.and_then(|e| e.get("claude")).and_then(Value::as_bool) == Some(true);
    let total = entry
        .and_then(|e| e.get("total"))
        .and_then(Value::as_u64)
        .unwrap_or(0) as usize;
    let names: Vec<String> = app
        .plans
        .get(id)
        .and_then(|p| p.get("steps"))
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|s| s.get("name").and_then(Value::as_str).map(String::from))
                .collect()
        })
        .unwrap_or_default();
    let saved: Option<&RunInfo> = app
        .runs
        .get(id)
        .and_then(|r| r.first())
        .filter(|r| is_current_saved(app, id, r));
    let n = names.len().max(total).max(cur.unwrap_or(0)).max(
        saved
            .and_then(|r| r.steps.iter().map(|s| s.index).max())
            .unwrap_or(0),
    );
    let finished = app.find(id).is_some_and(|t| t.status == Status::Done);
    let mut rows = vec![];
    for i in 1..=n {
        let name = names
            .get(i - 1)
            .cloned()
            .or_else(|| {
                saved.and_then(|r| {
                    r.steps
                        .iter()
                        .find(|s| s.index == i)
                        .map(|s| s.name.clone())
                })
            })
            .or_else(|| (cur == Some(i)).then(|| cur_name.clone()).flatten())
            .unwrap_or_else(|| format!("step {i}"));
        let mut any = false;
        if let Some(r) = saved {
            for s in r.steps.iter().filter(|s| s.index == i) {
                any = true;
                rows.push(saved_row(r, s, RunRef::Current));
            }
        }
        let running = cur == Some(i)
            && saved
                .and_then(|r| {
                    r.steps
                        .iter()
                        .filter(|s| s.index == i)
                        .map(|s| s.attempt)
                        .max()
                })
                .is_none_or(|a| cur_attempt > a);
        if running {
            any = true;
            rows.push(StepRow {
                run: RunRef::Current,
                index: i,
                name: name.clone(),
                attempt: cur_attempt,
                state: StepState::Running,
                secs: None,
                cost_usd: None,
                saved: None,
                claude: cur_claude,
            });
        }
        if !any {
            let state = if finished || cur.is_some_and(|c| i < c) {
                StepState::Done
            } else {
                StepState::NotStarted
            };
            rows.push(StepRow {
                run: RunRef::Current,
                index: i,
                name,
                attempt: 1,
                state,
                secs: None,
                cost_usd: None,
                saved: None,
                claude: false,
            });
        }
    }
    rows
}

/// What an earlier run's line says: `done`, or `failed at <step>`.
fn run_summary(r: &RunInfo) -> (StepState, String) {
    match r.steps.iter().find(|s| !ok(&s.outcome)) {
        Some(s) => (StepState::Failed, format!("failed at {}", s.name)),
        None => (StepState::Done, "done".into()),
    }
}

/// The rows of the steps summary: the current run's steps, then each earlier run as one line
/// (index 0), followed by its steps when `app.runs_open` holds it.
pub fn step_rows(app: &App, ticket: &str) -> Vec<StepRow> {
    let mut rows = if has_current(app, ticket) {
        current_rows(app, ticket)
    } else {
        vec![]
    };
    let list = earlier(app, ticket);
    let count = list.len();
    for (i, r) in list.into_iter().enumerate() {
        let (state, why) = run_summary(r);
        rows.push(StepRow {
            run: RunRef::Earlier(r.started.clone()),
            index: 0,
            name: format!("run {} · {} · {why}", count - i, run_time(&r.started)),
            attempt: 1,
            state,
            secs: None,
            cost_usd: None,
            saved: None,
            claude: false,
        });
        if app.runs_open.contains(&r.started) {
            for s in &r.steps {
                rows.push(saved_row(r, s, RunRef::Earlier(r.started.clone())));
            }
        }
    }
    rows
}

#[cfg(test)]
mod tests;
