//! The overview of the other computers: a small summary of each one (its link state, its
//! projects with their counts, its working agents and today's cost), kept live while
//! someone watches. The TUI and the web page read it through this Mac's server.
//!
//! While at least one [`Watch`] lives, a supervisor task runs one follower task per computer
//! of `computers.toml`. A follower reads only today's routes of that computer's server
//! (`/api/projects`, `/api/tickets`, `/api/runner`, `/api/cost/today`, `/api/events`)
//! through [`Remotes`], so an older server is still summarised. Each follower is its own
//! task with its own limits: one slow computer never delays another. When the last watcher
//! leaves, the followers stop and the links close by [`Remotes`]' idle rule.
//!
//! A summary holds no token, and its texts come from [`link_state_of`] only.

use super::Computer;
use super::remotes::Remotes;
use crate::ticket::Status;
use crate::tui::client::SseParser;
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;
use tokio::sync::{Notify, broadcast};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

/// A computer's summary is rebuilt at most once per this (the last change of a burst is
/// always rebuilt, at the end of its window).
pub const REBUILD_EVERY: Duration = Duration::from_millis(500);
/// The limit of one request to another computer's server.
pub const FETCH_LIMIT: Duration = Duration::from_secs(5);
/// How long a computer's event stream may send nothing before its link counts as broken:
/// about 2.5 times the server's 15 s keep-alive, so a computer that dropped off the network
/// stops showing as up well before the reconnect waits' 60 s.
pub const SILENCE: Duration = Duration::from_secs(40);
/// How often `computers.toml` is read again while watched.
pub const RESCAN_EVERY: Duration = Duration::from_secs(1);
/// The largest answer read from another computer's server.
pub const REPLY_MAX: usize = 4 << 20;

/// How this Mac reaches a computer now.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LinkState {
    /// This Mac.
    Local,
    Connected,
    Connecting,
    /// Nobody watches: no link is kept.
    Idle,
    Off,
    /// Reached, but its millhouse server is not running.
    NotRunning,
}

/// What the overview shows of one computer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Summary {
    pub name: String,
    pub state: LinkState,
    /// Why it is off, in the header's words.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
    /// When its server last sent anything (RFC 3339).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seen: Option<String>,
    #[serde(default)]
    pub projects: Vec<ProjectSummary>,
    #[serde(default)]
    pub agents: Vec<AgentSummary>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_today_usd: Option<f64>,
    /// The Claude providers whose token its runner found not accepted.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub claude_token_bad: Vec<String>,
}

impl Summary {
    /// A computer nobody watches: nothing known.
    pub fn idle(name: &str) -> Summary {
        Summary {
            name: name.to_string(),
            state: LinkState::Idle,
            why: None,
            seen: None,
            projects: vec![],
            agents: vec![],
            cost_today_usd: None,
            claude_token_bad: vec![],
        }
    }

    /// Whether `other` shows anything else than this (the seen time left out).
    fn differs(&self, other: &Summary) -> bool {
        self.state != other.state
            || self.why != other.why
            || self.projects != other.projects
            || self.agents != other.agents
            || self.cost_today_usd != other.cost_today_usd
            || self.claude_token_bad != other.claude_token_bad
    }

    /// Off (or not running) for `err`: nothing of before is shown.
    fn go_off(&mut self, err: &str) {
        let (state, why) = link_state_of(err);
        self.state = state;
        self.why = why;
        self.projects.clear();
        self.agents.clear();
        self.cost_today_usd = None;
    }
}

/// A status line under a project row: `warn` is the warning colour, else faint.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatusLine {
    pub warn: bool,
    pub text: String,
}

