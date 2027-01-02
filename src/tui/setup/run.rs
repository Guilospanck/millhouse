//! The guided setup screen loop: keys and pane output in, the model's effects out. One step
//! job runs at a time on its own thread; the owner's `osh setup` runs in a local pane.

use super::model::{Effect, Guided, Job, PaneJob, Row, Then};
use super::view;
use crate::setup::OptionsSource;
use crate::setup::guided::{
    GuidedEnv, Outcome, Report, act, replace_old_server, store_claude_token, verify,
};
use crate::setup::install::PaneCommand;
use crate::setup_state::{self, SetupState, StepId};
use crate::tui::pane::local::spawn_local;
use crate::tui::pane::{Pane, PaneEv, next_conn};
use crate::tui::run::{enter, signalled};
use crate::tui::token_box::Secret;
use crossterm::event::{Event, EventStream};
use ratatui::Terminal;
use ratatui::backend::{Backend, CrosstermBackend};
use std::collections::VecDeque;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use time::OffsetDateTime;
use tokio::sync::mpsc;
use tokio_stream::StreamExt;

/// How the guided setup ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GuidedEnd {
    Done,
    Quit,
    /// A signal (its number) ended it: the command ends too, with 128 + the number.
    Signalled(i32),
}

/// The spinner's beat.
const TICK: Duration = Duration::from_millis(100);
/// The pane's size before the first draw says better.
const PANE_SIZE: (u16, u16) = (78, 23);
/// How long the end of the setup waits for `osh setup` to be killed (its pane's SIGHUP,
/// then SIGKILL after 200 ms, run in a task that needs this runtime alive to do it). The
/// wait ends at the child's exit; the limit is only for one that cannot be reaped.
const PANE_EXIT_WAIT: Duration = Duration::from_secs(3);
/// How long the end of the setup waits for a step job still running, so a step that just
/// passed or failed is still saved. A longer job (its osh call has its own limit) is left
/// to finish on its own: nothing is saved for it, and the next start checks that step again.
const WORK_EXIT_WAIT: Duration = Duration::from_secs(2);

/// Run the guided setup on the real terminal until it is done or the owner quits.
pub async fn run_guided(
    home: &Path,
    tickets_dir: Option<PathBuf>,
    start: Option<StepId>,
    then: Then,
) -> io::Result<GuidedEnd> {
    // Before the screen is entered, so a bad config is reported on the normal screen.
    let env = Arc::new(GuidedEnv::real(home, tickets_dir)?);
    // Dropped on every way out (return, `?`, unwinding), and the panic hook restores too.
    let (_guard, _enhanced) = enter()?;
    // The screen takes no mouse, and with the mouse free a plain drag selects text, so the
    // token `claude setup-token` prints can be copied off the pane. The board turns the
    // mouse on again when it starts.
    crossterm::execute!(io::stdout(), crossterm::event::DisableMouseCapture)?;
    let mut terminal = Terminal::new(CrosstermBackend::new(io::stdout()))?;
    terminal.clear()?;
    let (tx, rx) = mpsc::channel::<Event>(64);
    let forward = tokio::spawn(async move {
        let mut stream = EventStream::new();
        while let Some(Ok(ev)) = stream.next().await {
            if tx.send(ev).await.is_err() {
                break;
            }
        }
    });
    // The signal is a branch of the loop, so quitting on it waits for `osh setup` to end
    // like `q q` does.
    let end = drive(&mut terminal, rx, env, start, then, signalled(), None).await;
    forward.abort();
    let _ = forward.await;
    end
}

/// What a worker thread does.
enum Work {
    Run(StepId, Job),
    Store(Secret, bool),
}

fn oe<E: std::fmt::Display>(e: E) -> io::Error {
    io::Error::other(e.to_string())
}

/// Run one job on its own thread with its own runtime (the `probe_server_within` pattern);
/// a `Secret` moves in and is dropped there.
fn spawn_work<O: OptionsSource + Send + Sync + 'static>(
    env: Arc<GuidedEnv<O>>,
    work: Work,
    tx: mpsc::UnboundedSender<(StepId, Job, Report)>,
) {
    std::thread::spawn(move || {
        let (step, job) = match &work {
            Work::Run(s, j) => (*s, *j),
            Work::Store(..) => (StepId::ClaudeAgents, Job::Store),
        };
        let report = match tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
        {
            Err(e) => Report {
                outcome: Outcome::Failed(format!("could not start a worker: {e}")),
                ran: Vec::new(),
            },
            Ok(rt) => rt.block_on(async {
                match &work {
                    Work::Run(s, Job::Verify) => verify(&env, *s).await,
                    Work::Run(_, Job::Replace) => replace_old_server(&env).await,
                    Work::Run(s, _) => act(&env, *s).await,
                    Work::Store(t, unchecked) => {
                        store_claude_token(&env, t.expose(), *unchecked).await
                    }
                }
            }),
        };
        drop(work);
        let _ = tx.send((step, job, report));
    });
}

