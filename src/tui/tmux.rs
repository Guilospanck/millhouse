//! Live panes, the shell and the kept Claude session in tmux. Every command is built as an argument list and run
//! without a shell; the ticket id is checked first; nothing secret is passed on.

use crate::playbook::TicketFiles;
use crate::runner::sandbox_name;
use crate::ticket::Context;
use std::io;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// `openshell sandbox get` must answer within this.
const GET_LIMIT: Duration = Duration::from_secs(10);

/// A ticket id as the server writes it: `T-` and 1 to 10 digits.
pub fn ticket_id_ok(id: &str) -> bool {
    id.strip_prefix("T-")
        .is_some_and(|d| (1..=10).contains(&d.len()) && d.bytes().all(|b| b.is_ascii_digit()))
}

fn check(id: &str) -> Result<(), String> {
    if !ticket_id_ok(id) {
        return Err(format!("not a ticket id: {id}"));
    }
    if std::env::var_os("TMUX").is_none_or(|v| v.is_empty()) {
        return Err("needs tmux".into());
    }
    Ok(())
}

/// The argument list that splits the window: beside, or below when `narrow`. The caller
/// has checked `ticket`. A new pane gets the tmux server's environment, not ours, so a
/// `home` (our `MILLHOUSE_HOME`, a path and no secret) is passed with `-e` (tmux 3.0+).
pub fn split_argv(
    exe: &str,
    ticket: &str,
    agent: Option<usize>,
    narrow: bool,
    home: Option<&str>,
) -> Vec<String> {
    let mut v: Vec<String> = ["tmux", "split-window", if narrow { "-v" } else { "-h" }]
        .map(String::from)
        .to_vec();
    if let Some(h) = home {
        v.push("-e".into());
        v.push(format!("MILLHOUSE_HOME={h}"));
    }
    v.extend([exe, "follow", ticket].map(String::from));
    if let Some(n) = agent {
        v.push("--agent".into());
        v.push(n.to_string());
    }
    // the pane stays open after the feed ends, until a key: it shows why it ended
    v.push("--hold".into());
    v
}

/// The argument list that asks whether the project's sandbox exists.
pub fn get_argv(project: &str, context: Context) -> Vec<String> {
    [
        "openshell",
        "sandbox",
        "get",
        &sandbox_name(context, project),
    ]
    .map(String::from)
    .to_vec()
}

/// The argument list that opens a tmux window, named after the ticket, with a shell in
/// the project's sandbox, started in the ticket's worktree. The ticket is only ever an
/// argv element, never part of the `sh -c` text.
pub fn shell_argv(ticket: &str, project: &str, context: Context) -> Vec<String> {
    let worktree = TicketFiles::for_ticket(ticket).worktree();
    [
        "tmux",
        "new-window",
        "-n",
        ticket,
        "openshell",
        "sandbox",
        "exec",
        "-n",
        &sandbox_name(context, project),
        "--tty",
        "--workdir",
        &worktree,
        "--",
        "sh",
        "-c",
        "exec \"${SHELL:-sh}\" -l",
    ]
    .map(String::from)
    .to_vec()
}