/// What a project's list entry says it needs, for the rows under it in the left part:
/// its image line, whether no GitHub token is stored, and the token warning (7 days or fewer).
/// `waits`: a ticket of the project waits for an image.
pub fn project_needs(entry: &Value, waits: bool) -> (Option<StatusLine>, bool, Option<String>) {
    let image = crate::tui::image_box::project_line(entry, waits)
        .map(|(warn, text, _)| StatusLine { warn, text });
    let token = entry
        .get("github_token")
        .filter(|t| t.get("link").is_some_and(Value::is_string));
    let on_github = entry
        .get("repo_url")
        .and_then(Value::as_str)
        .and_then(crate::gh::github_slug)
        .is_some();
    let days = token.and_then(|t| t.get("days_left")?.as_i64());
    let missing = on_github && token.is_some() && days.is_none();
    let warn = days
        .filter(|d| *d <= 7)
        .map(|d| format!("⚠ token {}", crate::tui::toasts::expiry_phrase(d)));
    (image, missing, warn)
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectSummary {
    pub name: String,
    pub needs_you: usize,
    pub working: usize,
    pub blocked: usize,
    /// A blocked ticket waits for a GitHub token.
    #[serde(default)]
    pub token_blocked: bool,
    #[serde(default)]
    pub removing: bool,
    /// Its image line (`⚠ needs an image`, the image work).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<StatusLine>,
    /// No GitHub token is stored for its repository.
    #[serde(default)]
    pub token_missing: bool,
    /// `⚠ token expires in N days`, when 7 days or fewer are left.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_warn: Option<String>,
    /// Its context (`personal`, `work`), as the project entry names it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<String>,
}

/// One ticket an agent works on, waits on the owner for, or keeps a session of.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentSummary {
    pub ticket: String,
    pub project: String,
    pub title: String,
    pub status: Status,
    /// When its question was asked, else when the ticket was created (RFC 3339).
    pub since: String,
    #[serde(default)]
    pub step: Option<String>,
    #[serde(default)]
    pub index: Option<u64>,
    #[serde(default)]
    pub total: Option<u64>,
    #[serde(default)]
    pub attempt: Option<u64>,
    #[serde(default)]
    pub claude: bool,
    #[serde(default)]
    pub has_session: bool,
}

fn text(v: &Value) -> Option<String> {
    v.as_str().map(String::from)
}

/// The summary of a computer from its answers to `GET /api/projects`, `/api/tickets`,
/// `/api/runner` and (when it answered) `/api/cost/today`. `state` is `Connected` and
/// `seen` is None: the caller sets both. A missing or odd field is a default.
pub fn summarize(
    name: &str,
    projects: &Value,
    tickets: &Value,
    runner: &Value,
    cost: Option<&Value>,
) -> Summary {
    let empty = vec![];
    let mut out: Vec<ProjectSummary> = projects
        .as_array()
        .unwrap_or(&empty)
        .iter()
        .filter_map(|p| {
            let name = text(&p["name"]).filter(|n| !n.is_empty())?;
            let waits = tickets.as_array().unwrap_or(&empty).iter().any(|e| {
                let t = &e["ticket"];
                e["kind"] == "ok"
                    && t["status"] == "blocked"
                    && t["blocked_kind"].as_str() == Some(crate::toolchains::IMAGE_KIND)
                    && text(&t["project"]).as_deref() == Some(name.as_str())
            });
            let (image, token_missing, token_warn) = project_needs(p, waits);
            Some(ProjectSummary {
                name,
                needs_you: 0,
                working: 0,
                blocked: 0,
                token_blocked: false,
                removing: !p["removing"].is_null(),
                image,
                token_missing,
                token_warn,
                context: text(&p["context"]).filter(|c| !c.is_empty()),
            })
        })
        .collect();
    // Board order: the order of `/api/tickets`.
    let listed: Vec<&Value> = tickets
        .as_array()
        .unwrap_or(&empty)
        .iter()
        .filter(|e| e["kind"] == "ok" && e["ticket"].is_object())
        .map(|e| &e["ticket"])
        .collect();
    let mut agents: Vec<(usize, u8, AgentSummary)> = vec![];
    for t in listed {
        let Some(id) = text(&t["id"]).filter(|i| !i.is_empty()) else {
            continue;
        };
        let project = text(&t["project"])
            .filter(|p| !p.is_empty())
            .or_else(|| id.split_once('/').map(|(p, _)| p.to_string()));
        let Some(project) = project else { continue };
        let status: Status = serde_json::from_value(t["status"].clone()).unwrap_or_default();
        let at = match out.iter().position(|p| p.name == project) {
            Some(i) => i,
            None => {
                out.push(ProjectSummary {
                    name: project.clone(),
                    needs_you: 0,
                    working: 0,
                    blocked: 0,
                    token_blocked: false,
                    removing: false,
                    ..Default::default()
                });
                out.len() - 1
            }
        };
        let p = &mut out[at];
        match status {
            Status::NeedsYou => p.needs_you += 1,
            Status::Working => p.working += 1,
            Status::Blocked => {
                p.blocked += 1;
                if t["blocked_kind"].as_str() == Some(crate::github_token::GITHUB_TOKEN_KIND) {
                    p.token_blocked = true;
                }
            }
            _ => {}
        }
        let has_session = runner["chat"][&id]["session_id"]
            .as_str()
            .is_some_and(|s| !s.is_empty());
        let rank = match status {
            Status::NeedsYou => 0,
            Status::Working => 1,
            Status::InReview if has_session => 2,
            _ => continue,
        };
        let step = runner_step(runner, &id);
        agents.push((
            at,
            rank,
            AgentSummary {
                ticket: id,
                project,
                title: text(&t["title"]).unwrap_or_default(),
                status,
                since: text(&t["question"]["asked_at"])
                    .or_else(|| text(&t["created_at"]))
                    .unwrap_or_default(),
                step: text(&step["step"]),
                index: step["index"].as_u64(),
                total: step["total"].as_u64(),
                attempt: step["attempt"].as_u64(),
                claude: step["claude"].as_bool().unwrap_or(false),
                has_session,
            },
        ));
    }
    // Stable: board order within a project and a rank.
    agents.sort_by_key(|(at, rank, _)| (*at, *rank));
    Summary {
        name: name.to_string(),
        state: LinkState::Connected,
        why: None,
        seen: None,
        projects: out,
        agents: agents.into_iter().map(|(_, _, a)| a).collect(),
        cost_today_usd: cost.and_then(|c| c["total_usd"].as_f64()),
        claude_token_bad: runner["claude_tokens"]
            .as_object()
            .map(|m| {
                m.iter()
                    .filter(|(_, h)| h["state"] == "bad")
                    .map(|(name, _)| name.clone())
                    .collect()
            })
            .unwrap_or_default(),
    }
}

