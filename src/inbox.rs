//! Messages typed to a running agent: the line written to its inbox file, the scan of
//! claude's output that tells which messages it has read, and the per-ticket state.

use std::collections::BTreeMap;
use std::fmt;

use serde::{Deserialize, Serialize};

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

/// Most images one message carries.
pub const MAX_IMAGES: usize = 4;
/// The largest image, in bytes: its base64 is then at most 5 MiB, the Claude API's limit
/// for one image.
pub const MAX_IMAGE_BYTES: usize = 5 * 1024 * 1024 / 4 * 3;
/// The largest body of a message with images: the most images, each the largest as
/// base64, and room for the text.
pub const MESSAGE_BODY_BYTES: usize = MAX_IMAGES * (MAX_IMAGE_BYTES / 3 * 4) + 64 * 1024;
/// The longest image name kept.
const IMAGE_NAME_CHARS: usize = 100;

/// An image the owner sends with a message: its name and its bytes.
#[derive(Debug, Clone, PartialEq)]
pub struct NewImage {
    pub name: String,
    pub media_type: &'static str,
    pub data: Vec<u8>,
}

/// An image as a client sends it: base64 data, an optional name and media type.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct ImageIn {
    /// A name to show it by, such as its file name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// image/png, image/jpeg, image/gif or image/webp; when given it must match the data.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media_type: Option<String>,
    /// The image file, base64 encoded.
    pub data: String,
}

/// The media type of an image Claude accepts, told by its first bytes (never its name).
pub fn image_type(b: &[u8]) -> Option<&'static str> {
    if b.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if b.starts_with(b"\xff\xd8\xff") {
        Some("image/jpeg")
    } else if b.starts_with(b"GIF87a") || b.starts_with(b"GIF89a") {
        Some("image/gif")
    } else if b.len() >= 12 && &b[..4] == b"RIFF" && &b[8..12] == b"WEBP" {
        Some("image/webp")
    } else {
        None
    }
}

/// The file extension for an image's media type.
pub fn image_ext(media_type: &str) -> &'static str {
    match media_type {
        "image/jpeg" => "jpg",
        "image/gif" => "gif",
        "image/webp" => "webp",
        _ => "png",
    }
}

/// A name to show image `n` (from 1) by: the last part of `name` with control characters
/// removed, at most 100 characters; `image <n>` when nothing is left.
pub fn image_name(name: Option<&str>, n: usize) -> String {
    let base = name.unwrap_or("").rsplit(['/', '\\']).next().unwrap_or("");
    let clean: String = base
        .chars()
        .filter(|c| !c.is_control())
        .take(IMAGE_NAME_CHARS)
        .collect();
    let clean = clean.trim();
    if clean.is_empty() {
        format!("image {n}")
    } else {
        clean.to_string()
    }
}

/// The longest side an image may have: the Claude API refuses a longer one.
pub const MAX_IMAGE_SIDE: u32 = 8000;
/// The long edge a larger image is scaled down to, as Claude Code does: past it the API
/// scales it down anyway, and a session with many images stays small.
pub const IMAGE_LONG_EDGE: u32 = 1568;

/// Decodes and checks a message's images: at most [`MAX_IMAGES`], each valid base64 (ASCII
/// blanks and line breaks are ignored) of a PNG, JPEG, GIF or WebP file (told by its bytes)
/// of at most [`MAX_IMAGE_BYTES`] that decodes whole, no side over [`MAX_IMAGE_SIDE`]; a
/// given media type must match. One with a side over [`IMAGE_LONG_EDGE`] is scaled down
/// to it and encoded again in its own format. It decodes images: call it off the async
/// threads.
pub fn check_images(images: &[ImageIn]) -> Result<Vec<NewImage>, MessageError> {
    use base64::Engine;
    if images.len() > MAX_IMAGES {
        return Err(MessageError::Image(format!(
            "a message carries at most {MAX_IMAGES} images"
        )));
    }
    let mut out = Vec::new();
    for (i, im) in images.iter().enumerate() {
        let n = i + 1;
        let bad = |why: &str| MessageError::Image(format!("image {n}: {why}"));
        let b64: Vec<u8> = im
            .data
            .bytes()
            .filter(|b| !b.is_ascii_whitespace())
            .collect();
        // Its decoded size is at least this, so a huge one is refused before decoding.
        if b64.len() / 4 * 3 > MAX_IMAGE_BYTES + 3 {
            return Err(bad(&too_large()));
        }
        let data = base64::engine::general_purpose::STANDARD
            .decode(&b64)
            .map_err(|_| bad("not valid base64"))?;
        if data.len() > MAX_IMAGE_BYTES {
            return Err(bad(&too_large()));
        }
        let media_type =
            image_type(&data).ok_or_else(|| bad("not a PNG, JPEG, GIF or WebP image"))?;
        if let Some(t) = im.media_type.as_deref()
            && t != media_type
        {
            return Err(bad(&format!("the data is {media_type}, not {t}")));
        }
        let data = fit_image(data, media_type).map_err(|e| bad(&e))?;
        out.push(NewImage {
            name: image_name(im.name.as_deref(), n),
            media_type,
            data,
        });
    }
    Ok(out)
}

