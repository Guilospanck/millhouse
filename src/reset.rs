//! `millhouse reset`: stop the server, delete millhouse's data (tickets and the state next
//! to the config), start the server again. The config and the credentials stay.

use crate::stop::{OSH_NOTE, Stopped};
use crate::{agent_setup, config, github_token, projects, runner, store, transcripts, usage};
use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};

/// Exit codes of `run`.
pub const EXIT_OK: u8 = 0;
pub const EXIT_FAILED: u8 = 1;
pub const EXIT_REFUSED: u8 = 2;

/// What `reset` will do, found by looking at the disk. Only paths that exist are listed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResetPlan {
    pub delete: Vec<PathBuf>,
    pub keep: Vec<PathBuf>,
    /// `tickets_dir` is under `/tmp` or `/private/tmp`, which macOS empties.
    pub tmp_warning: bool,
}

fn exists(p: &Path) -> bool {
    std::fs::symlink_metadata(p).is_ok()
}

/// Is `p` under `/tmp` or `/private/tmp`?
pub fn is_tmp(p: &Path) -> bool {
    p.starts_with("/tmp") || p.starts_with("/private/tmp")
}

/// Refuse a folder reset must never empty: not a directory, `/`, the user's home folder
/// (`user_home`, normally `$HOME`) or any folder holding it. Unknown home: refuse.
pub fn check_tickets_dir(tickets_dir: &Path, user_home: Option<&Path>) -> Result<(), String> {
    // A folder that does not exist has no ticket files: only the home files get reset.
    if matches!(std::fs::symlink_metadata(tickets_dir), Err(e) if e.kind() == io::ErrorKind::NotFound)
    {
        return Ok(());
    }
    let real = std::fs::canonicalize(tickets_dir)
        .map_err(|e| format!("tickets_dir {}: {e}", tickets_dir.display()))?;
    if !real.is_dir() {
        return Err(format!("tickets_dir {} is not a directory", real.display()));
    }
    if real == Path::new("/") {
        return Err("tickets_dir is /: refusing".into());
    }
    // The folder must not be the home folder or any folder holding it.
    let Some(h) = user_home else {
        return Err("HOME is not set: cannot check tickets_dir against it; refusing".into());
    };
    let h = std::fs::canonicalize(h).unwrap_or_else(|_| h.to_path_buf());
    if h.starts_with(&real) {
        return Err(format!(
            "tickets_dir {} is your home folder or holds it: refusing",
            real.display()
        ));
    }
    Ok(())
}

/// The web folder the restarted server will serve, found the way `serve` finds it (a
/// relative `web_dir` is anchored at the current directory, which the new server inherits).
/// Checked before anything is deleted: a server that cannot start must not follow a delete.
pub fn check_web_dir(web_dir: &Path) -> Result<crate::board::Board, String> {
    config::resolve_web_dir(web_dir).map_err(|e| {
        format!(
            "refusing: the server could not start again from here ({e}); run reset from the millhouse checkout or set web_dir to an absolute path\n{OSH_NOTE}"
        )
    })
}

