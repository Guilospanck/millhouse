//! Menu state and key handling. Everything slow runs on worker threads and talks
//! back through one channel; the UI thread only ever drains it.

use crate::actions::{Action, BUILD_RUST, Do, WEB_BUILD, WEB_INSTALL, Which, catalogue};
use crate::proc::{Finite, Managed, Msg, Tx, run_command, say};
use crate::status::{self, Status};
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use std::cell::Cell;
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, channel};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

pub const LOG_CAP: usize = 5000;

/// How long quitting waits for a finite action to end: its runner's grace
/// before SIGKILL, plus a margin.
const FINITE_STOP_WAIT: Duration = Duration::from_secs(5);

/// Output ring buffer. `scrolled` counts lines above the bottom; 0 follows it.
#[derive(Default)]
pub struct Log {
    lines: VecDeque<String>,
    up: usize,
}

impl Log {
    pub fn push(&mut self, line: String) {
        if self.lines.len() == LOG_CAP {
            self.lines.pop_front();
        }
        self.lines.push_back(line);
        // Scrolled up: keep the same lines in view as new ones arrive.
        if self.up > 0 {
            self.up = (self.up + 1).min(self.lines.len() - 1);
        }
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.lines.len()
    }

    #[cfg(test)]
    pub fn get(&self, i: usize) -> Option<&str> {
        self.lines.get(i).map(String::as_str)
    }

    pub fn scrolled(&self) -> usize {
        self.up
    }

    pub fn scroll_up(&mut self, n: usize) {
        self.up = (self.up + n).min(self.lines.len().saturating_sub(1));
    }

    pub fn scroll_down(&mut self, n: usize) {
        self.up = self.up.saturating_sub(n);
    }

    pub fn clear(&mut self) {
        self.lines.clear();
        self.up = 0;
    }

    /// The `height` lines ending `scrolled` lines above the bottom.
    pub fn window(&self, height: usize) -> impl Iterator<Item = &str> {
        let end = self.lines.len().saturating_sub(self.up);
        let start = end.saturating_sub(height);
        self.lines.range(start..end).map(String::as_str)
    }
}

pub enum Mode {
    Normal,
    /// Waiting for y/n about action `idx`.
    Confirm(usize),
    /// Typing the tickets folder for the first server start.
    Input(String),
}

/// What a finite action does on its worker thread.
struct Plan {
    label: String,
    steps: Vec<Vec<String>>,
    then: Option<(Which, Vec<String>)>,
}

fn sv(a: &[&str]) -> Vec<String> {
    a.iter().map(|s| s.to_string()).collect()
}

pub struct App {
    pub root: PathBuf,
    pub home: PathBuf,
    pub actions: Vec<Action>,
    pub selected: usize,
    pub log: Log,
    pub status: Status,
    /// The finite action that is running.
    pub busy: Option<String>,
    pub mode: Mode,
    pub server: Managed,
    pub web: Managed,
    pub quit: bool,
    pub tick_n: usize,
    /// Rows the log pane showed at the last draw (the size of a page).
    pub log_h: Cell<usize>,
    pub tx: Tx,
    rx: Receiver<Msg>,
    finite: Arc<Finite>,
    cancel: Arc<AtomicBool>,
    probing: bool,
    /// Background stops of managed children (see `Managed::stop_in_background`).
    stopping: Vec<JoinHandle<()>>,
}

impl App {
    pub fn new(root: PathBuf, home: PathBuf) -> App {
        let (tx, rx) = channel();
        App {
            root,
            home,
            actions: catalogue(),
            selected: 0,
            log: Log::default(),
            status: Status::default(),
            busy: None,
            mode: Mode::Normal,
            server: Managed::new(),
            web: Managed::new(),
            quit: false,
            tick_n: 0,
            log_h: Cell::new(10),
            tx,
            rx,
            finite: Arc::default(),
            cancel: Arc::new(AtomicBool::new(false)),
            probing: false,
            stopping: Vec::new(),
        }
    }

    fn say(&mut self, s: impl Into<String>) {
        self.log.push(s.into());
    }