struct Loop<O> {
    env: Arc<GuidedEnv<O>>,
    queue: VecDeque<Work>,
    running: bool,
    results: mpsc::UnboundedSender<(StepId, Job, Report)>,
    pane_tx: mpsc::Sender<(u64, PaneEv)>,
    pane_size: (u16, u16),
}

impl<O: OptionsSource + Send + Sync + 'static> Loop<O> {
    /// Carry out the model's effects; `Some` ends the loop.
    fn apply(&mut self, g: &mut Guided, fx: Vec<Effect>) -> Option<GuidedEnd> {
        for e in fx {
            match e {
                Effect::Run(s, j) => self.queue.push_back(Work::Run(s, j)),
                Effect::StoreToken(t, unchecked) => self.queue.push_back(Work::Store(t, unchecked)),
                Effect::RunPane(job) => self.run_pane(g, job),
                // A small file, replaced with a rename under its lock: kept on this thread
                // so records land in order (each reads the file, changes one step, writes).
                Effect::Record(step, result) => {
                    match setup_state::record(&self.env.home, step, result) {
                        Ok(None) => {}
                        Ok(Some(aside)) => g.flash = Some(setup_state::moved_aside_text(&aside)),
                        Err(e) => g.flash = Some(format!("could not save setup's progress: {e}")),
                    }
                }
                Effect::Finish => return Some(GuidedEnd::Done),
                // `drive` kills `osh setup` and waits for it on the way out.
                Effect::Quit => return Some(GuidedEnd::Quit),
            }
        }
        None
    }

    /// What the pane runs for `job`: osh and `claude` as found now (an install just put
    /// them in `~/.local/bin`, say).
    fn pane_command(&self, job: PaneJob) -> Result<PaneCommand, String> {
        let plain = |program: PathBuf, arg: &str| PaneCommand {
            program,
            args: vec![arg.to_string()],
            env: vec![],
            shown: String::new(),
        };
        match job {
            PaneJob::InstallOsh => Ok(self.env.osh_install.clone()),
            PaneJob::UpgradeOsh => {
                let osh = self
                    .env
                    .places
                    .find(&self.env.cfg.osh.program)
                    .unwrap_or_else(|| self.env.osh_program());
                Ok((self.env.osh_upgrade)(&osh).command)
            }
            PaneJob::OshSetup => Ok(plain(self.env.osh_program(), "setup")),
            PaneJob::InstallClaude => Ok(self.env.claude_install.clone()),
            PaneJob::SetUpVoice => Ok(self.env.voice_setup.clone()),
            PaneJob::SetupToken => self
                .env
                .claude_program()
                .map(|c| plain(c, "setup-token"))
                .ok_or_else(|| "claude is not installed".to_string()),
        }
    }

    fn run_pane(&mut self, g: &mut Guided, job: PaneJob) {
        let conn = next_conn();
        let size = self.pane_size;
        let mut pane = Pane::new(size);
        let spawned = self.pane_command(job).and_then(|c| {
            spawn_local(
                &c.program,
                &c.args(),
                &c.env(),
                size,
                conn,
                self.pane_tx.clone(),
            )
            .map_err(|e| e.to_string())
        });
        match spawned {
            Ok(input) => {
                pane.set_input(input);
                pane.begin(conn);
                g.pane = Some(pane);
                g.pane_running = true;
                g.in_pane = true;
            }
            Err(e) => {
                g.pane_running = false;
                g.in_pane = false;
                g.flash = Some(format!("could not run {}: {e}", job.label()));
            }
        }
    }

    /// Start the next queued job when none runs.
    fn pump(&mut self) {
        if self.running {
            return;
        }
        if let Some(w) = self.queue.pop_front() {
            self.running = true;
            spawn_work(self.env.clone(), w, self.results.clone());
        }
    }
}

