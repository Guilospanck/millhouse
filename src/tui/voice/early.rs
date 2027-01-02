//! Work ahead: at a short pause, what was said so far is written down and understood while
//! the microphone listens on. Nothing of it shows or has an effect; it is used only when the
//! utterance ends without another sound, and only for the screen it was made for. It lives in
//! the [`Mic`] it was heard with and ends with it.

use super::Kit;
use crate::tui::actions::clean;
use crate::voice::nav::{self, Places};
use crate::voice::phrases::{self, Reply};
use crate::voice::record::{RATE, Recorder};
use crate::voice::steps::Step;
use serde_json::{Value, json};
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};
use std::time::Duration;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

/// Claude is asked ahead at most this often for one recording.
const MAX_ASKS: u8 = 3;
/// Longer than this is dictation, with many pauses.
const MAX_SOUND: usize = 15 * RATE as usize;
/// The silence after a plain yes: "yes" may be the start of "yes, but...".
const AFTER_YES: Duration = Duration::from_millis(1200);

/// An open microphone, with what is worked on ahead of its end.
pub(super) struct Mic {
    pub rec: Recorder,
    pub early: Option<Early>,
    asks: Arc<AtomicU8>,
}

impl Mic {
    pub fn new(rec: Recorder) -> Mic {
        Mic {
            rec,
            early: None,
            asks: Arc::default(),
        }
    }

    /// Work on `sound`, which ended in pause number `pause`. `input`: what Claude gets
    /// besides the words; `ask`: it may be asked; `places`: where the owner can go without
    /// Claude.
    pub fn work(
        &mut self,
        kit: Arc<Kit>,
        (pause, sound): (u32, Vec<i16>),
        names: Vec<String>,
        input: Value,
        ask: bool,
        (short, places): (Short, Option<Places>),
    ) {
        let (text_to, text) = oneshot::channel();
        let (steps_to, steps) = oneshot::channel();
        let (asks, enough) = (self.asks.clone(), self.rec.enough());
        let ask = ask && sound.len() <= MAX_SOUND && asks.load(Ordering::SeqCst) < MAX_ASKS;
        let mut full = input.clone();
        let task = tokio::spawn(async move {
            // it starts while the words are written down
            let claude = ask.then(|| kit.claude.start());
            let text = kit.text(&sound, &names).await;
            let said = text.as_ref().ok().cloned().flatten();
            // going somewhere does no harm when the owner goes on talking: an open
            // microphone hears the rest as the next wish
            let nav = matches!((&said, &places), (Some(s), Some(p)) if nav::steps(s, p).is_some());
            let quick = said.as_deref().and_then(|s| silence_after(s, short));
            if let Some(d) = (nav && short.open).then_some(Duration::ZERO).or(quick) {
                enough.after(pause, d);
            }
            let _ = text_to.send(text);
            if let (Some(Ok(claude)), Some(said)) = (claude, said)
                && !nav
                && is_whole(&said)
            {
                asks.fetch_add(1, Ordering::SeqCst);
                full["said"] = json!(clean(&said));
                let _ = steps_to.send(claude.steps(&full).await);
            }
        });
        self.early = Some(Early {
            pause,
            text,
            plan: Plan {
                input,
                steps,
                _task: Ends(task),
            },
        });
    }
}

pub(super) struct Early {
    pub pause: u32,
    pub text: oneshot::Receiver<Result<Option<String>, String>>,
    pub plan: Plan,
}

/// What Claude made of it, or will.
pub(super) struct Plan {
    input: Value,
    steps: oneshot::Receiver<Result<Vec<Step>, String>>,
    _task: Ends,
}

impl Plan {
    /// Whether it was made for what Claude would get now.
    pub fn fits(&self, now: &Value) -> bool {
        steady(&self.input) == steady(now)
    }

    /// `None`: Claude was not asked ahead.
    pub async fn steps(self) -> Option<Result<Vec<Step>, String>> {
        self.steps.await.ok()
    }
}

