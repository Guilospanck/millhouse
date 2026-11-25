//! Messages typed to a running agent: the line written to its inbox file, the scan of
//! claude's output that tells which messages it has read, and the per-ticket state.

use std::fmt;

use serde::Serialize;

use crate::live::{ClaudeParser, Event};
pub use crate::live::{parse_relay, relay_text};
use crate::runner::ANSWER_MAX_CHARS;
use crate::runner_state::Queued;

/// One stream-json user line for `text`; always a single line.
pub fn user_line(text: &str) -> String {
    serde_json::json!({"type":"user","message":{"role":"user","content":text}}).to_string()
}

/// Appends `$2` and a newline to the inbox `$1`, which must exist. Text only travels as an argument.
pub const APPEND_SCRIPT: &str =
    r#"[ -f "$1" ] || { echo "no inbox" >&2; exit 3; }; printf '%s\n' "$2" >> "$1""#;

/// Prints the line count of the inbox `$1`.
pub const COUNT_SCRIPT: &str = r#"wc -l < "$1""#;

/// Counts replayed messages in claude output and notes a `result` after the last of them.
#[derive(Default)]
pub struct InboxScan {
    parser: ClaudeParser,
    replayed: u32,
    /// The outcome of a `result` seen after the last replay.
    result: Option<String>,
}

impl InboxScan {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn feed(&mut self, chunk: &str) {
        for event in self.parser.feed(chunk) {
            match event {
                Event::User { .. } => {
                    self.replayed += 1;
                    self.result = None;
                }
                Event::End { outcome, .. } => self.result = Some(outcome),
                _ => {}
            }
        }
    }

    pub fn replayed(&self) -> u32 {
        self.replayed
    }

    /// Whether a result came after the last replay.
    pub fn result_came(&self) -> bool {
        self.result.is_some()
    }

    /// `Some(ok)` when a result came after the last replay and every written message was replayed.
    pub fn ended(&self, written: u32) -> Option<bool> {
        let outcome = self.result.as_ref()?;
        (self.replayed >= written).then(|| outcome == "success")
    }
}

/// The inbox of one running agent step.
pub struct Inbox {
    pub sandbox: String,
    pub path: String,
    pub step: String,
    written: u32,
    replayed: u32,
    accepting: bool,
    closing: bool,
    /// Each message written, with the sub-agent it is for.
    sent: Vec<(String, Option<String>)>,
    /// Queued messages written to this inbox, whether or not they are off the queue yet.
    flushed: Vec<Queued>,
    /// Queued messages whose failed flush was logged.
    noted: Vec<Queued>,
}

impl Inbox {
    pub fn new(sandbox: String, path: String, step: String, written: u32) -> Self {
        Self {
            sandbox,
            path,
            step,
            written,
            replayed: 0,
            accepting: false,
            closing: false,
            sent: Vec::new(),
            flushed: Vec::new(),
            noted: Vec::new(),
        }
    }

    /// Whether a message can go into the inbox now: once the step's prompt replay is
    /// seen ([`Inbox::accept`]) and while its end is not decided. Otherwise the caller
    /// queues the message for what comes next.
    pub fn admit(&self) -> bool {
        self.accepting && !self.closing
    }

    /// How many lines the inbox holds as far as the runner knows, the prompt included.
    pub fn written(&self) -> u32 {
        self.written
    }

    /// Notes a message written to the inbox: the owner's `text`, for sub-agent `target`.
    pub fn wrote(&mut self, text: String, target: Option<String>) {
        self.written += 1;
        self.sent.push((text, target));
    }

    /// Whether queued message `q` was written to this inbox already.
    pub fn flushed(&self, q: &Queued) -> bool {
        self.flushed.contains(q)
    }

    /// Notes queued message `q` as written to this inbox, so it is never written again.
    pub fn flush_wrote(&mut self, q: Queued) {
        self.wrote(q.text.clone(), q.target.clone());
        self.flushed.push(q);
    }

    /// True the first time it is asked for `q`: a failure about it is logged once a step.
    pub fn first_note(&mut self, q: &Queued) -> bool {
        let first = !self.noted.contains(q);
        if first {
            self.noted.push(q.clone());
        }
        first
    }

    /// Notes what `scan` saw replayed; the inbox accepts messages from the first replay
    /// (the prompt's) on. Returns whether it [admits](Inbox::admit) one now.
    pub fn accept(&mut self, scan: &InboxScan) -> bool {
        self.replayed = scan.replayed();
        if self.replayed >= 1 {
            self.accepting = true;
        }
        self.admit()
    }

    pub fn seen(&mut self, scan: &InboxScan) -> Option<bool> {
        self.replayed = scan.replayed();
        let ended = scan.ended(self.written);
        if ended.is_some() {
            self.closing = true;
        }
        ended
    }

