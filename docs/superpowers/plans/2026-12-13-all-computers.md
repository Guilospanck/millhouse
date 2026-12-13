# All Computers at Once Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** The terminal app (TUI) and the web page show every computer (this Mac first, then `computers.toml` order) at once in the projects and agents parts, kept live by this Mac's server. The board, details and session pane follow the selected project's computer, and nothing waits on a remote.

**Architecture:** This Mac's server gets an `Overview` (`src/computers/overview.rs`). While a watcher is connected, it runs one follower task per remote computer. Each follower reads only today's routes through the existing relay (`Remotes::forward`), builds a small in-memory `Summary` and announces changes. Two new routes, `GET /api/overview` and `GET /api/overview/events`, serve the summaries (this Mac's built from its own data). The TUI drops its own ssh tunnels and talks only to this Mac's server: the left and agents parts read the overview, and the board reaches another computer through `/api/computers/<name>/proxy/...`, as the web page already does. Every board request leaves the UI loop: reloads, fetches and key actions run as tasks whose results come back as messages.

**Tech Stack:** Rust 2024, tokio, axum, reqwest, tokio-tungstenite, ratatui 0.30, serde/serde_json, time; Svelte 5 + TypeScript + Vitest in `web/`.

**Spec:** `docs/superpowers/specs/2026-12-13-all-computers-design.md`. Its "Decisions after the builder check" are binding.

## Global Constraints

- Work on `main`; no branches, no worktrees. One commit per task. Never push. Never use `--no-verify` or any flag that skips a hook.
- Run only the targeted tests named in each task; `just check` runs once, in the last task.
- Wrap every `cargo`, `pnpm` and `just` run in `gtimeout -k 5 <secs>`: 600 for a test run, 1200 for `just check`. Every test that waits on a server, a stream or a channel waits on a condition with a limit (`until(WAIT, ..)` or `tokio::time::timeout`, `WAIT` = 10 s at most). No test sleeps for a fixed time and then asserts.
- Never touch the owner's server on 127.0.0.1:7878, `~/.config/millhouse`, real `ssh` or the real `osh`. Every test uses a temp home, a free port and a `Connector` that points at a local fake server (see `tests/common/remote.rs`, Task 1).
- Remote servers may be older: on a remote, only today's routes and methods are used (`GET /api/projects`, `/api/tickets`, `/api/runner`, `/api/cost/today`, `/api/events` for the summary; the board keeps using what `allowed` lists). `allowed`, `REQUEST_HEADERS`, `RESPONSE_HEADERS` and the token handling in `src/computers/remotes.rs` stay unchanged.
- No token of a remote computer may reach the browser, the TUI, a log, a summary or an error text. ssh stays `BatchMode=yes`; nothing prompts.
- The two new routes need this server's token and refuse a foreign `Origin`/`Host` (`check_origin`, `guard_host`), like the other computer routes.
- Never freeze: no key, draw or tick of the TUI awaits a request to a server, and no request to one computer waits on another. A remote request made by the server has a limit (`FETCH_LIMIT`, 5 s).
- "Seen" times live in memory only; nothing new is written to disk.
- Group header words, exactly: `local`, `ssh`, `connecting…`, `server not running`, `off`, `off · seen <age>` (`<age>` from `theme::age` / `usage.ts age`, e.g. `3h ago`), or the reason: `ssh needs a key`, `no millhouse there`, `setup isn't finished there`. Board text when the selected computer is off: `<computer> is off`. Keys that act on the board then flash the same text.
- Colours come from `src/tui/theme.rs` only (no new colours).
- Commit message trailer, after a blank line:
  ```
  Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>
  Claude-Session: https://claude.ai/code/session_016Q2u3pepjqecm9o4Tjrp9k
  ```
- Stop every background shell you start before you report. Record progress in the ledger `docs/superpowers/plans/2026-12-13-all-computers-ledger.md` (one line per task: status, commit, test counts) and commit it with the task.

## Review Focus

1. **One slow or hung computer.** A remote that accepts the connection and never answers must not delay this Mac's summary, another remote's summary, `GET /api/overview`, or any TUI key or draw. The hung one shows `connecting…`, then `off`. Tests: Task 1 `a_hung_computer_does_not_delay_another`, Task 2 `overview_answers_at_once_while_a_computer_hangs`, Task 5 `a_key_never_waits_on_a_call`.
2. **A computer removed while a watcher is open** (by the web page, the CLI, the TUI or by hand): its follower stops, its summary goes, watchers get `{"computer":"<name>"}`, its link closes, and a TUI or web board showing it moves to this Mac's first project. Tests: Task 1 `a_computer_removed_from_the_file_leaves_the_overview`, Task 2 `deleting_a_watched_computer_tells_the_watchers`, Task 6 `a_board_computer_that_left_the_overview_goes_to_this_mac`.
3. **The selected computer goes off mid-session.** The board, details, agent panes and the session pane clear at once, and the board says `<computer> is off`. Late results of the old board (a reload, a call) are dropped, not shown. Board keys say `<computer> is off`. When the computer comes back, the board fills again with the same project selected. Tests: Task 6 `going_off_clears_the_board_and_keeps_the_selection`, `a_late_reload_of_an_old_board_is_dropped`, Task 8 `board_keys_say_the_computer_is_off`.
4. **An older server.** (a) A remote with an older millhouse (fewer JSON fields, no `chat` in `/api/runner`, a 404 on `/api/cost/today`) is still summarised and is not `off`. (b) This Mac's server without `/api/overview` is restarted (stop, then `serve --detach`) with one line, without a question. Tests: Task 1 `an_older_remote_is_still_summarised`, `the_summary_reads_only_todays_routes`, Task 3 `a_running_older_server_is_stopped_then_started`, `real_ops_see_an_old_server_as_older`.
5. **The never-freeze rule.** Every board request of the TUI (reload, plan/runs/playbook fetch, queue/move/answer/edit/create/hand back/ask before/removal preview/playbook text and save, overview) runs in a task. The loop only applies messages, and a stale board generation drops them. Tests: Task 5 `a_key_never_waits_on_a_call`, `reload_runs_in_a_task`, Task 4 `a_relay_call_to_a_hung_computer_gives_up_at_its_limit`.

---

### Task 1: The summary and the link manager (model: opus)

**Files:**
- Create: `src/computers/overview.rs` (unit tests in its `mod tests`), declared `pub mod overview;` in `src/computers/mod.rs`
- Modify: `src/computers/remotes.rs` (`Times`, `with_times`, `times`, `listed`, `fetch_json`, `follow_events`)
- Create: `tests/common/remote.rs` (the harness of `tests/computers_proxy.rs`, moved and extended); modify `tests/computers_proxy.rs` to use it
- Create: `tests/overview.rs`

**Interfaces:**
- Consumes: `Remotes::forward`, `remotes::{Connector, Link, BoxFut, IDLE}`, `computers::{load, Computer, THIS_MAC}`, `crate::backoff::Backoff`, `crate::ticket::Status`, `crate::tui::client::SseParser`.
- Produces, in `src/computers/remotes.rs`:
  - `#[derive(Debug, Clone)] pub struct Times { pub idle: Duration, pub rebuild_every: Duration, pub fetch_limit: Duration, pub rescan_every: Duration, pub backoff: Backoff }`. `Default` is `IDLE`, `REBUILD_EVERY` (500 ms), `FETCH_LIMIT` (5 s), `RESCAN_EVERY` (1 s), `Backoff::default()`.
  - `pub fn with_times(home: PathBuf, connector: Arc<dyn Connector>, times: Times) -> Remotes`. `with_connector(home, c, idle)` becomes `with_times(home, c, Times { idle, ..Default::default() })`.
  - `pub fn times(&self) -> Times`
  - `pub fn listed(&self) -> Result<Vec<Computer>, String>`: the file's computers without this Mac (today's private `computers()`, error as text).
  - `pub async fn fetch_json(&self, name: &str, rest: &str, limit: Duration) -> Result<serde_json::Value, String>`: `forward(name, GET, rest, None, &HeaderMap::new(), Body::empty())` under `tokio::time::timeout(limit)`. A 200 body is read up to `overview::REPLY_MAX` (4 MiB) and parsed. Otherwise it returns the `error` text of the answer, or `"<name>: no answer in time"`. It never holds a token.
  - `pub async fn follow_events(&self, name: &str) -> Result<axum::body::BodyDataStream, String>`: `forward(name, GET, "events", ..)`. A 200 gives its body stream, which ends when the link is closed (the stream keeps the link from idling, as the web page's does).
- Produces, in `src/computers/overview.rs` (all `pub`):
  - `const REBUILD_EVERY: Duration = 500 ms; const FETCH_LIMIT: Duration = 5 s; const RESCAN_EVERY: Duration = 1 s; const REPLY_MAX: usize = 4 << 20;`
  - `#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)] #[serde(rename_all = "snake_case")] enum LinkState { Local, Connected, Connecting, Idle, Off, NotRunning }`
  - `#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)] struct Summary { pub name: String, pub state: LinkState, #[serde(default, skip_serializing_if = "Option::is_none")] pub why: Option<String>, #[serde(default, skip_serializing_if = "Option::is_none")] pub seen: Option<String> /* RFC 3339 */, #[serde(default)] pub projects: Vec<ProjectSummary>, #[serde(default)] pub agents: Vec<AgentSummary>, #[serde(default, skip_serializing_if = "Option::is_none")] pub cost_today_usd: Option<f64> }`
  - `#[derive(.., Serialize, Deserialize)] struct ProjectSummary { pub name: String, pub needs_you: usize, pub working: usize, pub blocked: usize, #[serde(default)] pub token_blocked: bool, #[serde(default)] pub removing: bool }`
  - `#[derive(.., Serialize, Deserialize)] struct AgentSummary { pub ticket: String, pub project: String, pub title: String, pub status: Status, pub since: String /* question asked_at, else created_at, RFC 3339 */, #[serde(default)] pub step: Option<String>, #[serde(default)] pub index: Option<u64>, #[serde(default)] pub total: Option<u64>, #[serde(default)] pub attempt: Option<u64>, #[serde(default)] pub claude: bool, #[serde(default)] pub has_session: bool }`
  - `fn summarize(name: &str, projects: &Value, tickets: &Value, runner: &Value, cost: Option<&Value>) -> Summary`. The result has `state: Connected` and `seen: None`; the caller sets both. Projects are the names of `/api/projects` (plus `removing` when present and not null), then the projects of tickets not listed, in that order. Counts come from the tickets with `kind: ok` (`needs_you`, `working`, `blocked`; `token_blocked` when a blocked ticket has `blocked_kind == GITHUB_TOKEN_KIND`). Agents are tickets that are `working` or `needs_you`, plus `in_review` ones with a kept session, ordered by project, then needs you before working before in review, then board order. Step fields come from `runner.tickets[id]`; `has_session` is a non-empty `runner.chat[id].session_id`. A missing or odd field is a default, never an error.
  - `fn link_state_of(err: &str) -> (LinkState, Option<String>)`: text with `is not running` gives `(NotRunning, None)`. `ssh needs a key` gives `(Off, Some("ssh needs a key"))`. `no millhouse` gives `(Off, Some("no millhouse there"))`. `setup isn't finished` gives `(Off, Some("setup isn't finished there"))`. Anything else gives `(Off, None)`.
  - `fn header_note(s: &Summary, now: OffsetDateTime) -> String`: the Global Constraints words. `Connecting` and `Idle` both say `connecting…`. `Off` says `why` when set, else `off · seen <age>` when `seen` is set, else `off`.
  - `#[derive(Clone)] struct Overview` with `fn new(remotes: Remotes) -> Overview`, `fn watch(&self) -> Watch`, `fn watchers(&self) -> usize`, `fn summaries(&self) -> Vec<Summary>` (remotes only, `computers.toml` order), `fn changes(&self) -> tokio::sync::broadcast::Receiver<String>` (names of computers whose summary changed) and `fn rescan(&self)`.
  - `struct Watch` (a guard; `Drop` lowers the count).

Behaviour, all of which the tests pin:
- The first `Watch` starts a supervisor task. The supervisor re-reads the file every `rescan_every` (and at once on `rescan()`). It starts one follower per listed computer, stops the followers of removed or changed ones (removed: summary deleted, name announced) and ends when the last `Watch` drops. Then every remote summary becomes `Idle` with no projects or agents (seen kept), and the links are left to `Remotes`' idle rule (`IDLE` after the last stream ends).
- A follower loops. It first marks the computer `Connecting` (only when it was `Idle`; a retry after `Off` stays `Off`, so the header does not flicker). Then it runs the four `fetch_json` calls concurrently, each with `fetch_limit`. If tickets, projects or runner fail, the follower records `link_state_of(err)`, clears projects and agents (no cache), announces, and waits `backoff.delay(attempt)`. If only cost fails, `cost_today_usd` is `None` and the summary still counts. On success the summary is `Connected` with `seen` = now. The follower then reads `follow_events` with an `SseParser`: every `changed` event asks for a rebuild, at most one per `rebuild_every`; any bytes (keep-alives included) update `seen`. A stream that ends or stays silent for `backoff.idle` means `Off`, then a retry.
- With no `Watch`, `summaries()` gives every listed computer as `Idle` with no projects, and no link is opened.
- Each change of a summary (state, why, projects, agents, cost; not `seen` alone) sends its name on the broadcast channel (capacity 64).

- [ ] **Step 1: Move the harness.** Move `Board`, `board`, `listen`, `ticket`, `Fake`, `FakeConnector`, `Closed` and `until` from `tests/computers_proxy.rs` to `tests/common/remote.rs` (`pub`). Change `FakeConnector` to map each computer name to its own port and failure: `Fake::new(port)` keeps today's "every computer" use; add `fn set(&self, name: &str, port: u16)` and `fn fail_for(&self, name: &str, why: Option<&str>)`. Add `pub async fn hung_server() -> u16` (accepts and never answers) and `pub async fn old_remote(token: &str) -> (u16, Arc<Mutex<Vec<String>>>)`: an axum router that records each request path and answers `/api/projects` with `[{"name":"web"}]`, `/api/tickets` with one `kind: ok` working ticket `web/T-0001`, `/api/runner` with `{"running":true,"tickets":[]}` (no `chat`), 404 on `/api/cost/today`, and an `/api/events` stream with keep-alives. Run `gtimeout -k 5 600 cargo test --test computers_proxy`: PASS, unchanged count.
- [ ] **Step 2: Write the failing unit tests** in `src/computers/overview.rs`:

```rust
#[test] fn summarize_counts_projects_and_lists_agents() {
    // projects [web, api]; tickets: web/T-1 needs_you (question asked_at A), web/T-2 working,
    // web/T-3 blocked github_token, api/T-1 in_review with chat session, api/T-2 in_review without
    // runner: web/T-2 step "build" 2/5 attempt 1 claude true
    // -> projects web {needs_you:1, working:1, blocked:1, token_blocked:true}, api {0,0,0}
    // -> agents [web/T-1 needs_you since A, web/T-2 working step build 2/5 try 1 claude, api/T-1 in_review has_session]
    // -> api/T-2 not listed; state Connected; seen None
}
#[test] fn summarize_takes_missing_fields_as_defaults()   // runner {} and projects [{"name":"web"}] -> no panic, has_session false, removing false
#[test] fn summarize_skips_broken_ticket_entries()        // {"kind":"broken"} entries ignored
#[test] fn link_states_from_error_texts() {
    assert_eq!(link_state_of("mini: ssh needs a key"), (LinkState::Off, Some("ssh needs a key".into())));
    assert_eq!(link_state_of("mini: no millhouse server"), (LinkState::Off, Some("no millhouse there".into())));
    assert_eq!(link_state_of("mini: setup isn't finished: osh MCP server"), (LinkState::Off, Some("setup isn't finished there".into())));
    assert_eq!(link_state_of("mini: its millhouse server is not running; start it there with `millhouse serve --detach`").0, LinkState::NotRunning);
    assert_eq!(link_state_of("mini: no answer in time"), (LinkState::Off, None));
}
#[test] fn header_notes_are_exact() {
    // Local "local"; Connected "ssh"; Connecting and Idle "connecting…"; NotRunning "server not running";
    // Off why Some("ssh needs a key") -> "ssh needs a key"; Off seen now-3h -> "off · seen 3h ago"; Off no seen -> "off"
}
#[test] fn summary_json_round_trips_and_omits_empty_options()  // serde_json::to_value has no "why"/"seen"/"cost_today_usd" keys when None
```

- [ ] **Step 3: Write the failing integration tests** in `tests/overview.rs`. They use `Remotes::with_times(home, FakeConnector, Times { idle: 300ms, rebuild_every: 50ms, fetch_limit: 300ms, rescan_every: 50ms, backoff: Backoff::new(vec![50ms]) })` and remote `board`s from the harness, and `until(WAIT, ..)` for every wait:

```rust
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_watcher_opens_no_link()                         // summaries(): mini Idle, no projects; fake.connects == 0; open_count() == 0
async fn a_watcher_brings_a_computer_up_with_its_projects() // watch(); until mini Connected, projects [web], seen Some; changes() got "mini"
async fn a_change_there_rebuilds_the_summary()              // remote store creates a working ticket -> until agents has it
async fn links_close_idle_after_the_last_watcher_leaves()   // drop Watch -> mini Idle at once; until open_count() == 0
async fn a_hung_computer_does_not_delay_another() {
    // "slow" -> hung_server(), "mini" -> a board; watch()
    // until mini Connected with projects (well before slow gives up); slow is Connecting at that moment
    // then until slow Off; mini still Connected
}
async fn an_unreachable_computer_is_off_with_its_reason()   // fail_for("mini", Some("ssh needs a key")) -> Off, why "ssh needs a key", no projects
async fn a_computer_that_goes_away_shows_no_old_projects()  // Connected with [web]; fake points mini at a closed port and the link is closed -> until Off, projects empty, seen kept
async fn a_computer_removed_from_the_file_leaves_the_overview() // rewrite computers.toml without mini -> until summaries() has no mini; changes() got "mini"; until open_count()==0
async fn an_older_remote_is_still_summarised()               // old_remote(): Connected, project web working 1, agent has_session false, cost_today_usd None
async fn the_summary_reads_only_todays_routes() {
    // old_remote paths, after Connected and one rebuild: every path is one of
    // /api/projects /api/tickets /api/runner /api/cost/today /api/events
}
async fn no_summary_or_error_holds_the_remote_token()      // serde_json::to_string(&summaries()) never contains REMOTE, also when Off
```

- [ ] **Step 4: Run them and see them fail:** `gtimeout -k 5 600 cargo test --lib computers::overview` and `gtimeout -k 5 600 cargo test --test overview`. Both FAIL: the module is missing.
- [ ] **Step 5: Implement** the Interfaces above. Each follower is its own `tokio::spawn`, cancelled through a `CancellationToken` child of the supervisor's, so one computer never waits on another. Summaries sit in a `std::sync::Mutex<BTreeMap<String, Summary>>` that is never held across an await.
- [ ] **Step 6: Run them and see them pass:** the same two commands, plus `gtimeout -k 5 600 cargo test --test computers_proxy`. All PASS.
- [ ] **Step 7: Commit** `feat(computers): overview summaries and links kept while watched` (the ledger line too).

---

### Task 2: The overview routes and stream (model: sonnet)

**Files:**
- Modify: `src/http.rs` (routes, `AppState.overview`, local summary, extracted JSON helpers, `remove_computer` calls `rescan`)
- Test: `tests/overview.rs` (new tests), `src/http.rs` `mod tests` (route table)

**Interfaces:**
- Consumes: Task 1's `Overview`, `Summary`, `LinkState`, `summarize`; `Remotes::times`.
- Produces:
  - `AppState.overview: Option<Overview>`, built in `router_with_remotes` as `remotes.clone().map(Overview::new)`.
  - Handlers split so the route and the summary share one body each: `async fn tickets_json(s: &AppState) -> Result<Value, ApiError>`, `async fn projects_json(s: &AppState) -> Result<Value, ApiError>` (no projects store: `[]`), `fn runner_json(s: &AppState) -> Value`, `async fn cost_json(s: &AppState) -> Result<Value, ApiError>`. `list_tickets` keeps its filter; the summary uses an empty one.
  - `async fn local_summary(s: &AppState) -> Summary`: `summarize(THIS_MAC, ..)` with `state: Local`, `seen: now`.
  - `GET /api/overview` gives `[local_summary, ..overview.summaries()]` as a JSON array (only this Mac when `remotes` is `None`). It needs the token and calls `check_origin`.
  - `GET /api/overview/events`: SSE that holds a `Watch` for its whole life. Each changed computer is an event `computer` with data `{"computer":"<name>"}`. This Mac's changes (the same three sources as `events`: change channel, step changes, moves) send `{"computer":"this Mac"}` at most once per `times().rebuild_every`. A lagged receiver gets one event per computer of the current list. Keep-alive as `events`. It needs the token and calls `check_origin`.

- [ ] **Step 1: Write the failing tests** in `tests/overview.rs`, with a local `board(LOCAL, Some(remotes))`:

```rust
async fn overview_lists_this_mac_first_then_the_file_order()  // computers.toml [b, a]; GET -> names ["this Mac","b","a"]; this Mac state "local", projects from its store
async fn overview_routes_need_the_token_and_our_origin() {
    // no token -> 401 on both routes; Origin http://evil.example -> 403; Host evil:port -> 403; our Origin -> 200
}
async fn the_overview_stream_starts_the_links_and_names_changes() {
    // before: fake.connects == 0; open /api/overview/events -> until an event data {"computer":"mini"};
    // a ticket created on this Mac -> an event {"computer":"this Mac"}
}
async fn overview_answers_at_once_while_a_computer_hangs() {
    // "slow" -> hung_server(); stream open; GET /api/overview answers within 1 s (tokio timeout) with slow "connecting"
}
async fn deleting_a_watched_computer_tells_the_watchers()      // stream open, mini Connected; DELETE /api/computers/mini -> until event {"computer":"mini"}; GET has no mini
async fn without_remotes_the_overview_is_this_mac_only()       // router with remotes None -> [this Mac]
```

  In `src/http.rs` `mod tests`: `#[test] fn overview_routes_are_not_forwarded()`: `upstream_path(&Method::GET, "overview")` and `"overview/events"` are `None`, so `allowed` is unchanged.
- [ ] **Step 2: Run and see them fail:** `gtimeout -k 5 600 cargo test --test overview` fails: the new tests get a 404 on the route.
- [ ] **Step 3: Implement** the Interfaces. The route list in the `router_with_remotes` doc comment names the two routes.
- [ ] **Step 4: Run and see them pass:** `gtimeout -k 5 600 cargo test --test overview` and `gtimeout -k 5 600 cargo test --test computers_proxy --test api`. All PASS.
- [ ] **Step 5: Commit** `feat(http): GET /api/overview and its event stream`.

---

### Task 3: Restart an older server (model: sonnet)

Decision 2: `millhouse`, `tui` (with or without `--computer`) and `web` find this Mac's server running without `/api/overview`, stop it and start it again in the background, printing one line.

**Files:**
- Create: `src/server_check.rs` (`pub mod server_check;` in `src/lib.rs`), unit tests in its `mod tests`
- Modify: `src/main.rs` (`ensure_server` uses it; `need_of`: `Tui { computer: Some(_) }` moves to `Need::All`; the `Command::Tui` arm ensures the server for both forms; tests at `need_of`'s table)
- Test: `tests/shutdown.rs` (`real_ops_see_an_old_server_as_older`)

**Interfaces:**
- Consumes: `config::server_running`, `client::{server_port, server_token}` (or `mcp_admin::plain_token`), `mcp_admin::{api_request, detach, Detached}`, `stop::stop`.
- Produces (all `pub`):
  - `trait ServerOps { fn running(&self) -> bool; fn has_overview(&self) -> Option<bool>; fn stop(&self) -> Result<(), String>; fn start(&self) -> Result<u16, String>; }`. `has_overview` is `Some(true)` on 200, `Some(false)` on 404 and `None` on no answer in 2 s. `start` gives the port.
  - `struct RealServerOps<'a> { pub home: &'a Path }`. `has_overview` runs `GET /api/overview` through `api_request` (2 s, 4 MiB) on a current-thread runtime of its own, as `probe_server` does. `stop` is `stop::stop(home, 10 s, 5 s)`. `start` is `detach(home, None, 10 s)` (`Started` or `AlreadyRunning` gives the port; `Failed(r)` gives `Err(r)`).
  - `fn ensure_current(ops: &dyn ServerOps) -> Result<Option<String>, String>`. It returns the line to print: `started the millhouse server in the background (port <p>)` (today's line) or `restarted the millhouse server in the background (port <p>): the one running was an older version`. A server that does not answer is left alone (`Ok(None)`; the app shows it unreachable).

- [ ] **Step 1: Write the failing tests** (a `FakeOps` records the calls in order):

```rust
#[test] fn a_stopped_server_is_started()                    // running false -> calls [start]; Some("started the millhouse server in the background (port 7001)")
#[test] fn a_current_server_is_left_alone()                 // running, has_overview Some(true) -> calls []; None
#[test] fn a_running_older_server_is_stopped_then_started() // has_overview Some(false) -> calls [stop, start]; the "restarted ... older version" line
#[test] fn a_server_that_does_not_answer_is_left_alone()    // has_overview None -> calls []; Ok(None)
#[test] fn a_stop_that_fails_is_reported_and_nothing_is_started() // stop Err("x") -> calls [stop]; Err("x")
```

  In `tests/shutdown.rs`: `real_ops_see_an_old_server_as_older`. It writes a temp home with `config.toml` (a free port) and a token file, and serves on that port an axum router that answers `/api/computers` with 200 and everything else with 404. `RealServerOps { home }.has_overview()` is `Some(false)`. A second router that also answers `/api/overview` with 200 gives `Some(true)`.
  In `src/main.rs` tests: `need_of(Some(&Command::Tui { computer: Some("mini".into()) })) == Some(Need::All)`.
- [ ] **Step 2: Run and see them fail:** `gtimeout -k 5 600 cargo test --lib server_check` and `gtimeout -k 5 600 cargo test --test shutdown real_ops`.
- [ ] **Step 3: Implement.** `ensure_server(home)` in `main.rs` becomes `server_check::ensure_current(&RealServerOps { home })` and prints the line on stderr.
- [ ] **Step 4: Run and see them pass:** the same commands, plus `gtimeout -k 5 600 cargo test --bin millhouse need_of`.
- [ ] **Step 5: Commit** `feat: restart an older server that has no overview`.

---

### Task 4: The TUI's client through this Mac's server (model: sonnet)

**Files:**
- Modify: `src/tui/client.rs` (`Api::for_computer`, `Api::computer`, `Api::ws_url`, `Api::overview`, `spawn_overview_events`, new `Msg` variants)
- Modify: `src/tui/pane.rs` (`connect_with` and `run` lose the `port` parameter and use `api.ws_url`)
- Test: `tests/tui_client.rs` (new tests with the Task 1 harness), `src/tui/client.rs` `mod tests`

**Interfaces:**
- Consumes: Task 1's `Summary`; Task 2's routes.
- Produces:
  - `pub fn for_computer(&self, name: &str) -> Api`: the same port, token and clients. `name == THIS_MAC` gives a plain copy. For any other name, `url(path)` turns `/api/<rest>` into `/api/computers/<enc name>/proxy/<rest>`. Paths starting `/api/computers` or `/api/overview` stay local (the web page's `apiPath` rule). The name is encoded with the same unreserved-only rule as `remotes::encode`.
  - `pub fn computer(&self) -> Option<&str>`: the relay's computer; `None` for this Mac.
  - `pub fn ws_url(&self, path: &str) -> Result<String, ApiErr>`: only `/ws/terminal/<nonce>`, with the nonce matching `[A-Za-z0-9_-]{1,128}`, is taken. It gives `ws://127.0.0.1:<port>/ws/terminal/<nonce>`, or `/ws/computers/<enc name>/terminal/<nonce>` through the relay. Anything else gives `ApiErr::local("the server answered an unexpected terminal path")`.
  - `pub async fn overview(&self) -> Result<Vec<Summary>, ApiErr>` (`GET /api/overview`, never through the relay).
  - `pub fn spawn_overview_events(api: Api, tx: mpsc::Sender<Msg>) -> JoinHandle<()>`: it follows `/api/overview/events` with `Backoff::default()` and sends `Msg::ComputerChanged { computer: Some(name) }` per event and `Msg::ComputerChanged { computer: None }` (reload them all) on every (re)connection.
  - `Msg::ComputerChanged { computer: Option<String> }` and `Msg::Overview(Vec<Summary>)`. Task 5 adds `Msg::Loaded`, `Msg::Fetched` and `Msg::Called`.
  - `Api::computers()` is removed (the left part reads the overview from Task 6 on); `reload` stops calling it in Task 5.

- [ ] **Step 1: Write the failing tests:**

```rust
// src/tui/client.rs mod tests
#[test] fn relay_paths_follow_the_web_rule() {
    let a = Api::new(1, "t".into()).for_computer("my mini");
    assert_eq!(a.url("/api/tickets/web/T-0001/plan"), "http://127.0.0.1:1/api/computers/my%20mini/proxy/tickets/web/T-0001/plan");
    assert_eq!(a.url("/api/overview"), "http://127.0.0.1:1/api/overview");
    assert_eq!(a.url("/api/computers"), "http://127.0.0.1:1/api/computers");
    assert_eq!(Api::new(1, "t".into()).for_computer("this Mac").url("/api/tickets"), "http://127.0.0.1:1/api/tickets");
}
#[test] fn ws_url_builds_the_relay_path_from_the_nonce_only() {
    // relay "mini": "/ws/terminal/ab-1_C" -> "ws://127.0.0.1:1/ws/computers/mini/terminal/ab-1_C"; this Mac -> "/ws/terminal/ab-1_C"
}
#[test] fn ws_url_refuses_a_foreign_path()  // "/ws/x/abc", "ws://evil/ws/terminal/a", "/ws/terminal/a/b", "/ws/terminal/" + 129 x -> Err
// tests/tui_client.rs (Task 1 harness: local board with remotes, remote board "mini")
#[tokio::test] async fn api_for_computer_reaches_the_remote_board_through_the_relay() // a ticket in mini's store is in for_computer("mini").tickets()
#[tokio::test] async fn a_relay_session_pane_connects_through_the_relay()         // pane::connect_with(api.for_computer("mini"), ..) -> until PaneEv::Connected and an Output echo
#[tokio::test] async fn overview_events_reach_the_tui_as_computer_changed()        // spawn_overview_events -> until Msg::ComputerChanged{computer: None} then Some("mini")
#[tokio::test] async fn a_relay_call_to_a_hung_computer_gives_up_at_its_limit()    // mini -> hung_server(); tickets() through the relay returns Err within CALL_WAIT + 1 s, no panic
```

- [ ] **Step 2: Run and see them fail:** `gtimeout -k 5 600 cargo test --lib tui::client` and `gtimeout -k 5 600 cargo test --test tui_client`.
- [ ] **Step 3: Implement.** `Api` gets a `relay: Option<String>` field (the encoded name), used only by `url` and `ws_url`. `pane::run` takes the URL from `api.ws_url(&path)?` and still sets `host_header()` when one is set.
- [ ] **Step 4: Run and see them pass:** the same commands.
- [ ] **Step 5: Commit** `feat(tui): reach another computer's board through this Mac's relay`.

---

### Task 5: No board request in the UI loop (model: opus)

The loop today awaits `reload`, `fetch_missing` and the `Actor`'s calls. Through the relay, a slow remote would freeze keys and drawing. After this task the loop never awaits a server.

**Files:**
- Modify: `src/tui/run.rs` (`load_board`, `apply_loaded`, `fetch_for`, the loop's in-flight flags, `run_edit_playbook` gets its text from a call and saves through one)
- Modify: `src/tui/actions.rs`, `src/tui/actions/overlays.rs` (the inline `self.api.*().await` calls become `Job::Call`; `called` applies the results)
- Modify: `src/tui/client.rs` (`Msg::Loaded`, `Msg::Fetched`, `Msg::Called`)
- Test: `src/tui/actions/tests.rs`, `src/tui/run.rs` `mod tests`

**Interfaces:**
- Consumes: Task 4's `Api`.
- Produces:
  - `App.board_gen: u64` (in `src/tui/state.rs`): raised by every board reset (Task 6) and by going off.
  - `pub struct Loaded { pub gen: u64, pub tickets: Result<Vec<Ticket>, ApiErr>, pub projects: Result<Vec<Value>, ApiErr>, pub runner: Result<Value, ApiErr>, pub cost: Result<Value, ApiErr>, pub usage: Result<Value, ApiErr> }` and `pub async fn load_board(api: Api, gen: u64) -> Loaded` (the five calls joined; no `/api/computers`).
  - `pub fn apply_loaded(app: &mut App, l: Loaded, last_flash: &mut Option<String>, notifier: &dyn Notifier) -> (bool, bool)`: what `reload` did after its join (toasts, `judge`, flash). It returns `(ok, unauthorized)` and returns `(false, false)` without touching `app` when `l.gen != app.board_gen`.
  - `pub enum Fetch { Playbook(String), Plan(String), Runs(String) }`, `pub struct Fetched { pub gen: u64, pub what: Fetch, pub result: Result<Value, ApiErr> }` and `fn fetch_for(app: &App, tried: &mut Vec<String>, details: bool) -> Vec<Fetch>`, which decides what `fetch_missing` fetched (same `tried` rules). The fetches run in tasks; their results are applied with `set_playbook`, `set_plan` and `set_runs` only when `gen` matches.
  - `#[derive(Debug, Clone, PartialEq)] pub enum Call { Answer { id: String, text: String }, Patch { id: String, patch: TicketPatch }, Create { new: NewTicket }, Move { ticket: Ticket, to: Status }, HandBack { id: String }, AskBefore { id: String, on: bool }, RemovalPreview { project: String }, PlaybookText { project: String }, SavePlaybook { project: String, text: String } }`
  - `#[derive(Debug, Clone, PartialEq)] pub enum CallOk { Ticket(Ticket), Value(Value), Text(String), Unit }`
  - `Job::Call { gen: u64, call: Call }`. `Msg::Called { gen: u64, call: Call, result: Result<CallOk, ApiErr> }`. `pub async fn run_call<A: ApiLike>(api: &A, call: &Call) -> Result<CallOk, ApiErr>`: `Move` holds today's `run_move` sequence (queue / unqueue then set_status / set_status). `ApiLike` gains `playbook` and `save_playbook`.
  - `pub fn called(app: &mut App, ui: &mut Ui, call: Call, result: Result<CallOk, ApiErr>, gen: u64, now: Instant)`. It does what the code after each await does today: store the ticket, reopen the form with the server's reason on a refused queue or save, flash, open the removal box, start the editor (`Job::EditPlaybook { project, text: Some(..) }`). When `gen != app.board_gen`, only errors are flashed and nothing is stored.
  - While a `Call` that came from an overlay is out, that overlay shows its state as `sending…` (answer box, ticket form) and ignores `enter`. It closes or shows the error when `called` runs.
- The loop keeps `reload_inflight: bool` and at most one `load_board` task. `Msg::Loaded` clears the flag and goes to `apply_loaded`. `needs_reload` and `Debounce` decide, as today, when the next task starts. `sync_streams` runs after `apply_loaded`, not after an await.

- [ ] **Step 1: Write the failing tests.** In `src/tui/actions/tests.rs`, add a helper `fn settle(f: &mut Fix)` that takes every `Job::Call` out of `f.ui.jobs`, runs `run_call` on the fixture's fake API and applies `called`. Update the existing tests that expect an effect right after the key: they call `settle(&mut f)` first; their assertions stay as they are. New tests:

```rust
#[tokio::test] async fn a_key_never_waits_on_a_call() {
    // fake API whose queue() never returns (pending future); press Q on a backlog card:
    // tokio::time::timeout(100ms, actor.key(..)) completes; ui.jobs == [Job::Call{gen:0, call: Call::Move{.., to: Queued}}]
}
#[tokio::test] async fn a_refused_queue_still_opens_the_form()      // settle with queue Err(422 "no plan") -> Overlay::Ticket with that reason
#[tokio::test] async fn a_late_call_result_for_an_old_board_is_not_stored() // called(.., gen 0) after app.board_gen = 1 -> ticket list unchanged; an Err is flashed
#[tokio::test] async fn the_answer_box_says_sending_until_called()   // enter in the answer box -> state sending, second enter no new job; called Ok -> box closed
#[tokio::test] async fn playbook_edit_fetches_the_text_in_a_task()   // e on a project -> Job::Call PlaybookText; called Ok(Value{text}) -> Job::EditPlaybook{text: Some}
```

  In `src/tui/run.rs` `mod tests`:

```rust
#[test] fn apply_loaded_drops_an_old_generation()       // app.board_gen 2, Loaded{gen:1, tickets Ok([t])} -> app.tickets empty, returns (false,false)
#[test] fn apply_loaded_keeps_todays_verdicts()         // one 500 error -> reachable stays true, flash set once; a transport error -> reachable false
#[tokio::test] async fn reload_runs_in_a_task()         // load_board(api to hung_server(), 0) is spawned; the loop helper `start_reload` returns at once (timeout 100 ms) and sets reload_inflight
#[test] fn fetch_for_keeps_the_tried_rules()            // the existing runs/playbook tests move from fetch_missing to fetch_for, same assertions
```

- [ ] **Step 2: Run and see them fail:** `gtimeout -k 5 600 cargo test --lib tui::actions` and `gtimeout -k 5 600 cargo test --lib tui::run`.
- [ ] **Step 3: Implement** the Interfaces. `reload` and `fetch_missing` are removed. `run_edit_playbook` keeps the editor hand-over and gets the text from `Job::EditPlaybook { text: Some(..) }`; after the editor it pushes `Call::SavePlaybook`, and the refused-save path reopens the editor from `called`.
- [ ] **Step 4: Run and see them pass:** the same commands, plus `gtimeout -k 5 600 cargo test --lib tui::view`.
- [ ] **Step 5: Commit** `refactor(tui): board requests run in tasks, never in the UI loop`.

---

### Task 6: The overview in the app, and the board follows the selection (model: opus)

**Files:**
- Modify: `src/tui/state.rs` (`overview`, `off`, `board_request`, `start_computer`, `BoardChoice`, `set_overview`, `reset_board`, `go_off`, `off_text`, `summary`)
- Modify: `src/tui/run.rs` (the overview fetch, `switch_board`; `Connection` is local only; the tunnel, remote `connect`, `ui.switch` and the switch part of `Pending` are removed; `run(computer)` sets `start_computer`)
- Modify: `src/tui/actions.rs`, `src/tui/actions/overlays.rs` (`ComputerRemoved` and `CompOut::Show` no longer set `ui.switch`)
- Modify: `src/tui/view/board.rs` (the off line)
- Test: `src/tui/state.rs` `mod tests`, `src/tui/run.rs` `mod tests`, `src/tui/view/tests.rs`, `tests/tui_computers.rs` (drop the tests of `tui::run::connect` for a remote; keep the ssh runner and tunnel ones, since `S`, the MCP panel and the server still use them)

**Interfaces:**
- Consumes: Task 4's `Api::for_computer`, `Api::overview`, `spawn_overview_events`, `Msg::ComputerChanged`, `Msg::Overview`; Task 5's `board_gen`, `load_board` and `Msg::Loaded`; Task 1's `Summary`, `LinkState`.
- Produces (in `src/tui/state.rs`, `pub`):
  - `#[derive(Debug, Clone, PartialEq, Eq)] struct BoardChoice { pub computer: String, pub project: Option<String>, pub ticket: Option<String> }`
  - `App` fields: `overview: Vec<Summary>`, `off: bool`, `board_request: Option<BoardChoice>`, `start_computer: Option<String>`. `app.computer` stays the board's computer.
  - `fn summary(&self, name: &str) -> Option<&Summary>`
  - `fn set_overview(&mut self, v: Vec<Summary>)`. It stores the list and then:
    (a) the board's computer is no longer listed: `board_request` is this Mac with its first project;
    (b) its state is `Off` or `NotRunning` and `!off`: `go_off()`;
    (c) its state is `Local` or `Connected` and `off`: `off = false`, `needs_reload = true`;
    (d) nothing is chosen yet: `board_request` is the first project of `start_computer` (or of this Mac), once.
  - `fn reset_board(&mut self, c: &BoardChoice)`: clears tickets, projects, runner, cost, usage, plans, playbooks, playbook errors, agents, runs, save waits, panes, `followed`, `agent_sel` and `in_session`. It keeps `overview`, toasts, `focused`, `shift_enter` and `touched`. Then it sets `computer`, `project` and `ticket` from `c`, `loaded_once = false`, `off` from the summary's state and `needs_reload = !off`, and raises `board_gen`.
  - `fn go_off(&mut self)`: the same clearing, with `project` and `ticket` kept, `off = true` and `board_gen` raised.
  - `fn off_text(&self) -> Option<String>`: `Some("<computer> is off")` when `off` and the state is `Off`; `Some("server not running on <computer>")` when it is `NotRunning`; else `None`.
- In `src/tui/run.rs`:
  - `fn switch_board(c: BoardChoice, base: &Api, app: &mut App, ui: &mut Ui, events: &mut JoinHandle<()>, streams: &mut Streams, tx: &mpsc::Sender<Msg>) -> Api`: aborts the board's events and live streams, runs `app.reset_board(&c)` and `ui.overlay = None`, and builds `base.for_computer(&c.computer)`. While the computer is on, it also spawns `spawn_events` for it. It returns the board `Api`, which the `Actor` and the jobs use from then on.
  - The loop keeps `base: Api` (this Mac), one `spawn_overview_events(base)` for its whole life, and at most one `base.overview()` task in flight. A `ComputerChanged` that comes while a fetch is out sets `overview_dirty`, and one more fetch follows. `Msg::Overview(v)` calls `app.set_overview(v)`. Then the loop takes `app.board_request` into `switch_board`, and when `off` it stops the board's events and streams. When `app.off`, no `load_board` starts.
  - `Job::Mcp`'s `board` is `(app.computer == *computer).then(|| api.clone())`.
  - `run(computer)` checks the name against `computers::load` (unknown: today's error) and sets `app.start_computer`. It opens no tunnel.
- `src/tui/view/board.rs`: when `app.off` and the state is `Off`, the board shows `<computer> is off` (bold, `FAILED`), drawn before the `loading...` check. `NotRunning` keeps today's two lines (`server not reachable` / `server not running on <computer>  S start it`).

- [ ] **Step 1: Write the failing tests:**

```rust
// state.rs
#[test] fn the_first_overview_selects_the_start_computers_first_project() // start_computer Some("mini"), overview [this Mac {web}, mini {api, ops}] -> board_request {mini, Some(api), None}
#[test] fn going_off_clears_the_board_and_keeps_the_selection() {
    // board mini, project api, ticket api/T-1, tickets/plans/panes set; overview mini Off
    // -> off; tickets, plans, panes empty; project Some(api), ticket Some(api/T-1); board_gen raised; off_text Some("mini is off")
    // overview mini Connected -> !off, needs_reload; project still api
}
#[test] fn a_board_computer_that_left_the_overview_goes_to_this_mac() // overview without mini -> board_request {this Mac, first project, None}
#[test] fn reset_board_keeps_the_overview_and_toasts()
// run.rs
#[tokio::test] async fn switch_board_points_the_api_at_the_relay()   // switch_board({mini, ..}) -> returned api.computer() == Some("mini"); app.computer "mini"
#[test] fn a_late_reload_of_an_old_board_is_dropped()               // Loaded for gen before a switch -> app.tickets stays empty
// view/tests.rs
#[test] fn an_off_board_says_so()                                   // app.off, overview mini Off -> body contains "mini is off", no lane names
```

- [ ] **Step 2: Run and see them fail:** `gtimeout -k 5 600 cargo test --lib -- tui::state tui::run tui::view`.
- [ ] **Step 3: Implement** the Interfaces. Remove `connect`'s remote branch, `Connection._tunnel`, `use_running_binary`'s use for the connection (it stays for the MCP panel's computer list), `ui.switch` and `Pending.refresh: false`. `reconnect_after_401` stays for this Mac's token.
- [ ] **Step 4: Run and see them pass:** the same command, plus `gtimeout -k 5 600 cargo test --test tui_computers --test tui_client`.
- [ ] **Step 5: Commit** `feat(tui): the board follows the selected project's computer through the relay`.

---

### Task 7: The left part, the agents part and the bottom line for every computer (model: sonnet)

**Files:**
- Modify: `src/tui/view/left.rs` (one group per computer), `src/tui/view.rs` (`Hit::Computer`, `Hit::Project(String, String)`, `Hit::OtherAgent(String, String)`; `computer_name` removed), `src/tui/agents_view.rs` (rows of every computer), `src/tui/view/bottom.rs` (totals), `src/tui/view/usage.rs` (title), `src/tui/state.rs` (totals)
- Test: `src/tui/view/tests.rs`, `src/tui/agents_view.rs` `mod tests`, `src/tui/view/bottom.rs` `mod tests`

**Interfaces:**
- Consumes: Task 6's `App.overview`, `App.off`, `App::summary`; Task 1's `header_note`, `AgentSummary`.
- Produces:
  - `Hit::Computer(String)`, `Hit::Project(String /* computer */, String /* project */)` (every match on `Hit::Project(name)` is updated) and `Hit::OtherAgent(String /* computer */, String /* ticket */)`.
  - `fn group_rows(app: &App, s: &Summary, now: OffsetDateTime) -> Vec<Row>` in `left.rs`. The header row is `● <name>  <header_note>`: `●` is `DONE` for `Local`/`Connected`, `WORKING` for `Connecting`/`Idle` and `FAILED` otherwise; the note is faint, or `FAILED` when off. Its hit is `Hit::Computer`. For the board's computer, once loaded and not off, the rows below are today's `tree_rows` body (projects, hints, token rows, agents and sub-agents) with `Hit::Project(computer, name)`. For any other computer they come from `s.projects` and `s.agents`: the project row (tile, name, marks `◉n ●n ✕n`, ` 🔑 token`, ` removing`) and the main-agent rows (`◉ <id>  agent asks` or `<glyph> <id>  main`), with `Hit::Project` and `Hit::OtherAgent`. An off computer has only its header. `no projects` shows only for a computer that is on.
  - `tree_rows(app)` becomes the concatenation of `group_rows` for `app.overview`. Before the first overview arrives, it is one `this Mac` group with `connecting…`.
  - `fn summary_step_line(a: &AgentSummary) -> String` in `agents_view.rs`: `<step> <i>/<n> · try <a>`, the same format as `step_line`, `in review` for an in-review agent, `preparing` for a working one with no session.
  - `agent_rows(app)`: the board's computer keeps today's rows (from `app.tickets`). Every other computer that is on adds rows from `s.agents`: mark from `(status, has_session)` as today, `computer` its name. Rows are in overview order, so the `<computer> › <project>` headers come out grouped.
  - `App::needs_you_total(&self) -> usize`, `App::working_total(&self) -> usize` and `App::cost_total(&self) -> f64` (the sums over `overview`; cost only for `Local`/`Connected` computers that have `cost_today_usd`). Before the first overview arrives, they fall back to today's board counts.
  - `bottom::draw` uses the three totals. The computer name in the bottom line stays `app.computer`.
  - `usage::lines` starts with `claude usage` for this Mac, else `claude usage · <computer>`.

- [ ] **Step 1: Write the failing tests** (`view/tests.rs` renders at 120x34 as the others do):

```rust
#[test] fn the_left_part_draws_a_group_per_computer() {
    // overview [this Mac {web: working 1}, mini {api: needs_you 1, agent api/T-1 needs_you}, box Off why "ssh needs a key"]
    // rows in order: "● this Mac  local", "web ●1", "● mini  ssh", "api ◉1", "◉ api/T-1  agent asks", "● box  ssh needs a key"
}
#[test] fn an_off_computer_shows_no_projects()          // box Off with seen 3 h ago -> "● box  off · seen 3h ago", the next row is the next group
#[test] fn the_board_computer_keeps_its_sub_agents()   // board this Mac with a sub-agent in app.agents -> the sub-agent row is drawn under its ticket
#[test] fn usage_title_names_another_computer()        // app.computer "mini" -> first usage line "claude usage · mini"; this Mac -> "claude usage"
// agents_view.rs
#[test] fn agents_of_every_computer_are_grouped()      // rows' (computer, project) in overview order; mini's agent step_line "build 2/5 · try 1"
#[test] fn an_off_computer_has_no_agents()
// bottom.rs
#[test] fn the_bottom_line_counts_across_computers()   // this Mac needs 1 working 2 $1.00, mini needs 2 working 1 $0.50, box Off $9 -> "3 need you", "3 working", "$1.50 today"
```

- [ ] **Step 2: Run and see them fail:** `gtimeout -k 5 600 cargo test --lib -- tui::view tui::agents_view`.
- [ ] **Step 3: Implement** the Interfaces.
- [ ] **Step 4: Run and see them pass:** the same command.
- [ ] **Step 5: Commit** `feat(tui): every computer in the projects and agents parts`.

---

### Task 8: Selection across computers, the jump box, `n`, toasts and off keys (model: sonnet)

**Files:**
- Modify: `src/tui/actions/select.rs` (`LeftRow`, `left_rows`, `step_left`, `step_project`, `choose`), `src/tui/actions.rs` (clicks on the new hits, `NextNeedsYou`, `acts_on_board`, the off guard, `ComputerRemoved`), `src/tui/actions/overlays.rs` (`JumpItem::Computer`, `CompOut::Show`), `src/tui/agents_view.rs` (`select_agent` across computers), `src/tui/state.rs` (`next_needs_you_anywhere`), `src/tui/toasts.rs` (`overview_changes`, `Target::Remote`), `src/tui/run.rs` (overview toasts pushed and announced)
- Test: `src/tui/actions/tests.rs`, `src/tui/toasts.rs` `mod tests`, `src/tui/state.rs` `mod tests`

**Interfaces:**
- Consumes: Task 6's `BoardChoice`, `board_request`, `off_text`; Task 7's hits and rows.
- Produces:
  - `pub enum LeftRow { Project { computer: String, name: String }, Agent { computer: String, ticket: String, key: AgentKey } }`. `left_rows(app)` follows the drawn groups (Task 7): the board's computer gives its full rows, the others their summary rows.
  - `pub fn choose(app: &mut App, c: BoardChoice)`: on the board's computer it selects as today (`select_ticket`, or the project with `ticket = None`). On another computer it sets `app.board_request = Some(c)`. `step_left`, `step_project` (`J/K` walks the projects of every group in order), clicks on `Hit::Computer(n)` (that computer's first project), `Hit::Project`, `Hit::OtherAgent`, and `select_agent` on another computer's row all go through `choose`. After the switch, the loop's `apply_loaded` runs `select_ticket` for the chosen ticket once the board has it.
  - `JumpItem::Computer(n)` and `CompOut::Show(n)`: `choose(app, BoardChoice { computer: n, project: first project of its summary, ticket: None })`. The jump box line stays `computer <name>`.
  - `DoneKind::ComputerRemoved` for the board's computer: `choose` this Mac's first project.
  - `pub fn next_needs_you_anywhere(&self) -> Option<(String, String)>` on `App`: every needs-you agent of every computer that is on, oldest `since` first (ties: the overview order). The cycle starts after the selected `(computer, ticket)`. `Action::NextNeedsYou` uses it through `choose` and keeps today's focus rule and `nothing needs you` flash.
  - `pub fn acts_on_board(a: &Action) -> bool`: true for `Open`, `StepEnter`, `OpenReader`, `NewTicket`, `NewProject`, `RefreshAgents`, `RemoveProject`, `MoveCard`, `Edit`, `EditPlaybook`, `Queue`, `Unqueue`, `EnterSession`, `HandBack`, `ToggleAskBefore`, `OpenPr`, `Shell`, `TokenDialog`, `ProjectToken`, `Search` and `Drag`; false for the rest (`StartServer` included, so `S` works on a computer whose server is not running). `Actor::perform` flashes `app.off_text()` and returns when `acts_on_board(&a)` and it is `Some`. The jump box's `JumpAct`s go through the same check.
  - `pub enum Target { Ticket(String), Project(String), Remote { computer: String, ticket: String } }` and `pub fn overview_changes(old: &[Summary], new: &[Summary], board: &str) -> Vec<Toast>`: one `Kind::NeedsYou` toast, text `<computer> › <ticket> needs you: <title>`, for each agent of a computer other than `board` that is `NeedsYou` in `new` and was listed with another status in `old`. Computers that were not `Connected` in `old` give none, so a first load or a reconnect gives no toasts. The loop pushes them and announces them as notifications as it does for ticket toasts. A click on a `Target::Remote` toast does `choose`.

- [ ] **Step 1: Write the failing tests:**

```rust
#[test] fn j_walks_from_this_mac_into_the_next_computer()   // last row of this Mac, j -> board_request {mini, Some(api), None}
#[test] fn capital_j_walks_projects_across_computers()     // on this Mac's last project, J -> board_request {mini, first project}
#[test] fn clicking_a_computer_header_selects_its_first_project()
#[test] fn the_jump_box_computer_selects_its_first_project() // JumpItem::Computer("mini") -> board_request {mini, Some(api), None}; no ui field named switch exists
#[test] fn n_goes_to_the_oldest_question_on_any_computer() {
    // this Mac web/T-2 asked at 10:05, mini api/T-1 asked at 10:00 -> n -> board_request {mini, Some(api), Some(api/T-1)}
    // board mini with api/T-1 selected -> n -> choose this Mac web/T-2
}
#[test] fn board_keys_say_the_computer_is_off() {
    // app.off, mini Off: Q, N, enter, e -> flash "mini is off", ui.jobs empty
    // S -> Job::StartServer{computer:"mini"}; j/k and n still move
}
#[test] fn removing_the_board_computer_goes_to_this_mac()
// toasts.rs
#[test] fn a_question_on_another_computer_toasts() // old mini Connected api/T-1 working, new needs_you -> one toast "mini › api/T-1 needs you: <title>", Target::Remote
#[test] fn no_toast_for_the_board_computer_or_a_first_load()
```

- [ ] **Step 2: Run and see them fail:** `gtimeout -k 5 600 cargo test --lib -- tui::actions tui::toasts tui::state`.
- [ ] **Step 3: Implement** the Interfaces.
- [ ] **Step 4: Run and see them pass:** the same command, plus `gtimeout -k 5 600 cargo test --lib tui`.
- [ ] **Step 5: Commit** `feat(tui): select, jump and answer across computers`.

---

### Task 9: The web page shows every computer (model: sonnet)

**Files:**
- Modify: `web/src/lib/types.ts` (`LinkState`, `Summary`, `ProjectSummary`, `AgentSummary`, the same fields as Task 1), `web/src/lib/api.ts` (`getOverview`), `web/src/lib/computer.ts` (`local` keeps `/api/overview*`), `web/src/lib/events.ts` (`subscribeOverview`), `web/src/lib/left.ts` (`groupNote`, `Group`, `groupRows`, `walkGroups`; `computerHead`/`computerOn` removed), `web/src/lib/agents.ts` (`overviewAgentRows`), `web/src/lib/needs-you.ts` (`nextNeedsYouAnywhere`), `web/src/lib/status-line.ts` (`overviewCounts`), `web/src/lib/usage.ts` (`usageTitle`), `web/src/lib/jump.ts` (computer item selects its first project), `web/src/lib/ProjectList.svelte` (draws groups), `web/src/App.svelte` (`shown` is state; `selectBoard`; the board is off)
- Test: the matching `*.test.ts` files

**Interfaces:**
- Consumes: Task 2's routes and JSON.
- Produces:
  - `getOverview = () => json<Summary[]>('/api/overview')`; `apiPath('/api/overview', 'mini') === '/api/overview'`.
  - `subscribeOverview(onComputer: (name: string | null) => void, opts?: SubscribeOptions): () => void`: it reads `/api/overview/events` (never through `apiPath`) with today's backoff and 401 handling. It calls `onComputer(null)` on every (re)connection and `onComputer(name)` for each `computer` event.
  - `groupNote(s: Summary, nowMs: number): string` (the same words as `header_note`). `interface Group { name: string; state: LinkState; note: string; on: boolean; rows: ProjectRow[] }`. `groupRows(overview: Summary[], board: { computer: string; projects: ProjectEntry[]; tickets: Ticket[]; runner: RunnerStatus | null; loaded: boolean; off: boolean }, sel: { computer: string; project: string | null; ticket: string | null }): Group[]`: the board's computer uses `leftRows`, the others rows built from their summary. `LeftRow` gains `computer`, and `walkGroups(groups: Group[]): LeftRow[]` replaces `walkRows`.
  - `overviewAgentRows(overview: Summary[], board: string, boardRows: AgentRow[]): AgentRow[]`. `AgentRow` gains `computer`.
  - `nextNeedsYouAnywhere(overview: Summary[], cursor: { computer: string; ticket: string } | null): { computer: string; ticket: string } | null`: oldest `since` first, cycling.
  - `overviewCounts(overview: Summary[]): { needs: number; working: number; today: number }`.
  - `usageTitle(computer: string): string`: `claude usage`, or `claude usage · <computer>`.
  - `App.svelte`: `shown` becomes `$state`, and `switchComputer` and its `location.reload()` go. `selectBoard(computer: string, project: string | null, ticket?: string | null)`: on another computer it runs `chooseComputer(computer)`, clears entries, runner, projects, usage, cost and the selection, restarts the board's `subscribe` and loads (the drawer's discard prompt stays). The page keeps one `subscribeOverview` for its life and fetches `getOverview` per event (one fetch in flight, one more when asked meanwhile). When the summary of `shown` is `off` or `not_running`, the board area shows `<computer> is off` (or today's not-running text), its data clears, and the board actions flash the same text. The project list, agents list, bottom line counts, usage title, `n` and the jump box `computer <name>` use the functions above. When `shown` leaves the overview, the page goes to this Mac's first project.

- [ ] **Step 1: Write the failing tests:**

```ts
// left.test.ts
it('groupNote has the header words', ...)   // local, ssh, 'connecting…', 'server not running', why, 'off · seen 3h ago', 'off'
it('groupRows draws every computer, the board one from its own data', ...)  // [this Mac, mini, box off] -> 3 groups; box rows []; mini rows from summary
it('walkGroups walks into the next computer', ...)
// events.test.ts
it('subscribeOverview reads the overview stream, not the relay', ...) // fake fetch sees '/api/overview/events' with shown computer 'mini'; calls onComputer(null) then 'mini'
// needs-you.test.ts
it('nextNeedsYouAnywhere picks the oldest question on any computer and cycles', ...)
// status-line.test.ts
it('overviewCounts sums computers that answered', ...) // same numbers as the Rust bottom-line test: 3, 3, 1.5
// usage.test.ts
it('usageTitle names another computer', ...)
// computer.test.ts
it('the overview routes are never relayed', ...)
// agents.test.ts
it('overviewAgentRows groups agents of every computer', ...)
```

- [ ] **Step 2: Run and see them fail:** `gtimeout -k 5 600 pnpm --dir web test`.
- [ ] **Step 3: Implement** the Interfaces, then wire `ProjectList.svelte` (props `groups: Group[]`, `onselect(computer, name)`, `onagent(computer, ticket)`, the header row with its note; `compact` shows the tiles of every group) and `App.svelte`.
- [ ] **Step 4: Run and see them pass:** `gtimeout -k 5 600 pnpm --dir web test` and `gtimeout -k 5 600 pnpm --dir web check`.
- [ ] **Step 5: Commit** `feat(web): every computer in the project list, the board follows the selection`.

---

### Task 10: The docs (model: sonnet)

**Files:**
- Modify: `README.md` ("Terminal app" and "Other computers"), `docs/parity.json`

- [ ] **Step 1: README "Terminal app".** Say that the left part lists every computer (this Mac first, then `computers.toml` order), each with its header state (the Global Constraints words) and its projects and working agents; that an off computer shows no projects; that the board, details and session pane follow the selected project's computer; that `tui --computer <name>` only chooses the computer whose first project is selected at start; that `computer <name>` in the jump box selects its first project; that `n`, the bottom line counts, `$ today` and the "needs you" toasts cover every computer; that the usage block shows the selected computer's usage (`claude usage · <name>`); that keys acting on an off computer's board say `<computer> is off`; and that the app needs this Mac's server and starts it, or restarts an older one, with one line.
- [ ] **Step 2: README "Other computers".** Replace the paragraph on the TUI's own tunnel: the TUI now reaches other computers only through this Mac's server. Describe `GET /api/overview` and `GET /api/overview/events` (token, `Origin`/`Host` rules, the `{"computer": "<name>"}` events). Say that the server keeps a link to every computer while a TUI or web page watches, closes it 5 minutes after the last watcher leaves, reads only `/api/projects`, `/api/tickets`, `/api/runner`, `/api/cost/today` and `/api/events` from each one (so older remotes work), keeps seen times in memory only, and stops a removed computer's link at once. Keep the rest (tunnel mechanics, headers, allowed routes) and say the server opens the tunnels.
- [ ] **Step 3: `docs/parity.json`.** Rule `computer switch (computer <name> in the jump box)` becomes `computer <name> in the jump box selects its first project` (rust `src/tui/actions/overlays.rs`, web `web/src/lib/jump.ts`). The `left part` rule becomes `left part (a group per computer with its state, projects, their agents, token rows)` (rust `src/tui/view/left.rs`, web `web/src/lib/left.ts`). Add `next needs you across computers` (rust `src/tui/state.rs`, web `web/src/lib/needs-you.ts`), `bottom line counts across computers` (rust `src/tui/view/bottom.rs`, web `web/src/lib/status-line.ts`) and `group header words` (rust `src/computers/overview.rs`, web `web/src/lib/left.ts`).
- [ ] **Step 4: Run** `gtimeout -k 5 600 cargo test --lib tui::input` (it reads `parity.json`) and `gtimeout -k 5 600 pnpm --dir web test parity`. Both PASS.
- [ ] **Step 5: Commit** `docs: every computer at once in the README and the parity list`.

---

### Task 11: Full check (model: sonnet)

- [ ] **Step 1:** `gtimeout -k 5 1200 just check`. Expected: fmt, clippy (`-D warnings`), every Rust and web test, and svelte-check pass.
- [ ] **Step 2:** Fix each failure in the task that owns the code (same commit style, `fix:`), then run `just check` again until it passes.
- [ ] **Step 3:** Grep for leftovers: `grep -rn "ui.switch\|open_remote\|Tunnel" src/tui` shows no use in the TUI's board path (the MCP panel and `S` may keep `Runner`). `grep -rn "computerHead\|switchComputer" web/src` is empty.
- [ ] **Step 4:** List what is still running (`ps -axo pid,etime,command | grep -E 'sleep|until |while |tail -f|watch ' | grep -v grep`, `jobs`), stop anything left from this plan, and write the result in the ledger.
- [ ] **Step 5: Commit** the ledger: `docs: all computers plan done`.
