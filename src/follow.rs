//! Follow a running job's output while someone watches it.
//!
//! One follower per job, shared by every subscriber of that job. The first subscriber
//! starts it; it reads the job's output from osh every interval, turns it into events
//! and sends them to the subscribers, and keeps them so a later subscriber gets the
//! past too. It stops when the job has ended or when nobody is subscribed any more,
//! and then forgets the events; a later subscriber starts a new one from offset 0,
//! which gives the same `seq` numbers again.
//!
//! A follower only reads. It never writes to a ticket, its history or the run record,
//! and an osh error is a note event, never anything that touches the run.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use tokio::sync::broadcast;

use crate::live::{ClaudeParser, Event, OutputParser};
use crate::osh::{JobInfo, JobState, OshClient, OshError, OshTransport};

/// How often a follower reads a job's output.
pub const FOLLOW_EVERY: Duration = Duration::from_secs(2);
/// At most this many events of a job are kept for later subscribers.
pub const KEEP_EVENTS: usize = 5000;
/// Room in the channel to the subscribers; a subscriber further behind is told so.
const CHANNEL: usize = 1024;
/// The note at the start of `past` once older events were dropped.
pub const DROPPED_NOTE: &str = "earlier events are no longer available";
const OSH_NOTE: &str = "cannot read the job's output from osh right now; trying again";

/// What a subscriber gets: every event of the job so far, then new ones on `rx`.
///
/// Notes the follower makes itself (events dropped, an osh error) have `seq` 0: they are
/// not part of the job's numbered events, so they never move a client's resume point.
pub struct Subscription {
    pub past: Vec<Event>,
    pub rx: broadcast::Receiver<Event>,
}

impl Subscription {
    /// Only the past events after `after`. The note that earlier events were dropped is
    /// kept only when some of the events after `after` are among the dropped ones.
    pub fn since(mut self, after: u64) -> Self {
        let dropped = matches!(self.past.first(), Some(Event::Note { seq: 0, .. }));
        let first_kept = self.past.iter().filter_map(seq_of).find(|s| *s > 0);
        let lost = dropped && first_kept.is_some_and(|f| after.saturating_add(1) < f);
        let note = lost.then(|| self.past[0].clone());
        self.past.retain(|e| seq_of(e).is_some_and(|s| s > after));
        if let Some(n) = note {
            self.past.insert(0, n);
        }
        self
    }
}

/// The `seq` of an event; `None` for the kinds that have none (`step`, `waiting`).
pub fn seq_of(e: &Event) -> Option<u64> {
    match e {
        Event::Tool { seq, .. }
        | Event::ToolResult { seq, .. }
        | Event::Text { seq, .. }
        | Event::Output { seq, .. }
        | Event::End { seq, .. }
        | Event::Note { seq, .. }
        | Event::User { seq, .. } => Some(*seq),
        Event::Step { .. } | Event::Waiting { .. } => None,
    }
}

fn set_seq(e: &mut Event, n: u64) {
    match e {
        Event::Tool { seq, .. }
        | Event::ToolResult { seq, .. }
        | Event::Text { seq, .. }
        | Event::Output { seq, .. }
        | Event::End { seq, .. }
        | Event::Note { seq, .. }
        | Event::User { seq, .. } => *seq = n,
        Event::Step { .. } | Event::Waiting { .. } => {}
    }
}

fn lock<V>(m: &Mutex<V>) -> MutexGuard<'_, V> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// The followers of the jobs being watched. Cheap to clone; clones share the followers.
pub struct Followers<T: OshTransport> {
    inner: Arc<Inner<T>>,
}

impl<T: OshTransport> Clone for Followers<T> {
    fn clone(&self) -> Self {
        Followers {
            inner: self.inner.clone(),
        }
    }
}

struct Inner<T: OshTransport> {
    osh: Arc<OshClient<T>>,
    every: Duration,
    jobs: Mutex<HashMap<String, Arc<Job>>>,
}

