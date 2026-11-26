//! `millhouse follow <ticket> [--agent <n>]`: print a ticket's live feed to the terminal.
//!
//! Reads the port and token itself (`client::local`); nothing secret is passed to it.
//! Colour only when the output is a terminal. Exits 0 when the last step of the run ends
//! or the ticket leaves `working` / `needs_you`, after a last line that says why; with
//! `--hold` it first waits for enter.

use super::client::{Api, Msg, local, spawn_live};
use super::tmux::ticket_id_ok;
use crate::live::Event;
use crate::ticket::Status;
use std::io::{self, IsTerminal, Write};
use std::process::ExitCode;
use std::time::Duration;
use tokio::sync::mpsc;

/// How often the ticket's status is checked.
const STATUS_EVERY: Duration = Duration::from_secs(3);

const BOLD: &str = "\x1b[1m";
const RED: &str = "\x1b[31m";
const GREEN: &str = "\x1b[32m";
const DIM: &str = "\x1b[2m";
const OFF: &str = "\x1b[0m";

fn clean(s: &str) -> String {
    s.chars().filter(|c| !c.is_control()).collect()
}

fn paint(color: bool, code: &str, s: &str) -> String {
    if color {
        format!("{code}{s}{OFF}")
    } else {
        s.to_string()
    }
}

/// The lines one event prints.
pub fn render(e: &Event, color: bool) -> Vec<String> {
    let lines = |text: &str| -> Vec<String> { text.lines().map(clean).collect() };
    let indent = |parent: &Option<String>| if parent.is_some() { "  " } else { "" };
    match e {
        Event::Tool {
            tool,
            summary,
            parent,
            ..
        } => vec![format!(
            "{}{} {}",
            indent(parent),
            paint(color, BOLD, &clean(tool)),
            clean(summary)
        )],
        Event::ToolResult {
            ok, head, parent, ..
        } => {
            let (code, mark) = if *ok { (GREEN, "↳") } else { (RED, "✕") };
            let ind = indent(parent);
            lines(head)
                .into_iter()
                .enumerate()
                .map(|(i, l)| {
                    let lead = if i == 0 { mark } else { " " };
                    paint(color, code, &format!("{ind}  {lead} {l}"))
                })
                .collect()
        }
        Event::Text { text, parent, .. } => lines(text)
            .into_iter()
            .map(|l| format!("{}{l}", indent(parent)))
            .collect(),
        Event::Output { text, .. } => lines(text)
            .into_iter()
            .map(|l| paint(color, DIM, &format!("  {l}")))
            .collect(),
        Event::Note { text, .. } => lines(text)
            .into_iter()
            .map(|l| paint(color, DIM, &format!("· {l}")))
            .collect(),
        Event::User { text, .. } => lines(text)
            .into_iter()
            .enumerate()
            .map(|(i, l)| format!("{} {l}", if i == 0 { "›" } else { " " }))
            .collect(),
        Event::Waiting { why } => vec![paint(color, DIM, &format!("· waiting: {}", clean(why)))],
        Event::Step {
            index,
            total,
            name,
            attempt,
            ..
        } => {
            let retry = if *attempt > 1 {
                format!(", attempt {attempt}")
            } else {
                String::new()
            };
            vec![paint(
                color,
                BOLD,
                &format!("== step {index}/{total}: {}{retry}", clean(name)),
            )]
        }
        Event::End {
            turns,
            cost_usd,
            outcome,
            ..
        } => {
            let mut s = format!("-- end: {}", clean(outcome));
            if let Some(t) = turns {
                s.push_str(&format!(", {t} turns"));
            }
            if let Some(c) = cost_usd {
                s.push_str(&format!(", ${c:.2}"));
            }
            let code = if outcome == "success" { GREEN } else { RED };
            vec![paint(color, code, &s)]
        }
    }
}

/// What to print, and when to stop, as events arrive.
#[derive(Default)]
pub struct Feed {
    agent: Option<usize>,
    /// Ids of the Agent or Task calls that started sub-agents, in order of first appearance.
    sub_agents: Vec<String>,
    /// The latest step seen: (index, total).
    step: Option<(u32, u32)>,
}

impl Feed {
    pub fn new(agent: Option<usize>) -> Feed {
        Feed {
            agent,
            ..Feed::default()
        }
    }