    /// Probe in the background; `full` also asks `claude` about the registration.
    pub fn refresh(&mut self, full: bool) {
        if self.probing {
            return;
        }
        self.probing = true;
        let mcp = if full { None } else { Some(self.status.mcp) };
        status::spawn_probe(self.tx.clone(), self.root.clone(), self.home.clone(), mcp);
    }

    /// Drain what the worker threads sent.
    pub fn pump(&mut self) {
        while let Ok(m) = self.rx.try_recv() {
            self.handle_msg(m);
        }
    }

    pub fn handle_msg(&mut self, m: Msg) {
        match m {
            Msg::Line(l) => self.log.push(l),
            Msg::Status(s) => {
                self.status = s;
                self.probing = false;
            }
            Msg::Finished { label, ok, detail } => {
                self.busy = None;
                if ok {
                    self.say(format!("== {label}: done"));
                } else {
                    self.say(format!("== {label}: FAILED ({detail})"));
                }
                self.refresh(true);
            }
            Msg::StartManaged(which, argv) => {
                let (name, m) = match which {
                    Which::Server => ("server", &mut self.server),
                    Which::Web => ("web dev server", &mut self.web),
                };
                // An earlier run that exited by itself: stop what it left
                // without waiting for it here.
                if m.pid().is_none()
                    && let Some(h) = m.stop_in_background(|_| {})
                {
                    self.stopping.push(h);
                }
                match m.start(&self.tx, &argv, &self.root) {
                    Ok(pid) => self.log.push(format!("== {name} started (pid {pid})")),
                    Err(e) => self.log.push(format!("== {name} did not start: {e}")),
                }
                self.refresh(false);
            }
            Msg::Stopped { name, any } => {
                if any {
                    self.say(format!("== {name} stopped"));
                } else {
                    self.say(format!("{name} is not running (from this menu)"));
                }
                self.refresh(false);
            }
        }
    }

    /// Called every loop turn (about 10 times a second).
    pub fn tick(&mut self) {
        self.tick_n += 1;
        let mut exited = false;
        for (name, m) in [
            ("server", &mut self.server),
            ("web dev server", &mut self.web),
        ] {
            if let Some(st) = m.poll_exit() {
                self.log.push(format!("== {name} exited by itself: {st}"));
                exited = true;
            }
        }
        self.stopping.retain(|h| !h.is_finished());
        let running = self.server.pid().is_some() || self.web.pid().is_some();
        if exited || (running && self.tick_n.is_multiple_of(30)) {
            self.refresh(false);
        }
    }

    /// Start stopping every child and return at once: the UI thread never waits
    /// for a stubborn one. Each gets SIGTERM, then SIGKILL after the grace (the
    /// finite action's from its runner thread), and no later step starts. Safe
    /// to call twice.
    pub fn begin_shutdown(&mut self) {
        self.cancel.store(true, Ordering::SeqCst);
        self.finite.close();
        for m in [&mut self.server, &mut self.web] {
            if let Some(h) = m.stop_in_background(|_| {}) {
                self.stopping.push(h);
            }
        }
    }

    /// Whether a child is still being stopped.
    pub fn still_stopping(&self) -> bool {
        self.finite.running() || self.stopping.iter().any(|h| !h.is_finished())
    }

    /// Stop every child and wait until they are gone (bounded by the grace).
    /// Called after the terminal is restored. Safe to call twice.
    pub fn shutdown(&mut self) {
        self.begin_shutdown();
        for h in self.stopping.drain(..) {
            let _ = h.join();
        }
        let end = Instant::now() + FINITE_STOP_WAIT;
        while self.finite.running() && Instant::now() < end {
            thread::sleep(Duration::from_millis(20));
        }
    }

    /// Stop a managed child on a background thread; `Msg::Stopped` reports it.
    fn stop_managed(&mut self, which: Which) {
        let (name, m) = match which {
            Which::Server => ("server", &mut self.server),
            Which::Web => ("web dev server", &mut self.web),
        };
        let tx = self.tx.clone();
        match m.stop_in_background(move |any| {
            let _ = tx.send(Msg::Stopped { name, any });
        }) {
            Some(h) => {
                self.stopping.push(h);
                self.say(format!("stopping the {name}..."));
            }
            None => self.say(format!("{name} is not running (from this menu)")),
        }
    }