/// A Claude session id as Claude Code writes it: letters, digits, `-` and `_`, not starting
/// with `-` (so it is never read as a flag), at most 128 characters.
pub fn session_id_ok(id: &str) -> bool {
    (1..=128).contains(&id.len())
        && !id.starts_with('-')
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// The argument list that splits the window (beside, or below when `narrow`) with an
/// interactive `claude --resume <session>` in the project's sandbox, started in the
/// ticket's worktree: the folder the runner's Claude steps start in, which Claude Code
/// files the session under. It runs without permission prompts as those steps do (the
/// sandbox is the boundary), and without the dialog that asks to accept that mode; the
/// credentials are the sandbox's own. The caller has checked
/// `ticket` and `session`.
pub fn claude_argv(
    ticket: &str,
    project: &str,
    context: Context,
    session: &str,
    narrow: bool,
) -> Vec<String> {
    let worktree = TicketFiles::for_ticket(ticket).worktree();
    [
        "tmux",
        "split-window",
        if narrow { "-v" } else { "-h" },
        "openshell",
        "sandbox",
        "exec",
        "-n",
        &sandbox_name(context, project),
        "--tty",
        "--workdir",
        &worktree,
        "--",
        "claude",
        "--resume",
        session,
        "--dangerously-skip-permissions",
        "--settings",
        SKIP_BYPASS_PROMPT,
    ]
    .map(String::from)
    .to_vec()
}

/// Settings for the interactive claude of `L`: no "accept bypass permissions mode?" dialog
/// first (the runner's `-p` calls never show it). The sandbox is the boundary, as for them.
const SKIP_BYPASS_PROMPT: &str = r#"{"skipDangerousModePermissionPrompt":true}"#;

/// Split the tmux window with the ticket's kept Claude session, resumed interactively.
pub fn claude(
    ticket: &str,
    project: &str,
    context: Context,
    session: &str,
    narrow: bool,
) -> Result<(), String> {
    if !session_id_ok(session) {
        return Err(format!("not a session id: {session}"));
    }
    check(ticket)?;
    if !succeeds_within(&get_argv(project, context), GET_LIMIT) {
        return Err(format!("no sandbox for {project}"));
    }
    if succeeds_within(
        &claude_argv(ticket, project, context, session, narrow),
        GET_LIMIT,
    ) {
        Ok(())
    } else {
        Err("tmux could not split the window".into())
    }
}

fn command(argv: &[String]) -> Command {
    let mut c = Command::new(&argv[0]);
    c.args(&argv[1..]);
    c
}

/// Run `argv` with its output dropped; true when it exits 0 within `limit`. A command
/// still running at the limit is killed and reaped.
fn succeeds_within(argv: &[String], limit: Duration) -> bool {
    let Ok(mut child) = command(argv)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    else {
        return false;
    };
    let end = Instant::now() + limit;
    loop {
        match child.try_wait() {
            Ok(Some(s)) => return s.success(),
            Ok(None) if Instant::now() < end => std::thread::sleep(Duration::from_millis(25)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return false;
            }
        }
    }
}

/// Split the tmux window with `millhouse follow <ticket> [--agent <n>] --hold`.
pub fn split_live(ticket: &str, agent: Option<usize>, narrow: bool) -> io::Result<()> {
    check(ticket).map_err(io::Error::other)?;
    let exe = std::env::current_exe()?;
    let home = std::env::var("MILLHOUSE_HOME")
        .ok()
        .filter(|h| !h.is_empty());
    let argv = split_argv(
        &exe.to_string_lossy(),
        ticket,
        agent,
        narrow,
        home.as_deref(),
    );
    if succeeds_within(&argv, GET_LIMIT) {
        Ok(())
    } else {
        Err(io::Error::other("tmux could not split the window"))
    }
}

/// Open a tmux window with a shell in the project's sandbox.
pub fn shell(ticket: &str, project: &str, context: Context) -> Result<(), String> {
    check(ticket)?;
    if !succeeds_within(&get_argv(project, context), GET_LIMIT) {
        return Err(format!("no sandbox for {project}"));
    }
    if succeeds_within(&shell_argv(ticket, project, context), GET_LIMIT) {
        Ok(())
    } else {
        Err("tmux could not open a window".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_checked() {
        assert!(ticket_id_ok("T-0031"));
        assert!(ticket_id_ok("T-1"));
        assert!(!ticket_id_ok("T-"));
        assert!(!ticket_id_ok("T-12345678901"));
        assert!(!ticket_id_ok("X-1"));
        assert!(!ticket_id_ok("T-1; rm"));
    }

    #[test]
    fn split_argv_uses_follow_and_validated_id() {
        let v = split_argv("/bin/millhouse", "T-0031", None, false, None);
        assert_eq!(
            v,
            [
                "tmux",
                "split-window",
                "-h",
                "/bin/millhouse",
                "follow",
                "T-0031",
                "--hold"
            ]
        );
        let v = split_argv("/bin/millhouse", "T-0031", Some(2), true, None);
        assert_eq!(
            v,
            [
                "tmux",
                "split-window",
                "-v",
                "/bin/millhouse",
                "follow",
                "T-0031",
                "--agent",
                "2",
                "--hold"
            ]
        );
    }

    #[test]
    fn split_argv_passes_the_home_with_a_space() {
        let v = split_argv("/bin/millhouse", "T-1", None, false, Some("/tmp/my home"));
        assert_eq!(
            v,
            [
                "tmux",
                "split-window",
                "-h",
                "-e",
                "MILLHOUSE_HOME=/tmp/my home",
                "/bin/millhouse",
                "follow",
                "T-1",
                "--hold"
            ]
        );
    }

    #[test]
    fn shell_argv_starts_in_the_worktree() {
        let v = shell_argv("T-0007", "millhouse", Context::Personal);
        assert_eq!(
            v,
            [
                "tmux",
                "new-window",
                "-n",
                "T-0007",
                "openshell",
                "sandbox",
                "exec",
                "-n",
                "mh-p-millhouse",
                "--tty",
                "--workdir",
                "/sandbox/tickets/T-0007/repo",
                "--",
                "sh",
                "-c",
                "exec \"${SHELL:-sh}\" -l"
            ]
        );
    }

    #[test]
    fn claude_argv_resumes_the_session_in_the_sandbox_and_the_worktree() {
        let v = claude_argv("T-0008", "millhouse", Context::Personal, "4f1c-9a", false);
        assert_eq!(
            v,
            [
                "tmux",
                "split-window",
                "-h",
                "openshell",
                "sandbox",
                "exec",
                "-n",
                "mh-p-millhouse",
                "--tty",
                "--workdir",
                "/sandbox/tickets/T-0008/repo",
                "--",
                "claude",
                "--resume",
                "4f1c-9a",
                "--dangerously-skip-permissions",
                "--settings",
                r#"{"skipDangerousModePermissionPrompt":true}"#
            ]
        );
        let v = claude_argv("T-1", "app", Context::Work, "s", true);
        assert_eq!(v[2], "-v");
        // an interactive claude: no -p, no stream-json, no inbox
        assert!(
            !v.iter()
                .any(|a| a == "-p" || a.contains("stream-json") || a.contains("inbox"))
        );
    }

    #[test]
    fn a_session_id_that_is_not_one_is_refused_before_any_command() {
        assert!(session_id_ok("8a1d2f3c-4b5e-6f70-8192-a3b4c5d6e7f8"));
        for bad in [
            "",
            "-p",
            "--settings",
            "a b",
            "a;b",
            "a/b",
            &"x".repeat(129),
        ] {
            assert!(!session_id_ok(bad), "{bad}");
            let e = claude("T-1", "app", Context::Work, bad, false).unwrap_err();
            assert!(e.starts_with("not a session id"), "{e}");
        }
    }

    #[test]
    fn shell_argv_uses_sandbox_name_of_the_project() {
        let v = shell_argv("T-0007", "millhouse", Context::Personal);
        assert_eq!(v[8], "mh-p-millhouse");
        assert_eq!(
            get_argv("millhouse", Context::Work),
            ["openshell", "sandbox", "get", "mh-w-millhouse"]
        );
    }

    #[test]
    fn bad_id_is_refused_before_any_command() {
        // Whatever the environment: refused with the id named, nothing run.
        for bad in ["../x", "T-1 2", "T-1;ls", "-n", "T-"] {
            let e = shell(bad, "app", Context::Work).unwrap_err();
            assert!(e.starts_with("not a ticket id"), "{e}");
            assert!(split_live(bad, None, false).is_err());
        }
    }

    #[test]
    fn outside_tmux_says_needs_tmux() {
        if std::env::var_os("TMUX").is_some_and(|v| !v.is_empty()) {
            return; // the test host is a tmux pane: nothing to check
        }
        assert_eq!(
            shell("T-1", "app", Context::Work).unwrap_err(),
            "needs tmux"
        );
        assert_eq!(
            split_live("T-1", None, false).unwrap_err().to_string(),
            "needs tmux"
        );
    }

    #[test]
    fn token_never_in_argv() {
        // The builders take no token, so none can reach a command line; a token-shaped id
        // is refused before any builder runs.
        let token = "not-a-ticket";
        assert!(!ticket_id_ok(token));
        let all: Vec<String> = [
            split_argv("/x/millhouse", "T-1", Some(1), false, None),
            shell_argv("T-1", "app", Context::Work),
            claude_argv("T-1", "app", Context::Work, "s-1", false),
            get_argv("app", Context::Work),
        ]
        .concat();
        assert!(
            all.iter()
                .all(|a| !a.contains(token) && !a.to_lowercase().contains("token"))
        );
    }

    #[test]
    fn a_slow_command_is_killed_at_the_limit() {
        let t = Instant::now();
        let sleep = ["sleep", "30"].map(String::from);
        assert!(!succeeds_within(&sleep, Duration::from_millis(200)));
        assert!(t.elapsed() < Duration::from_secs(5));
        assert!(succeeds_within(
            &["true".to_string()],
            Duration::from_secs(5)
        ));
        assert!(!succeeds_within(
            &["false".to_string()],
            Duration::from_secs(5)
        ));
    }
}