/// `data`, an image of `media_type`, decoded whole to tell it is sound; scaled down to a
/// long edge of [`IMAGE_LONG_EDGE`] and encoded again in its format when it is larger
/// (a GIF keeps its first frame), else returned as it is.
fn fit_image(data: Vec<u8>, media_type: &str) -> Result<Vec<u8>, String> {
    use image::{ImageFormat, ImageReader};
    use std::io::Cursor;
    const UNREADABLE: &str = "cannot be read (corrupt or cut short)";
    let format = match media_type {
        "image/jpeg" => ImageFormat::Jpeg,
        "image/gif" => ImageFormat::Gif,
        "image/webp" => ImageFormat::WebP,
        _ => ImageFormat::Png,
    };
    let (w, h) = ImageReader::with_format(Cursor::new(&data), format)
        .into_dimensions()
        .map_err(|_| UNREADABLE.to_string())?;
    if w > MAX_IMAGE_SIDE || h > MAX_IMAGE_SIDE {
        return Err(format!(
            "{w}x{h} px; an image is at most {MAX_IMAGE_SIDE} px a side"
        ));
    }
    let mut reader = ImageReader::with_format(Cursor::new(&data), format);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_IMAGE_SIDE);
    limits.max_image_height = Some(MAX_IMAGE_SIDE);
    limits.max_alloc = Some(512 * 1024 * 1024);
    reader.limits(limits);
    let img = reader.decode().map_err(|_| UNREADABLE.to_string())?;
    if w.max(h) <= IMAGE_LONG_EDGE {
        return Ok(data);
    }
    let img = img.resize(
        IMAGE_LONG_EDGE,
        IMAGE_LONG_EDGE,
        image::imageops::FilterType::Triangle,
    );
    let mut out = Cursor::new(Vec::new());
    let written = match format {
        ImageFormat::Jpeg => image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 85)
            .encode_image(&image::DynamicImage::ImageRgb8(img.to_rgb8())),
        ImageFormat::Png => img.write_to(&mut out, format),
        _ => image::DynamicImage::ImageRgba8(img.to_rgba8()).write_to(&mut out, format),
    };
    written.map_err(|e| format!("cannot be scaled down: {e}"))?;
    let out = out.into_inner();
    if out.len() > MAX_IMAGE_BYTES {
        return Err(format!("{} once scaled down", too_large()));
    }
    Ok(out)
}

/// A PNG of `w` by `h` pixels, plain or of noise (which does not compress); for tests.
#[doc(hidden)]
pub fn sample_png(w: u32, h: u32, noise: bool) -> Vec<u8> {
    let mut seed = 0x2545_f491_u32;
    let img = image::RgbImage::from_fn(w, h, |x, y| {
        if noise {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            let b = seed.to_le_bytes();
            image::Rgb([b[0], b[1], b[2]])
        } else {
            image::Rgb([(x % 256) as u8, (y % 256) as u8, 90])
        }
    });
    let mut out = std::io::Cursor::new(Vec::new());
    img.write_to(&mut out, image::ImageFormat::Png)
        .expect("a PNG encodes");
    out.into_inner()
}

fn too_large() -> String {
    format!("larger than {} KB", MAX_IMAGE_BYTES / 1024)
}

/// `bytes` as a client shows it: `120 KB`, `2.4 MB`.
pub fn size_text(bytes: u64) -> String {
    if bytes < 1024 * 1024 {
        format!("{} KB", bytes.div_ceil(1024))
    } else {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    }
}

/// The text block before an image in a message line: it names the image to the agent,
/// and tells a client what to show for it.
pub fn image_label(name: &str) -> String {
    format!("[image: {name}]")
}

/// The name in an [`image_label`] text.
pub fn label_name(text: &str) -> Option<&str> {
    text.strip_prefix("[image: ")?.strip_suffix(']')
}

/// An image a message line carries: the file in the sandbox, its media type and name.
#[derive(Debug, Clone, PartialEq)]
pub struct LineImage {
    pub path: String,
    pub media_type: String,
    pub name: String,
}

