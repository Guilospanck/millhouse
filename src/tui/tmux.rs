//! The shell in the ticket's worktree (a tmux window). Every command is built as an argument list and run
//! without a shell; the ticket id is checked first; nothing secret is passed on.

use crate::playbook::TicketFiles;
use crate::runner::sandbox_name;
use crate::ticket::Context;
use crate::ticket_id::TicketId;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// `openshell sandbox get` must answer within this.
const GET_LIMIT: Duration = Duration::from_secs(10);

/// A full ticket name as the server writes it: `<project>/T-<n>`.
pub fn ticket_id_ok(id: &str) -> bool {
    id.parse::<TicketId>().is_ok()
}

fn check(id: &str) -> Result<TicketId, String> {
    let id = id.parse::<TicketId>().map_err(|e| e.to_string())?;
    if std::env::var_os("TMUX").is_none_or(|v| v.is_empty()) {
        return Err("needs tmux".into());
    }
    Ok(id)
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
pub fn shell_argv(ticket: &TicketId, project: &str, context: Context) -> Vec<String> {
    let flat = ticket.flat();
    let files = TicketFiles {
        dir: format!("/sandbox/tickets/{flat}"),
    };
    let script = shell_script(&files.worktree(), &files.dir, &flat);
    [
        "tmux",
        "new-window",
        "-n",
        &flat,
        "openshell",
        "sandbox",
        "exec",
        "-n",
        &sandbox_name(context, project),
        "--tty",
        "--",
        "sh",
        "-c",
        &script,
    ]
    .map(String::from)
    .to_vec()
}

/// The `sh -c` text of the ticket shell: go to the worktree; when it is missing (prepare
/// has not finished or failed) say so and start in the ticket's folder, else in home.
/// The name is the flat form of a checked `TicketId`, so it is safe inside single quotes.
fn shell_script(worktree: &str, ticket_dir: &str, ticket: &str) -> String {
    format!(
        "cd {worktree} 2>/dev/null || {{ echo \"{ticket} has no worktree yet (prepare has not finished); this shell starts in {ticket_dir}\"; cd {ticket_dir} 2>/dev/null || cd; }}; exec \"${{SHELL:-sh}}\" -l"
    )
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
    let ticket = check(ticket)?;
    if !succeeds_within(&get_argv(project, context), GET_LIMIT) {
        return Err(format!("no sandbox for {project}"));
    }
    if succeeds_within(&shell_argv(&ticket, project, context), GET_LIMIT) {
        Ok(())
    } else {
        Err("tmux could not open a window".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(s: &str) -> TicketId {
        s.parse().unwrap()
    }

    #[test]
    fn ids_are_checked() {
        assert!(ticket_id_ok("p/T-0002"));
        assert!(!ticket_id_ok("T-0002"));
        assert!(!ticket_id_ok("p/T-"));
        assert!(!ticket_id_ok("p/T-1"));
        assert!(!ticket_id_ok("X-1"));
        assert!(!ticket_id_ok("p/T-0001; rm"));
    }

    #[test]
    fn shell_argv_uses_the_flat_name() {
        let v = shell_argv(&id("my.app/T-0002"), "my.app", Context::Personal);
        assert_eq!(v[3], "my_dapp-T-0002");
        assert!(
            v[13].starts_with("cd /sandbox/tickets/my_dapp-T-0002/repo "),
            "{}",
            v[13]
        );
    }

    #[test]
    fn shell_argv_starts_in_the_worktree() {
        let v = shell_argv(&id("millhouse/T-0007"), "millhouse", Context::Personal);
        assert_eq!(
            v,
            [
                "tmux",
                "new-window",
                "-n",
                "millhouse-T-0007",
                "openshell",
                "sandbox",
                "exec",
                "-n",
                "mh-p-millhouse",
                "--tty",
                "--",
                "sh",
                "-c",
                "cd /sandbox/tickets/millhouse-T-0007/repo 2>/dev/null || { echo \"millhouse-T-0007 has no worktree yet (prepare has not finished); this shell starts in /sandbox/tickets/millhouse-T-0007\"; cd /sandbox/tickets/millhouse-T-0007 2>/dev/null || cd; }; exec \"${SHELL:-sh}\" -l"
            ]
        );
    }

    /// Run the script as tmux would (argv straight to `sh -c`), with `SHELL` a stand-in
    /// that prints its cwd, so the test sees where the shell would start.
    fn run_script(worktree: &str, dir: &str) -> String {
        let script = shell_script(worktree, dir, "T-0007");
        let stub = std::env::temp_dir().join(format!("mh-stub-{}.sh", std::process::id()));
        std::fs::write(&stub, "#!/bin/sh\npwd\n").unwrap();
        std::fs::set_permissions(&stub, std::os::unix::fs::PermissionsExt::from_mode(0o755))
            .unwrap();
        let out = Command::new("sh")
            .args(["-c", &script])
            .env("SHELL", &stub)
            .env("HOME", dir)
            .output()
            .unwrap();
        let _ = std::fs::remove_file(&stub);
        String::from_utf8(out.stdout).unwrap()
    }

    #[test]
    fn shell_falls_back_when_the_worktree_is_missing() {
        let t = std::env::temp_dir().join(format!("mh-shell-{}", std::process::id()));
        let dir = t.join("T-0007");
        std::fs::create_dir_all(&dir).unwrap();
        let (d, w) = (dir.to_str().unwrap(), dir.join("repo"));
        let w = w.to_str().unwrap();
        let cwd = std::fs::canonicalize(&dir).unwrap();

        let out = run_script(w, d);
        assert!(
            out.contains(&format!(
                "T-0007 has no worktree yet (prepare has not finished); this shell starts in {d}"
            )),
            "{out}"
        );
        let last = out.lines().last().unwrap();
        assert_eq!(std::fs::canonicalize(last).unwrap(), cwd, "{out}");

        // Worktree present: no message, starts there.
        std::fs::create_dir_all(w).unwrap();
        let out = run_script(w, d);
        assert!(!out.contains("no worktree"), "{out}");
        assert!(out.trim_end().ends_with("repo"), "{out}");

        // Neither exists: falls back to HOME (cd with no argument).
        let out = run_script("/nonexistent/x/repo", "/nonexistent/x");
        assert!(out.contains("no worktree yet"), "{out}");
        let _ = std::fs::remove_dir_all(&t);
    }

    #[test]
    fn shell_argv_uses_sandbox_name_of_the_project() {
        let v = shell_argv(&id("millhouse/T-0007"), "millhouse", Context::Personal);
        assert_eq!(v[8], "mh-p-millhouse");
        assert_eq!(
            get_argv("millhouse", Context::Work),
            ["openshell", "sandbox", "get", "mh-w-millhouse"]
        );
    }

    #[test]
    fn bad_id_is_refused_before_any_command() {
        // Whatever the environment: refused with the id named, nothing run.
        for bad in ["../x", "T-1 2", "T-1;ls", "-n", "T-", "T-0001"] {
            let e = shell(bad, "app", Context::Work).unwrap_err();
            assert!(
                e.starts_with("not a ticket id") || e.starts_with("give the project too"),
                "{e}"
            );
        }
    }

    #[test]
    fn outside_tmux_says_needs_tmux() {
        if std::env::var_os("TMUX").is_some_and(|v| !v.is_empty()) {
            return; // the test host is a tmux pane: nothing to check
        }
        assert_eq!(
            shell("app/T-0001", "app", Context::Work).unwrap_err(),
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
            shell_argv(&id("app/T-0001"), "app", Context::Work),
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
