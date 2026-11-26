//! The event lines the sandbox reporter (`sandbox/mh.py`) appends to a ticket's
//! `events.jsonl`, and the view of a session the runner folds them into.
//!
//! The lines come from an untrusted agent session, so `parse_line` bounds and cleans
//! every field, and its errors name the field, never the text.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

use crate::playbook::clean_text;
pub use crate::runner::ANSWER_MAX_CHARS;

pub const EVENT_LINE_MAX: usize = 16 * 1024;
pub const TEXT_MAX_CHARS: usize = 2000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    Pass,
    Fail,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SessionEvent {
    SessionStart {
        session_id: String,
        transcript: String,
        source: String,
    },
    Prompt {
        steering: bool,
        answer: bool,
        #[serde(default)]
        text: Option<String>,
    },
    Given {
        step: String,
    },
    StepDone {
        step: String,
        result: Verdict,
        summary: String,
        #[serde(default)]
        pr_url: Option<String>,
    },
    AskOwner {
        step: String,
        question: String,
    },
    StepStuck {
        step: String,
        reason: String,
    },
    /// `blocked` is true when the Stop hook blocked the stop (a hand-over or a nudge):
    /// the session is then busy, not idle.
    Stop {
        reported: bool,
        nudged: bool,
        #[serde(default)]
        blocked: bool,
    },
    ApiError {
        error: Value,
    },
    HandedBack,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Stamped {
    pub at: OffsetDateTime,
    pub event: SessionEvent,
}

fn bounded(field: &str, s: &str, max: usize) -> Result<String, String> {
    let c = clean_text(s);
    if c.chars().count() > max {
        return Err(format!("{field} is too long"));
    }
    Ok(c)
}

/// A step ID as `playbook::step_id` makes them: 1 to 6 decimal digits, no leading zero.
fn check_step(step: &str) -> Result<(), String> {
    let ok = (1..=6).contains(&step.len())
        && !step.starts_with('0')
        && step.bytes().all(|b| b.is_ascii_digit());
    if ok {
        Ok(())
    } else {
        Err("step is not a step ID".into())
    }
}

pub(crate) fn is_uuid(s: &str) -> bool {
    s.len() == 36
        && s.char_indices().all(|(i, c)| match i {
            8 | 13 | 18 | 23 => c == '-',
            _ => c.is_ascii_hexdigit(),
        })
}

/// One line of `events.jsonl`. An `Err` names the field at fault, never its text.
pub fn parse_line(line: &str) -> Result<Stamped, String> {
    if line.len() > EVENT_LINE_MAX {
        return Err("line is too long".into());
    }
    let v: Value = serde_json::from_str(line).map_err(|_| "line is not JSON".to_string())?;
    if v.get("v").and_then(Value::as_i64) != Some(1) {
        return Err("v is not 1".into());
    }
    let at = v
        .get("at")
        .and_then(Value::as_str)
        .and_then(|s| OffsetDateTime::parse(s, &Rfc3339).ok())
        .ok_or("at is not a timestamp")?;
    let mut event: SessionEvent =
        serde_json::from_value(v).map_err(|_| "event has a missing or bad field".to_string())?;
    match &mut event {
        SessionEvent::SessionStart { session_id, .. } => {
            if !is_uuid(session_id) {
                return Err("session_id is not a UUID".into());
            }
        }
        SessionEvent::Prompt { text, .. } => {
            if let Some(t) = text {
                *t = bounded("text", t, ANSWER_MAX_CHARS)?;
            }
        }
        SessionEvent::Given { step } => check_step(step)?,
        SessionEvent::StepDone {
            step,
            summary,
            pr_url,
            ..
        } => {
            check_step(step)?;
            *summary = bounded("summary", summary, TEXT_MAX_CHARS)?;
            if let Some(u) = pr_url
                && (!u.starts_with("https://") || u.contains(['\n', '\r']))
            {
                return Err("pr_url is not a one-line https URL".into());
            }
        }
        SessionEvent::AskOwner { step, question } => {
            check_step(step)?;
            *question = bounded("question", question, TEXT_MAX_CHARS)?;
        }
        SessionEvent::StepStuck { step, reason } => {
            check_step(step)?;
            *reason = bounded("reason", reason, TEXT_MAX_CHARS)?;
        }
        SessionEvent::Stop { .. } | SessionEvent::ApiError { .. } | SessionEvent::HandedBack => {}
    }
    Ok(Stamped { at, event })
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Report {
    Done {
        step: String,
        result: Verdict,
        summary: String,
        pr_url: Option<String>,
    },
    Stuck {
        step: String,
        reason: String,
    },
}

impl Report {
    fn step(&self) -> &str {
        match self {
            Report::Done { step, .. } | Report::Stuck { step, .. } => step,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SessionView {
    pub session_id: Option<String>,
    pub transcript: Option<String>,
    pub given: Option<String>,
    pub report: Option<Report>,
    pub asked: Option<(String, String)>,
    pub answer: Option<String>,
    pub steering: bool,
    pub idle: bool,
    pub nudged_stop: bool,
    pub steering_since: Option<OffsetDateTime>,
    pub steer_windows: Vec<(OffsetDateTime, OffsetDateTime)>,
    pub api_error: Option<Value>,
    /// The session started again (`startup` or `resume`) after the given step, and has
    /// taken no prompt and made no report or question since: it lost the step (killed
    /// mid-step, then started by a client attaching). A `given` or a prompt clears it.
    #[serde(default)]
    pub restarted: bool,
}

impl SessionView {
    fn close_window(&mut self, at: OffsetDateTime) {
        if let Some(since) = self.steering_since.take() {
            self.steer_windows.push((since, at));
        }
        self.steering = false;
    }

    /// Whether a report for `step` may be taken: it is the given step and no report is
    /// held yet.
    fn accepts_report(&self, step: &str) -> bool {
        self.given.as_deref() == Some(step) && self.report.is_none()
    }

    pub fn apply(&mut self, e: &Stamped) {
        match &e.event {
            SessionEvent::SessionStart {
                session_id,
                transcript,
                source,
            } => {
                self.session_id = Some(session_id.clone());
                self.transcript = Some(transcript.clone());
                if matches!(source.as_str(), "startup" | "resume")
                    && self.given.is_some()
                    && self.report.is_none()
                    && self.asked.is_none()
                {
                    self.restarted = true;
                }
            }
            SessionEvent::Given { step } => {
                self.restarted = false;
                self.given = Some(step.clone());
                self.report = None;
                self.nudged_stop = false;
                self.api_error = None;
                self.idle = false;
                self.asked = None;
                self.answer = None;
                self.close_window(e.at);
            }
            SessionEvent::Prompt {
                steering,
                answer,
                text,
            } => {
                // Any prompt starts a turn (ruling C11): busy until its unblocked stop.
                self.idle = false;
                self.restarted = false;
                if *steering {
                    self.steering = true;
                    self.steering_since.get_or_insert(e.at);
                }
                if *answer {
                    self.asked = None;
                    self.answer = text.clone();
                }
            }
            SessionEvent::AskOwner { step, question } => {
                if self.given.as_deref() == Some(step) {
                    self.asked = Some((step.clone(), question.clone()));
                }
            }
            SessionEvent::StepDone {
                step,
                result,
                summary,
                pr_url,
            } => {
                if self.accepts_report(step) {
                    self.report = Some(Report::Done {
                        step: step.clone(),
                        result: *result,
                        summary: summary.clone(),
                        pr_url: pr_url.clone(),
                    });
                }
            }
            SessionEvent::StepStuck { step, reason } => {
                if self.accepts_report(step) {
                    self.report = Some(Report::Stuck {
                        step: step.clone(),
                        reason: reason.clone(),
                    });
                }
            }
            SessionEvent::Stop {
                reported,
                nudged,
                blocked,
            } => {
                // A blocked stop was turned into more work: the session is busy.
                if !*blocked {
                    self.idle = true;
                    self.nudged_stop =
                        !*reported && *nudged && !self.steering && self.asked.is_none();
                }
            }
            SessionEvent::ApiError { error } => {
                self.idle = true;
                self.api_error = Some(error.clone());
            }
            SessionEvent::HandedBack => self.close_window(e.at),
        }
    }

    pub fn reported(&self, step: &str) -> Option<&Report> {
        self.report.as_ref().filter(|r| r.step() == step)
    }

    pub fn can_type(&self) -> bool {
        self.idle && !self.steering
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const SID: &str = "7d16c633-3ed5-4199-a350-1671f307ab35";

    fn line(v: Value) -> String {
        let mut o = json!({"v": 1, "at": "2026-11-26T10:00:00Z"});
        o.as_object_mut()
            .unwrap()
            .extend(v.as_object().unwrap().clone());
        o.to_string()
    }

    fn ev(v: Value) -> Stamped {
        parse_line(&line(v)).unwrap()
    }

    fn at(secs: i64) -> OffsetDateTime {
        OffsetDateTime::from_unix_timestamp(1_800_000_000 + secs).unwrap()
    }

    fn st(secs: i64, event: SessionEvent) -> Stamped {
        Stamped {
            at: at(secs),
            event,
        }
    }

    fn given(step: &str) -> SessionEvent {
        SessionEvent::Given { step: step.into() }
    }

    fn done(step: &str) -> SessionEvent {
        SessionEvent::StepDone {
            step: step.into(),
            result: Verdict::Pass,
            summary: "ok".into(),
            pr_url: None,
        }
    }

    fn stuck(step: &str) -> SessionEvent {
        SessionEvent::StepStuck {
            step: step.into(),
            reason: "r".into(),
        }
    }

    fn ask(step: &str) -> SessionEvent {
        SessionEvent::AskOwner {
            step: step.into(),
            question: "q?".into(),
        }
    }

    fn answer() -> SessionEvent {
        SessionEvent::Prompt {
            steering: false,
            answer: true,
            text: Some("yes".into()),
        }
    }

    fn steer() -> SessionEvent {
        SessionEvent::Prompt {
            steering: true,
            answer: false,
            text: None,
        }
    }

    fn stop(reported: bool, nudged: bool) -> SessionEvent {
        SessionEvent::Stop {
            reported,
            nudged,
            blocked: false,
        }
    }

    fn view(events: Vec<Stamped>) -> SessionView {
        let mut v = SessionView::default();
        for e in &events {
            v.apply(e);
        }
        v
    }

    fn step_done_line(extra: Value) -> Value {
        let mut o = json!({"v":1,"at":"2026-11-26T10:00:00Z","kind":"step_done","step":"1","result":"pass","summary":"SECRET-SUMMARY"});
        o.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        o
    }

    #[test]
    fn a_start_after_the_given_step_marks_it_lost_until_a_prompt_or_given() {
        let start = |source: &str| SessionEvent::SessionStart {
            session_id: SID.into(),
            transcript: "/t.jsonl".into(),
            source: source.into(),
        };
        let given = SessionEvent::Given { step: "2".into() };
        // The run's own first start comes before any given: nothing lost.
        assert!(!view(vec![st(0, start("startup"))]).restarted);
        for source in ["resume", "startup"] {
            let v = view(vec![st(0, given.clone()), st(1, start(source))]);
            assert!(v.restarted, "{source}");
        }
        // `/clear` and `compact` keep the conversation's step going.
        for source in ["clear", "compact"] {
            assert!(!view(vec![st(0, given.clone()), st(1, start(source))]).restarted);
        }
        let v = view(vec![
            st(0, given.clone()),
            st(1, start("resume")),
            st(2, steer()),
        ]);
        assert!(!v.restarted);
        let v = view(vec![
            st(0, given.clone()),
            st(1, start("resume")),
            st(2, given.clone()),
        ]);
        assert!(!v.restarted);
        // Asked: the answer is what it waits for, not the step.
        let ask = SessionEvent::AskOwner {
            step: "2".into(),
            question: "q".into(),
        };
        let v = view(vec![
            st(0, given.clone()),
            st(1, ask),
            st(2, start("resume")),
        ]);
        assert!(!v.restarted);
    }

    #[test]
    fn parses_every_kind_from_mh_py_output() {
        let s = ev(
            json!({"kind":"session_start","session_id":SID,"transcript":"/t.jsonl","source":"startup"}),
        );
        assert_eq!(
            s.at,
            OffsetDateTime::parse("2026-11-26T10:00:00Z", &Rfc3339).unwrap()
        );
        assert_eq!(
            s.event,
            SessionEvent::SessionStart {
                session_id: SID.into(),
                transcript: "/t.jsonl".into(),
                source: "startup".into()
            }
        );
        assert_eq!(
            ev(json!({"kind":"prompt","steering":false,"answer":true,"text":"yes"})).event,
            answer()
        );
        assert_eq!(
            ev(json!({"kind":"prompt","steering":true,"answer":false})).event,
            steer()
        );
        assert_eq!(ev(json!({"kind":"given","step":"2"})).event, given("2"));
        assert_eq!(
            ev(json!({"kind":"step_done","step":"3","result":"pass","summary":"ok","pr_url":"https://x/pr/1"})).event,
            SessionEvent::StepDone {
                step: "3".into(),
                result: Verdict::Pass,
                summary: "ok".into(),
                pr_url: Some("https://x/pr/1".into())
            }
        );
        assert_eq!(
            ev(json!({"kind":"step_done","step":"3","result":"fail","summary":"ok"})).event,
            SessionEvent::StepDone {
                step: "3".into(),
                result: Verdict::Fail,
                summary: "ok".into(),
                pr_url: None
            }
        );
        assert_eq!(
            ev(json!({"kind":"ask_owner","step":"1","question":"q?"})).event,
            ask("1")
        );
        assert_eq!(
            ev(json!({"kind":"step_stuck","step":"1","reason":"r"})).event,
            stuck("1")
        );
        assert_eq!(
            ev(json!({"kind":"stop","reported":true,"nudged":false,"blocked":true})).event,
            SessionEvent::Stop {
                reported: true,
                nudged: false,
                blocked: true
            }
        );
        assert_eq!(
            ev(json!({"kind":"api_error","error":{"raw":"x"}})).event,
            SessionEvent::ApiError {
                error: json!({"raw":"x"})
            }
        );
        assert_eq!(
            ev(json!({"kind":"handed_back"})).event,
            SessionEvent::HandedBack
        );
    }

    #[test]
    fn rejects_bad_lines_naming_the_field_only() {
        let secret = "SECRET-SUMMARY";
        let bad = |v: Value| parse_line(&v.to_string()).unwrap_err();
        assert_eq!(bad(step_done_line(json!({"v":2}))), "v is not 1");
        for u in ["https://a\nb", "http://a"] {
            assert_eq!(
                bad(step_done_line(json!({"pr_url":u}))),
                "pr_url is not a one-line https URL"
            );
        }
        for s in ["x", "0", "07", "1234567", "1a", ""] {
            assert_eq!(
                bad(step_done_line(json!({"step":s}))),
                "step is not a step ID"
            );
        }
        assert_eq!(
            bad(step_done_line(json!({"at":"yesterday"}))),
            "at is not a timestamp"
        );
        let malformed = "event has a missing or bad field";
        assert_eq!(bad(step_done_line(json!({"result":secret}))), malformed);
        assert_eq!(bad(step_done_line(json!({"kind":secret}))), malformed);
        let huge = step_done_line(json!({"summary":"a".repeat(EVENT_LINE_MAX)})).to_string();
        assert_eq!(parse_line(&huge).unwrap_err(), "line is too long");
        assert_eq!(
            parse_line(&format!("{{{secret}")).unwrap_err(),
            "line is not JSON"
        );
        let bad_id = json!({"v":1,"at":"2026-11-26T10:00:00Z","kind":"session_start","session_id":secret,"transcript":"t","source":"s"});
        assert_eq!(bad(bad_id), "session_id is not a UUID");
        // A line whose only fault is elsewhere never echoes the summary.
        assert!(!bad(step_done_line(json!({"step":"x"}))).contains(secret));
        assert!(!bad(step_done_line(json!({"v":2}))).contains(secret));
    }

    #[test]
    fn summary_and_reason_are_cleaned_and_bounded() {
        let long = |k: &str, f: &str, n: usize| {
            parse_line(&line(
                json!({"kind":k,"step":"1","result":"pass",f:"a".repeat(n)}),
            ))
        };
        assert_eq!(
            long("step_done", "summary", 2001).unwrap_err(),
            "summary is too long"
        );
        assert_eq!(
            long("step_stuck", "reason", 2001).unwrap_err(),
            "reason is too long"
        );
        assert_eq!(
            long("ask_owner", "question", 2001).unwrap_err(),
            "question is too long"
        );
        assert!(long("step_done", "summary", 2000).is_ok());
        match ev(
            json!({"kind":"step_done","step":"1","result":"pass","summary":"  a\nb\tc\u{7}d  "}),
        )
        .event
        {
            SessionEvent::StepDone { summary, .. } => assert_eq!(summary, "a b cd"),
            e => panic!("{e:?}"),
        }
        // Control characters count for nothing once cleaned.
        let padded = format!("{}{}", "a".repeat(2000), "\u{7}".repeat(50));
        assert!(
            parse_line(&line(
                json!({"kind":"step_done","step":"1","result":"pass","summary":padded})
            ))
            .is_ok()
        );
    }

    #[test]
    fn an_answer_of_4000_chars_parses_and_a_summary_of_2001_does_not() {
        let p = |n| {
            parse_line(&line(
                json!({"kind":"prompt","steering":false,"answer":true,"text":"a".repeat(n)}),
            ))
        };
        assert!(p(4000).is_ok());
        assert_eq!(p(4001).unwrap_err(), "text is too long");
        let s = parse_line(&line(
            json!({"kind":"step_done","step":"1","result":"pass","summary":"a".repeat(2001)}),
        ));
        assert_eq!(s.unwrap_err(), "summary is too long");
    }

    #[test]
    fn view_given_then_done_is_reported() {
        let v = view(vec![st(0, given("2")), st(1, done("2"))]);
        assert_eq!(
            v.reported("2"),
            Some(&Report::Done {
                step: "2".into(),
                result: Verdict::Pass,
                summary: "ok".into(),
                pr_url: None
            })
        );
        assert!(v.reported("3").is_none());
        let s = view(vec![st(0, given("2")), st(1, stuck("2"))]);
        assert!(matches!(s.reported("2"), Some(Report::Stuck { .. })));
    }

    #[test]
    fn view_report_for_another_step_is_ignored() {
        let v = view(vec![st(0, given("2")), st(1, done("3"))]);
        assert!(v.report.is_none());
        // The first report is held; a later one for the same step does not replace it.
        let v = view(vec![st(0, given("2")), st(1, done("2")), st(2, stuck("2"))]);
        assert!(matches!(v.report, Some(Report::Done { .. })));
        // A report before any step was given is ignored.
        assert!(view(vec![st(0, done("2"))]).report.is_none());
    }

    #[test]
    fn view_steering_windows_close_on_given_or_handed_back() {
        let v = view(vec![
            st(0, given("1")),
            st(5, steer()),
            st(6, steer()),
            st(10, given("2")),
        ]);
        assert_eq!(v.steer_windows, vec![(at(5), at(10))]);
        assert!(!v.steering && v.steering_since.is_none());
        let v = view(vec![
            st(0, given("1")),
            st(5, steer()),
            st(8, SessionEvent::HandedBack),
        ]);
        assert_eq!(v.steer_windows, vec![(at(5), at(8))]);
        assert!(!v.steering);
        assert!(
            view(vec![st(0, SessionEvent::HandedBack)])
                .steer_windows
                .is_empty()
        );
    }

    #[test]
    fn view_answer_clears_asked() {
        let mut v = view(vec![
            st(0, given("1")),
            st(1, ask("1")),
            st(2, stop(false, false)),
        ]);
        assert_eq!(v.asked, Some(("1".into(), "q?".into())));
        assert!(v.idle);
        v.apply(&st(3, answer()));
        assert!(v.asked.is_none());
        assert_eq!(v.answer.as_deref(), Some("yes"));
        assert!(!v.idle);
    }

    #[test]
    fn view_ask_owner_sets_asked_only_for_the_given_step() {
        assert!(
            view(vec![st(0, given("1")), st(1, ask("2"))])
                .asked
                .is_none()
        );
        assert!(view(vec![st(0, ask("1"))]).asked.is_none());
        assert!(
            view(vec![st(0, given("1")), st(1, ask("1"))])
                .asked
                .is_some()
        );
    }

    #[test]
    fn view_given_clears_asked_and_answer() {
        let v = view(vec![
            st(0, given("1")),
            st(1, ask("1")),
            st(2, answer()),
            st(3, stop(false, true)),
            st(4, SessionEvent::ApiError { error: json!({}) }),
            st(5, ask("1")),
            st(6, given("2")),
        ]);
        assert!(v.asked.is_none() && v.answer.is_none());
        assert!(!v.idle && !v.nudged_stop && v.api_error.is_none() && v.report.is_none());
        assert_eq!(v.given.as_deref(), Some("2"));
    }

    #[test]
    fn view_nudged_stop_is_not_set_while_steering_or_asked() {
        assert!(view(vec![st(0, given("1")), st(1, stop(false, true))]).nudged_stop);
        assert!(!view(vec![st(0, given("1")), st(1, stop(true, true))]).nudged_stop);
        assert!(!view(vec![st(0, given("1")), st(1, stop(false, false))]).nudged_stop);
        assert!(
            !view(vec![
                st(0, given("1")),
                st(1, steer()),
                st(2, stop(false, true))
            ])
            .nudged_stop
        );
        assert!(
            !view(vec![
                st(0, given("1")),
                st(1, ask("1")),
                st(2, stop(false, true))
            ])
            .nudged_stop
        );
    }

    #[test]
    fn view_any_prompt_is_busy_until_the_next_unblocked_stop() {
        let next = SessionEvent::Prompt {
            steering: false,
            answer: false,
            text: None,
        };
        let mut v = view(vec![st(0, given("1")), st(1, stop(true, false))]);
        assert!(v.idle);
        v.apply(&st(2, next));
        assert!(!v.idle && !v.can_type());
        v.apply(&st(
            3,
            SessionEvent::Stop {
                reported: true,
                nudged: false,
                blocked: true,
            },
        ));
        assert!(!v.idle);
        v.apply(&st(4, stop(true, false)));
        assert!(v.idle);
    }

    #[test]
    fn step_ids_are_one_to_six_digits_without_a_leading_zero() {
        for s in ["1", "7", "12", "999999"] {
            assert!(
                parse_line(&step_done_line(json!({"step":s})).to_string()).is_ok(),
                "{s}"
            );
        }
    }

    #[test]
    fn view_blocked_stop_is_busy_not_idle() {
        let blocked = SessionEvent::Stop {
            reported: true,
            nudged: false,
            blocked: true,
        };
        let v = view(vec![st(0, given("1")), st(1, done("1")), st(2, blocked)]);
        assert!(!v.idle);
    }

    #[test]
    fn view_session_start_sets_id_and_transcript() {
        let v = view(vec![st(
            0,
            SessionEvent::SessionStart {
                session_id: SID.into(),
                transcript: "/t".into(),
                source: "clear".into(),
            },
        )]);
        assert_eq!(v.session_id.as_deref(), Some(SID));
        assert_eq!(v.transcript.as_deref(), Some("/t"));
    }

    #[test]
    fn view_can_type_only_when_idle_and_not_steering() {
        let mut v = view(vec![st(0, given("1"))]);
        assert!(!v.can_type());
        v.apply(&st(1, stop(true, false)));
        assert!(v.can_type());
        v.apply(&st(2, steer()));
        assert!(!v.can_type());
        v.apply(&st(3, stop(true, false)));
        assert!(!v.can_type());
        v.apply(&st(4, SessionEvent::HandedBack));
        assert!(v.can_type());
    }
}
