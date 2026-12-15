//! The check a computer goes through before it is saved: ssh logs in with a key, the
//! `millhouse` program is there, and it has a token (it ran `millhouse serve` once).
//! Whether its server runs now is told too, but does not fail the check: the board can
//! be opened once it is started.
//!
//! The token is fetched to see that it exists and then dropped; no text here holds it.

use super::{CALL_LIMIT, Computer, Outcome, Runner, fetch_token, outcome_text};
use serde::Serialize;
use serde_json::Value;
use std::time::Duration;

/// One line of the check: what was tried, whether it worked (`None`: not tried, because an
/// earlier step failed), and what to show.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Step {
    pub what: &'static str,
    pub ok: Option<bool>,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Check {
    /// ssh, millhouse and the token all worked.
    pub ok: bool,
    pub steps: Vec<Step>,
    /// What to do on that computer, when something is missing.
    pub advice: Option<String>,
}

impl Check {
    /// The check as plain lines, for the command line and the terminal app.
    pub fn lines(&self) -> Vec<String> {
        let mut out: Vec<String> = self
            .steps
            .iter()
            .map(|s| {
                let mark = match s.ok {
                    Some(true) => "ok  ",
                    Some(false) => "FAIL",
                    None => "--  ",
                };
                format!("{mark} {:<9} {}", s.what, s.text)
            })
            .collect();
        if let Some(a) = &self.advice {
            out.push(String::new());
            out.push(a.clone());
        }
        out
    }
}

/// Text from another computer, safe to show: one line, no control characters.
fn clean(s: &str) -> String {
    s.chars()
        .filter(|c| !c.is_control())
        .collect::<String>()
        .trim()
        .to_string()
}

/// Run the check on `c` (a computer with an ssh target) with `runner`, each call limited
/// to `limit`.
pub async fn check_with(c: &Computer, runner: &Runner, limit: Duration) -> Check {
    let target = c.ssh.as_deref().unwrap_or_default();
    let mut steps = vec![
        Step {
            what: "ssh",
            ok: None,
            text: format!("log in to {target} with a key"),
        },
        Step {
            what: "millhouse",
            ok: None,
            text: format!("find `{}` there", c.millhouse),
        },
        Step {
            what: "token",
            ok: None,
            text: "its server token".into(),
        },
        Step {
            what: "server",
            ok: None,
            text: "its server is running".into(),
        },
    ];
    let fail = |mut steps: Vec<Step>, i: usize, text: String, advice: String| {
        steps[i].ok = Some(false);
        steps[i].text = clean(&text);
        Check {
            ok: false,
            steps,
            advice: Some(advice),
        }
    };

    // 1. ssh alone, so a missing millhouse is not taken for a missing host.
    match runner.run("true", &[], limit).await {
        Outcome::Ok { .. } => {
            steps[0].ok = Some(true);
            steps[0].text = format!("logged in to {target}");
        }
        Outcome::NeedsKey => {
            return fail(
                steps,
                0,
                "ssh needs a key".into(),
                format!(
                    "ssh could not log in to {target} without a password. Set up key login \
                     (for example `ssh-copy-id {target}`, and add the key to your ssh agent), \
                     then check that `ssh {target} true` works without asking anything."
                ),
            );
        }
        o => {
            let why = outcome_text(&o, "ssh");
            return fail(
                steps,
                0,
                format!("could not reach {target}: {why}"),
                format!(
                    "Check that {target} is on, that its Remote Login (sshd) is on, and \
                     that `ssh {target}` works from this computer."
                ),
            );
        }
    }

    // 2. millhouse there, and its server's state.
    let status = runner
        .run(
            &c.millhouse,
            &[
                "mcp", "status", "--json", "--claude", &c.claude, "--osh", &c.osh,
            ],
            limit,
        )
        .await;
    let server = match status {
        Outcome::Ok { stdout } => serde_json::from_str::<Value>(stdout.trim()).ok().map(|v| {
            (
                v["server"]["running"].as_bool(),
                v["server"]["port"].as_u64(),
            )
        }),
        Outcome::NoProgram => {
            return fail(
                steps,
                1,
                format!("`{}` was not found there", c.millhouse),
                format!(
                    "Install millhouse on {name}, or give the full path of its `millhouse` \
                     program (ssh runs a non-login shell there, so its PATH can be shorter \
                     than in a terminal; `command -v millhouse` in a terminal on {name} \
                     prints the path).",
                    name = c.name
                ),
            );
        }
        o => {
            return fail(
                steps,
                1,
                format!(
                    "`{}` did not run: {}",
                    c.millhouse,
                    outcome_text(&o, "millhouse")
                ),
                format!(
                    "Check that `{} mcp status` works on {}.",
                    c.millhouse, c.name
                ),
            );
        }
    };
    steps[1].ok = Some(true);
    steps[1].text = format!("found `{}`", c.millhouse);

    // 3. the token: fetched to see that it is there, then dropped.
    match fetch_token(runner, c).await {
        Ok(token) => {
            drop(token);
            steps[2].ok = Some(true);
            steps[2].text = "it has a server token".into();
        }
        Err(e) => {
            return fail(
                steps,
                2,
                format!("no server token: {e}"),
                format!(
                    "Run `millhouse serve` on {} once: it creates the token. Then add the \
                     computer again.",
                    c.name
                ),
            );
        }
    }

    // 4. the server: told, not required.
    let mut advice = None;
    match server {
        Some((Some(true), port)) => {
            steps[3].ok = Some(true);
            steps[3].text = match port {
                Some(p) => format!("its server is running (port {p})"),
                None => "its server is running".into(),
            };
        }
        Some((Some(false), _)) => {
            steps[3].ok = Some(false);
            steps[3].text = "its server is not running".into();
            advice = Some(format!(
                "Start it on {} with `millhouse serve --detach` before you open its board.",
                c.name
            ));
        }
        _ => {
            steps[3].text = "its server's state is unknown".into();
        }
    }
    Check {
        ok: true,
        steps,
        advice,
    }
}

