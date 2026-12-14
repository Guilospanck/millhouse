//! Folder-backed ticket store: one Markdown file per ticket, written only by this process.

use crate::projects::{being_removed, valid_name};
use crate::ticket::{
    Attachment, HistoryEntry, Priority, Question, Status, Ticket, neutralise_fence_lines,
};
use crate::ticket_id::{TicketId, TicketIdError, short_number};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt;
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use time::OffsetDateTime;
use tokio::sync::broadcast;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StoreError {
    NotFound(String),
    Invalid(String),
    TooLarge,
    Io(String),
    /// A store file the owner must fix (the ticket number counters); the text names only
    /// the file, so it may be sent to clients.
    Unavailable(String),
}

impl fmt::Display for StoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            StoreError::NotFound(what) => write!(f, "not found: {what}"),
            StoreError::Invalid(m) => write!(f, "invalid: {m}"),
            StoreError::TooLarge => write!(f, "attachment too large"),
            StoreError::Io(m) => write!(f, "io error: {m}"),
            StoreError::Unavailable(m) => write!(f, "{m}"),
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

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewTicket {
    pub title: String,
    pub project: String,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub priority: Option<Priority>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct TicketPatch {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tags: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub priority: Option<Priority>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Filter {
    pub project: Option<String>,
    pub tag: Option<String>,
    pub status: Option<Status>,
    pub priority: Option<Priority>,
}

impl Filter {
    fn is_empty(&self) -> bool {
        self.project.is_none()
            && self.tag.is_none()
            && self.status.is_none()
            && self.priority.is_none()
    }

    fn matches(&self, t: &Ticket) -> bool {
        self.project
            .as_ref()
            .is_none_or(|p| t.project.as_ref() == Some(p))
            && self.tag.as_ref().is_none_or(|g| t.tags.contains(g))
            && self.status.is_none_or(|s| t.status == s)
            && self.priority.is_none_or(|p| t.priority == p)
    }
}

// Short-lived list item serialized as-is; the size gap between variants is intentional.
#[allow(clippy::large_enum_variant)]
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

/// What a conditional write did: wrote the ticket, or found it in another status and
/// wrote nothing.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone)]
pub enum IfStatus {
    Done(Ticket),
    Moved(Status),
}

/// A ticket moved to another project: its full name before and after.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TicketMove {
    pub from: String,
    pub to: String,
}

/// What a move of a ticket that is not in the backlog is refused with.
pub const MOVE_ONLY_BACKLOG: &str = "only a ticket in backlog can move to another project";

type MoveHook = Box<dyn Fn(&TicketMove) + Send + Sync>;
type MoveCheck = Box<dyn Fn(&str) -> std::result::Result<(), String> + Send + Sync>;

/// State guarded by the write lock.
struct Locked {
    /// Full name → text of the ticket file as this store last wrote or saw it. A file whose
    /// text differs was changed by someone else (a hand edit), see `sync_external`.
    seen: HashMap<String, String>,
}

struct Inner {
    dir: PathBuf,
    /// The per-project ticket number counters (see `ticket_numbers`).
    counters: PathBuf,
    /// The registered projects' folder; a ticket must name one of its projects. `None`
    /// (a store opened without it) takes any project name.
    projects_dir: Option<PathBuf>,
    max_attachment_bytes: u64,
    lock: Mutex<Locked>,
    /// Asked before each move, under the lock (see [`Store::on_move_check`]).
    on_move_check: OnceLock<MoveCheck>,
    /// Run after each move, with the lock released (see [`Store::on_move`]).
    on_move: OnceLock<MoveHook>,
    /// Each move, sent after the hook ran (see [`Store::moves`]).
    moves: broadcast::Sender<TicketMove>,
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
        Status::NeedsYou => "needs_you",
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

/// True for `T-<digits>`, any number of digits: the names of the old flat layout.
fn flat_id(id: &str) -> bool {
    id.strip_prefix("T-")
        .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

/// Is `<T-digits><suffix>` a name of the old flat layout?
fn flat_with_suffix(name: &str, suffix: &str) -> bool {
    name.strip_suffix(suffix).is_some_and(flat_id)
}

/// The number of `<short id><suffix>` for a canonical short id (`T-0007`).
fn number_with_suffix(name: &str, suffix: &str) -> Option<u64> {
    short_number(name.strip_suffix(suffix)?)
}

/// Is `name` something the store writes: a ticket file `T-<n>.md`, an attachments folder
/// `T-<n>.attachments`, or a leftover temp file `.T-<n>.tmp`? It sits in a project folder
/// (or, in the old flat layout, directly in the tickets folder). Used by `millhouse reset`
/// to delete nothing else.
pub fn is_store_entry(name: &str) -> bool {
    flat_with_suffix(name, ".md")
        || flat_with_suffix(name, ".attachments")
        || name
            .strip_prefix('.')
            .and_then(|n| n.strip_suffix(".tmp"))
            .is_some_and(flat_id)
}

/// The number of a canonical ticket file name `T-<n>.md`.
fn ticket_number(file_name: &str) -> Option<u64> {
    number_with_suffix(file_name, ".md")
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

/// A pull request url the store keeps: trimmed, non-empty, `https://`, one line.
fn check_pr_url(url: &str) -> Result<&str> {
    let url = url.trim();
    if url.is_empty() {
        return Err(StoreError::Invalid("pr_url must not be empty".into()));
    }
    if !url.starts_with("https://") {
        return Err(StoreError::Invalid(
            "pr_url must start with https://".into(),
        ));
    }
    check_single_line("pr_url", url)?;
    Ok(url)
}

fn check_tags(tags: &[String]) -> Result<()> {
    tags.iter().try_for_each(|t| check_single_line("tag", t))
}

/// Write `dest` atomically: `fill` writes a fresh temp file, which is then renamed
/// over `dest`. The temp file is removed on any failure. A file or symlink already at
/// `tmp` is removed first and the temp file is created exclusively, so a planted
/// symlink is never followed.
pub(crate) fn write_atomic(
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

/// Does `dir` hold an entry named exactly `name`? On a file system that ignores case,
/// `dir.join(name)` also opens an entry spelled otherwise; this does not.
fn has_entry(dir: &Path, name: &str) -> io::Result<bool> {
    for e in fs::read_dir(dir)? {
        if e?.file_name() == name {
            return Ok(true);
        }
    }
    Ok(false)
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

/// History actor for changes made to the folder outside the store.
pub const HAND_EDIT: &str = "hand edit";

/// The problem of a ticket whose project is not registered.
pub const NEEDS_A_PROJECT: &str = "needs a project";

/// The problem of a project folder spelled in another case than registered project
/// `project`.
fn folder_case_problem(project: &str) -> String {
    format!("the folder of project {project} is spelled in another case; rename it")
}

/// The problem of a ticket file with a hand-written `project` line.
pub const PROJECT_FROM_FOLDER: &str = "project comes from the folder; move the ticket instead";

/// Parse a full ticket name. A bare `T-<n>` is `Invalid` with a hint; anything else
/// that is not a full name is `NotFound`, as no ticket has it.
fn parse_id(id: &str) -> Result<TicketId> {
    id.parse::<TicketId>().map_err(|e| match e {
        TicketIdError::Bare(_) => StoreError::Invalid(e.to_string()),
        _ => StoreError::NotFound(id.to_string()),
    })
}

fn media_type(name: &str) -> String {
    mime_guess::from_path(name)
        .first_or_octet_stream()
        .essence_str()
        .to_string()
}

/// The ids of every canonical `T-<n>.md` name (entries of any file type) inside the
/// project folders of `dir`: real folders whose name is a valid project name. Temp
/// files, other names, symlinked folders and folders that cannot be read are skipped.
/// Sorted by project, then number. `Err` only when `dir` itself cannot be read.
fn ticket_ids(dir: &Path) -> io::Result<Vec<TicketId>> {
    let mut out = Vec::new();
    for e in fs::read_dir(dir)? {
        let e = e?;
        let Ok(project) = e.file_name().into_string() else {
            continue;
        };
        // `DirEntry::file_type` does not follow symlinks.
        if !valid_name(&project) || !e.file_type().is_ok_and(|t| t.is_dir()) {
            continue;
        }
        let Ok(rd) = fs::read_dir(e.path()) else {
            continue;
        };
        for f in rd.filter_map(|f| f.ok()) {
            if let Some(number) = ticket_number(&f.file_name().to_string_lossy()) {
                out.push(TicketId {
                    project: project.clone(),
                    number,
                });
            }
        }
    }
    out.sort();
    Ok(out)
}

enum FileText {
    /// No such file, or not a regular file (symlink, folder, FIFO): not a ticket.
    Gone,
    /// A regular file that could not be read as UTF-8 text right now.
    Unreadable,
    Text(String),
}

/// Read a ticket file without following a symlink at `path`, and without blocking on
/// a FIFO swapped in after the check.
fn read_ticket_file(path: &Path) -> FileText {
    match fs::symlink_metadata(path) {
        Ok(m) if m.is_file() => {}
        Ok(_) => return FileText::Gone,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return FileText::Gone,
        Err(_) => return FileText::Unreadable,
    }
    let mut o = fs::OpenOptions::new();
    o.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC);
    }
    let Ok(mut f) = o.open(path) else {
        // Includes ELOOP from a symlink swapped in after the check; the next sync
        // sees it as `Gone`.
        return FileText::Unreadable;
    };
    match f.metadata() {
        Ok(m) if m.is_file() => {}
        Ok(_) => return FileText::Gone,
        Err(_) => return FileText::Unreadable,
    }
    let mut text = String::new();
    match f.read_to_string(&mut text) {
        Ok(_) => FileText::Text(text),
        Err(_) => FileText::Unreadable,
    }
}

/// How much of a question or answer a history line quotes.
const HISTORY_QUOTE_CHARS: usize = 200;

/// The first `n` characters of `s` (characters, not bytes).
fn first_chars(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

/// What a file with an empty front matter and body parses to, in the store.
fn empty_ticket(id: &TicketId) -> Ticket {
    Ticket {
        id: id.to_string(),
        title: None,
        project: Some(id.project.clone()),
        tags: vec![],
        priority: Priority::default(),
        status: Status::default(),
        created_at: OffsetDateTime::UNIX_EPOCH,
        attachments: vec![],
        history: vec![],
        description: String::new(),
        pr_url: None,
        question: None,
        blocked_kind: None,
        extra: toml::Table::new(),
    }
}

/// History is store-owned: every entry the store has seen stays, in order, and the
/// file's entries that are not among them (keyed by time, actor and text) follow. So a
/// file saved from a stale editor buffer cannot erase entries (comments among them)
/// appended after the editor loaded it. True when this changed `t.history`.
fn merge_history(t: &mut Ticket, seen: &[HistoryEntry]) -> bool {
    let mut merged = seen.to_vec();
    merged.extend(t.history.iter().filter(|h| !seen.contains(h)).cloned());
    let changed = merged != t.history;
    t.history = merged;
    changed
}

/// `"; unknown front matter key(s): a, b"` for the unknown keys of `t`, sorted.
fn unknown_keys_note(t: &Ticket) -> String {
    if t.extra.is_empty() {
        return "; unknown front matter keys removed".into();
    }
    let mut keys: Vec<&str> = t.extra.keys().map(String::as_str).collect();
    keys.sort_unstable();
    format!("; unknown front matter key(s): {}", keys.join(", "))
}

/// The history note for a hand edit from `before` to `t`, if anything worth logging
/// changed: the changed fields, then the unknown front matter keys when they changed.
fn hand_edit_note(before: &Ticket, t: &Ticket) -> Option<String> {
    let fields = changed_fields(before, t);
    let extra_changed = before.extra != t.extra;
    if fields.is_empty() && !extra_changed {
        return None;
    }
    let mut note = "edited by hand".to_string();
    if !fields.is_empty() {
        note.push_str(": ");
        note.push_str(&fields.join(", "));
    }
    if extra_changed {
        note.push_str(&unknown_keys_note(t));
    }
    Some(note)
}

/// Hand-edited values the store itself would reject.
fn check_hand_edit(t: &Ticket) -> Result<()> {
    if let Some(v) = &t.title {
        check_single_line("title", v)?;
    }
    check_tags(&t.tags)
}

/// Names of the fields a hand edit may change, in file order. History and
/// `created_at` are not compared; attachments by name only. The project is the folder,
/// which a hand edit of the file cannot change.
fn changed_fields(a: &Ticket, b: &Ticket) -> Vec<&'static str> {
    let names = |t: &Ticket| {
        t.attachments
            .iter()
            .map(|x| x.name.clone())
            .collect::<Vec<_>>()
    };
    [
        ("title", a.title != b.title),
        ("tags", a.tags != b.tags),
        ("priority", a.priority != b.priority),
        ("status", a.status != b.status),
        ("description", a.description != b.description),
        ("pr_url", a.pr_url != b.pr_url),
        ("attachments", names(a) != names(b)),
    ]
    .into_iter()
    .filter_map(|(n, changed)| changed.then_some(n))
    .collect()
}

impl Store {
    /// Open the tickets folder `dir` (made if missing). `counters` is the ticket number
    /// counters file (`<home>/ticket-numbers.toml`).
    pub fn open(dir: PathBuf, counters: PathBuf, max_attachment_bytes: u64) -> io::Result<Store> {
        fs::create_dir_all(&dir)?;
        // Files present at start are taken as they are: seen, not logged.
        let mut seen = HashMap::new();
        for id in ticket_ids(&dir)? {
            let path = dir.join(&id.project).join(format!("{}.md", id.short()));
            if let FileText::Text(text) = read_ticket_file(&path) {
                seen.insert(id.to_string(), text);
            }
        }
        Ok(Store {
            inner: Arc::new(Inner {
                dir,
                counters,
                projects_dir: None,
                max_attachment_bytes,
                lock: Mutex::new(Locked { seen }),
                on_move_check: OnceLock::new(),
                on_move: OnceLock::new(),
                moves: broadcast::channel(64).0,
            }),
        })
    }

    /// From now on a ticket must name a project registered in `dir`: create and update
    /// refuse any other name, and a ticket naming one is flagged and cannot be queued.
    /// Call it before the handle is cloned.
    pub fn with_projects_dir(mut self, dir: PathBuf) -> Store {
        Arc::get_mut(&mut self.inner)
            .expect("with_projects_dir is called before the Store is cloned")
            .projects_dir = Some(dir);
        self
    }

    pub fn dir(&self) -> &Path {
        &self.inner.dir
    }

    /// Ask `f` (given the ticket's current full name) before each move of a ticket to
    /// another project, under the store lock; an error refuses the move with its text (the
    /// runner refuses while it still stops the ticket's run). Set once; a later call is
    /// ignored.
    pub fn on_move_check(
        &self,
        f: impl Fn(&str) -> std::result::Result<(), String> + Send + Sync + 'static,
    ) {
        let _ = self.inner.on_move_check.set(Box::new(f));
    }

    /// Run `f` after each move of a ticket to another project, once the store lock is
    /// released (the runner renames its data there). Set once; a later call is ignored.
    pub fn on_move(&self, f: impl Fn(&TicketMove) + Send + Sync + 'static) {
        let _ = self.inner.on_move.set(Box::new(f));
    }

    /// Every move of a ticket to another project, sent after the [`Store::on_move`] hook
    /// ran.
    pub fn moves(&self) -> broadcast::Receiver<TicketMove> {
        self.inner.moves.subscribe()
    }

    /// Names of ticket files of the old flat layout (`T-<n>.md` directly in the tickets
    /// folder), sorted. They are not read.
    pub fn old_layout_files(&self) -> Vec<String> {
        let Ok(rd) = fs::read_dir(&self.inner.dir) else {
            return vec![];
        };
        let mut out: Vec<String> = rd
            .filter_map(|e| e.ok())
            .filter_map(|e| e.file_name().into_string().ok())
            .filter(|n| flat_with_suffix(n, ".md"))
            .collect();
        out.sort();
        out
    }

    /// The context of the registered project `name`, read from its file now; `None`
    /// when this store has no projects folder or the file is missing or broken.
    pub fn project_context(&self, name: &str) -> Option<crate::ticket::Context> {
        let dir = self.inner.projects_dir.as_deref()?;
        crate::projects::read_project(dir, name)
            .ok()
            .flatten()
            .map(|f| f.context)
    }

    /// The registered project names, or `None` when this store takes any name.
    fn registered_projects(&self) -> Option<io::Result<Vec<String>>> {
        self.inner
            .projects_dir
            .as_deref()
            .map(crate::projects::project_names)
    }

    /// The registered spelling of `name`, or `None` when no such project is registered.
    /// A store without a projects folder takes `name` as it is.
    pub fn registered_name(&self, name: &str) -> Option<String> {
        self.registered_project(name).ok()
    }

    /// The registered spelling of `name` (names are unique without regard to case), or
    /// an error naming it. A store without a projects folder takes `name` as it is.
    fn registered_project(&self, name: &str) -> Result<String> {
        let Some(names) = self.registered_projects() else {
            return Ok(name.to_string());
        };
        let names = names.map_err(|e| StoreError::Io(format!("projects directory: {e}")))?;
        names
            .into_iter()
            .find(|n| n.eq_ignore_ascii_case(name))
            .ok_or_else(|| {
                StoreError::Invalid(format!("no project named \"{name}\"; add it first"))
            })
    }

    /// Is project `project` being removed (it has a removal marker)? Always `false` for a
    /// store without a projects folder.
    pub fn removing(&self, project: &str) -> bool {
        self.inner
            .projects_dir
            .as_deref()
            .is_some_and(|dir| crate::projects::is_removing(dir, project))
    }

    /// Refuse work in project `project` while it is being removed.
    fn check_not_removing(&self, project: &str) -> Result<()> {
        if self.removing(project) {
            return Err(StoreError::Invalid(being_removed(project)));
        }
        Ok(())
    }

    /// [`Ticket::problems`], plus `needs a project` when the ticket's folder is not a
    /// registered project, a rename hint when it is one spelled in another case, and
    /// [`PROJECT_FROM_FOLDER`] when the file has a hand-written
    /// `project` line. `names` is [`Store::registered_projects`]; a folder that cannot
    /// be read flags nothing.
    fn problems_with(t: &Ticket, names: Option<&io::Result<Vec<String>>>) -> Vec<String> {
        let mut out = t.problems();
        if let (Some(p), Some(Ok(names))) = (t.project.as_deref(), names)
            && !p.trim().is_empty()
        {
            match names.iter().find(|n| n.eq_ignore_ascii_case(p)) {
                None => out.push(format!("{NEEDS_A_PROJECT}: no project named \"{p}\"")),
                // Listed under the folder's spelling, but its name and URL take the
                // registered one, which finds no such folder.
                Some(n) if n != p => out.push(folder_case_problem(n)),
                Some(_) => {}
            }
        }
        if t.extra.contains_key("project") {
            out.push(PROJECT_FROM_FOLDER.to_string());
        }
        out
    }

    /// What keeps `t` from being queued: missing fields, or a project that is not
    /// registered.
    pub fn problems(&self, t: &Ticket) -> Vec<String> {
        Self::problems_with(t, self.registered_projects().as_ref())
    }

    pub fn max_attachment_bytes(&self) -> u64 {
        self.inner.max_attachment_bytes
    }

    fn lock(&self) -> MutexGuard<'_, Locked> {
        self.inner.lock.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// The folder of project `project`. Builds a path only.
    fn project_dir(&self, project: &str) -> PathBuf {
        self.inner.dir.join(project)
    }

    fn file_of(&self, id: &TicketId) -> PathBuf {
        self.project_dir(&id.project)
            .join(format!("{}.md", id.short()))
    }

    fn folder_of(&self, id: &TicketId) -> PathBuf {
        self.project_dir(&id.project)
            .join(format!("{}.attachments", id.short()))
    }

    /// Is ticket `id` in the store: a real project folder and a ticket file, both named
    /// exactly as in `id`? So on a file system that ignores case, `WEB/T-0001` does not
    /// open the file of `web/T-0001`. A symlinked project folder is `Invalid`.
    fn ticket_present(&self, id: &TicketId) -> Result<bool> {
        let folder = self.project_dir(&id.project);
        if !is_real_dir(&folder)? || !has_entry(&self.inner.dir, &id.project)? {
            return Ok(false);
        }
        Ok(has_entry(&folder, &format!("{}.md", id.short()))?)
    }

    /// The file of ticket `id` (a full name). Builds a path only; touches nothing.
    pub fn ticket_path(&self, id: &str) -> Result<PathBuf> {
        Ok(self.file_of(&parse_id(id)?))
    }

    /// The attachments folder of ticket `id` (a full name). Builds a path only.
    pub fn attachments_folder(&self, id: &str) -> Result<PathBuf> {
        Ok(self.folder_of(&parse_id(id)?))
    }

    /// Check id and name before any path is built from them.
    fn check_attachment_args(id: &str, name: &str) -> Result<TicketId> {
        let id = parse_id(id)?;
        if !valid_attachment_name(name) {
            return Err(StoreError::Invalid(format!(
                "bad attachment name: {name:?}"
            )));
        }
        Ok(id)
    }

    fn read(&self, id: &str) -> Result<Ticket> {
        let tid = parse_id(id)?;
        if !self.ticket_present(&tid)? {
            return Err(StoreError::NotFound(id.to_string()));
        }
        let text = match fs::read_to_string(self.file_of(&tid)) {
            Ok(t) => t,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                return Err(StoreError::NotFound(id.to_string()));
            }
            Err(e) => return Err(e.into()),
        };
        let mut t =
            Ticket::parse(id, &text).map_err(|e| StoreError::Invalid(format!("{id}: {e}")))?;
        t.project = Some(tid.project);
        Ok(t)
    }

    /// The only path that writes ticket files. Takes the locked state, so the caller
    /// holds the write lock, and records the written text as seen. Makes the project
    /// folder when missing; a symlinked one, or one spelled in another case (a file
    /// system that ignores case), is refused.
    fn write(&self, g: &mut Locked, t: &mut Ticket) -> Result<()> {
        if t.created_at == OffsetDateTime::UNIX_EPOCH {
            t.created_at = OffsetDateTime::now_utc();
        }
        let id = parse_id(&t.id)?;
        let folder = self.make_project_folder(&id.project)?;
        let path = self.file_of(&id);
        let tmp = folder.join(format!(".{}.tmp", id.short()));
        let text = t
            .render()
            .map_err(|e| StoreError::Invalid(format!("{}: {e}", t.id)))?;
        write_atomic(&tmp, &path, |f| f.write_all(text.as_bytes()))?;
        g.seen.insert(t.id.clone(), text);
        Ok(())
    }

    /// Make the folder of `project` when missing and return it. A symlinked one, or one
    /// spelled in another case (a file system that ignores case), is refused.
    fn make_project_folder(&self, project: &str) -> Result<PathBuf> {
        let folder = self.project_dir(project);
        if !is_real_dir(&folder)? {
            fs::create_dir(&folder)?;
        } else if !has_entry(&self.inner.dir, project)? {
            return Err(StoreError::Invalid(folder_case_problem(project)));
        }
        Ok(folder)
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
        let project = self.registered_project(&n.project)?;
        self.check_not_removing(&project)?;
        // The folder name; a store without a projects folder takes any name.
        if !valid_name(&project) {
            return Err(StoreError::Invalid(format!(
                "bad project name: {project:?}"
            )));
        }
        let mut g = self.lock();
        let num = self.allocate_number(&project)?;
        let id = TicketId::new(&project, num).map_err(|e| StoreError::Invalid(e.to_string()))?;
        let mut t = Ticket {
            id: id.to_string(),
            title: Some(n.title),
            project: Some(project),
            tags: clean_tags(n.tags),
            priority: n.priority.unwrap_or_default(),
            status: Status::Backlog,
            created_at: OffsetDateTime::now_utc(),
            attachments: vec![],
            history: vec![],
            description: n.description,
            pr_url: None,
            question: None,
            blocked_kind: None,
            extra: toml::Table::new(),
        };
        Self::note(&mut t, actor, "created".into());
        self.write(&mut g, &mut t)?;
        Ok(t)
    }

    /// The next ticket number of `project`: above every `T-<n>.md` file and every
    /// `T-<n>.attachments` folder in its folder, and not below its counter, which is then
    /// moved past it (atomically, before the ticket is written). So a number is never
    /// reused, even when the counters file is lost. The caller holds the write lock.
    fn allocate_number(&self, project: &str) -> Result<u64> {
        let floor = self.number_floor(project)?;
        crate::ticket_numbers::allocate(&self.inner.counters, project, floor)
            .map_err(StoreError::Unavailable)
    }

    /// The number [`Store::allocate_number`] would hand out for `project` now, without
    /// moving its counter.
    pub fn next_number(&self, project: &str) -> Result<u64> {
        if !valid_name(project) {
            return Err(StoreError::Invalid(format!(
                "bad project name: {project:?}"
            )));
        }
        let _g = self.lock();
        let floor = self.number_floor(project)?;
        let counters =
            crate::ticket_numbers::read(&self.inner.counters).map_err(StoreError::Unavailable)?;
        Ok(counters.get(project).copied().unwrap_or(1).max(floor))
    }

    /// One above the highest ticket number in the folder of `project` (ticket files and
    /// attachments folders), so 1 for an empty or missing folder.
    fn number_floor(&self, project: &str) -> Result<u64> {
        let folder = self.project_dir(project);
        let mut max = 0;
        if is_real_dir(&folder)? {
            for e in fs::read_dir(&folder)? {
                let name = e?.file_name().to_string_lossy().into_owned();
                // A file system that ignores case would let `T-<n>.md` replace a
                // hand-made `t-<n>.md`: count those too.
                let name = match name.get(..2) {
                    Some("t-") => format!("T-{}", name[2..].to_ascii_lowercase()),
                    _ => name,
                };
                if let Some(n) =
                    ticket_number(&name).or_else(|| number_with_suffix(&name, ".attachments"))
                {
                    max = max.max(n);
                }
            }
        }
        max.checked_add(1).ok_or_else(|| {
            StoreError::Invalid(format!("ticket number counter exhausted for {project}"))
        })
    }

    /// Delete the tickets folder of `project` (its ticket files and attachments) and
    /// forget what the store has seen of its tickets. Only the entry named exactly
    /// `project` is touched; a symlink is removed, never followed. A missing folder is
    /// fine. The ticket number counters are left as they are.
    pub fn remove_project(&self, project: &str) -> Result<()> {
        if !valid_name(project) {
            return Err(StoreError::Invalid(format!(
                "bad project name: {project:?}"
            )));
        }
        let mut g = self.lock();
        if has_entry(&self.inner.dir, project)? {
            let path = self.project_dir(project);
            if fs::symlink_metadata(&path)?.is_dir() {
                fs::remove_dir_all(&path)?;
            } else {
                fs::remove_file(&path)?;
            }
        }
        let prefix = format!("{project}/");
        g.seen.retain(|id, _| !id.starts_with(&prefix));
        Ok(())
    }

    pub fn get(&self, id: &str) -> Result<Ticket> {
        self.read(id)
    }

    /// Every ticket in the project folders, by project, then number.
    pub fn list(&self, f: &Filter) -> Vec<TicketEntry> {
        let ids = ticket_ids(&self.inner.dir).unwrap_or_default();
        let names = self.registered_projects();
        let mut out = Vec::new();
        for id in ids {
            let id = id.to_string();
            match self.read(&id) {
                Ok(t) => {
                    if f.matches(&t) {
                        let problems = Self::problems_with(&t, names.as_ref());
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

    /// Change the given fields. A `project` other than the ticket's own (compared
    /// without regard to case) moves the ticket there, under that project's next number;
    /// only a ticket in the backlog moves, see [`Store::move_locked`]. The returned
    /// ticket has its new id. The [`Store::on_move`] hook and [`Store::moves`] hear of a
    /// move after the lock is released.
    pub fn update(&self, id: &str, p: TicketPatch, actor: &str) -> Result<Ticket> {
        let mut g = self.lock();
        let (t, moved) = self.update_locked(&mut g, id, p, actor)?;
        drop(g);
        if let Some(m) = moved {
            if let Some(hook) = self.inner.on_move.get() {
                hook(&m);
            }
            // No subscribers is fine.
            let _ = self.inner.moves.send(m);
        }
        Ok(t)
    }

    fn update_locked(
        &self,
        g: &mut Locked,
        id: &str,
        p: TicketPatch,
        actor: &str,
    ) -> Result<(Ticket, Option<TicketMove>)> {
        self.sync_before_write(g, id)?;
        let mut t = self.read(id)?;
        let old = parse_id(id)?;
        let mut target = None;
        if let Some(v) = p.project {
            if v.trim().is_empty() {
                return Err(StoreError::Invalid("project must not be empty".into()));
            }
            check_single_line("project", &v)?;
            let name = self.registered_project(&v)?;
            if !name.eq_ignore_ascii_case(&old.project) {
                self.check_not_removing(&old.project)?;
                self.check_not_removing(&name)?;
                if !valid_name(&name) {
                    return Err(StoreError::Invalid(format!("bad project name: {name:?}")));
                }
                if t.status != Status::Backlog {
                    return Err(StoreError::Invalid(MOVE_ONLY_BACKLOG.into()));
                }
                if let Some(check) = self.inner.on_move_check.get() {
                    check(&t.id).map_err(StoreError::Invalid)?;
                }
                target = Some(name);
            }
        }
        let mut changed: Vec<&str> = Vec::new();
        if let Some(v) = p.title {
            if v.trim().is_empty() {
                return Err(StoreError::Invalid("title must not be empty".into()));
            }
            check_single_line("title", &v)?;
            t.title = Some(v);
            changed.push("title");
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
        if let Some(project) = target {
            return self.move_locked(g, t, &old, &project, &changed, actor);
        }
        if changed.is_empty() {
            return Ok((t, None));
        }
        Self::note(&mut t, actor, format!("updated {}", changed.join(", ")));
        self.write(g, &mut t)?;
        Ok((t, None))
    }

    /// Move ticket `t` (`old`, in the backlog, other fields already applied) to
    /// `project` under its next number: make the folder, rename the attachments folder,
    /// write the new file, then remove the old one. A failure after the attachments
    /// were renamed renames them back, so the old ticket is left whole; a number
    /// allocated for a failed move is not handed out again.
    fn move_locked(
        &self,
        g: &mut Locked,
        mut t: Ticket,
        old: &TicketId,
        project: &str,
        changed: &[&str],
        actor: &str,
    ) -> Result<(Ticket, Option<TicketMove>)> {
        let num = self.allocate_number(project)?;
        let new = TicketId::new(project, num).map_err(|e| StoreError::Invalid(e.to_string()))?;
        self.make_project_folder(project)?;
        let old_att = self.folder_of(old);
        let new_att = self.folder_of(&new);
        let has_att = match fs::symlink_metadata(&old_att) {
            Ok(_) => true,
            Err(e) if e.kind() == io::ErrorKind::NotFound => false,
            Err(e) => return Err(e.into()),
        };
        if has_att {
            if fs::symlink_metadata(&new_att).is_ok() {
                return Err(StoreError::Invalid(format!(
                    "{new} already has an attachments folder"
                )));
            }
            fs::rename(&old_att, &new_att)?;
        }
        let undo_att = || {
            if has_att && let Err(e) = fs::rename(&new_att, &old_att) {
                eprintln!("could not rename the attachments of {new} back to {old}: {e}");
            }
        };
        t.id = new.to_string();
        t.project = Some(project.to_string());
        Self::note(&mut t, actor, format!("moved from {old}"));
        if !changed.is_empty() {
            Self::note(&mut t, actor, format!("updated {}", changed.join(", ")));
        }
        if let Err(e) = self.write(g, &mut t) {
            undo_att();
            return Err(e);
        }
        if let Err(e) = fs::remove_file(self.file_of(old)) {
            let _ = fs::remove_file(self.file_of(&new));
            g.seen.remove(&t.id);
            undo_att();
            return Err(e.into());
        }
        g.seen.remove(&old.to_string());
        let m = TicketMove {
            from: old.to_string(),
            to: t.id.clone(),
        };
        Ok((t, Some(m)))
    }

    pub fn set_status(
        &self,
        id: &str,
        status: Status,
        note: Option<&str>,
        actor: &str,
    ) -> Result<Ticket> {
        let mut g = self.lock();
        self.sync_before_write(&mut g, id)?;
        self.set_status_locked(&mut g, id, status, note, None, actor)
    }

    fn set_status_locked(
        &self,
        g: &mut Locked,
        id: &str,
        status: Status,
        note: Option<&str>,
        kind: Option<&str>,
        actor: &str,
    ) -> Result<Ticket> {
        if status == Status::NeedsYou {
            return Err(StoreError::Invalid(
                "needs_you is set only when an agent asks a question".into(),
            ));
        }
        let mut t = self.read(id)?;
        if status == Status::Queued {
            if let Some(p) = t.project.as_deref() {
                self.check_not_removing(p)?;
            }
            let problems = self.problems(&t);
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
        t.question = None;
        t.blocked_kind = kind
            .filter(|_| status == Status::Blocked)
            .map(str::to_string);
        Self::note(&mut t, actor, text);
        self.write(g, &mut t)?;
        Ok(t)
    }

    /// Set the status of ticket `id` only if it is still `expect`, checked and written under
    /// one lock, so no other store write can land in between.
    pub fn set_status_if(
        &self,
        id: &str,
        expect: Status,
        status: Status,
        note: Option<&str>,
        actor: &str,
    ) -> Result<IfStatus> {
        let mut g = self.lock();
        self.sync_before_write(&mut g, id)?;
        let now = self.read(id)?.status;
        if now != expect {
            return Ok(IfStatus::Moved(now));
        }
        self.set_status_locked(&mut g, id, status, note, None, actor)
            .map(IfStatus::Done)
    }

    /// Like [`Store::set_status_if`] to `blocked`, tagging the ticket with `kind` (what a
    /// client can do about it, such as `github_token`).
    pub fn set_blocked_if(
        &self,
        id: &str,
        expect: Status,
        note: Option<&str>,
        kind: Option<&str>,
        actor: &str,
    ) -> Result<IfStatus> {
        let mut g = self.lock();
        self.sync_before_write(&mut g, id)?;
        let now = self.read(id)?.status;
        if now != expect {
            return Ok(IfStatus::Moved(now));
        }
        self.set_status_locked(&mut g, id, Status::Blocked, note, kind, actor)
            .map(IfStatus::Done)
    }

    /// Record pull request `url` and set status `in_review`, in one write, only if ticket
    /// `id` is still `expect`. A `url` that `set_pr_url` would refuse is `Invalid` and
    /// nothing is written.
    pub fn set_review_if(
        &self,
        id: &str,
        expect: Status,
        url: &str,
        actor: &str,
    ) -> Result<IfStatus> {
        let url = check_pr_url(url)?;
        let mut g = self.lock();
        self.sync_before_write(&mut g, id)?;
        let mut t = self.read(id)?;
        if t.status != expect {
            return Ok(IfStatus::Moved(t.status));
        }
        t.pr_url = Some(url.to_string());
        Self::note(&mut t, actor, format!("set pr_url {url}"));
        let text = format!(
            "set status {} → {}",
            status_name(t.status),
            status_name(Status::InReview)
        );
        Self::note(&mut t, actor, text);
        t.status = Status::InReview;
        t.blocked_kind = None;
        self.write(&mut g, &mut t)?;
        Ok(IfStatus::Done(t))
    }

    /// Record question `q` and set status `needs_you`, in one write, only if ticket `id`
    /// is still `expect`.
    pub fn ask_if(&self, id: &str, expect: Status, q: Question, actor: &str) -> Result<IfStatus> {
        let mut g = self.lock();
        self.sync_before_write(&mut g, id)?;
        let mut t = self.read(id)?;
        if t.status != expect {
            return Ok(IfStatus::Moved(t.status));
        }
        let text = format!(
            "{} asks: {}",
            q.step,
            first_chars(&q.text, HISTORY_QUOTE_CHARS)
        );
        t.status = Status::NeedsYou;
        t.question = Some(q);
        Self::note(&mut t, actor, text);
        self.write(&mut g, &mut t)?;
        Ok(IfStatus::Done(t))
    }

    /// Clear the question and set status `working`, in one write, only if ticket `id` is
    /// `needs_you`.
    pub fn answer_if(&self, id: &str, text: &str, actor: &str) -> Result<IfStatus> {
        let mut g = self.lock();
        self.sync_before_write(&mut g, id)?;
        let mut t = self.read(id)?;
        if let Some(p) = t.project.as_deref() {
            self.check_not_removing(p)?;
        }
        if t.status != Status::NeedsYou {
            return Ok(IfStatus::Moved(t.status));
        }
        t.status = Status::Working;
        t.question = None;
        Self::note(
            &mut t,
            actor,
            format!("answered: {}", first_chars(text, HISTORY_QUOTE_CHARS)),
        );
        self.write(&mut g, &mut t)?;
        Ok(IfStatus::Done(t))
    }

    pub fn queue(&self, id: &str, actor: &str) -> Result<Ticket> {
        self.set_status(id, Status::Queued, None, actor)
    }

    pub fn unqueue(&self, id: &str, actor: &str) -> Result<Ticket> {
        let mut g = self.lock();
        self.sync_before_write(&mut g, id)?;
        let t = self.read(id)?;
        if t.status != Status::Queued {
            return Err(StoreError::Invalid(format!("{id} is not queued")));
        }
        self.set_status_locked(&mut g, id, Status::Backlog, None, None, actor)
    }

    /// Record the pull request opened for ticket `id`. Only `https://` urls on one line.
    pub fn set_pr_url(&self, id: &str, url: &str, actor: &str) -> Result<Ticket> {
        let url = check_pr_url(url)?;
        let mut g = self.lock();
        self.sync_before_write(&mut g, id)?;
        let mut t = self.read(id)?;
        t.pr_url = Some(url.to_string());
        Self::note(&mut t, actor, format!("set pr_url {url}"));
        self.write(&mut g, &mut t)?;
        Ok(t)
    }

    pub fn comment(&self, id: &str, text: &str, actor: &str) -> Result<Ticket> {
        if text.trim().is_empty() {
            return Err(StoreError::Invalid("comment must not be empty".into()));
        }
        let mut g = self.lock();
        self.sync_before_write(&mut g, id)?;
        let mut t = self.read(id)?;
        Self::note(&mut t, actor, format!("comment: {text}"));
        self.write(&mut g, &mut t)?;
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
        let tid = Self::check_attachment_args(id, name)?;
        if bytes.len() as u64 > self.inner.max_attachment_bytes {
            return Err(StoreError::TooLarge);
        }
        let mut g = self.lock();
        self.sync_before_write(&mut g, id)?;
        let mut t = self.read(id)?;
        if t.attachments.iter().any(|a| a.name == name) {
            return Err(StoreError::Invalid(format!(
                "{id} already has an attachment named {name:?}"
            )));
        }
        let dir = self.folder_of(&tid);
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
            media_type: media_type(name),
            size: bytes.len() as u64,
            added_by: actor.to_string(),
            added_at: OffsetDateTime::now_utc(),
        };
        t.attachments.push(a.clone());
        Self::note(&mut t, actor, format!("attachment added: {name}"));
        if let Err(e) = self.write(&mut g, &mut t) {
            // Keep the folder in sync with the front matter.
            let _ = fs::remove_file(&dest);
            return Err(e);
        }
        Ok(a)
    }

    /// Path of a listed attachment that exists as a plain file directly inside the
    /// ticket's attachments folder. A symlinked folder or file is `Invalid`.
    pub fn attachment_path(&self, id: &str, name: &str) -> Result<PathBuf> {
        let tid = Self::check_attachment_args(id, name)?;
        let t = self.read(id)?;
        let missing = || StoreError::NotFound(format!("{id} attachment {name}"));
        if !t.attachments.iter().any(|a| a.name == name) {
            return Err(missing());
        }
        let dir = self.folder_of(&tid);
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
        let tid = Self::check_attachment_args(id, name)?;
        let mut g = self.lock();
        self.sync_before_write(&mut g, id)?;
        let mut t = self.read(id)?;
        let Some(i) = t.attachments.iter().position(|a| a.name == name) else {
            return Err(StoreError::NotFound(format!("{id} attachment {name}")));
        };
        let dir = self.folder_of(&tid);
        if is_real_dir(&dir)? {
            match fs::remove_file(dir.join(name)) {
                Ok(()) => {}
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => return Err(e.into()),
            }
        }
        t.attachments.remove(i);
        Self::note(&mut t, actor, format!("attachment removed: {name}"));
        self.write(&mut g, &mut t)
    }

    /// Pick up changes made to the folder by anything other than this store (an editor,
    /// `cp`, `rm`) and append them to the tickets' history as actor [`HAND_EDIT`]. Runs
    /// under the write lock. Returns the ids whose history it appended to, by project,
    /// then number.
    ///
    /// Inherent race: an editor that writes a file in place can be read half-written.
    /// The caller guards against it by debouncing (see `watch::watch`); a file that is
    /// unparsable at that moment is left alone and logged once it is valid again.
    ///
    /// Only the store's own write path updates what it has seen, and a ticket it
    /// rewrites here is recorded as seen, so a second run, or a run triggered by this
    /// run's own writes, logs nothing.
    pub fn sync_external(&self) -> Vec<String> {
        let mut g = self.lock();
        let Ok(on_disk) = ticket_ids(&self.inner.dir) else {
            // Cannot list the folder: forget nothing, log nothing.
            return vec![];
        };
        let mut ids: BTreeSet<TicketId> = on_disk.into_iter().collect();
        // Seen ids whose file is gone are visited too, so they are forgotten.
        ids.extend(g.seen.keys().filter_map(|id| id.parse::<TicketId>().ok()));
        ids.into_iter()
            .map(|id| id.to_string())
            // An invalid hand edit is left for the owner to fix; nothing to log yet.
            .filter(|id| self.sync_ticket(&mut g, id, true).unwrap_or(false))
            .collect()
    }

    /// Run by every store mutation before it reads the ticket: a hand edit made just
    /// before is logged, and one the store would reject refuses the mutation, so the
    /// mutation's write never takes such an edit over unlogged.
    fn sync_before_write(&self, g: &mut Locked, id: &str) -> Result<()> {
        self.sync_ticket(g, id, false).map(drop).map_err(|what| {
            StoreError::Invalid(format!(
                "the ticket file has an invalid hand edit: {what}; fix the file first"
            ))
        })
    }

    /// Sync one ticket file with what the store has seen; see `sync_external`. `Ok(true)`
    /// when history was appended.
    ///
    /// Store mutations call this first with `attachments` false (see
    /// `sync_before_write`), so a hand edit of the file made just before them is logged
    /// rather than silently taken over by their write. Attachment changes need no such
    /// guard: they are worked out afresh from the folder on every full sync, so a store
    /// write in between loses none of them.
    ///
    /// History is store-owned (see `merge_history`): entries missing from a hand-edited
    /// file are put back, even when nothing else changed. A hand edit that queues a
    /// flagged ticket, or flags a queued one, sends it back to the backlog.
    ///
    /// A file that cannot be read or parsed is left untouched, as is its seen text, so
    /// the edit is logged once the file is valid again. So is a file whose hand-edited
    /// values the store would reject; that case is `Err` with what is wrong.
    fn sync_ticket(
        &self,
        g: &mut Locked,
        id: &str,
        attachments: bool,
    ) -> std::result::Result<bool, String> {
        let Ok(tid) = parse_id(id) else {
            return Ok(false);
        };
        match self.ticket_present(&tid) {
            Ok(true) => {}
            // No project folder or file by that exact name, or a symlinked folder: no
            // ticket of this store.
            Ok(false) | Err(StoreError::Invalid(_)) => {
                g.seen.remove(id);
                return Ok(false);
            }
            Err(_) => return Ok(false),
        }
        let text = match read_ticket_file(&self.file_of(&tid)) {
            FileText::Gone => {
                g.seen.remove(id);
                return Ok(false);
            }
            FileText::Unreadable => return Ok(false),
            FileText::Text(text) => text,
        };
        let Ok(mut t) = Ticket::parse(id, &text) else {
            return Ok(false);
        };
        t.project = Some(tid.project.clone());
        // A hand edit may move the ticket off `blocked`: the kind goes with it.
        if t.status != Status::Blocked {
            t.blocked_kind = None;
        }
        let mut notes = Vec::new();
        let mut restored = false;
        let edited = match g.seen.get(id) {
            None => {
                let mut note = "created by hand".to_string();
                if !t.extra.is_empty() {
                    note.push_str(&unknown_keys_note(&t));
                }
                notes.push(note);
                true
            }
            Some(old) if *old != text => {
                // Seen text that never parsed (broken at start) counts as empty, and
                // has no history to keep.
                let before = match Ticket::parse(id, old) {
                    Ok(mut b) => {
                        restored = merge_history(&mut t, &b.history);
                        b.project = t.project.clone();
                        b
                    }
                    Err(_) => empty_ticket(&tid),
                };
                notes.extend(hand_edit_note(&before, &t));
                true
            }
            Some(_) => false,
        };
        if edited && t.status == Status::Queued {
            let problems = self.problems(&t);
            if !problems.is_empty() {
                t.status = Status::Backlog;
                notes.push(format!("queue refused: {}", problems.join(", ")));
            }
        }
        if attachments {
            notes.extend(self.sync_attachments(&mut t));
        }
        if notes.is_empty() && !restored {
            // Nothing worth logging (same text, or only history entries added or
            // created_at edited).
            g.seen.insert(id.to_string(), text);
            return Ok(false);
        }
        check_hand_edit(&t).map_err(|e| match e {
            StoreError::Invalid(m) => m,
            e => e.to_string(),
        })?;
        let logged = !notes.is_empty();
        for n in notes {
            Self::note(&mut t, HAND_EDIT, n);
        }
        // Fails before touching the file when the ticket cannot be rendered (for
        // example a hand-written history line `+++`); `seen` is then unchanged.
        match self.write(g, &mut t) {
            Ok(()) => Ok(logged),
            Err(StoreError::Invalid(m)) => Err(m),
            Err(_) => Ok(false),
        }
    }

    /// Make `t.attachments` match the plain files in its attachments folder and return
    /// one history note per change. Names failing [`valid_attachment_name`] (dotfiles
    /// such as `.upload.tmp`), symlinks and other non-regular entries are not
    /// attachments. A folder that is a symlink or cannot be read leaves the list as is.
    fn sync_attachments(&self, t: &mut Ticket) -> Vec<String> {
        let Ok(dir) = self.attachments_folder(&t.id) else {
            return vec![];
        };
        let mut present: BTreeMap<String, u64> = BTreeMap::new();
        match is_real_dir(&dir) {
            Ok(true) => {
                let Ok(rd) = fs::read_dir(&dir) else {
                    return vec![];
                };
                for e in rd {
                    let Ok(e) = e else { return vec![] };
                    let Ok(name) = e.file_name().into_string() else {
                        continue;
                    };
                    if !valid_attachment_name(&name) {
                        continue;
                    }
                    // `DirEntry` file type and metadata do not follow symlinks.
                    match e.metadata() {
                        Ok(m) if m.file_type().is_file() => {
                            present.insert(name, m.len());
                        }
                        Ok(_) => {}
                        Err(_) => return vec![],
                    }
                }
            }
            Ok(false) => {}
            Err(_) => return vec![],
        }
        let mut notes = Vec::new();
        t.attachments.retain_mut(|a| match present.get(&a.name) {
            None => {
                notes.push(format!("attachment removed by hand: {}", a.name));
                false
            }
            Some(&size) => {
                if size != a.size {
                    a.size = size;
                    notes.push(format!("attachment changed by hand: {}", a.name));
                }
                true
            }
        });
        for (name, size) in present {
            if t.attachments.iter().any(|a| a.name == name) {
                continue;
            }
            notes.push(format!("attachment added by hand: {name}"));
            t.attachments.push(Attachment {
                media_type: media_type(&name),
                name,
                size,
                added_by: HAND_EDIT.to_string(),
                added_at: OffsetDateTime::now_utc(),
            });
        }
        notes
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn new(title: &str) -> NewTicket {
        NewTicket {
            title: title.into(),
            project: "p".into(),
            tags: vec![],
            description: "desc\n".into(),
            priority: None,
        }
    }

    /// Write a ticket file by hand at `dir/<project>/<short>.md`, making the folder.
    fn put(s: &Store, id: &str, text: &str) {
        let path = s.ticket_path(id).unwrap();
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn store() -> (tempfile::TempDir, Store) {
        let d = tempfile::tempdir().unwrap();
        let s = Store::open(
            d.path().join("tickets"),
            d.path().join("ticket-numbers.toml"),
            1000,
        )
        .unwrap();
        (d, s)
    }

    fn question(text: &str) -> Question {
        Question {
            text: text.into(),
            choices: vec!["a".into(), "b".into()],
            step: "agent".into(),
            asked_at: OffsetDateTime::now_utc(),
        }
    }

    /// A ticket moved to `working`, as the runner leaves it.
    fn working(s: &Store) -> Ticket {
        let t = s.create(new("a"), "me").unwrap();
        s.set_status(&t.id, Status::Working, None, "runner")
            .unwrap()
    }

    #[test]
    fn ask_if_sets_question_status_and_history() {
        let (_d, s) = store();
        let t = working(&s);
        let long = "é".repeat(250);
        let IfStatus::Done(d) = s
            .ask_if(&t.id, Status::Working, question(&long), "runner")
            .unwrap()
        else {
            panic!()
        };
        assert_eq!(d.status, Status::NeedsYou);
        assert_eq!(d.question.as_ref().unwrap().text, long);
        let h = d.history.last().unwrap();
        assert_eq!(h.actor, "runner");
        assert_eq!(h.text, format!("agent asks: {}", "é".repeat(200)));
        assert_eq!(s.get(&t.id).unwrap(), d);
    }

    #[test]
    fn ask_if_from_another_status_writes_nothing() {
        let (_d, s) = store();
        let t = s.create(new("a"), "me").unwrap();
        let r = s
            .ask_if(&t.id, Status::Working, question("why?"), "runner")
            .unwrap();
        assert!(matches!(r, IfStatus::Moved(Status::Backlog)), "{r:?}");
        let same = s.get(&t.id).unwrap();
        assert_eq!(same, t);
    }

    #[test]
    fn answer_if_clears_question_and_sets_working() {
        let (_d, s) = store();
        let t = working(&s);
        s.ask_if(&t.id, Status::Working, question("why?"), "runner")
            .unwrap();
        let answer = "x".repeat(300);
        let IfStatus::Done(d) = s.answer_if(&t.id, &answer, "owner").unwrap() else {
            panic!()
        };
        assert_eq!(d.status, Status::Working);
        assert_eq!(d.question, None);
        let h = d.history.last().unwrap();
        assert_eq!(h.actor, "owner");
        assert_eq!(h.text, format!("answered: {}", "x".repeat(200)));
        assert_eq!(s.get(&t.id).unwrap(), d);
    }

    #[test]
    fn answer_if_refuses_a_ticket_not_waiting() {
        let (_d, s) = store();
        let t = working(&s);
        let r = s.answer_if(&t.id, "yes", "owner").unwrap();
        assert!(matches!(r, IfStatus::Moved(Status::Working)), "{r:?}");
        assert_eq!(s.get(&t.id).unwrap(), t);
    }

    #[test]
    fn set_status_to_needs_you_is_refused() {
        let (_d, s) = store();
        let t = working(&s);
        assert!(matches!(
            s.set_status(&t.id, Status::NeedsYou, None, "agent"),
            Err(StoreError::Invalid(_))
        ));
        assert!(matches!(
            s.set_status_if(&t.id, Status::Working, Status::NeedsYou, None, "agent"),
            Err(StoreError::Invalid(_))
        ));
        assert_eq!(s.get(&t.id).unwrap(), t);
    }

    #[test]
    fn moving_out_of_needs_you_clears_the_question() {
        let (_d, s) = store();
        let t = working(&s);
        s.ask_if(&t.id, Status::Working, question("why?"), "runner")
            .unwrap();
        let b = s
            .set_status(&t.id, Status::Blocked, Some("gave up"), "me")
            .unwrap();
        assert_eq!(b.question, None);
        assert_eq!(s.get(&t.id).unwrap().question, None);
    }

    #[test]
    fn blocked_kind_round_trips_and_clears() {
        let (_d, s) = store();
        let t = s.create(new("a"), "me").unwrap();
        s.queue(&t.id, "me").unwrap();
        s.set_status(&t.id, Status::Working, None, "runner")
            .unwrap();
        s.set_blocked_if(
            &t.id,
            Status::Working,
            Some("x"),
            Some("github_token"),
            "runner",
        )
        .unwrap();
        assert_eq!(
            s.get(&t.id).unwrap().blocked_kind.as_deref(),
            Some("github_token")
        );
        s.set_status(&t.id, Status::Queued, None, "me").unwrap();
        assert_eq!(s.get(&t.id).unwrap().blocked_kind, None);
        // Blocked without a kind, and an old file without the field.
        s.set_status(&t.id, Status::Blocked, Some("y"), "me")
            .unwrap();
        assert_eq!(s.get(&t.id).unwrap().blocked_kind, None);
        let old = Ticket::parse("T-0009", "+++\nstatus = \"blocked\"\n+++\n").unwrap();
        assert_eq!(old.blocked_kind, None);
    }

    #[test]
    fn old_ticket_file_without_question_loads() {
        let (_d, s) = store();
        put(
            &s,
            "p/T-0009",
            "+++\ntitle = \"old\"\nstatus = \"working\"\n+++\nbody\n",
        );
        let t = s.get("p/T-0009").unwrap();
        assert_eq!(t.status, Status::Working);
        assert_eq!(t.question, None);
    }

    #[test]
    fn set_pr_url_stores_and_logs() {
        let (_d, s) = store();
        let t = s.create(new("a"), "me").unwrap();
        let u = "https://github.com/o/r/pull/7";
        let t = s.set_pr_url(&t.id, u, "agent").unwrap();
        assert_eq!(t.pr_url.as_deref(), Some(u));
        let last = t.history.last().unwrap();
        assert_eq!(last.actor, "agent");
        assert_eq!(last.text, format!("set pr_url {u}"));
        assert_eq!(s.get(&t.id).unwrap().pr_url.as_deref(), Some(u));
    }

    #[test]
    fn set_pr_url_rejects_non_https_and_empty() {
        let (_d, s) = store();
        let t = s.create(new("a"), "me").unwrap();
        for bad in [
            "",
            "  ",
            "http://x/y",
            "ftp://x",
            "github.com/x",
            "https://a\nb",
        ] {
            assert!(
                matches!(
                    s.set_pr_url(&t.id, bad, "agent"),
                    Err(StoreError::Invalid(_))
                ),
                "{bad:?}"
            );
        }
        assert_eq!(s.get(&t.id).unwrap().pr_url, None);
    }

    #[test]
    fn own_pr_url_write_is_not_logged_as_hand_edit() {
        let (_d, s) = store();
        let t = s.create(new("a"), "me").unwrap();
        s.set_pr_url(&t.id, "https://github.com/o/r/pull/7", "agent")
            .unwrap();
        assert!(s.sync_external().is_empty());
    }

    #[test]
    fn create_assigns_sequential_ids_and_writes_file() {
        let (_d, s) = store();
        let a = s.create(new("a"), "me").unwrap();
        let b = s.create(new("b"), "me").unwrap();
        assert_eq!(a.id, "p/T-0001");
        assert_eq!(b.id, "p/T-0002");
        assert!(s.dir().join("p/T-0001.md").exists());
        assert_eq!(a.status, Status::Backlog);
        assert_eq!(a.priority, Priority::Normal);
        assert_eq!(a.history[0].text, "created");
        assert_eq!(a.history[0].actor, "me");
        assert_eq!(s.get("p/T-0002").unwrap(), b);
        assert_eq!(s.max_attachment_bytes(), 1000);
    }

    #[test]
    fn create_refuses_an_exhausted_id_counter() {
        let (d, s) = store();
        let counters = d.path().join("ticket-numbers.toml");
        fs::write(&counters, "p = 18446744073709551615\n").unwrap();
        for _ in 0..2 {
            match s.create(new("a"), "me") {
                Err(StoreError::Unavailable(m)) => assert!(m.contains("counter exhausted"), "{m}"),
                other => panic!("expected Unavailable, got {other:?}"),
            }
        }
        assert!(!s.dir().join("p").exists());
        assert_eq!(
            fs::read_to_string(&counters).unwrap(),
            "p = 18446744073709551615\n"
        );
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
        put(&s, "p/T-0005", "+++\ncontext = \"work\"\n+++\nbody\n");
        assert!(matches!(
            s.queue("p/T-0005", "me"),
            Err(StoreError::Invalid(_))
        ));
        assert!(matches!(
            s.set_status("p/T-0005", Status::Queued, None, "me"),
            Err(StoreError::Invalid(_))
        ));
        assert_eq!(s.get("p/T-0005").unwrap().status, Status::Backlog);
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
    fn set_status_if_writes_only_from_the_expected_status() {
        let (_d, s) = store();
        let t = s.create(new("a"), "me").unwrap();
        let n = t.history.len();
        let r = s
            .set_status_if(&t.id, Status::Queued, Status::Blocked, Some("x"), "runner")
            .unwrap();
        assert!(matches!(r, IfStatus::Moved(Status::Backlog)), "{r:?}");
        let same = s.get(&t.id).unwrap();
        assert_eq!(same.status, Status::Backlog);
        assert_eq!(same.history.len(), n);

        let r = s
            .set_status_if(&t.id, Status::Backlog, Status::Blocked, Some("x"), "runner")
            .unwrap();
        let IfStatus::Done(b) = r else {
            panic!("{r:?}")
        };
        assert_eq!(b.status, Status::Blocked);
        assert_eq!(
            b.history.last().unwrap().text,
            "set status backlog → blocked: x"
        );
    }

    #[test]
    fn set_review_if_saves_url_and_status_together_or_nothing() {
        let (_d, s) = store();
        let t = s.create(new("a"), "me").unwrap();
        let n = t.history.len();
        let url = "https://github.com/o/r/pull/1";
        let r = s
            .set_review_if(&t.id, Status::Working, url, "runner")
            .unwrap();
        assert!(matches!(r, IfStatus::Moved(Status::Backlog)), "{r:?}");
        let same = s.get(&t.id).unwrap();
        assert_eq!(same.pr_url, None);
        assert_eq!(same.history.len(), n);

        assert!(matches!(
            s.set_review_if(&t.id, Status::Backlog, "http://x", "runner"),
            Err(StoreError::Invalid(_))
        ));
        assert_eq!(s.get(&t.id).unwrap().history.len(), n);

        let IfStatus::Done(d) = s
            .set_review_if(&t.id, Status::Backlog, url, "runner")
            .unwrap()
        else {
            panic!()
        };
        assert_eq!(d.status, Status::InReview);
        assert_eq!(d.pr_url.as_deref(), Some(url));
        let texts: Vec<&str> = d.history[n..].iter().map(|h| h.text.as_str()).collect();
        assert_eq!(
            texts,
            [
                format!("set pr_url {url}").as_str(),
                "set status backlog → in_review"
            ]
        );
        assert_eq!(s.get(&t.id).unwrap().status, Status::InReview);
    }

    #[test]
    fn comment_appends_history() {
        let (_d, s) = store();
        let t = s.create(new("a"), "me").unwrap();
        let c = s.comment(&t.id, "hello", "me").unwrap();
        assert_eq!(c.history.last().unwrap().text, "comment: hello");
        assert!(matches!(
            s.comment("p/T-9999", "x", "me"),
            Err(StoreError::NotFound(_))
        ));
    }

    #[test]
    fn epoch_created_at_is_replaced_on_write() {
        let (_d, s) = store();
        put(&s, "p/T-0003", "+++\ntitle = \"t\"\n+++\n");
        assert_eq!(
            s.get("p/T-0003").unwrap().created_at,
            OffsetDateTime::UNIX_EPOCH
        );
        let t = s.comment("p/T-0003", "hi", "me").unwrap();
        assert!(t.created_at > OffsetDateTime::UNIX_EPOCH);
        assert_eq!(s.get("p/T-0003").unwrap().created_at, t.created_at);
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
        s.create(b, "me").unwrap();
        s.queue("api/T-0001", "me").unwrap();
        let ids = |f: Filter| -> Vec<String> {
            s.list(&f)
                .into_iter()
                .map(|e| match e {
                    TicketEntry::Ok { ticket, .. } => ticket.id,
                    TicketEntry::Broken { id, .. } => id,
                })
                .collect()
        };
        assert_eq!(ids(Filter::default()), vec!["api/T-0001", "p/T-0001"]);
        assert_eq!(
            ids(Filter {
                project: Some("api".into()),
                ..Default::default()
            }),
            vec!["api/T-0001"]
        );
        assert_eq!(
            ids(Filter {
                tag: Some("bug".into()),
                ..Default::default()
            }),
            vec!["p/T-0001"]
        );
        assert_eq!(
            ids(Filter {
                status: Some(Status::Queued),
                ..Default::default()
            }),
            vec!["api/T-0001"]
        );
        assert_eq!(
            ids(Filter {
                priority: Some(Priority::High),
                ..Default::default()
            }),
            vec!["p/T-0001"]
        );
    }

    #[test]
    fn list_reports_broken_file_without_failing() {
        let (_d, s) = store();
        s.create(new("a"), "me").unwrap();
        put(&s, "p/T-0002", "+++\ngarbage");
        let l = s.list(&Filter::default());
        assert_eq!(l.len(), 2);
        assert!(matches!(&l[1], TicketEntry::Broken { id, .. } if id == "p/T-0002"));
        let l = s.list(&Filter {
            project: Some("p".into()),
            ..Default::default()
        });
        assert_eq!(l.len(), 1);
        let j = serde_json::to_value(&s.list(&Filter::default())[1]).unwrap();
        assert_eq!(j["kind"], "broken");
    }

    #[test]
    fn hand_edited_file_with_problems_is_listed_with_them() {
        let (_d, s) = store();
        put(&s, "p/T-0001", "+++\npriority = \"high\"\n+++\n");
        match &s.list(&Filter::default())[0] {
            TicketEntry::Ok { problems, .. } => assert_eq!(problems, &["missing title"]),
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
        // Only the canonical spelling is a ticket.
        assert_eq!(ticket_number("T-7.md"), None);
        assert_eq!(ticket_number("T-00007.md"), None);
        let (_d, s) = store();
        fs::create_dir(s.dir().join("p")).unwrap();
        fs::write(s.dir().join("p/T-+5.md"), "+++\n+++\n").unwrap();
        fs::write(s.dir().join("p/T-9.md"), "+++\n+++\n").unwrap();
        assert_eq!(s.create(new("a"), "me").unwrap().id, "p/T-0001");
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
            let s = Store::open(
                d.path().join("tickets"),
                d.path().join("ticket-numbers.toml"),
                10,
            )
            .unwrap();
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
            for id in ["p/T-9999", "../T-0001", "p/T-+1", "x", "p/T-1"] {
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
            assert!(!folder(&s, "p/T-9999").exists());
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

    mod sync {
        use super::*;

        fn file(s: &Store, id: &str) -> PathBuf {
            s.dir().join(format!("{id}.md"))
        }

        fn folder(s: &Store, id: &str) -> PathBuf {
            s.dir().join(format!("{id}.attachments"))
        }

        /// Edit a ticket the way an editor would: rewrite its file without the store.
        fn hand_edit(s: &Store, id: &str, f: impl FnOnce(&mut Ticket)) {
            let mut t = s.get(id).unwrap();
            f(&mut t);
            fs::write(file(s, id), t.render().unwrap()).unwrap();
        }

        fn last(s: &Store, id: &str) -> HistoryEntry {
            s.get(id).unwrap().history.last().unwrap().clone()
        }

        const VALID: &str = "+++\ntitle = \"t\"\n+++\nbody\n";

        #[test]
        fn hand_edit_appends_entry_naming_changed_fields() {
            let (_d, s) = store();
            let t = s.create(new("a"), "me").unwrap();
            hand_edit(&s, &t.id, |t| {
                t.tags = vec!["x".into()];
                t.priority = Priority::High;
            });
            assert_eq!(s.sync_external(), vec![t.id.clone()]);
            let got = s.get(&t.id).unwrap();
            assert_eq!(got.history.len(), 2);
            let h = got.history.last().unwrap();
            assert_eq!(h.text, "edited by hand: tags, priority");
            assert_eq!(h.actor, "hand edit");
            assert!(h.at >= t.history[0].at);
            assert_eq!(got.tags, vec!["x"]);
            assert_eq!(got.priority, Priority::High);
        }

        #[test]
        fn every_compared_field_is_named() {
            let (_d, s) = store();
            let t = s.create(new("a"), "me").unwrap();
            s.add_attachment(&t.id, "a.txt", b"x", "me").unwrap();
            hand_edit(&s, &t.id, |t| {
                t.title = Some("b".into());
                t.tags = vec!["x".into()];
                t.priority = Priority::Low;
                t.status = Status::Done;
                t.description = "other\n".into();
                t.attachments[0].name = "b.txt".into();
            });
            fs::rename(
                folder(&s, &t.id).join("a.txt"),
                folder(&s, &t.id).join("b.txt"),
            )
            .unwrap();
            assert_eq!(s.sync_external(), vec![t.id.clone()]);
            assert_eq!(
                last(&s, &t.id).text,
                "edited by hand: title, tags, priority, status, description, attachments"
            );
        }

        #[test]
        fn own_writes_are_not_logged_as_hand_edits() {
            let (_d, s) = store();
            let t = s.create(new("a"), "me").unwrap();
            s.update(
                &t.id,
                TicketPatch {
                    title: Some("b".into()),
                    ..Default::default()
                },
                "me",
            )
            .unwrap();
            s.comment(&t.id, "hi", "me").unwrap();
            s.set_status(&t.id, Status::Blocked, Some("x\n+++\ny"), "me")
                .unwrap();
            let before = s.get(&t.id).unwrap().history.len();
            assert!(s.sync_external().is_empty());
            assert_eq!(s.get(&t.id).unwrap().history.len(), before);
        }

        #[test]
        fn sync_is_idempotent() {
            let (_d, s) = store();
            let t = s.create(new("a"), "me").unwrap();
            hand_edit(&s, &t.id, |t| t.title = Some("b".into()));
            assert_eq!(s.sync_external(), vec![t.id.clone()]);
            let text = fs::read_to_string(file(&s, &t.id)).unwrap();
            assert!(s.sync_external().is_empty());
            assert!(s.sync_external().is_empty());
            assert_eq!(fs::read_to_string(file(&s, &t.id)).unwrap(), text);
            assert_eq!(s.get(&t.id).unwrap().history.len(), 2);
        }

        #[test]
        fn hand_created_file_in_a_project_folder_is_logged() {
            let (_d, s) = store();
            put(&s, "p/T-0001", VALID);
            assert_eq!(s.sync_external(), vec!["p/T-0001".to_string()]);
            let t = s.get("p/T-0001").unwrap();
            assert_eq!(t.project.as_deref(), Some("p"));
            assert_eq!(t.history.len(), 1);
            assert_eq!(t.history[0].text, "created by hand");
            assert_eq!(t.history[0].actor, "hand edit");
            assert!(t.created_at > OffsetDateTime::UNIX_EPOCH);
            assert_eq!(t.description, "body\n");
            assert!(s.sync_external().is_empty());
        }

        #[test]
        fn preexisting_files_not_logged_at_open() {
            let d = tempfile::tempdir().unwrap();
            let dir = d.path().join("tickets");
            fs::create_dir_all(dir.join("p")).unwrap();
            fs::write(dir.join("p/T-0001.md"), VALID).unwrap();
            fs::write(dir.join("p/T-0002.md"), "+++\ngarbage").unwrap();
            let s = Store::open(dir.clone(), d.path().join("ticket-numbers.toml"), 1000).unwrap();
            assert!(s.sync_external().is_empty());
            assert_eq!(fs::read_to_string(dir.join("p/T-0001.md")).unwrap(), VALID);
            assert_eq!(
                fs::read_to_string(dir.join("p/T-0002.md")).unwrap(),
                "+++\ngarbage"
            );
        }

        #[test]
        fn broken_edit_logged_after_it_parses_again() {
            let (_d, s) = store();
            let t = s.create(new("a"), "me").unwrap();
            let good = s.get(&t.id).unwrap();
            fs::write(file(&s, &t.id), "+++\ngarbage").unwrap();
            assert!(s.sync_external().is_empty());
            assert_eq!(fs::read_to_string(file(&s, &t.id)).unwrap(), "+++\ngarbage");
            assert!(matches!(
                &s.list(&Filter::default())[0],
                TicketEntry::Broken { .. }
            ));
            let mut fixed = good.clone();
            fixed.title = Some("b".into());
            fs::write(file(&s, &t.id), fixed.render().unwrap()).unwrap();
            assert_eq!(s.sync_external(), vec![t.id.clone()]);
            let got = s.get(&t.id).unwrap();
            assert_eq!(got.history.len(), 2);
            assert_eq!(got.history[1].text, "edited by hand: title");
            assert!(s.sync_external().is_empty());
        }

        #[test]
        fn broken_at_open_then_repaired_is_logged() {
            let d = tempfile::tempdir().unwrap();
            let dir = d.path().join("tickets");
            fs::create_dir_all(dir.join("p")).unwrap();
            fs::write(dir.join("p/T-0001.md"), "+++\ngarbage").unwrap();
            let s = Store::open(dir.clone(), d.path().join("ticket-numbers.toml"), 1000).unwrap();
            fs::write(dir.join("p/T-0001.md"), VALID).unwrap();
            assert_eq!(s.sync_external(), vec!["p/T-0001".to_string()]);
            assert_eq!(
                last(&s, "p/T-0001").text,
                "edited by hand: title, description"
            );
        }

        #[test]
        fn editing_only_the_history_section_is_not_logged() {
            let (_d, s) = store();
            let t = s.create(new("a"), "me").unwrap();
            hand_edit(&s, &t.id, |t| {
                t.history[0].text = "made up".into();
                t.created_at = OffsetDateTime::UNIX_EPOCH + time::Duration::days(1);
            });
            assert!(s.sync_external().is_empty());
            let text = fs::read_to_string(file(&s, &t.id)).unwrap();
            assert!(s.sync_external().is_empty());
            assert_eq!(fs::read_to_string(file(&s, &t.id)).unwrap(), text);
            // History is store-owned: the original entry is put back, the hand-written
            // one follows it, and nothing is logged.
            let got = s.get(&t.id).unwrap();
            let texts: Vec<_> = got.history.iter().map(|h| h.text.as_str()).collect();
            assert_eq!(texts, vec!["created", "made up"]);
            assert_eq!(
                got.created_at,
                OffsetDateTime::UNIX_EPOCH + time::Duration::days(1)
            );
            // A later edit is compared against the hand-edited text, not the original.
            hand_edit(&s, &t.id, |t| t.priority = Priority::Low);
            assert_eq!(s.sync_external(), vec![t.id.clone()]);
            assert_eq!(last(&s, &t.id).text, "edited by hand: priority");
        }

        #[test]
        fn invalid_hand_edit_is_skipped_and_file_left_untouched() {
            let (_d, s) = store();
            let t = s.create(new("a"), "me").unwrap();
            // A title with a newline (TOML escape) parses but the store would reject it.
            let bad_title = fs::read_to_string(file(&s, &t.id))
                .unwrap()
                .replace("title = \"a\"", "title = \"a\\nb\"");
            fs::write(file(&s, &t.id), &bad_title).unwrap();
            assert!(s.sync_external().is_empty());
            assert!(s.sync_external().is_empty());
            assert_eq!(fs::read_to_string(file(&s, &t.id)).unwrap(), bad_title);
            // History text with a bare fence line cannot be rendered back.
            let t2 = s.create(new("c"), "me").unwrap();
            let bad_history = fs::read_to_string(file(&s, &t2.id))
                .unwrap()
                .replace("text = \"created\"", "text = \"a\\n+++\\nb\"")
                .replace("title = \"c\"", "title = \"d\"");
            fs::write(file(&s, &t2.id), &bad_history).unwrap();
            assert!(s.sync_external().is_empty());
            assert_eq!(fs::read_to_string(file(&s, &t2.id)).unwrap(), bad_history);
            // Once fixed, the net change is logged.
            hand_edit(&s, &t.id, |t| t.title = Some("z".into()));
            assert_eq!(s.sync_external(), vec![t.id.clone()]);
            assert_eq!(last(&s, &t.id).text, "edited by hand: title");
        }

        #[test]
        fn hand_edit_off_blocked_clears_the_kind() {
            let (_d, s) = store();
            let t = s.create(new("a"), "me").unwrap();
            s.queue(&t.id, "me").unwrap();
            s.set_status(&t.id, Status::Working, None, "runner")
                .unwrap();
            s.set_blocked_if(
                &t.id,
                Status::Working,
                Some("x"),
                Some("github_token"),
                "runner",
            )
            .unwrap();
            hand_edit(&s, &t.id, |t| t.status = Status::Queued);
            assert_eq!(s.sync_external(), vec![t.id.clone()]);
            let d = s.get(&t.id).unwrap();
            assert_eq!(d.status, Status::Queued);
            assert_eq!(d.blocked_kind, None);
            assert!(
                !fs::read_to_string(file(&s, &t.id))
                    .unwrap()
                    .contains("blocked_kind")
            );
        }

        #[test]
        fn hand_edit_before_own_write_is_still_logged() {
            let (_d, s) = store();
            let t = s.create(new("a"), "me").unwrap();
            hand_edit(&s, &t.id, |t| t.tags = vec!["x".into()]);
            let c = s.comment(&t.id, "hi", "agent").unwrap();
            let texts: Vec<_> = c.history.iter().map(|h| h.text.as_str()).collect();
            assert_eq!(
                texts,
                vec!["created", "edited by hand: tags", "comment: hi"]
            );
            assert!(s.sync_external().is_empty());
            // A dropped file survives an own write in between and is logged by the sync.
            fs::create_dir(folder(&s, &t.id)).unwrap();
            fs::write(folder(&s, &t.id).join("n.txt"), "n").unwrap();
            s.comment(&t.id, "again", "agent").unwrap();
            assert_eq!(s.sync_external(), vec![t.id.clone()]);
            assert_eq!(last(&s, &t.id).text, "attachment added by hand: n.txt");
        }

        #[test]
        fn file_dropped_into_attachments_folder_is_listed_and_logged() {
            let (_d, s) = store();
            let t = s.create(new("a"), "me").unwrap();
            fs::create_dir(folder(&s, &t.id)).unwrap();
            fs::write(folder(&s, &t.id).join("shot.png"), "abc").unwrap();
            assert_eq!(s.sync_external(), vec![t.id.clone()]);
            let got = s.get(&t.id).unwrap();
            assert_eq!(got.attachments.len(), 1);
            let a = &got.attachments[0];
            assert_eq!(a.name, "shot.png");
            assert_eq!(a.media_type, "image/png");
            assert_eq!(a.size, 3);
            assert_eq!(a.added_by, "hand edit");
            assert!(a.added_at > OffsetDateTime::UNIX_EPOCH);
            let h = got.history.last().unwrap();
            assert_eq!(h.text, "attachment added by hand: shot.png");
            assert_eq!(h.actor, "hand edit");
            assert!(s.attachment_path(&t.id, "shot.png").is_ok());
            assert!(s.sync_external().is_empty());
        }

        #[test]
        fn attachment_size_change_is_logged() {
            let (_d, s) = store();
            let t = s.create(new("a"), "me").unwrap();
            s.add_attachment(&t.id, "a.txt", b"one", "me").unwrap();
            fs::write(folder(&s, &t.id).join("a.txt"), "longer").unwrap();
            assert_eq!(s.sync_external(), vec![t.id.clone()]);
            let got = s.get(&t.id).unwrap();
            assert_eq!(got.attachments[0].size, 6);
            assert_eq!(got.attachments[0].added_by, "me");
            assert_eq!(
                got.history.last().unwrap().text,
                "attachment changed by hand: a.txt"
            );
            assert!(s.sync_external().is_empty());
        }

        #[test]
        fn file_deleted_from_attachments_folder_is_unlisted_and_logged() {
            let (_d, s) = store();
            let t = s.create(new("a"), "me").unwrap();
            s.add_attachment(&t.id, "a.txt", b"one", "me").unwrap();
            s.add_attachment(&t.id, "b.txt", b"two", "me").unwrap();
            fs::remove_file(folder(&s, &t.id).join("a.txt")).unwrap();
            assert_eq!(s.sync_external(), vec![t.id.clone()]);
            let got = s.get(&t.id).unwrap();
            let names: Vec<_> = got.attachments.iter().map(|a| a.name.as_str()).collect();
            assert_eq!(names, vec!["b.txt"]);
            let h = got.history.last().unwrap();
            assert_eq!(h.text, "attachment removed by hand: a.txt");
            assert_eq!(h.actor, "hand edit");
            // The whole folder gone drops the rest.
            fs::remove_dir_all(folder(&s, &t.id)).unwrap();
            assert_eq!(s.sync_external(), vec![t.id.clone()]);
            assert!(s.get(&t.id).unwrap().attachments.is_empty());
            assert!(s.sync_external().is_empty());
        }

        #[test]
        fn dotfile_in_attachments_folder_is_ignored() {
            let (_d, s) = store();
            let t = s.create(new("a"), "me").unwrap();
            let f = folder(&s, &t.id);
            fs::create_dir(&f).unwrap();
            fs::write(f.join(".upload.tmp"), "partial").unwrap();
            fs::write(f.join(".DS_Store"), "x").unwrap();
            fs::create_dir(f.join("sub")).unwrap();
            fs::write(s.dir().join("p/.T-0001.tmp"), "partial").unwrap();
            assert!(s.sync_external().is_empty());
            assert!(s.get(&t.id).unwrap().attachments.is_empty());
        }

        #[cfg(unix)]
        #[test]
        fn symlinks_are_not_followed() {
            let (d, s) = store();
            let t = s.create(new("a"), "me").unwrap();
            let outside = d.path().join("outside");
            fs::write(&outside, VALID).unwrap();
            // A symlinked attachment is not listed.
            fs::create_dir(folder(&s, &t.id)).unwrap();
            std::os::unix::fs::symlink(&outside, folder(&s, &t.id).join("link.txt")).unwrap();
            // A symlinked ticket file is not a ticket.
            std::os::unix::fs::symlink(&outside, file(&s, "p/T-0009")).unwrap();
            assert!(s.sync_external().is_empty());
            assert!(s.get(&t.id).unwrap().attachments.is_empty());
            assert_eq!(fs::read_to_string(&outside).unwrap(), VALID);
            // A ticket file replaced by a symlink is forgotten, and not logged.
            fs::remove_file(file(&s, &t.id)).unwrap();
            std::os::unix::fs::symlink(&outside, file(&s, &t.id)).unwrap();
            assert!(s.sync_external().is_empty());
            assert_eq!(fs::read_to_string(&outside).unwrap(), VALID);
        }

        #[cfg(unix)]
        #[test]
        fn symlinked_attachments_folder_leaves_list_alone() {
            let (d, s) = store();
            let t = s.create(new("a"), "me").unwrap();
            s.add_attachment(&t.id, "a.txt", b"one", "me").unwrap();
            let outside = d.path().join("elsewhere");
            fs::rename(folder(&s, &t.id), &outside).unwrap();
            fs::write(outside.join("b.txt"), "x").unwrap();
            std::os::unix::fs::symlink(&outside, folder(&s, &t.id)).unwrap();
            assert!(s.sync_external().is_empty());
            let names: Vec<_> = s
                .get(&t.id)
                .unwrap()
                .attachments
                .into_iter()
                .map(|a| a.name)
                .collect();
            assert_eq!(names, vec!["a.txt"]);
        }

        #[cfg(unix)]
        #[test]
        fn fifo_ticket_file_does_not_hang() {
            let (_d, s) = store();
            fs::create_dir(s.dir().join("p")).unwrap();
            let p = std::ffi::CString::new(file(&s, "p/T-0004").to_str().unwrap()).unwrap();
            // SAFETY: `p` is a valid NUL-terminated path.
            assert_eq!(unsafe { libc::mkfifo(p.as_ptr(), 0o600) }, 0);
            assert!(s.sync_external().is_empty());
        }

        #[test]
        fn own_attachment_writes_are_not_logged_as_hand_edits() {
            let (_d, s) = store();
            let t = s.create(new("a"), "me").unwrap();
            s.add_attachment(&t.id, "a.txt", b"one", "me").unwrap();
            s.add_attachment(&t.id, "b.txt", b"two", "me").unwrap();
            s.remove_attachment(&t.id, "a.txt", "me").unwrap();
            let before = s.get(&t.id).unwrap().history.len();
            assert!(s.sync_external().is_empty());
            assert_eq!(s.get(&t.id).unwrap().history.len(), before);
        }

        #[test]
        fn deleted_file_is_forgotten_then_recreated_by_hand_is_logged() {
            let (_d, s) = store();
            let t = s.create(new("a"), "me").unwrap();
            let text = fs::read_to_string(file(&s, &t.id)).unwrap();
            fs::remove_file(file(&s, &t.id)).unwrap();
            assert!(s.sync_external().is_empty());
            fs::write(file(&s, &t.id), &text).unwrap();
            assert_eq!(s.sync_external(), vec![t.id.clone()]);
            let got = s.get(&t.id).unwrap();
            assert_eq!(got.history.len(), 2);
            assert_eq!(got.history[1].text, "created by hand");
            assert!(s.sync_external().is_empty());
        }

        fn texts(s: &Store, id: &str) -> Vec<String> {
            s.get(id)
                .unwrap()
                .history
                .into_iter()
                .map(|h| h.text)
                .collect()
        }

        #[test]
        fn stale_hand_edit_keeps_history_the_store_appended() {
            let (_d, s) = store();
            let t = s.create(new("a"), "me").unwrap();
            // The owner's editor loads the file ...
            let stale = s.get(&t.id).unwrap();
            // ... the agent writes ...
            s.comment(&t.id, "agent note", "agent").unwrap();
            s.set_status(&t.id, Status::Working, None, "agent").unwrap();
            // ... and the owner saves the stale buffer with a changed title.
            let mut edited = stale.clone();
            edited.title = Some("b".into());
            fs::write(file(&s, &t.id), edited.render().unwrap()).unwrap();
            assert_eq!(s.sync_external(), vec![t.id.clone()]);
            assert_eq!(
                texts(&s, &t.id),
                vec![
                    "created",
                    "comment: agent note",
                    "set status backlog → working",
                    "edited by hand: title, status",
                ]
            );
            assert_eq!(last(&s, &t.id).actor, "hand edit");
            assert_eq!(s.get(&t.id).unwrap().title.as_deref(), Some("b"));
            assert!(s.sync_external().is_empty());
        }

        #[test]
        fn stale_hand_edit_without_field_change_restores_history() {
            let (_d, s) = store();
            let t = s.create(new("a"), "me").unwrap();
            let stale = fs::read_to_string(file(&s, &t.id)).unwrap();
            s.comment(&t.id, "agent note", "agent").unwrap();
            fs::write(file(&s, &t.id), &stale).unwrap();
            s.sync_external();
            assert_eq!(texts(&s, &t.id), vec!["created", "comment: agent note"]);
            // A store write after it keeps the comment too.
            fs::write(file(&s, &t.id), &stale).unwrap();
            s.comment(&t.id, "again", "agent").unwrap();
            assert_eq!(
                texts(&s, &t.id),
                vec!["created", "comment: agent note", "comment: again"]
            );
        }

        #[test]
        fn history_entries_added_by_hand_are_kept_after_store_entries() {
            let (_d, s) = store();
            let t = s.create(new("a"), "me").unwrap();
            let mut stale = s.get(&t.id).unwrap();
            s.comment(&t.id, "agent note", "agent").unwrap();
            stale.history.push(HistoryEntry {
                at: OffsetDateTime::now_utc(),
                actor: "me".into(),
                text: "written by hand".into(),
            });
            stale.priority = Priority::High;
            fs::write(file(&s, &t.id), stale.render().unwrap()).unwrap();
            assert_eq!(s.sync_external(), vec![t.id.clone()]);
            assert_eq!(
                texts(&s, &t.id),
                vec![
                    "created",
                    "comment: agent note",
                    "written by hand",
                    "edited by hand: priority",
                ]
            );
        }

        #[test]
        fn hand_edit_to_queued_with_problems_is_sent_back_to_backlog() {
            let (_d, s) = store();
            put(
                &s,
                "p/T-0003",
                "+++\ncontext = \"work\"\nstatus = \"queued\"\n+++\n",
            );
            assert_eq!(s.sync_external(), vec!["p/T-0003".to_string()]);
            let got = s.get("p/T-0003").unwrap();
            assert_eq!(got.status, Status::Backlog);
            assert_eq!(
                texts(&s, "p/T-0003"),
                vec!["created by hand", "queue refused: missing title"]
            );
            assert!(s.sync_external().is_empty());
        }

        #[test]
        fn adding_a_project_line_to_a_queued_ticket_by_hand_unqueues_it() {
            let (_d, s) = store();
            let t = s.create(new("a"), "me").unwrap();
            s.queue(&t.id, "me").unwrap();
            let text = fs::read_to_string(file(&s, &t.id)).unwrap();
            fs::write(
                file(&s, &t.id),
                text.replacen("+++\n", "+++\nproject = \"q\"\n", 1),
            )
            .unwrap();
            assert_eq!(s.sync_external(), vec![t.id.clone()]);
            let got = s.get(&t.id).unwrap();
            assert_eq!(got.status, Status::Backlog);
            assert_eq!(got.project.as_deref(), Some("p"));
            let n = got.history.len();
            assert_eq!(
                got.history[n - 2].text,
                "edited by hand; unknown front matter key(s): project"
            );
            assert_eq!(
                got.history[n - 1].text,
                format!("queue refused: {PROJECT_FROM_FOLDER}")
            );
            assert_eq!(got.history[n - 1].actor, "hand edit");
        }

        #[test]
        fn store_write_over_an_invalid_hand_edit_is_refused() {
            let (_d, s) = store();
            let t = s.create(new("a"), "me").unwrap();
            s.add_attachment(&t.id, "a.txt", b"x", "me").unwrap();
            let bad = fs::read_to_string(file(&s, &t.id))
                .unwrap()
                .replace("title = \"a\"", "title = \"a\\tb\"");
            fs::write(file(&s, &t.id), &bad).unwrap();
            let refused = |r: Result<()>| match r {
                Err(StoreError::Invalid(m)) => {
                    assert!(
                        m.starts_with("the ticket file has an invalid hand edit: title"),
                        "{m}"
                    );
                    assert!(m.ends_with("; fix the file first"), "{m}");
                }
                other => panic!("expected Invalid, got {other:?}"),
            };
            refused(s.comment(&t.id, "hi", "agent").map(drop));
            refused(s.set_status(&t.id, Status::Done, None, "agent").map(drop));
            refused(s.queue(&t.id, "agent").map(drop));
            refused(s.unqueue(&t.id, "agent").map(drop));
            refused(
                s.update(
                    &t.id,
                    TicketPatch {
                        priority: Some(Priority::Low),
                        ..Default::default()
                    },
                    "agent",
                )
                .map(drop),
            );
            refused(s.add_attachment(&t.id, "b.txt", b"x", "agent").map(drop));
            refused(s.remove_attachment(&t.id, "a.txt", "agent"));
            assert_eq!(fs::read_to_string(file(&s, &t.id)).unwrap(), bad);
            assert!(folder(&s, &t.id).join("a.txt").exists());
            assert!(!folder(&s, &t.id).join("b.txt").exists());
        }

        #[test]
        fn unknown_front_matter_keys_survive_writes_and_are_logged() {
            let (_d, s) = store();
            let t = s.create(new("a"), "me").unwrap();
            let text = fs::read_to_string(file(&s, &t.id)).unwrap();
            let edited = text.replacen("+++\n", "+++\npriorty = \"high\"\nnotes = \"n\"\n", 1);
            fs::write(file(&s, &t.id), edited).unwrap();
            assert_eq!(s.sync_external(), vec![t.id.clone()]);
            assert_eq!(
                last(&s, &t.id).text,
                "edited by hand; unknown front matter key(s): notes, priorty"
            );
            s.comment(&t.id, "hi", "agent").unwrap();
            let after = fs::read_to_string(file(&s, &t.id)).unwrap();
            assert!(after.contains("priorty = \"high\""), "{after}");
            assert!(after.contains("notes = \"n\""), "{after}");
            // Together with a field change, in the same note.
            hand_edit(&s, &t.id, |t| t.title = Some("b".into()));
            let text = fs::read_to_string(file(&s, &t.id)).unwrap();
            fs::write(
                file(&s, &t.id),
                text.replace("notes = \"n\"", "notes = \"m\""),
            )
            .unwrap();
            assert_eq!(s.sync_external(), vec![t.id.clone()]);
            assert_eq!(
                last(&s, &t.id).text,
                "edited by hand: title; unknown front matter key(s): notes, priorty"
            );
            // An unknown key does not flag the ticket.
            assert!(s.queue(&t.id, "me").is_ok());
        }
    }

    #[test]
    fn ids_of_deleted_tickets_are_not_reused() {
        let (d, s) = store();
        s.create(new("a"), "me").unwrap();
        let b = s.create(new("b"), "me").unwrap();
        s.add_attachment(&b.id, "x.txt", b"x", "me").unwrap();
        // The file is gone but its attachments folder stays.
        fs::remove_file(s.dir().join("p/T-0002.md")).unwrap();
        let c = s.create(new("c"), "me").unwrap();
        assert_eq!(c.id, "p/T-0003");
        assert!(c.attachments.is_empty());
        // File and folder gone: the counter still holds.
        fs::remove_file(s.dir().join("p/T-0003.md")).unwrap();
        fs::remove_dir_all(s.dir().join("p/T-0002.attachments")).unwrap();
        assert_eq!(s.create(new("d"), "me").unwrap().id, "p/T-0004");
        // Also across a restart.
        fs::remove_file(s.dir().join("p/T-0004.md")).unwrap();
        let s2 = Store::open(
            s.dir().to_path_buf(),
            d.path().join("ticket-numbers.toml"),
            1000,
        )
        .unwrap();
        assert_eq!(s2.create(new("e"), "me").unwrap().id, "p/T-0005");
        // The counters file is not in the tickets folder, nor a ticket.
        assert_eq!(s2.list(&Filter::default()).len(), 2);
        assert!(s2.sync_external().is_empty());
    }

    /// Tickets live in a folder per project and are numbered per project.
    mod per_project {
        use super::*;
        use crate::projects::{ProjectFile, write_project};
        use crate::ticket::Context;

        /// A store with `names` registered; also returns the counters file.
        fn with(names: &[&str]) -> (tempfile::TempDir, Store, PathBuf) {
            let d = tempfile::tempdir().unwrap();
            let projects = d.path().join("projects");
            for name in names {
                let f = ProjectFile {
                    context: Context::Work,
                    repo_url: None,
                    description: None,
                    created_at: OffsetDateTime::UNIX_EPOCH,
                    image: None,
                    ignored: vec![],
                    toolchains: vec![],
                };
                write_project(&projects, name, &f).unwrap();
            }
            let counters = d.path().join("ticket-numbers.toml");
            let s = Store::open(d.path().join("tickets"), counters.clone(), 1000)
                .unwrap()
                .with_projects_dir(projects);
            (d, s, counters)
        }

        fn in_project(project: &str) -> NewTicket {
            NewTicket {
                project: project.into(),
                ..new("t")
            }
        }

        fn ids(s: &Store) -> Vec<String> {
            s.list(&Filter::default())
                .into_iter()
                .map(|e| match e {
                    TicketEntry::Ok { ticket, .. } => ticket.id,
                    TicketEntry::Broken { id, .. } => id,
                })
                .collect()
        }

        const VALID: &str = "+++\ntitle = \"t\"\n+++\nbody\n";

        #[test]
        fn create_numbers_each_project_from_one() {
            let (_d, s, _) = with(&["alice", "bob"]);
            let got: Vec<String> = (0..3)
                .map(|_| s.create(in_project("alice"), "me").unwrap().id)
                .collect();
            assert_eq!(got, ["alice/T-0001", "alice/T-0002", "alice/T-0003"]);
            assert_eq!(s.create(in_project("bob"), "me").unwrap().id, "bob/T-0001");
            assert!(s.dir().join("alice/T-0003.md").is_file());
            let bob = fs::read_to_string(s.dir().join("bob/T-0001.md")).unwrap();
            assert!(!bob.contains("project"), "{bob}");
            assert_eq!(s.get("bob/T-0001").unwrap().project.as_deref(), Some("bob"));
        }

        #[test]
        fn numbers_go_past_files_on_disk_and_a_lost_counters_file() {
            let (_d, s, counters) = with(&["bob"]);
            put(&s, "bob/T-0009", VALID);
            fs::create_dir(s.dir().join("bob/T-0011.attachments")).unwrap();
            assert_eq!(s.create(in_project("bob"), "me").unwrap().id, "bob/T-0012");
            fs::remove_file(&counters).unwrap();
            assert_eq!(s.create(in_project("bob"), "me").unwrap().id, "bob/T-0013");
        }

        #[test]
        fn concurrent_creates_in_two_projects_keep_both_counters() {
            let (_d, s, counters) = with(&["alice", "bob"]);
            let hs: Vec<_> = (0..8)
                .map(|i| {
                    let s = s.clone();
                    let project = if i % 2 == 0 { "alice" } else { "bob" };
                    std::thread::spawn(move || {
                        (0..5)
                            .map(|_| s.create(in_project(project), "me").unwrap().id)
                            .collect::<Vec<_>>()
                    })
                })
                .collect();
            let all: Vec<String> = hs.into_iter().flat_map(|h| h.join().unwrap()).collect();
            let distinct: BTreeSet<&String> = all.iter().collect();
            assert_eq!(all.len(), 40);
            assert_eq!(distinct.len(), 40);
            for project in ["alice", "bob"] {
                let mut numbers: Vec<u64> = all
                    .iter()
                    .map(|id| id.parse::<TicketId>().unwrap())
                    .filter(|id| id.project == project)
                    .map(|id| id.number)
                    .collect();
                numbers.sort_unstable();
                assert_eq!(numbers, (1..=20).collect::<Vec<u64>>(), "{project}");
            }
            let map = crate::ticket_numbers::read(&counters).unwrap();
            assert_eq!(
                map,
                BTreeMap::from([("alice".to_string(), 21), ("bob".to_string(), 21)])
            );
        }

        #[test]
        fn a_bare_id_is_refused_with_the_hint() {
            let (_d, s, _) = with(&["bob"]);
            s.create(in_project("bob"), "me").unwrap();
            match s.get("T-0001") {
                Err(StoreError::Invalid(m)) => {
                    assert_eq!(m, "give the project too: <project>/T-0001")
                }
                other => panic!("expected Invalid, got {other:?}"),
            }
        }

        #[test]
        fn unknown_ids_are_not_found() {
            let (_d, s, _) = with(&["bob"]);
            s.create(in_project("bob"), "me").unwrap();
            for id in ["bob/T-0099", "../T-0001", "bob/T-1"] {
                assert!(matches!(s.get(id), Err(StoreError::NotFound(_))), "{id}");
            }
        }

        #[test]
        fn list_walks_project_folders_in_order() {
            let (_d, s, _) = with(&["alice", "bob"]);
            s.create(in_project("bob"), "me").unwrap();
            s.create(in_project("alice"), "me").unwrap();
            s.create(in_project("alice"), "me").unwrap();
            put(&s, "zed/T-0001", VALID);
            fs::write(s.dir().join("T-0001.md"), VALID).unwrap();
            for skipped in [".x", "-x"] {
                fs::create_dir(s.dir().join(skipped)).unwrap();
                fs::write(s.dir().join(skipped).join("T-0001.md"), VALID).unwrap();
            }
            assert_eq!(
                ids(&s),
                ["alice/T-0001", "alice/T-0002", "bob/T-0001", "zed/T-0001"]
            );
            match &s.list(&Filter::default())[3] {
                TicketEntry::Ok { problems, .. } => {
                    assert!(problems[0].starts_with("needs a project"), "{problems:?}")
                }
                other => panic!("expected ok, got {other:?}"),
            }
        }

        #[cfg(unix)]
        #[test]
        fn symlinked_project_folder_is_refused() {
            let (d, s, _) = with(&["bob"]);
            let outside = d.path().join("outside");
            fs::create_dir(&outside).unwrap();
            fs::write(outside.join("T-0001.md"), VALID).unwrap();
            std::os::unix::fs::symlink(&outside, s.dir().join("bob")).unwrap();
            assert!(matches!(
                s.create(in_project("bob"), "me"),
                Err(StoreError::Invalid(_))
            ));
            assert!(ids(&s).is_empty());
            assert!(s.sync_external().is_empty());
            assert_eq!(fs::read_dir(&outside).unwrap().count(), 1);
        }

        #[test]
        fn another_case_of_the_project_is_not_the_ticket() {
            let (_d, s) = store();
            let t = s.create(in_project("web"), "me").unwrap();
            assert!(matches!(s.get("WEB/T-0001"), Err(StoreError::NotFound(_))));
            assert!(matches!(
                s.comment("WEB/T-0001", "hi", "me"),
                Err(StoreError::NotFound(_))
            ));
            assert!(matches!(
                s.add_attachment("WEB/T-0001", "a.txt", b"x", "me"),
                Err(StoreError::NotFound(_))
            ));
            assert!(matches!(
                s.attachment_path("WEB/T-0001", "a.txt"),
                Err(StoreError::NotFound(_))
            ));
            let names: Vec<String> = fs::read_dir(s.dir())
                .unwrap()
                .map(|e| e.unwrap().file_name().into_string().unwrap())
                .collect();
            assert_eq!(names, ["web"]);
            assert!(!s.dir().join("web/T-0001.attachments").exists());
            assert!(s.sync_external().is_empty());
            assert_eq!(s.get("web/T-0001").unwrap(), t);
            // A folder spelled otherwise on disk is not written into.
            fs::create_dir(s.dir().join("Api")).unwrap();
            let api_too = s.dir().join("API").exists();
            let r = s.create(in_project("API"), "me");
            if api_too {
                assert!(matches!(r, Err(StoreError::Invalid(_))), "{r:?}");
                assert_eq!(fs::read_dir(s.dir().join("Api")).unwrap().count(), 0);
            } else {
                assert_eq!(r.unwrap().id, "API/T-0001");
            }
        }

        #[test]
        fn a_lowercase_hand_made_file_still_sets_the_floor() {
            let (_d, s) = store();
            fs::create_dir(s.dir().join("p")).unwrap();
            fs::write(s.dir().join("p/t-0001.md"), "hand").unwrap();
            assert_eq!(s.create(in_project("p"), "me").unwrap().id, "p/T-0002");
            assert_eq!(
                fs::read_to_string(s.dir().join("p/t-0001.md")).unwrap(),
                "hand"
            );
        }

        #[test]
        fn old_flat_files_are_named() {
            let (_d, s, _) = with(&[]);
            assert!(s.old_layout_files().is_empty());
            fs::write(s.dir().join("T-0002.md"), VALID).unwrap();
            fs::write(s.dir().join("T-0001.md"), VALID).unwrap();
            fs::write(s.dir().join("notes.md"), VALID).unwrap();
            assert_eq!(s.old_layout_files(), ["T-0001.md", "T-0002.md"]);
        }

        #[test]
        fn a_project_line_is_ignored_and_flagged() {
            let (_d, s, _) = with(&["alice", "bob"]);
            let text = "+++\ntitle = \"t\"\nproject = \"alice\"\n+++\nbody\n";
            put(&s, "bob/T-0001", text);
            let t = s.get("bob/T-0001").unwrap();
            assert_eq!(t.project.as_deref(), Some("bob"));
            assert!(
                s.problems(&t).contains(&PROJECT_FROM_FOLDER.to_string()),
                "{:?}",
                s.problems(&t)
            );
            match s.queue("bob/T-0001", "me") {
                Err(StoreError::Invalid(m)) => assert!(m.contains(PROJECT_FROM_FOLDER), "{m}"),
                other => panic!("expected Invalid, got {other:?}"),
            }
            s.comment("bob/T-0001", "hi", "me").unwrap();
            let path = s.dir().join("bob/T-0001.md");
            let after = fs::read_to_string(&path).unwrap();
            assert!(after.contains("project = \"alice\""), "{after}");
            fs::write(&path, after.replace("project = \"alice\"\n", "")).unwrap();
            s.sync_external();
            let t = s.get("bob/T-0001").unwrap();
            assert!(s.problems(&t).is_empty(), "{:?}", s.problems(&t));
        }

        #[test]
        fn attachments_live_in_the_project_folder() {
            let (_d, s, _) = with(&["p"]);
            s.create(in_project("p"), "me").unwrap();
            s.add_attachment("p/T-0001", "a.txt", b"x", "me").unwrap();
            let want = s.dir().join("p/T-0001.attachments/a.txt");
            assert_eq!(fs::read(&want).unwrap(), b"x");
            assert_eq!(s.attachment_path("p/T-0001", "a.txt").unwrap(), want);
            assert_eq!(
                s.attachments_folder("p/T-0001").unwrap(),
                s.dir().join("p/T-0001.attachments")
            );
            assert_eq!(
                s.ticket_path("p/T-0001").unwrap(),
                s.dir().join("p/T-0001.md")
            );
        }
    }

    /// A store that knows the registered projects: `web` (work) and `Api` (personal).
    mod registered_projects {
        use super::*;
        use crate::projects::{ProjectFile, write_project};
        use crate::ticket::Context;

        fn new(title: &str) -> NewTicket {
            NewTicket {
                project: "web".into(),
                ..super::new(title)
            }
        }

        fn registered() -> (tempfile::TempDir, Store) {
            let d = tempfile::tempdir().unwrap();
            let projects = d.path().join("projects");
            for (name, context) in [("web", Context::Work), ("Api", Context::Personal)] {
                let f = ProjectFile {
                    context,
                    repo_url: None,
                    description: None,
                    created_at: OffsetDateTime::UNIX_EPOCH,
                    image: None,
                    ignored: vec![],
                    toolchains: vec![],
                };
                write_project(&projects, name, &f).unwrap();
            }
            let s = Store::open(
                d.path().join("tickets"),
                d.path().join("ticket-numbers.toml"),
                1000,
            )
            .unwrap()
            .with_projects_dir(projects);
            (d, s)
        }

        fn invalid(r: Result<Ticket>) -> String {
            match r {
                Err(StoreError::Invalid(m)) => m,
                other => panic!("expected invalid, got {other:?}"),
            }
        }

        #[test]
        fn create_refuses_an_unknown_project() {
            let (_d, s) = registered();
            let mut n = new("a");
            n.project = "nope".into();
            assert_eq!(
                invalid(s.create(n, "me")),
                "no project named \"nope\"; add it first"
            );
            assert!(s.list(&Filter::default()).is_empty());
        }

        #[test]
        fn create_takes_the_registered_spelling_whatever_the_case() {
            let (_d, s) = registered();
            let mut n = new("a");
            n.project = "API".into();
            let t = s.create(n, "me").unwrap();
            assert_eq!(t.project.as_deref(), Some("Api"));
            assert_eq!(t.id, "Api/T-0001");
            assert!(s.dir().join("Api").join("T-0001.md").is_file());
            assert!(s.queue(&t.id, "me").is_ok());
        }

        #[test]
        fn update_refuses_an_unknown_project_and_changes_nothing() {
            let (_d, s) = registered();
            let t = s.create(new("a"), "me").unwrap();
            let p = |name: &str| TicketPatch {
                project: Some(name.into()),
                title: Some("b".into()),
                ..Default::default()
            };
            assert_eq!(
                invalid(s.update(&t.id, p("nope"), "me")),
                "no project named \"nope\"; add it first"
            );
            assert_eq!(s.get(&t.id).unwrap(), t);
            let u = s.update(&t.id, p("WEB"), "me").unwrap();
            assert_eq!(u.project.as_deref(), Some("web"));
            assert_eq!(u.id, t.id);
        }

        #[test]
        fn ticket_in_an_unregistered_folder_is_flagged_and_cannot_be_queued() {
            let (_d, s) = registered();
            put(&s, "nope/T-0001", "+++\ntitle = \"t\"\n+++\n");
            s.sync_external();
            let want = "needs a project: no project named \"nope\"";
            match &s.list(&Filter::default())[0] {
                TicketEntry::Ok { problems, .. } => assert_eq!(problems, &[want]),
                _ => panic!("expected ok"),
            }
            assert_eq!(
                invalid(s.queue("nope/T-0001", "me")),
                format!("cannot queue: {want}")
            );
            assert_eq!(s.get("nope/T-0001").unwrap().status, Status::Backlog);
        }

        #[test]
        fn a_project_folder_spelled_in_another_case_is_flagged() {
            let (_d, s) = registered();
            put(&s, "WEB/T-0001", "+++\ntitle = \"t\"\n+++\n");
            s.sync_external();
            let want = "the folder of project web is spelled in another case; rename it";
            match &s.list(&Filter::default())[0] {
                TicketEntry::Ok { problems, .. } => assert_eq!(problems, &[want]),
                _ => panic!("expected ok"),
            }
            assert_eq!(
                invalid(s.queue("WEB/T-0001", "me")),
                format!("cannot queue: {want}")
            );
        }

        #[test]
        fn hand_edit_to_queued_with_an_unknown_project_goes_back_to_backlog() {
            let (_d, s) = registered();
            put(
                &s,
                "nope/T-0003",
                "+++\ntitle = \"t\"\nstatus = \"queued\"\n+++\n",
            );
            assert_eq!(s.sync_external(), vec!["nope/T-0003".to_string()]);
            let got = s.get("nope/T-0003").unwrap();
            assert_eq!(got.status, Status::Backlog);
            assert_eq!(
                got.history.last().unwrap().text,
                "queue refused: needs a project: no project named \"nope\""
            );
        }

        #[test]
        fn a_stray_context_key_is_dropped_on_the_next_write() {
            let (_d, s) = registered();
            put(
                &s,
                "web/T-0001",
                "+++\ntitle = \"t\"\ncontext = \"personal\"\n+++\nbody\n",
            );
            s.sync_external();
            let t = s.queue("web/T-0001", "me").unwrap();
            assert!(t.extra.is_empty());
            let text = fs::read_to_string(s.dir().join("web/T-0001.md")).unwrap();
            assert!(!text.contains("context"), "{text}");
        }

        #[test]
        fn project_context_reads_the_project_file() {
            let (_d, s) = registered();
            assert_eq!(s.project_context("web"), Some(Context::Work));
            assert_eq!(s.project_context("Api"), Some(Context::Personal));
            assert_eq!(s.project_context("nope"), None);
            let (_d, plain) = store();
            assert_eq!(plain.project_context("web"), None);
        }
    }

    mod moves {
        use super::*;
        use std::sync::Mutex as StdMutex;

        fn in_project(project: &str) -> NewTicket {
            NewTicket {
                project: project.into(),
                ..new("t")
            }
        }

        /// `alice/T-0003` in backlog with attachment `a.txt`; `bob` has one ticket.
        fn alice_3(s: &Store) -> Ticket {
            for _ in 0..3 {
                s.create(in_project("alice"), "me").unwrap();
            }
            s.create(in_project("bob"), "me").unwrap();
            s.add_attachment("alice/T-0003", "a.txt", b"hi", "me")
                .unwrap();
            s.get("alice/T-0003").unwrap()
        }

        fn to(project: &str) -> TicketPatch {
            TicketPatch {
                project: Some(project.into()),
                ..Default::default()
            }
        }

        #[test]
        fn move_renumbers_and_takes_the_attachments() {
            let (_d, s) = store();
            alice_3(&s);
            let t = s.update("alice/T-0003", to("bob"), "me").unwrap();
            assert_eq!(t.id, "bob/T-0002");
            assert_eq!(t.project.as_deref(), Some("bob"));
            assert_eq!(t.status, Status::Backlog);
            assert!(s.dir().join("bob/T-0002.md").is_file());
            assert!(s.dir().join("bob/T-0002.attachments/a.txt").is_file());
            let left: Vec<String> = fs::read_dir(s.dir().join("alice"))
                .unwrap()
                .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
                .filter(|n| n.contains("T-0003"))
                .collect();
            assert!(left.is_empty(), "{left:?}");
            assert!(
                t.history
                    .iter()
                    .any(|h| h.text == "moved from alice/T-0003"),
                "{:?}",
                t.history
            );
            assert_eq!(s.get("bob/T-0002").unwrap(), t);
            assert!(matches!(
                s.get("alice/T-0003"),
                Err(StoreError::NotFound(_))
            ));
            assert_eq!(
                s.create(in_project("alice"), "me").unwrap().id,
                "alice/T-0004"
            );
        }

        #[test]
        fn only_backlog_moves() {
            let (d, s) = store();
            let counters = d.path().join("ticket-numbers.toml");
            s.create(in_project("bob"), "me").unwrap();
            let mut ids = Vec::new();
            for st in [
                Status::Queued,
                Status::Working,
                Status::InReview,
                Status::Blocked,
                Status::Done,
            ] {
                let t = s.create(in_project("alice"), "me").unwrap();
                s.set_status(&t.id, st, None, "me").unwrap();
                ids.push(t.id);
            }
            let t = s.create(in_project("alice"), "me").unwrap();
            s.set_status(&t.id, Status::Working, None, "me").unwrap();
            s.ask_if(&t.id, Status::Working, question("why?"), "runner")
                .unwrap();
            ids.push(t.id);
            for id in &ids {
                let file = s.ticket_path(id).unwrap();
                let before = fs::read_to_string(&file).unwrap();
                let numbers = fs::read_to_string(&counters).unwrap();
                let Err(StoreError::Invalid(m)) = s.update(id, to("bob"), "me") else {
                    panic!("{id} moved")
                };
                assert_eq!(m, MOVE_ONLY_BACKLOG);
                assert_eq!(fs::read_to_string(&file).unwrap(), before, "{id}");
                assert_eq!(fs::read_to_string(&counters).unwrap(), numbers, "{id}");
            }
            let id = &ids[0];
            s.set_status(id, Status::Backlog, None, "me").unwrap();
            assert_eq!(s.update(id, to("bob"), "me").unwrap().id, "bob/T-0002");
        }

        #[test]
        fn move_with_other_fields_is_all_or_nothing() {
            let (_d, s) = store();
            let t = s.create(in_project("alice"), "me").unwrap();
            s.queue(&t.id, "me").unwrap();
            let p = TicketPatch {
                title: Some("new".into()),
                ..to("bob")
            };
            let Err(StoreError::Invalid(m)) = s.update(&t.id, p, "me") else {
                panic!()
            };
            assert_eq!(m, MOVE_ONLY_BACKLOG);
            assert_eq!(s.get(&t.id).unwrap().title.as_deref(), Some("t"));
        }

        #[test]
        fn move_with_other_fields_logs_both() {
            let (_d, s) = store();
            let t = s.create(in_project("alice"), "me").unwrap();
            let p = TicketPatch {
                title: Some("new".into()),
                ..to("bob")
            };
            let m = s.update(&t.id, p, "me").unwrap();
            assert_eq!(m.id, "bob/T-0001");
            assert_eq!(m.title.as_deref(), Some("new"));
            let texts: Vec<&str> = m.history.iter().map(|h| h.text.as_str()).collect();
            assert!(texts.contains(&"moved from alice/T-0001"), "{texts:?}");
            assert!(texts.contains(&"updated title"), "{texts:?}");
        }

        #[test]
        fn same_project_in_another_case_is_not_a_move() {
            let (_d, s) = store();
            let t = s.create(in_project("alice"), "me").unwrap();
            let u = s.update(&t.id, to("ALICE"), "me").unwrap();
            assert_eq!(u.id, "alice/T-0001");
            assert!(!u.history.iter().any(|h| h.text.starts_with("moved")));
            assert_eq!(s.get("alice/T-0001").unwrap(), u);
        }

        #[test]
        fn failed_move_leaves_the_old_ticket_whole() {
            let (_d, s) = store();
            let t = alice_3(&s);
            fs::remove_dir_all(s.dir().join("bob")).unwrap();
            fs::write(s.dir().join("bob"), "not a folder").unwrap();
            assert!(s.update("alice/T-0003", to("bob"), "me").is_err());
            assert!(s.dir().join("alice/T-0003.md").is_file());
            assert_eq!(
                fs::read(s.dir().join("alice/T-0003.attachments/a.txt")).unwrap(),
                b"hi"
            );
            assert_eq!(s.get("alice/T-0003").unwrap(), t);
            assert!(s.sync_external().is_empty());
        }

        #[test]
        fn failed_write_after_the_attachments_rename_puts_them_back() {
            let (_d, s) = store();
            let t = alice_3(&s);
            // The temp file name of the new ticket is taken by a folder, so the write
            // of `bob/T-0002.md` fails after the attachments were renamed.
            fs::create_dir(s.dir().join("bob/.T-0002.tmp")).unwrap();
            fs::write(s.dir().join("bob/.T-0002.tmp/x"), "x").unwrap();
            assert!(s.update("alice/T-0003", to("bob"), "me").is_err());
            assert!(!s.dir().join("bob/T-0002.attachments").exists());
            assert!(!s.dir().join("bob/T-0002.md").exists());
            assert_eq!(
                fs::read(s.dir().join("alice/T-0003.attachments/a.txt")).unwrap(),
                b"hi"
            );
            assert_eq!(s.get("alice/T-0003").unwrap(), t);
        }

        #[test]
        fn move_runs_the_hook_and_sends_one_move() {
            let (_d, s) = store();
            s.create(in_project("alice"), "me").unwrap();
            s.create(in_project("alice"), "me").unwrap();
            s.create(in_project("alice"), "me").unwrap();
            let seen = Arc::new(StdMutex::new(Vec::new()));
            let rec = seen.clone();
            s.on_move(move |m| rec.lock().unwrap().push(m.clone()));
            let mut rx = s.moves();
            s.update("alice/T-0003", to("bob"), "me").unwrap();
            let want = TicketMove {
                from: "alice/T-0003".into(),
                to: "bob/T-0001".into(),
            };
            assert_eq!(*seen.lock().unwrap(), vec![want.clone()]);
            assert_eq!(rx.try_recv().unwrap(), want);
            assert!(rx.try_recv().is_err());
        }

        #[test]
        fn a_move_is_not_logged_as_a_hand_edit() {
            let (_d, s) = store();
            alice_3(&s);
            let t = s.update("alice/T-0003", to("bob"), "me").unwrap();
            assert_eq!(s.sync_external(), Vec::<String>::new());
            let now = s.get(&t.id).unwrap();
            assert!(!now.history.iter().any(|h| h.actor == HAND_EDIT));
        }
    }

    /// A store with registered projects `bob` and `ann`, for removal.
    mod removal {
        use super::*;
        use crate::projects::{
            ProjectFile, RemovalStep, RemovingMark, clear_removing, write_project, write_removing,
        };
        use crate::ticket::Context;

        fn registered() -> (tempfile::TempDir, Store) {
            let d = tempfile::tempdir().unwrap();
            let projects = d.path().join("projects");
            for name in ["bob", "ann"] {
                let f = ProjectFile {
                    context: Context::Work,
                    repo_url: None,
                    description: None,
                    created_at: OffsetDateTime::UNIX_EPOCH,
                    image: None,
                    ignored: vec![],
                    toolchains: vec![],
                };
                write_project(&projects, name, &f).unwrap();
            }
            let s = Store::open(
                d.path().join("tickets"),
                d.path().join("ticket-numbers.toml"),
                1000,
            )
            .unwrap()
            .with_projects_dir(projects);
            (d, s)
        }

        fn in_project(project: &str) -> NewTicket {
            NewTicket {
                project: project.into(),
                ..new("t")
            }
        }

        fn mark() -> RemovingMark {
            RemovingMark {
                step: RemovalStep::StopRuns,
                error: None,
                started_at: OffsetDateTime::now_utc(),
            }
        }

        fn refused<T: fmt::Debug>(r: Result<T>) -> String {
            match r {
                Err(StoreError::Invalid(m)) => m,
                other => panic!("expected invalid, got {other:?}"),
            }
        }

        fn move_to(project: &str) -> TicketPatch {
            TicketPatch {
                project: Some(project.into()),
                ..TicketPatch::default()
            }
        }

        #[test]
        fn a_removing_project_refuses_create_queue_answer_and_moves() {
            let (d, s) = registered();
            let dir = d.path().join("projects");
            let t = s.create(in_project("bob"), "me").unwrap();
            let a = s.create(in_project("ann"), "me").unwrap();
            let q = s.create(in_project("bob"), "me").unwrap();
            s.set_status(&q.id, Status::Working, None, "runner")
                .unwrap();
            s.ask_if(&q.id, Status::Working, question("why?"), "runner")
                .unwrap();
            assert!(!s.removing("bob"));
            write_removing(&dir, "bob", &mark()).unwrap();
            assert!(s.removing("bob"));
            assert!(!s.removing("ann"));
            let want = "project bob is being removed";
            assert_eq!(refused(s.create(in_project("bob"), "me")), want);
            assert_eq!(refused(s.queue(&t.id, "me")), want);
            assert_eq!(refused(s.update(&t.id, move_to("ann"), "me")), want);
            assert_eq!(refused(s.update(&a.id, move_to("bob"), "me")), want);
            assert_eq!(refused(s.answer_if(&q.id, "yes", "me")), want);
            // Nothing was written by the refusals.
            assert_eq!(s.get(&t.id).unwrap(), t);
            assert_eq!(s.get(&a.id).unwrap(), a);
            assert_eq!(s.get(&q.id).unwrap().status, Status::NeedsYou);
            // Other status changes stay allowed.
            s.set_status(&t.id, Status::Done, None, "me").unwrap();
            clear_removing(&dir, "bob").unwrap();
            assert!(!s.removing("bob"));
            assert_eq!(s.queue(&t.id, "me").unwrap().status, Status::Queued);
        }

        #[test]
        fn a_store_without_projects_dir_is_never_removing() {
            let (_d, s) = store();
            assert!(!s.removing("p"));
        }

        #[test]
        fn remove_project_deletes_only_that_folder() {
            let (d, s) = registered();
            let projects = d.path().join("projects");
            write_project(
                &projects,
                "bobby",
                &ProjectFile {
                    context: Context::Work,
                    repo_url: None,
                    description: None,
                    created_at: OffsetDateTime::UNIX_EPOCH,
                    image: None,
                    ignored: vec![],
                    toolchains: vec![],
                },
            )
            .unwrap();
            let b = s.create(in_project("bob"), "me").unwrap();
            s.create(in_project("bob"), "me").unwrap();
            let kept = s.create(in_project("bobby"), "me").unwrap();
            s.remove_project("bob").unwrap();
            assert!(fs::symlink_metadata(s.dir().join("bob")).is_err());
            let ids: Vec<String> = s
                .list(&Filter::default())
                .into_iter()
                .map(|e| match e {
                    TicketEntry::Ok { ticket, .. } => ticket.id,
                    TicketEntry::Broken { id, .. } => id,
                })
                .collect();
            assert_eq!(ids, std::slice::from_ref(&kept.id));
            assert!(!s.lock().seen.contains_key(&b.id));
            assert!(s.lock().seen.contains_key(&kept.id));
            s.remove_project("bob").unwrap();

            let other = d.path().join("other");
            fs::create_dir(&other).unwrap();
            fs::write(other.join("keep.txt"), "x").unwrap();
            std::os::unix::fs::symlink(&other, s.dir().join("link")).unwrap();
            s.remove_project("link").unwrap();
            assert!(fs::symlink_metadata(s.dir().join("link")).is_err());
            assert!(other.join("keep.txt").exists());

            assert!(matches!(
                s.remove_project("../x"),
                Err(StoreError::Invalid(_))
            ));
        }

        #[test]
        fn next_number_peeks_without_allocating() {
            let (_d, s) = registered();
            s.create(in_project("bob"), "me").unwrap();
            s.create(in_project("bob"), "me").unwrap();
            assert_eq!(s.next_number("bob").unwrap(), 3);
            assert_eq!(s.next_number("bob").unwrap(), 3);
            assert_eq!(s.next_number("ann").unwrap(), 1);
            s.remove_project("bob").unwrap();
            assert_eq!(s.next_number("bob").unwrap(), 3);
            assert_eq!(s.create(in_project("bob"), "me").unwrap().id, "bob/T-0003");
        }
    }
}
