//! Install the owner's agent setup into a sandbox by running
//! `osh sync-agents --apply <sandbox> --agent claude-code` on the host, and turn its JSON
//! report into a ticket-comment text.
use crate::exec;
use serde::Deserialize;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

const UPGRADE: &str = "osh does not support sync-agents --apply: upgrade osh";
/// How many tail lines of a failed step go into the notice.
const NOTICE_TAIL: usize = 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncStatus {
    Applied,
    Nothing,
    Policy,
    Failed,
    NoSandbox,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SyncReport {
    pub sandbox: String,
    pub status: SyncStatus,
    pub applied: Vec<String>,
    /// `(id, reason)`.
    pub skipped: Vec<(String, String)>,
    /// `(host, binary)`.
    pub missing: Vec<(String, String)>,
    pub fixes: Vec<String>,
    pub unfixed: Vec<(String, String)>,
    /// `(index, label, tail)`.
    pub failed_step: Option<(usize, String, Vec<String>)>,
    /// Millhouse's own failure: program missing, timeout, old osh, unreadable JSON.
    pub error: Option<String>,
}

impl SyncReport {
    fn failed(sandbox: &str, error: String) -> SyncReport {
        SyncReport {
            sandbox: sandbox.into(),
            status: SyncStatus::Failed,
            applied: vec![],
            skipped: vec![],
            missing: vec![],
            fixes: vec![],
            unfixed: vec![],
            failed_step: None,
            error: Some(error),
        }
    }
}

#[derive(Deserialize)]
struct Skipped {
    id: String,
    reason: String,
}
#[derive(Deserialize)]
struct Pair {
    host: String,
    binary: String,
}
#[derive(Deserialize)]
struct Step {
    index: usize,
    label: String,
    #[serde(default)]
    tail: Vec<String>,
}
#[derive(Deserialize)]
struct Raw {
    status: String,
    #[serde(default)]
    applied: Vec<String>,
    #[serde(default)]
    skipped: Vec<Skipped>,
    #[serde(default)]
    missing: Vec<Pair>,
    #[serde(default)]
    fixes: Vec<String>,
    #[serde(default)]
    unfixed: Vec<Pair>,
    #[serde(default)]
    failed_step: Option<Step>,
}

pub fn parse_report(sandbox: &str, code: Option<i32>, stdout: &str, stderr: &str) -> SyncReport {
    let raw: Option<Raw> = serde_json::from_str(stdout.trim()).ok();
    let Some(raw) = raw else {
        let err = if code == Some(2) || stderr.contains("usage:") {
            UPGRADE.to_string()
        } else {
            let e = stderr.trim();
            format!(
                "osh sync-agents gave no readable report (exit {}){}{}",
                code.map_or("none".into(), |c| c.to_string()),
                if e.is_empty() { "" } else { ": " },
                e
            )
        };
        return SyncReport::failed(sandbox, err);
    };
    let status = match raw.status.as_str() {
        "applied" => SyncStatus::Applied,
        "nothing" => SyncStatus::Nothing,
        "policy" => SyncStatus::Policy,
        "no-sandbox" => SyncStatus::NoSandbox,
        "failed" => SyncStatus::Failed,
        other => {
            return SyncReport::failed(sandbox, format!("osh reported unknown status {other:?}"));
        }
    };
    let pairs = |v: Vec<Pair>| v.into_iter().map(|p| (p.host, p.binary)).collect();
    SyncReport {
        sandbox: sandbox.into(),
        status,
        applied: raw.applied,
        skipped: raw.skipped.into_iter().map(|s| (s.id, s.reason)).collect(),
        missing: pairs(raw.missing),
        fixes: raw.fixes,
        unfixed: pairs(raw.unfixed),
        failed_step: raw.failed_step.map(|f| (f.index, f.label, f.tail)),
        error: None,
    }
}

/// The comment text for a report, or `None` when there is nothing to tell the owner.
pub fn notice(r: &SyncReport) -> Option<String> {
    const HEAD: &str = "runner: agent setup: ";
    let body = match r.status {
        SyncStatus::Nothing => return None,
        SyncStatus::Applied if r.skipped.is_empty() => return None,
        SyncStatus::Applied => format!("applied, but skipped {}", skipped_text(r)),
        SyncStatus::NoSandbox => "no sandbox yet".to_string(),
        SyncStatus::Policy => {
            let mut t = String::from("the sandbox policy does not allow what the setup needs.");
            if !r.missing.is_empty() {
                t += &format!(" Missing: {}.", pair_list(&r.missing));
            }
            if !r.unfixed.is_empty() {
                t += &format!(" No profile fixes: {}.", pair_list(&r.unfixed));
            }
            if !r.fixes.is_empty() {
                t += &format!(" Profiles that fix it: {}.", r.fixes.join(", "));
            }
            t +=
                " Attach a profile (K in osh's terminal app on this sandbox), then refresh with R.";
            t
        }
        SyncStatus::Failed => {
            if let Some(e) = &r.error {
                format!("failed: {e}")
            } else if let Some((_, label, tail)) = &r.failed_step {
                let from = tail.len().saturating_sub(NOTICE_TAIL);
                let mut t = format!("failed at step {label:?}");
                if !tail[from..].is_empty() {
                    t += &format!(": {}", tail[from..].join(" | "));
                }
                t
            } else {
                "failed".to_string()
            }
        }
    };
    Some(format!("{HEAD}{body}"))
}

fn pair_list(p: &[(String, String)]) -> String {
    p.iter()
        .map(|(h, b)| format!("{h} ({b})"))
        .collect::<Vec<_>>()
        .join(", ")
}

fn skipped_text(r: &SyncReport) -> String {
    r.skipped
        .iter()
        .map(|(id, why)| format!("{id} ({why})"))
        .collect::<Vec<_>>()
        .join(", ")
}

#[derive(Clone)]
pub struct AgentSetup {
    program: PathBuf,
    limit: Duration,
    locks: Arc<Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>>,
}

impl AgentSetup {
    pub fn new(program: PathBuf, limit: Duration) -> AgentSetup {
        AgentSetup {
            program,
            limit,
            locks: Arc::default(),
        }
    }

    /// Runs the sync for `sandbox`; two runs for one sandbox never overlap.
    pub async fn sync(&self, sandbox: &str) -> SyncReport {
        let lock = self
            .locks
            .lock()
            .unwrap()
            .entry(sandbox.to_string())
            .or_default()
            .clone();
        let _held = lock.lock().await;
        let program = self.program.clone();
        let limit = self.limit;
        let name = sandbox.to_string();
        let ran = tokio::task::spawn_blocking(move || {
            let args = [
                "sync-agents".to_string(),
                "--apply".into(),
                name.clone(),
                "--agent".into(),
                "claude-code".into(),
            ];
            match exec::run_limited(&program.to_string_lossy(), &args, limit) {
                Err(e) => {
                    SyncReport::failed(&name, format!("could not run {}: {e}", program.display()))
                }
                Ok(c) if c.timed_out => SyncReport::failed(
                    &name,
                    format!("osh sync-agents timed out after {} s", limit.as_secs()),
                ),
                Ok(c) => parse_report(&name, c.code, &c.stdout, &c.stderr),
            }
        })
        .await;
        ran.unwrap_or_else(|e| SyncReport::failed(sandbox, format!("sync task failed: {e}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn script(dir: &std::path::Path, body: &str) -> PathBuf {
        let p = dir.join("osh");
        std::fs::write(&p, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        p
    }

    const POLICY: &str = r#"{"sandbox":"s","status":"policy","applied":[],"skipped":[],
      "missing":[{"host":"api.anthropic.com","binary":"/usr/bin/claude"}],"fixes":["claude-code","github"],
      "secret_fixes":[],"unfixed":[],"failed_step":null,"scan":"clean"}"#;

    #[test]
    fn parse_report_applied() {
        let r = parse_report(
            "s",
            Some(0),
            r#"{"sandbox":"s","status":"applied","applied":["a","b"],"skipped":[{"id":"x","reason":"flagged"}],
            "missing":[],"fixes":[],"secret_fixes":[],"unfixed":[],"failed_step":null,"scan":"flagged"}"#,
            "",
        );
        assert_eq!(r.status, SyncStatus::Applied);
        assert_eq!(r.applied, ["a", "b"]);
        assert_eq!(r.skipped, [("x".to_string(), "flagged".to_string())]);
        assert_eq!(r.error, None);
    }

    #[test]
    fn parse_report_policy_lists_missing_and_fixes() {
        let r = parse_report("s", Some(3), POLICY, "");
        assert_eq!(r.status, SyncStatus::Policy);
        assert_eq!(
            r.missing,
            [(
                "api.anthropic.com".to_string(),
                "/usr/bin/claude".to_string()
            )]
        );
        assert_eq!(r.fixes, ["claude-code", "github"]);
    }

    #[test]
    fn parse_report_failed_step_keeps_tail() {
        let r = parse_report(
            "s",
            Some(1),
            r#"{"sandbox":"s","status":"failed","applied":[],"skipped":[],"missing":[],"fixes":[],
            "secret_fixes":[],"unfixed":[],"failed_step":{"index":0,"label":"secret scan","status":"error","tail":["l1","l2"]},"scan":"skipped"}"#,
            "",
        );
        assert_eq!(r.status, SyncStatus::Failed);
        assert_eq!(
            r.failed_step,
            Some((0, "secret scan".into(), vec!["l1".into(), "l2".into()]))
        );
        let n = notice(&r).unwrap();
        assert!(n.starts_with("runner: agent setup: "), "{n}");
        assert!(n.contains("secret scan") && n.contains("l2"), "{n}");
    }

    #[test]
    fn old_osh_says_upgrade() {
        let r = parse_report("s", Some(2), "", "usage: osh sync-agents ...");
        assert_eq!(r.status, SyncStatus::Failed);
        assert_eq!(
            r.error.as_deref(),
            Some("osh does not support sync-agents --apply: upgrade osh")
        );
    }

    #[test]
    fn unreadable_stdout_is_failed_with_error() {
        let r = parse_report("s", Some(1), "garbage", "boom");
        assert_eq!(r.status, SyncStatus::Failed);
        assert!(r.error.unwrap().contains("boom"));
    }

    #[tokio::test]
    async fn missing_program_is_failed() {
        let a = AgentSetup::new("/nonexistent/osh-nope".into(), Duration::from_secs(5));
        let r = a.sync("s").await;
        assert_eq!(r.status, SyncStatus::Failed);
        assert!(r.error.unwrap().contains("/nonexistent/osh-nope"));
    }

    #[tokio::test]
    async fn sync_runs_the_script_and_parses() {
        let d = tempfile::tempdir().unwrap();
        let p = script(
            d.path(),
            &format!("echo '{}'\nexit 3", POLICY.replace('\n', " ")),
        );
        let r = AgentSetup::new(p, Duration::from_secs(10)).sync("s").await;
        assert_eq!(r.status, SyncStatus::Policy);
    }

    #[tokio::test]
    async fn hang_is_killed_at_the_limit() {
        let d = tempfile::tempdir().unwrap();
        let marker = d.path().join("pid");
        let p = script(
            d.path(),
            &format!("echo $$ > {}\nexec sleep 60", marker.display()),
        );
        let start = std::time::Instant::now();
        let r = AgentSetup::new(p, Duration::from_secs(1)).sync("s").await;
        assert_eq!(r.status, SyncStatus::Failed);
        assert!(r.error.as_deref().unwrap().contains("timed out"), "{r:?}");
        assert!(start.elapsed() < Duration::from_secs(10));
        let pid = std::fs::read_to_string(&marker).unwrap().trim().to_string();
        let alive = std::process::Command::new("kill")
            .args(["-0", &pid])
            .status()
            .unwrap()
            .success();
        assert!(!alive, "process {pid} still alive");
    }

    #[tokio::test]
    async fn syncs_of_one_sandbox_serialise() {
        let d = tempfile::tempdir().unwrap();
        let log = d.path().join("log");
        let p = script(
            d.path(),
            &format!(
                "echo start >> {0}\nsleep 0.3\necho end >> {0}\necho '{{\"status\":\"nothing\"}}'",
                log.display()
            ),
        );
        let a = AgentSetup::new(p, Duration::from_secs(10));
        let (x, y) = tokio::join!(a.sync("a"), a.sync("a"));
        assert_eq!(x.status, SyncStatus::Nothing);
        assert_eq!(y.status, SyncStatus::Nothing);
        assert_eq!(
            std::fs::read_to_string(&log).unwrap(),
            "start\nend\nstart\nend\n"
        );
        // Different sandboxes may overlap.
        std::fs::remove_file(&log).unwrap();
        let _ = tokio::join!(a.sync("a"), a.sync("b"));
        assert_eq!(
            std::fs::read_to_string(&log).unwrap(),
            "start\nstart\nend\nend\n"
        );
    }

    #[test]
    fn notice_is_none_when_all_applied() {
        let mut r = parse_report("s", Some(0), r#"{"status":"applied","applied":["a"]}"#, "");
        assert_eq!(notice(&r), None);
        r.status = SyncStatus::Nothing;
        assert_eq!(notice(&r), None);
        r.status = SyncStatus::Applied;
        r.skipped = vec![("x".into(), "flagged".into())];
        let n = notice(&r).unwrap();
        assert!(
            n.starts_with("runner: agent setup: ") && n.contains("x (flagged)"),
            "{n}"
        );
    }

    #[test]
    fn notice_policy_names_hosts_and_fix_profiles() {
        let n = notice(&parse_report("s", Some(3), POLICY, "")).unwrap();
        assert!(n.starts_with("runner: agent setup: "), "{n}");
        assert!(n.contains("api.anthropic.com (/usr/bin/claude)"), "{n}");
        assert!(n.contains("claude-code, github"), "{n}");
        assert!(
            n.ends_with(
                "Attach a profile (K in osh's terminal app on this sandbox), then refresh with R."
            ),
            "{n}"
        );
    }

    #[test]
    fn notice_no_sandbox() {
        let r = parse_report("s", Some(4), r#"{"status":"no-sandbox"}"#, "");
        assert_eq!(notice(&r).unwrap(), "runner: agent setup: no sandbox yet");
    }
}
