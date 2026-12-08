//! Saved transcripts: what Claude printed in a step, kept on the owner's machine so it can
//! be read back later.
//!
//! Layout under the millhouse home: `runs/<ticket id>/<run start>/<NN>-<job id>.jsonl`
//! (Claude's lines as they came) and `run.json` beside it, listing the saved steps.
//! A step's file is written under a temporary name (ending `.part`) and renamed once
//! whole, then listed; a save cut short (a restart) leaves no listed step, and `prune`
//! removes what it left.
//! Folders are mode 0700 and files 0600. Nothing here logs or returns transcript text in
//! an error.

use std::fs;
use std::io::{self, BufRead, BufReader, Seek, SeekFrom, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::SystemTime;

use crate::live::{ClaudeParser, Event, OutputParser};
use crate::ticket_id::TicketId;
use serde::{Deserialize, Serialize};
use time::{Duration, OffsetDateTime, PrimitiveDateTime};

/// The folder under the millhouse home that holds every ticket's runs.
pub const RUNS_DIR: &str = "runs";
const RUN_FILE: &str = "run.json";
/// At most this much of one step is saved.
const SAVE_CAP: u64 = 32 * 1024 * 1024;
/// The end of the name a step's file has while it is written; renamed when done.
const TEMP_SUFFIX: &str = ".part";
/// A temporary file untouched this long and not made by this process belongs to no save
/// still going (a save can sit idle for about 75 minutes while the sandbox is down), so
/// `prune` removes it. A file of this process is never removed: it may be a live save.
const TEMP_STALE: Duration = Duration::hours(24);
/// Held while a `run.json` is read, changed and replaced, so two steps finishing at once
/// never lose one another's entry. One lock for every run: the work under it is short.
static RUN_FILE_LOCK: Mutex<()> = Mutex::new(());
/// Makes each temporary name of this process its own.
static TEMP_COUNT: AtomicU64 = AtomicU64::new(0);
const CUT_NOTE: &str = r#"{"type":"millhouse_note","text":"transcript cut at 32 MB"}"#;

/// A place in a saved step's file where reading can start: `byte` is where a line starts,
/// and the lines before it made `seq` events.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Mark {
    pub seq: u64,
    pub byte: u64,
}

/// A mark is put at the first line start once this many more events were made.
const MARK_EVERY: u64 = 500;

/// One saved step in a run's `run.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StepMeta {
    /// The step's place in the plan, counted from 1 (the file name's prefix counts from 0).
    pub index: usize,
    pub name: String,
    pub attempt: u32,
    pub job: String,
    /// The transcript's file name in the run's folder.
    pub file: String,
    pub bytes: u64,
    pub turns: Option<u32>,
    pub cost_usd: Option<f64>,
    pub outcome: Option<String>,
    /// Where a read-back can start; empty in entries saved before marks (read from the top).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub marks: Vec<Mark>,
    /// What the file holds: `"stream"` (old headless stdout, the default of entries saved
    /// before this field), `"session"` (a slice of Claude's own session file; `job` is
    /// then the step ID) or `"shell"` (the plain stdout and stderr of a shell step). The first two
    /// are read through `ClaudeParser`, `shell` one `Output` event per line.
    #[serde(default = "stream")]
    pub format: String,
    /// How long the step ran, in whole seconds; absent in entries saved before it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub secs: Option<u64>,
}

/// `StepMeta::format` of a copy of headless stdout.
pub const FORMAT_STREAM: &str = "stream";
/// `StepMeta::format` of a copy of Claude's session file.
pub const FORMAT_SESSION: &str = "session";
/// `StepMeta::format` of a shell step's plain output: stdout and stderr, line by line in
/// the order the live view shows them.
pub const FORMAT_SHELL: &str = "shell";

fn stream() -> String {
    FORMAT_STREAM.into()
}

/// The parser a page is read with: by the file's format.
enum PageParser {
    Claude(ClaudeParser),
    Plain(OutputParser),
}

impl PageParser {
    fn feed(&mut self, chunk: &str) -> Vec<Event> {
        match self {
            PageParser::Claude(p) => p.feed(chunk),
            PageParser::Plain(p) => p.feed(chunk),
        }
    }

    fn finish(&mut self) -> Vec<Event> {
        match self {
            PageParser::Claude(p) => p.finish(),
            PageParser::Plain(p) => p.finish(),
        }
    }
}

/// The last mark at or before event `after`: reading from it misses nothing past `after`.
fn nearest_mark(marks: &[Mark], after: u64) -> Option<&Mark> {
    marks.iter().rev().find(|m| m.seq <= after)
}

/// One run that has saved steps.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RunInfo {
    /// Run start, UTC, `YYYYMMDDTHHMMSS`.
    pub started: String,
    pub steps: Vec<StepMeta>,
}

/// The content of a run's `run.json`.
#[derive(Serialize, Deserialize, Default)]
struct RunFile {
    #[serde(default)]
    steps: Vec<StepMeta>,
}

#[derive(Debug, Clone)]
pub struct Transcripts {
    home: PathBuf,
    cap: u64,
}

fn invalid(what: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, format!("bad {what}"))
}

/// `[A-Za-z0-9._-]`, not empty, no leading dot.
fn valid_name(s: &str) -> bool {
    !s.is_empty()
        && !s.starts_with('.')
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

fn checked<'a>(s: &'a str, what: &str) -> io::Result<&'a str> {
    if valid_name(s) {
        Ok(s)
    } else {
        Err(invalid(what))
    }
}

fn private_dir(dir: &Path) -> io::Result<()> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
}

