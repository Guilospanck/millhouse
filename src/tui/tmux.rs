//! The shell and the attach to the agent's session in tmux. Every command is built as an argument list and run
//! without a shell; the ticket id is checked first; nothing secret is passed on.

use crate::playbook::TicketFiles;
use crate::runner::sandbox_name;
use crate::ticket::Context;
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

/// A sandbox name as millhouse builds it: letters, digits, `-` and `_`, not starting with
/// `-` (so it is never read as a flag), at most 128 characters.
pub fn sandbox_ok(name: &str) -> bool {
    (1..=128).contains(&name.len())
        && !name.starts_with('-')
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// The argument list that splits the window (beside, or below when `narrow`) with an
/// attach to the ticket's tmux session inside the sandbox, which the server has made sure
/// is there. The session is named exactly (`=<ticket>`), never a pane by index. The caller
/// has checked `ticket` and `sandbox`.
pub fn attach_argv(sandbox: &str, ticket: &str, narrow: bool) -> Vec<String> {
    [
        "tmux",
        "split-window",
        if narrow { "-v" } else { "-h" },
        "openshell",
        "sandbox",
        "exec",
        "-n",
        sandbox,
        "--tty",
        "--",
        "tmux",
        "attach",
        "-t",
        &format!("={ticket}"),
    ]
    .map(String::from)
    .to_vec()
}

/// Split the tmux window with an attach to ticket `ticket`'s session in `sandbox`.
pub fn attach(sandbox: &str, ticket: &str, narrow: bool) -> Result<(), String> {
    if !sandbox_ok(sandbox) {
        return Err(format!("not a sandbox name: {sandbox}"));
    }
    check(ticket)?;
    if succeeds_within(&attach_argv(sandbox, ticket, narrow), GET_LIMIT) {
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
    fn attach_argv_targets_the_ticket_session_exactly() {
        let v = attach_argv("mh-p-millhouse", "T-1", false);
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
                "--",
                "tmux",
                "attach",
                "-t",
                "=T-1"
            ]
        );
        assert_eq!(attach_argv("mh-w-app", "T-0031", true)[2], "-v");
        // an attach: no new Claude, no pane by index
        assert!(
            !v.iter()
                .any(|a| a == "claude" || a == "-p" || a.contains("pane"))
        );
    }

    #[test]
    fn a_bad_ticket_or_sandbox_is_refused_before_any_command() {
        for bad in ["../x", "T-1 2", "T-1;ls", "-n", "T-", "", "=T-1"] {
            let e = attach("mh-p-app", bad, false).unwrap_err();
            assert!(e.starts_with("not a ticket id"), "{bad}: {e}");
        }
        for bad in ["", "-n", "a b", "a;b", "a/b", &"x".repeat(129)] {
            let e = attach(bad, "T-1", false).unwrap_err();
            assert!(e.starts_with("not a sandbox name"), "{e}");
        }
        assert!(sandbox_ok("mh-p-millhouse"));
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
            assert!(attach("mh-p-app", bad, false).is_err());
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
        assert_eq!(attach("mh-p-app", "T-1", false).unwrap_err(), "needs tmux");
    }

    #[test]
    fn token_never_in_argv() {
        // The builders take no token, so none can reach a command line; a token-shaped id
        // is refused before any builder runs.
        let token = "not-a-ticket";
        assert!(!ticket_id_ok(token));
        let all: Vec<String> = [
            attach_argv("mh-w-app", "T-1", false),
            shell_argv("T-1", "app", Context::Work),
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