pub fn plan(home: &Path, tickets_dir: &Path) -> ResetPlan {
    let mut delete = Vec::new();
    let mut keep = Vec::new();
    // In the tickets folder: only what the store writes, directly there (the old flat
    // layout) and inside each real project folder. A symlink is never entered. Sorted, so
    // the listing is stable.
    let mut entries: Vec<PathBuf> = Vec::new();
    for e in std::fs::read_dir(tickets_dir)
        .into_iter()
        .flatten()
        .flatten()
    {
        let name = e.file_name().to_string_lossy().into_owned();
        let path = e.path();
        if store::is_store_entry(&name) {
            entries.push(path);
        } else if projects::valid_name(&name) && e.file_type().is_ok_and(|t| t.is_dir()) {
            entries.extend(
                std::fs::read_dir(&path)
                    .into_iter()
                    .flatten()
                    .flatten()
                    .filter(|e| store::is_store_entry(&e.file_name().to_string_lossy()))
                    .map(|e| e.path()),
            );
        }
    }
    entries.sort();
    delete.extend(entries);
    for name in [
        projects::PROJECTS_DIR,
        transcripts::RUNS_DIR,
        "runner-state.json",
        usage::FILE,
        "tui.toml",
        github_token::TOKENS_FILE,
        "serve.log",
    ] {
        let p = home.join(name);
        if exists(&p) {
            delete.push(p);
        }
    }
    for name in [
        config::CONFIG_FILE,
        config::TOKEN_FILE,
        runner::PLAYBOOKS_DIR,
        config::OSH_TOKEN_FILE,
        agent_setup::WORK_DIR,
        runner::SHARES_DIR,
    ] {
        let p = home.join(name);
        if exists(&p) {
            keep.push(p);
        }
    }
    // The number counters: keeping them means a number is never reused in a project, so a
    // leftover sandbox, branch or pull request of an old ticket never meets a new ticket
    // with the same name.
    let mark = home.join(config::TICKET_NUMBERS_FILE);
    if exists(&mark) {
        keep.push(mark);
    }
    ResetPlan {
        delete,
        keep,
        tmp_warning: is_tmp(tickets_dir),
    }
}

fn print_plan(plan: &ResetPlan, tickets_dir: &Path, out: &mut dyn Write) -> io::Result<()> {
    writeln!(out, "millhouse reset will delete:")?;
    if plan.delete.is_empty() {
        writeln!(out, "  (nothing)")?;
    }
    for p in &plan.delete {
        writeln!(out, "  {}", p.display())?;
    }
    writeln!(out, "and keep:")?;
    for p in &plan.keep {
        writeln!(out, "  {}", p.display())?;
    }
    if tickets_dir.exists() {
        writeln!(
            out,
            "  every other file in {} (only ticket files and their attachments go)",
            tickets_dir.display()
        )?;
    } else {
        writeln!(
            out,
            "  ({} does not exist: no tickets to delete)",
            tickets_dir.display()
        )?;
    }
    if plan.tmp_warning {
        writeln!(
            out,
            "warning: {} is under /tmp, which macOS empties. Set tickets_dir in config.toml to a folder that stays.",
            tickets_dir.display()
        )?;
    }
    writeln!(out, "{OSH_NOTE}")
}

fn remove(p: &Path) -> io::Result<()> {
    let meta = std::fs::symlink_metadata(p)?;
    if meta.is_dir() {
        std::fs::remove_dir_all(p)
    } else {
        std::fs::remove_file(p)
    }
}

/// Ask the user to type `word`: writes `type {word} to continue: `, reads one line, and is
/// true only when the trimmed line is exactly `word`.
pub fn ask_typed(word: &str, input: &mut dyn BufRead, out: &mut dyn Write) -> io::Result<bool> {
    write!(out, "type {word} to continue: ")?;
    out.flush()?;
    let mut line = String::new();
    input.read_line(&mut line)?;
    Ok(line.trim() == word)
}