fn load_run(dir: &Path) -> RunFile {
    fs::read(dir.join(RUN_FILE))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

impl Transcripts {
    pub fn new(home: &Path) -> Self {
        Self::with_cap(home, SAVE_CAP)
    }

    /// As `new`, with a smaller save limit (for tests).
    #[doc(hidden)]
    pub fn with_cap(home: &Path, cap: u64) -> Self {
        Transcripts {
            home: home.to_path_buf(),
            cap,
        }
    }

    fn ticket_dir(&self, ticket: &str) -> io::Result<PathBuf> {
        let id: TicketId = ticket.parse().map_err(|_| invalid("ticket id"))?;
        Ok(self.home.join(RUNS_DIR).join(id.flat()))
    }

    /// Move the saved runs of ticket `from` to ticket `to` (a ticket that moved to another
    /// project). Nothing saved is fine; a target that already has runs is an error and
    /// nothing is moved.
    pub fn rename_ticket(&self, from: &str, to: &str) -> io::Result<()> {
        let (from, to) = (self.ticket_dir(from)?, self.ticket_dir(to)?);
        if !from.exists() {
            return Ok(());
        }
        if to.exists() {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "the new name already has saved runs",
            ));
        }
        fs::rename(from, to)
    }

    /// The entries of `runs/` that belong to tickets of `project` (by their flat name, so a
    /// project whose name differs only by `.`, `_`, `-` or case is never matched). A missing
    /// `runs/` has none; entries that are no flat ticket name are never matched.
    fn project_entries(&self, project: &str) -> Vec<fs::DirEntry> {
        let Ok(entries) = fs::read_dir(self.home.join(RUNS_DIR)) else {
            return Vec::new();
        };
        entries
            .flatten()
            .filter(|e| {
                e.file_name()
                    .to_str()
                    .and_then(TicketId::from_flat)
                    .is_some_and(|id| id.project == project)
            })
            .collect()
    }

    /// Whether any ticket of `project` has saved runs.
    pub fn has_project(&self, project: &str) -> bool {
        !self.project_entries(project).is_empty()
    }

    /// Remove the saved runs of every ticket of `project`. A link is removed itself, never
    /// followed. Returns the entries that could not be removed, as `runs/<flat>` (never an
    /// absolute path); a missing `runs/` is nothing to remove.
    pub fn remove_project(&self, project: &str) -> Vec<String> {
        let mut failed = Vec::new();
        for e in self.project_entries(project) {
            // `DirEntry::file_type` does not follow a link.
            let is_dir = e.file_type().is_ok_and(|ft| ft.is_dir());
            let r = if is_dir {
                fs::remove_dir_all(e.path())
            } else {
                fs::remove_file(e.path())
            };
            if r.is_err() {
                failed.push(format!("{RUNS_DIR}/{}", e.file_name().to_string_lossy()));
            }
        }
        failed.sort();
        failed
    }

    fn run_dir(&self, ticket: &str, run_start: &str) -> io::Result<PathBuf> {
        Ok(self
            .ticket_dir(ticket)?
            .join(checked(run_start, "run start")?))
    }

    /// Start the file of step `index`'s job, under a temporary name of its own. A file of
    /// the same job (the step followed again after a restart) is replaced when this one
    /// finishes.
    pub fn writer(
        &self,
        ticket: &str,
        run_start: &str,
        index: usize,
        job: &str,
    ) -> io::Result<TranscriptWriter> {
        let dir = self.run_dir(ticket, run_start)?;
        // A job id from osh is not trusted as a file name.
        let job_part: String = job
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || matches!(c, '-' | '_') {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        let file = format!("{index:02}-{job_part}.jsonl");
        private_dir(&dir)?;
        let n = TEMP_COUNT.fetch_add(1, Ordering::Relaxed);
        let temp = dir.join(format!("{file}.{}-{n}{TEMP_SUFFIX}", std::process::id()));
        let f = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&temp)?;
        Ok(TranscriptWriter {
            dir,
            file,
            temp,
            done: false,
            out: f,
            bytes: 0,
            cap: self.cap,
            cut: false,
            ends_in_newline: true,
            parser: ClaudeParser::new(),
            plain: None,
            marks: Vec::new(),
            next_mark: MARK_EVERY,
        })
    }

    /// The runs of `ticket` that have saved steps, newest first. Anything unreadable is
    /// left out.
    pub fn runs(&self, ticket: &str) -> Vec<RunInfo> {
        let Ok(dir) = self.ticket_dir(ticket) else {
            return Vec::new();
        };
        let Ok(entries) = fs::read_dir(dir) else {
            return Vec::new();
        };
        let mut runs: Vec<RunInfo> = entries
            .flatten()
            .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
            .filter_map(|e| {
                let started = e.file_name().into_string().ok()?;
                if !valid_name(&started) {
                    return None;
                }
                let steps = load_run(&e.path()).steps;
                (!steps.is_empty()).then_some(RunInfo { started, steps })
            })
            .collect();
        runs.sort_by(|a, b| b.started.cmp(&a.started));
        runs
    }

    /// Dollars the saved steps of every run that started on `day` (`YYYYMMDD`, UTC) cost,
    /// by the hour the run started. Steps without a cost count nothing.
    pub fn cost_on(&self, day: &str) -> [f64; 24] {
        let mut hours = [0.0; 24];
        let Ok(tickets) = fs::read_dir(self.home.join(RUNS_DIR)) else {
            return hours;
        };
        for t in tickets.flatten() {
            let Ok(runs) = fs::read_dir(t.path()) else {
                continue;
            };
            for r in runs.flatten() {
                let Ok(started) = r.file_name().into_string() else {
                    continue;
                };
                // `YYYYMMDDTHHMMSS`
                let Some(hour) = started
                    .strip_prefix(day)
                    .and_then(|rest| rest.strip_prefix('T'))
                    .and_then(|rest| rest.get(..2))
                    .and_then(|h| h.parse::<usize>().ok())
                    .filter(|h| *h < 24 && valid_name(&started))
                else {
                    continue;
                };
                let steps = load_run(&r.path()).steps;
                hours[hour] += steps.iter().filter_map(|s| s.cost_usd).sum::<f64>();
            }
        }
        hours
    }

    /// The text of a saved step. Only a file listed in the run's `run.json` is read.
    pub fn read(&self, ticket: &str, run_start: &str, file: &str) -> io::Result<String> {
        let dir = self.run_dir(ticket, run_start)?;
        checked(file, "file name")?;
        if !load_run(&dir).steps.iter().any(|s| s.file == file) {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "no such transcript",
            ));
        }
        Ok(String::from_utf8_lossy(&fs::read(dir.join(file))?).into_owned())
    }

    /// Up to `limit` events of a saved step with `seq` past `after`, and the last `seq`
    /// returned when more remain. Reading starts at the nearest mark and stops once
    /// `limit + 1` events are found. `None` for a file the run does not list or cannot be
    /// read.
    pub fn read_page(
        &self,
        ticket: &str,
        run_start: &str,
        file: &str,
        after: u64,
        limit: usize,
    ) -> Option<(Vec<Event>, Option<u64>)> {
        let dir = self.run_dir(ticket, run_start).ok()?;
        checked(file, "file name").ok()?;
        let run = load_run(&dir);
        let step = run.steps.iter().find(|s| s.file == file)?;
        let shell = step.format == FORMAT_SHELL;
        let mark = nearest_mark(&step.marks, after).filter(|m| m.byte <= step.bytes);
        let (seq, byte) = mark.map_or((0, 0), |m| (m.seq, m.byte));
        let mut f = fs::File::open(dir.join(file)).ok()?;
        f.seek(SeekFrom::Start(byte)).ok()?;
        let mut reader = BufReader::new(f);
        let mut parser = if shell {
            PageParser::Plain(OutputParser::starting_at("stdout", seq))
        } else {
            PageParser::Claude(ClaudeParser::starting_at(seq))
        };
        let mut found: Vec<Event> = Vec::new();
        let mut line = Vec::new();
        let mut done = false;
        while !done && found.len() <= limit {
            line.clear();
            if reader.read_until(b'\n', &mut line).ok()? == 0 {
                break;
            }
            let text = String::from_utf8_lossy(&line);
            let events = if line.ends_with(b"\n") {
                parser.feed(&text)
            } else {
                // The last line, without a newline.
                done = true;
                let mut e = parser.feed(&text);
                e.extend(parser.finish());
                e
            };
            found.extend(
                events
                    .into_iter()
                    .filter(|e| crate::follow::seq_of(e).is_some_and(|n| n > after)),
            );
        }
        found.truncate(limit + 1);
        let more = found.len() > limit;
        found.truncate(limit);
        let next = if more {
            found.last().and_then(crate::follow::seq_of)
        } else {
            None
        };
        Some((found, next))
    }

    /// Remove the run folders that started more than `keep_days` days before `now`;
    /// how many were removed. `0` keeps everything. A folder whose name is not a run start
    /// is left alone. In the folders kept, the temporary files of saves cut short (not
    /// written to for `TEMP_STALE`) are removed, whatever `keep_days`.
    pub fn prune(&self, keep_days: u64, now: OffsetDateTime) -> usize {
        let stale = SystemTime::from(now.saturating_sub(TEMP_STALE));
        if keep_days == 0 {
            self.remove_stale_temps(stale);
            return 0;
        }
        let days = i64::try_from(keep_days).unwrap_or(i64::MAX / 86_400 / 2);
        let cutoff = now.saturating_sub(Duration::days(days));
        let fmt = time::macros::format_description!("[year][month][day]T[hour][minute][second]");
        let Ok(tickets) = fs::read_dir(self.home.join(RUNS_DIR)) else {
            return 0;
        };
        let mut removed = 0;
        for t in tickets.flatten() {
            if !t.file_type().is_ok_and(|ft| ft.is_dir()) {
                continue;
            }
            let Ok(runs) = fs::read_dir(t.path()) else {
                continue;
            };
            for r in runs.flatten() {
                let old = r.file_type().is_ok_and(|ft| ft.is_dir())
                    && r.file_name()
                        .to_str()
                        .and_then(|n| PrimitiveDateTime::parse(n, &fmt).ok())
                        .is_some_and(|p| p.assume_utc() < cutoff);
                if old && fs::remove_dir_all(r.path()).is_ok() {
                    removed += 1;
                } else if r.file_type().is_ok_and(|ft| ft.is_dir()) {
                    remove_stale_temps_in(&r.path(), stale);
                }
            }
            // Only succeeds when no run is left.
            let _ = fs::remove_dir(t.path());
        }
        removed
    }

    fn remove_stale_temps(&self, stale: SystemTime) {
        let Ok(tickets) = fs::read_dir(self.home.join(RUNS_DIR)) else {
            return;
        };
        for t in tickets.flatten() {
            if !t.file_type().is_ok_and(|ft| ft.is_dir()) {
                continue;
            }
            for r in fs::read_dir(t.path()).into_iter().flatten().flatten() {
                if r.file_type().is_ok_and(|ft| ft.is_dir()) {
                    remove_stale_temps_in(&r.path(), stale);
                }
            }
        }
    }
}