    /// The step's end by `scan`'s result when the inbox holds `lines` lines (counted
    /// under this inbox's lock) and claude replayed them all: then messages counted as
    /// written beyond those never landed, and none is left to wait for. They stay unread.
    pub fn recounted(&mut self, scan: &InboxScan, lines: u32) -> Option<bool> {
        let outcome = scan.result.as_ref()?;
        if lines > scan.replayed() {
            return None;
        }
        self.replayed = scan.replayed();
        self.closing = true;
        Some(outcome == "success")
    }

    /// Stops admitting; returns how many messages claude never read and the texts known of them.
    pub fn close(&mut self) -> (u32, Vec<String>) {
        self.closing = true;
        let unread = self.written.saturating_sub(self.replayed);
        let take = (unread as usize).min(self.sent.len());
        let texts = self.sent[self.sent.len() - take..]
            .iter()
            .map(|(t, _)| t.clone())
            .collect();
        (unread, texts)
    }
}

/// Where a message the owner sent went.
#[derive(Serialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Sent {
    /// Into the running Claude step.
    Sent,
    /// Queued for the next Claude step, or the follow-up that comes next.
    Queued,
    /// It started a follow-up run or a quick turn.
    Started,
}

#[derive(Debug, Clone, PartialEq)]
pub enum MessageError {
    Empty,
    TooLong,
    BadAgent,
    NeedsYou,
    NoSession,
    Done,
    Unsent(String),
    /// osh's reply to the append was lost and the inbox could not be counted; the message
    /// is waited for as if written.
    MaybeUnsent(String),
    Store(String),
}

