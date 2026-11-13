//! Folder-backed ticket store: one Markdown file per ticket, written only by this process.

use crate::ticket::{
    Attachment, Context, HistoryEntry, Priority, Status, Ticket, neutralise_fence_lines,
};
use serde::{Deserialize, Serialize};
use std::fmt;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use time::OffsetDateTime;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StoreError {
    NotFound(String),
    Invalid(String),
    TooLarge,
    Io(String),
}

impl fmt::Display for StoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            StoreError::NotFound(what) => write!(f, "not found: {what}"),
            StoreError::Invalid(m) => write!(f, "invalid: {m}"),
            StoreError::TooLarge => write!(f, "attachment too large"),
            StoreError::Io(m) => write!(f, "io error: {m}"),
        }
    }
}

impl std::error::Error for StoreError {}

impl From<io::Error> for StoreError {
    fn from(e: io::Error) -> Self {
        StoreError::Io(e.to_string())
    }
}

pub type Result<T> = std::result::Result<T, StoreError>;

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewTicket {
    pub title: String,
    pub project: String,
    pub context: Context,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub priority: Option<Priority>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct TicketPatch {
    pub title: Option<String>,
    pub project: Option<String>,
    pub context: Option<Context>,
    pub tags: Option<Vec<String>>,
    pub description: Option<String>,
    pub priority: Option<Priority>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Filter {
    pub project: Option<String>,
    pub context: Option<Context>,
    pub tag: Option<String>,
    pub status: Option<Status>,
    pub priority: Option<Priority>,
}

impl Filter {
    fn is_empty(&self) -> bool {
        self.project.is_none()
            && self.context.is_none()
            && self.tag.is_none()
            && self.status.is_none()
            && self.priority.is_none()
    }

    fn matches(&self, t: &Ticket) -> bool {
        self.project
            .as_ref()
            .is_none_or(|p| t.project.as_ref() == Some(p))
            && self.context.is_none_or(|c| t.context == Some(c))
            && self.tag.as_ref().is_none_or(|g| t.tags.contains(g))
            && self.status.is_none_or(|s| t.status == s)
            && self.priority.is_none_or(|p| t.priority == p)
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TicketEntry {
    Ok {
        ticket: Ticket,
        problems: Vec<String>,
    },
    Broken {
        id: String,
        error: String,
    },
}

/// State guarded by the write lock. Later tasks add fields here.
struct Locked {}

struct Inner {
    dir: PathBuf,
    max_attachment_bytes: u64,
    lock: Mutex<Locked>,
}

#[derive(Clone)]
pub struct Store {
    inner: Arc<Inner>,
}

fn status_name(s: Status) -> &'static str {
    match s {
        Status::Backlog => "backlog",
        Status::Queued => "queued",
        Status::Working => "working",
        Status::InReview => "in_review",
        Status::Blocked => "blocked",
        Status::Done => "done",
    }
}

fn clean_tags(tags: Vec<String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for t in tags {
        let t = t.trim().to_string();
        if !t.is_empty() && !out.contains(&t) {
            out.push(t);
        }
    }
    out
}

/// True for `T-<digits>`: the only ids that become file names.
fn valid_id(id: &str) -> bool {
    id.strip_prefix("T-")
        .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

fn ticket_number(file_name: &str) -> Option<u64> {
    let id = file_name.strip_suffix(".md")?;
    if !valid_id(id) {
        return None;
    }
    id[2..].parse().ok()
}

/// Unicode general category Cf (format: bidi overrides, zero-width characters, BOM, tag
/// characters, ...), plus the line and paragraph separators U+2028 and U+2029. Std has
/// no category lookup, so this is the Cf table as of Unicode 16.
fn is_format_or_separator(c: char) -> bool {
    matches!(c as u32,
        0x00AD
        | 0x0600..=0x0605
        | 0x061C
        | 0x06DD
        | 0x070F
        | 0x0890..=0x0891
        | 0x08E2
        | 0x180E
        | 0x200B..=0x200F
        | 0x2028..=0x2029
        | 0x202A..=0x202E
        | 0x2060..=0x2064
        | 0x2066..=0x206F
        | 0xFEFF
        | 0xFFF9..=0xFFFB
        | 0x110BD
        | 0x110CD
        | 0x13430..=0x1343F
        | 0x1BCA0..=0x1BCA3
        | 0x1D173..=0x1D17A
        | 0xE0001
        | 0xE0020..=0xE007F)
}

/// A name that can only ever be a plain file directly inside an attachments folder:
/// non-empty, at most 255 bytes, no `/`, `\` or `..`, not starting with `.`, no
/// leading or trailing whitespace, and no control (newline, NUL, ...) or invisible
/// format characters, so it stays one visible line in the ticket file and in the board.
pub fn valid_attachment_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 255
        && !name.starts_with('.')
        && name.trim() == name
        && !name.contains(['/', '\\'])
        && !name.contains("..")
        && !name
            .chars()
            .any(|c| c.is_control() || is_format_or_separator(c))
}

/// Single-line ticket fields (title, project, tags) must not contain control
/// characters; a newline there could end the front matter early.
fn check_single_line(field: &str, value: &str) -> Result<()> {
    if value.chars().any(char::is_control) {
        return Err(StoreError::Invalid(format!(
            "{field} must not contain control characters such as newlines"
        )));
    }
    Ok(())
}

fn check_tags(tags: &[String]) -> Result<()> {
    tags.iter().try_for_each(|t| check_single_line("tag", t))
}

/// Write `dest` atomically: `fill` writes a fresh temp file, which is then renamed
/// over `dest`. The temp file is removed on any failure. A file or symlink already at
/// `tmp` is removed first and the temp file is created exclusively, so a planted
/// symlink is never followed.
fn write_atomic(
    tmp: &Path,
    dest: &Path,
    fill: impl FnOnce(&mut fs::File) -> io::Result<()>,
) -> io::Result<()> {
    let _ = fs::remove_file(tmp);
    let mut f = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(tmp)?;
    let r = fill(&mut f).and_then(|()| f.sync_all()).and_then(|()| {
        drop(f);
        fs::rename(tmp, dest)
    });
    if r.is_err() {
        let _ = fs::remove_file(tmp);
    }
    r
}

/// Is `p` a real directory (not a symlink)? `Ok(false)` when it does not exist.
fn is_real_dir(p: &Path) -> Result<bool> {
    match fs::symlink_metadata(p) {
        Ok(m) if m.is_dir() => Ok(true),
        // File name only: messages reach HTTP clients, absolute paths must not.
        Ok(_) => Err(StoreError::Invalid(format!(
            "{} is not a plain folder",
            p.file_name().unwrap_or_default().to_string_lossy()
        ))),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.into()),
    }
}

const UPLOAD_TMP: &str = ".upload.tmp";

impl Store {
    pub fn open(dir: PathBuf, max_attachment_bytes: u64) -> io::Result<Store> {
        fs::create_dir_all(&dir)?;
        Ok(Store {
            inner: Arc::new(Inner {
                dir,
                max_attachment_bytes,
                lock: Mutex::new(Locked {}),
            }),
        })
    }

    pub fn dir(&self) -> &Path {
        &self.inner.dir
    }

    pub fn max_attachment_bytes(&self) -> u64 {
        self.inner.max_attachment_bytes
    }

    fn lock(&self) -> MutexGuard<'_, Locked> {
        self.inner.lock.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn path(&self, id: &str) -> Result<PathBuf> {
        if !valid_id(id) {
            return Err(StoreError::NotFound(id.to_string()));
        }
        Ok(self.inner.dir.join(format!("{id}.md")))
    }

    /// The attachments folder of a valid id. Builds a path only; touches nothing.
    fn attachments_dir(&self, id: &str) -> Result<PathBuf> {
        if !valid_id(id) {
            return Err(StoreError::NotFound(id.to_string()));
        }
        Ok(self.inner.dir.join(format!("{id}.attachments")))
    }

    /// Check id and name before any path is built from them.
    fn check_attachment_args(id: &str, name: &str) -> Result<()> {
        if !valid_id(id) {
            return Err(StoreError::NotFound(id.to_string()));
        }
        if !valid_attachment_name(name) {
            return Err(StoreError::Invalid(format!(
                "bad attachment name: {name:?}"
            )));
        }
        Ok(())
    }

    fn read(&self, id: &str) -> Result<Ticket> {
        let path = self.path(id)?;
        let text = match fs::read_to_string(&path) {
            Ok(t) => t,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                return Err(StoreError::NotFound(id.to_string()));
            }
            Err(e) => return Err(e.into()),
        };
        Ticket::parse(id, &text).map_err(|e| StoreError::Invalid(format!("{id}: {e}")))
    }

    /// Caller must hold the write lock.
    fn write(&self, t: &mut Ticket) -> Result<()> {
        if t.created_at == OffsetDateTime::UNIX_EPOCH {
            t.created_at = OffsetDateTime::now_utc();
        }
        let path = self.path(&t.id)?;
        let tmp = self.inner.dir.join(format!(".{}.tmp", t.id));
        let text = t
            .render()
            .map_err(|e| StoreError::Invalid(format!("{}: {e}", t.id)))?;
        write_atomic(&tmp, &path, |f| f.write_all(text.as_bytes()))?;
        Ok(())
    }

    /// History text may be multi-line (comments, status notes). A line equal to `+++`
    /// would close the front matter early, so such lines get a leading space here,
    /// before the entry is stored; `Ticket::render` refuses anything that slips past.
    fn note(t: &mut Ticket, actor: &str, text: String) {
        t.history.push(HistoryEntry {
            at: OffsetDateTime::now_utc(),
            actor: actor.to_string(),
            text: neutralise_fence_lines(&text),
        });
    }

    pub fn create(&self, n: NewTicket, actor: &str) -> Result<Ticket> {
        if n.title.trim().is_empty() {
            return Err(StoreError::Invalid("title must not be empty".into()));
        }
        if n.project.trim().is_empty() {
            return Err(StoreError::Invalid("project must not be empty".into()));
        }
        check_single_line("title", &n.title)?;
        check_single_line("project", &n.project)?;
        check_tags(&n.tags)?;
        let _g = self.lock();
        let mut max = 0;
        for e in fs::read_dir(&self.inner.dir)? {
            if let Some(num) = ticket_number(&e?.file_name().to_string_lossy()) {
                max = max.max(num);
            }
        }
        let mut t = Ticket {
            id: format!("T-{:04}", max + 1),
            title: Some(n.title),
            project: Some(n.project),
            context: Some(n.context),
            tags: clean_tags(n.tags),
            priority: n.priority.unwrap_or_default(),
            status: Status::Backlog,
            created_at: OffsetDateTime::now_utc(),
            attachments: vec![],
            history: vec![],
            description: n.description,
        };
        Self::note(&mut t, actor, "created".into());
        self.write(&mut t)?;
        Ok(t)
    }

    pub fn get(&self, id: &str) -> Result<Ticket> {
        self.read(id)
    }

    pub fn list(&self, f: &Filter) -> Vec<TicketEntry> {
        let mut ids: Vec<(u64, String)> = match fs::read_dir(&self.inner.dir) {
            Ok(rd) => rd
                .filter_map(|e| e.ok())
                .filter_map(|e| {
                    let name = e.file_name().to_string_lossy().into_owned();
                    ticket_number(&name).map(|n| (n, name.trim_end_matches(".md").to_string()))
                })
                .collect(),
            Err(_) => vec![],
        };
        ids.sort();
        let mut out = Vec::new();
        for (_, id) in ids {
            match self.read(&id) {
                Ok(t) => {
                    if f.matches(&t) {
                        let problems = t.problems();
                        out.push(TicketEntry::Ok {
                            ticket: t,
                            problems,
                        });
                    }
                }
                Err(e) => {
                    if f.is_empty() {
                        out.push(TicketEntry::Broken {
                            id,
                            error: e.to_string(),
                        });
                    }
                }
            }
        }
        out
    }

    pub fn update(&self, id: &str, p: TicketPatch, actor: &str) -> Result<Ticket> {
        let _g = self.lock();
        let mut t = self.read(id)?;
        let mut changed: Vec<&str> = Vec::new();
        if let Some(v) = p.title {
            if v.trim().is_empty() {
                return Err(StoreError::Invalid("title must not be empty".into()));
            }
            check_single_line("title", &v)?;
            t.title = Some(v);
            changed.push("title");
        }
        if let Some(v) = p.project {
            if v.trim().is_empty() {
                return Err(StoreError::Invalid("project must not be empty".into()));
            }
            check_single_line("project", &v)?;
            t.project = Some(v);
            changed.push("project");
        }
        if let Some(v) = p.context {
            t.context = Some(v);
            changed.push("context");
        }
        if let Some(v) = p.tags {
            check_tags(&v)?;
            t.tags = clean_tags(v);
            changed.push("tags");
        }
        if let Some(v) = p.description {
            t.description = v;
            changed.push("description");
        }
        if let Some(v) = p.priority {
            t.priority = v;
            changed.push("priority");
        }
        if changed.is_empty() {
            return Ok(t);
        }
        Self::note(&mut t, actor, format!("updated {}", changed.join(", ")));
        self.write(&mut t)?;
        Ok(t)
    }

    pub fn set_status(
        &self,
        id: &str,
        status: Status,
        note: Option<&str>,
        actor: &str,
    ) -> Result<Ticket> {
        let _g = self.lock();
        self.set_status_locked(id, status, note, actor)
    }

    fn set_status_locked(
        &self,
        id: &str,
        status: Status,
        note: Option<&str>,
        actor: &str,
    ) -> Result<Ticket> {
        let mut t = self.read(id)?;
        if status == Status::Queued {
            let problems = t.problems();
            if !problems.is_empty() {
                return Err(StoreError::Invalid(format!(
                    "cannot queue: {}",
                    problems.join(", ")
                )));
            }
        }
        let mut text = format!(
            "set status {} → {}",
            status_name(t.status),
            status_name(status)
        );
        if let Some(n) = note.map(str::trim).filter(|n| !n.is_empty()) {
            text.push_str(": ");
            text.push_str(n);
        }
        t.status = status;
        Self::note(&mut t, actor, text);
        self.write(&mut t)?;
        Ok(t)
    }

    pub fn queue(&self, id: &str, actor: &str) -> Result<Ticket> {
        self.set_status(id, Status::Queued, None, actor)
    }

    pub fn unqueue(&self, id: &str, actor: &str) -> Result<Ticket> {
        let _g = self.lock();
        let t = self.read(id)?;
        if t.status != Status::Queued {
            return Err(StoreError::Invalid(format!("{id} is not queued")));
        }
        self.set_status_locked(id, Status::Backlog, None, actor)
    }

    pub fn comment(&self, id: &str, text: &str, actor: &str) -> Result<Ticket> {
        if text.trim().is_empty() {
            return Err(StoreError::Invalid("comment must not be empty".into()));
        }
        let _g = self.lock();
        let mut t = self.read(id)?;
        Self::note(&mut t, actor, format!("comment: {text}"));
        self.write(&mut t)?;
        Ok(t)
    }

    /// Store `bytes` as attachment `name` of ticket `id`. Never overwrites: a name that is
    /// listed or already present in the folder is `Invalid`. Over the size limit is
    /// `TooLarge`, checked before anything is written.
    pub fn add_attachment(
        &self,
        id: &str,
        name: &str,
        bytes: &[u8],
        actor: &str,
    ) -> Result<Attachment> {
        Self::check_attachment_args(id, name)?;
        if bytes.len() as u64 > self.inner.max_attachment_bytes {
            return Err(StoreError::TooLarge);
        }
        let _g = self.lock();
        let mut t = self.read(id)?;
        if t.attachments.iter().any(|a| a.name == name) {
            return Err(StoreError::Invalid(format!(
                "{id} already has an attachment named {name:?}"
            )));
        }
        let dir = self.attachments_dir(id)?;
        if !is_real_dir(&dir)? {
            fs::create_dir(&dir)?;
        }
        let dest = dir.join(name);
        match fs::symlink_metadata(&dest) {
            Ok(_) => {
                return Err(StoreError::Invalid(format!(
                    "{id} already has a file named {name:?}"
                )));
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
        write_atomic(&dir.join(UPLOAD_TMP), &dest, |f| f.write_all(bytes))?;
        let a = Attachment {
            name: name.to_string(),
            media_type: mime_guess::from_path(name)
                .first_or_octet_stream()
                .essence_str()
                .to_string(),
            size: bytes.len() as u64,
            added_by: actor.to_string(),
            added_at: OffsetDateTime::now_utc(),
        };
        t.attachments.push(a.clone());
        Self::note(&mut t, actor, format!("attachment added: {name}"));
        if let Err(e) = self.write(&mut t) {
            // Keep the folder in sync with the front matter.
            let _ = fs::remove_file(&dest);
            return Err(e);
        }
        Ok(a)
    }

    /// Path of a listed attachment that exists as a plain file directly inside the
    /// ticket's attachments folder. A symlinked folder or file is `Invalid`.
    pub fn attachment_path(&self, id: &str, name: &str) -> Result<PathBuf> {
        Self::check_attachment_args(id, name)?;
        let t = self.read(id)?;
        let missing = || StoreError::NotFound(format!("{id} attachment {name}"));
        if !t.attachments.iter().any(|a| a.name == name) {
            return Err(missing());
        }
        let dir = self.attachments_dir(id)?;
        if !is_real_dir(&dir)? {
            return Err(missing());
        }
        let p = dir.join(name);
        match fs::symlink_metadata(&p) {
            Ok(m) if m.is_file() => Ok(p),
            Ok(_) => Err(StoreError::Invalid(format!(
                "{id} attachment {name:?} is not a plain file"
            ))),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Err(missing()),
            Err(e) => Err(e.into()),
        }
    }

    /// Delete a listed attachment's file (a symlink is unlinked, never followed) and its
    /// front matter entry. The folder stays, even when empty.
    pub fn remove_attachment(&self, id: &str, name: &str, actor: &str) -> Result<()> {
        Self::check_attachment_args(id, name)?;
        let _g = self.lock();
        let mut t = self.read(id)?;
        let Some(i) = t.attachments.iter().position(|a| a.name == name) else {
            return Err(StoreError::NotFound(format!("{id} attachment {name}")));
        };
        let dir = self.attachments_dir(id)?;
        if is_real_dir(&dir)? {
            match fs::remove_file(dir.join(name)) {
                Ok(()) => {}
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => return Err(e.into()),
            }
        }
        t.attachments.remove(i);
        Self::note(&mut t, actor, format!("attachment removed: {name}"));
        self.write(&mut t)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn new(title: &str) -> NewTicket {
        NewTicket {
            title: title.into(),
            project: "web".into(),
            context: Context::Work,
            tags: vec![],
            description: "desc\n".into(),
            priority: None,
        }
    }

    fn store() -> (tempfile::TempDir, Store) {
        let d = tempfile::tempdir().unwrap();
        let s = Store::open(d.path().join("tickets"), 1000).unwrap();
        (d, s)
    }

    #[test]
    fn create_assigns_sequential_ids_and_writes_file() {
        let (_d, s) = store();
        let a = s.create(new("a"), "me").unwrap();
        let b = s.create(new("b"), "me").unwrap();
        assert_eq!(a.id, "T-0001");
        assert_eq!(b.id, "T-0002");
        assert!(s.dir().join("T-0001.md").exists());
        assert_eq!(a.status, Status::Backlog);
        assert_eq!(a.priority, Priority::Normal);
        assert_eq!(a.history[0].text, "created");
        assert_eq!(a.history[0].actor, "me");
        assert_eq!(s.get("T-0002").unwrap(), b);
        assert_eq!(s.max_attachment_bytes(), 1000);
    }

    #[test]
    fn create_rejects_empty_title() {
        let (_d, s) = store();
        assert!(matches!(
            s.create(new("  "), "me"),
            Err(StoreError::Invalid(_))
        ));
        let mut n = new("x");
        n.project = "".into();
        assert!(matches!(s.create(n, "me"), Err(StoreError::Invalid(_))));
    }

    #[test]
    fn concurrent_creates_get_distinct_ids() {
        let (_d, s) = store();
        let hs: Vec<_> = (0..8)
            .map(|i| {
                let s = s.clone();
                std::thread::spawn(move || s.create(new(&format!("t{i}")), "me").unwrap().id)
            })
            .collect();
        let mut ids: Vec<String> = hs.into_iter().map(|h| h.join().unwrap()).collect();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), 8);
    }

    #[test]
    fn update_changes_only_given_fields_and_logs_history() {
        let (_d, s) = store();
        let t = s.create(new("a"), "me").unwrap();
        let u = s
            .update(
                &t.id,
                TicketPatch {
                    title: Some("b".into()),
                    tags: Some(vec!["x".into()]),
                    ..Default::default()
                },
                "agent",
            )
            .unwrap();
        assert_eq!(u.title.as_deref(), Some("b"));
        assert_eq!(u.project, t.project);
        assert_eq!(u.description, t.description);
        assert_eq!(u.tags, vec!["x"]);
        let last = u.history.last().unwrap();
        assert_eq!(last.text, "updated title, tags");
        assert_eq!(last.actor, "agent");
    }

    #[test]
    fn tags_are_trimmed_and_deduplicated() {
        let (_d, s) = store();
        let mut n = new("a");
        n.tags = vec![" x ".into(), "".into(), "y".into(), "x".into(), "  ".into()];
        let t = s.create(n, "me").unwrap();
        assert_eq!(t.tags, vec!["x", "y"]);
    }

    #[test]
    fn queue_refused_when_required_field_missing() {
        let (_d, s) = store();
        fs::write(
            s.dir().join("T-0005.md"),
            "+++\ntitle = \"t\"\ncontext = \"work\"\n+++\nbody\n",
        )
        .unwrap();
        assert!(matches!(
            s.queue("T-0005", "me"),
            Err(StoreError::Invalid(_))
        ));
        assert!(matches!(
            s.set_status("T-0005", Status::Queued, None, "me"),
            Err(StoreError::Invalid(_))
        ));
        assert_eq!(s.get("T-0005").unwrap().status, Status::Backlog);
    }

    #[test]
    fn unqueue_returns_to_backlog() {
        let (_d, s) = store();
        let t = s.create(new("a"), "me").unwrap();
        assert!(matches!(
            s.unqueue(&t.id, "me"),
            Err(StoreError::Invalid(_))
        ));
        let q = s.queue(&t.id, "me").unwrap();
        assert_eq!(q.status, Status::Queued);
        assert_eq!(
            q.history.last().unwrap().text,
            "set status backlog → queued"
        );
        let b = s.unqueue(&t.id, "me").unwrap();
        assert_eq!(b.status, Status::Backlog);
    }

    #[test]
    fn set_status_blocked_records_note() {
        let (_d, s) = store();
        let t = s.create(new("a"), "me").unwrap();
        let b = s
            .set_status(&t.id, Status::Blocked, Some("need key"), "agent")
            .unwrap();
        assert_eq!(b.status, Status::Blocked);
        assert_eq!(
            b.history.last().unwrap().text,
            "set status backlog → blocked: need key"
        );
    }

    #[test]
    fn comment_appends_history() {
        let (_d, s) = store();
        let t = s.create(new("a"), "me").unwrap();
        let c = s.comment(&t.id, "hello", "me").unwrap();
        assert_eq!(c.history.last().unwrap().text, "comment: hello");
        assert!(matches!(
            s.comment("T-9999", "x", "me"),
            Err(StoreError::NotFound(_))
        ));
    }

    #[test]
    fn epoch_created_at_is_replaced_on_write() {
        let (_d, s) = store();
        fs::write(
            s.dir().join("T-0003.md"),
            "+++\ntitle = \"t\"\nproject = \"p\"\ncontext = \"work\"\n+++\n",
        )
        .unwrap();
        assert_eq!(
            s.get("T-0003").unwrap().created_at,
            OffsetDateTime::UNIX_EPOCH
        );
        let t = s.comment("T-0003", "hi", "me").unwrap();
        assert!(t.created_at > OffsetDateTime::UNIX_EPOCH);
        assert_eq!(s.get("T-0003").unwrap().created_at, t.created_at);
    }

    #[test]
    fn list_filters_by_each_field() {
        let (_d, s) = store();
        let mut a = new("a");
        a.tags = vec!["bug".into()];
        a.priority = Some(Priority::High);
        s.create(a, "me").unwrap();
        let mut b = new("b");
        b.project = "api".into();
        b.context = Context::Personal;
        s.create(b, "me").unwrap();
        s.queue("T-0002", "me").unwrap();
        let ids = |f: Filter| -> Vec<String> {
            s.list(&f)
                .into_iter()
                .map(|e| match e {
                    TicketEntry::Ok { ticket, .. } => ticket.id,
                    TicketEntry::Broken { id, .. } => id,
                })
                .collect()
        };
        assert_eq!(ids(Filter::default()), vec!["T-0001", "T-0002"]);
        assert_eq!(
            ids(Filter {
                project: Some("api".into()),
                ..Default::default()
            }),
            vec!["T-0002"]
        );
        assert_eq!(
            ids(Filter {
                context: Some(Context::Work),
                ..Default::default()
            }),
            vec!["T-0001"]
        );
        assert_eq!(
            ids(Filter {
                tag: Some("bug".into()),
                ..Default::default()
            }),
            vec!["T-0001"]
        );
        assert_eq!(
            ids(Filter {
                status: Some(Status::Queued),
                ..Default::default()
            }),
            vec!["T-0002"]
        );
        assert_eq!(
            ids(Filter {
                priority: Some(Priority::High),
                ..Default::default()
            }),
            vec!["T-0001"]
        );
    }

    #[test]
    fn list_reports_broken_file_without_failing() {
        let (_d, s) = store();
        s.create(new("a"), "me").unwrap();
        fs::write(s.dir().join("T-0002.md"), "+++\ngarbage").unwrap();
        let l = s.list(&Filter::default());
        assert_eq!(l.len(), 2);
        assert!(matches!(&l[1], TicketEntry::Broken { id, .. } if id == "T-0002"));
        let l = s.list(&Filter {
            project: Some("web".into()),
            ..Default::default()
        });
        assert_eq!(l.len(), 1);
        let j = serde_json::to_value(&s.list(&Filter::default())[1]).unwrap();
        assert_eq!(j["kind"], "broken");
    }

    #[test]
    fn hand_edited_file_with_problems_is_listed_with_them() {
        let (_d, s) = store();
        fs::write(s.dir().join("T-0001.md"), "+++\ntitle = \"t\"\n+++\n").unwrap();
        match &s.list(&Filter::default())[0] {
            TicketEntry::Ok { problems, .. } => assert_eq!(problems.len(), 2),
            _ => panic!("expected ok"),
        }
        let j = serde_json::to_value(&s.list(&Filter::default())[0]).unwrap();
        assert_eq!(j["kind"], "ok");
    }

    #[test]
    fn comment_with_fence_line_round_trips_as_parseable() {
        let (_d, s) = store();
        let t = s.create(new("a"), "me").unwrap();
        let c = s.comment(&t.id, "a\n+++\nb", "me").unwrap();
        assert_eq!(c.history.last().unwrap().text, "comment: a\n +++\nb");
        assert_eq!(s.get(&t.id).unwrap(), c);
        s.update(
            &t.id,
            TicketPatch {
                title: Some("b".into()),
                ..Default::default()
            },
            "me",
        )
        .unwrap();
        s.comment(&t.id, "again", "me").unwrap();
        s.set_status(&t.id, Status::Blocked, Some("x\n+++\ny"), "me")
            .unwrap();
        let l = s.list(&Filter::default());
        assert!(
            matches!(&l[0], TicketEntry::Ok { ticket, .. } if ticket.title.as_deref() == Some("b"))
        );
    }

    #[test]
    fn title_with_newline_is_rejected_on_create_and_update() {
        let (_d, s) = store();
        for bad in ["a\nb", "a\n+++\nb", "a\rb", "a\0b", "a\tb"] {
            let mut n = new(bad);
            assert!(
                matches!(s.create(n.clone(), "me"), Err(StoreError::Invalid(_))),
                "{bad:?}"
            );
            n.title = "ok".into();
            n.project = bad.into();
            assert!(
                matches!(s.create(n, "me"), Err(StoreError::Invalid(_))),
                "{bad:?}"
            );
        }
        let t = s.create(new("a"), "me").unwrap();
        for p in [
            TicketPatch {
                title: Some("x\n+++".into()),
                ..Default::default()
            },
            TicketPatch {
                project: Some("x\ny".into()),
                ..Default::default()
            },
        ] {
            assert!(matches!(
                s.update(&t.id, p, "me"),
                Err(StoreError::Invalid(_))
            ));
        }
        assert_eq!(s.get(&t.id).unwrap(), t);
    }

    #[test]
    fn tag_with_newline_is_rejected() {
        let (_d, s) = store();
        let mut n = new("a");
        n.tags = vec!["ok".into(), "x\n+++\ny".into()];
        assert!(matches!(s.create(n, "me"), Err(StoreError::Invalid(_))));
        let t = s.create(new("a"), "me").unwrap();
        let p = TicketPatch {
            tags: Some(vec!["a\rb".into()]),
            ..Default::default()
        };
        assert!(matches!(
            s.update(&t.id, p, "me"),
            Err(StoreError::Invalid(_))
        ));
        assert_eq!(s.get(&t.id).unwrap(), t);
    }

    #[test]
    fn ticket_number_requires_digits_only() {
        assert_eq!(ticket_number("T-0007.md"), Some(7));
        assert_eq!(ticket_number("T-+5.md"), None);
        assert_eq!(ticket_number("T-.md"), None);
        assert_eq!(ticket_number("T- 5.md"), None);
        let (_d, s) = store();
        fs::write(s.dir().join("T-+5.md"), "+++\n+++\n").unwrap();
        assert_eq!(s.create(new("a"), "me").unwrap().id, "T-0001");
    }

    #[test]
    fn failed_temp_write_leaves_no_temp_file() {
        let d = tempfile::tempdir().unwrap();
        let tmp = d.path().join(".x.tmp");
        let dest = d.path().join("x");
        let r = write_atomic(&tmp, &dest, |f| {
            f.write_all(b"partial")?;
            Err(io::Error::other("disk full"))
        });
        assert!(r.is_err());
        assert!(!tmp.exists());
        assert!(!dest.exists());
    }

    #[test]
    fn failed_rename_leaves_no_temp_file() {
        let d = tempfile::tempdir().unwrap();
        let tmp = d.path().join(".x.tmp");
        let dest = d.path().join("x");
        fs::create_dir(&dest).unwrap();
        fs::write(dest.join("inside"), "keep").unwrap();
        assert!(write_atomic(&tmp, &dest, |f| f.write_all(b"data")).is_err());
        assert!(!tmp.exists());
        assert_eq!(fs::read_to_string(dest.join("inside")).unwrap(), "keep");
    }

    #[cfg(unix)]
    #[test]
    fn temp_write_does_not_follow_planted_symlink() {
        let d = tempfile::tempdir().unwrap();
        let outside = d.path().join("outside");
        fs::write(&outside, "secret").unwrap();
        let tmp = d.path().join(".x.tmp");
        std::os::unix::fs::symlink(&outside, &tmp).unwrap();
        write_atomic(&tmp, &d.path().join("x"), |f| f.write_all(b"new")).unwrap();
        assert_eq!(fs::read_to_string(&outside).unwrap(), "secret");
        assert_eq!(fs::read_to_string(d.path().join("x")).unwrap(), "new");
    }

    mod attachments {
        use super::*;

        const BAD: [&str; 6] = ["../x", "a/b", ".hidden", "", "a\\b", "a\n+++\nb"];

        fn small_store() -> (tempfile::TempDir, Store) {
            let d = tempfile::tempdir().unwrap();
            let s = Store::open(d.path().join("tickets"), 10).unwrap();
            (d, s)
        }

        fn folder(s: &Store, id: &str) -> PathBuf {
            s.dir().join(format!("{id}.attachments"))
        }

        #[test]
        fn valid_attachment_name_rules() {
            assert!(valid_attachment_name("log.txt"));
            assert!(valid_attachment_name("a.b.c"));
            assert!(valid_attachment_name("screen shot (1).png"));
            assert!(valid_attachment_name(&"a".repeat(255)));
            for bad in BAD {
                assert!(!valid_attachment_name(bad), "{bad:?} accepted");
            }
            assert!(!valid_attachment_name(".."));
            assert!(!valid_attachment_name("a..b"));
            assert!(!valid_attachment_name("a\0b"));
            // Control characters, edge whitespace, Unicode format (Cf) and line separators.
            for bad in [
                "a\nb",
                "a\rb",
                "a\tb",
                "a\u{7f}b",
                "a\u{85}b",
                " a",
                "a ",
                "a\u{a0}",
                "a\u{202e}gpj.exe",
                "a\u{200b}b",
                "\u{feff}a",
                "a\u{2066}b",
                "a\u{ad}b",
                "a\u{e0041}b",
                "a\u{2028}b",
                "a\u{2029}b",
            ] {
                assert!(!valid_attachment_name(bad), "{bad:?} accepted");
            }
            assert!(valid_attachment_name("a b"));
            assert!(valid_attachment_name("résumé.pdf"));
            assert!(!valid_attachment_name(&"a".repeat(256)));
            // 255 bytes max, counted in bytes not chars.
            assert!(!valid_attachment_name(&"é".repeat(128)));
        }

        #[test]
        fn add_then_read_back_bytes() {
            let (_d, s) = store();
            let t = s.create(new("a"), "me").unwrap();
            s.add_attachment(&t.id, "log.txt", b"hello", "me").unwrap();
            let p = s.attachment_path(&t.id, "log.txt").unwrap();
            assert_eq!(p, folder(&s, &t.id).join("log.txt"));
            assert_eq!(fs::read(&p).unwrap(), b"hello");
            // No temp file is left in the folder.
            let names: Vec<_> = fs::read_dir(folder(&s, &t.id))
                .unwrap()
                .map(|e| e.unwrap().file_name().into_string().unwrap())
                .collect();
            assert_eq!(names, vec!["log.txt"]);
        }

        #[test]
        fn add_records_metadata_and_history() {
            let (_d, s) = store();
            let t = s.create(new("a"), "me").unwrap();
            let a = s
                .add_attachment(&t.id, "shot.png", b"png", "agent")
                .unwrap();
            assert_eq!(a.name, "shot.png");
            assert_eq!(a.media_type, "image/png");
            assert_eq!(a.size, 3);
            assert_eq!(a.added_by, "agent");
            let b = s.add_attachment(&t.id, "blob.zzqq", b"x", "agent").unwrap();
            assert_eq!(b.media_type, "application/octet-stream");
            let got = s.get(&t.id).unwrap();
            assert_eq!(got.attachments, vec![a, b]);
            let h = &got.history[got.history.len() - 2];
            assert_eq!(h.text, "attachment added: shot.png");
            assert_eq!(h.actor, "agent");
        }

        #[test]
        fn rejects_traversal_and_bad_names() {
            let (d, s) = store();
            let t = s.create(new("a"), "me").unwrap();
            for bad in BAD {
                assert!(
                    matches!(
                        s.add_attachment(&t.id, bad, b"x", "me"),
                        Err(StoreError::Invalid(_))
                    ),
                    "add {bad:?}"
                );
                assert!(
                    matches!(s.attachment_path(&t.id, bad), Err(StoreError::Invalid(_))),
                    "path {bad:?}"
                );
                assert!(
                    matches!(
                        s.remove_attachment(&t.id, bad, "me"),
                        Err(StoreError::Invalid(_))
                    ),
                    "remove {bad:?}"
                );
            }
            // Nothing touched the file system: no folder, nothing outside the store.
            assert!(!folder(&s, &t.id).exists());
            assert!(!d.path().join("x").exists());
            assert!(!s.dir().join("x").exists());
            assert!(s.get(&t.id).unwrap().attachments.is_empty());
        }

        #[test]
        fn duplicate_name_rejected() {
            let (_d, s) = store();
            let t = s.create(new("a"), "me").unwrap();
            s.add_attachment(&t.id, "a.txt", b"one", "me").unwrap();
            assert!(matches!(
                s.add_attachment(&t.id, "a.txt", b"two", "me"),
                Err(StoreError::Invalid(_))
            ));
            assert_eq!(
                fs::read(s.attachment_path(&t.id, "a.txt").unwrap()).unwrap(),
                b"one"
            );
            assert_eq!(s.get(&t.id).unwrap().attachments.len(), 1);
            // A file present in the folder but not yet listed is not overwritten either.
            fs::write(folder(&s, &t.id).join("b.txt"), "hand").unwrap();
            assert!(matches!(
                s.add_attachment(&t.id, "b.txt", b"two", "me"),
                Err(StoreError::Invalid(_))
            ));
            assert_eq!(
                fs::read_to_string(folder(&s, &t.id).join("b.txt")).unwrap(),
                "hand"
            );
        }

        #[test]
        fn oversize_rejected_and_leaves_no_file() {
            let (_d, s) = small_store();
            let t = s.create(new("a"), "me").unwrap();
            assert_eq!(
                s.add_attachment(&t.id, "big.bin", &[0u8; 11], "me"),
                Err(StoreError::TooLarge)
            );
            let f = folder(&s, &t.id);
            assert!(!f.exists());
            let got = s.get(&t.id).unwrap();
            assert!(got.attachments.is_empty());
            assert_eq!(got.history.len(), 1);
            // Exactly the limit is fine.
            s.add_attachment(&t.id, "ok.bin", &[0u8; 10], "me").unwrap();
        }

        #[test]
        fn remove_deletes_file_and_entry() {
            let (_d, s) = store();
            let t = s.create(new("a"), "me").unwrap();
            s.add_attachment(&t.id, "a.txt", b"one", "me").unwrap();
            let p = s.attachment_path(&t.id, "a.txt").unwrap();
            s.remove_attachment(&t.id, "a.txt", "agent").unwrap();
            assert!(!p.exists());
            // Removing the last file leaves the folder in place.
            assert!(folder(&s, &t.id).is_dir());
            let got = s.get(&t.id).unwrap();
            assert!(got.attachments.is_empty());
            let h = got.history.last().unwrap();
            assert_eq!(h.text, "attachment removed: a.txt");
            assert_eq!(h.actor, "agent");
            assert!(matches!(
                s.attachment_path(&t.id, "a.txt"),
                Err(StoreError::NotFound(_))
            ));
            assert!(matches!(
                s.remove_attachment(&t.id, "a.txt", "me"),
                Err(StoreError::NotFound(_))
            ));
        }

        #[test]
        fn unknown_ticket_is_not_found() {
            let (_d, s) = store();
            for id in ["T-9999", "../T-0001", "T-+1", "x"] {
                assert!(matches!(
                    s.add_attachment(id, "a.txt", b"x", "me"),
                    Err(StoreError::NotFound(_))
                ));
                assert!(matches!(
                    s.attachment_path(id, "a.txt"),
                    Err(StoreError::NotFound(_))
                ));
                assert!(matches!(
                    s.remove_attachment(id, "a.txt", "me"),
                    Err(StoreError::NotFound(_))
                ));
            }
            assert!(!folder(&s, "T-9999").exists());
        }

        #[cfg(unix)]
        #[test]
        fn symlinked_attachment_is_not_served() {
            let (d, s) = store();
            let t = s.create(new("a"), "me").unwrap();
            s.add_attachment(&t.id, "a.txt", b"one", "me").unwrap();
            let outside = d.path().join("secret");
            fs::write(&outside, "secret").unwrap();
            let p = folder(&s, &t.id).join("a.txt");
            fs::remove_file(&p).unwrap();
            std::os::unix::fs::symlink(&outside, &p).unwrap();
            assert!(matches!(
                s.attachment_path(&t.id, "a.txt"),
                Err(StoreError::Invalid(_))
            ));
            // Removing it deletes the link, never the target.
            s.remove_attachment(&t.id, "a.txt", "me").unwrap();
            assert_eq!(fs::read_to_string(&outside).unwrap(), "secret");
        }

        #[cfg(unix)]
        #[test]
        fn symlinked_attachments_folder_is_rejected() {
            let (d, s) = store();
            let t = s.create(new("a"), "me").unwrap();
            s.add_attachment(&t.id, "a.txt", b"one", "me").unwrap();
            let outside = d.path().join("elsewhere");
            fs::rename(folder(&s, &t.id), &outside).unwrap();
            std::os::unix::fs::symlink(&outside, folder(&s, &t.id)).unwrap();
            assert!(matches!(
                s.attachment_path(&t.id, "a.txt"),
                Err(StoreError::Invalid(_))
            ));
            assert!(matches!(
                s.add_attachment(&t.id, "b.txt", b"x", "me"),
                Err(StoreError::Invalid(_))
            ));
            assert!(!outside.join("b.txt").exists());
            assert!(matches!(
                s.remove_attachment(&t.id, "a.txt", "me"),
                Err(StoreError::Invalid(_))
            ));
            assert!(outside.join("a.txt").exists());
        }
    }
}