    pub fn handle_key(&mut self, k: KeyEvent) {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        if ctrl && k.code == KeyCode::Char('c') {
            self.quit_now();
            return;
        }
        match &mut self.mode {
            Mode::Normal => {}
            Mode::Confirm(idx) => {
                let idx = *idx;
                self.mode = Mode::Normal;
                if matches!(k.code, KeyCode::Char('y' | 'Y')) {
                    self.run_action(idx);
                } else {
                    self.say("cancelled");
                }
                return;
            }
            Mode::Input(buf) => {
                match k.code {
                    KeyCode::Esc => {
                        self.mode = Mode::Normal;
                        self.say("cancelled");
                    }
                    KeyCode::Enter if !buf.trim().is_empty() => {
                        let dir = buf.trim().to_string();
                        self.mode = Mode::Normal;
                        self.begin_server(Some(dir));
                    }
                    KeyCode::Backspace => {
                        buf.pop();
                    }
                    KeyCode::Char(c) if !ctrl => buf.push(c),
                    _ => {}
                }
                return;
            }
        }
        let page = self.log_h.get().max(2) - 1;
        match k.code {
            KeyCode::Up | KeyCode::Char('k') => self.selected = self.selected.saturating_sub(1),
            KeyCode::Down | KeyCode::Char('j') => {
                self.selected = (self.selected + 1).min(self.actions.len() - 1)
            }
            KeyCode::Enter => self.activate(self.selected),
            KeyCode::Char('r') if !ctrl => {
                self.refresh(true);
            }
            KeyCode::PageUp => self.log.scroll_up(page),
            KeyCode::PageDown => self.log.scroll_down(page),
            KeyCode::Char('u') if ctrl => self.log.scroll_up(page / 2),
            KeyCode::Char('d') if ctrl => self.log.scroll_down(page / 2),
            KeyCode::Char('c') if !ctrl => self.log.clear(),
            KeyCode::Char('x') if !ctrl => self.cancel_running(),
            KeyCode::Char('q') | KeyCode::Esc => self.quit_now(),
            _ => {}
        }
    }

    /// Stop the running finite action (and the steps after it).
    fn cancel_running(&mut self) {
        let Some(b) = self.busy.clone() else {
            self.say("nothing to cancel");
            return;
        };
        self.cancel.store(true, Ordering::SeqCst);
        self.finite.cancel();
        self.say(format!("cancelling {b}..."));
    }

    fn quit_now(&mut self) {
        self.begin_shutdown();
        self.quit = true;
    }

    fn busy_note(&mut self) -> bool {
        match self.busy.clone() {
            Some(b) => {
                self.say(format!("busy: {b} is still running"));
                true
            }
            None => false,
        }
    }

    fn activate(&mut self, idx: usize) {
        let what = self.actions[idx].what;
        if what.is_finite() && self.busy_note() {
            return;
        }
        if let Some(q) = self.actions[idx].confirm {
            self.say(q);
            self.mode = Mode::Confirm(idx);
            return;
        }
        self.run_action(idx);
    }

    fn run_action(&mut self, idx: usize) {
        match self.actions[idx].what {
            Do::Run(recipe) => {
                let label = self.actions[idx].label.to_string();
                self.start_plan(Plan {
                    label,
                    steps: vec![sv(&["just", recipe])],
                    then: None,
                });
            }
            Do::StartServer => {
                if let Some(pid) = self.server.pid() {
                    self.say(format!("server already running (pid {pid})"));
                } else if self.home.join("config.toml").is_file() {
                    self.begin_server(None);
                } else {
                    self.say("no config yet: type the tickets folder and press Enter");
                    self.mode = Mode::Input(String::new());
                }
            }
            Do::StopServer => self.stop_managed(Which::Server),
            Do::StartWeb => {
                if let Some(pid) = self.web.pid() {
                    self.say(format!("web dev server already running (pid {pid})"));
                    return;
                }
                let mut steps = vec![];
                if !self.root.join("web/node_modules").is_dir() {
                    steps.push(sv(&["just", WEB_INSTALL]));
                }
                self.start_plan(Plan {
                    label: "Start web dev server".into(),
                    steps,
                    then: Some((Which::Web, sv(&["pnpm", "--dir", "web", "dev"]))),
                });
            }
            Do::StopWeb => self.stop_managed(Which::Web),
        }
    }