/// Whether temporary file name `name` (`<file>.<pid>-<count>.part`) was made by this process.
fn is_own_temp(name: &str) -> bool {
    name.strip_suffix(TEMP_SUFFIX)
        .and_then(|n| n.rsplit_once('.'))
        .and_then(|(_, tail)| tail.split_once('-'))
        .is_some_and(|(pid, _)| pid == std::process::id().to_string())
}

/// Remove the temporary files in run folder `dir` last written before `stale`.
fn remove_stale_temps_in(dir: &Path, stale: SystemTime) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for e in entries.flatten() {
        let temp = e
            .file_name()
            .to_str()
            .is_some_and(|n| n.ends_with(TEMP_SUFFIX) && !is_own_temp(n));
        let old = e
            .metadata()
            .is_ok_and(|m| m.is_file() && m.modified().is_ok_and(|t| t < stale));
        if temp && old {
            let _ = fs::remove_file(e.path());
        }
    }
}

/// Remove old transcripts now and then every `every` (a day, in `serve`), for ever. The
/// work is a short walk over a few folders, so it runs on the calling task.
pub async fn prune_every(transcripts: Transcripts, keep_days: u64, every: std::time::Duration) {
    // The first tick is at once, so the first cleanup is at start.
    let mut tick = tokio::time::interval(every);
    loop {
        tick.tick().await;
        transcripts.prune(keep_days, OffsetDateTime::now_utc());
    }
}

/// The open file of one step's transcript. Dropped unfinished, its temporary file goes.
pub struct TranscriptWriter {
    dir: PathBuf,
    file: String,
    /// Where the text is written until `finish` renames it to `file`.
    temp: PathBuf,
    done: bool,
    out: fs::File,
    bytes: u64,
    cap: u64,
    cut: bool,
    ends_in_newline: bool,
    /// Counts events as lines are written, to place marks.
    parser: ClaudeParser,
    /// Set for a shell step's plain output: events are counted one per line.
    plain: Option<OutputParser>,
    marks: Vec<Mark>,
    next_mark: u64,
}

impl TranscriptWriter {
    /// The file is a shell step's plain output (`FORMAT_SHELL`): its marks count lines.
    pub fn plain(mut self) -> Self {
        self.plain = Some(OutputParser::new("stdout"));
        self
    }

