use super::*;
use crate::config::Config;
use crate::osh::OshError;
use crate::programs::Places;
use crate::setup::guided::{ClaudeLink, ProviderAdd, ServerStart};
use crate::setup::{FakeProbe, FakeShell, Output, Shell};
use crate::setup_state::StepResult;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::backend::TestBackend;
use serde_json::{Value, json};
use std::os::unix::fs::PermissionsExt;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use tokio::time::timeout;

const LIMIT: Duration = Duration::from_secs(10);
const TOKEN: &str = "sk-ant-oat01-secretsecretsecret";

struct Shared(Arc<FakeShell>);
impl Shell for Shared {
    fn run(&self, p: &Path, a: &[&str], i: bool) -> io::Result<Output> {
        self.0.run(p, a, i)
    }
}

/// Providers missing until the fake provider has been given a token.
struct Flip(Arc<AtomicBool>);
impl OptionsSource for Flip {
    async fn sandbox_options(&self) -> Result<Value, OshError> {
        Ok(if self.0.load(Ordering::SeqCst) {
            json!({
                "providers_to_name": [{"provider": "claude-code", "needs_credential": true}],
                "providers_existing": [{"provider": "claude-code", "type": "claude"}],
                "images": [{"image": "claude-code:latest", "built": true}],
            })
        } else {
            json!({
                "providers_to_name": [{"provider": "claude-code", "needs_credential": true}],
                "providers_existing": [],
            })
        })
    }
}

/// A pre-check that finds every token works.
struct Works;
impl crate::claude_precheck::TokenPrecheck for Works {
    fn precheck<'a>(
        &'a self,
        _: &'a str,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = crate::claude_precheck::Precheck> + Send + 'a>,
    > {
        Box::pin(async { crate::claude_precheck::Precheck::Works })
    }
}

struct Provider(Arc<AtomicBool>);
impl ProviderAdd for Provider {
    fn add(&self, _: &str, _: &str) -> Result<(), String> {
        self.0.store(true, Ordering::SeqCst);
        Ok(())
    }
    fn update(&self, _: &str, _: &str) -> Result<(), String> {
        self.0.store(true, Ordering::SeqCst);
        Ok(())
    }
}