/// One followed job: the events kept so far and the channel to its subscribers.
struct Job {
    kept: Mutex<Kept>,
    tx: broadcast::Sender<Event>,
}

#[derive(Default)]
struct Kept {
    events: VecDeque<Event>,
    dropped: bool,
}

impl Job {
    fn new() -> Self {
        Job {
            kept: Mutex::default(),
            tx: broadcast::channel(CHANNEL).0,
        }
    }

    /// The past and a receiver, taken under one lock so no event is missed or doubled.
    fn subscribe(&self) -> Subscription {
        let kept = lock(&self.kept);
        let mut past = Vec::with_capacity(kept.events.len() + 1);
        if kept.dropped {
            past.push(Event::Note {
                seq: 0,
                text: DROPPED_NOTE.into(),
            });
        }
        past.extend(kept.events.iter().cloned());
        let rx = self.tx.subscribe();
        Subscription { past, rx }
    }

    /// Keep `events` (at most `KEEP_EVENTS` in all) and send them to the subscribers.
    fn publish(&self, events: Vec<Event>) {
        if events.is_empty() {
            return;
        }
        let mut kept = lock(&self.kept);
        for e in events {
            kept.events.push_back(e.clone());
            if kept.events.len() > KEEP_EVENTS {
                kept.events.pop_front();
                kept.dropped = true;
            }
            // No receiver left is fine: the next look stops the follower.
            let _ = self.tx.send(e);
        }
    }

    /// Send an event that is not kept (a passing note).
    fn tell(&self, e: Event) {
        let _kept = lock(&self.kept);
        let _ = self.tx.send(e);
    }
}

impl<T: OshTransport> Followers<T> {
    /// `every`: the wait between two reads of a job's output (`FOLLOW_EVERY` in use).
    pub fn new(osh: Arc<OshClient<T>>, every: Duration) -> Self {
        Followers {
            inner: Arc::new(Inner {
                osh,
                every,
                jobs: Mutex::default(),
            }),
        }
    }

    /// Every event of `job` so far, then new ones. The first subscriber of a job starts
    /// its follower; `claude`: the job is a Claude step's (stdout is Claude's stream),
    /// else a `run` step's (both streams, one `output` event per line). Must be called
    /// within a Tokio runtime.
    pub fn subscribe(&self, job: &str, claude: bool) -> Subscription {
        let mut jobs = lock(&self.inner.jobs);
        if let Some(j) = jobs.get(job) {
            return j.subscribe();
        }
        let j = Arc::new(Job::new());
        let sub = j.subscribe();
        jobs.insert(job.to_string(), j.clone());
        drop(jobs);
        tokio::spawn(follow(self.inner.clone(), job.to_string(), claude, j));
        sub
    }

    /// How many jobs have a follower now (test support).
    #[doc(hidden)]
    pub fn followed(&self) -> usize {
        lock(&self.inner.jobs).len()
    }
}

impl<T: OshTransport> Inner<T> {
    /// Forget `job`'s follower `j`. Under the same lock as `subscribe`, so a subscriber
    /// never joins a follower that is about to stop. `only_unwatched`: only when no
    /// subscriber is left; `true` when it was forgotten.
    fn leave(&self, job: &str, j: &Arc<Job>, only_unwatched: bool) -> bool {
        let mut jobs = lock(&self.jobs);
        if only_unwatched && j.tx.receiver_count() > 0 {
            return false;
        }
        if jobs.get(job).is_some_and(|x| Arc::ptr_eq(x, j)) {
            jobs.remove(job);
        }
        true
    }
}

/// Turns a job's output into numbered events. One `seq` counter for the job, so the
/// numbers are the same on every read of the same output.
enum Reader {
    Claude(ClaudeParser),
    Run(OutputParser, OutputParser),
}