    /// Build what is missing, then run the release binary itself (not a wrapper),
    /// so stopping it stops the real server.
    fn begin_server(&mut self, tickets_dir: Option<String>) {
        if self.busy_note() {
            return;
        }
        let mut steps = vec![];
        if !self.root.join("web/dist/index.html").is_file() {
            steps.push(sv(&["just", WEB_BUILD]));
        }
        steps.push(sv(&["just", BUILD_RUST]));
        let bin = self.root.join("target/release/millhouse");
        let mut argv = vec![bin.to_string_lossy().into_owned(), "serve".to_string()];
        if let Some(dir) = tickets_dir {
            argv.push("--tickets-dir".into());
            argv.push(self.expand_dir(&dir));
        }
        self.start_plan(Plan {
            label: "Start server".into(),
            steps,
            then: Some((Which::Server, argv)),
        });
    }

    /// `~/x` and relative folders become absolute (the server resolves a relative
    /// one against its own working directory, which is the repo root).
    fn expand_dir(&self, dir: &str) -> String {
        let p = match (dir.strip_prefix("~/"), std::env::var_os("HOME")) {
            (Some(rest), Some(h)) => PathBuf::from(h).join(rest),
            _ => self.root.join(dir),
        };
        p.to_string_lossy().into_owned()
    }

    fn start_plan(&mut self, plan: Plan) {
        self.busy = Some(plan.label.clone());
        self.cancel.store(false, Ordering::SeqCst);
        let (tx, root, slot) = (self.tx.clone(), self.root.clone(), self.finite.clone());
        let cancel = self.cancel.clone();
        thread::spawn(move || {
            let mut failure = None;
            for step in &plan.steps {
                if cancel.load(Ordering::SeqCst) {
                    failure = Some("cancelled".to_string());
                    break;
                }
                if let Err(e) = run_command(&tx, step, &root, &slot) {
                    failure = Some(e);
                    break;
                }
            }
            match failure {
                None => {
                    if let Some((which, argv)) = plan.then {
                        let _ = tx.send(Msg::StartManaged(which, argv));
                    }
                    let _ = tx.send(Msg::Finished {
                        label: plan.label,
                        ok: true,
                        detail: String::new(),
                    });
                }
                Some(detail) => {
                    say(&tx, format!("exit: {detail}"));
                    let _ = tx.send(Msg::Finished {
                        label: plan.label,
                        ok: false,
                        detail,
                    });
                }
            }
        });
    }
}

impl Drop for App {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn log_keeps_the_newest_5000_lines() {
        let mut l = Log::default();
        for i in 0..LOG_CAP + 25 {
            l.push(format!("line {i}"));
        }
        assert_eq!(l.len(), LOG_CAP);
        assert_eq!(l.get(0), Some("line 25"));
        assert_eq!(l.get(LOG_CAP - 1), Some(&*format!("line {}", LOG_CAP + 24)));
    }

    #[test]
    fn log_follows_the_bottom_unless_scrolled() {
        let mut l = Log::default();
        for i in 0..10 {
            l.push(i.to_string());
        }
        assert_eq!(l.scrolled(), 0);
        l.scroll_up(3);
        assert_eq!(l.scrolled(), 3);
        l.push("new".into());
        assert_eq!(l.scrolled(), 4, "view stays on the same lines");
        l.scroll_up(1000);
        assert_eq!(l.scrolled(), 10, "clamped to the oldest line");
        l.scroll_down(1000);
        assert_eq!(l.scrolled(), 0);
        l.clear();
        assert_eq!(l.len(), 0);
    }

    // ---- key handling ----

