//! Claude login errors and the agents' token check: `claude -p` run in a sandbox, its
//! output classified as `ok`, `bad` (a login error) or `unknown` (anything else). No token
//! value is ever read here: the sandbox only holds osh's placeholder, and the check only
//! tests that the variable is set.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use time::OffsetDateTime;

/// The osh provider profile of the agents' Claude login, and the provider name a context
/// lists for it (only this name counts: `sandbox_options` gives no profile for an existing
/// provider).
pub const CLAUDE_PROVIDER: &str = "claude-code";

/// The health of a provider's token, as the last check found it.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum TokenState {
    Ok,
    Bad,
    #[default]
    Unknown,
}

/// A provider's token health: the state, when it was found and why.
#[derive(Serialize, Clone, Debug, PartialEq, Default)]
pub struct TokenHealth {
    pub state: TokenState,
    /// `None` while no check has finished.
    #[serde(with = "time::serde::rfc3339::option")]
    pub checked_at: Option<OffsetDateTime>,
    pub reason: String,
    /// Whether the clients warn of it (the bottom line and the toast): set from `bad` until
    /// the state is `ok` again, so an `unknown` result after a `bad` one still warns.
    /// `RunnerStatus::set_claude_token` keeps it; what a check builds leaves it false.
    pub warn: bool,
}

impl TokenHealth {
    pub fn unknown(reason: &str) -> TokenHealth {
        TokenHealth {
            state: TokenState::Unknown,
            checked_at: Some(OffsetDateTime::now_utc()),
            reason: reason.to_string(),
            warn: false,
        }
    }
}

/// A pasted Claude token on its way to osh: shown as `Pasted(..)` in `Debug`, zeroed when
/// dropped. Only the pre-check's pipe ([`crate::claude_precheck`]) and `osh mcp provider
/// update`'s stdin ever get its text.
#[derive(Deserialize)]
#[serde(transparent)]
pub struct Pasted(String);

impl Pasted {
    pub fn new(s: String) -> Pasted {
        Pasted(s)
    }
    /// The text, for the one call that sends it.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl Clone for Pasted {
    fn clone(&self) -> Pasted {
        Pasted(self.0.clone())
    }
}

impl std::fmt::Debug for Pasted {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Pasted(..)")
    }
}

impl Drop for Pasted {
    fn drop(&mut self) {
        let mut bytes = std::mem::take(&mut self.0).into_bytes();
        bytes.fill(0);
        std::hint::black_box(&bytes);
    }
}

/// A token as copied off a screen: whitespace (a wrapped row brings a line break or
/// padding) and box-drawing characters (U+2500 to U+257F, a frame's `│`) dropped, since
/// a token has neither. The input is bounded by the route's body limit.
pub fn clean_token(t: &str) -> String {
    t.chars()
        .filter(|c| !c.is_whitespace() && !('\u{2500}'..='\u{257F}').contains(c))
        .collect()
}

/// The most bytes a pasted token may have.
pub const MAX_PASTED: usize = 512;

/// The pasted token, trimmed, when it can be one: not empty, no whitespace inside, at
/// most [`MAX_PASTED`] bytes. The refusal never holds the text.
pub fn check_pasted(t: &str) -> Result<&str, TokenStoreError> {
    let t = t.trim();
    let why = if t.is_empty() {
        "paste the token first"
    } else if t.len() > MAX_PASTED {
        "that is too long for a token"
    } else if t.chars().any(char::is_whitespace) {
        "a token has no spaces or line breaks inside"
    } else {
        return Ok(t);
    };
    Err(TokenStoreError::Invalid(why.into()))
}

/// Why a pasted token was not stored. No text here holds the token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TokenStoreError {
    /// The text cannot be a token.
    Invalid(String),
    /// The provider is not one a context names, or osh does not have it.
    Unknown(String),
    /// osh could not be asked, or refused it (redacted).
    Failed(String),
    /// The pre-check found Claude refuses the token: nothing was stored.
    Refused(String),
    /// The pre-check could not tell (no `claude` here, offline, a timeout): nothing was
    /// stored; the owner may store it anyway.
    Unchecked(String),
}