/// The runner's step entry of ticket `id`: `/api/runner` lists them (`[{"id": ..}]`); a
/// map by id is read too.
fn runner_step<'a>(runner: &'a Value, id: &str) -> &'a Value {
    static NONE: Value = Value::Null;
    match &runner["tickets"] {
        Value::Array(v) => v.iter().find(|t| t["id"] == id).unwrap_or(&NONE),
        m @ Value::Object(_) => &m[id],
        _ => &NONE,
    }
}

/// The link state and the header's reason for an error text of [`Remotes`].
pub fn link_state_of(err: &str) -> (LinkState, Option<String>) {
    if err.contains("is not running") {
        return (LinkState::NotRunning, None);
    }
    let why = if err.contains("ssh needs a key") {
        "ssh needs a key"
    } else if err.contains("no millhouse") {
        "no millhouse there"
    } else if err.contains("setup isn't finished") {
        "setup isn't finished there"
    } else {
        return (LinkState::Off, None);
    };
    (LinkState::Off, Some(why.to_string()))
}

/// The words after a computer's name in its group header.
pub fn header_note(s: &Summary, now: OffsetDateTime) -> String {
    match s.state {
        LinkState::Local => "local".into(),
        LinkState::Connected => "ssh".into(),
        LinkState::Connecting | LinkState::Idle => "connecting…".into(),
        LinkState::NotRunning => "server not running".into(),
        LinkState::Off => {
            if let Some(why) = &s.why {
                return why.clone();
            }
            let seen = s
                .seen
                .as_deref()
                .and_then(|t| OffsetDateTime::parse(t, &Rfc3339).ok());
            match seen {
                Some(at) => format!(
                    "off · seen {}",
                    crate::tui::theme::age((now - at).whole_seconds())
                ),
                None => "off".into(),
            }
        }
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn now_text() -> Option<String> {
    OffsetDateTime::now_utc().format(&Rfc3339).ok()
}

#[derive(Default)]
struct Watching {
    count: usize,
    /// The supervisor's token while one runs.
    cancel: Option<CancellationToken>,
}

struct Inner {
    remotes: Remotes,
    /// The summaries of the computers followed now or before; never held across an await.
    summaries: Mutex<BTreeMap<String, Summary>>,
    watching: Mutex<Watching>,
    changes: broadcast::Sender<String>,
    rescan: Notify,
}

impl Inner {
    /// Change `name`'s summary with `f` unless `cancel` (the writer's) was cancelled; the
    /// name is announced when anything but the seen time changed.
    fn update(&self, name: &str, cancel: &CancellationToken, f: impl FnOnce(&mut Summary)) {
        let changed = {
            let mut all = lock(&self.summaries);
            if cancel.is_cancelled() {
                return;
            }
            let s = all
                .entry(name.to_string())
                .or_insert_with(|| Summary::idle(name));
            let old = s.clone();
            f(s);
            old.differs(s)
        };
        if changed {
            let _ = self.changes.send(name.to_string());
        }
    }
}

/// The overview of the other computers. Cheap to clone.
#[derive(Clone)]
pub struct Overview {
    inner: Arc<Inner>,
}

/// Keeps the overview live while it lives.
pub struct Watch {
    inner: Arc<Inner>,
}

impl Drop for Watch {
    fn drop(&mut self) {
        let mut w = lock(&self.inner.watching);
        w.count = w.count.saturating_sub(1);
        if w.count > 0 {
            return;
        }
        let Some(cancel) = w.cancel.take() else {
            return;
        };
        cancel.cancel();
        // Under the watch lock: a new watcher's followers start after this.
        let mut changed = vec![];
        {
            let mut all = lock(&self.inner.summaries);
            for s in all.values_mut() {
                let seen = s.seen.take();
                let idle = Summary {
                    seen,
                    ..Summary::idle(&s.name)
                };
                if s.differs(&idle) {
                    changed.push(s.name.clone());
                }
                *s = idle;
            }
        }
        drop(w);
        for name in changed {
            let _ = self.inner.changes.send(name);
        }
    }
}

impl Overview {
    pub fn new(remotes: Remotes) -> Overview {
        Overview {
            inner: Arc::new(Inner {
                remotes,
                summaries: Mutex::new(BTreeMap::new()),
                watching: Mutex::new(Watching::default()),
                changes: broadcast::channel(64).0,
                rescan: Notify::new(),
            }),
        }
    }

    /// Keep the summaries live (and the links open) while the guard lives.
    pub fn watch(&self) -> Watch {
        let mut w = lock(&self.inner.watching);
        w.count += 1;
        if w.cancel.is_none() {
            let cancel = CancellationToken::new();
            tokio::spawn(supervise(self.inner.clone(), cancel.clone()));
            w.cancel = Some(cancel);
        }
        Watch {
            inner: self.inner.clone(),
        }
    }

    /// How many watchers there are now.
    pub fn watchers(&self) -> usize {
        lock(&self.inner.watching).count
    }

    /// The summary of every computer of `computers.toml` (this Mac left out), in the file's
    /// order. A file that cannot be read gives the summaries known.
    pub fn summaries(&self) -> Vec<Summary> {
        let all = lock(&self.inner.summaries);
        match self.inner.remotes.listed() {
            Ok(list) => list
                .iter()
                .map(|c| {
                    all.get(&c.name)
                        .cloned()
                        .unwrap_or_else(|| Summary::idle(&c.name))
                })
                .collect(),
            Err(_) => all.values().cloned().collect(),
        }
    }

    /// The names of the computers whose summary changes from now on.
    pub fn changes(&self) -> broadcast::Receiver<String> {
        self.inner.changes.subscribe()
    }

    /// Read `computers.toml` again now (when watched).
    pub fn rescan(&self) {
        self.inner.rescan.notify_one();
    }
}

/// Follows the computers of the file until `cancel`: one follower each, stopped when its
/// entry is removed or changed.
async fn supervise(inner: Arc<Inner>, cancel: CancellationToken) {
    let every = inner.remotes.times().rescan_every;
    let mut followers: HashMap<String, (Computer, CancellationToken)> = HashMap::new();
    loop {
        // A file that cannot be read changes nothing.
        if let Ok(list) = inner.remotes.listed() {
            let mut gone = vec![];
            followers.retain(|name, (c, token)| {
                let now = list.iter().find(|x| &x.name == name);
                if now == Some(c) {
                    return true;
                }
                token.cancel();
                gone.push((name.clone(), now.is_none()));
                false
            });
            for (name, removed) in gone {
                let changed = {
                    let mut all = lock(&inner.summaries);
                    if removed {
                        all.remove(&name).is_some()
                    } else {
                        // Changed in the file: it starts again from nothing.
                        let old = all.insert(name.clone(), Summary::idle(&name));
                        old.is_some_and(|o| o.differs(&Summary::idle(&name)))
                    }
                };
                if removed {
                    inner.remotes.close(&name).await;
                }
                if changed {
                    let _ = inner.changes.send(name);
                }
            }
            // Removed while nobody watched.
            let stale: Vec<String> = {
                let mut all = lock(&inner.summaries);
                let stale: Vec<String> = all
                    .keys()
                    .filter(|n| !list.iter().any(|c| &c.name == *n))
                    .cloned()
                    .collect();
                for n in &stale {
                    all.remove(n);
                }
                stale
            };
            for name in stale {
                let _ = inner.changes.send(name);
            }
            for c in list {
                if !followers.contains_key(&c.name) {
                    let token = cancel.child_token();
                    tokio::spawn(follow(inner.clone(), c.name.clone(), token.clone()));
                    followers.insert(c.name.clone(), (c, token));
                }
            }
            inner.remotes.note_scan();
        }
        tokio::select! {
            () = cancel.cancelled() => break,
            () = tokio::time::sleep(every) => {}
            () = inner.rescan.notified() => {}
        }
    }
    for (_, (_, token)) in followers {
        token.cancel();
    }
}

/// The four answers of a summary, fetched at once, each with `limit`. Only the cost may
/// fail.
async fn fetch_summary(remotes: &Remotes, name: &str, limit: Duration) -> Result<Summary, String> {
    let (projects, tickets, runner, cost) = tokio::join!(
        remotes.fetch_json(name, "projects", limit),
        remotes.fetch_json(name, "tickets", limit),
        remotes.fetch_json(name, "runner", limit),
        remotes.fetch_json(name, "cost/today", limit),
    );
    let (tickets, projects, runner) = (tickets?, projects?, runner?);
    Ok(summarize(
        name,
        &projects,
        &tickets,
        &runner,
        cost.ok().as_ref(),
    ))
}

/// Why a follower's round ended.
enum End {
    Cancelled,
    Failed(String),
}

/// Keeps `name`'s summary live until `cancel`: fetch, then follow its events, rebuilding
/// on each change; on any failure, off for a while, then again.
async fn follow(inner: Arc<Inner>, name: String, cancel: CancellationToken) {
    let times = inner.remotes.times();
    let mut attempt = 0;
    loop {
        let round = tokio::select! {
            () = cancel.cancelled() => End::Cancelled,
            e = follow_once(&inner, &name, &cancel, &times, &mut attempt) => e,
        };
        match round {
            End::Cancelled => return,
            End::Failed(err) => {
                inner.update(&name, &cancel, |s| s.go_off(&err));
            }
        }
        let wait = times.backoff.delay(attempt);
        attempt += 1;
        tokio::select! {
            () = cancel.cancelled() => return,
            () = tokio::time::sleep(wait) => {}
        }
    }
}

/// One round: the first fetch, then the event stream until it fails.
async fn follow_once(
    inner: &Inner,
    name: &str,
    cancel: &CancellationToken,
    times: &super::remotes::Times,
    attempt: &mut usize,
) -> End {
    // A retry after off stays off until it works: the header does not flicker.
    inner.update(name, cancel, |s| {
        if s.state == LinkState::Idle {
            s.state = LinkState::Connecting;
        }
    });
    let rebuild = || async {
        let s = fetch_summary(&inner.remotes, name, times.fetch_limit).await?;
        inner.update(name, cancel, |old| {
            *old = Summary {
                seen: now_text(),
                ..s
            };
        });
        Ok::<_, String>(Instant::now() + times.rebuild_every)
    };
    let mut next_allowed = match rebuild().await {
        Ok(t) => t,
        Err(e) => return End::Failed(e),
    };
    *attempt = 0;
    let mut body = match inner.remotes.follow_events(name).await {
        Ok(b) => b,
        Err(e) => return End::Failed(e),
    };
    let mut parser = SseParser::default();
    let mut pending = false;
    let mut silent_until = Instant::now() + times.backoff.idle;
    loop {
        tokio::select! {
            () = tokio::time::sleep_until(next_allowed), if pending => {
                pending = false;
                next_allowed = match rebuild().await {
                    Ok(t) => t,
                    Err(e) => return End::Failed(e),
                };
            }
            () = tokio::time::sleep_until(silent_until) => {
                return End::Failed(format!("{name}: its event stream went silent"));
            }
            chunk = body.next() => {
                let bytes = match chunk {
                    Some(Ok(b)) => b,
                    Some(Err(_)) | None => {
                        return End::Failed(format!("{name}: the connection broke"));
                    }
                };
                silent_until = Instant::now() + times.backoff.idle;
                inner.update(name, cancel, |s| s.seen = now_text());
                let Ok(events) = parser.push(&bytes) else {
                    return End::Failed(format!("{name}: its event stream sent too much"));
                };
                if events.iter().any(|e| e.event.as_deref() == Some("changed")) {
                    if Instant::now() >= next_allowed {
                        next_allowed = match rebuild().await {
                            Ok(t) => t,
                            Err(e) => return End::Failed(e),
                        };
                    } else {
                        // At the end of the window: the last change is never lost.
                        pending = true;
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use time::macros::datetime;

    fn ok(t: Value) -> Value {
        json!({"kind": "ok", "ticket": t, "problems": []})
    }

    #[test]
    fn summarize_counts_projects_and_lists_agents() {
        let a = "2026-12-13T09:00:00Z";
        let projects = json!([{"name": "web"}, {"name": "api", "removing": null}]);
        let tickets = json!([
            ok(
                json!({"id": "web/T-1", "title": "Ask", "project": "web", "status": "needs_you",
                "created_at": "2026-12-01T00:00:00Z",
                "question": {"text": "?", "choices": [], "step": "plan", "asked_at": a}})
            ),
            ok(
                json!({"id": "web/T-2", "title": "Build", "project": "web", "status": "working",
                "created_at": "2026-12-02T00:00:00Z"})
            ),
            ok(
                json!({"id": "web/T-3", "title": "Token", "project": "web", "status": "blocked",
                "created_at": "2026-12-03T00:00:00Z", "blocked_kind": "github_token"})
            ),
            ok(
                json!({"id": "api/T-1", "title": "Review", "project": "api", "status": "in_review",
                "created_at": "2026-12-04T00:00:00Z"})
            ),
            ok(
                json!({"id": "api/T-2", "title": "Gone", "project": "api", "status": "in_review",
                "created_at": "2026-12-05T00:00:00Z"})
            ),
        ]);
        let runner = json!({
            "running": true,
            "tickets": [{"id": "web/T-2", "step": "build", "index": 2, "total": 5,
                "attempt": 1, "claude": true}],
            "chat": {"api/T-1": {"session": true, "session_id": "s-1"},
                "api/T-2": {"session": false}}
        });
        let s = summarize("mini", &projects, &tickets, &runner, None);
        assert_eq!(s.name, "mini");
        assert_eq!(s.state, LinkState::Connected);
        assert_eq!(s.seen, None);
        assert_eq!(s.cost_today_usd, None);
        assert_eq!(
            s.projects,
            vec![
                ProjectSummary {
                    name: "web".into(),
                    needs_you: 1,
                    working: 1,
                    blocked: 1,
                    token_blocked: true,
                    removing: false,
                    ..Default::default()
                },
                ProjectSummary {
                    name: "api".into(),
                    needs_you: 0,
                    working: 0,
                    blocked: 0,
                    token_blocked: false,
                    removing: false,
                    ..Default::default()
                },
            ]
        );
        let ids: Vec<&str> = s.agents.iter().map(|a| a.ticket.as_str()).collect();
        assert_eq!(ids, ["web/T-1", "web/T-2", "api/T-1"]);
        let ask = &s.agents[0];
        assert_eq!((ask.status, ask.since.as_str()), (Status::NeedsYou, a));
        assert_eq!((ask.project.as_str(), ask.title.as_str()), ("web", "Ask"));
        let build = &s.agents[1];
        assert_eq!(build.status, Status::Working);
        assert_eq!(build.since, "2026-12-02T00:00:00Z");
        assert_eq!(build.step.as_deref(), Some("build"));
        assert_eq!(
            (build.index, build.total, build.attempt),
            (Some(2), Some(5), Some(1))
        );
        assert!(build.claude);
        assert!(!build.has_session);
        let review = &s.agents[2];
        assert_eq!(review.status, Status::InReview);
        assert!(review.has_session);
        assert_eq!(review.step, None);
    }

    #[test]
    fn summarize_orders_agents_by_project_then_status_then_board() {
        let projects = json!([{"name": "b"}, {"name": "a"}]);
        let t = |id: &str, p: &str, status: &str| {
            ok(json!({"id": id, "project": p, "status": status,
                "created_at": "2026-12-01T00:00:00Z"}))
        };
        let tickets = json!([
            t("a/T-1", "a", "working"),
            t("b/T-1", "b", "working"),
            t("b/T-2", "b", "needs_you"),
            t("c/T-1", "c", "needs_you"),
            t("b/T-3", "b", "working"),
        ]);
        let s = summarize("mini", &projects, &tickets, &json!({}), None);
        let ids: Vec<&str> = s.agents.iter().map(|a| a.ticket.as_str()).collect();
        assert_eq!(ids, ["b/T-2", "b/T-1", "b/T-3", "a/T-1", "c/T-1"]);
        // A ticket's project that is not listed comes after the listed ones.
        let names: Vec<&str> = s.projects.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["b", "a", "c"]);
    }

    #[test]
    fn summarize_names_the_claude_providers_whose_token_is_bad() {
        let runner = json!({"claude_tokens": {
            "claude-code": {"state": "bad", "checked_at": null, "reason": "401"},
            "other": {"state": "ok", "checked_at": null, "reason": "OK"}
        }});
        let s = summarize("mini", &json!([]), &json!([]), &runner, None);
        assert_eq!(s.claude_token_bad, ["claude-code"]);
        let v = serde_json::to_value(&s).unwrap();
        assert_eq!(v["claude_token_bad"], json!(["claude-code"]));
        let s = summarize("mini", &json!([]), &json!([]), &json!({}), None);
        assert!(s.claude_token_bad.is_empty());
        assert!(
            serde_json::to_value(&s)
                .unwrap()
                .get("claude_token_bad")
                .is_none()
        );
        assert!(of(LinkState::Connected).differs(&Summary {
            claude_token_bad: vec!["claude-code".into()],
            ..of(LinkState::Connected)
        }));
    }

    #[test]
    fn summarize_takes_missing_fields_as_defaults() {
        let projects = json!([{"name": "web", "removing": {"steps": []}}, {"name": "api"}]);
        let tickets = json!([
            ok(json!({"id": "web/T-1", "status": "working"})),
            ok(json!({"id": "web/T-2"})),
            ok(json!({"id": "web/T-3", "status": "a status from later"})),
            ok(json!({})),
            ok(json!(null)),
            json!(7),
        ]);
        let s = summarize("mini", &projects, &tickets, &json!({}), Some(&json!({})));
        // A ticket without a project adds none.
        let names: Vec<&str> = s.projects.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["web", "api"]);
        assert!(s.projects[0].removing);
        assert!(!s.projects[1].removing);
        assert_eq!(s.projects[0].working, 1);
        assert_eq!(s.agents.len(), 1);
        let a = &s.agents[0];
        assert_eq!(a.ticket, "web/T-1");
        assert_eq!(a.project, "web", "the project from the id");
        assert_eq!((a.title.as_str(), a.since.as_str()), ("", ""));
        assert!(!a.has_session && !a.claude);
        assert_eq!(
            (a.step.clone(), a.index, a.total, a.attempt),
            (None, None, None, None)
        );
        assert_eq!(s.cost_today_usd, None);
        // Not even arrays: nothing, no panic.
        let s = summarize("mini", &json!({}), &json!("x"), &json!(null), None);
        assert!(s.projects.is_empty() && s.agents.is_empty());
        // The cost.
        let s = summarize(
            "mini",
            &json!([]),
            &json!([]),
            &json!({}),
            Some(&json!({"total_usd": 1.5, "hours": []})),
        );
        assert_eq!(s.cost_today_usd, Some(1.5));
    }

    #[test]
    fn summarize_skips_broken_ticket_entries() {
        let tickets = json!([
            {"kind": "broken", "id": "web/T-1", "error": "bad"},
            ok(json!({"id": "web/T-2", "project": "web", "status": "needs_you"})),
        ]);
        let s = summarize(
            "mini",
            &json!([{"name": "web"}]),
            &tickets,
            &json!({}),
            None,
        );
        assert_eq!(s.projects.len(), 1);
        assert_eq!(s.projects[0].needs_you, 1);
        let ids: Vec<&str> = s.agents.iter().map(|a| a.ticket.as_str()).collect();
        assert_eq!(ids, ["web/T-2"]);
    }

    #[test]
    fn summarize_reads_runner_tickets_as_a_list_or_a_map() {
        let tickets = json!([ok(
            json!({"id": "web/T-1", "project": "web", "status": "working"})
        )]);
        for runner in [
            json!({"tickets": [{"id": "web/T-1", "step": "test"}]}),
            json!({"tickets": {"web/T-1": {"step": "test"}}}),
        ] {
            let s = summarize("mini", &json!([]), &tickets, &runner, None);
            assert_eq!(s.agents[0].step.as_deref(), Some("test"), "{runner}");
        }
        // An empty session id is no session.
        let runner = json!({"chat": {"web/T-1": {"session_id": ""}}});
        let s = summarize("mini", &json!([]), &tickets, &runner, None);
        assert!(!s.agents[0].has_session);
    }

    #[test]
    fn link_states_from_error_texts() {
        assert_eq!(
            link_state_of("mini: ssh needs a key"),
            (LinkState::Off, Some("ssh needs a key".into()))
        );
        assert_eq!(
            link_state_of("mini: no millhouse server"),
            (LinkState::Off, Some("no millhouse there".into()))
        );
        assert_eq!(
            link_state_of("mini: setup isn't finished: osh MCP server"),
            (LinkState::Off, Some("setup isn't finished there".into()))
        );
        assert_eq!(
            link_state_of(
                "mini: its millhouse server is not running; start it there with `millhouse serve --detach`"
            ),
            (LinkState::NotRunning, None)
        );
        assert_eq!(
            link_state_of("mini: no answer in time"),
            (LinkState::Off, None)
        );
    }

    fn of(state: LinkState) -> Summary {
        Summary {
            state,
            ..Summary::idle("mini")
        }
    }

    #[test]
    fn header_notes_are_exact() {
        let now = datetime!(2026-12-13 12:00:00 UTC);
        assert_eq!(header_note(&of(LinkState::Local), now), "local");
        assert_eq!(header_note(&of(LinkState::Connected), now), "ssh");
        assert_eq!(header_note(&of(LinkState::Connecting), now), "connecting…");
        assert_eq!(header_note(&of(LinkState::Idle), now), "connecting…");
        assert_eq!(
            header_note(&of(LinkState::NotRunning), now),
            "server not running"
        );
        let why = Summary {
            why: Some("ssh needs a key".into()),
            seen: Some("2026-12-13T09:00:00Z".into()),
            ..of(LinkState::Off)
        };
        assert_eq!(header_note(&why, now), "ssh needs a key");
        let seen = Summary {
            seen: Some("2026-12-13T09:00:00Z".into()),
            ..of(LinkState::Off)
        };
        assert_eq!(header_note(&seen, now), "off · seen 3h ago");
        assert_eq!(header_note(&of(LinkState::Off), now), "off");
        // A seen time that cannot be read is no seen time.
        let bad = Summary {
            seen: Some("yesterday".into()),
            ..of(LinkState::Off)
        };
        assert_eq!(header_note(&bad, now), "off");
    }

    #[test]
    fn summary_json_round_trips_and_omits_empty_options() {
        let s = of(LinkState::NotRunning);
        let v = serde_json::to_value(&s).unwrap();
        for gone in ["why", "seen", "cost_today_usd"] {
            assert!(v.get(gone).is_none(), "{gone} in {v}");
        }
        assert_eq!(v["state"], "not_running");
        assert_eq!(v["projects"], json!([]));
        let full = Summary {
            why: Some("ssh needs a key".into()),
            seen: Some("2026-12-13T09:00:00Z".into()),
            cost_today_usd: Some(0.25),
            projects: vec![ProjectSummary {
                name: "web".into(),
                needs_you: 1,
                working: 2,
                blocked: 0,
                token_blocked: false,
                removing: true,
                ..Default::default()
            }],
            agents: vec![AgentSummary {
                ticket: "web/T-1".into(),
                project: "web".into(),
                title: "t".into(),
                status: Status::NeedsYou,
                since: "2026-12-13T09:00:00Z".into(),
                step: Some("plan".into()),
                index: Some(1),
                total: Some(3),
                attempt: None,
                claude: true,
                has_session: true,
            }],
            ..of(LinkState::Off)
        };
        for s in [s, full] {
            let text = serde_json::to_string(&s).unwrap();
            assert_eq!(serde_json::from_str::<Summary>(&text).unwrap(), s, "{text}");
        }
        // The smallest summary another version may send.
        let min: Summary = serde_json::from_str(r#"{"name":"x","state":"local"}"#).unwrap();
        assert_eq!(min.state, LinkState::Local);
        assert!(min.projects.is_empty() && min.agents.is_empty());
    }
}
