//! Saved transcripts: what Claude printed in a step, kept on the owner's machine so it can
//! be read back later.
//!
//! Layout under the millhouse home: `runs/<ticket id>/<run start>/<NN>-<job id>.jsonl`
//! (Claude's lines as they came) and `run.json` beside it, listing the saved steps.
//! Folders are mode 0700 and files 0600. Nothing here logs or returns transcript text in
//! an error.

use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use time::{Duration, OffsetDateTime, PrimitiveDateTime};

/// The folder under the millhouse home that holds every ticket's runs.
const RUNS_DIR: &str = "runs";
const RUN_FILE: &str = "run.json";
/// At most this much of one step is saved.
const SAVE_CAP: u64 = 32 * 1024 * 1024;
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

    /// Start the file of step `index`'s job. A file of the same job (the step followed
    /// again after a restart) is written again from the start.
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
        let f = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(dir.join(&file))?;
        Ok(TranscriptWriter {
            dir,
            file,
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
    /// is left alone.
    pub fn prune(&self, keep_days: u64, now: OffsetDateTime) -> usize {
        if keep_days == 0 {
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
                }
            }
            // Only succeeds when no run is left.
            let _ = fs::remove_dir(t.path());
        }
        removed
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

/// The open file of one step's transcript.
pub struct TranscriptWriter {
    dir: PathBuf,
    file: String,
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

    fn append(&mut self, text: &str) -> io::Result<()> {
        if let Some(last) = text.as_bytes().last() {
            self.out.write_all(text.as_bytes())?;
            self.bytes += text.len() as u64;
            self.ends_in_newline = *last == b'\n';
        }
        Ok(())
    }

    /// Close the file and list the step in the run's `run.json`: replacing an entry for
    /// the same file, else adding one. `meta.file` and `meta.bytes` are set from this
    /// writer.
    pub fn finish(self, mut meta: StepMeta) -> io::Result<()> {
        self.out.sync_all()?;
        meta.file = self.file;
        meta.bytes = self.bytes;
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
