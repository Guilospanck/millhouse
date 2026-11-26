//! Price table, token usage tally from session-file lines, and the usage-limit test.
//!
//! Prices are dollars per million tokens, from the Anthropic pricing page
//! (platform.claude.com/docs/en/about-claude/pricing, checked 2026-11-26). Writes to the
//! 5-minute cache cost 1.25x input, writes to the 1-hour cache 2x, cache reads 0.1x on
//! most models (see `cache_read_mult` for the cheaper families).

use std::collections::{HashSet, VecDeque};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

/// Dollars per million tokens.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Price {
    pub input: f64,
    pub output: f64,
}

const fn p(input: f64, output: f64) -> Price {
    Price { input, output }
}

/// Price by model family prefix; the longest, most specific prefixes come first. An
/// unknown model is priced as Opus 4.5.
const TABLE: &[(&str, Price)] = &[
    ("claude-fable-5-2", p(8.0, 40.0)),
    ("claude-mythos-5-2", p(8.0, 40.0)),
    ("claude-fable-5", p(10.0, 50.0)),
    ("claude-mythos-5", p(10.0, 50.0)),
    ("claude-opus-5-5", p(4.0, 20.0)),
    ("claude-opus-5", p(5.0, 25.0)),
    ("claude-opus-4-0", p(15.0, 75.0)),
    ("claude-opus-4-1", p(15.0, 75.0)),
    ("claude-opus-4-2025", p(15.0, 75.0)),
    ("claude-opus-4-5", p(5.0, 25.0)),
    ("claude-opus-4-6", p(5.0, 25.0)),
    ("claude-opus-4-7", p(5.0, 25.0)),
    ("claude-opus-4-8", p(5.0, 25.0)),
    ("claude-sonnet-5", p(2.0, 10.0)),
    ("claude-sonnet-4", p(3.0, 15.0)),
    ("claude-haiku-5-5", p(0.1, 0.5)),
    ("claude-haiku-4", p(1.0, 5.0)),
];

const UNKNOWN: Price = p(5.0, 25.0);

pub fn price_of(model: &str) -> Price {
    if model == "claude-opus-4" {
        return p(15.0, 75.0);
    }
    TABLE
        .iter()
        .find(|(prefix, _)| model.starts_with(prefix))
        .map(|(_, pr)| *pr)
        .unwrap_or(UNKNOWN)
}

/// Cache reads cost this fraction of the input price: 0.025x on Fable/Mythos 5.1 and 5.2,
/// 0.05x on Opus 5.5 and Sonnet 5.5, 0.1x on every other model.
fn cache_read_mult(model: &str) -> f64 {
    const CHEAP: &[&str] = &[
        "claude-fable-5-1",
        "claude-fable-5-2",
        "claude-mythos-5-1",
        "claude-mythos-5-2",
    ];
    const HALF: &[&str] = &["claude-opus-5-5", "claude-sonnet-5-5"];
    if CHEAP.iter().any(|m| model.starts_with(m)) {
        0.025
    } else if HALF.iter().any(|m| model.starts_with(m)) {
        0.05
    } else {
        0.1
    }
}

/// Claude Haiku 5.5 charges 5x for a request whose prompt (all input tokens, cache
/// included) is over this many tokens.
const HAIKU_LONG_PROMPT: u64 = 100_000;
const SEEN_CAP: usize = 10_000;

#[derive(Default, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Tally {
    pub usd: f64,
    pub turns: u32,
    seen: VecDeque<String>,
    seen_set: HashSet<String>,
}

fn num(v: &Value, key: &str) -> u64 {
    v.get(key).and_then(Value::as_u64).unwrap_or(0)
}

impl Tally {
    /// Counts an `assistant` line's usage once per `message.id` (one API message spans
    /// several lines with the same id and the same usage). Lines stamped inside a `skip`
    /// window (owner steering) are not counted.
    pub fn add_line(&mut self, line: &str, skip: &[(OffsetDateTime, OffsetDateTime)]) {
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            return;
        };
        if v.get("type").and_then(Value::as_str) != Some("assistant") {
            return;
        }
        let Some(msg) = v.get("message") else { return };
        let (Some(id), Some(usage)) = (msg.get("id").and_then(Value::as_str), msg.get("usage"))
        else {
            return;
        };
        let model = msg.get("model").and_then(Value::as_str).unwrap_or("");
        if model == "<synthetic>" || self.seen_set.contains(id) {
            return;
        }
        if let Some(at) = v
            .get("timestamp")
            .and_then(Value::as_str)
            .and_then(|s| OffsetDateTime::parse(s, &Rfc3339).ok())
            && skip.iter().any(|(from, to)| at >= *from && at <= *to)
        {
            return;
        }

