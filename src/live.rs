//! Turn the output of a job into millhouse's own small event type.
//!
//! The parsers here are pure: they take text in arbitrary chunks (as read from a
//! growing file) and return events. No input or output happens here. All of the text
//! is untrusted; control characters are removed and lengths are capped.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::playbook::FOLLOW_UP_LEAD;

/// One input line may be at most this long; a longer one is skipped with a note. Room for
/// claude's replay of a message with the most images, each the largest (4 × 5 MiB of
/// base64), and its text: a replay skipped would never be counted as read.
pub const MAX_LINE_BYTES: usize = 24 * 1024 * 1024;
const SUMMARY_CHARS: usize = 4000;
const AT_CHARS: usize = 40;
/// Where the rules a follow-up adds to the owner's message start.
const RULE_TAIL: &str = "\n\nWhen finished, write ";
const IDENT_CHARS: usize = 200;
const HEAD_LINES: usize = 20;
const DIFF_LINES: usize = 20;
const DIFF_LINE_CHARS: usize = 400;
const TODO_CHARS: usize = 200;
const TODO_MAX: usize = 50;
const HEAD_CHARS: usize = 2000;
const TEXT_CHARS: usize = 4000;
const OUTPUT_CHARS: usize = 2000;
const LONG_LINE_NOTE: &str = "one long line was skipped";
/// The text of a replayed message that has none left after cleaning.
pub const NO_TEXT: &str = "(a message with no text)";

/// One line of a shown diff.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DiffLine {
    pub added: bool,
    pub text: String,
}

/// The first lines of an Edit or Write, and how many more there were.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Diff {
    pub lines: Vec<DiffLine>,
    pub more: u32,
}

/// One item of a TodoWrite list.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Todo {
    pub text: String,
    pub status: String,
}

/// What a Claude step's first line is.
#[derive(Default, Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FirstLine {
    /// The step's prompt (a client folds it).
    #[default]
    Prompt,
    /// The owner's message.
    Owner,
}

/// The sub-agent an owner's relayed message is for.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RelayTo {
    pub agent: String,
    pub name: String,
}

/// An image an owner's message carries, as a client shows it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ImageNote {
    pub name: String,
    /// Its size, from the length of its base64.
    pub bytes: u64,
}

/// What a client sees. `Step` and `Waiting` are made by the HTTP layer, never by a parser.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Event {
    Tool {
        seq: u64,
        id: String,
        parent: Option<String>,
        tool: String,
        summary: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        diff: Option<Diff>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        todos: Option<Vec<Todo>>,
        /// The sub-agent id a `SendMessage` call is for.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        to: Option<String>,
        /// The `description` of a sub-agent call (`Agent`, `Task`), when it has one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        description: Option<String>,
    },
    ToolResult {
        seq: u64,
        #[serde(rename = "for")]
        r#for: String,
        parent: Option<String>,
        ok: bool,
        head: String,
        /// Lines of the whole content, before `head` cut it.
        #[serde(default)]
        lines: u32,
        /// The sub-agent id an `Agent`/`Task` result names (`agentId: <id>`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        agent_id: Option<String>,
    },
    Text {
        seq: u64,
        parent: Option<String>,
        text: String,
    },
    Output {
        seq: u64,
        stream: String,
        text: String,
    },
    End {
        seq: u64,
        turns: Option<u32>,
        cost_usd: Option<f64>,
        outcome: String,
        /// How long the step ran, as claude reports it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        duration_ms: Option<u64>,
    },
    Note {
        seq: u64,
        text: String,
    },
    /// A message the owner typed to the agent, shown when claude replays it.
    User {
        seq: u64,
        text: String,
        /// When claude replayed it (its `timestamp`, cleaned).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        at: Option<String>,
        /// The sub-agent a relay is for.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        to: Option<RelayTo>,
        /// The images it carries: their names and sizes, never their data.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        images: Vec<ImageNote>,
    },
    Step {
        index: u32,
        total: u32,
        name: String,
        attempt: u32,
        /// The job whose events follow, once known: what a client resumes by.
        job: Option<String>,
        /// Whether the step is a claude step (one that can be typed to).
        #[serde(default)]
        claude: bool,
        /// What the step's first line is: its prompt, or the owner's message.
        #[serde(default)]
        first_line: FirstLine,
        /// The owner is steering the session: the pipeline gives nothing new.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        steering: bool,
        /// "Ask before each step" is on for the ticket.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        held: bool,
        /// The step's name while it waits for the owner's `/next`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ready: Option<String>,
    },
    Waiting {
        why: String,
    },
}

/// Cut `s` to at most `n` characters, never inside a character.
fn cut_chars(s: &str, n: usize) -> &str {
    match s.char_indices().nth(n) {
        Some((i, _)) => &s[..i],
        None => s,
    }
}

/// Remove control characters; keep `\n` and `\t` only when `keep_layout` is set.
fn clean(s: &str, keep_layout: bool) -> String {
    s.chars()
        .filter(|c| !c.is_control() || (keep_layout && (*c == '\n' || *c == '\t')))
        .collect()
}

/// Whether `s` has nothing left once control characters and surrounding blanks are
/// removed: a message that would replay as no text.
pub fn is_blank(s: &str) -> bool {
    clean(s, true).trim().is_empty()
}

/// An identifier or name from untrusted input: no control characters, at most 200 characters.
fn ident(s: &str) -> String {
    cut_chars(&clean(s, false), IDENT_CHARS).to_string()
}

/// The first `HEAD_LINES` lines, then at most `HEAD_CHARS` characters.
fn head_of(s: &str) -> String {
    let cleaned = clean(s, true);
    let lines: Vec<&str> = cleaned.split('\n').take(HEAD_LINES).collect();
    cut_chars(&lines.join("\n"), HEAD_CHARS).to_string()
}

/// The diff of an Edit (old lines removed, new lines added) or a Write (all added). Only
/// the lines shown are kept; the rest are only counted. A tab becomes 4 spaces.
fn diff_of(tool: &str, input: &Value) -> Option<Diff> {
    let str_of = |k: &str| input.get(k).and_then(Value::as_str).unwrap_or("");
    let (old, new) = match tool {
        "Edit" => (str_of("old_string"), str_of("new_string")),
        "Write" => ("", str_of("content")),
        _ => return None,
    };
    let mut all = old
        .lines()
        .map(|l| (false, l))
        .chain(new.lines().map(|l| (true, l)));
    let lines = all
        .by_ref()
        .take(DIFF_LINES)
        .map(|(added, l)| DiffLine {
            added,
            text: cut_chars(&clean(&l.replace('\t', "    "), false), DIFF_LINE_CHARS).to_string(),
        })
        .collect::<Vec<_>>();
    let more = u32::try_from(all.count()).unwrap_or(u32::MAX);
    Some(Diff { lines, more })
}

/// The list of a TodoWrite call.
fn todos_of(tool: &str, input: &Value) -> Option<Vec<Todo>> {
    if tool != "TodoWrite" {
        return None;
    }
    let items = input.get("todos").and_then(Value::as_array)?;
    Some(
        items
            .iter()
            .take(TODO_MAX)
            .map(|t| {
                let text = t.get("content").and_then(Value::as_str).unwrap_or("");
                let status = t
                    .get("status")
                    .and_then(Value::as_str)
                    .filter(|s| matches!(*s, "in_progress" | "completed"))
                    .unwrap_or("pending");
                Todo {
                    text: cut_chars(&clean(text, false), TODO_CHARS).to_string(),
                    status: status.into(),
                }
            })
            .collect(),
    )
}

