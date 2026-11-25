# Live View and Follow-ups Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** The owner can message a ticket's agent at any time before `done` (into the running step, queued for the next one, as a follow-up run or as a quick turn), a single sub-agent through main, and the live part in the TUI (terminal user interface) and the web reads like Claude Code: agents on the left, one transcript on the right, an input line that always says what a message would do.

**Architecture:** The runner's state file gains a per-ticket part (`TicketState`: the kept session, the message queue, a pending start, a running quick turn) beside the per-run records. Messages are routed by the ticket's state in `Runner::message`; a follow-up is an ordinary run with a plan built from the kept session; a quick turn is a one-step run that never writes the ticket's status. Live events gain the few facts the views need (`first_line`, sub-agent ids, `SendMessage` targets, replay times, step duration), and both views are redrawn from one shared layout.

**Tech Stack:** Rust (tokio, axum, rmcp, serde_json, time), ratatui 0.30 + crossterm, Svelte 5 + Vitest. No new dependencies (no markdown crate is in `Cargo.toml` or `web/package.json`: the markdown subset is a small line-based parser written twice, Rust and TypeScript).

**Spec:** `docs/superpowers/specs/2026-11-24-live-view-and-follow-ups-design.md` (approved). Read it first. Line references below are from `main` at `36c7567`.

## Global Constraints

- Every row of spec §2's table, with these exact texts: input line `> type to the agent`, `> queued: goes in after "<step>"`, `> queued: goes in when the run starts`, `> follow-up run (tab: quick turn)`, `> answer the question`, `> to <sub-agent> (via main)`; refusals `no agent has worked on this ticket yet; queue it` and `the ticket is done; its worktree is gone`.
- Follow-up first line starts `The owner sent you a message after your work ended: `; history line `runner: follow-up run for the owner's message`; quick turn end notice `files changed; a follow-up run would check and push them`.
- Relay wording (one line): `The owner says to sub-agent "<name>" (agent id <id>): <text>. Forward it to that sub-agent with SendMessage, unchanged, then continue.` Sub-agent name: the `Agent`/`Task` call's `description`, else `sub-agent N`. Relay statuses `sent` → `read by main` → `forwarded`, or `not forwarded`.
- `POST /api/tickets/{id}/message {text, mode?: "follow_up" | "quick", agent?: "<agent id>"}` → 202 `{"status": "sent" | "queued" | "started"}`; 409 `{"error": "<reason>"}`; 400 for empty, over 4000 characters or a bad agent id; 404 for an unknown ticket. `mode` matters only when no Claude step runs; default `follow_up`. MCP `message_agent` takes the same optional `mode` and `agent`.
- Live `step` event gains `first_line: "prompt" | "owner"`; only `"prompt"` folds to `▸ step prompt (N lines)`.
- Agents list hidden when the live part is narrower than 60 columns (then `tab` cycles agents). Zoomed live keys: `h`/`l` focus list / transcript; list: `j`/`k`, `enter`; transcript: `j`/`k` scroll, `{`/`}` pick a block, `enter` fold/unfold. Input: `i` focuses, `enter` sends, `shift-enter`/`alt-enter` new line, `tab` follow-up / quick turn, `esc` leaves.
- Markdown subset (TUI and web the same): bold, inline code, bullets, numbered lists, headings, fenced code blocks (monospace, no highlighting).
- "helper" → "sub-agent" everywhere except `helper_ok` / `headersHelper` (MCP registration).
- House rules: `just check` is the gate (fmt-check, clippy `-D warnings`, `cargo test`, `pnpm --dir web test`, `pnpm --dir web check`). Every sandbox command runs under `timeout -k 5 <secs>`. Never `--no-verify`. No background shells left running. Every commit ends with `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`.

## Review Focus

Most likely first. Each line has its test in the named task.

- A message sent between a step's end decision and the next step (today `Finished`, comment-only): it is queued, then delivered into the next Claude step or a follow-up when the run ends, never only a comment (Task 5, `a_message_after_the_end_decision_is_queued_for_what_comes_next`).
- The kept session no longer exists (claude says `No conversation found with session ID`): the follow-up step is a roadblock with reason `could not continue the agent's session for the owner's message`, and a quick turn ends with its message kept as an owner comment (Task 3 `a_follow_up_whose_session_is_gone_is_a_roadblock`, Task 4 `a_quick_turn_whose_session_is_gone_keeps_the_message`).
- The owner moves the ticket while a quick turn runs (to `done`, `queued`, `backlog`): the turn's job is cancelled and no status is written (Task 4, `moving_the_ticket_during_a_quick_turn_cancels_it`).
- Two messages in quick succession to an `in_review` ticket: the first starts a follow-up, the second answers `queued` and is appended after the follow-up's first line is replayed (Task 5, `a_second_message_joins_the_pending_follow_up`).
- A ticket goes `done` with messages still queued: each becomes an owner comment `message to the agent, not delivered (the ticket is done): <text>` and the kept session goes (Task 2, `queued_messages_left_when_the_ticket_is_done_become_comments`).

---

## Decisions taken here (the spec leaves them open, the code answers them)