/// Stops the work, and with it the programs it runs.
struct Ends(JoinHandle<()>);

impl Drop for Ends {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// `input` without the words, and without what changes by itself while agents work.
fn steady(input: &Value) -> Value {
    let mut v = input.clone();
    if let Some(o) = v.as_object_mut() {
        o.remove("said");
        o.remove("agent_screen");
    }
    for a in v["agents"].as_array_mut().into_iter().flatten() {
        if let Some(o) = a.as_object_mut() {
            for k in ["state", "step", "last_output"] {
                o.remove(k);
            }
        }
    }
    v
}

/// What a short word can be for right now.
#[derive(Clone, Copy, Default)]
pub(super) struct Short {
    /// A yes or no is asked for.
    pub question: bool,
    /// A plain yes is enough for it.
    pub yes: bool,
    /// Steps run.
    pub steps: bool,
    /// The microphone opens again by itself.
    pub open: bool,
}

/// The silence that is enough after `said`. Only for what answers a question or stops the
/// steps that run: "no", "stop" and "right" are also how other sentences begin.
fn silence_after(said: &str, to: Short) -> Option<Duration> {
    match phrases::reply(said)? {
        Reply::No if to.question => Some(Duration::ZERO),
        Reply::Stop if to.question || to.steps => Some(Duration::ZERO),
        Reply::Yes if to.question && to.yes => Some(AFTER_YES),
        _ => None,
    }
}

/// Worth asking Claude about: not for the program itself, and not in the middle of a sentence.
fn is_whole(said: &str) -> bool {
    const GOES_ON: [&str; 14] = [
        "and", "then", "the", "a", "an", "to", "of", "on", "in", "with", "called", "but", "or",
        "that",
    ];
    let w = phrases::words(said);
    phrases::reply(said).is_none()
        && phrases::step(said).is_none()
        && !said.trim_end().ends_with([',', '…', '-'])
        && !said.trim_end().ends_with("...")
        && w.last().is_some_and(|l| !GOES_ON.contains(&l.as_str()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_answer_or_a_stop_needs_no_long_silence() {
        let idle = Short::default();
        let steps = Short {
            steps: true,
            ..idle
        };
        let strong = Short {
            question: true,
            ..steps
        };
        let plain = Short {
            yes: true,
            ..strong
        };
        for (said, to, want) in [
            ("No.", plain, Some(Duration::ZERO)),
            ("No.", strong, Some(Duration::ZERO)),
            ("Stop!", steps, Some(Duration::ZERO)),
            ("Yes.", plain, Some(AFTER_YES)),
            ("Yes.", strong, None),
            ("yes, remove it", plain, None),
            // how a longer sentence begins
            ("No,", idle, None),
            ("No,", steps, None),
            ("Stop", idle, None),
            ("Right,", idle, None),
            ("Right,", plain, None),
            ("open the ticket", plain, None),
        ] {
            assert_eq!(silence_after(said, to), want, "{said}");
        }
    }

    #[test]
    fn half_a_sentence_is_not_asked_about() {
        for s in ["Open the", "move it to done, and", "Zoom,", "so...", "yes"] {
            assert!(!is_whole(s), "{s}");
        }
        assert!(is_whole("Open the details of ticket one."));
    }

    #[test]
    fn what_agents_do_meanwhile_does_not_count() {
        let a = json!({"said": "x", "agent_screen": "1", "tickets": [1],
            "agents": [{"ticket": "a", "state": "working", "step": "1", "last_output": "x"}]});
        let b = json!({"said": "y", "agent_screen": "2", "tickets": [1],
            "agents": [{"ticket": "a", "state": "needs you", "step": "2", "last_output": "y"}]});
        assert_eq!(steady(&a), steady(&b));
        let mut c = b.clone();
        c["tickets"] = json!([2]);
        assert_ne!(steady(&a), steady(&c));
    }
}