    fn shown(&self, parent: &Option<String>) -> bool {
        match self.agent {
            None => true,
            Some(0) => parent.is_none(),
            Some(n) => match (parent, self.sub_agents.get(n - 1)) {
                (Some(p), Some(h)) => p == h,
                _ => false,
            },
        }
    }

    /// The lines to print for `e`, and whether the feed is over.
    pub fn event(&mut self, e: &Event, color: bool) -> (Vec<String>, bool) {
        match e {
            Event::Tool {
                id,
                parent: None,
                tool,
                ..
            } if (tool == "Task" || tool == "Agent") && !self.sub_agents.contains(id) => {
                self.sub_agents.push(id.clone())
            }
            Event::Step { index, total, .. } => self.step = Some((*index, *total)),
            _ => {}
        }
        let parent = match e {
            Event::Tool { parent, .. }
            | Event::ToolResult { parent, .. }
            | Event::Text { parent, .. } => parent,
            _ => &None,
        };
        let lines = if self.shown(parent) {
            render(e, color)
        } else {
            vec![]
        };
        // Only a successful end of the last step is final: a failed attempt may be retried,
        // and with no step seen (a late joiner) the status poll decides.
        let last = matches!(e, Event::End { outcome, .. } if outcome == "success")
            && self.step.is_some_and(|(i, t)| i >= t);
        (lines, last)
    }
}

/// Follow until the run ends. `out` gets the feed; `color` adds ANSI styling.
pub async fn follow_with<W: Write>(
    api: Api,
    ticket: &str,
    agent: Option<usize>,
    out: &mut W,
    color: bool,
) -> io::Result<ExitCode> {
    if !ticket_id_ok(ticket) {
        return Err(io::Error::other(format!("not a ticket id: {ticket}")));
    }
    let (tx, mut rx) = mpsc::channel::<Msg>(256);
    let mut handle = spawn_live(api.clone(), ticket.to_string(), tx);
    let mut feed = Feed::new(agent);
    let mut tick = tokio::time::interval(STATUS_EVERY);
    tick.tick().await;
    // whether the ticket's run showed anything at all
    let mut seen = false;
    let code = loop {
        tokio::select! {
            m = rx.recv() => match m {
                Some(Msg::Live { event, .. }) => {
                    seen = true;
                    let (lines, last) = feed.event(&event, color);
                    for l in lines {
                        writeln!(out, "{l}")?;
                    }
                    out.flush()?;
                    if last {
                        break ExitCode::SUCCESS;
                    }
                }
                Some(Msg::StreamDown { .. }) => {
                    writeln!(out, "{}", paint(color, DIM, "· server not reachable; trying again"))?;
                    out.flush()?;
                }
                Some(_) => {}
                None => break ExitCode::SUCCESS,
            },
            _ = &mut handle => {
                // The server finished the stream: print what is still queued, then stop.
                while let Ok(m) = rx.try_recv() {
                    if let Msg::Live { event, .. } = m {
                        seen = true;
                        for l in feed.event(&event, color).0 {
                            writeln!(out, "{l}")?;
                        }
                    }
                }
                out.flush()?;
                break ExitCode::SUCCESS;
            }
            _ = tick.tick() => {
                if let Ok(all) = api.tickets().await {
                    let live = all.iter().find(|t| t.id == ticket)
                        .is_some_and(|t| matches!(t.status, Status::Working | Status::NeedsYou));
                    if !live {
                        break ExitCode::SUCCESS;
                    }
                }
            }
        }
    };
    handle.abort();
    // say why the feed stopped: a pane that only closed would not tell
    let why = if seen {
        "· the run is over".to_string()
    } else {
        format!("· {ticket} has no run to follow")
    };
    writeln!(out, "{}", paint(color, DIM, &why))?;
    out.flush()?;
    Ok(code)
}