/// A stream-json user line for `text` with `images`, in parts for a script that builds it
/// in the sandbox ([`APPEND_IMAGES_SCRIPT`]): JSON text, then each image's file path and
/// the JSON text after it. The script puts each file's base64 between, so the image data
/// never travels as an argument. The content is each image after its [`image_label`],
/// then `text` (left out when empty). With no images: the one part [`user_line`].
pub fn user_line_parts(text: &str, images: &[LineImage]) -> Vec<String> {
    if images.is_empty() {
        return vec![user_line(text)];
    }
    let mut out = Vec::new();
    let mut cur = String::from(r#"{"message":{"content":["#);
    for (i, im) in images.iter().enumerate() {
        if i > 0 {
            cur.push(',');
        }
        cur.push_str(&serde_json::json!({"type":"text","text":image_label(&im.name)}).to_string());
        cur.push_str(r#",{"source":{"data":""#);
        out.push(std::mem::take(&mut cur));
        out.push(im.path.clone());
        cur = format!(
            r#"","media_type":{},"type":"base64"}},"type":"image"}}"#,
            serde_json::Value::from(im.media_type.as_str())
        );
    }
    if !text.is_empty() {
        cur.push(',');
        cur.push_str(&serde_json::json!({"type":"text","text":text}).to_string());
    }
    cur.push_str(r#"],"role":"user"},"type":"user"}"#);
    out.push(cur);
    out
}

/// A shell function `mh_line`: prints its first argument, then for each pair after it
/// (until `--` or the end) the base64 of the file the pair names and the pair's text, then
/// a newline; it sets `n` to how many arguments it used. A file it cannot read stops it
/// with status 4.
macro_rules! mh_line_fn {
    () => {
        r#"mh_line() { printf '%s' "$1"; n=1; shift
while [ $# -ge 2 ] && [ "$1" != -- ]; do
[ -f "$1" ] && [ -r "$1" ] || { echo "cannot read image $1" >&2; return 4; }
base64 < "$1" | tr -d '\r\n' && printf '%s' "$2" || return 4
n=$((n + 2)); shift 2
done
printf '\n'; }"#
    };
}
pub(crate) use mh_line_fn;

/// Appends a line built from parts ([`user_line_parts`], `$2` on) to the inbox `$1`,
/// which must exist: built whole in a file beside it first, so a file it cannot read
/// leaves the inbox as it was.
pub const APPEND_IMAGES_SCRIPT: &str = concat!(
    r#"[ -f "$1" ] || { echo "no inbox" >&2; exit 3; }
f=$1 t=$1.part.$$
shift
"#,
    mh_line_fn!(),
    r#"
mh_line "$@" > "$t" && cat -- "$t" >> "$f"; s=$?; rm -f -- "$t"; exit "$s""#
);

/// The argv that appends the line of `text` with `images` to `inbox`: the text-only
/// script without images, else [`APPEND_IMAGES_SCRIPT`] with the parts.
pub fn append_argv(inbox: &str, text: &str, images: &[LineImage]) -> Vec<String> {
    let parts = user_line_parts(text, images);
    let script = if images.is_empty() {
        APPEND_SCRIPT
    } else {
        APPEND_IMAGES_SCRIPT
    };
    ["sh", "-c", script, "sh", inbox]
        .map(String::from)
        .into_iter()
        .chain(parts)
        .collect()
}

/// Prints how many lines of the inbox `$1` claude will replay: all but those whose text
/// starts with `/`, which claude runs as a command and never replays (a line written
/// before such messages were refused would otherwise keep the step waiting forever).
/// `grep -c` prints `0` and exits 1 when nothing matches; a missing file prints nothing.
pub const COUNT_SCRIPT: &str =
    r#"[ -f "$1" ] || exit 3; grep -c -v '^{"message":{"content":"/' "$1" || true"#;

/// Counts replayed messages in claude output and notes a `result` after the last of them,
/// the sub-agents started and the ones main sent a message to.
#[derive(Default)]
pub struct InboxScan {
    parser: ClaudeParser,
    replayed: u32,
    /// The outcome of a `result` seen after the last replay.
    result: Option<String>,
    /// `Agent`/`Task` call id to its description, when it has one.
    calls: BTreeMap<String, Option<String>>,
    /// Each sub-agent id seen, in order, with its call's description.
    agents: Vec<(String, Option<String>)>,
    /// Each of main's `SendMessage` calls, in order: its `to`, and how many replays came before it.
    sends: Vec<(String, u32)>,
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
                Event::Tool {
                    id,
                    tool,
                    description,
                    ..
                } if matches!(tool.as_str(), "Agent" | "Task") => {
                    self.calls.insert(id, description);
                }
                Event::Tool {
                    parent: None,
                    to: Some(to),
                    ..
                } => {
                    self.sends.push((to, self.replayed));
                }
                Event::ToolResult {
                    r#for,
                    agent_id: Some(agent),
                    ..
                } => {
                    if let Some(d) = self.calls.get(&r#for)
                        && !self.agents.iter().any(|(a, _)| *a == agent)
                    {
                        self.agents.push((agent, d.clone()));
                    }
                }
                _ => {}
            }
        }
    }

    pub fn replayed(&self) -> u32 {
        self.replayed
    }

    /// Main's `SendMessage` calls, in order: the id each went to, and how many replays
    /// came before it.
    pub fn sends(&self) -> &[(String, u32)] {
        &self.sends
    }

    /// Each sub-agent seen (id, name): its call's description, else `sub-agent N` by its
    /// order here.
    pub fn subagents(&self) -> Vec<(String, String)> {
        self.agents
            .iter()
            .enumerate()
            .map(|(n, (id, d))| {
                let name = d.clone().unwrap_or_else(|| format!("sub-agent {}", n + 1));
                (id.clone(), name)
            })
            .collect()
    }

    /// Each sub-agent seen (id, description), in order.
    pub fn seen_agents(&self) -> &[(String, Option<String>)] {
        &self.agents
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
    /// The lines the inbox held before any message here was written.
    base: u32,
    /// What the last scan saw: main's `SendMessage` calls, and the sub-agents.
    sends: Vec<(String, u32)>,
    agents: Vec<(String, Option<String>)>,
}

/// What [`Inbox::close`] tells of the messages written.
#[derive(Debug, Clone, PartialEq)]
pub struct Closed {
    /// How many messages claude never read.
    pub unread: u32,
    /// The texts known of those.
    pub texts: Vec<String>,
    /// Messages for a sub-agent (agent id, text) main read but never forwarded to it: a
    /// relay is forwarded by a `SendMessage` to its sub-agent after its replay, and each
    /// one forwards one relay, oldest first.
    pub unforwarded: Vec<(String, String)>,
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
            base: written,
            sends: Vec::new(),
            agents: Vec::new(),
        }
    }

    /// Notes what `scan` saw so far.
    fn note(&mut self, scan: &InboxScan) {
        self.replayed = scan.replayed();
        if self.sends.len() != scan.sends.len() {
            self.sends = scan.sends.clone();
        }
        if self.agents.len() != scan.agents.len() {
            self.agents = scan.agents.clone();
        }
    }

    /// Each sub-agent the step's output showed so far (id, description), in order.
    pub fn seen_agents(&self) -> &[(String, Option<String>)] {
        &self.agents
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
        self.wrote(q.shown(), q.target.clone());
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
        self.note(scan);
        if self.replayed >= 1 {
            self.accepting = true;
        }
        self.admit()
    }

    pub fn seen(&mut self, scan: &InboxScan) -> Option<bool> {
        self.note(scan);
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
        self.note(scan);
        self.closing = true;
        Some(outcome == "success")
    }

    /// Stops admitting; tells how many messages claude never read, the texts known of
    /// them, and the messages for a sub-agent it read that main never forwarded.
    pub fn close(&mut self) -> Closed {
        self.closing = true;
        let unread = self.written.saturating_sub(self.replayed);
        let take = (unread as usize).min(self.sent.len());
        let (read, unread_sent) = self.sent.split_at(self.sent.len() - take);
        let texts = unread_sent.iter().map(|(t, _)| t.clone()).collect();
        let mut used = vec![false; self.sends.len()];
        let mut unforwarded = Vec::new();
        for (n, (t, to)) in read.iter().enumerate() {
            let Some(to) = to else { continue };
            // The replays before this message's: the lines written before it.
            let at = self
                .base
                .saturating_add(u32::try_from(n).unwrap_or(u32::MAX));
            let send = self
                .sends
                .iter()
                .enumerate()
                .position(|(i, (a, before))| !used[i] && a == to && *before > at);
            match send {
                Some(i) => used[i] = true,
                None => unforwarded.push((to.clone(), t.clone())),
            }
        }
        Closed {
            unread,
            texts,
            unforwarded,
        }
    }
}