    /// Append `chunk`. Past the save limit the rest is dropped, after one note line.
    pub fn write(&mut self, chunk: &str) -> io::Result<()> {
        if chunk.is_empty() {
            return Ok(());
        }
        if self.cut {
            // Nothing more is kept.
            return Ok(());
        }
        let room = self.cap.saturating_sub(self.bytes);
        let mut take = chunk.len().min(usize::try_from(room).unwrap_or(usize::MAX));
        while !chunk.is_char_boundary(take) {
            take -= 1;
        }
        self.mark_lines(&chunk[..take]);
        self.append(&chunk[..take])?;
        if take < chunk.len() {
            self.cut = true;
            let mut note = String::new();
            if !self.ends_in_newline {
                note.push('\n');
            }
            note.push_str(CUT_NOTE);
            note.push('\n');
            self.append(&note)?;
        }
        Ok(())
    }

    /// Feed `text` (about to be written at `self.bytes`) to the parser; at each line start
    /// where `next_mark` events are made, record a mark.
    fn mark_lines(&mut self, text: &str) {
        let mut at = self.bytes;
        for piece in text.split_inclusive('\n') {
            let seq = match self.plain.as_mut() {
                Some(p) => {
                    let _ = p.feed(piece);
                    p.seq()
                }
                None => {
                    let _ = self.parser.feed(piece);
                    self.parser.seq()
                }
            };
            at += piece.len() as u64;
            if piece.ends_with('\n') && seq >= self.next_mark {
                self.marks.push(Mark { seq, byte: at });
                self.next_mark = (seq / MARK_EVERY + 1) * MARK_EVERY;
            }
        }
    }

    fn append(&mut self, text: &str) -> io::Result<()> {
        if let Some(last) = text.as_bytes().last() {
            self.out.write_all(text.as_bytes())?;
            self.bytes += text.len() as u64;
            self.ends_in_newline = *last == b'\n';
        }
        Ok(())
    }

    /// Give the file its name and list the step in the run's `run.json`: replacing an
    /// entry for the same file, else adding one. `meta.file` and `meta.bytes` are set from
    /// this writer. `run.json` is changed by one writer at a time.
    pub fn finish(mut self, mut meta: StepMeta) -> io::Result<()> {
        self.out.sync_all()?;
        let _one_writer = RUN_FILE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        fs::rename(&self.temp, self.dir.join(&self.file))?;
        self.done = true;
        meta.file = self.file.clone();
        meta.bytes = self.bytes;
        meta.marks = std::mem::take(&mut self.marks);
        let mut run = load_run(&self.dir);
        match run.steps.iter_mut().find(|s| s.file == meta.file) {
            Some(s) => *s = meta,
            None => run.steps.push(meta),
        }
        let json = serde_json::to_vec_pretty(&run).map_err(io::Error::other)?;
        let (tmp, path) = (self.dir.join("run.json.tmp"), self.dir.join(RUN_FILE));
        let _ = fs::remove_file(&tmp);
        let mut f = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp)?;
        let r = f
            .write_all(&json)
            .and_then(|()| f.sync_all())
            .and_then(|()| {
                drop(f);
                fs::rename(&tmp, &path)
            });
        if r.is_err() {
            let _ = fs::remove_file(&tmp);
        }
        r
    }
}

impl Drop for TranscriptWriter {
    fn drop(&mut self) {
        if !self.done {
            let _ = fs::remove_file(&self.temp);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::MetadataExt;

    #[test]
    fn step_meta_round_trips_with_and_without_secs() {
        let mut m = meta(1, "j");
        assert!(!serde_json::to_string(&m).unwrap().contains("secs"));
        let back: StepMeta = serde_json::from_str(&serde_json::to_string(&m).unwrap()).unwrap();
        assert_eq!(back.secs, None);
        m.secs = Some(42);
        let text = serde_json::to_string(&m).unwrap();
        assert!(text.contains("\"secs\":42"));
        assert_eq!(serde_json::from_str::<StepMeta>(&text).unwrap(), m);
    }

    fn meta(index: usize, job: &str) -> StepMeta {
        StepMeta {
            index,
            name: format!("step {index}"),
            attempt: 1,
            job: job.into(),
            file: String::new(),
            bytes: 0,
            turns: Some(3),
            cost_usd: Some(0.5),
            outcome: Some("success".into()),
            marks: Vec::new(),
            format: FORMAT_STREAM.into(),
            secs: None,
        }
    }

    fn save(t: &Transcripts, run: &str, index: usize, job: &str, text: &str) {
        let mut w = t.writer("p/T-0001", run, index, job).unwrap();
        w.write(text).unwrap();
        w.finish(meta(index, job)).unwrap();
    }

    #[test]
    fn a_saved_step_is_listed_and_read_back() {
        let d = tempfile::tempdir().unwrap();
        let t = Transcripts::new(d.path());
        save(&t, "20260101T000000", 2, "j-1", "{\"a\":1}\n{\"b\":2}\n");
        let runs = t.runs("p/T-0001");
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].started, "20260101T000000");
        let s = &runs[0].steps[0];
        assert_eq!(s.file, "02-j-1.jsonl");
        assert_eq!(s.bytes, 16);
        assert_eq!((s.turns, s.outcome.as_deref()), (Some(3), Some("success")));
        assert_eq!(
            t.read("p/T-0001", "20260101T000000", &s.file).unwrap(),
            "{\"a\":1}\n{\"b\":2}\n"
        );
        assert!(t.runs("p/T-0002").is_empty());
    }

    #[test]
    fn runs_are_listed_newest_first() {
        let d = tempfile::tempdir().unwrap();
        let t = Transcripts::new(d.path());
        save(&t, "20260101T000000", 1, "a", "x\n");
        save(&t, "20260301T000000", 1, "a", "x\n");
        let starts: Vec<_> = t.runs("p/T-0001").into_iter().map(|r| r.started).collect();
        assert_eq!(starts, ["20260301T000000", "20260101T000000"]);
    }

    #[test]
    fn two_jobs_of_one_step_keep_two_files() {
        let d = tempfile::tempdir().unwrap();
        let t = Transcripts::new(d.path());
        save(&t, "20260101T000000", 2, "j-1", "first\n");
        save(&t, "20260101T000000", 2, "j-2", "second\n");
        let steps = &t.runs("p/T-0001")[0].steps;
        assert_eq!(steps.len(), 2);
        assert_ne!(steps[0].file, steps[1].file);
        assert_eq!(
            t.read("p/T-0001", "20260101T000000", &steps[0].file)
                .unwrap(),
            "first\n"
        );
        assert_eq!(
            t.read("p/T-0001", "20260101T000000", &steps[1].file)
                .unwrap(),
            "second\n"
        );
        // The same job again is the same file, not a third.
        save(&t, "20260101T000000", 2, "j-2", "again\n");
        assert_eq!(t.runs("p/T-0001")[0].steps.len(), 2);
    }

