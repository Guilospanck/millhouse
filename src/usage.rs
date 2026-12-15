//! Claude's rate limit windows, read every 5 minutes with `claude -p /usage` by the server
//! and kept in `<home>/usage.json`. One reading, for the account the `claude` command is
//! logged into (nothing for an API-key login: it has no usage lines).

use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use time::OffsetDateTime;

pub const FILE: &str = "usage.json";

/// Time between two reads.
pub const POLL: Duration = Duration::from_secs(300);
/// A read that takes longer is given up.
const READ_LIMIT: Duration = Duration::from_secs(60);

/// One rate limit window.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Window {
    /// `5h`, `week`, `week Fable`, ...
    pub name: String,
    /// 0 to 1.
    pub utilization: f64,
    /// When it resets, as Claude wrote it (`Dec 11 at 11pm (Europe/Lisbon)`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resets: Option<String>,
}

/// The windows and when they were read.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Reading {
    pub windows: Vec<Window>,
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
    reading: Mutex<Option<Reading>>,
}

impl Usage {
    /// Load `<home>/usage.json`. A missing or unparsable file (also one in an older
    /// format) is no reading.
    pub fn open(home: &Path) -> Usage {
        let path = home.join(FILE);
        let reading = fs::read_to_string(&path)
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok());
        Usage {
            inner: Arc::new(Inner {
                path,
                reading: Mutex::new(reading),
            }),
        }
    }

    pub fn current(&self) -> Option<Reading> {
        self.inner
            .reading
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Keep `reading` and write it to the file.
    pub fn store(&self, reading: Reading) -> io::Result<()> {
        let mut g = self.inner.reading.lock().unwrap_or_else(|e| e.into_inner());
        self.persist(&reading)?;
        *g = Some(reading);
        Ok(())
    }

    fn persist(&self, reading: &Reading) -> io::Result<()> {
        let path = &self.inner.path;
        let json = serde_json::to_string_pretty(reading).map_err(io::Error::other)?;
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

/// The windows of a `/usage` result: lines like
/// `Current week (all models): 9% used · resets Dec 11 at 11pm (Europe/Lisbon)`, in order.
pub fn parse_usage(result: &str) -> Vec<Window> {
    result
        .lines()
        .filter_map(|line| {
            let rest = line.trim().strip_prefix("Current ")?;
            let (name, rest) = rest.split_once(": ")?;
            let (pct, rest) = rest.split_once("% used")?;
            let pct: f64 = pct.trim().parse().ok()?;
            let resets = rest
                .trim()
                .strip_prefix("· resets ")
                .map(|r| r.trim().to_string())
                .filter(|r| !r.is_empty());
            let name = match name.trim() {
                "session" => "5h".to_string(),
                "week (all models)" => "week".to_string(),
                n => match n.strip_prefix("week (").and_then(|x| x.strip_suffix(')')) {
                    Some(m) => format!("week {m}"),
                    None => n.to_string(),
                },
            };
            Some(Window {
                name,
                utilization: pct / 100.0,
                resets,
            })
        })
        .collect()
}

/// Run `claude -p /usage` in `home` and parse its usage lines.
async fn read(program: &str, home: &Path) -> Result<Vec<Window>, String> {
    let child = tokio::process::Command::new(program)
        .args([
            "-p",
            "/usage",
            "--output-format",
            "json",
            "--no-session-persistence",
            "--strict-mcp-config",
        ])
        .current_dir(home)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| format!("cannot run {program}: {e}"))?;
    let out = tokio::time::timeout(READ_LIMIT, child.wait_with_output())
        .await
        .map_err(|_| "timed out".to_string())?
        .map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(format!("exit {}", out.status));
    }
    let v: serde_json::Value =
        serde_json::from_slice(&out.stdout).map_err(|e| format!("output is not JSON: {e}"))?;
    if v["is_error"].as_bool() == Some(true) {
        return Err("claude reported an error".into());
    }
    let windows = parse_usage(v["result"].as_str().unwrap_or_default());
    if windows.is_empty() {
        return Err("no usage lines in the result".into());
    }
    Ok(windows)
}

/// Read now and then every [`POLL`], for the life of the process. A failure is logged once
/// (until the message changes) and leaves the previous reading.
pub fn spawn_poller(usage: Usage, home: PathBuf) {
    tokio::spawn(async move {
        let mut last_error = None;
        let mut tick = tokio::time::interval(POLL);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tick.tick().await;
            // Found again each time: the setup may install `claude` into `~/.local/bin`
            // after the server started, and that folder may not be on its PATH.
            let program = crate::programs::Places::real()
                .locate(std::path::Path::new("claude"))
                .display()
                .to_string();
            let r = read(&program, &home).await.and_then(|windows| {
                usage
                    .store(Reading {
                        windows,
                        read_at: OffsetDateTime::now_utc(),
                    })
                    .map_err(|e| format!("cannot write {FILE}: {e}"))
            });
            match r {
                Ok(()) => last_error = None,
                Err(e) => {
                    if last_error.as_ref() != Some(&e) {
                        eprintln!("usage: {e}");
                    }
                    last_error = Some(e);
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::MetadataExt;

    fn w(name: &str, u: f64, resets: Option<&str>) -> Window {
        Window {
            name: name.into(),
            utilization: u,
            resets: resets.map(Into::into),
        }
    }

    #[test]
    fn parses_usage_lines_in_order() {
        let text = "Current session: 23% used \u{b7} resets 3pm (Europe/Lisbon)\n\
            Current week (all models): 9% used \u{b7} resets Dec 11 at 11pm (Europe/Lisbon)\n\
            Current week (Fable): 3% used \u{b7} resets Dec 11 at 11pm (Europe/Lisbon)\n\
            Current extra: 12.5% used\n\
            something else\n";
        assert_eq!(
            parse_usage(text),
            vec![
                w("5h", 0.23, Some("3pm (Europe/Lisbon)")),
                w("week", 0.09, Some("Dec 11 at 11pm (Europe/Lisbon)")),
                w("week Fable", 0.03, Some("Dec 11 at 11pm (Europe/Lisbon)")),
                w("extra", 0.125, None),
            ]
        );
    }

    #[test]
    fn a_result_without_usage_lines_gives_nothing() {
        assert!(parse_usage("").is_empty());
        assert!(parse_usage("Not logged in").is_empty());
        assert!(parse_usage("Current week: lots used").is_empty());
    }

    #[test]
    fn store_survives_reopen_and_is_private() {
        let d = tempfile::tempdir().unwrap();
        let u = Usage::open(d.path());
        assert!(u.current().is_none());
        let r = Reading {
            windows: vec![w("week", 0.09, Some("Dec 11"))],
            read_at: OffsetDateTime::now_utc(),
        };
        u.store(r.clone()).unwrap();
        let mode = fs::metadata(d.path().join("usage.json")).unwrap().mode();
        assert_eq!(mode & 0o777, 0o600);
        assert_eq!(Usage::open(d.path()).current().unwrap().windows, r.windows);
        // No temporary file is left behind.
        assert_eq!(fs::read_dir(d.path()).unwrap().count(), 1);
    }

    #[test]
    fn a_corrupt_or_old_format_file_is_no_reading() {
        let d = tempfile::tempdir().unwrap();
        fs::write(d.path().join("usage.json"), "{not json").unwrap();
        assert!(Usage::open(d.path()).current().is_none());
        fs::write(
            d.path().join("usage.json"),
            r#"{"personal":{"windows":{},"read_at":"2026-01-01T00:00:00Z"}}"#,
        )
        .unwrap();
        assert!(Usage::open(d.path()).current().is_none());
    }
}