/// Numbers a job's events with one counter.
///
/// For a Claude step (stdout only) the numbers depend only on the output, so they are
/// the same on every read: a client can resume after a `seq`. For a `run` step the
/// events of a read are stdout's then stderr's, so the numbers depend on where the reads
/// fell; such a job is always sent again from its start (see the live route).
struct Numbered {
    reader: Reader,
    seq: u64,
    /// An `end` event was made (a Claude step's result line).
    ended: bool,
}

impl Numbered {
    fn new(claude: bool) -> Self {
        let reader = if claude {
            Reader::Claude(ClaudeParser::new())
        } else {
            Reader::Run(OutputParser::new("stdout"), OutputParser::new("stderr"))
        };
        Numbered {
            reader,
            seq: 0,
            ended: false,
        }
    }

    fn number(&mut self, mut events: Vec<Event>) -> Vec<Event> {
        for e in &mut events {
            self.seq += 1;
            set_seq(e, self.seq);
            self.ended |= matches!(e, Event::End { .. });
        }
        events
    }

    /// The events of one read: stdout's, then stderr's (a Claude step reads stdout only).
    fn feed(&mut self, stdout: &str, stderr: &str) -> Vec<Event> {
        let events = match &mut self.reader {
            Reader::Claude(p) => p.feed(stdout),
            Reader::Run(out, err) => {
                let mut v = out.feed(stdout);
                v.extend(err.feed(stderr));
                v
            }
        };
        self.number(events)
    }

    /// The job has ended and all of its output is read: the partial last lines, and for a
    /// `run` step an `end` event from how the job ended.
    fn finish(&mut self, info: &JobInfo) -> Vec<Event> {
        let events = match &mut self.reader {
            Reader::Claude(p) => {
                let mut v = p.finish();
                // No result line (the job crashed, was cancelled or lost): its end, from
                // how the job ended, so a viewer sees it and knows the job is over.
                if !self.ended && !v.iter().any(|e| matches!(e, Event::End { .. })) {
                    let mut o = outcome(info);
                    // Exit 0 with no `result` line is not a success: nothing was reported.
                    if (info.state, info.exit_code) == (JobState::Exited, Some(0)) {
                        o = "no report".into();
                    }
                    v.push(Event::End {
                        seq: 0,
                        turns: None,
                        cost_usd: None,
                        outcome: o,
                        duration_ms: None,
                    });
                }
                v
            }
            Reader::Run(out, err) => {
                let mut v = out.finish();
                v.extend(err.finish());
                v.push(Event::End {
                    seq: 0,
                    turns: None,
                    cost_usd: None,
                    outcome: outcome(info),
                    duration_ms: None,
                });
                v
            }
        };
        self.number(events)
    }
}

/// How a `run` step's job ended, in words.
fn outcome(info: &JobInfo) -> String {
    match (info.state, info.exit_code) {
        (JobState::Exited, Some(0)) => "success".into(),
        (JobState::Exited, Some(c)) => format!("exit code {c}"),
        (JobState::Exited, None) | (JobState::Running, _) => "ended".into(),
        (JobState::Cancelled, _) => "cancelled".into(),
        (JobState::Lost, _) => "lost".into(),
    }
}

/// Where the next read of a job's output starts.
#[derive(Default)]
struct Offsets {
    stdout: u64,
    stderr: u64,
}

/// The follower of `job`: a look now, then one every interval, until the job has ended
/// or nobody is subscribed.
async fn follow<T: OshTransport>(inner: Arc<Inner<T>>, job: String, claude: bool, j: Arc<Job>) {
    // However the task ends, a panic included, the job leaves the map, so its channel
    // closes and a later subscriber starts a new follower instead of joining a dead one.
    let _leave = Leave {
        inner: inner.clone(),
        job: job.clone(),
        j: j.clone(),
    };
    let mut numbered = Numbered::new(claude);
    let mut at = Offsets::default();
    loop {
        if inner.leave(&job, &j, true) {
            return;
        }
        match look(&inner.osh, &job, &j, &mut numbered, &mut at).await {
            Ok(true) => return,
            Ok(false) => {}
            Err(_) => j.tell(Event::Note {
                seq: 0,
                text: OSH_NOTE.into(),
            }),
        }
        tokio::time::sleep(inner.every).await;
    }
}

