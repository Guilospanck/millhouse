//! The guided setup's memory: which steps passed, failed or were skipped, kept in
//! `<home>/setup-state.json` (mode 0600), and the quick check that reads it.

use crate::config::{CONFIG_FILE, Config, OSH_TOKEN_FILE, OshConfig};
use crate::programs::Places;
use crate::setup::{Check, CheckState, render, token_file_good, write_secret_file};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use time::OffsetDateTime;

pub const SETUP_STATE_FILE: &str = "setup-state.json";
/// Held while the state file is changed.
const SETUP_STATE_LOCK: &str = "setup-state.lock";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StepId {
    OshSandboxes,
    OshMcp,
    Attachments,
    /// The `claude` program on this computer (`claude setup-token` makes the agents' token).
    ClaudeCode,
    ClaudeAgents,
    MillhouseServer,
    ConnectClaude,
    /// Talking to the terminal app.
    Voice,
}

impl StepId {
    pub const REQUIRED: [StepId; 6] = [
        StepId::OshSandboxes,
        StepId::OshMcp,
        StepId::Attachments,
        StepId::ClaudeCode,
        StepId::ClaudeAgents,
        StepId::MillhouseServer,
    ];
    pub const OPTIONAL: [StepId; 2] = [StepId::ConnectClaude, StepId::Voice];
    pub const ALL: [StepId; 8] = [
        StepId::OshSandboxes,
        StepId::OshMcp,
        StepId::Attachments,
        StepId::ClaudeCode,
        StepId::ClaudeAgents,
        StepId::MillhouseServer,
        StepId::ConnectClaude,
        StepId::Voice,
    ];

    pub fn name(self) -> &'static str {
        match self {
            StepId::OshSandboxes => "osh sandboxes",
            StepId::OshMcp => "osh MCP server",
            StepId::Attachments => "attachments folder",
            StepId::ClaudeCode => "Claude Code",
            StepId::ClaudeAgents => "Claude for agents",
            StepId::MillhouseServer => "millhouse server",
            StepId::ConnectClaude => "connect your Claude",
            StepId::Voice => "voice control",
        }
    }

    pub fn required(self) -> bool {
        !Self::OPTIONAL.contains(&self)
    }

    /// 1 to 6 for the required steps, `None` for the optional ones.
    pub fn number(self) -> Option<usize> {
        Self::REQUIRED
            .iter()
            .position(|s| *s == self)
            .map(|i| i + 1)
    }
}

/// A command a step ran, and a note on what it did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ran {
    pub cmd: String,
    pub note: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "result", rename_all = "snake_case")]
pub enum StepResult {
    Passed {
        #[serde(with = "time::serde::rfc3339")]
        at: OffsetDateTime,
    },
    Failed {
        #[serde(with = "time::serde::rfc3339")]
        at: OffsetDateTime,
        error: String,
        #[serde(default)]
        ran: Vec<Ran>,
    },
    Skipped {
        #[serde(with = "time::serde::rfc3339")]
        at: OffsetDateTime,
    },
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SetupState {
    #[serde(default)]
    pub steps: BTreeMap<StepId, StepResult>,
}

impl SetupState {
    /// A missing, unreadable or unparsable file is an empty state. A step or result this
    /// version does not know (a newer one wrote it) is left out, not the whole file.
    pub fn load(home: &Path) -> SetupState {
        std::fs::read_to_string(home.join(SETUP_STATE_FILE))
            .ok()
            .and_then(|t| parse(&t))
            .unwrap_or_default()
    }

    pub fn save(&self, home: &Path) -> io::Result<()> {
        let text = serde_json::to_string_pretty(self).map_err(io::Error::other)?;
        write_secret_file(&home.join(SETUP_STATE_FILE), &text)
    }