    use ratatui::crossterm::event::{KeyEventKind, KeyEventState};

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent {
            code,
            modifiers: KeyModifiers::NONE,
            kind: KeyEventKind::Press,
            state: KeyEventState::NONE,
        }
    }

    fn ctrl(c: char) -> KeyEvent {
        KeyEvent {
            modifiers: KeyModifiers::CONTROL,
            ..key(KeyCode::Char(c))
        }
    }

    fn app() -> App {
        let dir = std::env::temp_dir().join("millhouse-go-test-nonexistent");
        App::new(dir.clone(), dir)
    }

    fn log_text(a: &App) -> String {
        a.log.window(100).collect::<Vec<_>>().join("\n")
    }

    #[test]
    fn up_down_j_k_move_within_bounds() {
        let mut a = app();
        a.handle_key(key(KeyCode::Up));
        assert_eq!(a.selected, 0);
        a.handle_key(key(KeyCode::Down));
        a.handle_key(key(KeyCode::Char('j')));
        assert_eq!(a.selected, 2);
        a.handle_key(key(KeyCode::Char('k')));
        a.handle_key(key(KeyCode::Up));
        assert_eq!(a.selected, 0);
        for _ in 0..100 {
            a.handle_key(key(KeyCode::Down));
        }
        assert_eq!(a.selected, a.actions.len() - 1);
    }

    fn select(a: &mut App, label: &str) {
        a.selected = a.actions.iter().position(|x| x.label == label).unwrap();
    }

    #[test]
    fn enter_on_a_finite_action_while_busy_says_busy() {
        let mut a = app();
        a.busy = Some("Build".into());
        select(&mut a, "Test everything");
        a.handle_key(key(KeyCode::Enter));
        assert!(
            log_text(&a).contains("busy: Build is still running"),
            "{}",
            log_text(&a)
        );
        assert_eq!(a.busy.as_deref(), Some("Build"), "nothing new started");
        // The confirm question is not asked while busy either.
        select(&mut a, "Clean");
        a.handle_key(key(KeyCode::Enter));
        assert!(matches!(a.mode, Mode::Normal));
    }

    #[test]
    fn clean_asks_first_and_n_cancels() {
        let mut a = app();
        select(&mut a, "Clean");
        a.handle_key(key(KeyCode::Enter));
        assert!(matches!(a.mode, Mode::Confirm(_)));
        assert!(log_text(&a).contains("Remove build output? y/n"));
        a.handle_key(key(KeyCode::Char('n')));
        assert!(matches!(a.mode, Mode::Normal));
        assert!(a.busy.is_none());
        assert!(log_text(&a).contains("cancelled"));
    }

    #[test]
    fn first_server_start_without_config_asks_for_the_folder() {
        let mut a = app();
        select(&mut a, "Start server");
        a.handle_key(key(KeyCode::Enter));
        assert!(matches!(a.mode, Mode::Input(_)));
        for c in "~/t".chars() {
            a.handle_key(key(KeyCode::Char(c)));
        }
        a.handle_key(key(KeyCode::Backspace));
        match &a.mode {
            Mode::Input(b) => assert_eq!(b, "~/"),
            _ => panic!("not in input mode"),
        }
        a.handle_key(key(KeyCode::Esc));
        assert!(matches!(a.mode, Mode::Normal));
        assert!(!a.quit, "Esc in the popup does not quit");
    }

    #[test]
    fn x_with_nothing_running_says_so() {
        let mut a = app();
        a.handle_key(key(KeyCode::Char('x')));
        assert!(log_text(&a).contains("nothing to cancel"));
    }

    #[test]
    fn x_cancels_a_running_action_and_the_menu_recovers() {
        let mut a = app();
        a.root = std::env::current_dir().unwrap();
        // A plan with a long first step and a second step that must never run.
        a.start_plan(Plan {
            label: "Long".into(),
            steps: vec![sv(&["sleep", "30"]), sv(&["echo", "second-step-ran"])],
            then: None,
        });
        let end = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while !a.finite.running() {
            assert!(std::time::Instant::now() < end);
            thread::sleep(std::time::Duration::from_millis(10));
        }
        a.handle_key(key(KeyCode::Char('x')));
        let end = std::time::Instant::now() + std::time::Duration::from_secs(8);
        while a.busy.is_some() {
            a.pump();
            assert!(
                std::time::Instant::now() < end,
                "still busy: {}",
                log_text(&a)
            );
            thread::sleep(std::time::Duration::from_millis(20));
        }
        let t = log_text(&a);
        assert!(t.contains("FAILED"), "{t}");
        assert!(!t.contains("second-step-ran"), "{t}");
    }

    #[test]
    fn quit_kills_a_finite_action_that_ignores_sigterm() {
        let mut a = app();
        a.root = std::env::current_dir().unwrap();
        a.start_plan(Plan {
            label: "Stubborn".into(),
            steps: vec![
                sv(&[
                    "sh",
                    "-c",
                    "trap '' TERM; echo ready; while :; do sleep 1; done",
                ]),
                sv(&["sh", "-c", "echo second-step-ran; sleep 30"]),
            ],
            then: None,
        });
        let end = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !log_text(&a).contains("ready") {
            a.pump();
            assert!(std::time::Instant::now() < end, "{}", log_text(&a));
            thread::sleep(std::time::Duration::from_millis(20));
        }
        let pid = a.finite.pgid();
        a.handle_key(key(KeyCode::Char('q')));
        assert!(a.quit);
        let end = std::time::Instant::now() + std::time::Duration::from_secs(5);
        // SAFETY: signal 0 only checks that the process exists.
        while unsafe { libc::kill(pid, 0) } == 0 && std::time::Instant::now() < end {
            thread::sleep(std::time::Duration::from_millis(20));
        }
        let survived = unsafe { libc::kill(pid, 0) } == 0;
        if survived {
            // Do not leave it behind (the test failed anyway).
            unsafe { libc::kill(-pid, libc::SIGKILL) };
        }
        assert!(!survived, "a SIGTERM-proof action outlived quit");
        thread::sleep(std::time::Duration::from_millis(300));
        a.pump();
        assert!(
            !log_text(&a).contains("second-step-ran"),
            "{}",
            log_text(&a)
        );
        assert!(!a.finite.running());
    }

    #[test]
    fn the_board_line_of_a_started_server_is_hidden_in_the_log() {
        let mut a = app();
        let tx = a.tx.clone();
        a.server
            .start(
                &tx,
                &sv(&[
                    "sh",
                    "-c",
                    "echo 'board: http://127.0.0.1:7878/#token=SECRET123'",
                ]),
                std::path::Path::new("."),
            )
            .unwrap();
        let end = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while !log_text(&a).contains("board:") {
            a.pump();
            assert!(std::time::Instant::now() < end);
            thread::sleep(std::time::Duration::from_millis(20));
        }
        let t = log_text(&a);
        assert!(
            t.contains("#token=<hidden>") && !t.contains("SECRET123"),
            "{t}"
        );
    }

    #[test]
    fn folders_are_made_absolute() {
        let a = app();
        assert!(
            a.expand_dir("rel/x")
                .ends_with("millhouse-go-test-nonexistent/rel/x")
        );
        assert_eq!(a.expand_dir("/abs/x"), "/abs/x");
        assert_eq!(
            a.expand_dir("/tmp/a b"),
            "/tmp/a b",
            "spaces stay in one argument"
        );
    }

    #[test]
    fn page_keys_and_c_work_on_the_log() {
        let mut a = app();
        for i in 0..100 {
            a.log.push(i.to_string());
        }
        a.handle_key(key(KeyCode::PageUp));
        assert!(a.log.scrolled() > 0);
        a.handle_key(key(KeyCode::PageDown));
        assert_eq!(a.log.scrolled(), 0);
        a.handle_key(ctrl('u'));
        assert!(a.log.scrolled() > 0);
        a.handle_key(ctrl('d'));
        assert_eq!(a.log.scrolled(), 0);
        a.handle_key(key(KeyCode::Char('c')));
        assert_eq!(a.log.len(), 0);
    }

    fn quit_stops_children_with(k: KeyEvent) {
        let mut a = app();
        let tx = a.tx.clone();
        let pid = a
            .server
            .start(
                &tx,
                &sv(&["sh", "-c", "sleep 30 & wait"]),
                std::path::Path::new("."),
            )
            .unwrap() as i32;
        let web = a
            .web
            .start(&tx, &sv(&["sleep", "30"]), std::path::Path::new("."))
            .unwrap() as i32;
        a.handle_key(k);
        assert!(a.quit);
        assert_eq!(a.server.pid(), None);
        assert_eq!(a.web.pid(), None);
        for p in [pid, web] {
            let end = std::time::Instant::now() + std::time::Duration::from_secs(3);
            // SAFETY: signal 0 only checks that the process exists; waitpid with WNOHANG
            // reaps it if it already ended (an unreaped child still answers signal 0).
            while unsafe { libc::kill(p, 0) } == 0 && std::time::Instant::now() < end {
                unsafe { libc::waitpid(p, std::ptr::null_mut(), libc::WNOHANG) };
                thread::sleep(std::time::Duration::from_millis(20));
            }
            assert_ne!(unsafe { libc::kill(p, 0) }, 0, "pid {p} still alive");
        }
    }

    #[test]
    fn q_stops_children_and_quits() {
        quit_stops_children_with(key(KeyCode::Char('q')));
    }

    #[test]
    fn esc_stops_children_and_quits() {
        quit_stops_children_with(key(KeyCode::Esc));
    }

    #[test]
    fn ctrl_c_stops_children_and_quits() {
        quit_stops_children_with(ctrl('c'));
    }

    #[test]
    fn quit_returns_at_once_and_shutdown_still_stops_a_stubborn_child() {
        let mut a = app();
        let tx = a.tx.clone();
        let pid = a
            .server
            .start(
                &tx,
                &sv(&[
                    "sh",
                    "-c",
                    "trap '' TERM; echo ready; while :; do sleep 1; done",
                ]),
                std::path::Path::new("."),
            )
            .unwrap() as i32;
        let end = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !log_text(&a).contains("ready") {
            a.pump();
            assert!(std::time::Instant::now() < end, "{}", log_text(&a));
            thread::sleep(std::time::Duration::from_millis(20));
        }
        let t = std::time::Instant::now();
        a.handle_key(key(KeyCode::Char('q')));
        let took = t.elapsed();
        assert!(a.quit);
        assert!(
            took < std::time::Duration::from_millis(500),
            "quit froze the menu for {took:?}"
        );
        a.shutdown();
        // SAFETY: signal 0 only checks that the process exists.
        assert_ne!(unsafe { libc::kill(pid, 0) }, 0, "stubborn child survived");
    }

    #[test]
    fn stop_server_does_not_wait_and_reports_when_done() {
        let mut a = app();
        let tx = a.tx.clone();
        a.server
            .start(&tx, &sv(&["sleep", "30"]), std::path::Path::new("."))
            .unwrap();
        select(&mut a, "Stop server");
        a.handle_key(key(KeyCode::Enter));
        assert_eq!(a.server.pid(), None);
        let end = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !log_text(&a).contains("== server stopped") {
            a.pump();
            assert!(std::time::Instant::now() < end, "{}", log_text(&a));
            thread::sleep(std::time::Duration::from_millis(20));
        }
        a.handle_key(key(KeyCode::Enter));
        assert!(log_text(&a).contains("server is not running (from this menu)"));
    }

    #[test]
    fn dropping_the_app_stops_children() {
        let mut a = app();
        let tx = a.tx.clone();
        let pid = a
            .server
            .start(&tx, &sv(&["sleep", "30"]), std::path::Path::new("."))
            .unwrap() as i32;
        drop(a);
        let end = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while unsafe { libc::kill(pid, 0) } == 0 && std::time::Instant::now() < end {
            thread::sleep(std::time::Duration::from_millis(20));
        }
        assert_ne!(unsafe { libc::kill(pid, 0) }, 0);
    }

    #[test]
    fn a_child_that_exits_by_itself_is_logged() {
        let mut a = app();
        let tx = a.tx.clone();
        a.server
            .start(&tx, &sv(&["sh", "-c", "exit 4"]), std::path::Path::new("."))
            .unwrap();
        let end = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while a.server.pid().is_some() && std::time::Instant::now() < end {
            a.tick();
            thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(
            log_text(&a).contains("server exited by itself"),
            "{}",
            log_text(&a)
        );
    }
}