    #[test]
    fn saving_stops_at_the_cap_with_one_note_line() {
        let d = tempfile::tempdir().unwrap();
        let t = Transcripts::with_cap(d.path(), 12);
        let mut w = t.writer("p/T-0001", "20260101T000000", 1, "j").unwrap();
        for _ in 0..4 {
            w.write("aaaa\n").unwrap();
        }
        w.finish(meta(1, "j")).unwrap();
        let s = t.read("p/T-0001", "20260101T000000", "01-j.jsonl").unwrap();
        assert_eq!(
            s,
            format!("aaaa\naaaa\naa\n{CUT_NOTE}\n"),
            "cut, then exactly one note"
        );
        assert_eq!(s.matches("millhouse_note").count(), 1);
    }

    #[test]
    fn files_and_folders_are_private() {
        let d = tempfile::tempdir().unwrap();
        let t = Transcripts::new(d.path());
        save(&t, "20260101T000000", 1, "j", "x\n");
        let run = d.path().join("runs/p-T-0001/20260101T000000");
        for dir in [
            d.path().join("runs"),
            d.path().join("runs/p-T-0001"),
            run.clone(),
        ] {
            assert_eq!(fs::metadata(&dir).unwrap().mode() & 0o777, 0o700, "{dir:?}");
        }
        for f in ["01-j.jsonl", "run.json"] {
            assert_eq!(
                fs::metadata(run.join(f)).unwrap().mode() & 0o777,
                0o600,
                "{f}"
            );
        }
    }

    #[test]
    fn bad_ticket_run_or_file_names_are_refused() {
        let d = tempfile::tempdir().unwrap();
        let t = Transcripts::new(d.path());
        save(&t, "20260101T000000", 1, "j", "x\n");
        std::fs::write(d.path().join("secret"), "s").unwrap();
        for bad in ["..", "/etc/passwd", "a/b", ".hidden", "", "a b"] {
            assert!(t.writer(bad, "20260101T000000", 1, "j").is_err(), "{bad}");
            assert!(t.writer("p/T-0001", bad, 1, "j").is_err(), "{bad}");
            assert!(
                t.read(bad, "20260101T000000", "01-j.jsonl").is_err(),
                "{bad}"
            );
            assert!(t.read("p/T-0001", bad, "01-j.jsonl").is_err(), "{bad}");
            assert!(t.read("p/T-0001", "20260101T000000", bad).is_err(), "{bad}");
            assert!(t.runs(bad).is_empty(), "{bad}");
        }
        // A bare number or a name with a path in it is no ticket.
        for bad in ["T-0001", "a/b/T-0001"] {
            assert!(t.writer(bad, "20260101T000000", 1, "j").is_err(), "{bad}");
            assert!(t.runs(bad).is_empty(), "{bad}");
        }
        // A real file that run.json does not list, and a listed-looking path.
        std::fs::write(
            d.path().join("runs/p-T-0001/20260101T000000/other.jsonl"),
            "s",
        )
        .unwrap();
        assert!(
            t.read("p/T-0001", "20260101T000000", "other.jsonl")
                .is_err()
        );
        assert!(t.read("p/T-0001", "20260101T000000", "run.json").is_err());
        assert!(t.read("p/T-0001", "20260101T000000", "01-j.jsonl").is_ok());
    }

    #[test]
    fn prune_removes_only_runs_older_than_the_limit() {
        let d = tempfile::tempdir().unwrap();
        let t = Transcripts::new(d.path());
        save(&t, "20260101T000000", 1, "j", "old\n");
        save(&t, "20260210T000000", 1, "j", "new\n");
        let now = time::macros::datetime!(2026-02-20 00:00 UTC);
        // 30 days before the 20th of February is the 21st of January.
        assert_eq!(t.prune(30, now), 1);
        let starts: Vec<_> = t.runs("p/T-0001").into_iter().map(|r| r.started).collect();
        assert_eq!(starts, ["20260210T000000"]);
        // A folder that is not a run start stays.
        std::fs::create_dir(d.path().join("runs/p-T-0001/notes")).unwrap();
        assert_eq!(t.prune(1, now), 1);
        assert!(d.path().join("runs/p-T-0001/notes").exists());
    }