    pub fn passed(&self, s: StepId) -> bool {
        matches!(self.steps.get(&s), Some(StepResult::Passed { .. }))
    }
}

/// The state in `text`, keeping each step this version reads; `None` when `text` is not a
/// state file at all (not JSON, or `steps` is not an object).
fn parse(text: &str) -> Option<SetupState> {
    let v: serde_json::Value = serde_json::from_str(text).ok()?;
    let steps = match v.as_object()?.get("steps") {
        None => return Some(SetupState::default()),
        Some(s) => s.as_object()?,
    };
    let steps = steps
        .iter()
        .filter_map(|(k, v)| {
            let id = serde_json::from_value(serde_json::Value::String(k.clone())).ok()?;
            let r = serde_json::from_value(v.clone()).ok()?;
            Some((id, r))
        })
        .collect();
    Some(SetupState { steps })
}

/// The lock that keeps two processes (the setup and the server it started, say) from
/// changing the state file at once; held until the file is dropped.
fn lock_state(home: &Path) -> io::Result<std::fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    use std::os::unix::io::AsRawFd;
    let f = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .mode(0o600)
        .open(home.join(SETUP_STATE_LOCK))?;
    loop {
        // SAFETY: flock on a file this function owns; released when it is closed.
        if unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX) } == 0 {
            return Ok(f);
        }
        let e = io::Error::last_os_error();
        if e.kind() != io::ErrorKind::Interrupted {
            return Err(e);
        }
    }
}

/// The state file for a change: a file that is there but is no state file is moved aside
/// (to `setup-state.json.unreadable-<unix time>`, returned) instead of being overwritten.
fn load_for_change(home: &Path) -> io::Result<(SetupState, Option<PathBuf>)> {
    let path = home.join(SETUP_STATE_FILE);
    let text = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok((SetupState::default(), None)),
        Err(e) => return Err(e),
    };
    if let Some(s) = parse(&text) {
        return Ok((s, None));
    }
    let secs = OffsetDateTime::now_utc().unix_timestamp();
    let aside = home.join(format!("{SETUP_STATE_FILE}.unreadable-{secs}"));
    std::fs::rename(&path, &aside)?;
    Ok((SetupState::default(), Some(aside)))
}

/// What to say about a state file [`record`] moved aside.
pub fn moved_aside_text(aside: &Path) -> String {
    format!(
        "{SETUP_STATE_FILE} could not be read; it was kept as {} and setup starts over",
        aside.file_name().unwrap_or_default().to_string_lossy()
    )
}