        let price = price_of(model);
        let (input, output) = (num(usage, "input_tokens"), num(usage, "output_tokens"));
        let read = num(usage, "cache_read_input_tokens");
        let (w5, w1) = match usage.get("cache_creation") {
            Some(cc) if cc.is_object() => (
                num(cc, "ephemeral_5m_input_tokens"),
                num(cc, "ephemeral_1h_input_tokens"),
            ),
            _ => (num(usage, "cache_creation_input_tokens"), 0),
        };
        let mut usd = input as f64 * price.input
            + output as f64 * price.output
            + w5 as f64 * 1.25 * price.input
            + w1 as f64 * 2.0 * price.input
            + read as f64 * cache_read_mult(model) * price.input;
        if model.starts_with("claude-haiku-5-5") && input + read + w5 + w1 > HAIKU_LONG_PROMPT {
            usd *= 5.0;
        }
        self.usd += usd / 1e6;
        self.turns = self.turns.saturating_add(1);
        self.seen.push_back(id.to_string());
        self.seen_set.insert(id.to_string());
        if self.seen.len() > SEEN_CAP
            && let Some(old) = self.seen.pop_front()
        {
            self.seen_set.remove(&old);
        }
    }
}

/// Error types (the `error` field of StopFailure or of an error line) that mean the plan's
/// usage or rate limit was reached. Claude Code 2.1.332 has only been seen to write
/// `model_not_found` (a fixture), so the exact usage-limit wording is unverified; this
/// matches the documented types, HTTP status 429, and the wording "usage limit" or
/// "hit your ... limit".
const LIMIT_TYPES: &[&str] = &["rate_limit", "rate_limit_error", "usage_limit_reached"];

fn limit_text(s: &str) -> bool {
    let s = s.to_ascii_lowercase();
    s.contains("usage limit") || (s.contains("hit your") && s.contains("limit"))
}

fn walk(v: &Value, key: Option<&str>, depth: u8) -> bool {
    if depth > 6 {
        return false;
    }
    match v {
        Value::String(s) => {
            limit_text(s)
                || (matches!(key, Some("error" | "type" | "error_type" | "code"))
                    && LIMIT_TYPES.contains(&s.as_str()))
                || (key.is_some_and(is_status_key) && s.trim() == "429")
        }
        Value::Number(n) => key.is_some_and(is_status_key) && n.as_u64() == Some(429),
        Value::Array(a) => a.iter().any(|x| walk(x, key, depth + 1)),
        Value::Object(o) => o.iter().any(|(k, x)| walk(x, Some(k), depth + 1)),
        _ => false,
    }
}

fn is_status_key(k: &str) -> bool {
    matches!(k, "status" | "status_code" | "http_status" | "error_status")
}