impl fmt::Display for MessageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => write!(f, "the message is empty"),
            Self::TooLong => write!(f, "a message is at most {ANSWER_MAX_CHARS} characters"),
            Self::BadAgent => write!(f, "the sub-agent id is not valid"),
            Self::NeedsYou => write!(f, "the agent waits for your answer; use the answer box"),
            Self::NoSession => write!(f, "no agent has worked on this ticket yet; queue it"),
            Self::Done => write!(f, "the ticket is done; its worktree is gone"),
            Self::Unsent(e) => write!(f, "the message was not sent: {e}"),
            Self::MaybeUnsent(e) => write!(f, "the message may not have been sent: {e}"),
            Self::Store(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for MessageError {}

#[cfg(test)]
mod tests {
    use super::*;

    fn replay(t: &str) -> String {
        format!(
            "{}\n",
            serde_json::json!({"type":"user","isReplay":true,"message":{"role":"user","content":t}})
        )
    }

    fn result(sub: &str) -> String {
        format!(
            "{}\n",
            serde_json::json!({"type":"result","subtype":sub,"is_error":false})
        )
    }

    fn scan(parts: &[String]) -> InboxScan {
        let mut s = InboxScan::new();
        for p in parts {
            s.feed(p);
        }
        s
    }

    #[test]
    fn user_line_is_one_json_line_for_any_text() {
        for text in [
            "a\nb".to_string(),
            "\"q\" $(rm -rf /) `x`".to_string(),
            "\u{7}bell".to_string(),
            "é".repeat(4000),
        ] {
            let line = user_line(&text);
            assert!(!line.contains('\n'));
            let v: serde_json::Value = serde_json::from_str(&line).unwrap();
            assert_eq!(v["type"], "user");
            assert_eq!(v["message"]["content"], text.as_str());
        }
    }

    #[test]
    fn the_append_script_passes_text_only_as_an_argument() {
        let dir = tempfile::tempdir().unwrap();
        let inbox = dir.path().join("inbox.jsonl");
        let pwned = dir.path().join("pwned");
        let line = format!("$(touch {})", pwned.display());
        let run = |inbox: &std::path::Path| {
            std::process::Command::new("sh")
                .args(["-c", APPEND_SCRIPT, "sh"])
                .arg(inbox)
                .arg(&line)
                .output()
                .unwrap()
        };
        let missing = run(&inbox);
        assert_eq!(missing.status.code(), Some(3));
        assert!(!inbox.exists());
        std::fs::write(&inbox, "").unwrap();
        assert!(run(&inbox).status.success());
        assert_eq!(
            std::fs::read_to_string(&inbox).unwrap(),
            format!("{line}\n")
        );
        assert!(!pwned.exists());
    }

    #[test]
    fn a_result_after_every_replay_ends() {
        let s = scan(&[replay("p"), replay("m"), result("success")]);
        assert_eq!(s.ended(2), Some(true));
        assert_eq!(s.ended(3), None);
    }

    #[test]
    fn a_replay_after_the_result_keeps_it_running() {
        let mut s = scan(&[replay("p"), result("success"), replay("m")]);
        assert_eq!(s.ended(2), None);
        s.feed(&result("error_max_turns"));
        assert_eq!(s.ended(2), Some(false));
    }

    #[test]
    fn a_result_split_across_feeds_counts_once() {
        let all = [replay("p"), result("success")].concat();
        let mut s = InboxScan::new();
        for b in all.as_bytes().chunks(1) {
            s.feed(std::str::from_utf8(b).unwrap());
        }
        assert_eq!(s.replayed(), 1);
        assert_eq!(s.ended(1), Some(true));
    }

    #[test]
    fn a_replay_with_no_text_left_is_counted() {
        let s = scan(&[replay("p"), replay("\u{1b}\u{7}"), result("success")]);
        assert_eq!(s.replayed(), 2);
        assert_eq!(s.ended(2), Some(true));
    }

    #[test]
    fn a_recount_no_higher_than_the_replays_ends_after_a_result() {
        // A message counted as written whose line never landed in the inbox.
        let mut ib = Inbox::new("s".into(), "p".into(), "step".into(), 1);
        ib.wrote("lost".into(), None);
        let s = scan(&[replay("p"), result("success")]);
        assert!(ib.accept(&s));
        assert_eq!(ib.seen(&s), None);
        assert_eq!(ib.recounted(&s, 2), None);
        assert!(ib.admit());
        assert_eq!(ib.recounted(&s, 1), Some(true));
        assert!(!ib.admit());
        assert_eq!(ib.close(), (1, vec!["lost".to_string()]));
        // No result yet: a recount never ends the step.
        let mut ib = Inbox::new("s".into(), "p".into(), "step".into(), 2);
        assert_eq!(ib.recounted(&scan(&[replay("p")]), 1), None);
        // A replay after the result: no longer waiting on that result.
        let mut ib = Inbox::new("s".into(), "p".into(), "step".into(), 3);
        let s = scan(&[replay("p"), result("success"), replay("m")]);
        assert!(!s.result_came());
        assert_eq!(ib.recounted(&s, 1), None);
    }

    #[test]
    fn an_inbox_admits_only_while_accepting_and_open() {
        let mut ib = Inbox::new("s".into(), "p".into(), "step".into(), 0);
        assert!(!ib.admit());
        // `seen` alone does not open it: `accept` does, once the prompt is replayed.
        assert_eq!(ib.seen(&scan(&[replay("p")])), None);
        assert!(!ib.admit());
        assert!(ib.accept(&scan(&[replay("p")])));
        assert!(ib.admit());
        let done = scan(&[replay("p"), result("success")]);
        assert_eq!(ib.seen(&done), Some(true));
        assert!(!ib.admit());
    }

    #[test]
    fn accept_opens_only_after_the_first_replay() {
        let mut ib = Inbox::new("s".into(), "p".into(), "step".into(), 1);
        assert!(!ib.accept(&scan(&[])));
        assert!(!ib.admit());
        assert!(ib.accept(&scan(&[replay("p")])));
        assert!(ib.admit());
        // `seen` keeps deciding the end; a decided end stops accepting.
        let done = scan(&[replay("p"), result("success")]);
        assert!(ib.accept(&done));
        assert_eq!(ib.seen(&done), Some(true));
        assert!(!ib.accept(&done));
        assert!(!ib.admit());
    }

    #[test]
    fn close_names_the_unread_messages() {
        let mut ib = Inbox::new("s".into(), "p".into(), "step".into(), 1);
        ib.wrote("a".into(), None);
        ib.wrote("b".into(), None);
        ib.seen(&scan(&[replay("p"), replay("a")]));
        assert_eq!(ib.close(), (1, vec!["b".to_string()]));

        let mut ib = Inbox::new("s".into(), "p".into(), "step".into(), 3);
        ib.seen(&scan(&[replay("p")]));
        assert_eq!(ib.close(), (2, vec![]));
    }

    #[test]
    fn errors_read_as_specified() {
        assert_eq!(
            MessageError::TooLong.to_string(),
            "a message is at most 4000 characters"
        );
        assert_eq!(
            MessageError::NoSession.to_string(),
            "no agent has worked on this ticket yet; queue it"
        );
        assert_eq!(
            MessageError::Done.to_string(),
            "the ticket is done; its worktree is gone"
        );
        assert_eq!(
            MessageError::BadAgent.to_string(),
            "the sub-agent id is not valid"
        );
        assert_eq!(
            MessageError::Unsent("x".into()).to_string(),
            "the message was not sent: x"
        );
        assert_eq!(
            MessageError::MaybeUnsent("x".into()).to_string(),
            "the message may not have been sent: x"
        );
    }
}