/// The sub-agent id of a line `agentId: <id>` in `content`: 1 to 64 ASCII letters,
/// digits, `_` or `-`, ended by a blank or the line's end.
fn agent_id_of(content: &str) -> Option<String> {
    content.lines().find_map(|l| {
        let rest = l.trim_start().strip_prefix("agentId: ")?;
        let id = rest.split(char::is_whitespace).next()?;
        let ok = (1..=64).contains(&id.len())
            && id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
        ok.then(|| id.to_string())
    })
}

/// A short description of a tool call, from its input.
fn summarize(input: &Value, tool: &str) -> String {
    let Some(obj) = input.as_object() else {
        return String::new();
    };
    let str_of = |k: &str| obj.get(k).and_then(Value::as_str).filter(|s| !s.is_empty());
    let picked = if tool == "Bash" && str_of("command").is_some() {
        str_of("command")
    } else {
        ["file_path", "path", "notebook_path", "description"]
            .iter()
            .find_map(|k| str_of(k))
            .or_else(|| {
                obj.values()
                    .filter_map(Value::as_str)
                    .find(|s| !s.is_empty())
            })
    };
    let cleaned = clean(picked.unwrap_or(""), true);
    let lines: Vec<String> = cleaned.lines().map(|l| clean(l, false)).collect();
    cut_marked(&lines.join(" \u{21b5} "))
}

/// The first line of `s`, cleaned and cut to `SUMMARY_CHARS` characters.
fn one_line(s: &str) -> String {
    let cleaned = clean(s, true);
    let first = cleaned.split('\n').next().unwrap_or("");
    cut_marked(&clean(first, false))
}

/// `s` cut to `SUMMARY_CHARS` characters; a cut one ends with `…`.
fn cut_marked(s: &str) -> String {
    if s.chars().count() <= SUMMARY_CHARS {
        return s.to_string();
    }
    format!("{}\u{2026}", cut_chars(s, SUMMARY_CHARS - 1))
}

/// An owner's message as the replay carries it: without the follow-up lead and the rules
/// after it; a relay reduced to its text, with the sub-agent it is for.
fn owner_text(raw: &str) -> (String, Option<RelayTo>) {
    let s = raw.strip_prefix(FOLLOW_UP_LEAD).unwrap_or(raw);
    let s = s.split(RULE_TAIL).next().unwrap_or(s);
    match parse_relay(s) {
        Some((name, agent, text)) => (text, Some(RelayTo { agent, name })),
        None => (s.to_string(), None),
    }
}

/// What the line splitter hands back.
enum Piece {
    Line(String),
    TooLong,
}

/// Cuts a stream of chunks into lines, keeping a partial last line, and drops a line
/// that grows past `MAX_LINE_BYTES` without ever holding more than that.
#[derive(Default)]
struct LineSplitter {
    pending: String,
    skipping: bool,
}

impl LineSplitter {
    fn push(&mut self, mut chunk: &str) -> Vec<Piece> {
        let mut out = Vec::new();
        while !chunk.is_empty() {
            let nl = chunk.find('\n');
            if self.skipping {
                match nl {
                    Some(i) => {
                        self.skipping = false;
                        chunk = &chunk[i + 1..];
                        continue;
                    }
                    None => break,
                }
            }
            let part = &chunk[..nl.unwrap_or(chunk.len())];
            if self.pending.len() + part.len() > MAX_LINE_BYTES {
                self.pending = String::new();
                out.push(Piece::TooLong);
                match nl {
                    Some(i) => chunk = &chunk[i + 1..],
                    None => {
                        self.skipping = true;
                        break;
                    }
                }
                continue;
            }
            self.pending.push_str(part);
            match nl {
                Some(i) => {
                    out.push(Piece::Line(std::mem::take(&mut self.pending)));
                    chunk = &chunk[i + 1..];
                }
                None => break,
            }
        }
        out
    }

    /// The partial last line, if any.
    fn finish(&mut self) -> Option<String> {
        self.skipping = false;
        let rest = std::mem::take(&mut self.pending);
        (!rest.is_empty()).then_some(rest)
    }
}

/// Parses `claude -p --output-format stream-json --verbose` output, and lines of Claude's
/// own session file (told apart by `isSidechain`). One API message spans several session
/// lines with the same message id, one per content block, so each block is seen once.
#[derive(Default)]
pub struct ClaudeParser {
    lines: LineSplitter,
    seq: u64,
    /// The newest `rate_limit_info` object seen.
    rate_limit: Option<Value>,
}

impl ClaudeParser {
    pub fn new() -> Self {
        Self::default()
    }

    /// A parser for text that starts at a line start, after `seq` events. The only state
    /// carried between whole lines is the count, so this gives the events a parse from the
    /// top would give from there.
    pub fn starting_at(seq: u64) -> Self {
        Self {
            seq,
            ..Self::default()
        }
    }

    /// The newest `rate_limit_info` object of a `rate_limit_event` line fed so far.
    pub fn rate_limit(&self) -> Option<&Value> {
        self.rate_limit.as_ref()
    }

    /// How many events the lines fed so far made.
    pub fn seq(&self) -> u64 {
        self.seq
    }

    /// Add a chunk of output; get the events of every line it completes.
    pub fn feed(&mut self, chunk: &str) -> Vec<Event> {
        let mut events = Vec::new();
        for piece in self.lines.push(chunk) {
            match piece {
                Piece::Line(line) => self.parse_line(&line, &mut events),
                Piece::TooLong => {
                    let seq = self.next_seq();
                    events.push(Event::Note {
                        seq,
                        text: LONG_LINE_NOTE.into(),
                    });
                }
            }
        }
        events
    }

    /// A last line that has no newline.
    pub fn finish(&mut self) -> Vec<Event> {
        let mut events = Vec::new();
        if let Some(line) = self.lines.finish() {
            self.parse_line(&line, &mut events);
        }
        events
    }

    #[cfg(test)]
    fn pending_len(&self) -> usize {
        self.lines.pending.len()
    }

    fn next_seq(&mut self) -> u64 {
        self.seq += 1;
        self.seq
    }