/// Where a message the owner sent went.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Sent {
    /// Into the running Claude step.
    Sent,
    /// Queued for the next Claude step, or the follow-up that comes next.
    Queued,
    /// It started a follow-up run or a quick turn.
    Started,
    /// Queued while the session is busy: typed at its next idle stop.
    Held,
}

#[derive(Debug, Clone, PartialEq)]
pub enum MessageError {
    Empty,
    TooLong,
    /// A message for a sub-agent: they are reached through the session.
    BadAgent,
    /// The text starts with `/`: claude would take it as one of its commands.
    SlashCommand,
    /// An image is not one that can be sent, or there are too many.
    Image(String),
    /// The text starts with `<task-notification>`: the session would take it as Claude's
    /// own sub-agent turn, neither steering nor an answer.
    Reserved,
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
            Self::BadAgent => write!(f, "sub-agents are reached through the session"),
            Self::SlashCommand => write!(
                f,
                "a message cannot start with /: claude commands do not work for an agent run by millhouse"
            ),
            Self::Image(why) => write!(f, "{why}"),
            Self::Reserved => write!(
                f,
                "a message cannot start with <task-notification>: the session takes it as Claude's own"
            ),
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

    fn count(lines: &[String]) -> String {
        let dir = std::env::temp_dir().join(format!("mh-count-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join(format!("inbox-{}.jsonl", lines.len()));
        std::fs::write(
            &f,
            lines.iter().map(|l| format!("{l}\n")).collect::<String>(),
        )
        .unwrap();
        let o = std::process::Command::new("sh")
            .args(["-c", COUNT_SCRIPT, "sh"])
            .arg(&f)
            .output()
            .unwrap();
        std::fs::remove_file(&f).unwrap();
        assert!(o.status.success(), "{o:?}");
        String::from_utf8(o.stdout).unwrap().trim().to_string()
    }

    #[test]
    fn the_count_leaves_out_lines_claude_runs_as_commands() {
        // T-0008's inbox: the prompt, a `/btw` line claude never replayed, two messages.
        let lines = [
            user_line("You are carrying out one step"),
            user_line("/btw how much is 5x2"),
            user_line("how much is 5x2"),
            user_line("and how much is 2**3"),
        ];
        assert_eq!(count(&lines), "3");
        assert_eq!(count(&lines[1..2]), "0");
        assert_eq!(count(&[user_line("a/b"), user_line(" /x")]), "2");
        // the shape the count relies on: the text is the first thing on the line
        assert!(user_line("/x").starts_with(r#"{"message":{"content":"/"#));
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

    /// A small PNG: the signature, then filler.
    fn png(len: usize) -> Vec<u8> {
        let mut b = b"\x89PNG\r\n\x1a\n".to_vec();
        b.resize(len, 7);
        b
    }

    /// Runs `argv` (an [`append_argv`]) with the host's `sh`.
    fn run_append(argv: &[String]) -> std::process::Output {
        std::process::Command::new(&argv[0])
            .args(&argv[1..])
            .output()
            .unwrap()
    }

    #[test]
    fn an_image_line_is_built_in_the_sandbox_as_one_json_line() {
        use base64::Engine;
        let dir = tempfile::tempdir().unwrap();
        let inbox = dir.path().join("inbox.jsonl");
        std::fs::write(&inbox, format!("{}\n", user_line("prompt"))).unwrap();
        let (a, b) = (dir.path().join("a b.png"), dir.path().join("c.gif"));
        std::fs::write(&a, png(70_000)).unwrap();
        std::fs::write(&b, b"GIF89a-tiny").unwrap();
        let pwned = dir.path().join("pwned");
        let text = format!("look \"here\" $(touch {}) `x`\nline 2", pwned.display());
        let images = [
            LineImage {
                path: a.display().to_string(),
                media_type: "image/png".into(),
                name: "shot \"1\".png".into(),
            },
            LineImage {
                path: b.display().to_string(),
                media_type: "image/gif".into(),
                name: "c.gif".into(),
            },
        ];
        let argv = append_argv(&inbox.display().to_string(), &text, &images);
        assert_eq!(argv[2], APPEND_IMAGES_SCRIPT);
        // The argv carries the paths, never the data.
        assert!(argv.iter().all(|x| x.len() < 1000), "{argv:?}");
        assert!(argv.contains(&a.display().to_string()));
        let out = run_append(&argv);
        assert!(out.status.success(), "{out:?}");
        assert!(!pwned.exists());
        let all = std::fs::read_to_string(&inbox).unwrap();
        let lines: Vec<&str> = all.lines().collect();
        assert_eq!(lines.len(), 2);
        assert!(all.ends_with('\n'));
        let v: serde_json::Value = serde_json::from_str(lines[1]).unwrap();
        assert_eq!(v["type"], "user");
        assert_eq!(v["message"]["role"], "user");
        let c = v["message"]["content"].as_array().unwrap();
        assert_eq!(c.len(), 5);
        assert_eq!(
            c[0],
            serde_json::json!({"type":"text","text":"[image: shot \"1\".png]"})
        );
        assert_eq!(c[1]["type"], "image");
        assert_eq!(c[1]["source"]["type"], "base64");
        assert_eq!(c[1]["source"]["media_type"], "image/png");
        let data = base64::engine::general_purpose::STANDARD
            .decode(c[1]["source"]["data"].as_str().unwrap())
            .unwrap();
        assert_eq!(data, png(70_000));
        assert_eq!(c[2]["text"], "[image: c.gif]");
        assert_eq!(c[3]["source"]["media_type"], "image/gif");
        assert_eq!(c[4], serde_json::json!({"type":"text","text":text}));
        // Counted as a line claude replays; no part file is left.
        let o = std::process::Command::new("sh")
            .args(["-c", COUNT_SCRIPT, "sh"])
            .arg(&inbox)
            .output()
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&o.stdout).trim(), "2");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 3);
    }

    #[test]
    fn an_image_only_line_has_no_text_block() {
        let parts = user_line_parts(
            "",
            &[LineImage {
                path: "/p".into(),
                media_type: "image/png".into(),
                name: "x".into(),
            }],
        );
        assert_eq!(parts.len(), 3);
        let line = format!("{}AAAA{}", parts[0], parts[2]);
        let v: serde_json::Value = serde_json::from_str(&line).unwrap();
        assert_eq!(v["message"]["content"].as_array().unwrap().len(), 2);
        // Without images: the text-only line and script.
        assert_eq!(user_line_parts("hi", &[]), vec![user_line("hi")]);
        assert_eq!(append_argv("/i", "hi", &[])[2], APPEND_SCRIPT);
    }

    #[test]
    fn an_image_that_cannot_be_read_leaves_the_inbox_as_it_was() {
        let dir = tempfile::tempdir().unwrap();
        let inbox = dir.path().join("inbox.jsonl");
        let im = |p: &std::path::Path| LineImage {
            path: p.display().to_string(),
            media_type: "image/png".into(),
            name: "x".into(),
        };
        let missing = im(&dir.path().join("gone.png"));
        let argv = append_argv(
            &inbox.display().to_string(),
            "t",
            std::slice::from_ref(&missing),
        );
        assert_eq!(run_append(&argv).status.code(), Some(3));
        std::fs::write(&inbox, "first\n").unwrap();
        let out = run_append(&argv);
        assert_eq!(out.status.code(), Some(4), "{out:?}");
        assert!(String::from_utf8_lossy(&out.stderr).contains("cannot read image"));
        assert_eq!(std::fs::read_to_string(&inbox).unwrap(), "first\n");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn images_are_told_by_their_bytes() {
        assert_eq!(image_type(&png(20)), Some("image/png"));
        assert_eq!(image_type(b"\xff\xd8\xff\xe0rest"), Some("image/jpeg"));
        assert_eq!(image_type(b"GIF87a.."), Some("image/gif"));
        assert_eq!(image_type(b"RIFF\0\0\0\0WEBPVP8 "), Some("image/webp"));
        assert_eq!(image_type(b"RIFF\0\0\0\0WAVE"), None);
        assert_eq!(image_type(b"%PDF-1.7"), None);
        assert_eq!(image_type(b""), None);
    }

    #[test]
    fn check_images_refuses_what_cannot_be_sent() {
        use base64::Engine;
        let b64 = |b: &[u8]| base64::engine::general_purpose::STANDARD.encode(b);
        let img = |data: String| ImageIn {
            name: Some("/Users/me/Desktop/shot.png".into()),
            media_type: None,
            data,
        };
        let small = sample_png(40, 30, false);
        let ok = check_images(&[img(b64(&small))]).unwrap();
        assert_eq!(ok[0].name, "shot.png");
        assert_eq!(ok[0].media_type, "image/png");
        // Small enough: kept byte for byte.
        assert_eq!(ok[0].data, small);
        let why = |r: Result<Vec<NewImage>, MessageError>| r.unwrap_err().to_string();
        assert_eq!(
            why(check_images(&vec![img(b64(&small)); 5])),
            "a message carries at most 4 images"
        );
        assert_eq!(
            why(check_images(&[img("not base64!".into())])),
            "image 1: not valid base64"
        );
        assert_eq!(
            why(check_images(&[img(b64(&small)), img(b64(b"%PDF-1.7"))])),
            "image 2: not a PNG, JPEG, GIF or WebP image"
        );
        assert_eq!(
            why(check_images(&[img(b64(&png(MAX_IMAGE_BYTES + 1)))])),
            "image 1: larger than 3840 KB"
        );
        let mut wrong = img(b64(&small));
        wrong.media_type = Some("image/jpeg".into());
        assert_eq!(
            why(check_images(&[wrong])),
            "image 1: the data is image/png, not image/jpeg"
        );
        // The base64 of the largest image is 5 MiB, the API's limit.
        assert_eq!(b64(&png(MAX_IMAGE_BYTES)).len(), 5 * 1024 * 1024);
    }

    #[test]
    fn an_image_that_does_not_decode_whole_or_is_too_wide_is_refused() {
        use base64::Engine;
        let b64 = |b: &[u8]| base64::engine::general_purpose::STANDARD.encode(b);
        let why = |b: &[u8]| {
            check_images(&[ImageIn {
                data: b64(b),
                ..Default::default()
            }])
            .unwrap_err()
            .to_string()
        };
        // Only the signature, then filler; and a real one cut short.
        assert_eq!(
            why(&png(100)),
            "image 1: cannot be read (corrupt or cut short)"
        );
        let whole = sample_png(300, 200, true);
        assert_eq!(
            why(&whole[..whole.len() / 2]),
            "image 1: cannot be read (corrupt or cut short)"
        );
        assert_eq!(
            why(&sample_png(8001, 2, false)),
            "image 1: 8001x2 px; an image is at most 8000 px a side"
        );
    }

    #[test]
    fn a_large_image_is_scaled_down_in_its_own_format() {
        use base64::Engine;
        let b64 = |b: &[u8]| base64::engine::general_purpose::STANDARD.encode(b);
        let dims = |b: &[u8]| {
            image::ImageReader::new(std::io::Cursor::new(b))
                .with_guessed_format()
                .unwrap()
                .into_dimensions()
                .unwrap()
        };
        let one = |data: Vec<u8>| {
            check_images(&[ImageIn {
                data: b64(&data),
                ..Default::default()
            }])
            .unwrap()
            .remove(0)
        };
        let big = one(sample_png(3000, 1000, false));
        assert_eq!(big.media_type, "image/png");
        assert_eq!(image_type(&big.data), Some("image/png"));
        assert_eq!(dims(&big.data), (1568, 523));
        // A JPEG stays a JPEG.
        let rgb = image::RgbImage::from_pixel(1000, 2000, image::Rgb([200, 30, 30]));
        let mut jpg = std::io::Cursor::new(Vec::new());
        rgb.write_to(&mut jpg, image::ImageFormat::Jpeg).unwrap();
        let j = one(jpg.into_inner());
        assert_eq!(j.media_type, "image/jpeg");
        assert_eq!(image_type(&j.data), Some("image/jpeg"));
        assert_eq!(dims(&j.data), (784, 1568));
        // At the long edge exactly: untouched.
        let edge = sample_png(1568, 10, false);
        assert_eq!(one(edge.clone()).data, edge);
    }

    #[test]
    fn base64_with_line_breaks_is_taken() {
        use base64::Engine;
        let small = sample_png(20, 20, false);
        let b = base64::engine::general_purpose::STANDARD.encode(&small);
        // As `base64` on Linux wraps it: every 76 characters, and a trailing newline.
        let wrapped: String = b
            .as_bytes()
            .chunks(76)
            .map(|c| format!("{}\r\n", std::str::from_utf8(c).unwrap()))
            .collect();
        let got = check_images(&[ImageIn {
            data: format!(" {wrapped}\t"),
            ..Default::default()
        }])
        .unwrap();
        assert_eq!(got[0].data, small);
    }

    #[test]
    fn image_names_are_short_and_plain() {
        assert_eq!(image_name(Some("C:\\x\\a.png"), 1), "a.png");
        assert_eq!(image_name(Some("a\u{1b}[31m.png"), 1), "a[31m.png");
        assert_eq!(image_name(Some("  "), 2), "image 2");
        assert_eq!(image_name(None, 3), "image 3");
        assert_eq!(image_name(Some(&"x".repeat(300)), 1).len(), 100);
        assert_eq!(size_text(120 * 1024), "120 KB");
        assert_eq!(size_text(1), "1 KB");
        assert_eq!(size_text(2_516_582), "2.4 MB");
        assert_eq!(label_name(&image_label("a].png")), Some("a].png"));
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
        assert_eq!(
            ib.close(),
            Closed {
                unread: 1,
                texts: vec!["lost".to_string()],
                unforwarded: vec![]
            }
        );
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
        assert_eq!(
            ib.close(),
            Closed {
                unread: 1,
                texts: vec!["b".to_string()],
                unforwarded: vec![]
            }
        );

        let mut ib = Inbox::new("s".into(), "p".into(), "step".into(), 3);
        ib.seen(&scan(&[replay("p")]));
        assert_eq!(
            ib.close(),
            Closed {
                unread: 2,
                texts: vec![],
                unforwarded: vec![]
            }
        );
    }

    /// Main's call of tool `name` with `input`, as tool use `id`.
    fn call(id: &str, name: &str, input: serde_json::Value) -> String {
        format!(
            "{}\n",
            serde_json::json!({"type":"assistant","parent_tool_use_id":null,"message":{"content":[
                {"type":"tool_use","id":id,"name":name,"input":input}]}})
        )
    }

    /// The result of tool use `id`: a sub-agent `agent` started.
    fn started(id: &str, agent: &str) -> String {
        format!(
            "{}\n",
            serde_json::json!({"type":"user","parent_tool_use_id":null,"message":{"content":[
                {"type":"tool_result","tool_use_id":id,"content":[{"type":"text",
                 "text":format!("Async agent launched successfully.\nagentId: {agent} (internal ID)")}]}]}})
        )
    }

    fn send(id: &str, to: &str) -> String {
        call(
            id,
            "SendMessage",
            serde_json::json!({"to":to,"message":"m"}),
        )
    }

    #[test]
    fn subagents_pair_description_and_id() {
        let s = scan(&[
            call(
                "t1",
                "Agent",
                serde_json::json!({"description":"find auth","prompt":"p"}),
            ),
            call("t2", "Task", serde_json::json!({"prompt":"p"})),
            call("t3", "Bash", serde_json::json!({"command":"echo"})),
            started("t2", "b2"),
            started("t1", "a1"),
            // Not a sub-agent call: its text names no sub-agent.
            started("t3", "c3"),
            // Seen once only.
            started("t1", "a1"),
        ]);
        assert_eq!(
            s.subagents(),
            vec![
                ("b2".to_string(), "sub-agent 1".to_string()),
                ("a1".to_string(), "find auth".to_string())
            ]
        );
        assert_eq!(
            s.seen_agents(),
            [
                ("b2".to_string(), None),
                ("a1".to_string(), Some("find auth".to_string()))
            ]
        );
    }

    #[test]
    fn a_send_message_is_noted_with_the_replays_before_it() {
        let mut s = scan(&[replay("p"), send("s1", "a1"), replay("m"), send("s2", "a1")]);
        // A sub-agent's own SendMessage is not main forwarding.
        s.feed(&format!(
            "{}\n",
            serde_json::json!({"type":"assistant","parent_tool_use_id":"t1","message":{"content":[
                {"type":"tool_use","id":"s3","name":"SendMessage","input":{"to":"b2"}}]}})
        ));
        assert_eq!(s.sends(), [("a1".to_string(), 1), ("a1".to_string(), 2)]);
    }

    /// An inbox after the prompt with relays `texts` to sub-agent `a1` written, closed
    /// after the step printed `out`.
    fn closed_after(texts: &[&str], out: &[String]) -> Closed {
        let mut ib = Inbox::new("s".into(), "p".into(), "step".into(), 1);
        for t in texts {
            ib.wrote((*t).into(), Some("a1".into()));
        }
        ib.seen(&scan(out));
        ib.close()
    }

    #[test]
    fn a_relay_is_forwarded_only_by_a_send_after_its_replay() {
        let c = closed_after(
            &["use the cookie"],
            &[replay("p"), replay("r1"), send("s1", "a1")],
        );
        assert!(c.unforwarded.is_empty(), "{c:?}");
        // Main's message to that sub-agent before it read the relay forwards nothing.
        let c = closed_after(
            &["use the cookie"],
            &[replay("p"), send("s1", "a1"), replay("r1")],
        );
        assert_eq!(c.unforwarded, vec![("a1".into(), "use the cookie".into())]);
    }

    #[test]
    fn one_send_forwards_one_relay() {
        let c = closed_after(
            &["first", "second"],
            &[replay("p"), replay("r1"), replay("r2"), send("s1", "a1")],
        );
        assert_eq!(c.unforwarded, vec![("a1".into(), "second".into())]);
        // A send between the two replays forwards the first only.
        let c = closed_after(
            &["first", "second"],
            &[
                replay("p"),
                replay("r1"),
                send("s1", "a1"),
                replay("r2"),
                send("s2", "a1"),
            ],
        );
        assert!(c.unforwarded.is_empty(), "{c:?}");
    }

    #[test]
    fn a_relay_read_but_not_forwarded_is_named_at_close() {
        let mut ib = Inbox::new("s".into(), "p".into(), "step".into(), 1);
        ib.wrote("to a1".into(), Some("a1".into()));
        ib.wrote("to b2".into(), Some("b2".into()));
        ib.wrote("plain".into(), None);
        ib.wrote("to c3, unread".into(), Some("c3".into()));
        ib.seen(&scan(&[
            replay("p"),
            replay("r1"),
            replay("r2"),
            replay("plain"),
            send("s1", "b2"),
        ]));
        assert_eq!(
            ib.close(),
            Closed {
                unread: 1,
                texts: vec!["to c3, unread".into()],
                unforwarded: vec![("a1".into(), "to a1".into())],
            }
        );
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
            "sub-agents are reached through the session"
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