    #[test]
    fn prune_with_zero_days_removes_nothing() {
        let d = tempfile::tempdir().unwrap();
        let t = Transcripts::new(d.path());
        save(&t, "20200101T000000", 1, "j", "old\n");
        assert_eq!(t.prune(0, OffsetDateTime::now_utc()), 0);
        assert_eq!(t.runs("p/T-0001").len(), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn the_cleanup_task_prunes_at_start_and_again_after_the_interval() {
        let d = tempfile::tempdir().unwrap();
        let t = Transcripts::new(d.path());
        save(&t, "20200101T000000", 1, "j", "old\n");
        let every = std::time::Duration::from_secs(24 * 3600);
        let task = tokio::spawn(prune_every(t.clone(), 30, every));
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        assert!(t.runs("p/T-0001").is_empty(), "pruned at start");
        save(&t, "20200102T000000", 1, "j", "old\n");
        tokio::time::sleep(every).await;
        assert!(t.runs("p/T-0001").is_empty(), "pruned after a day");
        task.abort();
    }

    /// The names of the files in the run's folder.
    fn files_in(d: &Path, run: &str) -> Vec<String> {
        let mut v: Vec<String> = fs::read_dir(d.join("runs/p-T-0001").join(run))
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        v.sort();
        v
    }

    #[test]
    fn a_step_being_saved_has_no_file_by_its_name_until_finished() {
        let d = tempfile::tempdir().unwrap();
        let t = Transcripts::new(d.path());
        let mut w = t.writer("p/T-0001", "20260101T000000", 1, "j").unwrap();
        w.write("x\n").unwrap();
        let during = files_in(d.path(), "20260101T000000");
        assert!(!during.contains(&"01-j.jsonl".to_string()), "{during:?}");
        assert_eq!(during.len(), 1, "{during:?}");
        assert!(during[0].ends_with(TEMP_SUFFIX), "{during:?}");
        w.finish(meta(1, "j")).unwrap();
        assert_eq!(
            files_in(d.path(), "20260101T000000"),
            ["01-j.jsonl", "run.json"]
        );
        // A save given up leaves nothing behind.
        let mut w = t.writer("p/T-0001", "20260101T000000", 2, "k").unwrap();
        w.write("y\n").unwrap();
        drop(w);
        assert_eq!(
            files_in(d.path(), "20260101T000000"),
            ["01-j.jsonl", "run.json"]
        );
        assert_eq!(t.runs("p/T-0001")[0].steps.len(), 1);
    }

    #[test]
    fn steps_finished_at_once_are_all_listed() {
        let d = tempfile::tempdir().unwrap();
        let t = Transcripts::new(d.path());
        let n = 16;
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(n));
        let threads: Vec<_> = (1..=n)
            .map(|i| {
                let (t, barrier) = (t.clone(), barrier.clone());
                std::thread::spawn(move || {
                    let job = format!("j{i}");
                    let mut w = t.writer("p/T-0001", "20260101T000000", i, &job).unwrap();
                    w.write("x\n").unwrap();
                    barrier.wait();
                    w.finish(meta(i, &job)).unwrap();
                })
            })
            .collect();
        for th in threads {
            th.join().unwrap();
        }
        assert_eq!(t.runs("p/T-0001")[0].steps.len(), n);
    }

    #[test]
    fn prune_removes_stale_unfinished_saves_only() {
        let d = tempfile::tempdir().unwrap();
        let t = Transcripts::new(d.path());
        save(&t, "20260210T000000", 1, "j", "kept\n");
        let run = d.path().join("runs/p-T-0001/20260210T000000");
        let stale = run.join(format!("02-k.jsonl.1-1{TEMP_SUFFIX}"));
        let fresh = run.join(format!("03-l.jsonl.1-2{TEMP_SUFFIX}"));
        let own = run.join(format!("04-m.jsonl.{}-7{TEMP_SUFFIX}", std::process::id()));
        fs::write(&stale, "half").unwrap();
        fs::write(&fresh, "half").unwrap();
        fs::write(&own, "half").unwrap();
        let now = OffsetDateTime::now_utc();
        let old = std::time::SystemTime::from(now - Duration::hours(25));
        for p in [&stale, &own] {
            fs::File::options()
                .write(true)
                .open(p)
                .unwrap()
                .set_modified(old)
                .unwrap();
        }
        assert_eq!(t.prune(36_500, now), 0, "no run removed");
        assert!(!stale.exists());
        assert!(own.exists(), "a file of this process stays, however old");
        assert!(fresh.exists(), "a save still being written stays");
        assert!(run.join("01-j.jsonl").exists());
        assert_eq!(t.runs("p/T-0001")[0].steps.len(), 1);
    }

    #[test]
    fn a_broken_run_json_lists_no_steps_and_does_not_panic() {
        let d = tempfile::tempdir().unwrap();
        let t = Transcripts::new(d.path());
        save(&t, "20260101T000000", 1, "j", "x\n");
        let run = d.path().join("runs/p-T-0001/20260101T000000");
        std::fs::write(run.join("run.json"), "{not json").unwrap();
        assert!(t.runs("p/T-0001").is_empty());
        assert!(t.read("p/T-0001", "20260101T000000", "01-j.jsonl").is_err());
        // A new step in that run starts the list again.
        save(&t, "20260101T000000", 2, "k", "y\n");
        assert_eq!(t.runs("p/T-0001")[0].steps.len(), 1);
    }

    /// `n` text lines, one event each.
    fn lines(n: usize) -> String {
        (0..n)
            .map(|i| {
                format!(
                    "{}\n",
                    serde_json::json!({"type":"assistant","parent_tool_use_id":null,
                        "message":{"content":[{"type":"text","text":format!("line {i}")}]}})
                )
            })
            .collect()
    }

    fn seqs(events: &[crate::live::Event]) -> Vec<u64> {
        events.iter().filter_map(crate::follow::seq_of).collect()
    }

    #[test]
    fn pages_with_marks_equal_a_full_parse() {
        let d = tempfile::tempdir().unwrap();
        let t = Transcripts::new(d.path());
        let text = lines(1600);
        save(&t, "20260101T000000", 1, "j", &text);
        let whole = crate::live::events_of(&text);
        for limit in [500usize, 37] {
            let mut got = Vec::new();
            let mut after = 0;
            loop {
                let (events, next) = t
                    .read_page("p/T-0001", "20260101T000000", "01-j.jsonl", after, limit)
                    .unwrap();
                assert!(events.len() <= limit);
                got.extend(events);
                match next {
                    Some(n) => after = n,
                    None => break,
                }
            }
            assert_eq!(got, whole, "limit {limit}");
        }
    }

    #[test]
    fn page_reads_from_the_nearest_mark() {
        let d = tempfile::tempdir().unwrap();
        let t = Transcripts::new(d.path());
        let text = lines(1600);
        save(&t, "20260101T000000", 1, "j", &text);
        let marks = t.runs("p/T-0001")[0].steps[0].marks.clone();
        assert_eq!(
            marks.iter().map(|m| m.seq).collect::<Vec<_>>(),
            vec![500, 1000, 1500]
        );
        // The mark of seq 1000 is where line 1001 starts.
        let at: usize = text.split_inclusive('\n').take(1000).map(str::len).sum();
        assert_eq!(marks[1].byte, at as u64);
        let m = nearest_mark(&marks, 1200).unwrap();
        assert_eq!(m.seq, 1000);
        assert!(nearest_mark(&marks, 499).is_none());
        let (events, next) = t
            .read_page("p/T-0001", "20260101T000000", "01-j.jsonl", 1200, 3)
            .unwrap();
        assert_eq!(seqs(&events), vec![1201, 1202, 1203]);
        assert_eq!(next, Some(1203));
    }

    #[test]
    fn a_mark_in_the_middle_of_a_line_that_makes_many_events_is_safe() {
        let d = tempfile::tempdir().unwrap();
        let t = Transcripts::new(d.path());
        // Lines of 3 events each: marks fall after whole lines.
        let line = serde_json::json!({"type":"assistant","parent_tool_use_id":null,
            "message":{"content":[{"type":"text","text":"a"},{"type":"text","text":"b"},
            {"type":"text","text":"c"}]}});
        let text: String = (0..400).map(|_| format!("{line}\n")).collect();
        save(&t, "20260101T000000", 1, "j", &text);
        let whole = crate::live::events_of(&text);
        let (events, _) = t
            .read_page("p/T-0001", "20260101T000000", "01-j.jsonl", 700, 500)
            .unwrap();
        let want: Vec<_> = whole
            .into_iter()
            .filter(|e| crate::follow::seq_of(e) > Some(700))
            .take(500)
            .collect();
        assert_eq!(events, want);
    }

    #[test]
    fn entry_without_marks_still_pages() {
        let d = tempfile::tempdir().unwrap();
        let t = Transcripts::new(d.path());
        let text = lines(600);
        save(&t, "20260101T000000", 1, "j", &text);
        let run = d.path().join("runs/p-T-0001/20260101T000000/run.json");
        let mut v: serde_json::Value = serde_json::from_slice(&fs::read(&run).unwrap()).unwrap();
        v["steps"][0].as_object_mut().unwrap().remove("marks");
        fs::write(&run, serde_json::to_vec(&v).unwrap()).unwrap();
        assert!(t.runs("p/T-0001")[0].steps[0].marks.is_empty());
        let (events, next) = t
            .read_page("p/T-0001", "20260101T000000", "01-j.jsonl", 550, 100)
            .unwrap();
        assert_eq!(seqs(&events), (551..=600).collect::<Vec<_>>());
        assert_eq!(next, None);
    }

    #[test]
    fn read_page_refuses_an_unlisted_file() {
        let d = tempfile::tempdir().unwrap();
        let t = Transcripts::new(d.path());
        save(&t, "20260101T000000", 1, "j", &lines(2));
        assert!(
            t.read_page("p/T-0001", "20260101T000000", "nope.jsonl", 0, 5)
                .is_none()
        );
        assert!(
            t.read_page("p/T-0001", "20260101T000000", "../x", 0, 5)
                .is_none()
        );
    }

    const SESSION_FIXTURE: &str = include_str!("../tests/fixtures/session/session-2.1.332.jsonl");

    fn kinds(events: &[Event]) -> Vec<&'static str> {
        events
            .iter()
            .map(|e| match e {
                Event::Text { .. } => "text",
                Event::Tool { .. } => "tool",
                Event::ToolResult { .. } => "tool_result",
                Event::User { .. } => "user",
                Event::Note { .. } => "note",
                _ => "other",
            })
            .collect()
    }