    fn parse_line(&mut self, line: &str, out: &mut Vec<Event>) {
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            return;
        };
        // A line of Claude's own session file (not of stream-json) has `isSidechain`.
        let session = v.get("isSidechain").is_some();
        let sidechain = v.get("isSidechain").and_then(Value::as_bool) == Some(true);
        if session
            && (v.get("isMeta").and_then(Value::as_bool) == Some(true)
                || matches!(
                    v.get("type").and_then(Value::as_str),
                    Some("summary" | "file-history-snapshot" | "system")
                ))
        {
            return;
        }
        let parent = v
            .get("parent_tool_use_id")
            .and_then(Value::as_str)
            .or_else(|| {
                sidechain
                    .then(|| v.get("agentId").and_then(Value::as_str))
                    .flatten()
            })
            .map(ident);
        match v.get("type").and_then(Value::as_str) {
            Some("assistant") => {
                for block in content_blocks(&v) {
                    match block.get("type").and_then(Value::as_str) {
                        Some("text") => {
                            let text = block.get("text").and_then(Value::as_str).unwrap_or("");
                            let text = cut_chars(&clean(text, true), TEXT_CHARS).to_string();
                            if text.is_empty() {
                                continue;
                            }
                            let seq = self.next_seq();
                            out.push(Event::Text {
                                seq,
                                parent: parent.clone(),
                                text,
                            });
                        }
                        Some("tool_use") => {
                            let tool = block.get("name").and_then(Value::as_str).unwrap_or("");
                            let input = block.get("input").unwrap_or(&Value::Null);
                            let summary = summarize(input, tool);
                            let seq = self.next_seq();
                            out.push(Event::Tool {
                                seq,
                                id: ident(block.get("id").and_then(Value::as_str).unwrap_or("")),
                                parent: parent.clone(),
                                tool: ident(tool),
                                summary,
                                diff: diff_of(tool, input),
                                todos: todos_of(tool, input),
                                to: (tool == "SendMessage")
                                    .then(|| input.get("to").and_then(Value::as_str))
                                    .flatten()
                                    .map(ident),
                                description: matches!(tool, "Agent" | "Task")
                                    .then(|| input.get("description").and_then(Value::as_str))
                                    .flatten()
                                    .map(one_line)
                                    .filter(|d| !d.is_empty()),
                            });
                        }
                        _ => {}
                    }
                }
            }
            Some("user") => {
                let replay = v.get("isReplay").and_then(Value::as_bool) == Some(true);
                // In a session file, what the owner typed (or a hook or notification
                // sent) is a `user` line with text; a sub-agent's own prompt is not shown.
                if replay || (session && !sidechain && has_user_text(&v)) {
                    let (raw, images) = match v.pointer("/message/content") {
                        Some(Value::String(s)) => (s.clone(), Vec::new()),
                        Some(Value::Array(items)) => replay_blocks(items),
                        _ => (String::new(), Vec::new()),
                    };
                    // Every replay is one message claude read, and the runner counts
                    // them: one with no text left still gives an event.
                    let (text, to) = owner_text(&clean(&raw, true));
                    let mut text = cut_chars(&text, TEXT_CHARS).to_string();
                    if text.is_empty() && images.is_empty() {
                        text = NO_TEXT.into();
                    }
                    let at = v
                        .get("timestamp")
                        .and_then(Value::as_str)
                        .map(|t| cut_chars(&clean(t, false), AT_CHARS).to_string())
                        .filter(|t| !t.is_empty());
                    let seq = self.next_seq();
                    out.push(Event::User {
                        seq,
                        text,
                        at,
                        to,
                        images,
                    });
                }
                for block in content_blocks(&v) {
                    if block.get("type").and_then(Value::as_str) != Some("tool_result") {
                        continue;
                    }
                    let content = match block.get("content") {
                        Some(Value::String(s)) => s.clone(),
                        Some(Value::Array(items)) => items
                            .iter()
                            .filter_map(|i| i.get("text").and_then(Value::as_str))
                            .collect::<Vec<_>>()
                            .join("\n"),
                        _ => String::new(),
                    };
                    let ok = block.get("is_error").and_then(Value::as_bool) != Some(true);
                    let seq = self.next_seq();
                    out.push(Event::ToolResult {
                        seq,
                        r#for: ident(
                            block
                                .get("tool_use_id")
                                .and_then(Value::as_str)
                                .unwrap_or(""),
                        ),
                        parent: parent.clone(),
                        ok,
                        head: head_of(&content),
                        lines: u32::try_from(clean(&content, true).lines().count())
                            .unwrap_or(u32::MAX),
                        agent_id: agent_id_of(&content),
                    });
                }
            }
            Some("result") => {
                let subtype = v
                    .get("subtype")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown");
                let is_error = v.get("is_error").and_then(Value::as_bool) == Some(true);
                let outcome = outcome_of(subtype, is_error);
                let seq = self.next_seq();
                out.push(Event::End {
                    seq,
                    turns: v
                        .get("num_turns")
                        .and_then(Value::as_u64)
                        .and_then(|n| u32::try_from(n).ok()),
                    cost_usd: v.get("total_cost_usd").and_then(Value::as_f64),
                    outcome,
                    duration_ms: v.get("duration_ms").and_then(Value::as_u64),
                });
            }
            Some("rate_limit_event") => {
                if let Some(info) = v.get("rate_limit_info").filter(|i| i.is_object()) {
                    self.rate_limit = Some(info.clone());
                }
            }
            _ => {}
        }
    }
}

/// How a Claude step ended, from its report's `subtype` and `is_error`: an error that
/// Claude reports as `success` (a usage limit, an API error) is `error`. The same words
/// in the live view and in a saved step's `run.json`.
pub fn outcome_of(subtype: &str, is_error: bool) -> String {
    if is_error && subtype == "success" {
        "error".to_string()
    } else {
        ident(subtype)
    }
}

const RELAY_HEAD: &str = "The owner says to sub-agent \"";
const RELAY_ID: &str = "\" (agent id ";
const RELAY_TAIL: &str =
    ". Forward it to that sub-agent with SendMessage, unchanged, then continue.";

/// The line main reads for an owner's message to sub-agent `name` (agent id `id`); a `"`
/// in `name` becomes `'`, so the name always ends at the first `"`.
pub fn relay_text(name: &str, id: &str, text: &str) -> String {
    let name = name.replace('"', "'");
    format!("{RELAY_HEAD}{name}{RELAY_ID}{id}): {text}{RELAY_TAIL}")
}

/// The name, agent id and text of a [`relay_text`] line; `None` for any other text.
pub fn parse_relay(s: &str) -> Option<(String, String, String)> {
    let rest = s.strip_prefix(RELAY_HEAD)?.strip_suffix(RELAY_TAIL)?;
    let (name, rest) = rest.split_once(RELAY_ID)?;
    let (id, text) = rest.split_once("): ")?;
    let id_ok = !id.is_empty()
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
    (id_ok && !name.contains('"')).then(|| (name.into(), id.into(), text.into()))
}

/// Whether a session-file `user` line carries text or an image (a line of tool results
/// only does not).
fn has_user_text(v: &Value) -> bool {
    match v.pointer("/message/content") {
        Some(Value::String(s)) => !s.trim().is_empty(),
        Some(Value::Array(items)) => items.iter().any(|i| {
            matches!(
                i.get("type").and_then(Value::as_str),
                Some("text" | "image")
            )
        }),
        _ => false,
    }
}

/// Most images noted of one message.
const IMAGES_MAX: usize = 20;

/// The text and the images of a replayed message's content blocks: its text blocks
/// joined, but for the [`image_label`](crate::inbox::image_label) right before an image,
/// which names that image (else `image N`). An image's size comes from its base64's
/// length; its data is never copied.
fn replay_blocks(items: &[Value]) -> (String, Vec<ImageNote>) {
    fn kind(i: &Value) -> Option<&str> {
        i.get("type").and_then(Value::as_str)
    }
    fn label(i: &Value) -> Option<&str> {
        (kind(i) == Some("text"))
            .then(|| i.get("text").and_then(Value::as_str))
            .flatten()
            .and_then(crate::inbox::label_name)
    }
    let mut texts = Vec::new();
    let mut images = Vec::new();
    for (n, item) in items.iter().enumerate() {
        match kind(item) {
            Some("text") => {
                let Some(t) = item.get("text").and_then(Value::as_str) else {
                    continue;
                };
                let names_next =
                    items.get(n + 1).and_then(kind) == Some("image") && label(item).is_some();
                if !names_next {
                    texts.push(t);
                }
            }
            Some("image") if images.len() < IMAGES_MAX => {
                let name = n
                    .checked_sub(1)
                    .and_then(|p| label(&items[p]))
                    .map(ident)
                    .unwrap_or_else(|| format!("image {}", images.len() + 1));
                let len = item
                    .pointer("/source/data")
                    .and_then(Value::as_str)
                    .map_or(0, |d| {
                        let pad = d.bytes().rev().take_while(|b| *b == b'=').count();
                        (d.len() / 4 * 3).saturating_sub(pad)
                    });
                images.push(ImageNote {
                    name,
                    bytes: len as u64,
                });
            }
            _ => {}
        }
    }
    (texts.join("\n"), images)
}