impl std::fmt::Display for TokenStoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TokenStoreError::Invalid(s)
            | TokenStoreError::Unknown(s)
            | TokenStoreError::Failed(s)
            | TokenStoreError::Refused(s)
            | TokenStoreError::Unchecked(s) => f.write_str(s),
        }
    }
}

/// The most chars of output kept as a check's reason.
pub const REASON_CHARS: usize = 300;

/// What the check prints to stderr when the sandbox has no placeholder token: it was
/// made without the provider (osh never adds one to an existing sandbox).
pub const NO_PROVIDER_MARK: &str = "millhouse: no CLAUDE_CODE_OAUTH_TOKEN in this sandbox";
pub const NO_PROVIDER: &str = "this sandbox was made without the provider";

/// The check, run with `sh -c`: the placeholder is there (tested, never printed), then one
/// cheap request with no tools, no session file and JSON output. Not `--bare`, which skips
/// the OAuth login.
pub const SMOKE_SCRIPT: &str = r#"test -n "$CLAUDE_CODE_OAUTH_TOKEN" || { echo 'millhouse: no CLAUDE_CODE_OAUTH_TOKEN in this sandbox' >&2; exit 3; }
cd "$HOME" 2>/dev/null
exec claude -p 'reply with OK' --model haiku --tools '' --no-session-persistence --output-format json --strict-mcp-config --disable-slash-commands </dev/null"#;

/// The check's argv for `sandbox_exec`.
pub fn smoke_argv() -> Vec<String> {
    vec!["sh".into(), "-c".into(), SMOKE_SCRIPT.into()]
}

/// How long osh waits for the check, and the most it lets it run (both under millhouse's
/// osh call timeout).
pub const SMOKE_WAIT_SECS: u64 = 90;
pub const SMOKE_MAX_SECS: u64 = 110;

/// Error types (an `error` / `type` field, or claude's `api_error_type`) of a login error.
/// `authentication_failed` is the `error` of Claude Code's `StopFailure` hook.
const LOGIN_TYPES: &[&str] = &[
    "authentication_error",
    "authentication_failed",
    "oauth_token_expired",
];

/// Words of a login error, lower case. Recorded with a fake token (Claude Code 2.1.346):
/// `Failed to authenticate. API Error: 401 OAuth access token is invalid.` The text of an
/// expired setup token is not verified; HTTP 401 and `authentication_error` are the main
/// signals. A 403 is never one: OpenShell's policy proxy refuses with it too.
const LOGIN_TEXTS: &[&str] = &[
    "oauth token has expired",
    "oauth access token is invalid",
    "failed to authenticate",
    "invalid api key",
    "invalid x-api-key",
    "please run /login",
    "authentication failed",
];

fn login_text(s: &str) -> bool {
    let s = s.to_ascii_lowercase();
    LOGIN_TEXTS.iter().any(|t| s.contains(t))
}

fn is_status_key(k: &str) -> bool {
    matches!(
        k,
        "status"
            | "status_code"
            | "http_status"
            | "error_status"
            | "api_error_status"
            | "apiErrorStatus"
    )
}

fn is_type_key(k: &str) -> bool {
    matches!(
        k,
        "error" | "type" | "error_type" | "code" | "api_error_type" | "apiErrorType"
    )
}

fn walk(v: &Value, key: Option<&str>, depth: u8) -> bool {
    if depth > 6 {
        return false;
    }
    match v {
        Value::String(s) => {
            login_text(s)
                || (key.is_some_and(is_type_key) && LOGIN_TYPES.contains(&s.as_str()))
                || (key.is_some_and(is_status_key) && s.trim() == "401")
        }
        Value::Number(n) => key.is_some_and(is_status_key) && n.as_u64() == Some(401),
        Value::Array(a) => a.iter().any(|x| walk(x, key, depth + 1)),
        Value::Object(o) => o.iter().any(|(k, x)| walk(x, Some(k), depth + 1)),
        _ => false,
    }
}