    #[test]
    fn session_fixture_parses_to_text_tool_and_user_events() {
        let events = crate::live::events_of(SESSION_FIXTURE);
        let k = kinds(&events);
        // Three owner prompts, the Stop-hook block (isMeta) and the command body (isMeta)
        // are no events; system lines and thinking blocks neither. The `thinking` and
        // `text` lines of one API message give one text event, the text once.
        assert_eq!(
            k,
            [
                "user",
                "text",
                "user",
                "text",
                "tool",
                "tool_result",
                "text",
                "user",
                "tool",
                "tool_result",
                "text"
            ]
        );
        let texts: Vec<_> = events
            .iter()
            .filter_map(|e| match e {
                Event::Text { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(texts.len(), 4);
        assert!(
            texts[0].starts_with("`/millhouse:next` loaded"),
            "{texts:?}"
        );
        assert!(events.iter().all(|e| !matches!(e, Event::User { text, .. } if text.contains("NEXT-BODY") || text.contains("Stop hook feedback"))));
    }

    #[test]
    fn old_stream_json_copies_still_read() {
        let d = tempfile::tempdir().unwrap();
        let t = Transcripts::new(d.path());
        let line = r#"{"type":"assistant","parent_tool_use_id":null,"message":{"content":[{"type":"text","text":"old"}]}}"#;
        save(&t, "20260101T000000", 1, "j", &format!("{line}\n"));
        // An entry saved before `format` existed has none in its run.json.
        let run = d.path().join("runs/p-T-0001/20260101T000000/run.json");
        let mut v: serde_json::Value = serde_json::from_slice(&fs::read(&run).unwrap()).unwrap();
        v["steps"][0].as_object_mut().unwrap().remove("format");
        fs::write(&run, serde_json::to_vec(&v).unwrap()).unwrap();
        let steps = &t.runs("p/T-0001")[0].steps;
        assert_eq!(steps[0].format, "stream");
        let (events, _) = t
            .read_page("p/T-0001", "20260101T000000", &steps[0].file, 0, 10)
            .unwrap();
        assert!(matches!(&events[..], [Event::Text { text, .. }] if text == "old"));
    }

    #[test]
    fn a_shell_copy_pages_as_output_lines() {
        let d = tempfile::tempdir().unwrap();
        let t = Transcripts::new(d.path());
        let mut w = t
            .writer("p/T-0001", "20260101T000000", 1, "j")
            .unwrap()
            .plain();
        w.write("one\ntwo\nthree\nfour").unwrap();
        let mut m = meta(1, "j");
        m.format = FORMAT_SHELL.into();
        w.finish(m).unwrap();
        let step = &t.runs("p/T-0001")[0].steps[0];
        let text = |e: &Event| match e {
            Event::Output { text, .. } => text.clone(),
            e => panic!("{e:?}"),
        };
        let (page, next) = t
            .read_page("p/T-0001", "20260101T000000", &step.file, 0, 3)
            .unwrap();
        assert_eq!(
            page.iter().map(text).collect::<Vec<_>>(),
            ["one", "two", "three"]
        );
        assert_eq!(next, Some(3));
        let (page, next) = t
            .read_page("p/T-0001", "20260101T000000", &step.file, 3, 3)
            .unwrap();
        assert_eq!(page.iter().map(text).collect::<Vec<_>>(), ["four"]);
        assert_eq!(next, None);
    }

    #[test]
    fn a_big_shell_copy_is_paged_from_a_mark_near_the_page() {
        use std::os::unix::fs::MetadataExt;
        let d = tempfile::tempdir().unwrap();
        let t = Transcripts::new(d.path());
        let mut w = t
            .writer("p/T-0001", "20260101T000000", 1, "j")
            .unwrap()
            .plain();
        // written in chunks that cut lines in two
        let text: String = (1..=100_000).map(|i| format!("line {i}\n")).collect();
        for chunk in text.as_bytes().chunks(10_007) {
            w.write(std::str::from_utf8(chunk).unwrap()).unwrap();
        }
        let mut m = meta(1, "j");
        m.format = FORMAT_SHELL.into();
        w.finish(m).unwrap();
        let step = t.runs("p/T-0001")[0].steps[0].clone();
        let file = d
            .path()
            .join("runs/p-T-0001/20260101T000000")
            .join(&step.file);
        assert_eq!(fs::metadata(&file).unwrap().mode() & 0o777, 0o600);
        // the page after event 99_800 starts at a mark within one mark's distance of it
        let mark = nearest_mark(&step.marks, 99_800).unwrap();
        assert!(mark.seq > 99_800 - MARK_EVERY, "{mark:?}");
        let before: u64 = text
            .lines()
            .take(mark.seq as usize)
            .map(|l| l.len() as u64 + 1)
            .sum();
        assert_eq!(
            mark.byte, before,
            "a mark is a line start after `seq` lines"
        );
        assert!(
            step.bytes - mark.byte < 800 * 12,
            "at most a page and a mark's lines to read"
        );
        let (page, next) = t
            .read_page("p/T-0001", "20260101T000000", &step.file, 99_800, 200)
            .unwrap();
        assert_eq!(page.len(), 200);
        assert_eq!(next, None);
        assert!(
            matches!(&page[0], Event::Output { seq: 99_801, text, .. } if text == "line 99801")
        );
        assert!(
            matches!(&page[199], Event::Output { seq: 100_000, text, .. } if text == "line 100000")
        );
        let (page, next) = t
            .read_page("p/T-0001", "20260101T000000", &step.file, 50_000, 10)
            .unwrap();
        assert!(
            matches!(&page[0], Event::Output { seq: 50_001, text, .. } if text == "line 50001")
        );
        assert_eq!(next, Some(50_010));
    }

    #[test]
    fn a_session_copy_reads_through_read_page() {
        let d = tempfile::tempdir().unwrap();
        let t = Transcripts::new(d.path());
        let mut w = t.writer("p/T-0001", "20260101T000000", 2, "2").unwrap();
        w.write(SESSION_FIXTURE).unwrap();
        let mut m = meta(2, "2");
        m.format = FORMAT_SESSION.into();
        w.finish(m).unwrap();
        let step = &t.runs("p/T-0001")[0].steps[0];
        assert_eq!(step.format, "session");
        let (events, next) = t
            .read_page("p/T-0001", "20260101T000000", &step.file, 0, 100)
            .unwrap();
        assert_eq!(events.len(), 11);
        assert_eq!(next, None);
        let (page, next) = t
            .read_page("p/T-0001", "20260101T000000", &step.file, 0, 4)
            .unwrap();
        assert_eq!((page.len(), next), (4, Some(4)));
    }

    #[test]
    fn runs_live_under_the_flat_name() {
        let d = tempfile::tempdir().unwrap();
        let t = Transcripts::new(d.path());
        let mut w = t
            .writer("my.app/T-0001", "20260101T000000", 1, "j")
            .unwrap();
        w.write("x\n").unwrap();
        w.finish(meta(1, "j")).unwrap();
        assert!(
            d.path()
                .join("runs/my_dapp-T-0001/20260101T000000")
                .is_dir()
        );
        assert_eq!(t.runs("my.app/T-0001").len(), 1);
    }

    #[test]
    fn rename_ticket_moves_saved_runs() {
        let d = tempfile::tempdir().unwrap();
        let t = Transcripts::new(d.path());
        let mut w = t.writer("a/T-0003", "20260101T000000", 1, "j").unwrap();
        w.write("x\n").unwrap();
        w.finish(meta(1, "j")).unwrap();
        t.rename_ticket("a/T-0003", "b/T-0001").unwrap();
        assert_eq!(t.runs("b/T-0001").len(), 1);
        assert!(t.runs("a/T-0003").is_empty());
        t.rename_ticket("a/T-0009", "b/T-0002").unwrap();
    }

    #[test]
    fn remove_project_deletes_only_its_tickets_runs() {
        let d = tempfile::tempdir().unwrap();
        let runs = d.path().join(RUNS_DIR);
        for name in [
            "bob-T-0001/x",
            "bob-T-0002",
            "bobby-T-0001",
            "a_db-T-0001",
            "a__b-T-0001",
            "notes",
        ] {
            fs::create_dir_all(runs.join(name)).unwrap();
        }
        // A link into another project's runs is removed, never followed.
        std::os::unix::fs::symlink(runs.join("bobby-T-0001"), runs.join("bob-T-0003")).unwrap();
        let t = Transcripts::new(d.path());
        assert!(t.has_project("bob"));
        assert!(!t.has_project("Bob"));
        assert_eq!(t.remove_project("bob"), Vec::<String>::new());
        let mut left: Vec<String> = fs::read_dir(&runs)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        left.sort();
        assert_eq!(
            left,
            ["a__b-T-0001", "a_db-T-0001", "bobby-T-0001", "notes"]
        );
        assert!(runs.join("bobby-T-0001").is_dir());
        assert_eq!(t.remove_project("a.b"), Vec::<String>::new());
        assert!(!runs.join("a_db-T-0001").exists());
        assert!(runs.join("a__b-T-0001").is_dir());
        assert!(!t.has_project("bob"));
        assert!(t.has_project("a_b"));
        // No runs folder at all.
        let e = tempfile::tempdir().unwrap();
        let t = Transcripts::new(e.path());
        assert!(!t.has_project("bob"));
        assert!(t.remove_project("bob").is_empty());
    }

    #[test]
    fn remove_project_dir_it_cannot_remove_is_named_relative_to_home() {
        let d = tempfile::tempdir().unwrap();
        let runs = d.path().join(RUNS_DIR);
        fs::create_dir_all(runs.join("bob-T-0001/r")).unwrap();
        fs::write(runs.join("bob-T-0001/r/f"), "x").unwrap();
        // A folder that cannot be changed keeps what is in it.
        let locked = runs.join("bob-T-0001/r");
        fs::set_permissions(&locked, std::os::unix::fs::PermissionsExt::from_mode(0o500)).unwrap();
        let t = Transcripts::new(d.path());
        let failed = t.remove_project("bob");
        fs::set_permissions(&locked, std::os::unix::fs::PermissionsExt::from_mode(0o700)).unwrap();
        assert_eq!(failed, ["runs/bob-T-0001"]);
    }
}
