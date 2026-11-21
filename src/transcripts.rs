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
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::SystemTime;

use serde::{Deserialize, Serialize};
use time::{Duration, OffsetDateTime, PrimitiveDateTime};

/// The folder under the millhouse home that holds every ticket's runs.
const RUNS_DIR: &str = "runs";
const RUN_FILE: &str = "run.json";
/// At most this much of one step is saved.
const SAVE_CAP: u64 = 32 * 1024 * 1024;
/// The end of the name a step's file has while it is written; renamed when done.
const TEMP_SUFFIX: &str = ".part";
/// A temporary file untouched this long belongs to no save still going (a save writes as
/// it reads), so `prune` removes it.
const TEMP_STALE: Duration = Duration::hours(1);
/// Held while a `run.json` is read, changed and replaced, so two steps finishing at once
/// never lose one another's entry. One lock for every run: the work under it is short.
static RUN_FILE_LOCK: Mutex<()> = Mutex::new(());
/// Makes each temporary name of this process its own.
static TEMP_COUNT: AtomicU64 = AtomicU64::new(0);
const CUT_NOTE: &str = r#"{"type":"millhouse_note","text":"transcript cut at 32 MB"}"#;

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
        Ok(self.home.join(RUNS_DIR).join(checked(ticket, "ticket id")?))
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

/// Remove the temporary files in run folder `dir` last written before `stale`.
fn remove_stale_temps_in(dir: &Path, stale: SystemTime) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for e in entries.flatten() {
        let temp = e
            .file_name()
            .to_str()
            .is_some_and(|n| n.ends_with(TEMP_SUFFIX));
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
}

impl TranscriptWriter {
    /// Append `chunk`. Past the save limit the rest is dropped, after one note line.
    pub fn write(&mut self, chunk: &str) -> io::Result<()> {
        if self.cut || chunk.is_empty() {
            return Ok(());
        }
        let room = self.cap.saturating_sub(self.bytes);
        let mut take = chunk.len().min(usize::try_from(room).unwrap_or(usize::MAX));
        while !chunk.is_char_boundary(take) {
            take -= 1;
        }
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

    /// Whether the save limit was reached: nothing more will be kept.
    pub fn is_cut(&self) -> bool {
        self.cut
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
        fs::rename(&self.temp, self.dir.join(&self.file))?;
        self.done = true;
        meta.file = self.file.clone();
        meta.bytes = self.bytes;
        let _one_writer = RUN_FILE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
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
        }
    }

    fn save(t: &Transcripts, run: &str, index: usize, job: &str, text: &str) {
        let mut w = t.writer("T-1", run, index, job).unwrap();
        w.write(text).unwrap();
        w.finish(meta(index, job)).unwrap();
    }