/// True when the `StopFailure` hook input (`api_error`, the parsed object or the
/// `{"raw": ...}` fallback) or a session line flagged `isApiErrorMessage: true` shows a
/// usage or rate limit. Text of a model-written message never counts: an unflagged line
/// is ignored, and `model_not_found` is not a limit.
pub fn is_usage_limit(api_error: Option<&Value>, line: Option<&Value>) -> bool {
    if api_error.is_some_and(|v| walk(v, None, 0)) {
        return true;
    }
    line.is_some_and(|l| {
        l.get("isApiErrorMessage").and_then(Value::as_bool) == Some(true) && walk(l, None, 0)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::path::PathBuf;
    use time::format_description::well_known::Rfc3339;

    fn fixture(name: &str) -> String {
        let p = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/session")
            .join(name);
        std::fs::read_to_string(p).unwrap()
    }

    fn at(s: &str) -> OffsetDateTime {
        OffsetDateTime::parse(s, &Rfc3339).unwrap()
    }

    fn assistant(id: &str, ts: &str, model: &str, input: u64, output: u64) -> String {
        json!({"type":"assistant","timestamp":ts,"message":{"id":id,"model":model,
            "usage":{"input_tokens":input,"output_tokens":output}}})
        .to_string()
    }

    #[test]
    fn prices_by_family_and_unknown_is_opus() {
        let p = |m: &str| {
            let p = price_of(m);
            (p.input, p.output)
        };
        assert_eq!(p("claude-sonnet-4-6"), (3.0, 15.0));
        assert_eq!(p("claude-opus-4-1-20250805"), (15.0, 75.0));
        assert_eq!(p("claude-opus-4-20250514"), (15.0, 75.0));
        assert_eq!(p("claude-opus-4-0"), (15.0, 75.0));
        assert_eq!(p("claude-opus-4-5"), (5.0, 25.0));
        assert_eq!(p("claude-opus-4-8"), (5.0, 25.0));
        assert_eq!(p("claude-opus-5"), (5.0, 25.0));
        assert_eq!(p("claude-opus-5-5"), (4.0, 20.0));
        assert_eq!(p("claude-sonnet-5"), (2.0, 10.0));
        assert_eq!(p("claude-sonnet-5-5"), (2.0, 10.0));
        assert_eq!(p("claude-haiku-4-5-20251001"), (1.0, 5.0));
        assert_eq!(p("claude-haiku-5-5"), (0.1, 0.5));
        assert_eq!(p("claude-fable-5"), (10.0, 50.0));
        assert_eq!(p("claude-fable-5-1"), (10.0, 50.0));
        assert_eq!(p("claude-fable-5-2"), (8.0, 40.0));
        assert_eq!(p("mystery"), (5.0, 25.0));
    }

    #[test]
    fn usage_counts_each_message_once() {
        let mut t = Tally::default();
        let mut once = Tally::default();
        let mut seen_first = false;
        for line in fixture("session-2.1.332.jsonl").lines() {
            t.add_line(line, &[]);
            if !seen_first && line.contains("msg_011ChRYreZ6HALrdUzL4uRzU") {
                once.add_line(line, &[]);
                seen_first = true;
            }
        }
        assert_eq!(
            t.turns, 6,
            "six distinct message ids; the first spans two lines"
        );
        // First message alone: sonnet-5-5 is 2/10, cache read 0.05x, 1h write 2x.
        let first = (2.0 * 2.0 + 273.0 * 10.0 + 9298.0 * 2.0 * 2.0 + 34315.0 * 0.05 * 2.0) / 1e6;
        assert!((once.usd - first).abs() < 1e-9, "{} vs {first}", once.usd);
        assert_eq!(once.turns, 1);
        // Feeding the same line again changes nothing.
        let before = t.clone();
        for line in fixture("session-2.1.332.jsonl").lines() {
            t.add_line(line, &[]);
        }
        assert_eq!(t, before);
    }

    #[test]
    fn cache_creation_fallback_and_breakdown() {
        let mut t = Tally::default();
        let line = json!({"type":"assistant","message":{"id":"a","model":"claude-sonnet-4-6",
            "usage":{"input_tokens":0,"output_tokens":0,"cache_creation_input_tokens":1_000_000}}});
        t.add_line(&line.to_string(), &[]);
        assert!((t.usd - 3.75).abs() < 1e-9);
        let mut t = Tally::default();
        let line = json!({"type":"assistant","message":{"id":"a","model":"claude-sonnet-4-6",
            "usage":{"input_tokens":0,"output_tokens":0,"cache_creation_input_tokens":2_000_000,
            "cache_read_input_tokens":1_000_000,
            "cache_creation":{"ephemeral_5m_input_tokens":1_000_000,"ephemeral_1h_input_tokens":1_000_000}}}});
        t.add_line(&line.to_string(), &[]);
        assert!((t.usd - (3.75 + 6.0 + 0.3)).abs() < 1e-9, "{}", t.usd);
    }

    #[test]
    fn haiku_5_5_long_prompt_is_priced_higher() {
        let mut t = Tally::default();
        t.add_line(
            &assistant(
                "a",
                "2026-01-01T00:00:00Z",
                "claude-haiku-5-5",
                1_000_000,
                0,
            ),
            &[],
        );
        assert!((t.usd - 0.5).abs() < 1e-9, "{}", t.usd);
        let mut t = Tally::default();
        t.add_line(
            &assistant("a", "2026-01-01T00:00:00Z", "claude-haiku-5-5", 100_000, 0),
            &[],
        );
        assert!((t.usd - 0.01).abs() < 1e-9, "{}", t.usd);
    }

    #[test]
    fn usage_skips_steering_windows() {
        let skip = [(at("2026-01-01T10:00:00Z"), at("2026-01-01T11:00:00Z"))];
        let mut t = Tally::default();
        t.add_line(
            &assistant(
                "in",
                "2026-01-01T10:30:00.500Z",
                "claude-opus-4-5",
                1_000_000,
                0,
            ),
            &skip,
        );
        assert_eq!((t.usd, t.turns), (0.0, 0));
        t.add_line(
            &assistant(
                "out",
                "2026-01-01T11:00:01Z",
                "claude-opus-4-5",
                1_000_000,
                0,
            ),
            &skip,
        );
        assert_eq!(t.turns, 1);
        assert!((t.usd - 5.0).abs() < 1e-9);
    }

    #[test]
    fn non_assistant_garbage_and_synthetic_lines_are_ignored() {
        let mut t = Tally::default();
        t.add_line("not json", &[]);
        t.add_line(r#"{"type":"user","message":{"id":"x"}}"#, &[]);
        for line in fixture("session-api-error-2.1.332.jsonl").lines() {
            t.add_line(line, &[]);
        }
        assert_eq!((t.usd, t.turns), (0.0, 0));
    }

    #[test]
    fn seen_is_capped() {
        let mut t = Tally::default();
        for i in 0..10_005 {
            t.add_line(
                &assistant(
                    &format!("m{i}"),
                    "2026-01-01T00:00:00Z",
                    "claude-opus-4-5",
                    1,
                    0,
                ),
                &[],
            );
        }
        assert_eq!(t.turns, 10_005);
        assert_eq!(t.seen.len(), 10_000);
        assert_eq!(t.seen_set.len(), 10_000);
        // An id still in the window is not recounted; the oldest was dropped.
        t.add_line(
            &assistant("m10004", "2026-01-01T00:00:00Z", "claude-opus-4-5", 1, 0),
            &[],
        );
        assert_eq!(t.turns, 10_005);
        t.add_line(
            &assistant("m0", "2026-01-01T00:00:00Z", "claude-opus-4-5", 1, 0),
            &[],
        );
        assert_eq!(t.turns, 10_006);
    }

    #[test]
    fn usage_limit_from_stop_failure_or_error_line_only() {
        // Real captured model_not_found is not a usage limit (either source).
        let failure: Value = serde_json::from_str(&fixture("hook-stop-failure.json")).unwrap();
        assert!(!is_usage_limit(Some(&failure), None));
        let err_line = fixture("session-api-error-2.1.332.jsonl")
            .lines()
            .map(|l| serde_json::from_str::<Value>(l).unwrap())
            .find(|v| v["isApiErrorMessage"] == true)
            .unwrap();
        assert!(!is_usage_limit(None, Some(&err_line)));
        assert!(!is_usage_limit(None, None));

        // StopFailure shapes.
        assert!(is_usage_limit(Some(&json!({"error":"rate_limit"})), None));
        assert!(is_usage_limit(
            Some(&json!({"error":"usage_limit_reached"})),
            None
        ));
        assert!(is_usage_limit(
            Some(&json!({"error":"unknown","status":429})),
            None
        ));
        assert!(is_usage_limit(
            Some(&json!({"error":{"type":"rate_limit_error","status":"429"}})),
            None
        ));
        assert!(is_usage_limit(
            Some(&json!({"error":"x","last_assistant_message":"You've hit your session limit"})),
            None
        ));
        assert!(is_usage_limit(
            Some(&json!({"raw":"Claude Usage Limit reached"})),
            None
        ));
        assert!(!is_usage_limit(
            Some(&json!({"raw":"connection reset"})),
            None
        ));
        assert!(!is_usage_limit(
            Some(&json!({"error":"server_error","status":500})),
            None
        ));

        // Session lines: only isApiErrorMessage counts.
        let text = json!({"type":"assistant","message":{"content":[{"type":"text","text":"you hit your limit"}]}});
        assert!(!is_usage_limit(None, Some(&text)));
        let mut flagged = text.clone();
        flagged["isApiErrorMessage"] = json!(true);
        assert!(is_usage_limit(None, Some(&flagged)));
        let typed = json!({"type":"assistant","isApiErrorMessage":true,"error":"rate_limit","message":{"content":[]}});
        assert!(is_usage_limit(None, Some(&typed)));
        let not_found = json!({"type":"assistant","isApiErrorMessage":true,"error":"model_not_found","message":{"content":[]}});
        assert!(!is_usage_limit(None, Some(&not_found)));
    }
}