fn content_blocks(line: &Value) -> impl Iterator<Item = &Value> {
    line.pointer("/message/content")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
}

/// Parses the plain output of a `run` step: one event per line.
pub struct OutputParser {
    stream: String,
    lines: LineSplitter,
    seq: u64,
}

impl OutputParser {
    pub fn new(stream: &str) -> Self {
        Self {
            stream: stream.to_string(),
            lines: LineSplitter::default(),
            seq: 0,
        }
    }

    /// Add a chunk of output; get the events of every line it completes.
    pub fn feed(&mut self, chunk: &str) -> Vec<Event> {
        let mut events = Vec::new();
        for piece in self.lines.push(chunk) {
            match piece {
                Piece::Line(line) => events.push(self.output(&line)),
                Piece::TooLong => {
                    self.seq += 1;
                    events.push(Event::Note {
                        seq: self.seq,
                        text: LONG_LINE_NOTE.into(),
                    });
                }
            }
        }
        events
    }

    /// A last line that has no newline.
    pub fn finish(&mut self) -> Vec<Event> {
        match self.lines.finish() {
            Some(line) => vec![self.output(&line)],
            None => Vec::new(),
        }
    }

    fn output(&mut self, line: &str) -> Event {
        self.seq += 1;
        Event::Output {
            seq: self.seq,
            stream: self.stream.clone(),
            text: cut_chars(&clean(line, false), OUTPUT_CHARS).to_string(),
        }
    }
}

