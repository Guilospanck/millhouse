//! Claude's rate limit windows per context, as last reported by a Claude step, kept in
//! `<home>/usage.json`.

use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use time::OffsetDateTime;

use crate::ticket::Context;

pub const FILE: &str = "usage.json";

/// One rate limit window (`seven_day`, `five_hour`, ...).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Window {
    pub utilization: f64,
    /// Unix seconds.
    pub resets_at: i64,
    pub status: String,
}

/// The windows of one context and when they were read.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Reading {
    pub windows: BTreeMap<String, Window>,
    #[serde(with = "time::serde::rfc3339")]
    pub read_at: OffsetDateTime,
}

/// Shared, cheaply cloneable usage file.
#[derive(Clone, Debug)]
pub struct Usage {
    inner: Arc<Inner>,
}

#[derive(Debug)]
struct Inner {
    path: PathBuf,
    readings: Mutex<BTreeMap<String, Reading>>,
}

fn key(c: Context) -> &'static str {
    match c {
        Context::Personal => "personal",
        Context::Work => "work",
    }
}

impl Usage {
    /// Load `<home>/usage.json`. A missing or unreadable-as-JSON file is an empty usage
    /// (it is only a cache of what Claude last said); any other read error is returned.
    pub fn open(home: &Path) -> io::Result<Usage> {
        let path = home.join(FILE);
        let readings = match fs::read_to_string(&path) {
            Ok(text) => serde_json::from_str(&text).unwrap_or_default(),
            Err(e) if e.kind() == io::ErrorKind::NotFound => BTreeMap::new(),
            Err(e) => return Err(e),
        };
        Ok(Usage {
            inner: Arc::new(Inner {
                path,
                readings: Mutex::new(readings),
            }),
        })
    }

    /// Store the `unifiedWindows` of a `rate_limit_info` object as `context`'s reading.
    /// Without any usable window nothing is stored.
    pub fn record(&self, context: Context, info: &serde_json::Value) -> io::Result<()> {
        let Some(raw) = info.get("unifiedWindows").and_then(|w| w.as_object()) else {
            return Ok(());
        };
        let windows: BTreeMap<String, Window> = raw
            .iter()
            .filter_map(|(name, w)| {
                let window = Window {
                    utilization: w.get("utilization")?.as_f64()?,
                    resets_at: w.get("resetsAt")?.as_i64()?,
                    status: w.get("status")?.as_str()?.to_string(),
                };
                Some((name.clone(), window))
            })
            .collect();
        if windows.is_empty() {
            return Ok(());
        }
        let mut g = self.lock();
        let mut next = g.clone();
        let read_at = OffsetDateTime::now_utc();
        next.insert(key(context).to_string(), Reading { windows, read_at });
        self.persist(&next)?;
        *g = next;
        Ok(())
    }

    pub fn all(&self) -> BTreeMap<String, Reading> {
        self.lock().clone()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, BTreeMap<String, Reading>> {
        self.inner
            .readings
            .lock()
            .unwrap_or_else(|e| e.into_inner())
    }

    fn persist(&self, readings: &BTreeMap<String, Reading>) -> io::Result<()> {
        let path = &self.inner.path;
        let json = serde_json::to_string_pretty(readings).map_err(io::Error::other)?;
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
    use serde_json::json;
    use std::os::unix::fs::MetadataExt;

    fn info(utilization: f64) -> serde_json::Value {
        json!({"status":"allowed","resetsAt":1795820400,"rateLimitType":"seven_day",
            "unifiedWindows":{
                "seven_day":{"utilization":utilization,"resetsAt":1795820400,"status":"allowed"},
                "five_hour":{"utilization":0.5,"resetsAt":1795000000,"status":"allowed_warning"}}})
    }

    #[test]
    fn record_reads_unified_windows() {
        let d = tempfile::tempdir().unwrap();
        let u = Usage::open(d.path()).unwrap();
        u.record(Context::Personal, &info(0.02)).unwrap();
        let all = u.all();
        assert_eq!(all.len(), 1);
        let w = &all["personal"].windows;
        assert_eq!(w.len(), 2);
        assert_eq!(
            w["seven_day"],
            Window {
                utilization: 0.02,
                resets_at: 1795820400,
                status: "allowed".into()
            }
        );
        assert_eq!(w["five_hour"].resets_at, 1795000000);
        assert_eq!(w["five_hour"].status, "allowed_warning");
        // A later reading replaces the context's, and leaves the other context alone.
        u.record(Context::Work, &info(0.1)).unwrap();
        u.record(Context::Personal, &info(0.4)).unwrap();
        let all = u.all();
        assert_eq!(all["personal"].windows["seven_day"].utilization, 0.4);
        assert_eq!(all["work"].windows["seven_day"].utilization, 0.1);
    }

    #[test]
    fn record_survives_reopen() {
        let d = tempfile::tempdir().unwrap();
        let u = Usage::open(d.path()).unwrap();
        u.record(Context::Work, &info(0.3)).unwrap();
        let mode = fs::metadata(d.path().join("usage.json")).unwrap().mode();
        assert_eq!(mode & 0o777, 0o600);
        let again = Usage::open(d.path()).unwrap();
        assert_eq!(again.all(), u.all());
        assert!(again.all().contains_key("work"));
        // No temporary file is left behind.
        assert_eq!(fs::read_dir(d.path()).unwrap().count(), 1);
    }

    #[test]
    fn record_ignores_malformed_info() {
        let d = tempfile::tempdir().unwrap();
        let u = Usage::open(d.path()).unwrap();
        let bad = json!({"status":"allowed","resetsAt":1,"secret":"keep-out"});
        u.record(Context::Personal, &bad).unwrap();
        u.record(Context::Personal, &json!("text")).unwrap();
        u.record(
            Context::Personal,
            &json!({"unifiedWindows":{"seven_day":{"utilization":"x"}}}),
        )
        .unwrap();
        assert!(u.all().is_empty());
        assert!(!d.path().join("usage.json").exists());
    }

    #[test]
    fn a_corrupt_file_opens_empty() {
        let d = tempfile::tempdir().unwrap();
        fs::write(d.path().join("usage.json"), "{not json").unwrap();
        assert!(Usage::open(d.path()).unwrap().all().is_empty());
    }
}