1. **State file format.** `runner-state.json` is a JSON array of `RunRecord` today (`src/runner_state.rs:73-98`, `:136-160`). It becomes `{"runs": [...], "tickets": {"<id>": TicketState}}`; `open` still reads the old array. `resume` keys on `runs` only, so `TicketState` never makes a ticket look like a lost run.
2. **A follow-up goes through `queued`.** The route records the message and a pending start (`start: follow_up`) and moves the ticket to `queued` (history `runner: follow-up run for the owner's message`); `tick` claims it as any run, so slots, priority, pauses and restarts need nothing new. `run_ticket` builds the follow-up plan when `start` is `follow_up` and a session is kept.
3. **A follow-up's plan** is `prepare`, then `[follow-up, check-result]` (the agent pair of `agent_steps`, `src/playbook.rs:528-556`), then the playbook's `after` steps. `check-result` is kept even with no `after` steps: `run_from` ends a run only through `plan.pr_url` (`src/runner.rs:2052-2056`) and the follow-up step's script removes `result.json` (`CLAUDE_STEP_SCRIPT`, `src/playbook.rs:308-318`). Its first line ends with a blank line and `rule_result(f)` (`src/playbook.rs:87`), since the kept session may come from an `instruction` step whose rules named the verdict file.
4. **A quick turn** is claimed by `tick` from `TicketState.start == quick` (after the queued tickets), runs through `run_quick` (no `RunRecord`, no `finish`), with no `--settings` (the `Stop` hook would demand `result.json`), its result file `quick-result.json` (so it never removes `result.json`), and `--resume`. While it runs, `wait_job`'s "left" test compares with the status the ticket had when the turn started (map `stays`), not `working`.
5. **`Starting` and `Finished` become `queued`.** A message to a step that has not replayed its prompt yet, or after its end decision, is queued (answer `queued`) instead of refused; the queue is flushed into the inbox on every poll once the prompt is replayed, before the end is decided. `MessageError::{Starting, Finished}` go.
6. **Queued messages flush through the inbox.** In `wait_job` the order on each `running` poll becomes: scan, `Inbox::accept`, flush the queue (one append each, as `deliver`), then `Inbox::seen`. A follow-up or quick turn's first line is the first queued message; the rest flush after its replay.
7. **Routing lock.** One `tokio::sync::Mutex<()>` (`Inner.routing`) is held by `Runner::message` from reading the ticket to recording the message, and by the end of a run from `finish` to the "queue left → follow-up" check, so a message can never land in the queue after that check.
8. **Session cost.** A resumed session reports its whole total (`Asked.session_cost_usd`, `src/runner_state.rs:52-55`). `KeptSession.cost_usd` keeps that total; a follow-up or quick turn counts only what it adds (`SavedPlan.resumed.base_usd`).
9. **Sub-agent names on the server** are learned while an inbox step is followed (`InboxScan` pairs an `Agent`/`Task` call's description with the id in its result) and kept in `TicketState.agents` (at most 50). An unknown but well-formed id is still relayed, named `sub-agent`.
10. **Times.** Live events carry no clock except a replay's `timestamp` and the result's `duration_ms`. The agents list's times and a folded sub-agent's time come from when the client received the events; after a reconnect they start again. Known limit, said in the README.
11. **What the clients read.** `/api/runner` gains `"chat": {"<id>": {"session": bool, "queued": [{text, target, queued_at}], "start": "follow_up"|"quick"|null, "notice": string|null}}` from a new `RunnerStatus` field the runner keeps current. The TUI and web compute the input line from the ticket status, the runner entry and this.

## File Structure

- `src/runner_state.rs`: `TicketState`, `KeptSession`, `Queued`, `Mode`, `Chat`; the new file format; `RunnerStatus` chat field; `Messenger` takes a `Message` and returns `Sent`.
- `src/inbox.rs`: `relay_text`, `Inbox::accept`, relays and forwards, new `MessageError` variants, `Sent`.
- `src/playbook.rs`: `follow_up_plan`, `quick_plan`, `SavedPlan.resumed`, `TicketFiles::quick_result`.
- `src/runner.rs`: keeping the session, the queue flush, after-run follow-up, `run_quick`, routing in `message`.
- `src/live.rs`: `FirstLine`, `ToolResult.agent_id`, `Tool.to`, `User.at`/`User.to`, `End.duration_ms`, `owner_text`, longer summaries.
- `src/http.rs`, `src/mcp.rs`: route body and answer, tool params, `chat` in `/api/runner`, live feed for quick turns.
- `src/tui/markdown.rs` (new), `src/tui/agents.rs`, `src/tui/view/live.rs`, `src/tui/state.rs`, `src/tui/actions*.rs`, `src/tui/input.rs`, `src/tui/client.rs`, `src/tui/run.rs`: the live part.
- `web/src/lib/markdown.ts` (new), `live.ts`, `Live.svelte`, `types.ts`, `api.ts`, `TicketDrawer.svelte`, `App.svelte`: the web live part.

---

### Task 1: Ticket state in the state file; the session id kept

**Files:**
- Modify: `src/runner_state.rs:58-161` (`RunnerState`), `:311-360` (`RunnerStatus` + `Default`), tests `:164-305`
- Modify: `src/runner.rs:2152-2255` (`end_exec`, after `read_report` at `:2185`), `:1099-1192` (`clean_done`), `:1216` (`resume`: publish chat), `:3471-3489` (helpers)
- Modify: `src/http.rs:934-972` (`runner_status`)
- Test: `src/runner_state.rs` tests, `tests/runner.rs` (new section `// ---- Kept session and queue ----`), `tests/api.rs`

**Interfaces:**
- Produces (`src/runner_state.rs`, all `Debug, Clone, PartialEq, Serialize, Deserialize`):
  - `pub struct KeptSession { pub id: String, pub step: String, pub cost_usd: f64 }`
  - `pub struct Queued { pub text: String, #[serde(default)] pub target: Option<String>, #[serde(with = "time::serde::rfc3339")] pub queued_at: OffsetDateTime }` (`target`: a sub-agent id)
  - `#[serde(rename_all = "snake_case")] pub enum Mode { #[default] FollowUp, Quick }` (`Default`, `Copy`, `Eq`)
  - `pub struct QuickTurn { pub job: String, pub text: String }`
  - `#[derive(Default)] pub struct TicketState { session: Option<KeptSession>, queue: Vec<Queued>, start: Option<Mode>, quick: Option<QuickTurn>, agents: BTreeMap<String, String> }`, all `pub`, each `#[serde(default, skip_serializing_if = …)]`.
  - `RunnerState::ticket(&self, id: &str) -> TicketState` (default when absent), `tickets(&self) -> Vec<(String, TicketState)>`, `update_ticket(&self, id: &str, f: impl FnOnce(&mut TicketState)) -> io::Result<()>` (persists; an entry equal to `TicketState::default()` is removed; on a write error memory is unchanged, as `put`).
  - `#[derive(Serialize)] pub struct Chat { pub session: bool, pub queued: Vec<Queued>, pub start: Option<Mode>, pub notice: Option<String> }`; `RunnerStatus` 11th field `Arc<RwLock<BTreeMap<String, Chat>>>`; `set_chat(&self, id: &str, c: Option<Chat>)`, `set_notice(&self, id: &str, n: Option<String>)`, `chats(&self) -> Vec<(String, Chat)>`.
  - `Runner::keep(&self, id: &str, f: impl FnOnce(&mut TicketState) + Send + 'static) -> io::Result<()>` (private): `update_ticket` through `with_state`, then `set_chat` from the new state (notice kept).

- [ ] **Step 1: Write the failing tests** (`src/runner_state.rs` tests):
  - `ticket_state_round_trips_across_reopen`: `update_ticket("T-1", |s| s.session = Some(KeptSession{id:"s-1",step:"agent",cost_usd:0.4}))` and a `Queued`; reopen → `ticket("T-1")` equal; `all()` still empty.
  - `an_array_state_file_still_loads`: write `[<a RunRecord as JSON>]` by hand → `open` gives that record and no tickets; after one `put` the file parses as an object with keys `runs` and `tickets`.
  - `an_empty_ticket_state_is_dropped`: set then clear the session → `tickets()` is empty and the file's `tickets` is `{}`.
  - `status_tests::chat_is_set_and_cleared`.
- [ ] **Step 2: Write the failing runner tests** (`tests/runner.rs`; reuse `script_inbox_run` `:6374`, `replay` `:6357`; the result line gets `"session_id":"s-9"`):
  - `a_run_keeps_the_last_claude_steps_session`: a run to `in_review` → `env.state.ticket(&id).session == Some(KeptSession{id:"s-9", step:"agent", cost_usd:0.5})`; the run's record is gone (`env.state.get(&id) == None`).
  - `the_kept_session_survives_a_restart`: reopen `RunnerState` from the same path and build a new runner → the session is still there.
  - `a_done_ticket_loses_its_session_when_cleaned`: with a kept session, set the ticket `done` and tick (cleanup exec exits 0) → `ticket(&id) == TicketState::default()`.
  - `tests/api.rs`: `runner_status_lists_chat`: `status.set_chat("T-1", Some(Chat{session:true,..}))` → `GET /api/runner` has `chat["T-1"]["session"] == true`, `chat["T-1"]["queued"] == []`.
- [ ] **Step 3: Run** `cargo test --lib runner_state && cargo test --test runner kept && cargo test --test api runner_status` — Expected: FAIL (no `TicketState`).
- [ ] **Step 4: Implement.** `Inner.records` becomes one mutex over `{ runs: BTreeMap<String, RunRecord>, tickets: BTreeMap<String, TicketState> }`; `persist` writes the object. In `end_exec`, once `read_report` returns a report with a non-blank `session_id`, `keep(id, …session = Some(KeptSession { id, step: step.name, cost_usd: report.cost_usd }))` (a write error is logged, the step goes on). `clean_done`: after the cleanup comment, reset the ticket state (Task 2 adds the comments for a queue left there). `resume` publishes `set_chat` for every `tickets()` entry. `runner_status` adds `"chat"`.
- [ ] **Step 5: Run** `cargo test` — Expected: PASS.
- [ ] **Step 6: Commit** `git commit -m "Runner state: per-ticket part; keep each ticket's last agent session"`.

### Task 2: The message queue: flushed at the next Claude step, kept across restarts

**Files:**
- Modify: `src/inbox.rs:65-142` (`Inbox`), `src/runner.rs:3032-3104` (`wait_job`), `:2260-2297` (`open_inbox`), `:1540-1587` (`run_ticket`), `:1626-1631` (`resume_ticket`), `:3372-3428` (`finish`), `:744-797` (`Inner.routing`), `:1099-1192` (`clean_done`: the done comments)
- Test: `src/inbox.rs` tests, `tests/runner.rs`

**Interfaces:**
- Consumes: `TicketState.queue`, `Runner::keep` (Task 1).
- Produces:
  - `Inbox::accept(&mut self, scan: &InboxScan) -> bool` (copies `replayed`, sets accepting once `replayed >= 1`, returns accepting; `seen` keeps its meaning).
  - `Inbox::wrote(&mut self, text: String, target: Option<String>)` (target kept for Task 6).
  - `Runner::flush_queue(&self, id: &str, inbox: &mut Inbox)` (private): appends queued entries in order with `APPEND_SCRIPT` (relay wording for a `target`, Task 6), each removed from the queue after exit 0; the first failure stops the flush for this poll.
  - `Runner::after_run(&self, id: &str, end: &End)` (private), called under `routing` right after `finish` in `run_ticket` and `resume_ticket`: `End::Review(_)` with a non-empty queue, no `start`, and a kept session → `start = Some(FollowUp)` and `in_review → queued` with note `runner: follow-up run for the owner's message`. Any other end leaves the queue.
  - Done comment text: `message to the agent, not delivered (the ticket is done): <text>` (owner).

- [ ] **Step 1: Write the failing tests:**
  - `inbox`: `accept_opens_only_after_the_first_replay`.
  - `tests/runner.rs` (seed the queue with `env.state.update_ticket(&id, |s| s.queue.push(q("also run lint")))` before the run):
    - `queued_messages_go_in_after_the_prompt_replay`: agent output `replay(prompt)` → one append whose argv is `["sh","-c",APPEND_SCRIPT,"sh",files(&id).inbox(),user_line("also run lint")]`; queue empty afterwards; the step does not end on `replay(p) + result` alone, then ends after `+ replay("also run lint") + result`; `in_review`.
    - `the_queue_survives_a_restart`: queue seeded on a `working_at_agent` (`:6393`) record, new `Runner` on the same state → resumed step appends the message after the first replay.
    - `a_queue_left_at_the_end_starts_a_follow_up`: seed the queue on a ticket whose run's last Claude step already passed (a `working_with_record` at `check-result`, `:1140`) → ticket ends `queued`, history has `runner: follow-up run for the owner's message`, `ticket(&id).start == Some(Mode::FollowUp)`.
    - `a_queue_left_when_the_run_blocks_waits`: same with a stuck result → `blocked`, queue kept, `start == None`.
    - `queued_messages_left_when_the_ticket_is_done_become_comments` (owner comment per text; state reset).
- [ ] **Step 2: Run** `cargo test --lib inbox:: && cargo test --test runner queue` — Expected: FAIL.
- [ ] **Step 3: Implement** as in Decisions 6 and 7. `wait_job` (`:3058-3075`): lock inbox → `accept` → if accepting and the ticket's queue is non-empty, `flush_queue` → `seen`.
- [ ] **Step 4: Run** `cargo test` — Expected: PASS (`job_output`/`sandbox_exec` call-count asserts may change only where a flush adds a call).
- [ ] **Step 5: Commit** `git commit -m "Runner: queue messages per ticket; deliver them at the next Claude step"`.

### Task 3: Follow-up run

**Files:**
- Modify: `src/playbook.rs:365-403` (`SavedPlan`), `:479-525` (`claude_argv`), after `:700` (new `follow_up_plan`), tests
- Modify: `src/runner.rs:1540-1587` (`run_ticket`), `:1818-1907` (`drive`, plan choice at `:1844`), `:2152-2255` (`end_exec`: base cost and lost session), `:2804-2873` (`settle`), `:150-156` (reason constants), `:2061-2090` (`show_step`)
- Test: `src/playbook.rs` tests, `tests/runner.rs`

**Interfaces:**
- Consumes: `KeptSession`, `TicketState.start/queue` (Tasks 1, 2).
- Produces (`src/playbook.rs`):
  - `pub const FOLLOW_UP: &str = "follow-up"; pub const QUICK_TURN: &str = "quick turn"; pub const FOLLOW_UP_LEAD: &str = "The owner sent you a message after your work ended: ";`
  - `pub struct Resumed { pub session_id: String, pub base_usd: f64, #[serde(default)] pub relay: Option<Relay> }`, `pub struct Relay { pub agent: String, pub name: String, pub text: String }`; `SavedPlan` gains `#[serde(default, skip_serializing_if = "Option::is_none")] pub resumed: Option<Resumed>` (applies to the step named `FOLLOW_UP` or `QUICK_TURN`).
  - `pub fn follow_up_plan(sel: &Selection, t: &Ticket, repo_url: &str, project: &str, attachments: &AttachmentNote, default_max_secs: Option<u64>, started: String, session: &KeptSession, first: &str) -> SavedPlan` — `build_plan`'s list with the `before` steps and the `agent` pair replaced by `[follow-up, check-result]`; the follow-up argv is `claude_argv` (hooks true, `f.result()`) with first line `{FOLLOW_UP_LEAD}{first}\n\n{rule_result(f)}` and `--resume <session.id>` appended; `resumed = Some(Resumed { session_id, base_usd: session.cost_usd, relay: None })`. Retries as configured (`roadblock` appends a fresh `agent (try N)`).
  - `pub const FOLLOW_UP_LOST: &str = "could not continue the agent's session for the owner's message";` (`src/runner.rs`); `StepFail::SessionLost(String)` becomes `SessionLost { why: &'static str, detail: String }`.

- [ ] **Step 1: Write the failing tests:**
  - `playbook`: `a_follow_up_plan_resumes_the_kept_session` (names `["prepare","follow-up","check-result",<after names>]` for a selection with one `before` and one `after` step; follow-up `argv[8]` content starts `"The owner sent you a message after your work ended: fix the typo"` and ends with `rule_result(&f)`; last two argv `["--resume","s-1"]`; `resumed.base_usd == 0.4`); `a_follow_up_plan_without_after_steps_still_checks_the_result` (`["prepare","follow-up","check-result"]`).
  - `tests/runner.rs` (ticket `in_review` with a kept session `s-1` cost 0.4 and `start = FollowUp`, queue `["fix the typo"]`, status set `queued`):
    - `a_follow_up_run_passes_and_ends_in_review`: exec order prepare, follow-up (argv contains `--resume`,`s-1`), cat result; result line `total_cost_usd 0.6` → usage history `~$0.20`; `in_review`; `start == None`, queue empty.
    - `a_follow_up_that_blocks_ends_blocked`: stuck result, `attempts = 0` → `blocked`.
    - `a_pending_follow_up_survives_a_restart`: new runner on the same state, then tick → the follow-up plan runs (argv has `--resume`), not `agent`.
    - `a_follow_up_whose_session_is_gone_is_a_roadblock`: follow-up job exits 1, `result_line("error_during_execution")` with result `No conversation found with session ID: s-1`, no result file → blocked reason `could not continue the agent's session for the owner's message`.
- [ ] **Step 2: Run** `cargo test --lib playbook::follow && cargo test --test runner follow_up` — Expected: FAIL.
- [ ] **Step 3: Implement.** `run_ticket`: read `TicketState` before the claim; `start == FollowUp` with a session and a non-empty queue → pop the first entry (its relay wording if targeted, Task 6) and pass it to `drive`, which calls `follow_up_plan` instead of `build_plan`; clear `start` once claimed (a pending start without a session or message is cleared with runner note `runner: follow-up dropped: no agent session` and the run is a normal one). `end_exec`: `base` is the answer's `session_cost_usd`, else `plan.resumed.base_usd` for a `FOLLOW_UP`/`QUICK_TURN` step; the lost-session check (`:2221-2242`) also applies to those steps, with `FOLLOW_UP_LOST`.
- [ ] **Step 4: Run** `cargo test` — Expected: PASS.
- [ ] **Step 5: Commit** `git commit -m "Runner: follow-up runs resume the kept session with the owner's message"`.

### Task 4: Quick turn

**Files:**
- Modify: `src/playbook.rs:28-76` (`TicketFiles::quick_result`), new `quick_plan`
- Modify: `src/runner.rs:1054-1090` (`tick`), new `run_quick` after `run_ticket`, `:3284-3291` (`left_working` → reads `stays`), `:744-797` (`Inner.stays`), `:1216-1286` (`resume`: a cut quick turn)
- Modify: `src/http.rs:1220-1227` (`ticket_runs`: also true while `status.is_active(id)`)
- Test: `src/playbook.rs` tests, `tests/runner.rs`

**Interfaces:**
- Consumes: `follow_up_plan`'s pieces, `Resumed` (Task 3); `TicketState.quick`, `RunnerStatus::set_notice` (Task 1).
- Produces:
  - `TicketFiles::quick_result(&self) -> String` = `"{dir}/quick-result.json"`.
  - `pub fn quick_plan(sel: &Selection, t: &Ticket, default_max_secs: Option<u64>, started: String, session: &KeptSession, first: &str) -> SavedPlan` — one step `QUICK_TURN`, phase `Agent`, `claude: true`, `verdict: false`, `claude_argv(&f.quick_result(), …, hooks = false)` with first line `{FOLLOW_UP_LEAD}{first}` and `--resume`; `hooks: false`; `attempts: 0`.
  - `Inner.stays: Mutex<HashMap<String, Status>>`: the status a run keeps its ticket in (absent: `Working`). `left_working(id)` becomes "the ticket is gone or not in its `stays` status".
  - `Runner::run_quick(&self, id: &str)` (private), spawned by `tick` for tickets with `start == Some(Quick)`, not running, a slot free and their context not paused.
  - Texts: notice and runner note `runner: quick turn: files changed; a follow-up run would check and push them`; `runner: quick turn cut by a restart`; owner comment `message to the agent, not read before the quick turn was cut by a restart: <text>`; `runner: quick turn: could not continue the agent's session` plus owner comment `message to the agent, not read: <text>`.

`run_quick` order: read the ticket (status `s0`; `working`/`needs_you`/`done` → clear `start`, leave the queue, return) → settings, playbooks, `quick_plan` from the first queued message → `stays[id] = s0`, `set_notice(id, None)`, `show_step` → `exec_start` → `keep: quick = Some(QuickTurn{job, text}), start = None`, pop the message → `end_exec` (no record is saved: `end_exec` itself saves none; a usage-limit hit ends the turn with a runner note) → `git -C <worktree> status --porcelain` via `exec_retried`; non-empty → note and `set_notice` → clear `quick`, `stays`, `clear_step`. Never `finish`, never a status write.

- [ ] **Step 1: Write the failing tests:**
  - `playbook`: `a_quick_plan_is_one_resumed_step_without_hooks` (one step `quick turn`; no `--settings` in argv; `argv[4] == f.quick_result()`; ends `["--resume","s-1"]`).
  - `tests/runner.rs` (ticket `in_review`, session `s-1`, `start = Quick`, queue `["why X?"]`):
    - `a_quick_turn_keeps_the_status`: tick → one job with `--resume`; ticket stays `in_review` and its history has no status line; `start`/`quick` cleared; `git status` exec answers empty → no notice.
    - `a_quick_turn_that_changed_files_says_so`: `git status` stdout ` M src/x.rs` → runner note present, `status.chats()` notice is `files changed; a follow-up run would check and push them`.
    - `a_quick_turn_takes_a_slot`: `max_concurrent = 1`, a second ticket queued → the queued ticket starts only after the turn ends.
    - `a_quick_turn_cut_by_a_restart_keeps_an_unread_message`: state with `quick = Some({job:"j-q", text:"why X?"})`, job output empty → after `resume`: owner comment `message to the agent, not read before the quick turn was cut by a restart: why X?`, runner note `runner: quick turn cut by a restart`, one `job_cancel` for `j-q`, `quick == None`. With output `replay(...)` → no owner comment.
    - `moving_the_ticket_during_a_quick_turn_cancels_it`: while the job runs set the ticket `done` → one `job_cancel`, ticket `done`, no runner status line.
    - `a_quick_turn_whose_session_is_gone_keeps_the_message`.
- [ ] **Step 2: Run** `cargo test --lib playbook::quick && cargo test --test runner quick_turn` — Expected: FAIL.
- [ ] **Step 3: Implement** as above.
- [ ] **Step 4: Run** `cargo test` — Expected: PASS.
- [ ] **Step 5: Commit** `git commit -m "Runner: quick turns resume the agent without touching the ticket's status"`.

### Task 5: Message routing by ticket state; HTTP and MCP

**Files:**
- Modify: `src/inbox.rs:144-176` (`MessageError`, `Sent`), `src/runner.rs:1387-1467` (`message`, `deliver`), `:3597-3643` (`start_with`, `:3616-3620`), `src/runner_state.rs:340-341` (`Messenger`)
- Modify: `src/http.rs:766-834` (`message_agent`, body), `src/mcp.rs:125-128` (new `MessageParams`), `:580-609`
- Test: `tests/runner.rs` (`// ---- Typing to the running agent ----`, `:6649`), `tests/api.rs:823-1010`, `tests/mcp.rs`

**Interfaces:**
- Consumes: Tasks 1-4.
- Produces:
  - `#[derive(Serialize, Debug, Clone, Copy, PartialEq, Eq)] #[serde(rename_all = "snake_case")] pub enum Sent { Sent, Queued, Started }` (`src/inbox.rs`).
  - `pub struct Message { pub text: String, pub mode: Mode, pub agent: Option<String> }` (`src/runner_state.rs`); `MessageFuture` outputs `Result<Sent, MessageError>`; `Messenger = Arc<dyn Fn(String, Message) -> MessageFuture + Send + Sync>`.
  - `Runner::message(&self, id: &str, m: Message) -> Result<Sent, MessageError>`.
  - `MessageError`: drop `Starting`, `Finished`; add `NoSession` (`no agent has worked on this ticket yet; queue it`), `Done` (`the ticket is done; its worktree is gone`), `BadAgent` (`the sub-agent id is not valid`). Agent ids: `^[A-Za-z0-9_-]{1,64}$`.
  - HTTP body `MessageBody { text: String, #[serde(default)] mode: Mode, #[serde(default)] agent: Option<String> }`; 202 `{"status": "<sent|queued|started>"}`; `Empty | TooLong | BadAgent` → 400; `Store` → 500 logged; others 409.
  - MCP `MessageParams { id, text, #[serde(default)] mode: Option<Mode>, #[serde(default)] agent: Option<String> }`, result `{"status": …}`; description: `Send a message to the agent of a ticket at any time before done: into the running Claude step, queued for the next one, or (when none runs) as a follow-up run (mode "follow_up", default) or a quick turn (mode "quick"). agent: a sub-agent's id, relayed by the main agent. 1 to 4000 characters. Returns {"status":"sent"|"queued"|"started"}, or why not.`

Routing in `deliver`, under `routing` (Decision 7): validate (`Empty`, `TooLong`, `BadAgent`) → an inbox in the map: `admit` ok → append (relay wording if `agent`) → `Sent`; not admitted → enqueue → `Queued` → else read the ticket: `working` → enqueue → `Queued`; `needs_you` → `NeedsYou`; `done` → `Done`; `queued` (any session; owner ruling 2026-11-25) or other with `start` set → enqueue → `Queued`; no kept session → `NoSession`; `mode` `follow_up` → enqueue, `start = FollowUp`, guarded move to `queued` (from the read status; a `queued` ticket is not moved) with the history line → `Started`; `quick` → enqueue, `start = Quick`, spawn a `tick` → `Started`.

- [ ] **Step 1: Write the failing tests** (one per row of spec §2, `tests/runner.rs`):
  - keep `a_message_mid_turn_ends_the_step_after_one_result` (now `Ok(Sent::Sent)`);
  - `a_message_before_the_prompt_is_replayed_is_queued` (replaces `…_refused_as_starting`, `:6812`): `Ok(Sent::Queued)`, no append until `replay(p)`, then exactly one;
  - `a_message_after_the_end_decision_is_queued_for_what_comes_next` (replaces `:6773`): `Ok(Sent::Queued)`, no `kept (the agent had just finished)` comment; the run ends `queued` for a follow-up;
  - `a_message_during_a_non_agent_step_is_queued` (ticket at `prepare`);
  - `a_message_while_needs_you_points_to_the_answer_box` (`Err(NeedsYou)`);
  - `a_message_to_a_queued_ticket_waits_for_its_run` (ticket `queued`, with and without a kept session: `Ok(Sent::Queued)`, status stays `queued`, `start` stays `None`; when the run's first Claude step replays its prompt, the message is appended);
  - `a_message_to_an_in_review_ticket_starts_a_follow_up` (`Ok(Started)`, ticket `queued`, history line, `start == FollowUp`) and `…_with_mode_quick_starts_a_quick_turn` (status unchanged);
  - `a_message_to_a_ticket_no_agent_worked_on_is_refused` (`Err(NoSession)`, text exact); `a_message_to_a_done_ticket_is_refused` (`Err(Done)`, text exact);
  - `a_second_message_joins_the_pending_follow_up`;
  - `a_bad_agent_id_is_refused` (`"a b"`, 65 chars → `Err(BadAgent)`);
  - `tests/api.rs`: update `fake_messenger` (`:823`) to the new signature; `message_route_answers_the_status` (each `Sent` → its string, 202); `message_route_refuses_with_409_and_the_reason` (adds `NoSession`, `Done` texts); `message_route_refuses_bad_input` (empty, 4001 chars, bad agent → 400; `mode: "loud"` → a 4xx); `message_route_passes_mode_and_agent` (the fake sees `Mode::Quick` and `Some("a6f2fde616f365df0")`).
  - `tests/mcp.rs`: `mcp_message_agent_passes_mode_and_agent`.
- [ ] **Step 2: Run** `cargo test --test runner message && cargo test --test api message_route && cargo test --test mcp` — Expected: FAIL.
- [ ] **Step 3: Implement** as above; `start_with` builds the messenger from `Message`.
- [ ] **Step 4: Run** `cargo test` — Expected: PASS.
- [ ] **Step 5: Commit** `git commit -m "Messages: route by the ticket's state; follow-up and quick-turn modes in the API and MCP"`.

### Task 6: Sub-agent ids and the relay

**Files:**
- Modify: `src/live.rs:50-112` (`Event`), `:354-476` (`parse_line`), tests
- Modify: `src/inbox.rs` (`relay_text`, `InboxScan` forwards and sub-agents, `Inbox` relays and `close`), `src/runner.rs:2303-2323` (`close_inbox`), `flush_queue`, `deliver`
- Test: `src/live.rs` tests, `src/inbox.rs` tests, `tests/runner.rs`

**Interfaces:**
- Produces:
  - `Event::ToolResult` gains `#[serde(default, skip_serializing_if = "Option::is_none")] agent_id: Option<String>`: from a result whose text holds `agentId: <id>` (`[A-Za-z0-9_-]{1,64}`; the exact text is confirmed in Step 1).
  - `Event::Tool` gains `#[serde(default, skip_serializing_if = "Option::is_none")] to: Option<String>`: `input.to` (cleaned, 200 chars) of a `SendMessage` call.
  - `pub fn relay_text(name: &str, id: &str, text: &str) -> String` (the Global Constraints wording; `"` in `name` becomes `'`) and `pub fn parse_relay(s: &str) -> Option<(String, String, String)>` in `src/live.rs` (re-exported by `inbox`).
  - `InboxScan::forwarded(&self) -> &BTreeSet<String>`, `InboxScan::subagents(&self) -> Vec<(String, String)>` (id, name; `Agent`/`Task` description paired through the result's `for`).
  - `Inbox::close` returns `Closed { unread: u32, texts: Vec<String>, unforwarded: Vec<(String, String)> }` (agent id, text): relays read but never forwarded.
  - Owner comment: `message to sub-agent <name>, not forwarded before the step ended: <text>`.

- [ ] **Step 1: Confirm the agent id text on claude 2.1.331.** Pick a ready sandbox (`timeout -k 5 60 openshell sandbox list`), then:

```bash
S=<sandbox>; D=$(mktemp -d)
timeout -k 5 300 openshell sandbox exec -n "$S" -- sh -c 'cd /tmp && claude -p "Use the Agent tool once, description \"probe\", prompt \"reply pong\". Then stop." --dangerously-skip-permissions --output-format stream-json --verbose' > "$D/probe.jsonl"
grep -o '"tool_use_id"[^}]*' "$D/probe.jsonl" | grep -o 'agentId[^"\\]*' ; rm -rf "$D"
```
Expected: one line like `agentId: a6f2fde616f365df0 (for resuming …)`. Put that exact result text in the test fixture below; if the field reads differently, change the pattern and say so in the commit.
- [ ] **Step 2: Write the failing tests:**
  - `live`: `an_agent_result_carries_the_sub_agent_id` (fixture from Step 1 → `agent_id == Some("a6f2fde616f365df0")`); `a_result_without_an_agent_id_has_none` (serialized without the key); `a_send_message_call_carries_its_target`; `relay_text_round_trips_through_parse_relay` (for text with `"`, `\n` and `). Forward`).
  - `inbox`: `a_relay_read_but_not_forwarded_is_named_at_close`; `a_send_message_to_the_id_marks_it_forwarded`; `subagents_pair_description_and_id`.
  - `tests/runner.rs`: `a_message_to_a_sub_agent_is_relayed_through_main` (append's line content is `relay_text("find auth","a6f2…","use the cookie")`); `an_unforwarded_relay_becomes_a_comment_at_step_end`; `a_queued_relay_keeps_its_target` (flushed with the relay wording); `the_sub_agent_names_seen_are_kept` (`TicketState.agents["a6f2…"] == "find auth"`).
- [ ] **Step 3: Run** `cargo test --lib live:: inbox:: && cargo test --test runner relay` — Expected: FAIL.
- [ ] **Step 4: Implement.** `deliver` and `flush_queue` look the name up in `TicketState.agents` (else `sub-agent`); `close_inbox` writes the unforwarded comments and merges `scan.subagents()` into `TicketState.agents` (newest 50 kept). Update every `Event::Tool {…}` / `Event::ToolResult {…}` literal.
- [ ] **Step 5: Run** `cargo test` — Expected: PASS.
- [ ] **Step 6: Commit** `git commit -m "Messages to a sub-agent: relayed by main, forwarded or kept as a comment"`.

### Task 7: Live events for the transcript

**Files:**
- Modify: `src/live.rs:12` (`SUMMARY_CHARS`), `:199-219` (`summarize`), `:50-112`, `:398-467`, tests; `src/runner_state.rs:386-404` (`StepProgress.first_line`); `src/runner.rs:2061-2090` (`show_step`); `src/http.rs:1191-1200` (`step_event`); every `Event::Step {…}` literal (`src/follow.rs`, `src/http.rs`, `src/tui/agents.rs`, `src/tui/client.rs`, `src/tui/follow.rs`, `src/tui/state.rs`, `src/tui/actions/tests.rs`, `src/tui/view/live.rs`, `tests/tui_client.rs`); `web/src/lib/types.ts:94-103`
- Test: `src/live.rs` tests, `tests/runner.rs`, `tests/api.rs`

**Interfaces:**
- Produces:
  - `#[derive(Default, Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)] #[serde(rename_all = "snake_case")] pub enum FirstLine { #[default] Prompt, Owner }`; `Event::Step` gains `#[serde(default)] first_line: FirstLine`; `StepProgress.first_line` the same. `Owner` for a `FOLLOW_UP`/`QUICK_TURN` step and for a step resumed with an answer.
  - `Event::User` gains `#[serde(default, skip_serializing_if = …)] at: Option<String>` (the replay's `timestamp`, cleaned, at most 40 chars) and `to: Option<RelayTo>` (`pub struct RelayTo { pub agent: String, pub name: String }`); its `text` is `owner_text(raw)`: the follow-up lead and the `\n\nWhen finished, write …` suffix stripped, a relay reduced to its text with `to` set.
  - `Event::End` gains `#[serde(default, skip_serializing_if = …)] duration_ms: Option<u64>`.
  - `SUMMARY_CHARS = 1000`; `summarize` keeps every line of the picked value, joined with ` ↵ `.
  - Web `types.ts`: the same optional fields; `first_line: 'prompt' | 'owner'` on `step`.

- [ ] **Step 1: Write the failing tests:** `a_follow_up_first_line_is_shown_as_the_owners_text`; `a_relay_replay_names_its_sub_agent`; `a_replay_keeps_its_time`; `the_result_carries_its_duration`; `a_long_command_is_kept_whole_up_to_1000_characters` (replaces `a_summary_is_cut_to_200_characters`; a 3-line command → `a ↵ b ↵ c`); `events_serialize_with_the_spec_field_names` gains `"first_line":"prompt"`. `tests/runner.rs`: `a_follow_up_step_is_shown_with_its_first_line_as_the_owners` (`status.step_of(&id).first_line == FirstLine::Owner`). `tests/api.rs`: the live `step` event has `first_line`.
- [ ] **Step 2: Run** `cargo test --lib live:: && cargo test --test runner first_line` — Expected: FAIL.
- [ ] **Step 3: Implement**; `show_step` gains `first_line: FirstLine` (its four callers: `:1670`, `:2036`, `:2441`, `:2786`).
- [ ] **Step 4: Run** `cargo test && pnpm --dir web check` — Expected: PASS.
- [ ] **Step 5: Commit** `git commit -m "Live: first line, relay targets, times and longer tool summaries in events"`.

### Task 8: TUI agents model and the markdown subset

**Files:**
- Create: `src/tui/markdown.rs` (`pub mod markdown;` in `src/tui/mod.rs`)
- Modify: `src/tui/agents.rs` (whole), `src/tui/follow.rs:126-159` (`Agent` as well as `Task`), `src/tui/view/details.rs:144-160`, `src/tui/actions.rs:544-548`
- Test: `src/tui/markdown.rs`, `src/tui/agents.rs` tests

**Interfaces:**
- Produces:
  - `pub enum Inline { Text(String), Bold(String), Code(String) }`; `pub enum Block { Para(Vec<Inline>), Heading(u8, Vec<Inline>), Bullet(usize, Vec<Inline>), Numbered(String, Vec<Inline>), Code(Vec<String>) }`; `pub fn blocks(text: &str) -> Vec<Block>`. Rules: `#`–`######` + space heading; `-`/`*`/`+` + space bullet, indent = leading spaces / 2; `<digits>. ` numbered; a line starting ` ``` ` opens a code block until the next such line (an unclosed block runs to the end); blank lines end paragraphs; inline `**x**` bold and `` `x` `` code; unmatched markers stay text.
  - `AgentKey::{Main, SubAgent(String)}` (tool call id); `AgentState` gains `Failed`; `AgentView { key, label, state, agent_id: Option<String>, tool_calls: usize, took: Option<Duration> }` (`started`/`cost_usd` go if unused).
  - `Agents::apply_at(&mut self, e: &Event, now: Instant)` (`apply` calls it with `Instant::now()`): a `Step` no longer clears the events (main's state resets to working; `FEED_EVENTS_MAX = 5000` oldest dropped); sub-agents start on a `Tool` named `Agent` or `Task` with no parent; label = its summary, else `sub-agent N`; a result ends it (`ok == false` → `Failed`) and gives its `agent_id`; main `Failed` on an `End` whose outcome is not `success`.
  - `pub fn took(d: Duration) -> String`: `38s`, `2m14s`.

- [ ] **Step 1: Write the failing tests:** markdown: `headings_bullets_and_numbers`, `bold_and_inline_code_inside_a_line`, `a_fenced_block_keeps_its_lines_verbatim`, `an_unclosed_fence_runs_to_the_end`, `unmatched_markers_stay_text`. agents: `an_agent_tool_starts_a_sub_agent_named_by_its_description` (replaces `task_tool_starts_helper_and_result_ends_it`; `Agent` and `Task` both), `a_sub_agent_result_gives_its_agent_id`, `a_failed_result_marks_the_sub_agent_failed`, `steps_keep_the_earlier_events`, `times_run_from_first_to_last_event` (instants 0 s and 134 s → `took` `2m14s`), `a_message_after_the_end_makes_the_main_agent_work_again` (kept).
- [ ] **Step 2: Run** `cargo test --lib tui::markdown tui::agents` — Expected: FAIL.
- [ ] **Step 3: Implement.** Details: `main + {n} sub-agents`.
- [ ] **Step 4: Run** `cargo test` — Expected: PASS.
- [ ] **Step 5: Commit** `git commit -m "TUI: sub-agent model with ids and times; a small markdown parser"`.

### Task 9: TUI live part: header, agents list, transcript

**Files:**
- Modify: `src/tui/view/live.rs` (whole: `draw` `:18-107`, `live_title` `:109-141`, `build` `:284-489`), `src/tui/view.rs:93` (`frame`: a right-aligned title), `src/tui/state.rs:58-128` (`App`), `:177-205` (`apply`), `src/tui/run.rs:59-82` (`want_streams`), `src/tui/theme.rs` (`SHADE`, `CODE`)
- Test: `src/tui/view/tests.rs`, `src/tui/run.rs` tests

**Interfaces:**
- Consumes: `Agents`, `blocks` (Task 8); events of Tasks 6-7; `chat` in the runner value (Task 1).
- Produces:
  - `pub fn feed_lines(agents: &Agents, key: &AgentKey, v: &FeedView) -> Vec<Line<'static>>`, `pub struct FeedView<'a> { width: usize, open: &'a BTreeSet<u64>, cursor: Option<u64>, now: Instant, sent: &'a [SentMsg], queued: &'a [Value] }`; blocks keyed by `seq` (tools and the prompt row, so `{`/`}` and `enter` reach both).
  - `pub struct SentMsg { pub text: String, pub at: OffsetDateTime, pub to: Option<RelayTo> }`; `App` gains `sent: BTreeMap<String, Vec<SentMsg>>` (dropped once a `User` event with the same text arrives), `live_focus: LiveFocus { Transcript, List }`, `agent_cursor: usize`.
  - Constants: `LIST_MIN_WIDTH: u16 = 60`, `LIST_WIDTH: u16 = 20`.
  - Drawing (spec §1): header left `{glyph} {id} {title}`, right `{step} {i}/{n} · try {a} · {usd}`; list rows `{◐|✓|✕} main {took}`, sub-agents indented 2, the selected one on `SELECTION`, last two rows `sub-agents run inside main` and `j/k agent · enter` (faint); step separator `── {name} · try {a} ──`; prompt (first `User` after a `first_line: prompt` step) `▸ step prompt (N lines)`, open: all lines faint; tool `⏺ {tool}({summary})` wrapped (`theme::wrap`), body `  ⎿ ` 3 lines then `    … +N lines` (`open`: all of `head`); diffs and todos as today; a sub-agent call: running → its own tool calls as `  │ ⏺ …` (newest `◐`), done → `⏺ Agent({name})` and `  ⎿ {answer first line} · {n} tool calls · {took}`; text through `blocks` (bold `theme::bold`, code `theme::CODE`, bullets `• `, headings bright bold, fenced lines indented 2 in `CODE`); owner rows `> {text}` (relay: `> to {name}: {text}`) on `SHADE`, then `  you · {HH:MM} · {status}` faint, status `read` / `read by main` / `forwarded` / `not forwarded` (an `End` after it with no `forwarded`) / `sent` (from `App.sent`) / `queued` (from `chat.queued`); end `✓ step passed · {t} turns · {took(duration_ms)} · {usd}` or `✕ {outcome} · …`; the quick turn notice from `chat.notice` last, faint.
  - `want_streams` also streams a ticket that has a runner entry (a quick turn on an `in_review` ticket).

- [ ] **Step 1: Write the failing tests** (render to text and colours as the existing view tests do):
  - `the_prompt_folds_and_is_never_drawn_as_yours` (`first_line: prompt` → `▸ step prompt (23 lines)`, no `>` row; with its seq in `open` → its lines shown faint);
  - `an_owner_first_line_is_drawn_as_yours` (`first_line: owner` → `> fix the typo` on `SHADE`);
  - `a_long_command_wraps_and_is_not_cut` (900-char command at width 40: every char present);
  - `tool_output_shows_3_lines_then_more_in_the_block` (`    … +22 lines` directly under the third line);
  - `markdown_is_drawn` (bold span bold, `` `x` `` in `CODE`, `• item`, fenced line indented);
  - `a_running_sub_agent_shows_its_calls_under_a_rule` and `a_done_sub_agent_folds_to_one_line` (`2 tool calls · 38s`);
  - `message_statuses_follow_the_events` (sent → read; relay read by main → forwarded; `End` without the forward → `not forwarded`; a queued entry → `queued`);
  - `the_agents_list_is_on_the_left_when_wide_and_hidden_when_narrow` (width 100: `main` in column 1-20; width 59: no list, tabs as today);
  - `the_end_of_a_step_says_passed_with_turns_time_and_cost`;
  - `run.rs`: `a_ticket_with_a_runner_entry_gets_a_stream`.
- [ ] **Step 2: Run** `cargo test --lib tui::` — Expected: FAIL.
- [ ] **Step 3: Implement** as above; `Msg::Live` clears `live_open`/`live_cursor` only when the followed ticket changes (events now outlive steps).
- [ ] **Step 4: Run** `cargo test` — Expected: PASS. Check by eye: `just serve`, `millhouse tui`, a running ticket with a sub-agent, zoomed and at 59 columns.
- [ ] **Step 5: Commit** `git commit -m "TUI: the live part as a transcript with the agents on the left"`.

### Task 10: TUI input line, keys and client

**Files:**
- Modify: `src/tui/client.rs:396-418` (`message`), `src/tui/actions.rs:31-66` (`ApiLike`), `:101-105` (`MessageBox`), `:422-474` (keys, `Action::Message`), `src/tui/actions/overlays.rs:52-75`, `src/tui/input.rs:79-174` (`KEYS`, `h`/`l`/`j`/`k` in the zoomed live part), `src/tui/view/overlay.rs:33`, `:108` (`draw_message` → drawn in the live part), `src/tui/view/live.rs` (`draw_input`), `src/tui/view.rs:207-214` (`agent_runs` → `input_hint`), `src/tui/run.rs:744`
- Test: `src/tui/view/tests.rs`, `src/tui/actions/tests.rs`, `src/tui/input/tests.rs`, `tests/tui_client.rs`

**Interfaces:**
- Consumes: the route (Task 5), `Agents` (Task 8), the live part (Task 9).
- Produces:
  - `Api::message(&self, id: &str, text: &str, mode: Mode, agent: Option<&str>) -> Result<Sent, ApiErr>` (body `{text, mode, agent?}`); `ApiLike::message` the same.
  - `pub enum Hint { Send(String), Choose(Mode), Answer, Refused(String) }` and `pub fn input_hint(app: &App, id: &str, mode: Mode, target: Option<&AgentView>) -> Hint`: `done` → `Refused("the ticket is done; its worktree is gone")`; `needs_you` → `Answer`; `working` + Claude step with a job → `Send("> type to the agent")` or `Send("> to {label} (via main)")`; other `working` → `Send("> queued: goes in after \"{step}\"")`; a pending `start` → `Send("> queued: goes in after the follow-up starts")`; status `queued` → `Send("> queued: goes in when the run starts")`; no kept session → `Refused("no agent has worked on this ticket yet; queue it")`; else `Choose(mode)` drawn `> follow-up run (tab: quick turn)` / `> quick turn (tab: follow-up run)`. A target is offered only when its `agent_id` is known.
  - `MessageBox` gains `mode: Mode`, `target: Option<String>` (agent id), `label: Option<String>`.
  - Keys: `i` focuses the input line whenever the live part is visible (`Answer` → the answer box, `Refused` → flash the reason); in it `tab` switches `mode` when `Choose`, `alt-enter` = `shift-enter`; zoomed live `h`/`l` set `live_focus`; with `List` focused `j`/`k` move `agent_cursor`, `enter` sets `app.agent` (and the input's target). Flashes: `message sent`, `message queued`, `follow-up run started`, `quick turn started`. `KEYS` replaces the `i` line with `("i", "type to the agent (live part): enter sends, tab follow-up / quick turn")` and adds `("h / l", "in the zoomed live part: agents list / transcript")`.

- [ ] **Step 1: Write the failing tests:** view: `input_hint_follows_the_ticket_state` (one assert per §2 row, exact strings above); `the_input_line_is_always_drawn_at_the_bottom_of_the_live_part`; `a_sub_agent_without_an_id_is_not_offered_as_a_target`. actions: `i_focuses_the_input_and_enter_sends` (fake logs `message T-1 hi follow_up -`, flash `message sent`); `tab_switches_to_a_quick_turn` (logs `… quick -`); `i_while_needs_you_opens_the_answer_box`; `i_on_a_done_ticket_flashes_the_reason`; `h_l_and_j_k_pick_a_sub_agent_in_the_zoomed_live_part` (then send logs the agent id); `alt_enter_adds_a_line`. input: `KEYS` texts. `tests/tui_client.rs`: `message_posts_mode_and_agent_and_reads_the_status` (`{"status":"queued"}` → `Sent::Queued`).
- [ ] **Step 2: Run** `cargo test --lib tui:: && cargo test --test tui_client` — Expected: FAIL.
- [ ] **Step 3: Implement**; remove `agent_runs` if unused.
- [ ] **Step 4: Run** `cargo test` — Expected: PASS.
- [ ] **Step 5: Commit** `git commit -m "TUI: an input line that says what a message does, with follow-up and quick turn"`.

### Task 11: Web live part

**Files:**
- Create: `web/src/lib/markdown.ts`, `web/src/lib/markdown.test.ts`
- Modify: `web/src/lib/live.ts:47-82` (`canMessage` → `inputHint`, `applyEvent`), `:173-210` (`Composer`, `submitDraft`), `web/src/lib/Live.svelte` (whole; `following` at `:8`), `web/src/lib/api.ts:57` (`messageAgent`), `web/src/lib/types.ts` (`RunnerStatus.chat`), `web/src/lib/TicketDrawer.svelte:414`, `web/src/App.svelte:57-58` (runner polling)
- Test: `web/src/lib/live.test.ts`, `web/src/lib/markdown.test.ts`

**Interfaces:**
- Consumes: Tasks 1, 5, 6, 7 fields.
- Produces:
  - `markdown.ts`: `blocks(text: string): Block[]` with the same types and rules as `src/tui/markdown.rs` (`{kind:'para'|'heading'|'bullet'|'numbered'|'code', …}`); rendered with Svelte elements, never `{@html}`.
  - `live.ts`: `applyEvent` keeps rows across steps (a `step` event adds a separator row `{kind:'step'}`; `MAX_ROWS` still bounds); `agentsOf(state: LiveState, now: number): AgentItem[]` (`{key, label, state:'working'|'done'|'failed', agentId?, tookMs}`); `inputHint(status: Status, step: StepEvent | null, chat: Chat | null, mode: Mode, target: AgentItem | null): { kind: 'send' | 'choose' | 'answer' | 'refused'; text: string }` with the TUI's exact texts; `messageStatus(row, rows, sent, queued)` → `'queued'|'sent'|'read'|'read by main'|'forwarded'|'not forwarded'`.
  - `messageAgent(id, text, mode?: Mode, agent?: string) => post<{ status: 'sent' | 'queued' | 'started' }>`; `submitDraft`'s `send` takes `(id, text, mode, agent)`.
  - `Live.svelte` props `{ id, status, chat, active }` (`active`: the runner has an entry for the ticket); follows while `working`, `needs_you` or `active`. Layout: header, agents column of buttons (hidden under 60 `ch` via a container query), transcript (spec §1 rows), the input always shown with the hint as its placeholder or reason, and a "follow-up run / quick turn" radio pair shown only for `choose`. `App.svelte` polls the runner status also while a drawer is open.

- [ ] **Step 1: Write the failing tests:** markdown: the five cases of Task 8 with the same inputs and expected blocks. live: `inputHint follows the ticket state` (every §2 row, exact strings); `steps keep earlier rows behind a separator`; `the prompt row is folded only for first_line prompt`; `agentsOf names sub-agents by description and gives their id`; `message statuses: sent, read, read by main, forwarded, not forwarded, queued`; `submitDraft sends mode and agent`.
- [ ] **Step 2: Run** `pnpm --dir web test` — Expected: FAIL.
- [ ] **Step 3: Implement** as above.
- [ ] **Step 4: Run** `pnpm --dir web test && pnpm --dir web check` — Expected: PASS. Check by eye with `just serve` on a running ticket and an `in_review` one (follow-up / quick switch shown).
- [ ] **Step 5: Commit** `git commit -m "Web: the live part as a transcript with agents on the left and an input that says what it does"`.

### Task 12: Rename "helper" to "sub-agent"; README

**Files:**
- Modify: `src/tui/follow.rs:126-159`, `:345` (test name), `src/tui/view/tests.rs:203` (`helper_tab_done_has_green_check` → `sub_agent_tab_done_has_green_check`), `src/tui/actions/tests.rs:801` (`live_split_names_the_helper_agent` → `…_sub_agent`), `web/src/lib/live.ts:13`, `web/src/lib/live.test.ts:48`, `src/live.rs:998` (`a_subagent_event_carries_its_parent` → `a_sub_agent_event_carries_its_parent`), `README.md:99-105` (Type to the agent), `:138-144` (Live), `:223-226` (TUI parts and keys)
- Test: the renamed tests

- [ ] **Step 1: Check** `grep -rni 'helper\|subagent' src web/src README.md | grep -v 'helper_ok\|headersHelper\|helper not found\|text_helpers'` — Expected after the change: no line.
- [ ] **Step 2: Rename** the code words, comments and test names above (no behaviour change).
- [ ] **Step 3: Rewrite the README parts.** "Type to the agent": what a message does in each state (the §2 table, short), follow-up run and quick turn (a quick turn never pushes; it says when files changed), the queue (kept across restarts; a run that blocks keeps it), messages to a sub-agent (relayed by main; `not forwarded` becomes a comment), the route body and answers, MCP `mode` and `agent`. "Live": the transcript layout, agents on the left (hidden under 60 columns), folded prompt, markdown subset, times measured by the viewer (Decision 10). TUI keys: `i`, `tab`, `h`/`l`, `{`/`}`, `enter`.
- [ ] **Step 4: Run** `just check` — Expected: PASS.
- [ ] **Step 5: Commit** `git commit -m "Rename helper to sub-agent; README for messages any time and the new live view"`.

---

## Self-review

- **Spec coverage.** §1 live part: Tasks 8-9 (TUI), 11 (web); header, list (60-column fallback), separators, folded prompt, tool wrap and `… +N lines`, sub-agent call fold, markdown, owner rows with status, end line, input line, zoomed keys: Tasks 9-11. §2 table rows: routing Task 5, wording Tasks 10-11, each row tested in both. Follow-up: Task 3 (plan per §5, history line Task 2). Quick turn: Task 4 (status kept, slot, pause, lock via `running`, restart, files-changed notice). Queue: Task 2 (state file, order, flush after replay, end → follow-up, block → waits). No message lost: Tasks 2, 4, 5, 6 comments. §3 relay: Task 6 (wording, statuses, `not forwarded` comment, finished sub-agent via forward, only known ids offered: Task 10). §4 rename: Task 12. §5 session id: Task 1; `first_line`: Task 7; API/MCP: Task 5. Spec test list: §2 rows (Task 5), queue restart (Task 2), follow-up pass and block (Task 3), quick turn status and restart (Task 4), session kept after end and restart (Task 1), relay statuses incl. `not forwarded` (Tasks 6, 9, 11), prompt folded (Tasks 9, 11), markdown (Tasks 8, 11), narrow fallback (Task 9).
- **Type consistency.** `TicketState`, `KeptSession`, `Queued`, `Mode`, `Chat`, `QuickTurn` (Task 1) are what Tasks 2-5 and 10-11 use; `Resumed`, `FOLLOW_UP`, `QUICK_TURN`, `FOLLOW_UP_LEAD` (Task 3) are used by Tasks 4 and 7; `Sent`, `Message` (Task 5) by Tasks 10-11; `relay_text`/`parse_relay`, `agent_id`, `to` (Task 6) by Tasks 7-11; `FirstLine`, `RelayTo` (Task 7) by Tasks 9-11; `Agents::apply_at`, `AgentKey::SubAgent`, `blocks` (Task 8) by Tasks 9-10.
- **Review Focus.** Each of the five lines names its test in its task.
- **Proportion.** Code appears only for the probe command; the rest is signatures, exact texts and test assertions.