/// `millhouse follow`: the live feed of `ticket` on stdout. `hold` (what `L` passes): at
/// the end, wait for enter before exiting, so the tmux pane stays until it is read.
pub async fn run(ticket: &str, agent: Option<usize>, hold: bool) -> io::Result<ExitCode> {
    if !ticket_id_ok(ticket) {
        return Err(io::Error::other(format!("not a ticket id: {ticket}")));
    }
    let (port, token) = local()?;
    let color = io::stdout().is_terminal();
    let code = {
        let mut out = io::stdout().lock();
        follow_with(Api::new(port, token), ticket, agent, &mut out, color).await?
    };
    if hold && io::stdin().is_terminal() {
        print!("{}", paint(color, DIM, "· press enter to close "));
        io::stdout().flush()?;
        tokio::task::spawn_blocking(|| io::stdin().read_line(&mut String::new()))
            .await
            .map_err(io::Error::other)??;
    }
    Ok(code)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tool(id: &str, parent: Option<&str>, name: &str) -> Event {
        Event::Tool {
            seq: 1,
            id: id.into(),
            parent: parent.map(String::from),
            tool: name.into(),
            summary: "x".into(),
            diff: None,
            todos: None,
            to: None,
            description: None,
        }
    }

    #[test]
    fn colour_only_when_asked() {
        let t = tool("a", None, "Bash");
        assert_eq!(render(&t, false), ["Bash x"]);
        assert_eq!(render(&t, true), ["\x1b[1mBash\x1b[0m x"]);
        let bad = Event::ToolResult {
            seq: 2,
            r#for: "a".into(),
            parent: None,
            ok: false,
            head: "boom\nmore".into(),
            lines: 0,
            agent_id: None,
        };
        let r = render(&bad, true);
        assert_eq!(r.len(), 2);
        assert!(r[0].starts_with("\x1b[31m") && r[0].contains("✕ boom"));
        let ok = Event::ToolResult {
            seq: 2,
            r#for: "a".into(),
            parent: None,
            ok: true,
            head: "fine".into(),
            lines: 0,
            agent_id: None,
        };
        assert!(render(&ok, true)[0].starts_with("\x1b[32m"));
        assert!(!render(&ok, false)[0].contains('\x1b'));
    }

    #[test]
    fn control_characters_are_dropped() {
        let t = Event::Text {
            seq: 1,
            parent: None,
            text: "a\x1b[31mb\u{7}".into(),
        };
        assert_eq!(render(&t, false), ["a[31mb"]);
    }

    #[test]
    fn ends_only_after_the_last_step() {
        let end = Event::End {
            seq: 3,
            turns: Some(2),
            cost_usd: Some(0.5),
            outcome: "success".into(),
            duration_ms: None,
        };
        let step = |i, t| Event::Step {
            index: i,
            total: t,
            name: "agent".into(),
            attempt: 1,
            job: None,
            claude: false,
            first_line: Default::default(),
            steering: false,
            held: false,
            ready: None,
        };
        let failed = Event::End {
            seq: 4,
            turns: None,
            cost_usd: None,
            outcome: "failed".into(),
            duration_ms: None,
        };
        let mut late = Feed::new(None);
        assert!(!late.event(&end, false).1, "no step seen: not final");
        let mut f = Feed::new(None);
        f.event(&step(1, 2), false);
        assert!(!f.event(&end, false).1);
        f.event(&step(2, 2), false);
        assert!(!f.event(&failed, false).1, "a failed end may be retried");
        let (lines, last) = f.event(&end, false);
        assert!(last);
        assert_eq!(lines, ["-- end: success, 2 turns, $0.50"]);
    }

    #[test]
    fn agent_filter_follows_sub_agents_in_order() {
        for name in ["Task", "Agent"] {
            let mut f = Feed::new(Some(1));
            f.event(&tool("task1", None, name), false);
            let own = f.event(&tool("t2", Some("task1"), "Read"), false).0;
            assert_eq!(own, ["  Read x"], "{name}");
        }
        let mut f = Feed::new(Some(1));
        f.event(&tool("task1", None, "Task"), false);
        let own = f.event(&tool("t2", Some("task1"), "Read"), false).0;
        assert_eq!(own, ["  Read x"]);
        assert!(f.event(&tool("t3", None, "Bash"), false).0.is_empty());
        assert!(
            f.event(&tool("t4", Some("other"), "Bash"), false)
                .0
                .is_empty()
        );
        let mut m = Feed::new(Some(0));
        assert_eq!(m.event(&tool("t3", None, "Bash"), false).0, ["Bash x"]);
    }
}
