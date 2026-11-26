//! Install the owner's agent setup into a sandbox by running
//! `osh sync-agents --apply <sandbox> --agent claude-code` on the host, and turn its JSON
//! report into a ticket-comment text.
use crate::exec;
use serde::Deserialize;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// osh's working directory under the millhouse home; millhouse puts nothing in it.
pub const WORK_DIR: &str = "osh-sync-cwd";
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
    /// osh's secret scan: `clean`, `flagged`, `skipped` (gitleaks is not installed), or empty
    /// when osh gave none.
    pub scan: String,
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
            scan: String::new(),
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
    #[serde(default)]
    scan: String,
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
        scan: raw.scan,
    }
}

/// The comment text for a report, or `None` when there is nothing to tell the owner.
pub fn notice(r: &SyncReport) -> Option<String> {
    const HEAD: &str = "runner: agent setup: ";
    // osh reports `skipped` before it scans too, so only an apply that uploaded tells.
    let uploaded = match r.status {
        SyncStatus::Applied => true,
        SyncStatus::Failed => r.failed_step.as_ref().is_some_and(|(i, _, _)| *i > 0),
        _ => false,
    };
    let unscanned = (uploaded && r.scan == "skipped").then(|| {
        format!(
            "{HEAD}gitleaks is not installed on the server's machine, so the uploads were not \
             scanned for secrets."
        )
    });
    let body = match r.status {
        SyncStatus::Nothing => return None,
        SyncStatus::Applied if r.skipped.is_empty() => return unscanned,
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
    let text = format!("{HEAD}{body}");
    Some(match unscanned {
        Some(line) => format!("{text}\n{line}"),
        None => text,
    })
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
    /// osh's working directory: an empty folder, so nothing of the folder the server was
    /// started in (osh reads the Claude memory of its working directory) reaches a sandbox.
    work_dir: PathBuf,
    locks: Arc<Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>>,
}

impl AgentSetup {
    /// `work_dir` is created when a sync needs it.
    pub fn new(program: PathBuf, limit: Duration, work_dir: PathBuf) -> AgentSetup {
        AgentSetup {
            program,
            limit,
            work_dir,
            locks: Arc::default(),
        }
    }

    /// Runs the sync for `sandbox`; two runs for one sandbox never overlap, even when the
    /// caller drops this future: the lock goes with osh's run, not with the caller.
    pub async fn sync(&self, sandbox: &str) -> SyncReport {
        let lock = self
            .locks
            .lock()
            .unwrap()
            .entry(sandbox.to_string())
            .or_default()
            .clone();
        let held = lock.lock_owned().await;
        let program = self.program.clone();
        let limit = self.limit;
        let work_dir = self.work_dir.clone();
        let name = sandbox.to_string();
        let ran = tokio::task::spawn_blocking(move || {
            let _held = held;
            if let Err(e) = std::fs::create_dir_all(&work_dir) {
                return SyncReport::failed(
                    &name,
                    format!("could not create {}: {e}", work_dir.display()),
                );
            }
            let args = [
                "sync-agents".to_string(),
                "--apply".into(),
                name.clone(),
                "--agent".into(),
                "claude-code".into(),
            ];
            match exec::run_limited_in(&program.to_string_lossy(), &args, limit, Some(&work_dir)) {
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
        let a = AgentSetup::new(
            "/nonexistent/osh-nope".into(),
            Duration::from_secs(5),
            std::env::temp_dir(),
        );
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
        let r = AgentSetup::new(p, Duration::from_secs(10), d.path().join("cwd"))
            .sync("s")
            .await;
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
        let r = AgentSetup::new(p, Duration::from_secs(1), d.path().join("cwd"))
            .sync("s")
            .await;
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
        let a = AgentSetup::new(p, Duration::from_secs(10), d.path().join("cwd"));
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

    /// Reports exactly as osh's `SyncApply::to_json` prints them, from its `apply_tests` setups
    /// (flagged skill; policy without github.com; failed plugin install; no gitleaks) at osh
    /// commit 384d228 (branch sync-agents-apply). Pasted verbatim: do not edit by hand.
    const OSH_APPLIED_SKIPPED: &str = r#"{"applied":["plugins:superpowers","context:CLAUDE.md"],"failed_step":null,"fixes":[],"missing":[],"sandbox":"sb","scan":"flagged","secret_fixes":[],"skipped":[{"id":"own-skills:own-one","reason":"secret-scan"}],"status":"applied","unfixed":[]}"#;
    const OSH_POLICY: &str = r#"{"applied":[],"failed_step":null,"fixes":["claude-marketplace"],"missing":[{"binary":"/usr/bin/git","host":"github.com"},{"binary":"/usr/local/bin/claude","host":"github.com"}],"sandbox":"sb","scan":"clean","secret_fixes":[],"skipped":[],"status":"policy","unfixed":[]}"#;
    const OSH_FAILED: &str = r#"{"applied":[],"failed_step":{"index":2,"label":"claude plugin install superpowers@official","status":"failed","tail":["fake failure"]},"fixes":[],"missing":[],"sandbox":"sb","scan":"clean","secret_fixes":[],"skipped":[],"status":"failed","unfixed":[]}"#;
    const OSH_SCAN_SKIPPED: &str = r#"{"applied":["plugins:superpowers","own-skills:own-one","context:CLAUDE.md"],"failed_step":null,"fixes":[],"missing":[],"sandbox":"sb","scan":"skipped","secret_fixes":[],"skipped":[],"status":"applied","unfixed":[]}"#;

    #[test]
    fn parses_what_osh_really_emits() {
        let r = parse_report("sb", Some(0), OSH_APPLIED_SKIPPED, "");
        assert_eq!(r.status, SyncStatus::Applied);
        assert_eq!(r.applied, ["plugins:superpowers", "context:CLAUDE.md"]);
        assert_eq!(
            r.skipped,
            [("own-skills:own-one".to_string(), "secret-scan".to_string())]
        );
        assert_eq!(r.scan, "flagged");
        assert_eq!(r.error, None);
        assert_eq!(
            notice(&r).unwrap(),
            "runner: agent setup: applied, but skipped own-skills:own-one (secret-scan)"
        );

        let r = parse_report("sb", Some(3), OSH_POLICY, "");
        assert_eq!(r.status, SyncStatus::Policy);
        assert_eq!(
            r.missing,
            [
                ("github.com".to_string(), "/usr/bin/git".to_string()),
                (
                    "github.com".to_string(),
                    "/usr/local/bin/claude".to_string()
                )
            ]
        );
        assert_eq!(r.fixes, ["claude-marketplace"]);
        assert_eq!(r.scan, "clean");

        let r = parse_report("sb", Some(1), OSH_FAILED, "");
        assert_eq!(r.status, SyncStatus::Failed);
        assert_eq!(
            r.failed_step,
            Some((
                2,
                "claude plugin install superpowers@official".into(),
                vec!["fake failure".into()]
            ))
        );
        assert_eq!(r.error, None);
        assert_eq!(
            notice(&r).unwrap(),
            "runner: agent setup: failed at step \"claude plugin install superpowers@official\": fake failure"
        );

        let r = parse_report("sb", Some(0), OSH_SCAN_SKIPPED, "");
        assert_eq!(r.status, SyncStatus::Applied);
        assert_eq!(r.applied.len(), 3);
        assert_eq!(r.scan, "skipped");
    }

    const NO_SCAN: &str = "runner: agent setup: gitleaks is not installed on the server's machine, so the uploads were not scanned for secrets.";

    #[test]
    fn notice_says_when_the_scan_was_skipped() {
        let r = parse_report("sb", Some(0), OSH_SCAN_SKIPPED, "");
        assert_eq!(notice(&r).as_deref(), Some(NO_SCAN));
        // Added to what the notice says otherwise.
        let mut r = parse_report("sb", Some(0), OSH_APPLIED_SKIPPED, "");
        r.scan = "skipped".into();
        let n = notice(&r).unwrap();
        assert_eq!(
            n,
            format!(
                "runner: agent setup: applied, but skipped own-skills:own-one (secret-scan)\n{NO_SCAN}"
            )
        );
        let mut r = parse_report("sb", Some(1), OSH_FAILED, "");
        r.scan = "skipped".into();
        assert!(notice(&r).unwrap().ends_with(&format!("\n{NO_SCAN}")));
        // Nothing was uploaded: osh reports `skipped` before it scans, so say nothing of it.
        for json in [
            r#"{"status":"no-sandbox","scan":"skipped"}"#,
            r#"{"status":"nothing","scan":"skipped"}"#,
            r#"{"status":"failed","scan":"skipped","failed_step":{"index":0,"label":"list sandboxes","tail":[]}}"#,
        ] {
            let r = parse_report("sb", Some(1), json, "");
            assert!(
                !notice(&r).unwrap_or_default().contains("gitleaks"),
                "{json}"
            );
        }
        // A clean or flagged scan adds nothing.
        let r = parse_report(
            "sb",
            Some(0),
            &OSH_SCAN_SKIPPED.replace("skipped", "clean"),
            "",
        );
        assert_eq!(notice(&r), None);
    }

    #[tokio::test]
    async fn osh_runs_in_an_empty_work_dir() {
        let d = tempfile::tempdir().unwrap();
        let out = d.path().join("pwd");
        let p = script(
            d.path(),
            &format!(
                "pwd -P > {}\nls -A >> {}\necho '{{\"status\":\"nothing\"}}'",
                out.display(),
                out.display()
            ),
        );
        // Missing at first: the sync creates it.
        let work = d.path().join("home/osh-sync-cwd");
        let r = AgentSetup::new(p, Duration::from_secs(10), work.clone())
            .sync("s")
            .await;
        assert_eq!(r.status, SyncStatus::Nothing, "{r:?}");
        let seen = std::fs::read_to_string(&out).unwrap();
        assert_eq!(
            seen,
            format!("{}\n", work.canonicalize().unwrap().display()),
            "osh ran elsewhere or the folder is not empty"
        );
    }

    #[tokio::test]
    async fn a_dropped_sync_keeps_the_lock_until_osh_ends() {
        let d = tempfile::tempdir().unwrap();
        let log = d.path().join("log");
        let p = script(
            d.path(),
            &format!(
                "echo start >> {0}\nsleep 0.5\necho end >> {0}\necho '{{\"status\":\"nothing\"}}'",
                log.display()
            ),
        );
        let a = AgentSetup::new(p, Duration::from_secs(10), d.path().join("cwd"));
        let first = tokio::spawn({
            let a = a.clone();
            async move { a.sync("a").await }
        });
        let since = std::time::Instant::now();
        while !std::fs::read_to_string(&log)
            .unwrap_or_default()
            .contains("start")
        {
            assert!(
                since.elapsed() < Duration::from_secs(5),
                "osh never started"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        // The caller goes away (a closed connection drops the handler future); osh runs on.
        first.abort();
        assert!(first.await.unwrap_err().is_cancelled());
        let r = a.sync("a").await;
        assert_eq!(r.status, SyncStatus::Nothing);
        assert_eq!(
            std::fs::read_to_string(&log).unwrap(),
            "start\nend\nstart\nend\n"
        );
    }

    #[test]
    fn notice_no_sandbox() {
        let r = parse_report("s", Some(4), r#"{"status":"no-sandbox"}"#, "");
        assert_eq!(notice(&r).unwrap(), "runner: agent setup: no sandbox yet");
    }
}