/// True when the `StopFailure` hook input (`api_error`), a session line flagged
/// `isApiErrorMessage: true`, or a plain `text` shows a login error: HTTP 401, an
/// authentication error type, or the words of one. An unflagged session line (the model's
/// own text) never counts.
pub fn is_login_error(api_error: Option<&Value>, line: Option<&Value>, text: Option<&str>) -> bool {
    api_error.is_some_and(|v| walk(v, None, 0))
        || line.is_some_and(|l| {
            l.get("isApiErrorMessage").and_then(Value::as_bool) == Some(true) && walk(l, None, 0)
        })
        || text.is_some_and(login_text)
}

/// `s` with anything that looks like a token (`sk-ant-` and token chars) replaced.
pub fn redact(s: &str) -> String {
    const MARK: &str = "sk-ant-";
    let token_char = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '-';
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(at) = rest.find(MARK) {
        out.push_str(&rest[..at]);
        let after = &rest[at + MARK.len()..];
        let n = after.find(|c: char| !token_char(c)).unwrap_or(after.len());
        if n == 0 {
            out.push_str(MARK);
        } else {
            out.push_str("[redacted]");
        }
        rest = &after[n..];
    }
    out.push_str(rest);
    out
}

/// A check's reason: redacted, trimmed, cut to `REASON_CHARS`.
pub fn reason_of(s: &str) -> String {
    redact(s.trim()).chars().take(REASON_CHARS).collect()
}