    #[test]
    fn a_saved_step_is_listed_and_read_back() {
        let d = tempfile::tempdir().unwrap();
        let t = Transcripts::new(d.path());
        save(&t, "20260101T000000", 2, "j-1", "{\"a\":1}\n{\"b\":2}\n");
        let runs = t.runs("T-1");
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].started, "20260101T000000");
        let s = &runs[0].steps[0];
        assert_eq!(s.file, "02-j-1.jsonl");
        assert_eq!(s.bytes, 16);
        assert_eq!((s.turns, s.outcome.as_deref()), (Some(3), Some("success")));
        assert_eq!(
            t.read("T-1", "20260101T000000", &s.file).unwrap(),
            "{\"a\":1}\n{\"b\":2}\n"
        );
        assert!(t.runs("T-2").is_empty());
    }

    #[test]
    fn runs_are_listed_newest_first() {
        let d = tempfile::tempdir().unwrap();
        let t = Transcripts::new(d.path());
        save(&t, "20260101T000000", 1, "a", "x\n");
        save(&t, "20260301T000000", 1, "a", "x\n");
        let starts: Vec<_> = t.runs("T-1").into_iter().map(|r| r.started).collect();
        assert_eq!(starts, ["20260301T000000", "20260101T000000"]);
    }

    #[test]
    fn two_jobs_of_one_step_keep_two_files() {
        let d = tempfile::tempdir().unwrap();
        let t = Transcripts::new(d.path());
        save(&t, "20260101T000000", 2, "j-1", "first\n");
        save(&t, "20260101T000000", 2, "j-2", "second\n");
        let steps = &t.runs("T-1")[0].steps;
        assert_eq!(steps.len(), 2);
        assert_ne!(steps[0].file, steps[1].file);
        assert_eq!(
            t.read("T-1", "20260101T000000", &steps[0].file).unwrap(),
            "first\n"
        );
        assert_eq!(
            t.read("T-1", "20260101T000000", &steps[1].file).unwrap(),
            "second\n"
        );
        // The same job again is the same file, not a third.
        save(&t, "20260101T000000", 2, "j-2", "again\n");
        assert_eq!(t.runs("T-1")[0].steps.len(), 2);
    }

    #[test]
    fn saving_stops_at_the_cap_with_one_note_line() {
        let d = tempfile::tempdir().unwrap();
        let t = Transcripts::with_cap(d.path(), 12);
        let mut w = t.writer("T-1", "20260101T000000", 1, "j").unwrap();
        for _ in 0..4 {
            w.write("aaaa\n").unwrap();
        }
        w.finish(meta(1, "j")).unwrap();
        let s = t.read("T-1", "20260101T000000", "01-j.jsonl").unwrap();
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
        let run = d.path().join("runs/T-1/20260101T000000");
        for dir in [
            d.path().join("runs"),
            d.path().join("runs/T-1"),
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
            assert!(t.writer("T-1", bad, 1, "j").is_err(), "{bad}");
            assert!(
                t.read(bad, "20260101T000000", "01-j.jsonl").is_err(),
                "{bad}"
            );
            assert!(t.read("T-1", bad, "01-j.jsonl").is_err(), "{bad}");
            assert!(t.read("T-1", "20260101T000000", bad).is_err(), "{bad}");
            assert!(t.runs(bad).is_empty(), "{bad}");
        }
        // A real file that run.json does not list, and a listed-looking path.
        std::fs::write(d.path().join("runs/T-1/20260101T000000/other.jsonl"), "s").unwrap();
        assert!(t.read("T-1", "20260101T000000", "other.jsonl").is_err());
        assert!(t.read("T-1", "20260101T000000", "run.json").is_err());
        assert!(t.read("T-1", "20260101T000000", "01-j.jsonl").is_ok());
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
        let starts: Vec<_> = t.runs("T-1").into_iter().map(|r| r.started).collect();
        assert_eq!(starts, ["20260210T000000"]);
        // A folder that is not a run start stays.
        std::fs::create_dir(d.path().join("runs/T-1/notes")).unwrap();
        assert_eq!(t.prune(1, now), 1);
        assert!(d.path().join("runs/T-1/notes").exists());
    }

    #[test]
    fn prune_with_zero_days_removes_nothing() {
        let d = tempfile::tempdir().unwrap();
        let t = Transcripts::new(d.path());
        save(&t, "20200101T000000", 1, "j", "old\n");
        assert_eq!(t.prune(0, OffsetDateTime::now_utc()), 0);
        assert_eq!(t.runs("T-1").len(), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn the_cleanup_task_prunes_at_start_and_again_after_the_interval() {
        let d = tempfile::tempdir().unwrap();
        let t = Transcripts::new(d.path());
        save(&t, "20200101T000000", 1, "j", "old\n");
        let every = std::time::Duration::from_secs(24 * 3600);
        let task = tokio::spawn(prune_every(t.clone(), 30, every));
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        assert!(t.runs("T-1").is_empty(), "pruned at start");
        save(&t, "20200102T000000", 1, "j", "old\n");
        tokio::time::sleep(every).await;
        assert!(t.runs("T-1").is_empty(), "pruned after a day");
        task.abort();
    }

    /// The names of the files in the run's folder.
    fn files_in(d: &Path, run: &str) -> Vec<String> {
        let mut v: Vec<String> = fs::read_dir(d.join("runs/T-1").join(run))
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
        let mut w = t.writer("T-1", "20260101T000000", 1, "j").unwrap();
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
        let mut w = t.writer("T-1", "20260101T000000", 2, "k").unwrap();
        w.write("y\n").unwrap();
        drop(w);
        assert_eq!(
            files_in(d.path(), "20260101T000000"),
            ["01-j.jsonl", "run.json"]
        );
        assert_eq!(t.runs("T-1")[0].steps.len(), 1);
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
                    let mut w = t.writer("T-1", "20260101T000000", i, &job).unwrap();
                    w.write("x\n").unwrap();
                    barrier.wait();
                    w.finish(meta(i, &job)).unwrap();
                })
            })
            .collect();
        for th in threads {
            th.join().unwrap();
        }
        assert_eq!(t.runs("T-1")[0].steps.len(), n);
    }

    #[test]
    fn prune_removes_stale_unfinished_saves_only() {
        let d = tempfile::tempdir().unwrap();
        let t = Transcripts::new(d.path());
        save(&t, "20260210T000000", 1, "j", "kept\n");
        let run = d.path().join("runs/T-1/20260210T000000");
        let stale = run.join(format!("02-k.jsonl.1-1{TEMP_SUFFIX}"));
        let fresh = run.join(format!("03-l.jsonl.1-2{TEMP_SUFFIX}"));
        fs::write(&stale, "half").unwrap();
        fs::write(&fresh, "half").unwrap();
        let now = OffsetDateTime::now_utc();
        let old = std::time::SystemTime::from(now - Duration::hours(2));
        fs::File::options()
            .write(true)
            .open(&stale)
            .unwrap()
            .set_modified(old)
            .unwrap();
        assert_eq!(t.prune(36_500, now), 0, "no run removed");
        assert!(!stale.exists());
        assert!(fresh.exists(), "a save still being written stays");
        assert!(run.join("01-j.jsonl").exists());
        assert_eq!(t.runs("T-1")[0].steps.len(), 1);
    }

    #[test]
    fn a_broken_run_json_lists_no_steps_and_does_not_panic() {
        let d = tempfile::tempdir().unwrap();
        let t = Transcripts::new(d.path());
        save(&t, "20260101T000000", 1, "j", "x\n");
        let run = d.path().join("runs/T-1/20260101T000000");
        std::fs::write(run.join("run.json"), "{not json").unwrap();
        assert!(t.runs("T-1").is_empty());
        assert!(t.read("T-1", "20260101T000000", "01-j.jsonl").is_err());
        // A new step in that run starts the list again.
        save(&t, "20260101T000000", 2, "k", "y\n");
        assert_eq!(t.runs("T-1")[0].steps.len(), 1);
    }
}