/// Running once started. With a gate, `start` says it began, then waits for the gate.
struct Server {
    starts: Arc<AtomicU32>,
    gate: Option<std::sync::Mutex<(std::sync::mpsc::Sender<()>, std::sync::mpsc::Receiver<()>)>>,
}
impl ServerStart for Server {
    fn running(&self, _: &Path) -> bool {
        self.starts.load(Ordering::SeqCst) > 0
    }
    fn start(&self, _: &Path) -> Result<(), String> {
        if let Some(g) = &self.gate {
            let g = g.lock().unwrap();
            let _ = g.0.send(());
            let _ = g.1.recv_timeout(LIMIT);
        }
        self.starts.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

/// Registered once added, as the real `claude mcp add-json` does.
struct Claude(AtomicBool);
impl ClaudeLink for Claude {
    fn registered(&self, _: &Path) -> Result<bool, String> {
        Ok(self.0.load(Ordering::SeqCst))
    }
    fn add(&self, _: &Path) -> Result<String, String> {
        self.0.store(true, Ordering::SeqCst);
        Ok("added".into())
    }
}

fn out(code: i32, s: &str) -> Output {
    Output {
        code,
        stdout: s.into(),
        ..Default::default()
    }
}

struct Rig {
    env: Arc<GuidedEnv<Flip>>,
    shell: Arc<FakeShell>,
    home: PathBuf,
}

/// A temp home, a fake `osh` program (`body`), a scripted shell.
fn rig(home: &Path, body: &str) -> Rig {
    let mut cfg = Config::load_or_init(home, Some(home.join("tickets"))).unwrap();
    let osh = home.join("osh");
    std::fs::write(&osh, format!("#!/bin/sh\n{body}\n")).unwrap();
    std::fs::set_permissions(&osh, std::fs::Permissions::from_mode(0o755)).unwrap();
    cfg.osh.program = osh;
    let shell = Arc::new(FakeShell::new());
    let added = Arc::new(AtomicBool::new(false));
    let env = Arc::new(GuidedEnv {
        precheck: Box::new(Works),
        cfg,
        home: home.to_path_buf(),
        shell: Box::new(Shared(shell.clone())),
        probe: Arc::new(FakeProbe::default()),
        options: Flip(added.clone()),
        provider: Box::new(Provider(added)),
        server: Box::new(Server {
            starts: Arc::new(AtomicU32::new(0)),
            gate: None,
        }),
        claude: Box::new(Claude(AtomicBool::new(false))),
        // `claude` is in the home's bin; `osh` is the configured path above
        places: Places {
            path: Some(home.join("bin").into_os_string()),
            fallbacks: vec![home.join("local-bin")],
        },
        osh_install: shell_cmd("echo installing osh; exit 0"),
        claude_install: shell_cmd("echo installing claude; exit 0"),
        voice_setup: shell_cmd(&format!("touch '{}'", home.join("voice-there").display())),
        voice_missing: {
            let there = home.join("voice-there");
            Box::new(move || match there.exists() {
                true => vec![],
                false => vec!["the speech model".into()],
            })
        },
        ports: Box::new(crate::port_holder::FreePorts),
        osh_upgrade: Box::new(|_| crate::setup::install::OshUpgrade {
            command: shell_cmd("echo upgrading osh; exit 0"),
            caveat: None,
        }),
    });
    program_in(&home.join("bin"), "claude", "exit 0");
    Rig {
        env,
        shell,
        home: home.to_path_buf(),
    }
}

/// `/bin/sh -c <script>`, a stand-in for an install.
fn shell_cmd(script: &str) -> PaneCommand {
    PaneCommand {
        program: "/bin/sh".into(),
        args: vec!["-c".into(), script.into()],
        env: vec![],
        shown: format!("sh -c {script}"),
    }
}

/// An executable `name` in `dir` running `body`.
fn program_in(dir: &Path, name: &str, body: &str) -> PathBuf {
    std::fs::create_dir_all(dir).unwrap();
    let p = dir.join(name);
    std::fs::write(&p, format!("#!/bin/sh\n{body}\n")).unwrap();
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    p
}

fn press(c: KeyCode) -> Event {
    Event::Key(KeyEvent::new(c, KeyModifiers::NONE))
}

fn ctrl(c: char) -> Event {
    Event::Key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL))
}

async fn idle(rx: &mut mpsc::UnboundedReceiver<Row>) -> Row {
    timeout(LIMIT, rx.recv()).await.unwrap().unwrap()
}

/// A `TestBackend` that keeps the screen of every draw, so a test can look at screens
/// that are gone by the time `drive` returns.
struct Recording {
    inner: TestBackend,
    screens: Arc<std::sync::Mutex<Vec<String>>>,
}