/// Load, set the step (or remove it on `None`), save, under the state file's lock. Gives
/// where an unreadable state file was moved, when it was (see [`moved_aside_text`]).
pub fn record(
    home: &Path,
    step: StepId,
    result: Option<StepResult>,
) -> io::Result<Option<PathBuf>> {
    let _lock = lock_state(home)?;
    let (mut state, aside) = load_for_change(home)?;
    match result {
        Some(r) => state.steps.insert(step, r),
        None => state.steps.remove(&step),
    };
    state.save(home)?;
    Ok(aside)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Need {
    /// The steps before the millhouse server.
    BeforeServer,
    All,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Missing {
    pub step: StepId,
    pub why: String,
}

/// The first required step that is not done, from the state file alone. Runs no program:
/// it only looks `osh` up in `places` and reads the files named here.
///
/// The Claude Code step is not checked: only the setup needs `claude` (for
/// `claude setup-token`), and a home set up before that step existed has no record of it.
pub fn quick_check(home: &Path, need: Need, places: &Places) -> Option<Missing> {
    let osh = if home.join(CONFIG_FILE).exists() {
        Config::load(home).map(|c| c.osh).unwrap_or_default()
    } else {
        OshConfig::default()
    };
    let token_path = if osh.token_file.as_os_str().is_empty() {
        home.join(OSH_TOKEN_FILE)
    } else {
        home.join(&osh.token_file)
    };
    if places.find(&osh.program).is_none() {
        return Some(Missing {
            step: StepId::OshSandboxes,
            why: "osh is not installed".into(),
        });
    }
    let state = SetupState::load(home);
    let count = match need {
        Need::BeforeServer => StepId::MillhouseServer.number().unwrap_or(1) - 1,
        Need::All => StepId::REQUIRED.len(),
    };
    for step in &StepId::REQUIRED[..count] {
        if *step == StepId::ClaudeCode {
            continue;
        }
        if !state.passed(*step) {
            let why = match state.steps.get(step) {
                Some(StepResult::Failed { error, .. }) => {
                    format!("failed last time: {}", error.lines().next().unwrap_or(""))
                }
                _ => "not done yet".to_string(),
            };
            return Some(Missing { step: *step, why });
        }
        if *step == StepId::OshMcp && !token_file_good(&token_path) {
            return Some(Missing {
                step: StepId::OshMcp,
                why: "osh-token is missing or not mode 600".into(),
            });
        }
    }
    None
}

pub fn not_finished_text(m: &Missing) -> String {
    format!(
        "setup isn't finished: {} ({})\nrun: millhouse setup (in a terminal: it installs what is missing and asks first)",
        m.step.name(),
        m.why
    )
}

/// [`not_finished_text`] in one line with the fix that needs no terminal, for a server
/// start another computer runs over ssh (its board shows the first line). A home from
/// before the guided setup has no state file yet; `setup --yes` records its steps.
pub fn not_finished_line(m: &Missing) -> String {
    format!(
        "setup isn't finished: {} ({}); run: millhouse setup --yes",
        m.step.name(),
        m.why
    )
}

pub fn finish_question(m: &Missing) -> String {
    format!(
        "Setup isn't finished: {}. Finish it now? [Y/n] ",
        m.step.name()
    )
}

fn step_of(check: &str) -> Option<StepId> {
    match check {
        "osh_install" | "osh_version" | "osh_setup" => Some(StepId::OshSandboxes),
        "claude_code" => Some(StepId::ClaudeCode),
        "osh_server" | "osh_server_age" | "osh_token" => Some(StepId::OshMcp),
        "shares" => Some(StepId::Attachments),
        "provider" => Some(StepId::ClaudeAgents),
        _ => None,
    }
}

/// Record what `millhouse setup`'s checks say about the steps they cover. A step none of
/// whose checks are present is left alone. Gives where an unreadable state file was moved,
/// as [`record`] does.
pub fn record_checks(
    home: &Path,
    checks: &[Check],
    now: OffsetDateTime,
) -> io::Result<Option<PathBuf>> {
    let _lock = lock_state(home)?;
    let (mut state, aside) = load_for_change(home)?;
    let mut touched = false;
    for step in StepId::ALL {
        let mut mine = checks.iter().filter(|c| step_of(c.name) == Some(step));
        let Some(first) = mine.next() else { continue };
        let bad = std::iter::once(first)
            .chain(mine)
            .find(|c| !matches!(c.state, CheckState::Ok | CheckState::Fixed));
        let result = match bad {
            Some(c) => StepResult::Failed {
                at: now,
                error: render(std::slice::from_ref(c)).trim().to_string(),
                ran: vec![],
            },
            None => StepResult::Passed { at: now },
        };
        state.steps.insert(step, result);
        touched = true;
    }
    if touched {
        state.save(home)?;
    }
    Ok(aside)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::setup::{Check, CheckState};
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;

    fn at() -> OffsetDateTime {
        OffsetDateTime::from_unix_timestamp(1_800_000_000).unwrap()
    }

    fn passed() -> StepResult {
        StepResult::Passed { at: at() }
    }

    fn good_token(h: &Path) {
        crate::setup::write_secret_file(&h.join(OSH_TOKEN_FILE), "tok\n").unwrap();
    }

    /// A folder holding an executable `osh` script; returns the folder.
    fn path_with_osh(dir: &Path, body: &str) -> PathBuf {
        let bin = dir.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let p = bin.join("osh");
        std::fs::write(&p, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        bin
    }

    /// `dir` as the whole PATH, no fallback folders.
    fn on(dir: &Path) -> Places {
        Places {
            path: Some(dir.as_os_str().to_owned()),
            fallbacks: vec![],
        }
    }

    fn state_with(steps: &[StepId]) -> SetupState {
        SetupState {
            steps: steps.iter().map(|s| (*s, passed())).collect(),
        }
    }

    fn chk(name: &'static str, state: CheckState, fix: &str) -> Check {
        Check {
            name,
            state,
            fix: fix.into(),
        }
    }

    #[test]
    fn state_round_trips_and_is_0600() {
        let d = tempfile::tempdir().unwrap();
        let mut s = state_with(&[StepId::OshSandboxes]);
        s.steps.insert(
            StepId::ClaudeAgents,
            StepResult::Failed {
                at: at(),
                error: "boom".into(),
                ran: vec![Ran {
                    cmd: "osh x".into(),
                    note: "n".into(),
                }],
            },
        );
        s.steps
            .insert(StepId::ConnectClaude, StepResult::Skipped { at: at() });
        s.save(d.path()).unwrap();
        assert_eq!(SetupState::load(d.path()), s);
        let mode = std::fs::metadata(d.path().join(SETUP_STATE_FILE))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    #[test]
    fn a_corrupt_state_file_reads_as_empty() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join(SETUP_STATE_FILE), "not json").unwrap();
        assert_eq!(SetupState::load(d.path()), SetupState::default());
    }

    #[test]
    fn steps_and_results_this_version_does_not_know_are_left_out() {
        let d = tempfile::tempdir().unwrap();
        let at = "2026-12-12T00:00:00Z";
        std::fs::write(
            d.path().join(SETUP_STATE_FILE),
            format!(
                r#"{{"steps":{{"osh_sandboxes":{{"result":"passed","at":"{at}"}},
                "a_newer_step":{{"result":"passed","at":"{at}"}},
                "osh_mcp":{{"result":"maybe_later","at":"{at}"}}}},"more":1}}"#
            ),
        )
        .unwrap();
        let s = SetupState::load(d.path());
        assert_eq!(s.steps.len(), 1, "{s:?}");
        assert!(s.passed(StepId::OshSandboxes));
    }

    #[test]
    fn record_moves_an_unreadable_file_aside_instead_of_overwriting_it() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join(SETUP_STATE_FILE);
        std::fs::write(&path, "{ half a file").unwrap();
        let aside = record(d.path(), StepId::MillhouseServer, Some(passed()))
            .unwrap()
            .expect("moved aside");
        assert_eq!(std::fs::read_to_string(&aside).unwrap(), "{ half a file");
        let name = aside.file_name().unwrap().to_string_lossy().into_owned();
        assert!(name.starts_with("setup-state.json.unreadable-"), "{name}");
        assert!(moved_aside_text(&aside).contains(&name));
        let s = SetupState::load(d.path());
        assert_eq!(s.steps.len(), 1);
        assert!(s.passed(StepId::MillhouseServer));
        // A readable file is changed in place, nothing moved.
        assert_eq!(
            record(d.path(), StepId::OshMcp, Some(passed())).unwrap(),
            None
        );
        // record_checks does the same.
        std::fs::write(&path, "[]").unwrap();
        let checks = [chk("shares", CheckState::Ok, "")];
        assert!(record_checks(d.path(), &checks, at()).unwrap().is_some());
        assert!(SetupState::load(d.path()).passed(StepId::Attachments));
    }

    #[test]
    fn records_from_two_writers_at_once_are_all_kept() {
        let d = tempfile::tempdir().unwrap();
        let home = d.path().to_path_buf();
        let writers: Vec<_> = [StepId::OshSandboxes, StepId::MillhouseServer]
            .into_iter()
            .map(|step| {
                let home = home.clone();
                std::thread::spawn(move || {
                    for _ in 0..50 {
                        record(&home, step, None).unwrap();
                        record(&home, step, Some(passed())).unwrap();
                    }
                })
            })
            .collect();
        for w in writers {
            w.join().unwrap();
        }
        let s = SetupState::load(&home);
        assert!(s.passed(StepId::OshSandboxes), "{s:?}");
        assert!(s.passed(StepId::MillhouseServer), "{s:?}");
    }

    #[test]
    fn record_none_removes_the_step() {
        let d = tempfile::tempdir().unwrap();
        record(d.path(), StepId::OshMcp, Some(passed())).unwrap();
        assert!(SetupState::load(d.path()).passed(StepId::OshMcp));
        record(d.path(), StepId::OshMcp, None).unwrap();
        assert!(!SetupState::load(d.path()).passed(StepId::OshMcp));
    }

    #[test]
    fn quick_check_needs_osh_on_the_path() {
        let d = tempfile::tempdir().unwrap();
        let h = d.path();
        state_with(&StepId::REQUIRED).save(h).unwrap();
        good_token(h);
        let empty = d.path().join("empty");
        std::fs::create_dir_all(&empty).unwrap();
        assert_eq!(
            quick_check(h, Need::All, &on(&empty)),
            Some(Missing {
                step: StepId::OshSandboxes,
                why: "osh is not installed".into()
            })
        );
    }

    #[test]
    fn quick_check_names_the_first_step_not_passed() {
        let d = tempfile::tempdir().unwrap();
        let h = d.path();
        let bin = path_with_osh(h, "exit 0");
        state_with(&[StepId::OshSandboxes, StepId::OshMcp])
            .save(h)
            .unwrap();
        good_token(h);
        assert_eq!(
            quick_check(h, Need::All, &on(&bin)),
            Some(Missing {
                step: StepId::Attachments,
                why: "not done yet".into()
            })
        );
    }

    #[test]
    fn quick_check_says_what_failed_last_time() {
        let d = tempfile::tempdir().unwrap();
        let h = d.path();
        let bin = path_with_osh(h, "exit 0");
        let mut s = state_with(&[StepId::OshSandboxes]);
        s.steps.insert(
            StepId::OshMcp,
            StepResult::Failed {
                at: at(),
                error: "a\nb".into(),
                ran: vec![],
            },
        );
        s.save(h).unwrap();
        assert_eq!(
            quick_check(h, Need::All, &on(&bin)),
            Some(Missing {
                step: StepId::OshMcp,
                why: "failed last time: a".into()
            })
        );
    }

    #[test]
    fn quick_check_before_server_ignores_the_server_step() {
        let d = tempfile::tempdir().unwrap();
        let h = d.path();
        let bin = path_with_osh(h, "exit 0");
        state_with(&[
            StepId::OshSandboxes,
            StepId::OshMcp,
            StepId::Attachments,
            StepId::ClaudeAgents,
        ])
        .save(h)
        .unwrap();
        good_token(h);
        let p = on(&bin);
        assert_eq!(quick_check(h, Need::BeforeServer, &p), None);
        assert_eq!(
            quick_check(h, Need::All, &p).map(|m| m.step),
            Some(StepId::MillhouseServer)
        );
    }

    #[test]
    fn quick_check_wants_a_good_osh_token() {
        let d = tempfile::tempdir().unwrap();
        let h = d.path();
        let bin = path_with_osh(h, "exit 0");
        state_with(&StepId::REQUIRED).save(h).unwrap();
        let t = h.join(OSH_TOKEN_FILE);
        std::fs::write(&t, "tok\n").unwrap();
        std::fs::set_permissions(&t, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(
            quick_check(h, Need::All, &on(&bin)),
            Some(Missing {
                step: StepId::OshMcp,
                why: "osh-token is missing or not mode 600".into()
            })
        );
    }

    #[test]
    fn quick_check_finds_osh_in_a_fallback_folder() {
        let d = tempfile::tempdir().unwrap();
        let h = d.path();
        let bin = path_with_osh(h, "exit 0");
        state_with(&StepId::REQUIRED).save(h).unwrap();
        good_token(h);
        let empty = h.join("empty");
        std::fs::create_dir_all(&empty).unwrap();
        let places = Places {
            path: Some(empty.into_os_string()),
            fallbacks: vec![bin],
        };
        assert_eq!(quick_check(h, Need::All, &places), None);
    }

    #[test]
    fn quick_check_does_not_need_the_claude_code_step() {
        // a home set up before the step existed has no record of it
        let d = tempfile::tempdir().unwrap();
        let h = d.path();
        let bin = path_with_osh(h, "exit 0");
        let steps: Vec<StepId> = StepId::REQUIRED
            .into_iter()
            .filter(|s| *s != StepId::ClaudeCode)
            .collect();
        state_with(&steps).save(h).unwrap();
        good_token(h);
        assert_eq!(quick_check(h, Need::All, &on(&bin)), None);
    }

    #[test]
    fn quick_check_runs_no_program() {
        let d = tempfile::tempdir().unwrap();
        let h = d.path();
        let marker = h.join("ran");
        let bin = path_with_osh(h, &format!("touch {}", marker.display()));
        state_with(&StepId::REQUIRED).save(h).unwrap();
        good_token(h);
        assert_eq!(quick_check(h, Need::All, &on(&bin)), None);
        assert!(!marker.exists());
    }

    #[test]
    fn texts_are_exact() {
        let m = Missing {
            step: StepId::OshMcp,
            why: "not done yet".into(),
        };
        assert_eq!(
            not_finished_text(&m),
            "setup isn't finished: osh MCP server (not done yet)\nrun: millhouse setup (in a terminal: it installs what is missing and asks first)"
        );
        assert_eq!(
            finish_question(&m),
            "Setup isn't finished: osh MCP server. Finish it now? [Y/n] "
        );
    }

    #[test]
    fn record_checks_maps_todays_checks_to_steps() {
        let d = tempfile::tempdir().unwrap();
        let h = d.path();
        let checks = vec![
            chk("osh_setup", CheckState::Ok, ""),
            chk("osh_server", CheckState::Fixed, ""),
            chk("osh_token", CheckState::Ok, ""),
            chk("repo_secret", CheckState::NeedsYou, "set it"),
            chk("provider", CheckState::NeedsYou, "<fix>"),
            chk("image", CheckState::Ok, ""),
            chk("shares", CheckState::Fixed, ""),
        ];
        record_checks(h, &checks, at()).unwrap();
        let s = SetupState::load(h);
        assert!(s.passed(StepId::OshSandboxes));
        assert!(s.passed(StepId::OshMcp));
        assert!(s.passed(StepId::Attachments));
        match &s.steps[&StepId::ClaudeAgents] {
            StepResult::Failed { error, .. } => assert_eq!(error, "provider: you: <fix>"),
            other => panic!("{other:?}"),
        }
        assert!(!s.steps.contains_key(&StepId::MillhouseServer));
        assert!(!s.steps.contains_key(&StepId::ConnectClaude));
        assert_eq!(s.steps.len(), 4);
    }

    #[test]
    fn record_checks_leaves_steps_it_did_not_reach() {
        let d = tempfile::tempdir().unwrap();
        let h = d.path();
        record(h, StepId::OshMcp, Some(passed())).unwrap();
        let checks = vec![chk("osh_setup", CheckState::Failed("nope".into()), "")];
        record_checks(h, &checks, at()).unwrap();
        let s = SetupState::load(h);
        assert!(matches!(
            s.steps[&StepId::OshSandboxes],
            StepResult::Failed { .. }
        ));
        assert!(s.passed(StepId::OshMcp));
    }
}