/// Classify the check's output (exit code, stdout, stderr). Only claude's JSON decides:
/// `ok` when it is no error and its result says OK, `bad` when it is a login error,
/// `unknown` for anything else (no JSON, a usage limit, a network error).
pub fn classify(exit_code: i64, stdout: &str, stderr: &str) -> (TokenState, String) {
    if stderr.contains(NO_PROVIDER_MARK) {
        return (TokenState::Unknown, NO_PROVIDER.to_string());
    }
    let json = std::iter::once(stdout.trim())
        .chain(stdout.lines().rev().map(str::trim))
        .filter(|l| l.starts_with('{'))
        .find_map(|l| {
            serde_json::from_str::<Value>(l)
                .ok()
                .filter(Value::is_object)
        });
    let Some(v) = json else {
        let text = format!("{}\n{}", stdout.trim(), stderr.trim());
        let text = text.trim();
        return if text.is_empty() {
            (
                TokenState::Unknown,
                format!("claude exited {exit_code} with no output"),
            )
        } else {
            (TokenState::Unknown, reason_of(text))
        };
    };
    let result = v["result"].as_str().unwrap_or_default();
    let shown = if result.trim().is_empty() {
        v.to_string()
    } else {
        result.to_string()
    };
    match v["is_error"].as_bool() {
        Some(false) if result.contains("OK") => (TokenState::Ok, reason_of(result)),
        Some(true) if is_login_error(Some(&v), None, None) => (TokenState::Bad, reason_of(&shown)),
        _ => (TokenState::Unknown, reason_of(&shown)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn fixture(name: &str) -> String {
        let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/session")
            .join(name);
        std::fs::read_to_string(p).unwrap()
    }

    #[test]
    fn recorded_bad_token_output_is_a_login_error() {
        let v: Value = serde_json::from_str(&fixture("claude-p-bad-token.json")).unwrap();
        assert!(is_login_error(Some(&v), None, None));
        let text = fixture("claude-p-bad-token.txt");
        assert!(is_login_error(None, None, Some(&text)));
    }

    #[test]
    fn login_error_shapes() {
        assert!(is_login_error(
            Some(&json!({"error":"authentication_error"})),
            None,
            None
        ));
        assert!(is_login_error(
            Some(&json!({"error":"oauth_token_expired"})),
            None,
            None
        ));
        assert!(is_login_error(
            Some(&json!({"error":"x","status":401})),
            None,
            None
        ));
        assert!(is_login_error(
            Some(&json!({"error":{"status":"401"}})),
            None,
            None
        ));
        assert!(is_login_error(
            Some(&json!({"raw":"OAuth token has expired. Please obtain a new token"})),
            None,
            None
        ));
        assert!(is_login_error(
            None,
            None,
            Some("Invalid API key · Please run /login")
        ));
        assert!(is_login_error(None, None, Some("invalid x-api-key")));
        // A flagged session line counts; the model's own words do not.
        let words = json!({"type":"assistant","message":{"content":[{"type":"text","text":"Please run /login"}]}});
        assert!(!is_login_error(None, Some(&words), None));
        let mut flagged = words.clone();
        flagged["isApiErrorMessage"] = json!(true);
        assert!(is_login_error(None, Some(&flagged), None));
        let typed = json!({"type":"assistant","isApiErrorMessage":true,"apiErrorStatus":401,"message":{"content":[]}});
        assert!(is_login_error(None, Some(&typed), None));
    }

    #[test]
    fn the_stop_failure_hook_type_authentication_failed_is_one() {
        // The hook's own shape: no `last_assistant_message` (dropped when too long).
        let hook = json!({"hook_event_name": "StopFailure", "error": "authentication_failed"});
        assert!(is_login_error(Some(&hook), None, None));
    }

    #[test]
    fn usage_limits_network_errors_and_403_are_not_login_errors() {
        let failure: Value = serde_json::from_str(&fixture("hook-stop-failure.json")).unwrap();
        assert!(!is_login_error(Some(&failure), None, None));
        assert!(!is_login_error(
            Some(&json!({"error":"rate_limit","status":429})),
            None,
            None
        ));
        assert!(!is_login_error(
            Some(&json!({"raw":"Unable to connect to Anthropic services"})),
            None,
            None
        ));
        assert!(!is_login_error(
            Some(&json!({"error":"x","status":403})),
            None,
            None
        ));
        assert!(!is_login_error(
            Some(&json!({"error":"permission_error","status":"403"})),
            None,
            None
        ));
        assert!(!is_login_error(
            None,
            None,
            Some("connection reset by peer")
        ));
        assert!(!is_login_error(None, None, None));
        // A 401 under a key that is no status (a count, a line number) is not one.
        assert!(!is_login_error(
            Some(&json!({"error":"x","input_tokens":401})),
            None,
            None
        ));
    }

    #[test]
    fn classify_recorded_bad_token_json_as_bad() {
        let out = fixture("claude-p-bad-token.json");
        let (state, reason) = classify(1, &out, "");
        assert_eq!(state, TokenState::Bad);
        assert_eq!(
            reason,
            "Failed to authenticate. API Error: 401 OAuth access token is invalid."
        );
    }

    #[test]
    fn classify_ok_unknown_and_no_provider() {
        let ok = r#"{"type":"result","is_error":false,"result":"OK"}"#;
        assert_eq!(classify(0, ok, "").0, TokenState::Ok);
        // Not OK in the answer: unknown, not ok.
        let odd = r#"{"type":"result","is_error":false,"result":"hello"}"#;
        assert_eq!(classify(0, odd, "").0, TokenState::Unknown);
        // A usage limit is an error, not a login error.
        let limit = r#"{"type":"result","is_error":true,"api_error_status":429,"result":"You've hit your limit"}"#;
        assert_eq!(classify(1, limit, "").0, TokenState::Unknown);
        // Free text is never decisive, even a login one.
        let (s, r) = classify(1, &fixture("claude-p-bad-token.txt"), "");
        assert_eq!(s, TokenState::Unknown);
        assert!(r.contains("Failed to authenticate"), "{r}");
        let (s, r) = classify(1, "", "Unable to connect to Anthropic services");
        assert_eq!(
            (s, r.as_str()),
            (
                TokenState::Unknown,
                "Unable to connect to Anthropic services"
            )
        );
        let (s, r) = classify(3, "", NO_PROVIDER_MARK);
        assert_eq!((s, r.as_str()), (TokenState::Unknown, NO_PROVIDER));
        // A JSON line after other output still counts.
        let mixed = format!("warning: x\n{ok}\n");
        assert_eq!(classify(0, &mixed, "").0, TokenState::Ok);
        let (s, r) = classify(127, "", "");
        assert_eq!(s, TokenState::Unknown);
        assert!(r.contains("127"), "{r}");
    }

    #[test]
    fn reasons_are_redacted_and_cut() {
        let tok = format!("sk-ant-oat01-{}", "a".repeat(40));
        let out = format!(
            r#"{{"type":"result","is_error":true,"api_error_status":401,"result":"bad {tok} {}"}}"#,
            "x".repeat(400)
        );
        let (s, r) = classify(1, &out, "");
        assert_eq!(s, TokenState::Bad);
        assert!(!r.contains("sk-ant-oat01-aaaa"), "{r}");
        assert!(r.contains("[redacted]"), "{r}");
        assert_eq!(r.chars().count(), REASON_CHARS);
        assert_eq!(redact("a sk-ant-api03-Ab_9-z b"), "a [redacted] b");
        assert_eq!(redact("sk-ant- alone"), "sk-ant- alone");
    }

    #[test]
    fn the_check_tests_the_placeholder_without_printing_it() {
        let argv = smoke_argv();
        assert_eq!(&argv[..2], ["sh", "-c"]);
        assert!(SMOKE_SCRIPT.contains(r#"test -n "$CLAUDE_CODE_OAUTH_TOKEN""#));
        assert!(SMOKE_SCRIPT.contains(NO_PROVIDER_MARK));
        // The value itself is never echoed or expanded anywhere else.
        assert_eq!(SMOKE_SCRIPT.matches("$CLAUDE_CODE_OAUTH_TOKEN").count(), 1);
        for flag in [
            "-p",
            "--output-format json",
            "--no-session-persistence",
            "--tools ''",
        ] {
            assert!(SMOKE_SCRIPT.contains(flag), "{flag}");
        }
        assert!(!SMOKE_SCRIPT.contains("--bare"));
        const { assert!(SMOKE_WAIT_SECS < SMOKE_MAX_SECS) };
        assert!(SMOKE_MAX_SECS < crate::osh::CALL_TIMEOUT.as_secs());
    }

    #[test]
    fn a_pasted_token_is_checked_and_never_shown() {
        assert_eq!(check_pasted("  tok-test \n"), Ok("tok-test"));
        for bad in ["", " \n", "tok a", "tok\tb", &"a".repeat(MAX_PASTED + 1)] {
            let e = check_pasted(bad).unwrap_err();
            assert!(matches!(e, TokenStoreError::Invalid(_)), "{bad:?}");
            assert!(bad.trim().is_empty() || !e.to_string().contains(bad.trim()));
        }
        let p: Pasted = serde_json::from_str("\"tok-test\"").unwrap();
        assert_eq!(p.expose(), "tok-test");
        assert_eq!(format!("{p:?}"), "Pasted(..)");
    }

    #[test]
    fn a_copied_token_is_cleaned() {
        assert_eq!(clean_token("pot\nat o\u{2502} "), "potato");
    }

    #[test]
    fn health_serializes_state_time_and_reason() {
        let h = TokenHealth {
            state: TokenState::Bad,
            checked_at: Some(OffsetDateTime::UNIX_EPOCH),
            reason: "r".into(),
            warn: false,
        };
        assert_eq!(
            serde_json::to_value(&h).unwrap(),
            json!({"state":"bad","checked_at":"1970-01-01T00:00:00Z","reason":"r","warn":false})
        );
        assert_eq!(
            serde_json::to_value(TokenHealth::default()).unwrap()["checked_at"],
            Value::Null
        );
    }
}
