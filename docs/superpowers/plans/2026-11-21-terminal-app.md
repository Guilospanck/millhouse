# Terminal App Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** `millhouse tui`, a mouse- and key-driven terminal cockpit (computers and agents, project board, live agent with helpers, ticket details, Claude usage meters) on top of the running server's API, plus the small server additions it needs.

**Architecture:** The server gains read-only endpoints (runner fields, ticket plan, computers, today's cost, usage) and records Claude's `rate_limit_event` per context while saving transcripts. The TUI lives in `src/tui/`: a reqwest client with SSE streams feeding a channel, a pure state model updated by messages, ratatui views drawn from that state, and an input layer mapping keys and mouse to actions. tmux panes (`L`, `t`) are spawned with argv only.

**Tech Stack:** Rust (tokio, axum, serde), ratatui 0.30 + crossterm, reqwest (`stream`, `json`), optionally `tui-textarea`.

**Spec:** `docs/superpowers/specs/2026-11-21-terminal-app-design.md` (approved by the owner on 2026-11-21). Mockups: https://claude.ai/artifact/UWmKbDYLkCzwWMHtJoei2Z ("Look 5").

## Global Constraints

- The TUI is a client: everything it does goes through the API; it never changes a run. Server changes are read-only endpoints plus recording usage.
- Token: read only from `<home>/token` (as `server_token` in `src/main.rs`); never in argv, env of spawned commands, output or logs. Port from `config.toml` (`server_port`).
- Nothing from a transcript or a ticket reaches a shell command line. tmux and openshell are run with argv; ticket ids are validated (`T-` plus digits) before use.
- Never bind Alt+hjkl, Alt+arrows, Alt+f or C-a. `⌘K` arrives as U+E135.
- Look 5 colours exactly: background `#161616`, frames `#393939` rounded, focused frame `#c6c6c6`, text `#a8a8a8`, bright `#f2f4f8`, faint `#5c5c5c`, selection `#262626`; needs you `#ff9e64`, working `#7dcfff`, in review `#bb9af7`, done `#9ece6a`, failed/blocked `#f7768e`; project tiles `#7aa2f7`, `#ff9e64`, `#9ece6a`, `#bb9af7` by a stable hash of the name. Only Unicode glyphs `◉ ● ◌ ◆ ✓ ✕ ▰ ▱ ▁▂▃▄▅▆▇█` and braille spinners; no Nerd Font.
- Files the app or server writes (`<home>/usage.json`, `<home>/tui.toml`): mode 0600, temp file then rename.
- New direct dependencies allowed: `ratatui = "0.30"`, `crossterm`, `reqwest` (features `stream`, `json`, default TLS off is fine: localhost only), `tui-textarea` if it supports the listed vim keys. No others without a ledger ruling.
- `just check` passes. Never `--no-verify`. Wrap commands that may hang with `timeout -k 5 <secs>`. Commits end with `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`.

## Review Focus

- Server restarts while the TUI runs: streams reconnect with backoff 1, 2, 4, up to 10 s; the board says "server not reachable" in the meantime, never shows an empty board as if real. (Task 6 test `lost_server_shows_unreachable_not_empty`.)
- A step ends while a helper's Task call never got its `tool_result`: the helper shows done after `end`. (Task 4 test `end_closes_open_helpers`.)
- A tiny terminal (80×24) or a resize: no panic, parts shrink, hidden-by-width lanes collapse into the "backlog · done" line. (Task 5 test `renders_at_80x24_without_panic`.)
- A ticket without a context: shown; `t` refuses with a message; queue refusal opens the edit form. (Task 7 tests.)
- A `rate_limit_event` whose window has reset: meter shows `–`. (Task 5 test `expired_window_shows_dash`.)

---

### Task 1: Record Claude usage, serve it

**Files:**
- Create: `src/usage.rs`
- Modify: `src/live.rs` (`ClaudeParser` keeps the newest `rate_limit_info`), `src/transcripts.rs` (`TranscriptWriter::rate_limit()`), `src/runner.rs` (`save_transcript` records it with the ticket's context), `src/http.rs` (route `GET /api/usage`), `src/lib.rs`, `src/main.rs` (open `Usage` in `serve`)
- Test: `src/usage.rs` tests, `src/live.rs` tests, `tests/runner.rs`, `tests/api.rs`

**Interfaces:**
- Produces: `usage::Window { utilization: f64, resets_at: i64, status: String }`; `usage::Reading { windows: BTreeMap<String, Window>, read_at: OffsetDateTime }`; `usage::Usage::open(home: &Path) -> io::Result<Usage>` (cloneable, one writer at a time), `Usage::record(&self, context: Context, info: &serde_json::Value) -> io::Result<()>`, `Usage::all(&self) -> BTreeMap<String, Reading>` (key: `personal` / `work`).
- Produces: `ClaudeParser::rate_limit(&self) -> Option<&serde_json::Value>` (the newest `rate_limit_info` object seen); `TranscriptWriter::rate_limit(&self) -> Option<serde_json::Value>` (read before `finish`).
- `GET /api/usage` → `{"personal": {"windows": {"seven_day": {"utilization":0.02,"resets_at":1795820400,"status":"allowed"}}, "read_at": "<rfc3339>"}}`.

- [ ] **Step 1: Tests first.**
  - live: `parser_keeps_newest_rate_limit_info`: two `rate_limit_event` lines (the real shape: `{"type":"rate_limit_event","rate_limit_info":{"status":"allowed","resetsAt":1795820400,"rateLimitType":"seven_day","unifiedWindows":{"seven_day":{"utilization":0.02,"resetsAt":1795820400,"status":"allowed"}}}}`), the second with `utilization` 0.4; `rate_limit()` returns the second; `events_of` still yields no event for them.
  - usage: `record_reads_unified_windows` (windows map keyed by `unifiedWindows` keys, `resetsAt` → `resets_at`); `record_survives_reopen` (file `usage.json` 0600, reopened `all()` equal); `record_ignores_malformed_info` (no `unifiedWindows` → `Ok`, nothing stored, nothing else kept from the line).
  - runner: `claude_step_rate_limit_is_recorded_for_context`: fake osh stdout with a `rate_limit_event`; after `wait_idle`, `usage.all()["personal"]` has the window.
  - api: `usage_endpoint_returns_readings` and `usage_endpoint_needs_token`.
- [ ] **Step 2: Fail.** `timeout -k 5 600 cargo test`
- [ ] **Step 3: Implement.** Record from `save_transcript` after the last chunk, before `finish`; a record failure is ignored (never a history note, never fails the save). Context comes from the ticket the run belongs to; a ticket without a context records nothing.
- [ ] **Step 4: Pass.** `timeout -k 5 900 just check`
- [ ] **Step 5: Commit** `Usage: record Claude's rate limit windows per context, serve /api/usage`.

### Task 2: Read-only API additions

**Files:**
- Modify: `src/http.rs`, `src/runner_state.rs` (if a getter is needed), `README.md` (API list)
- Test: `tests/api.rs`

**Interfaces:**
- `GET /api/runner`: each `tickets[]` entry also has `job` (string or null), `claude` (bool), `waiting` (`"question" | "usage_limit" | "slot"` or null).
- `GET /api/tickets/{id}/plan` → `{"files": [string], "steps": [{"name": string, "kind": "run"|"instruction"|"skill"}], "run_max_usd": number|null, "attempts": number}` from `playbooks::select` (same data `millhouse playbook show` prints).
- `GET /api/computers` → `[{"name": "this Mac", "local": true, "max_concurrent": n, "in_use": n, "seen": "<rfc3339 now>"}]`.
- `GET /api/cost/today` → `{"total_usd": number, "hours": [24 numbers, UTC hour 0..23]}`: saved steps' `cost_usd` dated by their run's `started`, plus running steps' `spent_usd` in the current hour.

- [ ] **Step 1: Tests first** (api): `runner_status_has_job_claude_waiting`; `plan_lists_steps_budget_attempts` (a playbook file with `run_max_usd = 5` and `attempts = 3` gives those values; no file gives the default steps, `run_max_usd` null, `attempts` 2); `plan_unknown_ticket_is_404`; `computers_has_this_mac_with_slots`; `cost_today_sums_saved_steps_by_hour` (two runs today, one yesterday: only today's counted, in the right hours); every new route `..._needs_token`.
- [ ] **Step 2: Fail.** `timeout -k 5 600 cargo test --test api`
- [ ] **Step 3: Implement.** Reuse existing helpers (`blocking`, `ApiPath`, `ApiError`); no new state.
- [ ] **Step 4: Pass.** `timeout -k 5 900 just check`
- [ ] **Step 5: Commit** `API: runner job fields, ticket plan, computers, today's cost`.

### Task 3: TUI client and streams

**Files:**
- Create: `src/tui/mod.rs`, `src/tui/client.rs`
- Modify: `Cargo.toml` (ratatui, crossterm, reqwest), `src/lib.rs` (`pub mod tui`), `src/main.rs` (move `server_port`/`server_token` into `src/tui/client.rs` or a shared `src/local.rs` and use them from both)
- Test: `tests/tui_client.rs` (spawns the server app the way `tests/api.rs` does)

**Interfaces:**
- Produces: `client::Api::new(port: u16, token: String) -> Api` (Clone); async methods returning `Result<T, ApiErr>` where `ApiErr { status: Option<u16>, message: String }` (message = the server's `error` text or the transport error): `tickets() -> Vec<Ticket>`, `projects() -> Vec<serde_json::Value>`, `runner() -> serde_json::Value`, `plan(id) -> serde_json::Value`, `computers() -> serde_json::Value`, `cost_today() -> serde_json::Value`, `usage() -> serde_json::Value`, `answer(id, text) -> Ticket`, `set_status(id, Status) -> Ticket`, `queue(id)`, `unqueue(id)`, `patch(id, &TicketPatch) -> Ticket`, `create(&NewTicket) -> Ticket`, `create_project(&serde_json::Value)`, `add_project(&serde_json::Value)`, `runs(id) -> Vec<RunInfo>`, `saved_page(id, started, file, after, limit) -> serde_json::Value`.
- Produces: `client::Msg` enum (the channel the UI loop reads): `Changed`, `Live { ticket: String, event: live::Event, job: Option<String> }`, `StreamDown { what: String }`, `StreamUp { what: String }`.
- Produces: `client::spawn_events(api, tx: mpsc::Sender<Msg>) -> JoinHandle<()>`; `client::spawn_live(api, ticket: String, tx) -> JoinHandle<()>` (resumes with the last `job` and `after` seq on reconnect; backoff 1, 2, 4, 8, 10, 10 … seconds).
- Produces: `client::local() -> io::Result<(u16, String)>` (port and token from the millhouse home).

- [ ] **Step 1: Tests first:** `api_lists_tickets_with_token`; `api_error_carries_server_message` (answer on a non-needs_you ticket gives the server's text); `events_stream_sends_changed_on_create`; `live_stream_resumes_without_repeats` (drop the connection mid-run; the events after reconnect have seq greater than the last one seen); `stream_down_then_up_on_server_restart` (stop and start the test server; `StreamDown` then `StreamUp`).
- [ ] **Step 2: Fail.** `timeout -k 5 600 cargo test --test tui_client`
- [ ] **Step 3: Implement.** SSE parsing by hand over `bytes_stream()` (lines `event:`, `data:`, blank line ends an event); no SSE crate.
- [ ] **Step 4: Pass.** `timeout -k 5 900 just check`
- [ ] **Step 5: Commit** `TUI: API client and resuming event streams`.

### Task 4: State model

**Files:**
- Create: `src/tui/state.rs`, `src/tui/agents.rs`, `src/tui/layout.rs`
- Test: unit tests in those files

**Interfaces:**
- Produces: `agents::Agents` per ticket, built from live events: `Agents::apply(&mut self, e: &live::Event)`; `Agents::list(&self) -> Vec<AgentView>` with `AgentView { key: AgentKey, label: String, state: AgentState, cost_usd: Option<f64>, started: Option<OffsetDateTime> }`, `AgentKey::Main | AgentKey::Helper(String /* Task tool id */)`, `AgentState::Working | Asks | Done`. Labels: `main`, `helper 1`, `helper 2`, … in order of first appearance. A `tool` event with tool `Task` and no parent creates a helper keyed by its `id`; its `tool_result` (`for` = that id) marks it done; `end` marks all open helpers done; a new `step` starts a fresh `Agents`. `Agents::events_for(&self, key) -> impl Iterator<Item=&live::Event>`: main = events with no `parent` (including `output`, `note`, `step`, `waiting`), helper = events whose `parent` is its id.
- Produces: `layout::Part { Left, Board, Live, Details }`; `layout::Layout { hidden: BTreeSet<Part>, zoom: Option<Part>, focus: Part }` with `toggle(Part)` (Live cannot be hidden), `zoom_toggle()`, `load(home) / save(home)` to `<home>/tui.toml`.
- Produces: `state::App` holding tickets, projects, runner, computers, cost, usage, plan cache, `agents: BTreeMap<String, Agents>`, selection (`project: Option<String>`, `ticket: Option<String>`, `agent: AgentKey`), `followed: Option<String>`, `reachable: bool`, `flash: Option<(String, Instant)>` (5 s); `App::lanes(&self, project) -> [Vec<&Ticket>; 6]` (needs you = `needs_you` + `blocked`, working, queued, in review, backlog, done); `App::next_needs_you(&self) -> Option<String>` (oldest first, across projects, cycling); `App::needs_you_count()`, `App::working_count()`.

- [ ] **Step 1: Tests first:** `task_tool_starts_helper_and_result_ends_it`; `end_closes_open_helpers`; `new_step_resets_agents`; `main_shows_unparented_events_only`; `helper_events_filtered_by_parent`; `lanes_put_blocked_with_needs_you`; `next_needs_you_cycles_oldest_first`; `live_part_cannot_be_hidden`; `layout_round_trips_tui_toml_0600`.
- [ ] **Step 2: Fail.** `timeout -k 5 600 cargo test --lib tui::`
- [ ] **Step 3: Implement.** No I/O in `state.rs` and `agents.rs`.
- [ ] **Step 4: Pass.** `timeout -k 5 900 just check`
- [ ] **Step 5: Commit** `TUI: state model, agents from live events, layout`.

### Task 5: Views (Look 5)

**Files:**
- Create: `src/tui/theme.rs`, `src/tui/view.rs` (top-level draw), `src/tui/view/left.rs`, `view/board.rs`, `view/live.rs`, `view/details.rs`, `view/bottom.rs`, `view/usage.rs`
- Test: `src/tui/view.rs` tests with `ratatui::backend::TestBackend` (assert on cell text and on colours of key cells; no image snapshots)

**Interfaces:**
- Consumes: `state::App`, `layout::Layout`.
- Produces: `view::draw(f: &mut Frame, app: &App, layout: &Layout) -> HitMap`; `HitMap` records each clickable area (`Hit::Project(name)`, `Hit::Ticket(id)`, `Hit::Agent(ticket, AgentKey)`, `Hit::Tab(AgentKey)`, `Hit::HideKey(Part)`, `Hit::PartTitle(Part)`, `Hit::Lane(lane index)`) for Task 6's mouse input.
- Theme constants with the exact colours in Global Constraints; `theme::tile_color(project: &str) -> Color` (stable hash); when `COLORTERM` is not `truecolor`/`24bit`, colours map to the nearest of the 256.
- Details part: project, computer, playbook, try `n of attempts`, branch `millhouse/<id>`, PR number from `pr_url`; budget bar `spent / run_max_usd` (none when null); steps timeline from the plan (done green, current with spinner and "main + N helpers", next grey); agents with time and cost; description start. Zoomed: also the runs (each step selectable to read its saved transcript page by page) and the history.
- Frames: rounded borders, bold title in the top border, the part's hide key (`[`, `-`, `]`, `z` for live) at the right of the top border.
- Bottom line (one row, no background): left `N need you` (needs-you colour), `N working`, `$x.xx today`; right `[ projects - board ] details z zoom n next needs you ⌘K jump ? keys` with keys in bright text. When zoomed, the needs-you count stays.
- Usage block at the bottom of the left part, full width: per context and window, `personal week ▰▰▱▱▱ 39%` with the meter filling the width between label and value, `12m ago` faint; `–` when `now > resets_at`; meter amber from 80%, red from 95%; "no reading yet" when a context has none; then `today $1.94` with a sparkline of the 24 hours.

- [ ] **Step 1: Tests first:** `default_layout_shows_four_parts` (frame titles present); `hidden_left_puts_project_in_board_title`; `zoom_live_fills_and_keeps_needs_you_count`; `card_shows_dot_per_agent_and_count`; `blocked_card_in_needs_you_lane_with_red_x`; `helper_tab_done_has_green_check`; `usage_meter_amber_at_80_red_at_95`; `expired_window_shows_dash`; `unreachable_shows_message_not_empty_board`; `renders_at_80x24_without_panic`; `hitmap_has_cards_tabs_and_hide_keys`; `details_budget_bar_absent_without_budget`; `details_zoom_lists_runs_and_history`.
- [ ] **Step 2: Fail.** `timeout -k 5 600 cargo test --lib tui::view`
- [ ] **Step 3: Implement** to match the Look 5 frame of the mockup.
- [ ] **Step 4: Pass.** `timeout -k 5 900 just check`
- [ ] **Step 5: Commit** `TUI: Look 5 views`.

### Task 6: Answer box (vim text box)

**Files:**
- Create: `src/tui/editor.rs` (or a thin wrapper over `tui-textarea` if it supports every key below; ledger ruling either way)
- Test: unit tests in `editor.rs`

**Interfaces:**
- Produces: `editor::Editor::new() -> Editor` (starts in insert mode); `Editor::key(&mut self, k: KeyEvent) -> EditorOut` with `EditorOut::None | Send(String) | Choice(usize) | Cancel`; `Editor::mode() -> Mode { Insert, Normal }`; `Editor::lines() -> &[String]`.
- Keys, exactly: insert: text, backspace, `enter` → `Send`, `esc` → Normal. Normal: `i`, `a` → Insert; `o` new line below and Insert; `h j k l`, `w b`, `x`, `dd`, `u` (undo), `enter` → `Send`, digit `1`–`9` → `Choice(n)`, `esc` → `Cancel`. Nothing else (no counts, visual mode or registers). An empty text never sends.

- [ ] **Step 1: Tests first:** `enter_in_insert_sends`; `esc_then_o_adds_line`; `dd_deletes_line_and_u_restores`; `w_b_move_by_word`; `digit_in_normal_is_choice`; `empty_text_does_not_send`.
- [ ] **Step 2: Fail.** `timeout -k 5 600 cargo test --lib tui::editor`
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Pass.** `timeout -k 5 900 just check`
- [ ] **Step 5: Commit** `TUI: vim answer box`.

### Task 7: Input: keys, mouse, actions

**Files:**
- Create: `src/tui/input.rs` (key and mouse to `Action`), `src/tui/actions.rs` (perform an `Action` against `App` and `Api`), `src/tui/forms.rs` (new ticket, edit ticket, new project, jump box)
- Test: unit tests in `input.rs` and `actions.rs` (actions against a fake `Api` trait or the test server)

**Interfaces:**
- Consumes: `HitMap` (Task 5), `Editor` (Task 6), `Api` (Task 3), `App`/`Layout` (Task 4).
- Produces: `input::Action` with at least: `Move(Dir)`, `Lane(Dir)`, `Project(Dir)`, `NextTab`, `FocusPart(Dir)`, `NextNeedsYou`, `Open`, `NewTicket`, `NewProject`, `MoveCard(Dir)`, `Edit`, `Queue`, `Unqueue`, `Hide(Part)`, `Zoom`, `LiveSplit`, `Shell`, `Search`, `Keys`, `Jump`, `Quit`, `Click(Hit)`, `DoubleClick(Hit)`, `Scroll(Part, i32)`, `Drag(ticket, lane)`.
- Key map exactly: `j/k` move, `h/l` lane, `J/K` project, `tab` agent tab, `ctrl-h/j/k/l` focus part, `n` next needs you, `enter` open/answer, `c` new ticket, `N` new project, `H/L` move card, `e` edit, `q` queue, `u` unqueue, `[` `-` `]` hide, `z` zoom (also `esc` when zoomed), `L` live split, `t` shell, `/` search, `?` keys, `:` or U+E135 jump, `Q` quit, `G` follow end (live).
- Mouse: click selects and focuses; double click on card opens, on a part title zooms; click on a hide key hides; wheel scrolls the part under the pointer; drag a card to a lane moves it.
- Moves offered (else no request; `H/L` flashes why): `working`, `needs_you` never move; `blocked` → backlog or queued; `in_review` → done or backlog; backlog/queued/done among themselves; into queued uses `queue`, out of queued `unqueue`. A refused queue opens the edit form with the server's message on top; other refusals flash for 5 s.
- Edit form fields: title, project, context, tags, description (Editor), priority — the `TicketPatch` fields. New ticket form adds computer, shown greyed as `this Mac` / `any free`, not sent.

- [ ] **Step 1: Tests first:** `alt_keys_are_not_bound` (Alt+h/j/k/l, Alt+arrows, Alt+f, C-a give no action); `e135_opens_jump_box`; `working_card_does_not_move`; `blocked_moves_to_queued_with_queue_call`; `refused_queue_opens_edit_form_with_reason`; `click_on_hide_key_hides_part`; `double_click_title_zooms`; `drag_card_to_lane_moves`; `answer_send_posts_and_closes_box`; `answer_error_stays_in_box`; `jump_box_finds_ticket_and_runs_hide_details`; `question_mark_lists_every_key`.
- [ ] **Step 2: Fail.** `timeout -k 5 600 cargo test --lib tui::`
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Pass.** `timeout -k 5 900 just check`
- [ ] **Step 5: Commit** `TUI: keys, mouse and actions`.

### Task 8: `millhouse tui`, `millhouse follow`, tmux panes, docs

**Files:**
- Create: `src/tui/run.rs` (terminal setup and restore, event loop), `src/tui/tmux.rs`, `src/tui/follow.rs`
- Modify: `src/main.rs` (subcommands `Tui` and `Follow { ticket_id, #[arg(long)] agent: Option<usize> }`), `README.md` (a "Terminal app" section: start, parts, keys, mouse, `L`/`t` need tmux, usage meters and their source)
- Test: unit tests in `tmux.rs` and `follow.rs`; `tests/tui_client.rs` for `follow` against the test server

**Interfaces:**
- Consumes: everything above.
- `run::run() -> io::Result<ExitCode>`: not a terminal → message and exit 1; alternate screen, raw mode, mouse capture on; restores the terminal on exit, on error and on panic (panic hook). Loop: `crossterm::event::EventStream` plus the `Msg` channel; on `Changed` reload tickets, projects, runner, computers, cost, usage, debounced to at most 4 reloads a second; keeps one live stream per `working` or `needs_you` ticket, at most 8 (oldest first), stopping streams for tickets that left those statuses.
- `tmux::split_live(ticket: &str, agent: Option<usize>, narrow: bool) -> io::Result<()>` runs `tmux split-window -h|-v <millhouse exe> follow <id> [--agent n]` (exe from `std::env::current_exe`); `tmux::shell(ticket: &str, context: Context) -> Result<(), String>` runs `openshell sandbox get <name>` with a 10 s limit (failure: `Err("no sandbox for T-0031")`), then `tmux new-window -n <id> openshell sandbox connect <name>`; name from `runner::sandbox_name`. Both: `Err("needs tmux")` when `TMUX` is unset; ids validated as `T-` plus 1–10 digits. Pure argv builders `split_argv(...) -> Vec<String>` and `shell_argv(...) -> Vec<String>` are what the tests check.
- `follow::run(ticket, agent) -> io::Result<ExitCode>`: reads port and token itself (`client::local`), prints the live feed (tool names bold, failures red, passes green; no colour when stdout is not a terminal), exits 0 when the run's `end` of its last step arrives or the ticket leaves `working`/`needs_you`.

- [ ] **Step 1: Tests first:** `split_argv_uses_follow_and_validated_id`; `shell_argv_uses_sandbox_name_lowercase` (`T-0007`, personal → `mh-p-t-0007`); `bad_id_is_refused_before_any_command`; `outside_tmux_says_needs_tmux`; `follow_prints_events_and_exits_on_end`; `follow_plain_when_not_a_terminal`; `token_never_in_argv` (inspect the argv builders' output).
- [ ] **Step 2: Fail.** `timeout -k 5 600 cargo test`
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Pass.** `timeout -k 5 900 just check`
- [ ] **Step 5: Manual check:** with `millhouse serve` running, `timeout -k 5 20 millhouse tui` in a tmux pane opens and quits with `Q`, and the terminal is restored. Record the result in the report (screenshot not needed).
- [ ] **Step 6: Commit** `TUI: millhouse tui and follow, tmux panes, README`.
