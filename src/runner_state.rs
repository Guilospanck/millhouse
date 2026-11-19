//! Durable record of in-flight runner tickets, so a restart can resume them.

use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, RwLock};

use serde::{Deserialize, Serialize};

/// One running ticket: where its sandbox is and how far it got.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunRecord {
    pub ticket: String,
    pub sandbox: String,
    pub stage: String,
    pub job: Option<String>,
}

/// Shared, cheaply cloneable state file.
#[derive(Debug, Clone)]
pub struct RunnerState {
    inner: Arc<Inner>,
}

#[derive(Debug)]
struct Inner {
    path: PathBuf,
    records: Mutex<BTreeMap<String, RunRecord>>,
}

impl RunnerState {
    /// Load `path`. A missing file is an empty state; unreadable JSON is an error
    /// naming the path (resetting it would restart tickets twice).
    pub fn open(path: PathBuf) -> io::Result<Self> {
        let records = match fs::read_to_string(&path) {
            Ok(text) => {
                let list: Vec<RunRecord> = serde_json::from_str(&text).map_err(|e| {
                    io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!("corrupt runner state {}: {e}", path.display()),
                    )
                })?;
                list.into_iter().map(|r| (r.ticket.clone(), r)).collect()
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => BTreeMap::new(),
            Err(e) => {
                return Err(io::Error::new(
                    e.kind(),
                    format!("cannot read runner state {}: {e}", path.display()),
                ));
            }
        };
        Ok(Self {
            inner: Arc::new(Inner {
                path,
                records: Mutex::new(records),
            }),
        })
    }

    pub fn get(&self, ticket: &str) -> Option<RunRecord> {
        self.lock().get(ticket).cloned()
    }

    /// Insert or replace a record and persist before returning. On a write
    /// error the in-memory state is left unchanged.
    pub fn put(&self, r: RunRecord) -> io::Result<()> {
        let mut g = self.lock();
        let mut next = g.clone();
        next.insert(r.ticket.clone(), r);
        self.persist(&next)?;
        *g = next;
        Ok(())
    }

    /// Drop a record (no-op if absent) and persist before returning.
    pub fn remove(&self, ticket: &str) -> io::Result<()> {
        let mut g = self.lock();
        let mut next = g.clone();
        if next.remove(ticket).is_none() {
            return Ok(());
        }
        self.persist(&next)?;
        *g = next;
        Ok(())
    }

    pub fn all(&self) -> Vec<RunRecord> {
        self.lock().values().cloned().collect()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, BTreeMap<String, RunRecord>> {
        self.inner.records.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Temp file (mode 0600) then rename, so readers never see a partial file.
    fn persist(&self, records: &BTreeMap<String, RunRecord>) -> io::Result<()> {
        let path = &self.inner.path;
        let list: Vec<&RunRecord> = records.values().collect();
        let json = serde_json::to_string_pretty(&list).map_err(io::Error::other)?;
        let mut tmp_name = path.file_name().unwrap_or_default().to_os_string();
        tmp_name.push(".tmp");
        let tmp = path.with_file_name(tmp_name);
        let _ = fs::remove_file(&tmp);
        let mut f = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp)?;
        let r = f
            .write_all(json.as_bytes())
            .and_then(|()| f.sync_all())
            .and_then(|()| {
                drop(f);
                fs::rename(&tmp, path)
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

    fn rec(t: &str) -> RunRecord {
        RunRecord {
            ticket: t.into(),
            sandbox: format!("sb-{t}"),
            stage: "build".into(),
            job: Some("j1".into()),
        }
    }

    #[test]
    fn put_get_remove_round_trip_across_reopen() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("state.json");
        let s = RunnerState::open(p.clone()).unwrap();
        s.put(rec("a")).unwrap();
        s.put(rec("b")).unwrap();
        let s2 = RunnerState::open(p.clone()).unwrap();
        assert_eq!(s2.get("a"), Some(rec("a")));
        assert_eq!(s2.all().len(), 2);
        s2.remove("a").unwrap();
        let s3 = RunnerState::open(p).unwrap();
        assert_eq!(s3.get("a"), None);
        assert_eq!(s3.get("b"), Some(rec("b")));
    }

    #[test]
    fn missing_file_is_empty() {
        let d = tempfile::tempdir().unwrap();
        let s = RunnerState::open(d.path().join("nope.json")).unwrap();
        assert!(s.all().is_empty());
    }

    #[test]
    fn corrupt_file_is_an_error_naming_the_path() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("state.json");
        std::fs::write(&p, "{not json").unwrap();
        let e = RunnerState::open(p.clone()).unwrap_err();
        assert!(e.to_string().contains(&p.display().to_string()), "{e}");
    }

    #[test]
    fn file_is_owner_only() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("state.json");
        let s = RunnerState::open(p.clone()).unwrap();
        s.put(rec("a")).unwrap();
        assert_eq!(std::fs::metadata(&p).unwrap().mode() & 0o777, 0o600);
    }

    #[test]
    fn concurrent_puts_do_not_lose_records() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("state.json");
        let s = RunnerState::open(p.clone()).unwrap();
        let hs: Vec<_> = (0..16)
            .map(|i| {
                let s = s.clone();
                std::thread::spawn(move || s.put(rec(&format!("t{i}"))).unwrap())
            })
            .collect();
        for h in hs {
            h.join().unwrap();
        }
        assert_eq!(s.all().len(), 16);
        assert_eq!(RunnerState::open(p).unwrap().all().len(), 16);
    }
}

/// Whether the ticket runner is working, and if not, why. Shared between the runner
/// (which sets it) and the board API (which reports it).
#[derive(Clone)]
pub struct RunnerStatus(Arc<RwLock<(bool, Option<String>)>>);

impl Default for RunnerStatus {
    fn default() -> Self {
        RunnerStatus(Arc::new(RwLock::new((false, Some("not started".into())))))
    }
}

impl RunnerStatus {
    pub fn set_running(&self) {
        *self.0.write().unwrap_or_else(|e| e.into_inner()) = (true, None);
    }

    pub fn set_stopped(&self, reason: impl Into<String>) {
        *self.0.write().unwrap_or_else(|e| e.into_inner()) = (false, Some(reason.into()));
    }

    /// `(running, reason)`; the reason is set exactly when not running.
    pub fn snapshot(&self) -> (bool, Option<String>) {
        self.0.read().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

#[cfg(test)]
mod status_tests {
    use super::*;

    #[test]
    fn default_is_off_with_reason_and_clones_share_state() {
        let s = RunnerStatus::default();
        assert_eq!(s.snapshot(), (false, Some("not started".into())));
        let c = s.clone();
        c.set_running();
        assert_eq!(s.snapshot(), (true, None));
        c.set_stopped("osh is down");
        assert_eq!(s.snapshot(), (false, Some("osh is down".into())));
    }
}
