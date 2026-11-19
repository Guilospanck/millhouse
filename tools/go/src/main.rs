//! `just go`: a terminal menu over the `just` recipes of this repository.
//! Developer tool, not part of the product. Unix only (macOS first, Linux second).

mod actions;
mod app;
mod proc;
mod status;
mod ui;

use app::App;
use ratatui::crossterm::event::{self, Event, KeyEventKind};
use signal_hook::consts::{SIGHUP, SIGINT, SIGQUIT, SIGTERM};
use std::io;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// The repository root: the nearest folder upwards that holds this tool.
fn find_root() -> io::Result<PathBuf> {
    let start = std::env::current_dir()?;
    start
        .ancestors()
        .find(|d| d.join("justfile").is_file() && d.join("tools/go/Cargo.toml").is_file())
        .map(PathBuf::from)
        .ok_or_else(|| io::Error::other("run this from inside the millhouse repository (just go)"))
}

/// Set by SIGHUP (terminal closed), SIGTERM, SIGINT and SIGQUIT. The children run
/// in their own process groups, so none of these reaches them: the loop must see
/// the flag and stop them itself.
fn install_signals(flag: &Arc<AtomicBool>) -> io::Result<()> {
    for sig in [SIGHUP, SIGTERM, SIGINT, SIGQUIT] {
        signal_hook::flag::register(sig, Arc::clone(flag))?;
    }
    Ok(())
}

/// Run `step` until the app quits, a signal arrives or a step fails; then always
/// start stopping the children, whichever way the loop ended (without waiting:
/// `main` waits for them once the terminal is restored).
fn run_app(
    app: &mut App,
    stop: &AtomicBool,
    mut step: impl FnMut(&mut App) -> io::Result<()>,
) -> io::Result<()> {
    let mut result = Ok(());
    while !app.quit && !stop.load(Ordering::SeqCst) {
        if let Err(e) = step(app) {
            result = Err(e);
            break;
        }
    }
    app.begin_shutdown();
    result
}

fn step(terminal: &mut ratatui::DefaultTerminal, app: &mut App) -> io::Result<()> {
    app.pump();
    terminal.draw(|f| ui::draw(f, app))?;
    if event::poll(Duration::from_millis(100))?
        && let Event::Key(k) = event::read()?
        && k.kind == KeyEventKind::Press
    {
        app.handle_key(k);
    }
    app.tick();
    Ok(())
}

fn main() -> io::Result<()> {
    let root = find_root()?;
    let home = status::home_dir()
        .ok_or_else(|| io::Error::other("neither MILLHOUSE_HOME nor HOME is set"))?;
    let stop = Arc::new(AtomicBool::new(false));
    install_signals(&stop)?;
    let mut app = App::new(root, home);
    app.refresh(true);
    app.log.push(
        "millhouse go: pick an action and press Enter. Everything runs through `just`.".into(),
    );
    // `init` also installs a panic hook that restores the terminal; the app's Drop
    // stops the children while the panic unwinds.
    let mut terminal = ratatui::init();
    let result = run_app(&mut app, &stop, |app| step(&mut terminal, app));
    ratatui::restore();
    // The terminal is back; now wait (bounded) until no child is left.
    if app.still_stopping() {
        eprintln!("millhouse go: stopping children...");
    }
    app.shutdown();
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn alive(pid: i32) -> bool {
        // SAFETY: signal 0 only checks that the process exists.
        unsafe { libc::kill(pid, 0) == 0 }
    }

    #[test]
    fn signals_set_the_flag() {
        for sig in [SIGHUP, SIGTERM, SIGINT, SIGQUIT] {
            let flag = Arc::new(AtomicBool::new(false));
            install_signals(&flag).unwrap();
            assert!(!flag.load(Ordering::SeqCst));
            // SAFETY: raises a signal that now has a flag-setting handler.
            unsafe { libc::raise(sig) };
            let end = std::time::Instant::now() + Duration::from_secs(2);
            while !flag.load(Ordering::SeqCst) {
                assert!(
                    std::time::Instant::now() < end,
                    "signal {sig} did not set the flag"
                );
                std::thread::sleep(Duration::from_millis(5));
            }
        }
    }

    fn app_with_child() -> (App, i32) {
        let dir = std::env::temp_dir().join("millhouse-go-test-nonexistent");
        let mut app = App::new(dir.clone(), dir);
        let tx = app.tx.clone();
        let pid = app
            .server
            .start(
                &tx,
                &["sleep".to_string(), "30".to_string()],
                Path::new("."),
            )
            .unwrap() as i32;
        (app, pid)
    }

    fn wait_dead(pid: i32) -> bool {
        let end = std::time::Instant::now() + Duration::from_secs(3);
        while alive(pid) && std::time::Instant::now() < end {
            std::thread::sleep(Duration::from_millis(20));
        }
        !alive(pid)
    }

    #[test]
    fn the_loop_returns_and_stops_children_when_the_flag_is_set() {
        let (mut app, pid) = app_with_child();
        let stop = AtomicBool::new(false);
        let mut turns = 0;
        let r = run_app(&mut app, &stop, |_| {
            turns += 1;
            if turns == 3 {
                stop.store(true, Ordering::SeqCst);
            }
            Ok(())
        });
        assert!(r.is_ok());
        assert_eq!(turns, 3);
        assert_eq!(app.server.pid(), None);
        assert!(wait_dead(pid));
    }

    #[test]
    fn a_failing_step_such_as_eio_after_sighup_still_stops_children() {
        let (mut app, pid) = app_with_child();
        let stop = AtomicBool::new(false);
        let r = run_app(&mut app, &stop, |_| {
            Err(io::Error::from_raw_os_error(libc::EIO))
        });
        assert!(r.is_err());
        assert!(wait_dead(pid));
    }

    #[test]
    fn a_flag_already_set_never_runs_a_step() {
        let (mut app, pid) = app_with_child();
        let stop = AtomicBool::new(true);
        let r = run_app(&mut app, &stop, |_| panic!("no step expected"));
        assert!(r.is_ok());
        assert!(wait_dead(pid));
    }
}