impl ratatui::backend::Backend for Recording {
    type Error = <TestBackend as ratatui::backend::Backend>::Error;
    fn draw<'a, I>(&mut self, content: I) -> Result<(), Self::Error>
    where
        I: Iterator<Item = (u16, u16, &'a ratatui::buffer::Cell)>,
    {
        self.inner.draw(content)
    }
    fn hide_cursor(&mut self) -> Result<(), Self::Error> {
        self.inner.hide_cursor()
    }
    fn show_cursor(&mut self) -> Result<(), Self::Error> {
        self.inner.show_cursor()
    }
    fn get_cursor_position(&mut self) -> Result<ratatui::layout::Position, Self::Error> {
        self.inner.get_cursor_position()
    }
    fn set_cursor_position<P: Into<ratatui::layout::Position>>(
        &mut self,
        p: P,
    ) -> Result<(), Self::Error> {
        self.inner.set_cursor_position(p)
    }
    fn clear(&mut self) -> Result<(), Self::Error> {
        self.inner.clear()
    }
    fn clear_region(&mut self, t: ratatui::backend::ClearType) -> Result<(), Self::Error> {
        self.inner.clear_region(t)
    }
    fn size(&self) -> Result<ratatui::layout::Size, Self::Error> {
        self.inner.size()
    }
    fn window_size(&mut self) -> Result<ratatui::backend::WindowSize, Self::Error> {
        self.inner.window_size()
    }
    fn flush(&mut self) -> Result<(), Self::Error> {
        self.inner.flush()?;
        let b = self.inner.buffer();
        let mut s = String::new();
        for y in 0..b.area.height {
            for x in 0..b.area.width {
                s.push_str(b[(x, y)].symbol());
            }
            s.push('\n');
        }
        self.screens.lock().unwrap().push(s);
        Ok(())
    }
}

#[tokio::test]
async fn drive_walks_a_fresh_mac_to_done() {
    timeout(LIMIT, async {
        let d = tempfile::tempdir().unwrap();
        let r = rig(d.path(), "exit 0");
        let dir = crate::runner::shares_dir(d.path()).display().to_string();
        r.shell.script("doctor", vec![out(0, "ok\n")]);
        r.shell.script(
            "mcp status",
            vec![
                out(0, "MCP server: off\n"),
                out(0, "MCP server: on, listening on 127.0.0.1:1, 0 clients\n"),
            ],
        );
        r.shell.script("mcp start --yes", vec![out(0, "")]);
        r.shell.script("mcp token", vec![out(0, "osh-secret\n")]);
        r.shell.script(
            "config get mcp.share_roots",
            vec![out(0, "\n"), out(0, &format!("{dir}\n"))],
        );
        r.shell
            .script("config get mcp.allow_share", vec![out(0, "true\n")]);
        r.shell
            .script("config set mcp.allow_share true", vec![out(0, "")]);
        r.shell.script(
            &format!("config set mcp.share_roots {dir}"),
            vec![out(0, "")],
        );
        let mut term = Terminal::new(TestBackend::new(120, 34)).unwrap();
        let (tx, rx) = mpsc::channel(64);
        let (itx, mut irx) = mpsc::unbounded_channel();
        let run = drive(
            &mut term,
            rx,
            r.env.clone(),
            None,
            Then::Continue,
            std::future::pending(),
            Some(itx),
        );
        let script = async {
            tx.send(press(KeyCode::Enter)).await.unwrap(); // welcome
            // osh sandboxes, osh MCP server, attachments, Claude Code (claude is there)
            for _ in 0..4 {
                tx.send(press(KeyCode::Enter)).await.unwrap();
                idle(&mut irx).await;
            }
            // Claude for agents: asks for the token; enter opens the field
            tx.send(press(KeyCode::Enter)).await.unwrap();
            assert_eq!(idle(&mut irx).await, Row::Step(StepId::ClaudeAgents));
            tx.send(press(KeyCode::Enter)).await.unwrap();
            tx.send(Event::Paste(TOKEN.into())).await.unwrap();
            tx.send(press(KeyCode::Enter)).await.unwrap();
            assert_eq!(idle(&mut irx).await, Row::Step(StepId::MillhouseServer));
            tx.send(press(KeyCode::Enter)).await.unwrap();
            assert_eq!(idle(&mut irx).await, Row::Step(StepId::ConnectClaude));
            tx.send(press(KeyCode::Enter)).await.unwrap();
            // voice control says what it lacks by itself; y gets it
            assert_eq!(idle(&mut irx).await, Row::Step(StepId::Voice));
            tx.send(press(KeyCode::Char('y'))).await.unwrap();
            assert_eq!(idle(&mut irx).await, Row::Done);
            tx.send(press(KeyCode::Enter)).await.unwrap();
        };
        let (end, ()) = tokio::join!(run, script);
        assert_eq!(end.unwrap(), GuidedEnd::Done);
        let st = SetupState::load(&r.home);
        for s in StepId::REQUIRED {
            assert!(
                matches!(st.steps.get(&s), Some(StepResult::Passed { .. })),
                "{s:?}"
            );
        }
        assert!(matches!(
            st.steps.get(&StepId::ConnectClaude),
            Some(StepResult::Passed { .. })
        ));
        let file = std::fs::read_to_string(r.home.join("setup-state.json")).unwrap();
        assert!(!file.contains("secretsecret"), "{file}");
        // the next start checks every step again, Claude's registration too, and is done
        let (tx, rx) = mpsc::channel(64);
        let (itx, mut irx) = mpsc::unbounded_channel();
        let run = drive(
            &mut term,
            rx,
            r.env.clone(),
            None,
            Then::Continue,
            std::future::pending(),
            Some(itx),
        );
        let script = async {
            assert_eq!(idle(&mut irx).await, Row::Done);
            tx.send(press(KeyCode::Enter)).await.unwrap();
        };
        let (end, ()) = tokio::join!(run, script);
        assert_eq!(end.unwrap(), GuidedEnd::Done);
        let st = SetupState::load(&r.home);
        for s in StepId::ALL {
            assert!(
                matches!(st.steps.get(&s), Some(StepResult::Passed { .. })),
                "{s:?} after the recheck"
            );
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn drive_runs_osh_setup_in_the_pane_then_rechecks() {
    timeout(LIMIT, async {
        let d = tempfile::tempdir().unwrap();
        let answer = d.path().join("answer");
        let r = rig(
            d.path(),
            &format!(
                "printf 'Install? '; read a; echo \"$a\" > '{}'; echo ok",
                answer.display()
            ),
        );
        r.shell.script(
            "doctor",
            vec![
                out(1, "MISSING  openshell  (osh setup installs it)\n"),
                out(0, "ok\n"),
            ],
        );
        let screens = Arc::new(std::sync::Mutex::new(Vec::new()));
        let mut term = Terminal::new(Recording {
            inner: TestBackend::new(120, 34),
            screens: screens.clone(),
        })
        .unwrap();
        let (tx, rx) = mpsc::channel(64);
        let (itx, mut irx) = mpsc::unbounded_channel();
        let run = drive(
            &mut term,
            rx,
            r.env.clone(),
            None,
            Then::Continue,
            std::future::pending(),
            Some(itx),
        );
        let script = async {
            tx.send(press(KeyCode::Enter)).await.unwrap();
            tx.send(press(KeyCode::Enter)).await.unwrap();
            assert_eq!(idle(&mut irx).await, Row::Step(StepId::OshSandboxes));
            // the prompt is drawn in the pane's box before it is answered
            timeout(LIMIT, async {
                loop {
                    let drawn = screens.lock().unwrap().iter().any(|s| {
                        s.lines()
                            .any(|l| l.contains("│ │ Install?") || l.contains("│ Install?"))
                    });
                    if drawn {
                        break;
                    }
                    // a draw follows every pane event and the spinner's tick
                    tokio::task::yield_now().await;
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            })
            .await
            .expect("the pane's prompt was never drawn");
            assert!(
                screens
                    .lock()
                    .unwrap()
                    .iter()
                    .any(|s| s.contains("╭ osh setup ")),
                "no pane box"
            );
            tx.send(press(KeyCode::Char('y'))).await.unwrap();
            tx.send(press(KeyCode::Enter)).await.unwrap();
            assert_eq!(idle(&mut irx).await, Row::Step(StepId::OshMcp));
            tx.send(press(KeyCode::Char('q'))).await.unwrap();
        };
        let (end, ()) = tokio::join!(run, script);
        assert_eq!(end.unwrap(), GuidedEnd::Quit);
        assert_eq!(std::fs::read_to_string(&answer).unwrap().trim(), "y");
        let doctors = r
            .shell
            .calls()
            .iter()
            .filter(|(a, _)| a == "doctor")
            .count();
        assert_eq!(doctors, 2);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn quit_with_the_pane_running_kills_it() {
    timeout(LIMIT, async {
        let d = tempfile::tempdir().unwrap();
        let pid = d.path().join("pid");
        let r = rig(
            d.path(),
            &format!(
                "printf 'Install? '; echo $$ > '{}'; exec sleep 30",
                pid.display()
            ),
        );
        r.shell
            .script("doctor", vec![out(1, "MISSING  openshell\n")]);
        let screens = Arc::new(std::sync::Mutex::new(Vec::new()));
        let mut term = Terminal::new(Recording {
            inner: TestBackend::new(120, 34),
            screens: screens.clone(),
        })
        .unwrap();
        let (tx, rx) = mpsc::channel(64);
        let (itx, mut irx) = mpsc::unbounded_channel();
        let run = drive(
            &mut term,
            rx,
            r.env.clone(),
            None,
            Then::Continue,
            std::future::pending(),
            Some(itx),
        );
        let script = async {
            tx.send(press(KeyCode::Enter)).await.unwrap();
            tx.send(press(KeyCode::Enter)).await.unwrap();
            idle(&mut irx).await;
            let pid = read_pid(&pid).await;
            // the pane's output reached a draw
            drawn(&screens, "Install?").await;
            // leave the pane (ctrl-]), then q twice
            tx.send(ctrl(']')).await.unwrap();
            tx.send(press(KeyCode::Char('q'))).await.unwrap();
            tx.send(press(KeyCode::Char('q'))).await.unwrap();
            pid
        };
        let (end, pid) = tokio::join!(run, script);
        assert_eq!(end.unwrap(), GuidedEnd::Quit);
        let last = screens.lock().unwrap().last().cloned().unwrap_or_default();
        assert!(last.contains("Install?"), "{last}");
        let gone = async {
            // SAFETY: signal 0 only checks that the process exists.
            while unsafe { libc::kill(pid, 0) } == 0 {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        };
        timeout(Duration::from_secs(5), gone)
            .await
            .expect("child still alive");
    })
    .await
    .unwrap();
}

/// Waits until a draw put `text` on the screen (a draw follows every pane event and the
/// spinner's tick).
async fn drawn(screens: &std::sync::Mutex<Vec<String>>, text: &str) {
    timeout(LIMIT, async {
        while !screens.lock().unwrap().iter().any(|s| s.contains(text)) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("{text} was never drawn"));
}

/// The pid `osh setup` (the fake) wrote, once it is there.
async fn read_pid(path: &Path) -> i32 {
    loop {
        if let Some(n) = std::fs::read_to_string(path)
            .ok()
            .and_then(|s| s.trim().parse().ok())
        {
            return n;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

fn alive(pid: i32) -> bool {
    // SAFETY: signal 0 only checks that the process exists.
    unsafe { libc::kill(pid, 0) == 0 }
}

/// Opens `osh setup` (a fake that ignores SIGHUP) in the pane, ends the setup with `end`
/// (keys, or firing the stop signal), and checks the child is gone the moment `drive`
/// returns: nothing is left for a task the runtime may never poll again.
async fn ends_with_child_gone(by_signal: bool) {
    let d = tempfile::tempdir().unwrap();
    let pid = d.path().join("pid");
    let r = rig(
        d.path(),
        &format!(
            "trap '' HUP; printf 'Install? '; echo $$ > '{}'; exec sleep 30",
            pid.display()
        ),
    );
    r.shell
        .script("doctor", vec![out(1, "MISSING  openshell\n")]);
    let screens = Arc::new(std::sync::Mutex::new(Vec::new()));
    let mut term = Terminal::new(Recording {
        inner: TestBackend::new(120, 34),
        screens: screens.clone(),
    })
    .unwrap();
    let (tx, rx) = mpsc::channel(64);
    let (itx, mut irx) = mpsc::unbounded_channel();
    let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();
    let stop = async move {
        // A sender dropped without sending (the key case) is no signal.
        match stop_rx.await {
            Ok(()) => libc::SIGTERM,
            Err(_) => std::future::pending().await,
        }
    };
    let run = drive(
        &mut term,
        rx,
        r.env.clone(),
        None,
        Then::Continue,
        stop,
        Some(itx),
    );
    let script = async {
        tx.send(press(KeyCode::Enter)).await.unwrap();
        tx.send(press(KeyCode::Enter)).await.unwrap();
        idle(&mut irx).await;
        // The fake wrote its pid after its `trap`, and its prompt is on the screen.
        let pid = read_pid(&pid).await;
        drawn(&screens, "Install?").await;
        if by_signal {
            stop_tx.send(()).unwrap();
        } else {
            tx.send(ctrl(']')).await.unwrap();
            tx.send(press(KeyCode::Char('q'))).await.unwrap();
            tx.send(press(KeyCode::Char('q'))).await.unwrap();
        }
        pid
    };
    let (end, pid) = tokio::join!(run, script);
    let want = if by_signal {
        GuidedEnd::Signalled(libc::SIGTERM)
    } else {
        GuidedEnd::Quit
    };
    assert_eq!(end.unwrap(), want);
    let still = alive(pid);
    if still {
        // SAFETY: our own test child.
        unsafe { libc::kill(pid, libc::SIGKILL) };
    }
    assert!(!still, "osh setup still ran when the setup returned");
}

#[tokio::test]
async fn quit_returns_only_once_a_hangup_ignoring_child_is_killed() {
    timeout(LIMIT, ends_with_child_gone(false)).await.unwrap();
}

#[tokio::test]
async fn a_signal_ends_with_its_number_and_waits_for_the_child_too() {
    timeout(LIMIT, ends_with_child_gone(true)).await.unwrap();
}

#[tokio::test]
async fn a_failed_step_is_kept_for_next_time() {
    timeout(LIMIT, async {
        let d = tempfile::tempdir().unwrap();
        let r = rig(d.path(), "exit 0");
        r.shell.script("doctor", vec![out(0, "ok\n")]);
        r.shell
            .script("mcp status", vec![out(0, "MCP server: off\n")]);
        r.shell.script("mcp start --yes", vec![out(0, "")]);
        let mut term = Terminal::new(TestBackend::new(120, 34)).unwrap();
        let (tx, rx) = mpsc::channel(64);
        let (itx, mut irx) = mpsc::unbounded_channel();
        let run = drive(
            &mut term,
            rx,
            r.env.clone(),
            None,
            Then::Continue,
            std::future::pending(),
            Some(itx),
        );
        let script = async {
            tx.send(press(KeyCode::Enter)).await.unwrap();
            tx.send(press(KeyCode::Enter)).await.unwrap();
            assert_eq!(idle(&mut irx).await, Row::Step(StepId::OshMcp));
            tx.send(press(KeyCode::Enter)).await.unwrap();
            idle(&mut irx).await;
            tx.send(press(KeyCode::Char('q'))).await.unwrap();
        };
        let (end, ()) = tokio::join!(run, script);
        assert_eq!(end.unwrap(), GuidedEnd::Quit);
        let st = SetupState::load(&r.home);
        match st.steps.get(&StepId::OshMcp) {
            Some(StepResult::Failed { ran, error, .. }) => {
                assert!(!error.is_empty());
                assert!(
                    ran.iter().any(|x| x.cmd == "osh mcp start --yes"),
                    "{ran:?}"
                );
            }
            other => panic!("{other:?}"),
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn quit_waits_for_a_running_step_and_saves_it() {
    timeout(LIMIT, async {
        let d = tempfile::tempdir().unwrap();
        let mut r = rig(d.path(), "exit 0");
        let (began_tx, began) = std::sync::mpsc::channel();
        let (release, gate_rx) = std::sync::mpsc::channel();
        Arc::get_mut(&mut r.env).unwrap().server = Box::new(Server {
            starts: Arc::new(AtomicU32::new(0)),
            gate: Some(std::sync::Mutex::new((began_tx, gate_rx))),
        });
        let mut term = Terminal::new(TestBackend::new(120, 34)).unwrap();
        let (tx, rx) = mpsc::channel(64);
        let run = drive(
            &mut term,
            rx,
            r.env.clone(),
            Some(StepId::MillhouseServer),
            Then::Continue,
            std::future::pending(),
            None,
        );
        let script = async {
            tx.send(press(KeyCode::Enter)).await.unwrap();
            // the start is under way on its worker
            let began = tokio::task::spawn_blocking(move || began.recv_timeout(LIMIT));
            began.await.unwrap().expect("start never began");
            tx.send(press(KeyCode::Char('q'))).await.unwrap();
            // let the loop take the q (it is in this task) before the start ends
            for _ in 0..8 {
                tokio::task::yield_now().await;
            }
            release.send(()).unwrap();
        };
        let (end, ()) = tokio::join!(run, script);
        assert_eq!(end.unwrap(), GuidedEnd::Quit);
        let st = SetupState::load(&r.home);
        assert!(
            matches!(
                st.steps.get(&StepId::MillhouseServer),
                Some(StepResult::Passed { .. })
            ),
            "{:?}",
            st.steps
        );
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn y_installs_osh_into_local_bin_then_runs_its_setup_in_the_same_pane() {
    timeout(LIMIT, async {
        let d = tempfile::tempdir().unwrap();
        let mut r = rig(d.path(), "exit 0");
        let local = d.path().join("local-bin");
        let seen = d.path().join("seen");
        let ran_setup = d.path().join("ran-setup");
        {
            let env = Arc::get_mut(&mut r.env).unwrap();
            // the config's plain name, on PATH nowhere
            env.cfg.osh.program = "osh".into();
            let mut install = shell_cmd(&format!(
                "echo \"$OSH_NO_SETUP\" > '{seen}'; mkdir -p '{local}'; \
                 printf '#!/bin/sh\\necho \"$1\" > {ran}\\n' > '{local}/osh'; \
                 chmod 755 '{local}/osh'; echo installed",
                seen = seen.display(),
                local = local.display(),
                ran = ran_setup.display(),
            ));
            install.env = vec![("OSH_NO_SETUP".into(), "1".into())];
            env.osh_install = install;
        }
        r.shell.script(
            "doctor",
            vec![out(1, "MISSING  openshell\n"), out(0, "ok\n")],
        );
        let screens = Arc::new(std::sync::Mutex::new(Vec::new()));
        let mut term = Terminal::new(Recording {
            inner: TestBackend::new(120, 34),
            screens: screens.clone(),
        })
        .unwrap();
        let (tx, rx) = mpsc::channel(64);
        let (itx, mut irx) = mpsc::unbounded_channel();
        let run = drive(
            &mut term,
            rx,
            r.env.clone(),
            None,
            Then::Continue,
            std::future::pending(),
            Some(itx),
        );
        let script = async {
            tx.send(press(KeyCode::Enter)).await.unwrap(); // welcome
            tx.send(press(KeyCode::Enter)).await.unwrap();
            assert_eq!(idle(&mut irx).await, Row::Step(StepId::OshSandboxes));
            drawn(&screens, "osh is not installed").await;
            tx.send(press(KeyCode::Char('y'))).await.unwrap();
            // install, check (doctor: missing), osh setup in the pane, check (doctor: ok)
            assert_eq!(idle(&mut irx).await, Row::Step(StepId::OshSandboxes));
            assert_eq!(idle(&mut irx).await, Row::Step(StepId::OshMcp));
            tx.send(press(KeyCode::Char('q'))).await.unwrap();
        };
        let (end, ()) = tokio::join!(run, script);
        assert_eq!(end.unwrap(), GuidedEnd::Quit);
        assert_eq!(std::fs::read_to_string(&seen).unwrap().trim(), "1");
        // the pane ran the osh the install put in ~/.local/bin
        assert_eq!(std::fs::read_to_string(&ran_setup).unwrap().trim(), "setup");
        let all = screens.lock().unwrap().join("");
        assert!(all.contains("╭ osh install "), "no install pane");
        assert!(all.contains("╭ osh setup "), "no osh setup pane");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn a_failed_install_shows_its_exit_code() {
    timeout(LIMIT, async {
        let d = tempfile::tempdir().unwrap();
        let mut r = rig(d.path(), "exit 0");
        {
            let env = Arc::get_mut(&mut r.env).unwrap();
            env.cfg.osh.program = "osh".into();
            env.osh_install = shell_cmd("echo no network; exit 6");
        }
        let screens = Arc::new(std::sync::Mutex::new(Vec::new()));
        let mut term = Terminal::new(Recording {
            inner: TestBackend::new(120, 34),
            screens: screens.clone(),
        })
        .unwrap();
        let (tx, rx) = mpsc::channel(64);
        let (itx, mut irx) = mpsc::unbounded_channel();
        let run = drive(
            &mut term,
            rx,
            r.env.clone(),
            Some(StepId::OshSandboxes),
            Then::Continue,
            std::future::pending(),
            Some(itx),
        );
        let script = async {
            tx.send(press(KeyCode::Enter)).await.unwrap();
            idle(&mut irx).await;
            tx.send(press(KeyCode::Char('y'))).await.unwrap();
            assert_eq!(idle(&mut irx).await, Row::Step(StepId::OshSandboxes));
            drawn(&screens, "the install exited with 6").await;
            drawn(&screens, "y try again   r check again").await;
            tx.send(press(KeyCode::Char('q'))).await.unwrap();
        };
        let (end, ()) = tokio::join!(run, script);
        assert_eq!(end.unwrap(), GuidedEnd::Quit);
        // the pane's output is on the screen, never in the state file
        let file = std::fs::read_to_string(r.home.join("setup-state.json")).unwrap_or_default();
        assert!(!file.contains("no network"), "{file}");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn y_installs_claude_code_when_it_is_missing() {
    timeout(LIMIT, async {
        let d = tempfile::tempdir().unwrap();
        let mut r = rig(d.path(), "exit 0");
        std::fs::remove_file(d.path().join("bin/claude")).unwrap();
        let local = d.path().join("local-bin");
        Arc::get_mut(&mut r.env).unwrap().claude_install = shell_cmd(&format!(
            "mkdir -p '{l}'; printf '#!/bin/sh\\n' > '{l}/claude'; chmod 755 '{l}/claude'",
            l = local.display()
        ));
        let mut term = Terminal::new(TestBackend::new(120, 34)).unwrap();
        let (tx, rx) = mpsc::channel(64);
        let (itx, mut irx) = mpsc::unbounded_channel();
        let run = drive(
            &mut term,
            rx,
            r.env.clone(),
            Some(StepId::ClaudeCode),
            Then::Continue,
            std::future::pending(),
            Some(itx),
        );
        let script = async {
            tx.send(press(KeyCode::Enter)).await.unwrap();
            assert_eq!(idle(&mut irx).await, Row::Step(StepId::ClaudeCode));
            tx.send(press(KeyCode::Char('y'))).await.unwrap();
            // passed: on to the first step not passed (none before it was done here)
            assert_eq!(idle(&mut irx).await, Row::Step(StepId::OshSandboxes));
            tx.send(press(KeyCode::Char('q'))).await.unwrap();
        };
        let (end, ()) = tokio::join!(run, script);
        assert_eq!(end.unwrap(), GuidedEnd::Quit);
        assert!(SetupState::load(&r.home).passed(StepId::ClaudeCode));
        assert_eq!(r.env.claude_program(), Some(local.join("claude")));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn y_runs_claude_setup_token_in_the_pane_and_the_token_is_pasted() {
    timeout(LIMIT, async {
        let d = tempfile::tempdir().unwrap();
        let r = rig(d.path(), "exit 0");
        let args = d.path().join("claude-args");
        // a stand-in that prints a token, as the real one does
        program_in(
            &d.path().join("bin"),
            "claude",
            &format!("echo \"$@\" > '{}'; echo {TOKEN}", args.display()),
        );
        let screens = Arc::new(std::sync::Mutex::new(Vec::new()));
        let mut term = Terminal::new(Recording {
            inner: TestBackend::new(120, 34),
            screens: screens.clone(),
        })
        .unwrap();
        let (tx, rx) = mpsc::channel(64);
        let (itx, mut irx) = mpsc::unbounded_channel();
        let run = drive(
            &mut term,
            rx,
            r.env.clone(),
            Some(StepId::ClaudeAgents),
            Then::Continue,
            std::future::pending(),
            Some(itx),
        );
        let script = async {
            tx.send(press(KeyCode::Enter)).await.unwrap();
            assert_eq!(idle(&mut irx).await, Row::Step(StepId::ClaudeAgents));
            tx.send(press(KeyCode::Char('y'))).await.unwrap();
            // it ended: the field is open under the text, the pane still on show
            drawn(&screens, "paste only (typing is off)").await;
            tx.send(Event::Paste(TOKEN.into())).await.unwrap();
            tx.send(press(KeyCode::Enter)).await.unwrap();
            assert_eq!(idle(&mut irx).await, Row::Step(StepId::OshSandboxes));
            tx.send(press(KeyCode::Char('q'))).await.unwrap();
        };
        let (end, ()) = tokio::join!(run, script);
        assert_eq!(end.unwrap(), GuidedEnd::Quit);
        assert!(SetupState::load(&r.home).passed(StepId::ClaudeAgents));
        assert_eq!(
            std::fs::read_to_string(&args).unwrap().trim(),
            "setup-token"
        );
        let all = screens.lock().unwrap().join("");
        assert!(all.contains("claude setup-token ended"), "no pane");
        // the pane had the whole width: the token sits on a row of its own
        assert!(
            all.lines().any(|l| l.trim_end() == TOKEN),
            "the token was not alone on its row"
        );
        let file = std::fs::read_to_string(r.home.join("setup-state.json")).unwrap();
        assert!(!file.contains("secretsecret"), "{file}");
    })
    .await
    .unwrap();
}