/// What adding a computer comes to: the saved entry (or the one that was checked), the
/// check, and whether it was saved. The server's `POST /api/computers`, the terminal app's
/// form and `millhouse computers add` all come here. `ssh_program` stands in for `ssh`
/// (tests point it at a fake). A bad field or a file that cannot be changed is an error
/// text; a failed check is not an error: it is saved only with `anyway`.
pub async fn check_and_add(
    home: &std::path::Path,
    n: &super::file::NewComputer,
    anyway: bool,
    ssh_program: &str,
) -> Result<(Computer, Check, bool), String> {
    let existing = super::load(home)?;
    let c = n.validate(&existing)?;
    let runner = Runner::for_computer(&c).with_ssh_program(ssh_program);
    let check = check_with(&c, &runner, CALL_LIMIT).await;
    if !check.ok && !anyway {
        return Ok((c, check, false));
    }
    let (home, n) = (home.to_path_buf(), n.clone());
    let saved = tokio::task::spawn_blocking(move || super::file::add(&home, &n))
        .await
        .map_err(|_| "the save failed".to_string())??;
    Ok((saved, check, true))
}

/// [`check_with`] over the real `ssh`.
pub async fn check(c: &Computer) -> Check {
    check_with(c, &Runner::for_computer(c), CALL_LIMIT).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_mark_each_step() {
        let c = Check {
            ok: false,
            steps: vec![
                Step {
                    what: "ssh",
                    ok: Some(true),
                    text: "logged in".into(),
                },
                Step {
                    what: "millhouse",
                    ok: Some(false),
                    text: "not found".into(),
                },
                Step {
                    what: "token",
                    ok: None,
                    text: "t".into(),
                },
            ],
            advice: Some("install it".into()),
        };
        let l = c.lines();
        assert!(l[0].starts_with("ok   ssh"), "{l:?}");
        assert!(l[1].starts_with("FAIL millhouse"), "{l:?}");
        assert!(l[2].starts_with("--"), "{l:?}");
        assert_eq!(l.last().unwrap(), "install it");
    }

    #[test]
    fn clean_drops_control_characters() {
        assert_eq!(clean("a\u{1b}[31mb\n"), "a[31mb");
    }
}
