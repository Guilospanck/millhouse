use super::*;
use crate::ticket::Status;
use crate::tui::forms::tests::ticket;
use serde_json::json;

fn meta(index: usize, name: &str, attempt: u32, outcome: &str, cost: Option<f64>) -> StepMeta {
    StepMeta {
        index,
        name: name.into(),
        attempt,
        job: "j".into(),
        file: format!("{index:02}-j{attempt}.jsonl"),
        bytes: 1,
        turns: None,
        cost_usd: cost,
        outcome: Some(outcome.into()),
        marks: vec![],
        format: "stream".into(),
    }
}

fn app_running() -> App {
    let mut a = App::new();
    a.set_tickets(vec![ticket("T-1", "t", Status::Working)]);
    a.ticket = Some("T-1".into());
    a.set_plan(
        "T-1",
        json!({"steps": [{"name": "prepare"}, {"name": "agent"}, {"name": "after"}]}),
    );
    a.set_runner(json!({"tickets": [
        {"id": "T-1", "step": "agent", "index": 2, "total": 3, "attempt": 1, "claude": true}
    ]}));
    a
}

fn states(rows: &[StepRow]) -> Vec<(String, StepState)> {
    rows.iter().map(|r| (r.name.clone(), r.state)).collect()
}

#[test]
fn current_run_rows_from_the_runner_entry() {
    let a = app_running();
    let rows = step_rows(&a, "T-1");
    assert_eq!(
        states(&rows),
        vec![
            ("prepare".into(), StepState::Done),
            ("agent".into(), StepState::Running),
            ("after".into(), StepState::NotStarted),
        ]
    );
    assert!(rows.iter().all(|r| r.run == RunRef::Current));
    assert!(rows[1].claude && rows[1].saved.is_none());
    assert_eq!(current_run_number(&a, "T-1"), 1);
}

#[test]
fn saved_steps_of_the_current_run_give_cost_and_transcript() {
    let mut a = app_running();
    a.set_runs(
        "T-1",
        vec![RunInfo {
            started: "20261127T100000".into(),
            steps: vec![meta(1, "prepare", 1, "ok", None)],
        }],
    );
    let rows = step_rows(&a, "T-1");
    assert_eq!(
        rows.len(),
        3,
        "the saved run is the current one, not an earlier one"
    );
    assert_eq!(
        rows[0].saved,
        Some(("20261127T100000".into(), "01-j1.jsonl".into()))
    );
}

#[test]
fn retried_step_shows_t_n() {
    let mut a = app_running();
    a.set_runner(json!({"tickets": [
        {"id": "T-1", "step": "agent", "index": 2, "total": 3, "attempt": 2, "claude": true}
    ]}));
    a.set_runs(
        "T-1",
        vec![RunInfo {
            started: "20261127T100000".into(),
            steps: vec![
                meta(1, "prepare", 1, "ok", None),
                meta(2, "agent", 1, "failed", Some(0.12)),
            ],
        }],
    );
    let rows = step_rows(&a, "T-1");
    let agent: Vec<_> = rows.iter().filter(|r| r.name == "agent").collect();
    assert_eq!(agent.len(), 2);
    assert_eq!((agent[0].attempt, agent[0].state), (1, StepState::Failed));
    assert_eq!(agent[0].cost_usd, Some(0.12));
    assert_eq!((agent[1].attempt, agent[1].state), (2, StepState::Running));
}

#[test]
fn earlier_runs_collapse_and_expand() {
    let mut a = App::new();
    a.set_tickets(vec![ticket("T-1", "t", Status::Blocked)]);
    a.ticket = Some("T-1".into());
    a.set_runs(
        "T-1",
        vec![
            RunInfo {
                started: "20261127T120000".into(),
                steps: vec![
                    meta(1, "prepare", 1, "ok", None),
                    meta(2, "agent", 1, "blocked", None),
                ],
            },
            RunInfo {
                started: "20261126T090000".into(),
                steps: vec![meta(1, "prepare", 1, "ok", None)],
            },
        ],
    );
    let rows = step_rows(&a, "T-1");
    assert_eq!(rows.len(), 2, "one line per earlier run");
    assert_eq!(rows[0].name, "run 2 · 2026-11-27 12:00 · failed at agent");
    assert_eq!(rows[0].state, StepState::Failed);
    assert_eq!(rows[1].name, "run 1 · 2026-11-26 09:00 · done");
    assert!(rows.iter().all(|r| r.index == 0));
    a.runs_open.insert("20261127T120000".into());
    let rows = step_rows(&a, "T-1");
    assert_eq!(rows.len(), 4);
    assert_eq!(rows[2].name, "agent");
    assert_eq!(rows[2].run, RunRef::Earlier("20261127T120000".into()));
}

#[test]
fn runs_refetch_when_the_run_ends() {
    let mut a = app_running();
    a.note_run_ends();
    assert!(a.runs_wanted(), "never fetched");
    a.set_runs("T-1", vec![]);
    a.note_run_ends();
    assert!(!a.runs_wanted(), "fetched, and the run goes on");
    a.set_runner(json!({"tickets": []}));
    a.set_tickets(vec![ticket("T-1", "t", Status::InReview)]);
    a.note_run_ends();
    assert!(a.runs_wanted(), "the run ended: fetch again");
    a.set_runs("T-1", vec![]);
    a.note_run_ends();
    assert!(!a.runs_wanted());
}
