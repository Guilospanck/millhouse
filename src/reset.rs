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

/// Refuse a folder reset must never empty: not a directory, `/`, or the user's home
/// folder (`user_home`, normally `$HOME`).
pub fn check_tickets_dir(tickets_dir: &Path, user_home: Option<&Path>) -> Result<(), String> {
    let real = std::fs::canonicalize(tickets_dir)
        .map_err(|e| format!("tickets_dir {}: {e}", tickets_dir.display()))?;
    if !real.is_dir() {
        return Err(format!("tickets_dir {} is not a directory", real.display()));
    }
    if real == Path::new("/") {
        return Err("tickets_dir is /: refusing".into());
    }
    if let Some(h) = user_home
        && std::fs::canonicalize(h).is_ok_and(|h| h == real)
    {
        return Err(format!(
            "tickets_dir is your home folder {}: refusing",
            real.display()
        ));
    }
    Ok(())
}

pub fn plan(home: &Path, tickets_dir: &Path) -> ResetPlan {
    let mut delete = Vec::new();
    let mut keep = Vec::new();
    // In the tickets folder: only what the store writes. Sorted, so the listing is stable.
    let mut entries: Vec<PathBuf> = std::fs::read_dir(tickets_dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| store::is_store_entry(&e.file_name().to_string_lossy()))
        .map(|e| e.path())
        .collect();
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
    // The id mark: keeping it means an id is never reused, so a leftover sandbox, branch or
    // pull request of an old ticket never meets a new ticket with the same id.
    let mark = tickets_dir.join(".next-id");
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
    writeln!(
        out,
        "  every other file in {} (only ticket files and their attachments go)",
        tickets_dir.display()
    )?;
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

/// Run the reset. `stop` stops the server and `start` starts it again (its result is the
/// line to print); both are injected so tests touch no real server. Returns the exit code:
/// 0 done, 1 aborted or failed, 2 refused (no terminal and no `--yes`).
#[allow(clippy::too_many_arguments)]
pub fn run(
    plan: &ResetPlan,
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
            "refusing: stdin is not a terminal; pass --yes to reset without asking"
        )?;
        return Ok(EXIT_REFUSED);
    }
    print_plan(plan, tickets_dir, out)?;
    if !yes {
        write!(out, "type reset to continue: ")?;
        out.flush()?;
        let mut line = String::new();
        input.read_line(&mut line)?;
        if line.trim() != "reset" {
            writeln!(out, "aborted; nothing was done")?;
            return Ok(EXIT_FAILED);
        }
    }
    match stop() {
        Ok(Stopped::NotRunning) => writeln!(out, "server not running")?,
        Ok(Stopped::Stopped) => writeln!(out, "server stopped")?,
        Ok(Stopped::Forced) => writeln!(out, "server stopped (forced)")?,
        Err(e) => {
            writeln!(err, "could not stop the server: {e}; nothing was deleted")?;
            return Ok(EXIT_FAILED);
        }
    }
    let mut code = EXIT_OK;
    for p in &plan.delete {
        match remove(p) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => {
                writeln!(err, "could not delete {}: {e}", p.display())?;
                code = EXIT_FAILED;
            }
        }
    }
    writeln!(out, "deleted {} path(s)", plan.delete.len())?;
    match start() {
        Ok(line) => {
            writeln!(out, "{line}")?;
            writeln!(out, "{OSH_NOTE}")?;
        }
        Err(e) => {
            writeln!(err, "could not start the server again: {e}")?;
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
        for n in ["notes.md", "T-x.md", "photos", ".next-id"] {
            assert!(!del.contains(&n.to_string()), "{del:?}");
        }
        let code = run(
            &p,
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
        assert!(f.tickets.join(".next-id").exists() && f.tickets.exists());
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
        assert!(check_tickets_dir(&f.tickets.join("nope"), None).is_err());
        assert!(check_tickets_dir(&f.tickets, Some(&f.home)).is_ok());
    }

    #[test]
    fn nothing_is_deleted_when_stop_fails() {
        let f = fx();
        let p = plan(&f.home, &f.tickets);
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let code = run(
            &p,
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
            &p,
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
    fn confirmation_must_be_reset() {
        let f = fx();
        let p = plan(&f.home, &f.tickets);
        let mut out = Vec::new();
        let code = run(
            &p,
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
            &p,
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
        let p = plan(&f.home, &f.tickets);
        let mut out = Vec::new();
        run(
            &p,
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
}