/// Takes a follower's job out of the map when the follower's task ends.
struct Leave<T: OshTransport> {
    inner: Arc<Inner<T>>,
    job: String,
    j: Arc<Job>,
}

impl<T: OshTransport> Drop for Leave<T> {
    fn drop(&mut self) {
        // Only this follower's own entry: a new one for the same job may be there.
        self.inner.leave(&self.job, &self.j, false);
    }
}

/// One look: the job's state first, then all of its output that is there now, so an
/// ended job's output is read to its end. `Ok(true)`: the job has ended.
async fn look<T: OshTransport>(
    osh: &OshClient<T>,
    job: &str,
    j: &Job,
    numbered: &mut Numbered,
    at: &mut Offsets,
) -> Result<bool, OshError> {
    let info = osh.job_status(job).await?;
    loop {
        let c = osh.job_output_from(job, at.stdout, at.stderr).await?;
        j.publish(numbered.feed(&c.stdout, &c.stderr));
        let moved = c.stdout_offset != at.stdout || c.stderr_offset != at.stderr;
        (at.stdout, at.stderr) = (c.stdout_offset, c.stderr_offset);
        if !c.more || !moved {
            break;
        }
    }
    if info.state == JobState::Running {
        return Ok(false);
    }
    j.publish(numbered.finish(&info));
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    const EVERY: Duration = Duration::from_millis(100);

    /// osh with one job whose output grows as the test writes it; `job_output` honours
    /// the offsets and gives at most `chunk` bytes a reply.
    #[derive(Default)]
    struct Grow {
        out: Mutex<(String, String)>,
        ended: Mutex<Option<i64>>,
        failing: AtomicBool,
        panics: AtomicBool,
        outputs: AtomicUsize,
        statuses: AtomicUsize,
        chunk: Mutex<Option<usize>>,
    }

    impl Grow {
        fn write(&self, stdout: &str, stderr: &str) {
            let mut o = lock(&self.out);
            o.0.push_str(stdout);
            o.1.push_str(stderr);
        }
        fn end(&self, code: i64) {
            *lock(&self.ended) = Some(code);
        }
        fn outputs(&self) -> usize {
            self.outputs.load(Ordering::SeqCst)
        }
    }

    fn part(s: &str, from: u64, max: Option<usize>) -> (String, u64, bool) {
        let from = (from as usize).min(s.len());
        let to = max.map_or(s.len(), |m| s.len().min(from + m));
        (s[from..to].to_string(), to as u64, to < s.len())
    }

    impl OshTransport for Grow {
        async fn call(&self, tool: &str, args: Value) -> Result<Value, OshError> {
            if self.panics.swap(false, Ordering::SeqCst) {
                panic!("the transport broke");
            }
            if self.failing.load(Ordering::SeqCst) {
                return Err(OshError::Unreachable("down".into()));
            }
            match tool {
                "job_status" => {
                    self.statuses.fetch_add(1, Ordering::SeqCst);
                    Ok(match *lock(&self.ended) {
                        None => json!({"state": "running"}),
                        Some(c) => json!({"state": "exited", "exit_code": c}),
                    })
                }
                "job_output" => {
                    self.outputs.fetch_add(1, Ordering::SeqCst);
                    let o = lock(&self.out);
                    let max = *lock(&self.chunk);
                    let (so, so_at, so_more) =
                        part(&o.0, args["stdout_offset"].as_u64().unwrap(), max);
                    let (se, se_at, se_more) =
                        part(&o.1, args["stderr_offset"].as_u64().unwrap(), max);
                    Ok(json!({"stdout": so, "stderr": se, "stdout_offset": so_at,
                        "stderr_offset": se_at, "more": so_more || se_more}))
                }
                _ => Err(OshError::Bad(format!("no {tool}"))),
            }
        }
    }

    fn setup() -> (Arc<Grow>, Followers<Arc<Grow>>) {
        let g = Arc::new(Grow::default());
        let f = Followers::new(Arc::new(OshClient::new(g.clone())), EVERY);
        (g, f)
    }

    fn text_line(t: &str) -> String {
        json!({"type":"assistant","parent_tool_use_id":null,
            "message":{"content":[{"type":"text","text":t}]}})
        .to_string()
            + "\n"
    }

    async fn next(rx: &mut broadcast::Receiver<Event>) -> Event {
        recv(rx).await.expect("channel closed")
    }

    /// One receive, failing the test when nothing comes in a minute (of paused time).
    async fn recv(
        rx: &mut broadcast::Receiver<Event>,
    ) -> Result<Event, broadcast::error::RecvError> {
        tokio::time::timeout(Duration::from_secs(60), rx.recv())
            .await
            .expect("no event in time")
    }

    fn text_of(e: &Event) -> (u64, String) {
        match e {
            Event::Text { seq, text, .. } => (*seq, text.clone()),
            Event::Output { seq, text, .. } => (*seq, text.clone()),
            Event::Note { seq, text } => (*seq, text.clone()),
            e => panic!("unexpected {e:?}"),
        }
    }

    #[tokio::test(start_paused = true)]
    async fn events_arrive_as_output_grows() {
        let (g, f) = setup();
        let one = text_line("one");
        // The first line, and half of the second (still being written).
        let two = text_line("two");
        let (a, b) = two.split_at(10);
        g.write(&format!("{one}{a}"), "");
        let mut sub = f.subscribe("j1", true);
        assert!(sub.past.is_empty());
        assert_eq!(text_of(&next(&mut sub.rx).await), (1, "one".into()));
        tokio::time::sleep(EVERY * 3).await;
        assert!(sub.rx.try_recv().is_err(), "a partial line waits");
        g.write(b, "");
        assert_eq!(text_of(&next(&mut sub.rx).await), (2, "two".into()));
        g.write(&text_line("three"), "");
        assert_eq!(text_of(&next(&mut sub.rx).await), (3, "three".into()));
        // The job ends: its end (no result line, so from how it ended), then the
        // follower stops and the channel closes.
        g.end(0);
        assert!(matches!(next(&mut sub.rx).await, Event::End { seq: 4, .. }));
        let r = recv(&mut sub.rx).await;
        assert!(
            matches!(r, Err(broadcast::error::RecvError::Closed)),
            "{r:?}"
        );
        assert_eq!(f.followed(), 0);
    }

    #[tokio::test(start_paused = true)]
    async fn an_ended_claude_job_without_a_result_line_gets_one_end() {
        let (g, f) = setup();
        g.write(&text_line("working"), "");
        g.end(2);
        let mut sub = f.subscribe("j1", true);
        let mut got = Vec::new();
        while let Ok(e) = recv(&mut sub.rx).await {
            got.push(e);
        }
        assert_eq!(got.len(), 2, "{got:?}");
        assert_eq!(
            got[1],
            Event::End {
                seq: 2,
                turns: None,
                cost_usd: None,
                outcome: "exit code 2".into(),
                duration_ms: None,
            }
        );
        // With a result line, its own end is the only one.
        let (g, f) = setup();
        g.write(r#"{"type":"result","subtype":"success","num_turns":1}"#, "");
        g.write("\n", "");
        g.end(1);
        let mut sub = f.subscribe("j1", true);
        let mut got = Vec::new();
        while let Ok(e) = recv(&mut sub.rx).await {
            got.push(e);
        }
        assert_eq!(got.len(), 1, "{got:?}");
        assert!(matches!(&got[0], Event::End { outcome, .. } if outcome == "success"));
    }

    #[tokio::test(start_paused = true)]
    async fn claude_job_exit_0_without_result_ends_no_report() {
        let (g, f) = setup();
        g.write(&text_line("working"), "");
        g.end(0);
        let mut sub = f.subscribe("j1", true);
        let mut got = Vec::new();
        while let Ok(e) = recv(&mut sub.rx).await {
            got.push(e);
        }
        assert!(
            matches!(got.last(), Some(Event::End { outcome, .. }) if outcome == "no report"),
            "{got:?}"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_late_subscriber_gets_the_past_then_the_new() {
        let (g, f) = setup();
        g.write(&(text_line("a") + &text_line("b")), "");
        let mut first = f.subscribe("j1", true);
        next(&mut first.rx).await;
        next(&mut first.rx).await;
        let mut late = f.subscribe("j1", true);
        let past: Vec<_> = late.past.iter().map(text_of).collect();
        assert_eq!(past, vec![(1, "a".into()), (2, "b".into())]);
        g.write(&text_line("c"), "");
        assert_eq!(text_of(&next(&mut late.rx).await), (3, "c".into()));
        assert_eq!(text_of(&next(&mut first.rx).await), (3, "c".into()));
        // Asked for after seq 1: only what follows it.
        let since = f.subscribe("j1", true).since(1);
        let past: Vec<_> = since.past.iter().map(text_of).collect();
        assert_eq!(past, vec![(2, "b".into()), (3, "c".into())]);
    }

    #[tokio::test(start_paused = true)]
    async fn two_subscribers_share_one_follower() {
        let (g, f) = setup();
        g.write(&text_line("a"), "");
        let mut one = f.subscribe("j1", true);
        let mut two = f.subscribe("j1", true);
        assert_eq!(f.followed(), 1);
        next(&mut one.rx).await;
        assert!(two.past.is_empty());
        assert_eq!(text_of(&next(&mut two.rx).await), (1, "a".into()));
        let before = g.outputs();
        tokio::time::sleep(EVERY * 10).await;
        // One read a look, whatever the number of subscribers.
        let reads = g.outputs() - before;
        assert!((9..=11).contains(&reads), "{reads} reads in 10 intervals");
    }

    #[tokio::test(start_paused = true)]
    async fn no_subscriber_no_reads() {
        let (g, f) = setup();
        g.write(&text_line("a"), "");
        let mut sub = f.subscribe("j1", true);
        next(&mut sub.rx).await;
        drop(sub);
        tokio::time::sleep(EVERY * 3).await;
        assert_eq!(f.followed(), 0);
        let reads = g.outputs();
        tokio::time::sleep(EVERY * 10).await;
        assert_eq!(g.outputs(), reads, "reads went on with nobody watching");
        // A later subscriber starts again from offset 0: the same numbers.
        g.write(&text_line("b"), "");
        let mut again = f.subscribe("j1", true);
        assert!(again.past.is_empty());
        assert_eq!(text_of(&next(&mut again.rx).await), (1, "a".into()));
        assert_eq!(text_of(&next(&mut again.rx).await), (2, "b".into()));
    }

    #[tokio::test(start_paused = true)]
    async fn an_osh_error_sends_a_note_and_the_follower_tries_again() {
        let (g, f) = setup();
        g.failing.store(true, Ordering::SeqCst);
        let mut sub = f.subscribe("j1", true);
        assert_eq!(text_of(&next(&mut sub.rx).await), (0, OSH_NOTE.into()));
        g.write(&text_line("a"), "");
        g.failing.store(false, Ordering::SeqCst);
        // Notes may come meanwhile; then the output, numbered from 1.
        loop {
            let e = next(&mut sub.rx).await;
            if let Event::Note { seq: 0, .. } = e {
                continue;
            }
            assert_eq!(text_of(&e), (1, "a".into()));
            break;
        }
        // Notes are passing: a new subscriber does not get them.
        let late = f.subscribe("j1", true);
        assert_eq!(late.past.len(), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn a_follower_that_panics_leaves_and_a_new_one_starts() {
        let (g, f) = setup();
        g.write(&text_line("a"), "");
        g.panics.store(true, Ordering::SeqCst);
        let mut sub = f.subscribe("j1", true);
        let r = recv(&mut sub.rx).await;
        assert!(
            matches!(r, Err(broadcast::error::RecvError::Closed)),
            "{r:?}"
        );
        assert_eq!(f.followed(), 0);
        let mut again = f.subscribe("j1", true);
        assert_eq!(text_of(&next(&mut again.rx).await), (1, "a".into()));
    }

    #[tokio::test(start_paused = true)]
    async fn a_run_step_gets_output_events_and_an_end() {
        let (g, f) = setup();
        g.write("out 1\nout 2\n", "err 1\n");
        let mut sub = f.subscribe("j1", false);
        let mut got = Vec::new();
        for _ in 0..3 {
            got.push(next(&mut sub.rx).await);
        }
        let want = |seq, stream: &str, text: &str| Event::Output {
            seq,
            stream: stream.into(),
            text: text.into(),
        };
        // stdout of a read, then its stderr, with one count.
        assert_eq!(
            got,
            vec![
                want(1, "stdout", "out 1"),
                want(2, "stdout", "out 2"),
                want(3, "stderr", "err 1")
            ]
        );
        // A last line with no newline comes out once the job has ended, then the end.
        g.write("tail", "");
        g.end(3);
        assert_eq!(next(&mut sub.rx).await, want(4, "stdout", "tail"));
        assert_eq!(
            next(&mut sub.rx).await,
            Event::End {
                seq: 5,
                turns: None,
                cost_usd: None,
                outcome: "exit code 3".into(),
                duration_ms: None,
            }
        );
        let r = recv(&mut sub.rx).await;
        assert!(
            matches!(r, Err(broadcast::error::RecvError::Closed)),
            "{r:?}"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn an_ended_jobs_output_is_read_to_its_end_in_many_replies() {
        let (g, f) = setup();
        *lock(&g.chunk) = Some(7);
        g.write("line one\nline two\nline three\n", "");
        g.end(0);
        let mut sub = f.subscribe("j1", false);
        let mut got = Vec::new();
        while let Ok(e) = recv(&mut sub.rx).await {
            got.push(e);
        }
        assert_eq!(got.len(), 4, "{got:?}");
        assert!(matches!(&got[3], Event::End { seq: 4, outcome, .. } if outcome == "success"));
    }

    #[tokio::test(start_paused = true)]
    async fn past_keeps_the_last_5000_events_after_a_note() {
        let (g, f) = setup();
        let lines: String = (1..=KEEP_EVENTS + 10).map(|i| format!("l{i}\n")).collect();
        g.write(&lines, "");
        let mut sub = f.subscribe("j1", false);
        // Wait until the follower has read it all.
        loop {
            match recv(&mut sub.rx).await {
                Ok(Event::Output { seq, .. }) if seq as usize == KEEP_EVENTS + 10 => break,
                Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => {}
                Err(e) => panic!("{e}"),
            }
        }
        let late = f.subscribe("j1", false);
        assert_eq!(late.past.len(), KEEP_EVENTS + 1);
        assert_eq!(text_of(&late.past[0]), (0, DROPPED_NOTE.into()));
        assert_eq!(seq_of(&late.past[1]), Some(11));
        // After a seq still kept: no note. After one dropped: the note, then what is kept.
        let since = f.subscribe("j1", false).since(10);
        assert_eq!(since.past.len(), KEEP_EVENTS);
        assert_eq!(seq_of(&since.past[0]), Some(11));
        let since = f.subscribe("j1", false).since(5);
        assert_eq!(since.past.len(), KEEP_EVENTS + 1);
        assert_eq!(text_of(&since.past[0]), (0, DROPPED_NOTE.into()));
    }
}