/// The events of a whole saved Claude transcript.
pub fn events_of(jsonl: &str) -> Vec<Event> {
    let mut parser = ClaudeParser::new();
    let mut events = parser.feed(jsonl);
    events.extend(parser.finish());
    events
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn assistant(blocks: Value, parent: Value) -> String {
        json!({"type":"assistant","parent_tool_use_id":parent,"message":{"content":blocks}})
            .to_string()
    }
    fn user(blocks: Value) -> String {
        json!({"type":"user","parent_tool_use_id":null,"message":{"content":blocks}}).to_string()
    }
    fn tool_use(id: &str, name: &str, input: Value) -> Value {
        json!({"type":"tool_use","id":id,"name":name,"input":input})
    }
    fn parse(line: &str) -> Vec<Event> {
        events_of(&format!("{line}\n"))
    }

    #[test]
    fn a_replayed_user_message_becomes_a_user_event() {
        let line = json!({"type":"user","message":{"role":"user","content":"stop and\nrun the tests"},"isReplay":true}).to_string();
        assert_eq!(
            parse(&line),
            vec![Event::User {
                seq: 1,
                text: "stop and\nrun the tests".into(),
                at: None,
                to: None,
                images: vec![],
            }]
        );
    }

    #[test]
    fn a_replay_with_no_text_left_still_becomes_a_user_event() {
        // Every replay is one message read, so each one must give an event to count.
        for content in [
            json!("\u{1b}\u{0}\u{7}"),
            json!(""),
            json!([{"type":"tool"}]),
        ] {
            let line =
                json!({"type":"user","message":{"role":"user","content":content},"isReplay":true})
                    .to_string();
            assert_eq!(
                parse(&line),
                vec![Event::User {
                    seq: 1,
                    text: NO_TEXT.into(),
                    at: None,
                    to: None,
                    images: vec![],
                }],
                "{content}"
            );
        }
    }

    #[test]
    fn a_replayed_message_with_images_names_them_and_keeps_no_data() {
        let data = "QUJD".repeat(30_000) + "QQ==";
        let content = json!([
            {"type":"text","text":"[image: shot.png]"},
            {"type":"image","source":{"type":"base64","media_type":"image/png","data":data}},
            {"type":"image","source":{"type":"base64","media_type":"image/gif","data":"R0lG"}},
            {"type":"text","text":"[image: not before an image]"},
            {"type":"text","text":"what is this?"}
        ]);
        let line =
            json!({"type":"user","message":{"role":"user","content":content},"isReplay":true})
                .to_string();
        let ev = parse(&line);
        assert_eq!(
            ev,
            vec![Event::User {
                seq: 1,
                text: "[image: not before an image]\nwhat is this?".into(),
                at: None,
                to: None,
                images: vec![
                    ImageNote {
                        name: "shot.png".into(),
                        bytes: 90_001
                    },
                    ImageNote {
                        name: "image 2".into(),
                        bytes: 3
                    }
                ],
            }]
        );
        let out = serde_json::to_string(&ev[0]).unwrap();
        assert!(!out.contains("QUJD"), "{out}");
        // Images only: no text, and no "no text" note.
        let content =
            json!([{"type":"text","text":"[image: a]"},{"type":"image","source":{"data":""}}]);
        let line = json!({"type":"user","message":{"content":content},"isReplay":true}).to_string();
        assert!(matches!(&parse(&line)[0], Event::User { text, images, .. }
            if text.is_empty() && images.len() == 1 && images[0].name == "a"));
        // A follow-up's first line: the lead and the rules go, the images stay.
        let content = json!([{"type":"text","text":"[image: a]"},{"type":"image","source":{"data":"AAAA"}},
            {"type":"text","text":format!("{FOLLOW_UP_LEAD}fix it\n\nWhen finished, write /r.json")}]);
        let line = json!({"type":"user","message":{"content":content},"isReplay":true}).to_string();
        assert!(matches!(&parse(&line)[0], Event::User { text, images, .. }
            if text == "fix it" && images.len() == 1));
    }

    #[test]
    fn a_replay_line_with_the_largest_images_is_parsed() {
        // Four images of the largest size, as base64, plus the longest text.
        let data = "A".repeat(5 * 1024 * 1024);
        let blocks: Vec<Value> = (0..4)
            .map(|_| json!({"type":"image","source":{"type":"base64","media_type":"image/png","data":data}}))
            .chain([json!({"type":"text","text":"é".repeat(4000)})])
            .collect();
        let line = json!({"type":"user","message":{"content":blocks},"isReplay":true}).to_string();
        assert!(matches!(&parse(&line)[..], [Event::User { images, .. }] if images.len() == 4));
    }

    #[test]
    fn blank_means_nothing_left_after_cleaning() {
        for s in ["", "  \n\t", "\u{1b}", "\u{0}\u{7}", " \u{1b} \n"] {
            assert!(is_blank(s), "{s:?}");
        }
        for s in ["a", "\u{1b}a", " é "] {
            assert!(!is_blank(s), "{s:?}");
        }
    }

    #[test]
    fn a_user_line_without_is_replay_gives_no_user_event() {
        let line = json!({"type":"user","message":{"role":"user","content":[{"type":"text","text":"skill body"}]}}).to_string();
        assert!(parse(&line).is_empty());
    }

    #[test]
    fn a_tool_use_block_becomes_a_tool_event_with_a_summary() {
        let cases = [
            (
                "Bash",
                json!({"command":"cargo test\nsecond","description":"d"}),
                "cargo test \u{21b5} second",
            ),
            ("Read", json!({"file_path":"/a/b.rs","limit":5}), "/a/b.rs"),
            (
                "Edit",
                json!({"file_path":"/a/c.rs","old_string":"x","new_string":"y"}),
                "/a/c.rs",
            ),
            ("Glob", json!({"path":"/src","pattern":"*.rs"}), "/src"),
            (
                "NotebookEdit",
                json!({"notebook_path":"/n.ipynb","new_source":"z"}),
                "/n.ipynb",
            ),
            (
                "Task",
                json!({"description":"find the bug","prompt":"long"}),
                "find the bug",
            ),
            (
                "Weird",
                json!({"count":3,"zeta":"last","alpha":"first"}),
                "first",
            ),
            ("Empty", json!({"count":3}), ""),
        ];
        for (name, input, want) in cases {
            let want_diff = (name == "Edit").then(|| Diff {
                lines: vec![
                    DiffLine {
                        added: false,
                        text: "x".into(),
                    },
                    DiffLine {
                        added: true,
                        text: "y".into(),
                    },
                ],
                more: 0,
            });
            let ev = parse(&assistant(
                json!([tool_use("t1", name, input)]),
                Value::Null,
            ));
            assert_eq!(
                ev,
                vec![Event::Tool {
                    seq: 1,
                    id: "t1".into(),
                    parent: None,
                    tool: name.into(),
                    summary: want.into(),
                    diff: want_diff,
                    todos: None,
                    to: None,
                    description: (name == "Task").then(|| want.to_string()),
                }],
                "{name}"
            );
        }
    }

    fn summary_of(tool: &str, input: Value) -> String {
        match parse(&assistant(json!([tool_use("t", tool, input)]), Value::Null)).remove(0) {
            Event::Tool { summary, .. } => summary,
            e => panic!("{e:?}"),
        }
    }

    #[test]
    fn a_long_command_is_kept_whole_up_to_4000_characters() {
        let kept = "é".repeat(SUMMARY_CHARS);
        assert_eq!(summary_of("Bash", json!({"command": kept})), kept);
        assert_eq!(
            summary_of("Bash", json!({"command": "a\nb\nc\n"})),
            "a \u{21b5} b \u{21b5} c"
        );
    }

    #[test]
    fn a_cut_summary_ends_with_an_ellipsis() {
        let s = summary_of("Bash", json!({"command": "é".repeat(SUMMARY_CHARS + 50)}));
        assert_eq!(s.chars().count(), SUMMARY_CHARS);
        assert!(s.ends_with('\u{2026}'), "{}", &s[s.len() - 6..]);
    }

    #[test]
    fn an_agent_description_stays_one_line() {
        let ev = parse(&assistant(
            json!([tool_use(
                "t",
                "Agent",
                json!({"description": "find it\nthen more"})
            )]),
            Value::Null,
        ));
        assert!(
            matches!(&ev[0], Event::Tool { description: Some(d), .. } if d == "find it"),
            "{ev:?}"
        );
    }

    #[test]
    fn a_follow_up_first_line_is_shown_as_the_owners_text() {
        let raw = format!(
            "{FOLLOW_UP_LEAD}fix the typo\n\nWhen finished, write /x/result.json as {{\"status\":\"pass\"}}."
        );
        let line = json!({"type":"user","message":{"role":"user","content":raw},"isReplay":true})
            .to_string();
        assert!(
            matches!(&parse(&line)[0], Event::User { text, to: None, .. } if text == "fix the typo")
        );
    }

    #[test]
    fn a_relay_replay_names_its_sub_agent() {
        let raw = format!(
            "{FOLLOW_UP_LEAD}{}\n\nWhen finished, write /x/r.json as {{}}.",
            relay_text("finder", "a1", "look at auth")
        );
        let line = json!({"type":"user","message":{"role":"user","content":raw},"isReplay":true})
            .to_string();
        match &parse(&line)[0] {
            Event::User {
                text, to: Some(to), ..
            } => {
                assert_eq!(text, "look at auth");
                assert_eq!((to.agent.as_str(), to.name.as_str()), ("a1", "finder"));
            }
            e => panic!("{e:?}"),
        }
        // A quick turn's relay has no rules after it.
        let raw = format!("{FOLLOW_UP_LEAD}{}", relay_text("f", "a2", "go"));
        let line = json!({"type":"user","message":{"role":"user","content":raw},"isReplay":true})
            .to_string();
        assert!(matches!(&parse(&line)[0], Event::User { text, to: Some(_), .. } if text == "go"));
    }

    #[test]
    fn a_replay_keeps_its_time() {
        let at = |t: Value| {
            let line = json!({"type":"user","message":{"role":"user","content":"hi"},"isReplay":true,"timestamp":t}).to_string();
            match parse(&line).remove(0) {
                Event::User { at, .. } => at,
                e => panic!("{e:?}"),
            }
        };
        assert_eq!(
            at(json!("2026-11-25T10:00:00.000Z")).as_deref(),
            Some("2026-11-25T10:00:00.000Z")
        );
        assert_eq!(
            at(json!("x\u{1b}y".repeat(30))).unwrap().chars().count(),
            40
        );
        assert_eq!(at(Value::Null), None);
    }

    #[test]
    fn the_result_carries_its_duration() {
        let ev =
            parse(r#"{"type":"result","subtype":"success","is_error":false,"duration_ms":4521}"#);
        assert!(matches!(
            &ev[0],
            Event::End {
                duration_ms: Some(4521),
                ..
            }
        ));
        let ev = parse(r#"{"type":"result","subtype":"success","is_error":false}"#);
        assert!(matches!(
            &ev[0],
            Event::End {
                duration_ms: None,
                ..
            }
        ));
    }

    #[test]
    fn two_tool_uses_in_one_line_give_two_events() {
        let ev = parse(&assistant(
            json!([
                tool_use("a", "Bash", json!({"command":"ls"})),
                {"type":"text","text":"hi"},
                tool_use("b", "Read", json!({"file_path":"/x"}))
            ]),
            Value::Null,
        ));
        let seqs: Vec<u64> = ev
            .iter()
            .map(|e| match e {
                Event::Tool { seq, .. } | Event::Text { seq, .. } => *seq,
                e => panic!("{e:?}"),
            })
            .collect();
        assert_eq!(seqs, vec![1, 2, 3]);
    }

    #[test]
    fn a_tool_result_is_cut_to_20_lines_and_2000_characters() {
        let many: String = (1..=30).map(|i| format!("l{i}\n")).collect();
        let ev = parse(&user(
            json!([{"type":"tool_result","tool_use_id":"t","content":many}]),
        ));
        match &ev[0] {
            Event::ToolResult {
                head, ok, r#for, ..
            } => {
                assert_eq!(head.lines().count(), 20);
                assert!(head.starts_with("l1\n") && head.ends_with("l20"));
                assert!(*ok);
                assert_eq!(r#for, "t");
            }
            e => panic!("{e:?}"),
        }
        // List form, joined; long text cut by characters.
        let ev = parse(&user(json!([{"type":"tool_result","tool_use_id":"t",
            "content":[{"type":"text","text":"ü".repeat(3000)}]}])));
        match &ev[0] {
            Event::ToolResult { head, .. } => assert_eq!(head.chars().count(), 2000),
            e => panic!("{e:?}"),
        }
    }

    fn lines_n(prefix: &str, n: usize) -> String {
        (1..=n)
            .map(|i| format!("{prefix}{i}"))
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn an_edit_carries_its_diff_cut_to_20_lines() {
        let input =
            json!({"file_path":"/a","old_string":lines_n("o",12),"new_string":lines_n("n",15)});
        let ev = parse(&assistant(
            json!([tool_use("t", "Edit", input)]),
            Value::Null,
        ));
        match &ev[0] {
            Event::Tool { diff: Some(d), .. } => {
                assert_eq!(d.lines.len(), 20);
                assert_eq!(d.lines.iter().filter(|l| !l.added).count(), 12);
                assert_eq!(d.lines.iter().filter(|l| l.added).count(), 8);
                assert!(!d.lines[0].added && d.lines[0].text == "o1");
                assert!(d.lines[12].added && d.lines[12].text == "n1");
                assert_eq!(d.more, 7);
            }
            e => panic!("{e:?}"),
        }
    }

    #[test]
    fn diff_lines_keep_tab_indentation_as_four_spaces() {
        let input =
            json!({"file_path":"/a","old_string":"\tx := 1","new_string":"\t\tx := 2\u{7}"});
        let ev = parse(&assistant(
            json!([tool_use("t", "Edit", input)]),
            Value::Null,
        ));
        match &ev[0] {
            Event::Tool { diff: Some(d), .. } => {
                assert_eq!(d.lines[0].text, "    x := 1");
                assert_eq!(d.lines[1].text, "        x := 2");
            }
            e => panic!("{e:?}"),
        }
    }

    #[test]
    fn a_write_shows_every_line_as_added() {
        let input = json!({"file_path":"/a","content":"a\nb\nc"});
        let ev = parse(&assistant(
            json!([tool_use("t", "Write", input)]),
            Value::Null,
        ));
        match &ev[0] {
            Event::Tool { diff: Some(d), .. } => {
                assert_eq!(d.lines.len(), 3);
                assert!(d.lines.iter().all(|l| l.added));
                assert_eq!(d.more, 0);
            }
            e => panic!("{e:?}"),
        }
    }

    #[test]
    fn a_todowrite_carries_its_list() {
        let input = json!({"todos":[
            {"content":"a","status":"pending"},
            {"content":"b","status":"in_progress"},
            {"content":"c","status":"completed"},
            {"content":"d","status":"weird"}]});
        let ev = parse(&assistant(
            json!([tool_use("t", "TodoWrite", input)]),
            Value::Null,
        ));
        match &ev[0] {
            Event::Tool { todos: Some(t), .. } => {
                let got: Vec<(&str, &str)> = t
                    .iter()
                    .map(|x| (x.text.as_str(), x.status.as_str()))
                    .collect();
                assert_eq!(
                    got,
                    vec![
                        ("a", "pending"),
                        ("b", "in_progress"),
                        ("c", "completed"),
                        ("d", "pending")
                    ]
                );
            }
            e => panic!("{e:?}"),
        }
    }

    #[test]
    fn other_tools_carry_no_diff_or_todos() {
        let ev = parse(&assistant(
            json!([tool_use("t", "Bash", json!({"command":"ls"}))]),
            Value::Null,
        ));
        assert!(matches!(
            &ev[0],
            Event::Tool {
                diff: None,
                todos: None,
                ..
            }
        ));
        let v = serde_json::to_value(&ev[0]).unwrap();
        assert!(v.get("diff").is_none() && v.get("todos").is_none());
    }

    #[test]
    fn a_tool_result_counts_its_lines() {
        let ev = parse(&user(
            json!([{"type":"tool_result","tool_use_id":"t","content":lines_n("l",25)}]),
        ));
        match &ev[0] {
            Event::ToolResult { lines, head, .. } => {
                assert_eq!(*lines, 25);
                assert_eq!(head.lines().count(), 20);
            }
            e => panic!("{e:?}"),
        }
    }

    #[test]
    fn an_error_tool_result_is_not_ok() {
        let ev = parse(&user(
            json!([{"type":"tool_result","tool_use_id":"t","content":"boom","is_error":true}]),
        ));
        assert!(matches!(&ev[0], Event::ToolResult { ok: false, head, .. } if head == "boom"));
    }

    #[test]
    fn text_is_cut_to_4000_characters() {
        let ev = parse(&assistant(
            json!([{"type":"text","text":"x".repeat(5000)}]),
            Value::Null,
        ));
        assert!(matches!(&ev[0], Event::Text { text, .. } if text.chars().count() == 4000));
    }

    #[test]
    fn thinking_system_rate_limit_and_unknown_lines_give_nothing() {
        let lines = [
            json!({"type":"system","subtype":"init"}).to_string(),
            json!({"type":"rate_limit_event"}).to_string(),
            json!({"type":"mystery"}).to_string(),
            json!({"nothing":1}).to_string(),
            assistant(json!([{"type":"thinking","thinking":"hmm"}]), Value::Null),
            user(json!("injected context")),
            user(json!([{"type":"text","text":"injected"}])),
        ];
        assert!(events_of(&(lines.join("\n") + "\n")).is_empty());
        // Other blocks of a line with thinking still count.
        let ev = parse(&assistant(
            json!([{"type":"thinking","thinking":"hmm"},{"type":"text","text":"ok"}]),
            Value::Null,
        ));
        assert_eq!(ev.len(), 1);
    }

    #[test]
    fn parser_keeps_newest_rate_limit_info() {
        let line = |u: f64| {
            json!({"type":"rate_limit_event","rate_limit_info":{"status":"allowed",
                "resetsAt":1795820400,"rateLimitType":"seven_day","unifiedWindows":{
                "seven_day":{"utilization":u,"resetsAt":1795820400,"status":"allowed"}}}})
            .to_string()
        };
        let text = format!("{}\n{}\n", line(0.02), line(0.4));
        let mut p = ClaudeParser::new();
        assert!(p.rate_limit().is_none());
        assert!(p.feed(&line(0.02)).is_empty());
        assert!(p.rate_limit().is_none(), "no newline yet");
        let mut p = ClaudeParser::new();
        assert!(p.feed(&text).is_empty());
        let want: Value = serde_json::from_str(&line(0.4)).unwrap();
        assert_eq!(p.rate_limit(), want.get("rate_limit_info"));
        assert!(events_of(&text).is_empty());
    }

    #[test]
    fn a_line_that_is_not_json_gives_nothing() {
        assert!(events_of("not json\n{broken\n\n").is_empty());
    }

    #[test]
    fn a_line_split_across_two_feeds_is_parsed_once() {
        let line = assistant(json!([{"type":"text","text":"hello"}]), Value::Null);
        let (a, b) = line.split_at(line.len() / 2);
        let mut p = ClaudeParser::new();
        assert!(p.feed(a).is_empty());
        assert_eq!(p.feed(&format!("{b}\n")).len(), 1);
        assert!(p.finish().is_empty());
        // A last line with no newline comes out at finish.
        let mut p = ClaudeParser::new();
        assert!(p.feed(&line).is_empty());
        assert_eq!(p.finish().len(), 1);
    }

    #[test]
    fn a_multibyte_character_survives_any_split() {
        let line = assistant(
            json!([{"type":"text","text":"héllo → 日本語 😀"}]),
            Value::Null,
        ) + "\n";
        for i in (0..=line.len()).filter(|i| line.is_char_boundary(*i)) {
            let mut p = ClaudeParser::new();
            let mut ev = p.feed(&line[..i]);
            ev.extend(p.feed(&line[i..]));
            ev.extend(p.finish());
            assert_eq!(ev.len(), 1, "split at {i}");
            assert!(matches!(&ev[0], Event::Text { text, .. } if text == "héllo → 日本語 😀"));
        }
    }

    #[test]
    fn seq_is_the_same_for_one_feed_and_for_many() {
        let text = [
            assistant(
                json!([tool_use("a", "Bash", json!({"command":"ls"})), {"type":"text","text":"t"}]),
                Value::Null,
            ),
            user(json!([{"type":"tool_result","tool_use_id":"a","content":"x"}])),
            json!({"type":"result","subtype":"success","num_turns":2,"total_cost_usd":0.5})
                .to_string(),
        ]
        .join("\n")
            + "\n";
        let whole = events_of(&text);
        assert_eq!(whole.len(), 4);
        // Feed in chunks of about 7 bytes, moved on to the next character boundary.
        let mut p2 = ClaudeParser::new();
        let mut many2 = Vec::new();
        let mut start = 0;
        while start < text.len() {
            let mut end = (start + 7).min(text.len());
            while !text.is_char_boundary(end) {
                end += 1;
            }
            many2.extend(p2.feed(&text[start..end]));
            start = end;
        }
        assert_eq!(whole, many2);
    }

    #[test]
    fn a_sub_agent_event_carries_its_parent() {
        let ev = parse(&assistant(
            json!([{"type":"text","text":"x"}]),
            json!("toolu_p"),
        ));
        assert!(matches!(&ev[0], Event::Text { parent: Some(p), .. } if p == "toolu_p"));
    }

    #[test]
    fn control_characters_are_removed() {
        let ev = parse(&assistant(
            json!([{"type":"text","text":"a\u{1b}[31mb\u{7}\tc\nd"},
                   tool_use("t","Bash",json!({"command":"x\u{1b}y\tz"}))]),
            Value::Null,
        ));
        assert!(matches!(&ev[0], Event::Text { text, .. } if text == "a[31mb\tc\nd"));
        assert!(matches!(&ev[1], Event::Tool { summary, .. } if summary == "xyz"));
        let out = OutputParser::new("stdout").feed("a\u{1b}b\tc\r\n");
        assert!(matches!(&out[0], Event::Output { text, .. } if text == "abc"));
    }

    #[test]
    fn identifiers_are_cleaned_and_cut_to_200() {
        let long = format!("a\u{1b}{}", "b".repeat(500));
        let ev = parse(&assistant(
            json!([tool_use(&long, &long, json!({"command":"x"}))]),
            json!(long),
        ));
        let want = format!("a{}", "b".repeat(199));
        assert!(
            matches!(&ev[0], Event::Tool { id, parent: Some(p), tool, .. }
            if *id == want && *p == want && *tool == want)
        );
        let ev = parse(&user(
            json!([{"type":"tool_result","tool_use_id":long,"content":"x"}]),
        ));
        assert!(matches!(&ev[0], Event::ToolResult { r#for, .. } if *r#for == want));
        let ev = parse(&json!({"type":"result","subtype":long}).to_string());
        assert!(matches!(&ev[0], Event::End { outcome, .. } if *outcome == want));
    }

    #[test]
    fn an_empty_string_does_not_win_the_summary() {
        let ev = parse(&assistant(
            json!([
                tool_use("t", "Read", json!({"file_path":"","path":"/p"})),
                tool_use("u", "Odd", json!({"a":"","b":"second"}))
            ]),
            Value::Null,
        ));
        assert!(matches!(&ev[0], Event::Tool { summary, .. } if summary == "/p"));
        assert!(matches!(&ev[1], Event::Tool { summary, .. } if summary == "second"));
    }

    #[test]
    fn a_missing_non_string_or_empty_text_block_gives_no_event() {
        let ev = parse(&assistant(
            json!([{"type":"text"},{"type":"text","text":5},{"type":"text","text":""},
                   {"type":"text","text":"\u{7}"}]),
            Value::Null,
        ));
        assert!(ev.is_empty());
    }

    #[test]
    fn a_line_over_4_mb_is_skipped_with_a_note() {
        let ok = assistant(json!([{"type":"text","text":"after"}]), Value::Null);
        let big = "x".repeat(MAX_LINE_BYTES + 10);
        // Chunked: the long line never ends inside the first feeds.
        let mut p = ClaudeParser::new();
        let mut ev = Vec::new();
        for c in big.as_bytes().chunks(1 << 20) {
            ev.extend(p.feed(std::str::from_utf8(c).unwrap()));
            assert!(p.pending_len() <= MAX_LINE_BYTES + (1 << 20));
        }
        ev.extend(p.feed(&format!("more\n{ok}\n")));
        assert_eq!(ev.len(), 2);
        assert!(
            matches!(&ev[0], Event::Note { seq: 1, text } if text == "one long line was skipped")
        );
        assert!(matches!(&ev[1], Event::Text { seq: 2, .. }));
        // The whole long line in one feed also gives one note.
        let ev = events_of(&format!("{big}\n{ok}\n"));
        assert_eq!(ev.len(), 2);
        assert!(matches!(&ev[0], Event::Note { .. }));
    }

    #[test]
    fn outcome_of_names_an_error_success_an_error() {
        assert_eq!(outcome_of("success", false), "success");
        assert_eq!(outcome_of("success", true), "error");
        assert_eq!(outcome_of("error_max_turns", true), "error_max_turns");
    }

    #[test]
    fn the_result_line_becomes_an_end_event() {
        let ev = parse(
            r#"{"type":"result","subtype":"success","is_error":false,"num_turns":34,"total_cost_usd":1.2}"#,
        );
        assert_eq!(
            ev,
            vec![Event::End {
                seq: 1,
                turns: Some(34),
                cost_usd: Some(1.2),
                outcome: "success".into(),
                duration_ms: None,
            }]
        );
        let ev = parse(r#"{"type":"result","subtype":"success","is_error":true}"#);
        assert!(
            matches!(&ev[0], Event::End { outcome, turns: None, cost_usd: None, .. } if outcome == "error")
        );
        let ev = parse(r#"{"type":"result","subtype":"error_max_turns","is_error":true}"#);
        assert!(matches!(&ev[0], Event::End { outcome, .. } if outcome == "error_max_turns"));
    }

    #[test]
    fn output_lines_become_output_events_cut_to_2000() {
        let mut p = OutputParser::new("stderr");
        let ev = p.feed(&format!("one\n{}\npart", "é".repeat(2500)));
        assert_eq!(ev.len(), 2);
        assert!(
            matches!(&ev[0], Event::Output { seq: 1, stream, text } if stream == "stderr" && text == "one")
        );
        assert!(
            matches!(&ev[1], Event::Output { seq: 2, text, .. } if text.chars().count() == 2000)
        );
        let ev = p.finish();
        assert!(matches!(&ev[0], Event::Output { seq: 3, text, .. } if text == "part"));
    }

    #[test]
    fn events_serialize_with_the_spec_field_names() {
        let cases: Vec<(Event, Value)> = vec![
            (
                Event::Tool {
                    seq: 1,
                    id: "t".into(),
                    parent: None,
                    tool: "Bash".into(),
                    summary: "ls".into(),
                    diff: None,
                    todos: None,
                    to: None,
                    description: None,
                },
                json!({"seq":1,"kind":"tool","id":"t","parent":null,"tool":"Bash","summary":"ls"}),
            ),
            (
                Event::ToolResult {
                    seq: 2,
                    r#for: "t".into(),
                    parent: Some("p".into()),
                    ok: true,
                    head: "h".into(),
                    lines: 1,
                    agent_id: None,
                },
                json!({"seq":2,"kind":"tool_result","for":"t","parent":"p","ok":true,"head":"h","lines":1}),
            ),
            (
                Event::Text {
                    seq: 3,
                    parent: None,
                    text: "x".into(),
                },
                json!({"seq":3,"kind":"text","parent":null,"text":"x"}),
            ),
            (
                Event::Output {
                    seq: 4,
                    stream: "stdout".into(),
                    text: "o".into(),
                },
                json!({"seq":4,"kind":"output","stream":"stdout","text":"o"}),
            ),
            (
                Event::End {
                    seq: 5,
                    turns: Some(3),
                    cost_usd: Some(1.5),
                    outcome: "success".into(),
                    duration_ms: None,
                },
                json!({"seq":5,"kind":"end","turns":3,"cost_usd":1.5,"outcome":"success"}),
            ),
            (
                Event::Note {
                    seq: 6,
                    text: "n".into(),
                },
                json!({"seq":6,"kind":"note","text":"n"}),
            ),
            (
                Event::Step {
                    index: 1,
                    total: 4,
                    name: "build".into(),
                    attempt: 2,
                    job: Some("j7".into()),
                    claude: true,
                    first_line: Default::default(),
                    steering: false,
                    held: false,
                    ready: None,
                },
                json!({"kind":"step","index":1,"total":4,"name":"build","attempt":2,"job":"j7","claude":true,"first_line":"prompt"}),
            ),
            (
                Event::User {
                    seq: 7,
                    text: "hi".into(),
                    at: None,
                    to: None,
                    images: vec![],
                },
                json!({"seq":7,"kind":"user","text":"hi"}),
            ),
            (
                Event::Waiting { why: "q".into() },
                json!({"kind":"waiting","why":"q"}),
            ),
        ];
        for (ev, want) in cases {
            assert_eq!(serde_json::to_value(&ev).unwrap(), want);
        }
    }

    /// An `Agent` result as claude 2.1.331 prints it (seen in a sandbox, 2026-11-25).
    const AGENT_RESULT: &str = "Async agent launched successfully. (This tool result is \
        internal metadata \u{2014} never quote or paste any part of it, including the agentId \
        below, into a user-facing reply.)\nagentId: aaccb4c0c92de9aed (internal ID - do not \
        mention to user. Use SendMessage with to: 'aaccb4c0c92de9aed', summary: '<5-10 word \
        recap>' to continue this agent.)\nThe agent is working in the background. You will be \
        notified automatically when it completes.";

    #[test]
    fn an_agent_result_carries_the_sub_agent_id() {
        let ev = parse(&user(json!([{"type":"tool_result","tool_use_id":"t",
            "content":[{"type":"text","text":AGENT_RESULT}]}])));
        assert!(
            matches!(&ev[0], Event::ToolResult { agent_id: Some(a), .. } if a == "aaccb4c0c92de9aed"),
            "{ev:?}"
        );
        let v = serde_json::to_value(&ev[0]).unwrap();
        assert_eq!(v["agent_id"], "aaccb4c0c92de9aed");
    }

    #[test]
    fn a_result_without_an_agent_id_has_none() {
        for content in [
            "plain output",
            "the agentId below",
            "agentId: ",
            "agentId: bad!id (x)",
            &format!("agentId: {}", "a".repeat(65)),
        ] {
            let ev = parse(&user(
                json!([{"type":"tool_result","tool_use_id":"t","content":content}]),
            ));
            assert!(
                matches!(&ev[0], Event::ToolResult { agent_id: None, .. }),
                "{content}: {ev:?}"
            );
            let v = serde_json::to_value(&ev[0]).unwrap();
            assert!(v.get("agent_id").is_none(), "{content}");
        }
    }

    #[test]
    fn a_send_message_call_carries_its_target() {
        let ev = parse(&assistant(
            json!([
                tool_use(
                    "s",
                    "SendMessage",
                    json!({"to":"a6f2\u{1b}fde616f365df0","message":"x"})
                ),
                tool_use("b", "Bash", json!({"command":"ls","to":"nobody"}))
            ]),
            Value::Null,
        ));
        assert!(
            matches!(&ev[0], Event::Tool { to: Some(t), .. } if t == "a6f2fde616f365df0"),
            "{ev:?}"
        );
        assert!(matches!(&ev[1], Event::Tool { to: None, .. }));
        assert_eq!(
            serde_json::to_value(&ev[0]).unwrap()["to"],
            "a6f2fde616f365df0"
        );
        assert!(serde_json::to_value(&ev[1]).unwrap().get("to").is_none());
    }

    #[test]
    fn an_agent_call_carries_its_description_and_keeps_its_summary() {
        let ev = parse(&assistant(
            json!([
                tool_use(
                    "a",
                    "Agent",
                    json!({"description":"find auth","prompt":"long"})
                ),
                tool_use(
                    "b",
                    "Agent",
                    json!({"prompt":"look\nmore","subagent_type":"x"})
                ),
                tool_use("c", "Bash", json!({"command":"ls","description":"list"}))
            ]),
            Value::Null,
        ));
        assert!(
            matches!(&ev[0], Event::Tool { summary, description: Some(d), .. }
                if summary == "find auth" && d == "find auth"),
            "{ev:?}"
        );
        // No description: the summary is the whole prompt, its lines joined.
        assert!(
            matches!(&ev[1], Event::Tool { summary, description: None, .. } if summary == "look \u{21b5} more"),
            "{ev:?}"
        );
        assert!(matches!(
            &ev[2],
            Event::Tool {
                description: None,
                ..
            }
        ));
        assert_eq!(
            serde_json::to_value(&ev[0]).unwrap()["description"],
            "find auth"
        );
        assert!(
            serde_json::to_value(&ev[1])
                .unwrap()
                .get("description")
                .is_none()
        );
    }

    #[test]
    fn relay_text_reads_as_specified() {
        assert_eq!(
            relay_text("find \"auth\"", "a6f2fde616f365df0", "use the cookie"),
            "The owner says to sub-agent \"find 'auth'\" (agent id a6f2fde616f365df0): \
             use the cookie. Forward it to that sub-agent with SendMessage, unchanged, \
             then continue."
        );
    }

    #[test]
    fn relay_text_round_trips_through_parse_relay() {
        for text in [
            "use the cookie",
            "say \"hi\"",
            "two\nlines",
            "odd). Forward it to that sub-agent with SendMessage, unchanged, then continue.",
            "",
        ] {
            let line = relay_text("find \"auth\"", "a6f2-x_9", text);
            assert_eq!(
                parse_relay(&line),
                Some(("find 'auth'".into(), "a6f2-x_9".into(), text.into())),
                "{line}"
            );
        }
        assert_eq!(parse_relay("use the cookie"), None);
        assert_eq!(
            parse_relay("The owner says to sub-agent \"n\" (agent id a b): t."),
            None
        );
    }

    #[test]
    fn session_lines_skip_bookkeeping_meta_and_map_sidechains_to_their_agent() {
        let mut p = ClaudeParser::new();
        let lines = [
            json!({"type":"summary","summary":"s"}),
            json!({"type":"file-history-snapshot","snapshot":{}}),
            json!({"type":"system","subtype":"informational","content":"hi"}),
            json!({"type":"user","isSidechain":false,"isMeta":true,
                "message":{"role":"user","content":[{"type":"text","text":"body"}]}}),
            json!({"type":"user","isSidechain":false,
                "message":{"role":"user","content":"do it"}}),
            json!({"type":"assistant","isSidechain":true,"agentId":"a1",
                "message":{"id":"m","content":[{"type":"text","text":"sub"}]}}),
            json!({"type":"user","isSidechain":true,"agentId":"a1",
                "message":{"role":"user","content":"sub prompt"}}),
        ];
        let text: String = lines.iter().map(|l| format!("{l}\n")).collect();
        let ev = p.feed(&text);
        assert_eq!(ev.len(), 2, "{ev:?}");
        assert!(matches!(&ev[0], Event::User { text, .. } if text == "do it"));
        assert!(matches!(&ev[1], Event::Text { parent: Some(a), text, .. }
            if a == "a1" && text == "sub"));
    }
}