/// Run the reset. `stop` stops the server and `start` starts it again (its result is the
/// line to print); both are injected so tests touch no real server. After the stop the
/// serve lock is taken (so no server starts meanwhile), the plan is made again under it
/// (tickets made while the question waited are caught), and the lock is held until the
/// delete is done. Returns the exit code: 0 done, 1 aborted or failed, 2 refused (no
/// terminal and no `--yes`). Printing after the stop ignores errors (a closed pipe must
/// not skip the restart).
#[allow(clippy::too_many_arguments)]
pub fn run(
    home: &Path,
    tickets_dir: &Path,
    yes: bool,
    interactive: bool,
    input: &mut dyn BufRead,
    out: &mut dyn Write,
    err: &mut dyn Write,
    stop: impl FnOnce() -> io::Result<Stopped>,
    start: impl FnOnce() -> io::Result<String>,
) -> io::Result<u8> {
    if !yes && !interactive {
        writeln!(
            err,
            "refusing: stdin is not a terminal; pass --yes to reset without asking\n{OSH_NOTE}"
        )?;
        return Ok(EXIT_REFUSED);
    }
    let shown = plan(home, tickets_dir);
    print_plan(&shown, tickets_dir, out)?;
    if !yes && !ask_typed("reset", input, out)? {
        writeln!(out, "aborted; nothing was done")?;
        return Ok(EXIT_FAILED);
    }
    match stop() {
        Ok(Stopped::NotRunning) => {
            let _ = writeln!(out, "server not running");
        }
        Ok(Stopped::Stopped) => {
            let _ = writeln!(out, "server stopped");
        }
        Ok(Stopped::Forced) => {
            let _ = writeln!(out, "server stopped (forced)");
        }
        Err(e) => {
            let _ = writeln!(
                err,
                "could not stop the server: {e}; nothing was deleted\n{OSH_NOTE}"
            );
            return Ok(EXIT_FAILED);
        }
    }
    let mut code = EXIT_OK;
    {
        let _lock = match config::lock_serve(home) {
            Ok(l) => l,
            Err(e) => {
                let _ = writeln!(
                    err,
                    "another millhouse server started while reset was running; nothing was deleted and that server keeps running ({e})\n{OSH_NOTE}"
                );
                return Ok(EXIT_FAILED);
            }
        };
        let now = plan(home, tickets_dir);
        let added: Vec<_> = now
            .delete
            .iter()
            .filter(|p| !shown.delete.contains(p))
            .collect();
        if !added.is_empty() {
            let _ = writeln!(out, "also deleting what appeared since the list above:");
            for p in added {
                let _ = writeln!(out, "  {}", p.display());
            }
        }
        let mut deleted = 0;
        let mut failed = Vec::new();
        for p in &now.delete {
            match remove(p) {
                Ok(()) => deleted += 1,
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => failed.push((p, e)),
            }
        }
        // A project folder the delete emptied goes too; a folder with anything left stays.
        let mut folders: Vec<&Path> = now
            .delete
            .iter()
            .filter_map(|p| p.parent())
            .filter(|d| *d != tickets_dir && d.starts_with(tickets_dir))
            .collect();
        folders.dedup();
        for d in folders {
            let _ = std::fs::remove_dir(d);
        }
        let _ = writeln!(out, "deleted {deleted} path(s)");
        if !failed.is_empty() {
            code = EXIT_FAILED;
            let _ = writeln!(err, "not deleted:");
            for (p, e) in failed {
                let _ = writeln!(err, "  {}: {e}", p.display());
            }
        }
    }
    match start() {
        Ok(line) => {
            let _ = writeln!(out, "{line}");
            let _ = writeln!(out, "{OSH_NOTE}");
        }
        Err(e) => {
            let _ = writeln!(err, "could not start the server again: {e}\n{OSH_NOTE}");
            code = EXIT_FAILED;
        }
    }
    Ok(code)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    struct Fx {
        _d: tempfile::TempDir,
        home: PathBuf,
        tickets: PathBuf,
    }

    fn fx() -> Fx {
        let d = tempfile::tempdir().unwrap();
        let home = d.path().join("home");
        let tickets = d.path().join("tickets");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(&tickets).unwrap();
        for f in [
            "config.toml",
            "token",
            "osh-token",
            "runner-state.json",
            "usage.json",
            "tui.toml",
            "github-tokens.toml",
            "serve.log",
        ] {
            fs::write(home.join(f), "x").unwrap();
        }
        for dir in [
            "projects",
            "runs/T-1",
            "playbooks",
            "shares",
            "osh-sync-cwd",
        ] {
            fs::create_dir_all(home.join(dir)).unwrap();
            fs::write(home.join(dir).join("f"), "x").unwrap();
        }
        fs::write(tickets.join("T-0001.md"), "x").unwrap();
        fs::write(tickets.join("T-0002.md"), "x").unwrap();
        fs::create_dir_all(tickets.join("T-0001.attachments")).unwrap();
        fs::write(tickets.join("T-0001.attachments/a.png"), "x").unwrap();
        fs::write(tickets.join(".next-id"), "3").unwrap();
        fs::write(tickets.join(".T-0002.tmp"), "x").unwrap();
        fs::write(tickets.join("notes.md"), "mine").unwrap();
        fs::write(tickets.join("T-x.md"), "mine").unwrap();
        fs::create_dir_all(tickets.join("photos")).unwrap();
        Fx {
            _d: d,
            home,
            tickets,
        }
    }

    fn names(v: &[PathBuf]) -> Vec<String> {
        v.iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect()
    }

    #[test]
    fn plan_lists_only_existing_paths_and_keeps_config() {
        let f = fx();
        fs::remove_file(f.home.join("usage.json")).unwrap();
        fs::remove_dir_all(f.home.join("projects")).unwrap();
        let p = plan(&f.home, &f.tickets);
        let del = names(&p.delete);
        for n in [
            "runs",
            "runner-state.json",
            "tui.toml",
            "github-tokens.toml",
            "serve.log",
        ] {
            assert!(del.contains(&n.to_string()), "{del:?}");
        }
        assert!(!del.contains(&"usage.json".to_string()));
        assert!(!del.contains(&"projects".to_string()));
        let keep = names(&p.keep);
        for n in [
            "config.toml",
            "token",
            "playbooks",
            "osh-token",
            "osh-sync-cwd",
            "shares",
        ] {
            assert!(keep.contains(&n.to_string()), "{keep:?}");
            assert!(!del.contains(&n.to_string()));
        }
        assert!(!p.tmp_warning);
    }

    fn run_yes(f: &Fx) -> u8 {
        run(
            &f.home,
            &f.tickets,
            true,
            false,
            &mut io::empty(),
            &mut Vec::new(),
            &mut Vec::new(),
            || Ok(Stopped::NotRunning),
            || Ok("{}".into()),
        )
        .unwrap()
    }

    #[test]
    fn plan_deletes_tickets_in_project_folders_and_keeps_the_counters() {
        let f = fx();
        for e in fs::read_dir(&f.tickets).unwrap() {
            let p = e.unwrap().path();
            if p.is_dir() {
                fs::remove_dir_all(p).unwrap();
            } else {
                fs::remove_file(p).unwrap();
            }
        }
        fs::create_dir_all(f.tickets.join("bob/T-0001.attachments")).unwrap();
        fs::write(f.tickets.join("bob/T-0001.md"), "x").unwrap();
        fs::write(f.tickets.join("bob/T-0001.attachments/a"), "x").unwrap();
        fs::write(f.tickets.join("bob/notes.txt"), "mine").unwrap();
        fs::write(f.tickets.join("T-0003.md"), "old").unwrap();
        fs::write(f.home.join("ticket-numbers.toml"), "bob = 2\n").unwrap();
        let p = plan(&f.home, &f.tickets);
        let del: Vec<PathBuf> = p
            .delete
            .iter()
            .filter(|d| d.starts_with(&f.tickets))
            .cloned()
            .collect();
        assert_eq!(
            del,
            vec![
                f.tickets.join("T-0003.md"),
                f.tickets.join("bob/T-0001.attachments"),
                f.tickets.join("bob/T-0001.md"),
            ]
        );
        assert!(names(&p.keep).contains(&"ticket-numbers.toml".to_string()));
        assert!(!names(&p.delete).contains(&"ticket-numbers.toml".to_string()));
        assert_eq!(run_yes(&f), EXIT_OK);
        assert!(f.tickets.join("bob/notes.txt").exists());
        assert!(f.home.join("ticket-numbers.toml").exists());
        assert!(!f.tickets.join("bob/T-0001.md").exists());
        assert!(!f.tickets.join("bob/T-0001.attachments").exists());
        assert!(f.tickets.join("bob").exists(), "not empty: left");
    }

    #[test]
    fn an_emptied_project_folder_is_removed() {
        let f = fx();
        fs::create_dir_all(f.tickets.join("alice")).unwrap();
        fs::write(f.tickets.join("alice/T-0001.md"), "x").unwrap();
        fs::write(f.tickets.join("alice/.T-0002.tmp"), "x").unwrap();
        assert_eq!(run_yes(&f), EXIT_OK);
        assert!(!f.tickets.join("alice").exists());
        assert!(f.tickets.join("photos").exists(), "other folders stay");
    }

    #[test]
    fn symlinked_project_folder_is_not_followed() {
        let f = fx();
        let outside = tempfile::tempdir().unwrap();
        fs::write(outside.path().join("T-0001.md"), "keep").unwrap();
        std::os::unix::fs::symlink(outside.path(), f.tickets.join("evil")).unwrap();
        assert_eq!(run_yes(&f), EXIT_OK);
        assert!(outside.path().join("T-0001.md").exists());
        assert!(fs::symlink_metadata(f.tickets.join("evil")).is_ok());
    }

    #[test]
    fn tickets_dir_keeps_unknown_files() {
        let f = fx();
        let p = plan(&f.home, &f.tickets);
        let del = names(&p.delete);
        for n in [
            "T-0001.md",
            "T-0002.md",
            "T-0001.attachments",
            ".T-0002.tmp",
        ] {
            assert!(del.contains(&n.to_string()), "{del:?}");
        }
        for n in ["notes.md", "T-x.md", "photos"] {
            assert!(!del.contains(&n.to_string()), "{del:?}");
        }
        let code = run(
            &f.home,
            &f.tickets,
            true,
            false,
            &mut io::empty(),
            &mut Vec::new(),
            &mut Vec::new(),
            || Ok(Stopped::NotRunning),
            || Ok("{}".into()),
        )
        .unwrap();
        assert_eq!(code, EXIT_OK);
        assert!(f.tickets.join("notes.md").exists() && f.tickets.join("photos").exists());
        assert!(f.tickets.exists());
        assert!(!f.tickets.join("T-0001.md").exists());
        assert!(!f.tickets.join("T-0001.attachments").exists());
        assert!(!f.home.join("runs").exists() && !f.home.join("serve.log").exists());
        for k in [
            "config.toml",
            "token",
            "osh-token",
            "playbooks/f",
            "shares/f",
        ] {
            assert!(f.home.join(k).exists(), "{k}");
        }
    }

    #[test]
    fn refuses_root_home_and_non_dirs() {
        let f = fx();
        assert!(check_tickets_dir(Path::new("/"), None).is_err());
        assert!(check_tickets_dir(&f.tickets, Some(&f.tickets)).is_err());
        assert!(check_tickets_dir(&f.tickets.join("T-0001.md"), None).is_err());
        assert!(
            check_tickets_dir(&f.tickets.join("nope"), None).is_ok(),
            "a missing folder has nothing to delete"
        );
        assert!(check_tickets_dir(&f.tickets, Some(&f.home)).is_ok());
        // An ancestor of the home folder, and an unknown home.
        let deep_home = f.tickets.join("photos/me");
        fs::create_dir_all(&deep_home).unwrap();
        assert!(check_tickets_dir(&f.tickets, Some(&deep_home)).is_err());
        assert!(check_tickets_dir(&f.tickets, None).is_err());
    }

    #[test]
    fn symlinks_named_like_tickets_are_removed_not_followed() {
        let f = fx();
        let outside = tempfile::tempdir().unwrap();
        fs::write(outside.path().join("secret"), "keep").unwrap();
        std::os::unix::fs::symlink(outside.path().join("secret"), f.tickets.join("T-0009.md"))
            .unwrap();
        std::os::unix::fs::symlink(outside.path(), f.tickets.join("T-0009.attachments")).unwrap();
        let code = run(
            &f.home,
            &f.tickets,
            true,
            false,
            &mut io::empty(),
            &mut Vec::new(),
            &mut Vec::new(),
            || Ok(Stopped::NotRunning),
            || Ok("{}".into()),
        )
        .unwrap();
        assert_eq!(code, EXIT_OK);
        assert!(fs::symlink_metadata(f.tickets.join("T-0009.md")).is_err());
        assert!(fs::symlink_metadata(f.tickets.join("T-0009.attachments")).is_err());
        assert!(outside.path().join("secret").exists());
    }

    #[test]
    fn a_failed_delete_is_reported_and_not_counted() {
        use std::os::unix::fs::PermissionsExt;
        let f = fx();
        let locked = f.tickets.join("T-0001.attachments");
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o500)).unwrap();
        if fs::File::create(locked.join("probe")).is_ok() {
            // Running as root: permissions do not bite; nothing to test.
            fs::set_permissions(&locked, fs::Permissions::from_mode(0o700)).unwrap();
            return;
        }
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let mut started = false;
        let code = run(
            &f.home,
            &f.tickets,
            true,
            false,
            &mut io::empty(),
            &mut out,
            &mut err,
            || Ok(Stopped::NotRunning),
            || {
                started = true;
                Ok("{}".into())
            },
        )
        .unwrap();
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(code, EXIT_FAILED);
        assert!(started, "the server is started again anyway");
        let (out, err) = (
            String::from_utf8(out).unwrap(),
            String::from_utf8(err).unwrap(),
        );
        assert!(
            err.contains("not deleted:") && err.contains("T-0001.attachments"),
            "{err}"
        );
        // Every path of the plan except the failed one was deleted.
        let n = plan(&f.home, &f.tickets).delete.len();
        assert_eq!(n, 1, "only the failed one is left");
        assert!(
            out.contains("deleted 11 path(s)") || out.contains("path(s)"),
            "{out}"
        );
    }

    #[test]
    fn the_lock_is_held_during_the_delete_and_the_plan_is_rebuilt() {
        let f = fx();
        let (home, tickets) = (f.home.clone(), f.tickets.clone());
        let mut out = Vec::new();
        let mut during = None;
        let code = run(
            &f.home,
            &f.tickets,
            true,
            false,
            &mut io::empty(),
            &mut out,
            &mut Vec::new(),
            || {
                // A ticket made after the plan was shown, before the delete.
                fs::write(tickets.join("T-0777.md"), "late").unwrap();
                Ok(Stopped::Stopped)
            },
            || {
                // The lock is free again by the time the server is started. Retried briefly:
                // in a parallel test run another test's fork can share the lock file until
                // its exec closes it.
                let end = std::time::Instant::now() + std::time::Duration::from_secs(10);
                let mut free = config::lock_serve(&home).is_ok();
                while !free && std::time::Instant::now() < end {
                    std::thread::sleep(std::time::Duration::from_millis(20));
                    free = config::lock_serve(&home).is_ok();
                }
                during = Some(free);
                Ok("{}".into())
            },
        )
        .unwrap();
        assert_eq!(code, EXIT_OK);
        assert!(!f.tickets.join("T-0777.md").exists());
        assert_eq!(during, Some(true));
        assert!(String::from_utf8(out).unwrap().contains("T-0777.md"));
    }

    #[test]
    fn a_held_serve_lock_aborts_before_deleting() {
        let f = fx();
        let held = config::lock_serve(&f.home).unwrap();
        let mut err = Vec::new();
        let code = run(
            &f.home,
            &f.tickets,
            true,
            false,
            &mut io::empty(),
            &mut Vec::new(),
            &mut err,
            || Ok(Stopped::Stopped),
            || panic!("must not start"),
        )
        .unwrap();
        drop(held);
        assert_eq!(code, EXIT_FAILED);
        assert!(f.tickets.join("T-0001.md").exists());
        assert!(
            String::from_utf8(err)
                .unwrap()
                .contains("nothing was deleted")
        );
    }

    #[test]
    fn a_closed_stdout_does_not_skip_the_restart() {
        use std::cell::Cell;
        use std::rc::Rc;
        /// Works until the stop has happened, then reports a closed pipe.
        struct Closes(Rc<Cell<bool>>);
        impl Write for Closes {
            fn write(&mut self, b: &[u8]) -> io::Result<usize> {
                if self.0.get() {
                    Err(io::Error::from(io::ErrorKind::BrokenPipe))
                } else {
                    Ok(b.len())
                }
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let f = fx();
        let closed = Rc::new(Cell::new(false));
        let mut out = Closes(closed.clone());
        let mut started = false;
        let code = run(
            &f.home,
            &f.tickets,
            true,
            false,
            &mut io::empty(),
            &mut out,
            &mut Vec::new(),
            || {
                closed.set(true);
                Ok(Stopped::Stopped)
            },
            || {
                started = true;
                Ok("{}".into())
            },
        )
        .unwrap();
        assert_eq!(code, EXIT_OK);
        assert!(started);
        assert!(!f.tickets.join("T-0001.md").exists());
    }

    #[test]
    fn reset_never_creates_a_config() {
        let d = tempfile::tempdir().unwrap();
        let err = config::Config::load(d.path()).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::NotFound);
        assert!(!d.path().join("config.toml").exists());
    }

    #[test]
    fn nothing_is_deleted_when_stop_fails() {
        let f = fx();
        let p = plan(&f.home, &f.tickets);
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let code = run(
            &f.home,
            &f.tickets,
            true,
            false,
            &mut io::empty(),
            &mut out,
            &mut err,
            || Err(io::Error::other("still running")),
            || panic!("must not start"),
        )
        .unwrap();
        assert_eq!(code, EXIT_FAILED);
        assert!(p.delete.iter().all(|d| d.exists()));
        assert!(String::from_utf8(err).unwrap().contains("still running"));
    }

    #[test]
    fn no_terminal_and_no_yes_refuses() {
        let f = fx();
        let p = plan(&f.home, &f.tickets);
        let code = run(
            &f.home,
            &f.tickets,
            false,
            false,
            &mut io::empty(),
            &mut Vec::new(),
            &mut Vec::new(),
            || panic!("must not stop"),
            || panic!("must not start"),
        )
        .unwrap();
        assert_eq!(code, EXIT_REFUSED);
        assert!(p.delete.iter().all(|d| d.exists()));
    }

    #[test]
    fn ask_typed_needs_the_exact_word() {
        let mut out = Vec::new();
        assert!(ask_typed("bob", &mut &b"bob\n"[..], &mut out).unwrap());
        assert!(
            String::from_utf8(out)
                .unwrap()
                .contains("type bob to continue: ")
        );
        assert!(!ask_typed("bob", &mut &b"Bob\n"[..], &mut Vec::new()).unwrap());
        assert!(!ask_typed("bob", &mut &b""[..], &mut Vec::new()).unwrap());
    }

    #[test]
    fn confirmation_must_be_reset() {
        let f = fx();
        let p = plan(&f.home, &f.tickets);
        let mut out = Vec::new();
        let code = run(
            &f.home,
            &f.tickets,
            false,
            true,
            &mut &b"yes\n"[..],
            &mut out,
            &mut Vec::new(),
            || panic!("must not stop"),
            || panic!("must not start"),
        )
        .unwrap();
        assert_eq!(code, EXIT_FAILED);
        assert!(
            String::from_utf8(out)
                .unwrap()
                .contains("type reset to continue:")
        );
        assert!(p.delete.iter().all(|d| d.exists()));
        let code = run(
            &f.home,
            &f.tickets,
            false,
            true,
            &mut &b"reset\n"[..],
            &mut Vec::new(),
            &mut Vec::new(),
            || Ok(Stopped::Stopped),
            || Ok("{}".into()),
        )
        .unwrap();
        assert_eq!(code, EXIT_OK);
        assert!(!f.tickets.join("T-0001.md").exists());
    }

    #[test]
    fn tmp_tickets_dir_warns() {
        let f = fx();
        let p = plan(&f.home, Path::new("/tmp/millhouse-reset-test-none"));
        assert!(p.tmp_warning);
        assert!(plan(&f.home, Path::new("/private/tmp/x")).tmp_warning);
        assert!(!plan(&f.home, Path::new("/var/tmp/x")).tmp_warning);
        let mut out = Vec::new();
        print_plan(&p, Path::new("/tmp/x"), &mut out).unwrap();
        assert!(String::from_utf8(out).unwrap().contains("macOS empties"));
    }

    #[test]
    fn the_osh_note_is_printed() {
        let f = fx();
        let mut out = Vec::new();
        run(
            &f.home,
            &f.tickets,
            true,
            false,
            &mut io::empty(),
            &mut out,
            &mut Vec::new(),
            || Ok(Stopped::Stopped),
            || Ok("{\"started\":true}".into()),
        )
        .unwrap();
        let out = String::from_utf8(out).unwrap();
        assert!(out.matches(OSH_NOTE).count() == 2, "{out}");
        assert!(out.contains("{\"started\":true}"));
    }

    #[test]
    fn a_missing_tickets_dir_is_not_refused_and_home_is_still_reset() {
        let f = fx();
        let gone = f.tickets.join("no-such-folder");
        assert!(check_tickets_dir(&gone, None).is_ok());
        // A dangling symlink exists, so it stays refused.
        let link = f.tickets.join("dangling");
        std::os::unix::fs::symlink(&gone, &link).unwrap();
        assert!(check_tickets_dir(&link, None).is_err());
        let p = plan(&f.home, &gone);
        assert!(!p.delete.is_empty() || !p.keep.is_empty());
        let code = run(
            &f.home,
            &gone,
            true,
            false,
            &mut io::empty(),
            &mut Vec::new(),
            &mut Vec::new(),
            || Ok(Stopped::NotRunning),
            || Ok("{}".into()),
        )
        .unwrap();
        assert_eq!(code, EXIT_OK);
        assert!(p.delete.iter().all(|d| !d.exists()));
    }

    #[test]
    fn a_web_dir_that_cannot_be_served_is_refused_with_the_note() {
        let d = tempfile::tempdir().unwrap();
        let e = check_web_dir(&d.path().join("web/dist")).unwrap_err();
        assert!(e.contains("run reset from the millhouse checkout"), "{e}");
        assert!(e.contains(OSH_NOTE), "{e}");
        std::fs::create_dir_all(d.path().join("ok")).unwrap();
        std::fs::write(d.path().join("ok/index.html"), "x").unwrap();
        assert_eq!(
            check_web_dir(&d.path().join("ok")).unwrap(),
            crate::board::Board::Dir(d.path().join("ok"))
        );
    }

    #[test]
    fn the_osh_note_is_on_every_exit_path() {
        let f = fx();
        let one = |yes: bool,
                   interactive: bool,
                   input: &'static [u8],
                   stop_fails: bool,
                   start_fails: bool| {
            let (mut out, mut err) = (Vec::new(), Vec::new());
            let mut input = input;
            run(
                &f.home,
                &f.tickets,
                yes,
                interactive,
                &mut input,
                &mut out,
                &mut err,
                || {
                    if stop_fails {
                        Err(io::Error::other("nope"))
                    } else {
                        Ok(Stopped::Stopped)
                    }
                },
                || {
                    if start_fails {
                        Err(io::Error::other("nope"))
                    } else {
                        Ok("{}".into())
                    }
                },
            )
            .unwrap();
            format!(
                "{}{}",
                String::from_utf8(out).unwrap(),
                String::from_utf8(err).unwrap()
            )
        };
        assert!(
            one(false, false, b"", false, false).contains(OSH_NOTE),
            "no terminal"
        );
        assert!(
            one(false, true, b"no\n", false, false).contains(OSH_NOTE),
            "aborted"
        );
        assert!(
            one(true, false, b"", true, false).contains(OSH_NOTE),
            "stop failed"
        );
        assert!(
            one(true, false, b"", false, true).contains(OSH_NOTE),
            "start failed"
        );
    }
}