/// Kill `osh setup` when it still runs (dropping the pane's sender hangs up its process
/// group) and wait, up to `PANE_EXIT_WAIT`, for its `Exit`: the kill runs in a task that
/// only works while this runtime lives, and the caller may return out of `main` next.
async fn close_pane(g: &mut Guided, pane_rx: &mut mpsc::Receiver<(u64, PaneEv)>) {
    let Some(pane) = g.pane.take() else {
        return;
    };
    if !g.pane_running {
        return;
    }
    let conn = pane.conn();
    drop(pane);
    let exited = async {
        while let Some((c, ev)) = pane_rx.recv().await {
            if c == conn && matches!(ev, PaneEv::Exit(_)) {
                return;
            }
        }
    };
    let _ = tokio::time::timeout(PANE_EXIT_WAIT, exited).await;
    g.pane_running = false;
}

/// The loop: draws, then waits for a key, a report, pane output, the spinner's tick or
/// `stop` (a signal, whose number it gives: it ends with [`GuidedEnd::Signalled`]). Every way out kills a running `osh setup` and waits for it.
/// `idle` (tests) gets the current row each time a report leaves nothing queued or running.
pub(crate) async fn drive<B, O, S>(
    terminal: &mut Terminal<B>,
    mut events: mpsc::Receiver<Event>,
    env: Arc<GuidedEnv<O>>,
    start: Option<StepId>,
    then: Then,
    stop: S,
    idle: Option<mpsc::UnboundedSender<Row>>,
) -> io::Result<GuidedEnd>
where
    B: Backend,
    B::Error: std::fmt::Display,
    O: OptionsSource + Send + Sync + 'static,
    S: Future<Output = i32>,
{
    let state = SetupState::load(&env.home);
    let (mut g, fx) = Guided::new(&state, start, then, env.cfg.port);
    g.ssh = crate::setup::over_ssh();
    let (results, mut results_rx) = mpsc::unbounded_channel();
    // Room for a burst of pty output before the loop reads it.
    let (pane_tx, mut pane_rx) = mpsc::channel(256);
    let mut lp = Loop {
        env,
        queue: VecDeque::new(),
        running: false,
        results,
        pane_tx,
        pane_size: PANE_SIZE,
    };
    if let Some(end) = lp.apply(&mut g, fx) {
        return Ok(end);
    }
    lp.pump();
    let mut tick = tokio::time::interval(TICK);
    let mut stop = std::pin::pin!(stop);
    // An async block, so its `return`s and `?`s all come out at `close_pane` below.
    let end = async {
        loop {
            let mut rect = None;
            terminal.draw(|f| rect = view::draw(f, &g)).map_err(oe)?;
            if let Some(r) = rect {
                let size = (r.width, r.height);
                if size != lp.pane_size {
                    lp.pane_size = size;
                    if let Some(p) = g.pane.as_mut() {
                        p.resize(size.0, size.1);
                    }
                }
            }
            let fx = tokio::select! {
                ev = events.recv() => match ev {
                    None => vec![Effect::Quit],
                    Some(Event::Key(k)) => g.key(k, OffsetDateTime::now_utc()),
                    Some(Event::Paste(t)) => g.paste(&t),
                    Some(_) => Vec::new(),
                },
                Some((step, job, report)) = results_rx.recv() => {
                    lp.running = false;
                    let fx = g.report(step, job, report, OffsetDateTime::now_utc());
                    let end = lp.apply(&mut g, fx);
                    if let Some(end) = end {
                        return Ok(end);
                    }
                    lp.pump();
                    if !lp.running && lp.queue.is_empty()
                        && let Some(tx) = &idle
                    {
                        let _ = tx.send(g.current);
                    }
                    Vec::new()
                },
                Some((conn, ev)) = pane_rx.recv() => g.pane_event(conn, ev),
                _ = tick.tick() => {
                    g.tick = g.tick.wrapping_add(1);
                    Vec::new()
                },
                sig = &mut stop => return Ok(GuidedEnd::Signalled(sig)),
            };
            if let Some(end) = lp.apply(&mut g, fx) {
                return Ok(end);
            }
            lp.pump();
        }
    }
    .await;
    close_pane(&mut g, &mut pane_rx).await;
    if lp.running
        && let Ok(Some((step, job, report))) =
            tokio::time::timeout(WORK_EXIT_WAIT, results_rx.recv()).await
    {
        // Only its record: the screen is gone, so nothing else is started.
        for e in g.report(step, job, report, OffsetDateTime::now_utc()) {
            if let Effect::Record(step, result) = e {
                let _ = setup_state::record(&lp.env.home, step, result);
            }
        }
    }
    end
}

#[cfg(test)]
mod tests;
