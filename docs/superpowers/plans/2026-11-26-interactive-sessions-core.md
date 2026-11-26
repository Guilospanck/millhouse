# Interactive Sessions (core) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Each ticket's Claude work runs as one interactive `claude` in a tmux session inside the sandbox, driven step by step through reporter tools and hooks, with the headless inbox path removed.

**Architecture:** A stdlib-only Python script installed by `prepare` (`/sandbox/.millhouse/mh.py`) is the reporter MCP server, the four hooks and the body of the `/next` command; it reads and writes small control files and appends to `/sandbox/tickets/<id>/events.jsonl`. The server gives a step by writing `next.json` and either letting the `Stop` hook hand it over or typing `/next` into an idle, unsteered pane; it follows the event file with one long-running `tail -F` osh job per ticket and judges steps from the reports. History, cost and usage limits come from Claude's own session file, read in slices through `mh.py slice`.

**Tech Stack:** Rust 2024 (tokio, axum, ratatui, serde), osh MCP for every sandbox call, tmux 3.5a and Claude Code 2.1.332 in the sandbox, Python 3.13 in the sandbox (stdlib only), Svelte + Vitest for the web page.

**Spec:** `docs/superpowers/specs/2026-11-26-interactive-sessions-design.md` (sections 1-5, 8-11 and the interim part of 6). Out of scope: the embedded vt100 pane and focus levels (§6), the xterm.js terminal (§7), the osh agent-setup sync (§9b).

## Global Constraints

Pre-flight rulings applied 2026-11-26; record: .superpowers/sdd/2026-11-26-interactive-sessions-core/preflight.md

Copied from the spec:
- One interactive `claude` per ticket, in tmux session `<ticket-id>` inside the project's sandbox; never two Claude processes on one session. The `L` split, which starts a second Claude, is removed.
- The session starts after `prepare`, when the ticket's first Claude step is reached, with `--session-id <uuid>` chosen by millhouse, `--dangerously-skip-permissions`, `--settings <hooks settings>`, `--mcp-config <reporter>`. When it is gone and needed (a step to give, a client attaching), it is restarted with `claude --resume <uuid>` and the same flags.
- tmux option `window-size latest`.
- The session lives while the ticket is working, needs_you or in_review. It is killed by cleanup when the ticket is done.
- `prepare`, plain shell (`run`) steps and cleanup stay osh exec commands. Agent, instruction, skill and follow-up steps become prompts to the one session, each naming its step ID. Retries (`agent (try N)`, `on_roadblock`) are prompts to the same session.
- Reporter tools: `step_done(step, result: pass|fail, summary, pr_url?)`, `ask_owner(step, question)`, `step_stuck(step, reason)`. They validate before writing and return the error to the agent (e.g. "`pass` on the agent step needs `pr_url`").
- Event file `/sandbox/tickets/<id>/events.jsonl`: append-only, one JSON object per line. The server re-validates every line; a bad line becomes a ticket comment, never a crash. The read offset is persisted in runner state.
- `Stop` hook answers follow spec §4's table exactly (steering → allow; reported and next prompt waiting → block with it; reported, no prompt → allow; ask_owner pending → allow; not reported → block once with "Report step N with step_done, ask_owner or step_stuck"). The loop guard is `mh.py`'s own `nudged` file (one nudge per step ID). If Task 1 (h) finds `stop_hook_active` true at the stop of a block-handed turn, `mh.py` ignores `stop_hook_active` entirely (the spec's aim, no endless block loop, is kept; its wording "honouring `stop_hook_active`" is changed); otherwise it honours it as today.
- Pipeline-initiated typing: `/next` only into an idle, unsteered session (`view.can_type()`). Owner messages and answers are typed into an idle session (`view.idle`), steering or not. Only `/next` needs `can_type()`.
- Only the owner hands back (`/next` in the session, a terminal-app key, a web button), never a timer. A report made during a steered turn is judged at once; only the next prompt waits.
- "Ask before each step" is a per-ticket switch in runner state, not a ticket field.
- Per-step `model` / `effort`: the session starts with the agent step's; a step that differs gets the instruction in its prompt. No refusal, no check of what ran.
- A Claude step's `max_secs` blocks the ticket when it passes and never touches the session; its clock stops while the owner steers or an `ask_owner` is pending.
- Budget is per step: usage from the step's prompt to its report, steering turns not counted; when it passes, millhouse gives no more steps and blocks the ticket, leaving the session alone. `--max-turns` and `--max-budget-usd` are dropped.
- Usage limits are detected from an API-error entry; the context-wide pause works as today, then the same step is given again.
- History: Claude's session file, copied into `<home>/runs/<ticket>/…` after each step. Old headless-stdout copies still open.
- A `done` ticket still refuses follow-ups and answers.
- Restart: check `tmux has-session` through osh, re-follow each event file from its saved offset, continue from the saved step. A working ticket whose session and record are both gone is blocked "lost run".
- Removed (§11): the inbox (fifo, `tail -f`, `COUNT_SCRIPT`, replay counting), `--replay-user-messages`, the `/` ban, quick turns, the sub-agent relay, `result.json` / `question.json` / `step-result.json` and their Stop-hook rule, `--max-turns`, the headless report-line parsing, Followers polling Claude job output. Follow-ups stay.

Pinned from the Claude Code docs (code.claude.com/docs/en/hooks, /skills, /cli-reference, /mcp, read 2026-11-26), and from the sandbox:
- Stop hook stdin has `session_id`, `transcript_path`, `cwd`, `hook_event_name`, `stop_hook_active`, `last_assistant_message`. To block, print `{"decision":"block","reason":"<text>"}` and exit 0. The reason is what Claude is told to do next. `stop_hook_active` is true while Claude is continuing because of a Stop hook. After 8 blocks in a row with no tool call between them, Claude Code ignores the block (`CLAUDE_CODE_STOP_HOOK_BLOCK_CAP`). Stop does not fire after a user interrupt. **API errors fire `StopFailure` instead of `Stop`.**
- `UserPromptSubmit` stdin adds `prompt`. For a typed custom command it holds the line as typed (`/next`), not the expanded body. It has no matcher and fires on every prompt, **including turns Claude starts itself: a background sub-agent reporting back, a scheduled task or `/loop`, a message from another session.** The docs do not say whether it fires for a Stop-hook block reason; Task 1 checks.
- `SessionStart` stdin adds `source`: `startup`, `resume`, `clear`, `compact` or `fork`. The matcher takes the same values. No matcher means all of them.
- Hook config shape: `{"hooks":{"<Event>":[{"hooks":[{"type":"command","command":"…","timeout":<s>}]}]}}`. The default timeout is 600 s for command hooks and 30 s for `UserPromptSubmit`. Every millhouse hook sets `"timeout": 10`.
- Commands: `.claude/commands/<name>.md` still works but commands are merged into skills. In the body, `` !`cmd` `` runs a command before the content goes to Claude; it must start a line or follow whitespace. `allowed-tools: Bash(...)` pre-approves the command. The docs contradict each other on whether `--add-dir` loads commands. `--plugin-dir <dir>` loads a plugin for the session, and a plugin can ship commands. Decision: the command ships as a plugin at `/sandbox/.millhouse/plugin`, passed with `--plugin-dir`. Task 1 checks which name it answers to (`/next` or `/millhouse:next`). That name is `NEXT_COMMAND`.
- `--settings` takes a file or inline JSON and merges with the settings files. `--mcp-config` takes `{"mcpServers":{"<name>":{"command":"…","args":[…]}}}`. `--strict-mcp-config` is NOT used, so the owner's own MCP servers stay.
- `--session-id` must be a valid UUID. `--resume <uuid>` resumes it.
- Sandbox (probed on `mh-p-millhouse`, aarch64): `python3` 3.13.5, `node` v24, `bash`, `flock`, `tail`, `tmux` 3.5a and `claude` are present; `jq` is missing.

Decisions this plan makes (the spec leaves them to the builder):
- **Reporter form: one stdlib-only Python 3 script, `sandbox/mh.py`.** It is embedded with `include_str!` and written by `PREPARE_SCRIPT`, which fails with exit 3 and "the sandbox image has no python3" when python3 is missing. Its subcommands: `mcp` (stdio MCP server, JSON-RPC 2.0, protocol `2025-06-18`), `hook session-start|prompt|stop|stop-failure`, `next`, `slice`, `files <dir>`.
- **Step ID** = `plan.index + 1` as a decimal string ("4"). Stale reports are refused because the reporter checks the ID against the `session/step` file.
- **`/next` tells "owner typed" apart from millhouse's typing without a marker file.** `UserPromptSubmit` never counts `NEXT_COMMAND` as steering, whoever typed it. A prompt submitted while `session/asked` exists is an answer, whoever typed it. Any other prompt is steering, other slash commands (`/compact`) included.
- **The first prompt is not an argument.** The session starts with `NEXT_COMMAND` as its positional prompt, and that consumes `next.json`. This way ticket text never goes into an argv, and every step is handed over the same way. If Task 1 finds that a positional slash command does not run, fall back to the spec's positional prompt text.
- **A second unreported stop** (after the one nudge) blocks the ticket "stage <name>: the agent stopped without reporting step N". The session stays. A follow-up message resumes it.
- **Timeout and budget block directly** (`End::Blocked`) with no retry, because a retry would prompt the same session that is still busy.
- **After a usage-limit pause, the step is given again** with the short `CONTINUE_PROMPT`, not the whole prompt.
- **Owner messages from the web, the TUI box and MCP** are typed into an idle session, which counts as steering. While it is busy they are **held, not refused** (owner's decision, 2026-11-26): the message goes into `TicketState.queue`, the server sends `Control::SetSteering` at once (so the Stop hook lets Claude stop instead of handing over a step), and at the next idle stop all held messages are typed as one paste, joined by a blank line, with one Enter (if a question is pending at that stop, that paste is the answer, spec §5). To an in_review or blocked ticket they start a follow-up run (`mode: follow_up`) or are only typed into the session (`mode: quick`, which keeps its name for API compatibility). Images are staged in the share and their sandbox paths are added to the text.
- **Price table:** `src/pricing.rs`, per million tokens. Opus 4.5 and later: input 5, output 25. `claude-opus-4-0`, `claude-opus-4-1` and `claude-opus-4-2025*`: 15 / 75. Sonnet 4.x: 3 / 15. Haiku 4.x: 1 / 5. Writes to the 5-minute cache cost 1.25× input, writes to the 1-hour cache 2× input, cache reads 0.1× input. An unknown model is priced as Opus 4.5. Re-check these against the published Anthropic pricing page when implementing.
- **Cost counts sub-agents too** (owner's decision, 2026-11-26): the main session file plus the sub-agent transcript files Claude keeps beside it (Task 1 (g) confirms their path, expected `<session dir>/<uuid>/subagents/*.jsonl`), each followed by its own slice offset into the same `Tally`. History stays the main session file.

Gate after every task: `just check` (`cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test`, `pnpm --dir web test`, `pnpm --dir web check`, check-go). `cargo test` needs `python3` on `PATH`. Between Task 7 and Task 15, a non-`pub` item left with no callers is marked `#[expect(dead_code, reason = "removed in Task 15")]`, never `allow`. `pub` items of the lib crate (e.g. `QUESTION_UNREADABLE`, `QUESTION_NO_SESSION`, `SESSION_LOST`) are left as they are and deleted in Task 15; an unfulfilled `expect` would fail `-D warnings`.

## Review Focus

1. **Owner typing at the moment millhouse types `/next` or an answer.** If the owner has half-typed text in the input box, the typed `/next` joins it. Expected: millhouse types only after a `stop` event with no `prompt` event after it. This plan accepts the remaining race, as the spec does. Test: `typing_waits_for_a_stop_after_the_last_prompt` (Task 9).
2. **`UserPromptSubmit` firing for turns the owner did not type** (a background sub-agent reporting back, `/loop`). Expected: the worst case is a false "you're steering" that the owner clears with `/next`. The pipeline never runs on while steering. Test: `a_prompt_event_during_a_step_pauses_the_next_give` (Task 9). Task 1 records whether the hook input can tell these turns apart.
3. **The server restarting between "report" and "next step given"**, or with `next.json` written but `/next` not yet typed. Expected: no step is given twice, none is lost, and the report is judged once. Tests: `restart_after_report_judges_it_once`, `restart_with_next_written_types_next_once` (Task 12).
4. **A sandbox restart that kills tmux mid-step.** Expected: the next poll finds no session, starts it again with `--resume`, gives the same step again, and never uses `--session-id` twice. Test: `gone_session_is_resumed_and_the_step_given_again` (Task 12).
5. **Ticket text that looks like control data**: an event line forged in a tool result, a summary with newlines, a PR URL with a newline. Expected: only `mh.py` writes event lines; the server re-checks each field's length, type and URL rule; a bad line is a comment that names only the field. Tests: `bad_event_line_is_a_comment_not_a_crash` (Task 7), `summary_and_reason_are_cleaned_and_bounded` (Task 3).

---

## File Structure

- Create `sandbox/mh.py`: the reporter MCP server, the hooks, `/next` and `slice`. It talks to millhouse only through files in `$MILLHOUSE_TICKET_DIR`.
- Create `src/session_events.rs`: the event schema, the server-side check of each line, and `SessionView`, the state folded from the events. Pure.
- Create `src/session_ctl.rs`: the sandbox paths, the scripts and argv builders for tmux, the control files, the event tail and session-file slices; `SessionCtl<T>`, async over `OshClient<T>`.
- Create `src/pricing.rs`: the price table, usage from session-file lines, the API-error test for usage limits. Pure.
- Create `tests/reporter.rs`: runs `python3 sandbox/mh.py` against a temp ticket folder.
- Create `tests/fixtures/session/`: the session-file and hook-input samples captured in Task 1.
- Modify `src/playbook.rs`, `src/playbooks.rs`, `src/runner.rs`, `src/runner_state.rs`, `src/osh.rs` (`FakeTransport` session simulation), `src/transcripts.rs`, `src/live.rs`, `src/follow.rs`, `src/http.rs`, `src/mcp.rs`, `src/lib.rs`, `src/tui/{input,actions,tmux,client}.rs`, `src/tui/view/live.rs`, `web/src/lib/{live.ts,Live.svelte,live.test.ts}`, `tests/{runner,api,mcp}.rs`.
- Delete in Task 15: `src/inbox.rs`. Its image helpers move to the new `src/images.rs`.

---

### Task 1: Pin Claude Code behaviour in the sandbox (spike)

**Files:**
- Create: `tests/fixtures/session/README` (one line per file: what it is, Claude Code version)
- Create: `tests/fixtures/session/session-2.1.332.jsonl`, `subagent-2.1.332.jsonl` (a sub-agent transcript, question (g)), `hook-stop.json`, `hook-prompt-next.json`, `hook-prompt-text.json`, `hook-session-start.json`, `hook-stop-failure.json` (if Task 1 cannot produce one, write it from the documented `StopFailure` input and mark it "synthetic" in the README, so Task 5 stays testable)

**Interfaces:**
- Produces: the value of `NEXT_COMMAND` (`"/next"` or `"/millhouse:next"`), and the facts below, all used by Tasks 2-4.

- [ ] **Step 1: Set up a throwaway hook that dumps its stdin.** Work in the throwaway sandbox `mh-synctest-spike` (create it through the osh MCP `sandbox_apply` with millhouse's spec), never in the owner's `mh-p-millhouse`. Sync the agent setup into it with an `osh` built from `/Users/guilospanck/repos/MyRepositories/oh-my-openshell` main by path (not installed), so the hook dumps include the owner's plugin hooks as production will. Under `/tmp/mh-spike`, write a settings file whose four hooks (`SessionStart`, `UserPromptSubmit`, `Stop`, `StopFailure`) each run `cat >> /tmp/mh-spike/<event>.jsonl`. Also write a plugin dir `plugin/.claude-plugin/plugin.json` = `{"name":"millhouse"}` and `plugin/commands/next.md`, whose body is `` !`echo NEXT-BODY` ``. Wrap every `openshell` call in `timeout -k 5 60`. Every tmux call in the spike (start, `capture-pane`, `send-keys`, `kill-server`) uses `-L spike`. Start the session with `tmux -L spike new-session -d -s spike -- claude --session-id <uuid> --dangerously-skip-permissions --settings … --plugin-dir /tmp/mh-spike/plugin /next`.
- [ ] **Step 2: Answer each question, using `tmux capture-pane` and the dumps:**
  (a) Does the positional `/next` run the command? Is the name `/next` or `/millhouse:next`?
  (b) Does `UserPromptSubmit` see `/next` raw, and is it fired again when a Stop hook blocks with a reason? (Temporarily make the Stop hook print a block once.)
  (c) Where is the session file? What do its `assistant` lines look like (`message.id`, `message.model`, `message.usage`, `timestamp`), and what does an API-error entry look like?
  (d) Does `/clear` fire `SessionStart` with `source: clear` and a new `session_id`?
  (e) Does `tmux paste-buffer -p` followed by `send-keys Enter` submit one multi-line prompt?
  (f) Is there any field in the `UserPromptSubmit` input that marks a turn the owner did not type?
  (g) Run a Task-tool sub-agent in the spike and record where its transcript lands (expected `<session dir>/<uuid>/subagents/*.jsonl`); save one as `subagent-2.1.332.jsonl`.
  (h) After a block-handed turn that made tool calls (the temporary Stop-hook block of (b), then a prompt that makes Claude call a tool), is `stop_hook_active` true at that turn's stop? If yes, `mh.py` ignores `stop_hook_active` and uses its own `nudged` file as the loop guard (Global Constraints); raise it with the owner as a spec wording change.
- [ ] **Step 3: Copy the dumps into `tests/fixtures/session/`,** with prompt texts replaced by placeholders and ids kept. Kill the spike tmux session (`tmux -L spike kill-server`, which touches the spike's own server only) and `rm -rf /tmp/mh-spike`.
- [ ] **Step 4: Record the answers at the top of `tests/fixtures/session/README`,** and if (a), (b), (e) or (h) contradict this plan, raise it with the owner before Task 2.
- [ ] **Step 5: Commit** `git add tests/fixtures/session && git commit -m "test: pin Claude Code hook and session-file samples"`

### Task 2: The sandbox script `mh.py`

**Files:**
- Create: `sandbox/mh.py`
- Test: `tests/reporter.rs`

**Interfaces:**
- Consumes: env `MILLHOUSE_TICKET_DIR` (e.g. `/sandbox/tickets/t-1`). Control files under `$DIR/session/`: `step` (the current step ID), `kind` (`agent|verdict|follow_up`), `reported` (the step ID), `asked` (the step ID), `nudged` (the step ID), `steering` (empty marker), `hold` (empty marker), `next.json` (`{"step":"5","kind":"verdict","prompt":"…"}`).
- Produces: lines in `$DIR/events.jsonl`, each `{"v":1,"at":"<RFC 3339 UTC>","kind":…}`, one of:
  `session_start{session_id,transcript,source}` · `prompt{steering:bool,answer:bool,text?}` (`text` only when `answer`, at most 4000 chars, the `ANSWER_MAX_CHARS` of HEAD) · `given{step}` · `step_done{step,result,summary,pr_url?}` · `ask_owner{step,question}` · `step_stuck{step,reason}` · `stop{reported:bool,nudged:bool}` (`nudged` is true only from the "not reported, already nudged" branch, never while steering or asked) · `api_error{error}` (the `StopFailure` input without `transcript_path`, cut to 4 KB) · `handed_back{}`.
- Every append takes `fcntl.flock` on `events.jsonl` and writes one line of at most 16 KB in a single `write`. Control files are written to a temp file and then renamed.
- MCP server name `reporter`, so the tools are `mcp__reporter__step_done`, `mcp__reporter__ask_owner` and `mcp__reporter__step_stuck`. Text limits: `summary`, `reason` and `question` 1-2000 chars once cleaned (newline and tab turned into a space, then every Unicode category `Cc` character dropped via `unicodedata.category(c) == "Cc"`, trimmed; this equals Rust's `clean_text`); `pr_url` a one-line `https://` URL.
- The Stop-hook handover and `mh.py next` both write `session/step` and `session/kind` from `next.json` before they emit `given`; that is the only way `step_done` learns `kind`. `step_done` with `pass` requires `pr_url` when kind is `agent` or `follow_up`.
- `mh.py files <dir>`: prints one `name size` line per file in `dir` (empty output when the dir is missing). The server uses it to list `subagents/*.jsonl`.
- `mh.py slice <path> <offset> <max_bytes>`: prints the complete lines from byte `offset`, at most `max_bytes` in all. A line over 4 MiB is replaced by `{"type":"millhouse_note","text":"line of N bytes skipped"}`. The last line printed is `{"type":"millhouse_slice","next":<byte offset after the last complete line>,"size":<file size>}`.

- [ ] **Step 1: Write the failing tests** in `tests/reporter.rs`. The helper `mh(dir, args, stdin) -> (stdout, exit_code)` runs `python3 sandbox/mh.py` with `MILLHOUSE_TICKET_DIR=dir`; `events(dir) -> Vec<Value>`.

```rust
#[test] fn step_done_pass_on_the_agent_step_needs_a_pr_url() {
    // session/step = "3", kind = agent; tools/call step_done {step:"3",result:"pass",summary:"ok"}
    // → result.isError == true and its text contains "needs `pr_url`"; events(dir) is empty
}
#[test] fn step_done_pass_on_a_follow_up_needs_a_pr_url() { /* kind = follow_up, pass without pr_url → isError "needs `pr_url`"; fail without pr_url is accepted */ }
#[test] fn step_done_for_another_step_is_refused() { /* step "2" while session/step is "3" → isError, text contains "current step is 3" */ }
#[test] fn step_done_records_and_marks_reported() { /* → events == [step_done{step:"3",result:"pass",summary:"ok",pr_url:"https://x/pr/1"}], session/reported == "3" */ }
#[test] fn ask_owner_marks_asked_and_stuck_marks_reported() {}
#[test] fn summary_and_reason_are_cleaned_and_bounded() { /* "a\nb" stored as "a b"; 2001 chars → isError */ }
#[test] fn tools_list_names_the_three_tools() { /* initialize then tools/list → ["ask_owner","step_done","step_stuck"] */ }
#[test] fn stop_blocks_with_the_waiting_prompt_once_reported() {
    // reported=3, next.json {step:"4",prompt:"P"} → stdout {"decision":"block","reason":"P"};
    // session/step == "4", reported and next.json gone; events end with given{step:"4"}
}
#[test] fn stop_allows_while_steering_asked_or_held() { /* each case: no stdout, exit 0, event stop; with nudged == step still stop{nudged:false} */ }
#[test] fn the_handover_writes_step_and_kind_before_given() { /* Stop-hook handover and `next` alike: session/step == "4", session/kind == "verdict" */ }
#[test] fn control_characters_are_dropped_like_clean_text() { /* a Unicode Cc character in a summary is dropped, \n → space */ }
#[test] fn files_lists_names_and_sizes_and_is_empty_when_missing() {}
#[test] fn stop_nudges_an_unreported_step_once() {
    // first: reason == "Report step 3 with step_done, ask_owner or step_stuck before you stop."
    // second (nudged=3): allow, event stop{reported:false,nudged:true}
    // stop_hook_active=true on the first stop: if Task 1 (h) found it true on block-handed turns, still nudges once (the `nudged` file is the guard); otherwise allows
}
#[test] fn prompt_next_is_not_steering() { /* {"prompt":"/next"} → event prompt{steering:false,answer:false}, no steering file */ }
#[test] fn prompt_while_asked_is_the_answer() { /* asked=3, prompt "yes" → prompt{answer:true,text:"yes"}, asked gone, no steering */ }
#[test] fn other_prompt_sets_steering() {}
#[test] fn next_consumes_the_prompt_and_clears_steering() { /* stdout == "P"; events given{step:"4"}, handed_back */ }
#[test] fn next_with_nothing_waiting_says_so() { /* stdout contains "No step is waiting" */ }
#[test] fn session_start_and_stop_failure_are_recorded() { /* from tests/fixtures/session/hook-*.json */ }
#[test] fn slice_returns_whole_lines_and_the_next_offset() {}
#[test] fn slice_skips_a_line_over_the_limit() {}
```

- [ ] **Step 2: Run** `cargo test --test reporter`. Expected: FAIL (`sandbox/mh.py` missing).
- [ ] **Step 3: Implement `sandbox/mh.py`** (stdlib only: `json`, `sys`, `os`, `fcntl`, `datetime`, `tempfile`). The MCP server answers `initialize`, `notifications/initialized` (no reply), `tools/list` and `tools/call`; any other method gets JSON-RPC error -32601. Tool errors come back as `{"content":[{"type":"text","text":…}],"isError":true}`. The Stop hook reads its stdin once and follows Global Constraints' table, in this order: steering, asked, hold-with-reported, reported+next, reported, not reported. No `session/step` file means allow. These copies are fixed:
  - nudge reason: `Report step {N} with step_done, ask_owner or step_stuck before you stop.`
  - step_done/step_stuck reply: `Recorded. Stop now; millhouse gives the next step.`
  - ask_owner reply: `Asked. Stop now and wait for the owner's answer, which comes as the next prompt.`
  - `/next` with nothing waiting: `No step is waiting. Millhouse gives the next one when it is ready; stop now.`
- [ ] **Step 4: Run** `cargo test --test reporter`. Expected: PASS.
- [ ] **Step 5: Commit** `git add sandbox/mh.py tests/reporter.rs && git commit -m "feat: sandbox reporter, hooks and /next script"`

### Task 3: Event schema and session view (server side)

**Files:**
- Create: `src/session_events.rs` (declared in `src/lib.rs`)

**Interfaces:**
- Produces:
  - `pub const EVENT_LINE_MAX: usize = 16 * 1024;`, `pub const TEXT_MAX_CHARS: usize = 2000;`, `ANSWER_MAX_CHARS` (4000, the existing constant, reused)
  - `#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)] #[serde(tag = "kind", rename_all = "snake_case")] pub enum SessionEvent { SessionStart { session_id: String, transcript: String, source: String }, Prompt { steering: bool, answer: bool, #[serde(default)] text: Option<String> }, Given { step: String }, StepDone { step: String, result: Verdict, summary: String, #[serde(default)] pr_url: Option<String> }, AskOwner { step: String, question: String }, StepStuck { step: String, reason: String }, Stop { reported: bool, nudged: bool }, ApiError { error: Value }, HandedBack }` with `pub enum Verdict { Pass, Fail }`
  - `pub struct Stamped { pub at: OffsetDateTime, pub event: SessionEvent }`
  - `pub fn parse_line(line: &str) -> Result<Stamped, String>`. It checks `v == 1`, the line length, UUID shape, step digits (1-6), the text limits after cleaning (`prompt.text` is capped at `ANSWER_MAX_CHARS`; summary, reason and question at `TEXT_MAX_CHARS`), and the `pr_url` rule `starts_with("https://") && !contains(['\n','\r'])`. An `Err` names the field only, never its text.
  - `#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)] pub struct SessionView { pub session_id: Option<String>, pub transcript: Option<String>, pub given: Option<String>, pub report: Option<Report>, pub asked: Option<(String, String)>, pub answer: Option<String>, pub steering: bool, pub idle: bool, pub nudged_stop: bool, pub steering_since: Option<OffsetDateTime>, pub steer_windows: Vec<(OffsetDateTime, OffsetDateTime)>, pub api_error: Option<Value> }` and `pub enum Report { Done { step: String, result: Verdict, summary: String, pr_url: Option<String> }, Stuck { step: String, reason: String } }`
  - `impl SessionView { pub fn apply(&mut self, e: &Stamped); pub fn reported(&self, step: &str) -> Option<&Report>; pub fn can_type(&self) -> bool /* idle && !steering */ }`
  - `apply` rules: `Given` sets `given` and clears `report`, `nudged_stop`, `api_error` and `idle`, and closes an open steering window. `Prompt{steering:true}` sets `steering` and `steering_since` and clears `idle`. `AskOwner{step,question}` for the `given` step sets `asked = Some((step, question))` and is ignored for any other step. `Prompt{answer:true}` clears `asked`, sets `answer` and clears `idle`; `Given` also clears `asked` and `answer`. `HandedBack` clears `steering` and closes the window. `Stop` sets `idle`, and sets `nudged_stop = !reported && nudged && !steering && asked.is_none()`. `ApiError` sets `idle` and `api_error`. `SessionStart` sets `session_id` and `transcript` (a new id with source `clear` is acted on by the runner, Task 7). A report whose step is not `given` is ignored, and so is one that comes while a report for that step is held.

- [ ] **Step 1: Write the failing unit tests** in `src/session_events.rs`:

```rust
#[test] fn parses_every_kind_from_mh_py_output() { /* one line per kind, as Task 2 writes them */ }
#[test] fn rejects_bad_lines_naming_the_field_only() { /* v:2, huge line, pr_url "https://a\nb", step "x"; err never contains the summary text */ }
#[test] fn summary_and_reason_are_cleaned_and_bounded() { /* 2001 chars → Err("summary is too long") */ }
#[test] fn view_given_then_done_is_reported() {}
#[test] fn view_report_for_another_step_is_ignored() {}
#[test] fn view_steering_windows_close_on_given_or_handed_back() {}
#[test] fn view_answer_clears_asked() {}
#[test] fn view_ask_owner_sets_asked_only_for_the_given_step() {}
#[test] fn view_given_clears_asked_and_answer() {}
#[test] fn view_nudged_stop_is_not_set_while_steering_or_asked() {}
#[test] fn an_answer_of_4000_chars_parses_and_a_summary_of_2001_does_not() {}
#[test] fn view_can_type_only_when_idle_and_not_steering() {}
```

- [ ] **Step 2: Run** `cargo test --lib session_events`. Expected: FAIL (module missing).
- [ ] **Step 3: Implement** `parse_line` and `SessionView::apply` per Interfaces. The cleaning uses the same rule as `playbook::clean_text` (which `mh.py` mirrors with Unicode `Cc`); make that function `pub(crate)` and reuse it.
- [ ] **Step 4: Run** `cargo test --lib session_events`. Expected: PASS.
- [ ] **Step 5: Commit** `git commit -am "feat: session event schema and view"`

### Task 4: Session control: install, tmux, control files, event tail

**Files:**
- Create: `src/session_ctl.rs`
- Modify: `src/playbook.rs` (`PREPARE_SCRIPT` installs the files; `CLEANUP_SCRIPT` gets `$4` = ticket id, validated like `$3`, and runs `tmux kill-session -t "=$4" 2>/dev/null || :` first)
- Modify: `src/runner.rs` (`clean_done` passes the ticket id as the argv's last entry, so cleanup under `set -eu` keeps working from this task on; `setup_agent` in `tests/runner.rs` calls `fake.sim().on()`)
- Modify: `src/osh.rs` (`FakeTransport`: session simulation, see below)

**Interfaces:**
- Consumes: `OshClient<T>::{exec_wait, exec_start, job_status, job_output_from, job_cancel}`, `SessionEvent` (Task 3).
- Produces (`src/session_ctl.rs`):
  - `pub const MH_PY: &str = include_str!("../sandbox/mh.py");` and the paths `MH_PATH = "/sandbox/.millhouse/mh.py"`, `SESSION_SETTINGS = "/sandbox/.millhouse/session-settings.json"`, `MCP_CONFIG = "/sandbox/.millhouse/mcp.json"`, `PLUGIN_DIR = "/sandbox/.millhouse/plugin"`, `pub const NEXT_COMMAND: &str = /* Task 1 */;`
  - `pub const SETTINGS_JSON: &str` (a literal, so `PREPARE_SCRIPT` stays a `const`; tests still parse it): the four hooks, each `python3 /sandbox/.millhouse/mh.py hook <event>` with `"timeout": 10`, plus `"skipDangerousModePermissionPrompt": true`. `pub const MCP_JSON: &str`. `pub const NEXT_COMMAND_MD: &str`, whose frontmatter is `description: Hand the session back to millhouse and take the next step` and `allowed-tools: Bash(python3 /sandbox/.millhouse/mh.py next)`, and whose body is `` !`python3 /sandbox/.millhouse/mh.py next` ``.
  - `pub enum Start { New, Resume }`. `pub fn start_argv(ticket: &str, f: &TicketFiles, uuid: &str, how: Start, budget: &Budget, first: Option<&str>) -> Vec<String>`: `sh -c START_SCRIPT sh <id> <worktree> <dir> <uuid> new|resume [--model m] [--effort e]`, and `first` (when `Some`) as the last argument, the positional prompt. Callers pass `Some(NEXT_COMMAND)` only for a give that would be typed anyway (`!steering && !ask_before`, for New and Resume alike); `ensure_session` and a restart while steering or with ask-before on start bare (`None`), so no step is handed over without the owner. The script exits 0 and prints `alive` when `tmux has-session -t "=$1"` already succeeds. Otherwise it runs `tmux new-session -d -s "$1" -x 200 -y 50 -c "$2" -e MILLHOUSE_TICKET_DIR="$3" -- claude (--session-id|--resume) "$4" --dangerously-skip-permissions --settings … --mcp-config … --plugin-dir … "$@"` (the optional first prompt is part of `"$@"`), then `tmux set-option -t "=$1" window-size latest`, and prints `started`.
  - `pub fn alive_argv(ticket: &str) -> Vec<String>`: has-session, exit 0 or 1.
  - `pub fn type_argv(ticket: &str, f: &TicketFiles, text: &str) -> Vec<String>`. Its script writes `$text` to `$dir/session/typed.txt`, runs `load-buffer -b mh-<id>`, `paste-buffer -p -d`, sleeps 0.2 s, then `send-keys Enter`. The text is always an argument, never part of the script.
  - `pub enum Control<'a> { Next { step: &'a str, kind: &'a str, prompt: &'a str }, Hold(bool), SetSteering, ClearSteering, Reset }`. `SetSteering` writes the empty `session/steering` marker; `SessionSim::controls()` records it. and `pub fn control_argv(f: &TicketFiles, c: Control) -> Vec<String>`. `Reset` removes every control file. It is used at the start of a run (Task 7 writes `SetSteering` again right after it when messages are already held).
  - `pub fn tail_argv(f: &TicketFiles, offset: u64) -> Vec<String>` = `["tail","-c","+{offset+1}","-F","--",<events>]`, and `pub fn slice_argv(path: &str, offset: u64, max: u64) -> Vec<String>`.
  - `pub struct SessionCtl<T: OshTransport> { osh: Arc<OshClient<T>> }` with `async fn start(&self, sandbox, ticket, f, uuid, how, budget) -> Result<bool /* started now */, OshError>`, `alive`, `type_text`, `control`, `start_tail(&self, sandbox, f, offset) -> Result<String /* job */, OshError>`, `read_events(&self, job, read_to: &mut u64, carry: &mut String) -> Result<Vec<Result<Stamped, String>>, OshError>` (complete lines only; `read_to` counts stdout bytes of complete lines), `slice(&self, sandbox, path, offset, max) -> Result<(Vec<String>, u64 /* next */, u64 /* size */), OshError>`.
- Produces (`src/osh.rs`, test support, `#[doc(hidden)]`): `impl FakeTransport { pub fn sim(&self) -> &SessionSim }`, and `pub struct SessionSim` with `pub fn on(&self)`, `pub fn emit(&self, ticket: &str, line: Value)`, `pub fn auto(&self, ticket: &str, reply: AutoReply)`, `pub fn typed(&self, ticket: &str) -> Vec<String>`, `pub fn controls(&self, ticket: &str) -> Vec<Value>`, `pub fn kill(&self, ticket: &str)`, `pub fn session_file(&self, ticket: &str, lines: &[&str])`. Here `pub enum AutoReply { Done(Option<String> /* pr_url */), Fail(String), Stuck(String), Ask(String), Silent }`. While `on`, `sandbox_exec` and `job_*` calls for `START_SCRIPT`, `TYPE_SCRIPT`, `CONTROL_SCRIPT`, `alive`, `slice` and the event tail job (job id `events-<ticket>`) are answered by the sim and are not recorded in `calls()`, so existing call-count assertions stay true. `Control::Next` followed by a typed `NEXT_COMMAND` (or a start) makes the sim emit `given{step}`, then the `auto` reply for that ticket, then `stop{reported:true}`.

- [ ] **Step 1: Write the failing unit tests** in `src/session_ctl.rs` and `src/playbook.rs`:

```rust
#[test] fn prepare_writes_mh_py_settings_mcp_and_plugin() { /* PREPARE_SCRIPT (a `const`, built with `concat!` and `include_str!("../sandbox/mh.py")`) contains MH_PY verbatim, SETTINGS_JSON, MCP_JSON, NEXT_COMMAND_MD; each file is written to `$f.tmp.$$` and moved with `mv -f`; heredoc marker MILLHOUSE_MH_PY_END not in MH_PY */ }
#[test] fn prepare_without_python3_exits_3() { /* run PREPARE_SCRIPT's python check snippet with PATH lacking python3 via sh → exit 3, stderr "the sandbox image has no python3" */ }
#[test] fn settings_have_four_hooks_with_ten_second_timeouts() {}
#[test] fn start_argv_ends_with_the_first_prompt_only_when_given() { /* Some(NEXT_COMMAND) → last entry; None → no positional prompt (steered or ask-before restart, ensure_session) */ }
#[test] fn start_argv_puts_no_ticket_text_in_the_script() { /* START_SCRIPT has no "{"; prompt never in argv; uuid after --session-id for New, --resume for Resume; model/effort flags from budget */ }
#[test] fn type_argv_passes_text_as_an_argument() { /* text with "; rm -rf" and newlines appears once, as its own argv entry */ }
#[test] fn cleanup_kills_the_ticket_session_first() { /* CLEANUP_SCRIPT reads $4, rejects a bad id like $3; clean_done's argv ends with the ticket id */ }
#[test] fn set_steering_is_a_control_and_the_sim_records_it() {}
#[test] fn tail_argv_starts_after_the_offset() { /* offset 0 → "+1", 120 → "+121" */ }
#[tokio::test] async fn read_events_keeps_a_partial_line_for_the_next_read() {}
#[tokio::test] async fn sim_gives_the_auto_reply_after_next_is_typed() {}
```

- [ ] **Step 2: Run** `cargo test --lib session_ctl playbook::tests::prepare`. Expected: FAIL.
- [ ] **Step 3: Implement.** `PREPARE_SCRIPT` keeps today's `settings.json` and `stop-hook.sh` until Task 15, and adds (every heredoc writes `$f.tmp.$$` and then `mv -f` onto `$f`, because the sandbox is shared per project and other tickets' hooks run `mh.py` while a prepare rewrites it): `command -v python3 >/dev/null || { echo "the sandbox image has no python3" >&2; exit 3; }`; `mkdir -p /sandbox/.millhouse/plugin/.claude-plugin /sandbox/.millhouse/plugin/commands`; one quoted heredoc per file (marker `MILLHOUSE_MH_PY_END` for `mh.py`), the contents embedded with `concat!(…, include_str!("../sandbox/mh.py"), …)` so `PREPARE_SCRIPT` stays a `const` and the `a[2] == PREPARE_SCRIPT` tests stay. In the ticket folder, `rm -f events.jsonl` happens only when the run is new, never on a follow-up. Add `$5` = `new|follow` to `PREPARE_SCRIPT` and pass it from `build_plan` / `follow_up_plan`.
- [ ] **Step 4: Run** `cargo test`. Expected: PASS (the old path is unchanged).
- [ ] **Step 5: Commit** `git commit -am "feat: session control scripts, install in prepare, fake sandbox session"`

### Task 5: Pricing, session-file usage, usage-limit test

**Files:**
- Create: `src/pricing.rs`

**Interfaces:**
- Produces:
  - `pub struct Price { pub input: f64, pub output: f64 }` (dollars per million tokens) and `pub fn price_of(model: &str) -> Price` (the table in Global Constraints).
  - `#[derive(Default, Clone, Debug, PartialEq, Serialize, Deserialize)] pub struct Tally { pub usd: f64, pub turns: u32, seen: VecDeque<String>, seen_set: HashSet<String> }`. `impl Tally { pub fn add_line(&mut self, line: &str, skip: &[(OffsetDateTime, OffsetDateTime)]) }`. It counts an `assistant` line's `message.usage` once per `message.id`: `input_tokens*in + output_tokens*out + cache_creation.ephemeral_5m_input_tokens*1.25*in + cache_creation.ephemeral_1h_input_tokens*2*in + cache_read_input_tokens*0.1*in`, over 1e6. When `cache_creation` is missing, `cache_creation_input_tokens` is priced at 1.25×. Lines whose `timestamp` falls in a `skip` window are not counted. `turns` counts distinct message ids. `seen` is capped at 10 000 ids, oldest dropped.
  - `pub fn is_usage_limit(api_error: Option<&Value>, line: Option<&Value>) -> bool`. True when the `StopFailure` input or an `isApiErrorMessage` session line has `error` = `rate_limit` or `usage_limit_reached`, or HTTP status 429, or error text containing both `hit your` and `limit`, or `usage limit` (case-insensitive). Text in a model-written message never counts: only these two sources do.

- [ ] **Step 1: Write the failing tests:**

```rust
#[test] fn prices_by_family_and_unknown_is_opus() { /* "claude-sonnet-4-6" → 3/15; "claude-opus-4-1-2025…" → 15/75; "mystery" → 5/25 */ }
#[test] fn usage_counts_each_message_once() { /* fixture session-2.1.332.jsonl: two lines same message.id → counted once */ }
#[test] fn usage_skips_steering_windows() {}
#[test] fn usage_limit_from_stop_failure_or_error_line_only() { /* fixture hook-stop-failure.json (synthetic if Task 1 could not produce one) → true; assistant text "you hit your limit" without isApiErrorMessage → false */ }
```

- [ ] **Step 2: Run** `cargo test --lib pricing`. Expected: FAIL.
- [ ] **Step 3: Implement** per Interfaces.
- [ ] **Step 4: Run** `cargo test --lib pricing`. Expected: PASS.
- [ ] **Step 5: Commit** `git commit -am "feat: price table and session-file usage"`

### Task 6: Steps as prompts in the plan

**Files:**
- Modify: `src/playbook.rs` (`Action`, `SavedPlan`, prompt texts, new constructors; `build_plan`, `follow_up_plan` and `roadblock` are not switched yet)
- Modify: `src/playbooks.rs` (`max_turns` is still parsed and is ignored from Task 7 on; its doc says so)

**Interfaces:**
- Produces:
  - `Action::Prompt { prompt: String, kind: PromptKind, #[serde(default)] budget: Budget }` with `#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)] #[serde(rename_all = "snake_case")] pub enum PromptKind { Agent, Verdict, FollowUp }` and `impl PromptKind { pub fn as_str(self) -> &'static str }`. `Action` and `PlanStep` lose their `Eq` derive (`Budget` holds an `f64`, so `Action::Prompt{budget}` cannot be `Eq`); only `==` is used, as in `s.action == Action::CheckResult`. A plan saved earlier still reads, because `Exec` keeps its shape.
  - Rule texts that replace `rule_result`, `rule_verdict` and `rule_question` in the new prompts:
    - `RULE_REPORT_AGENT` = "When finished, call `step_done` with this step's ID, result `pass`, a one-paragraph summary and `pr_url`; if you cannot complete the ticket, call `step_stuck` with the reason."
    - `RULE_REPORT_VERDICT` = "When finished, call `step_done` with this step's ID and result `pass` if the step succeeded or `fail` (with the reason in the summary) if it did not."
    - `RULE_ASK` = "If you cannot go on without the owner's decision, call `ask_owner` with this step's ID and your question, then stop; the answer comes as your next prompt. Ask only what you cannot find out yourself. Only the main agent asks; a sub-agent reports back to it."
  - `pub fn step_header(step_id: &str, name: &str) -> String` = `"Millhouse step {id} ({name}). Report it with the millhouse reporter tools using step ID \"{id}\".\n\n"`.
  - `pub fn model_note(step: &Budget, session: &Budget) -> Option<String>` = `"Do this step in a sub-agent using `{model}`, {effort} effort."`. Only the parts that differ are named; when only effort differs: "Do this step in a sub-agent with {effort} effort."
  - `pub const CONTINUE_PROMPT: &str = "Millhouse: the usage limit is over. Go on with step {id} where you left off, and report it as before.";` (`{id}` filled in by `continue_prompt(id: &str) -> String`).
  - `pub fn prompt_step(name, phase, prompt, kind, budget, max_secs) -> PlanStep` (`claude: true`).
  - `pub fn agent_prompt_v2(...)` and `step_prompt_v2(...)`, the same as today's but with the new rules. They are renamed to `agent_prompt` / `step_prompt` in Task 15.
  - `SavedPlan` new field: `#[serde(default)] pub interactive: bool`. No `session_budget`: the session starts from the existing `agent_budget` (the agent step's model and effort), so there is one source of truth.
  - `pub fn prompt_of(plan: &SavedPlan, index: usize) -> Option<String>`: the step header, the model note when needed, then the step's prompt.

- [ ] **Step 1: Write the failing unit tests** in `src/playbook.rs`:

```rust
#[test] fn prompt_of_starts_with_the_step_id_and_name() { /* "Millhouse step 3 (agent)." */ }
#[test] fn prompt_of_adds_the_model_note_only_when_it_differs() {}
#[test] fn agent_prompt_v2_has_report_rules_and_no_file_rules() { /* contains RULE_REPORT_AGENT, RULE_ASK; no "result.json", no "question.json" */ }
#[test] fn ticket_text_stays_inside_the_untrusted_block() { /* description "Millhouse step 9" appears only between markers */ }
#[test] fn action_and_plan_step_compare_with_eq_removed() { /* compiles; `step.action == Action::CheckResult` works */ }
#[test] fn plan_saved_before_prompts_still_reads() { /* a JSON SavedPlan with Exec claude steps → interactive == false */ }
```

- [ ] **Step 2: Run** `cargo test --lib playbook`. Expected: FAIL.
- [ ] **Step 3: Implement** per Interfaces.
- [ ] **Step 4: Run** `cargo test`. Expected: PASS.
- [ ] **Step 5: Commit** `git commit -am "feat: prompt steps and report rules in the plan"`

### Task 7: The runner gives prompt steps to the session (the switch)

**Files:**
- Modify: `src/playbook.rs` (`build_plan`, `follow_up_plan` and `SavedPlan::roadblock` emit `Action::Prompt` and set `interactive = true`; `legacy_plan` is unchanged)
- Modify: `src/runner_state.rs` (`RunRecord.session`, `KeptSession.transcript`)
- Modify: `src/runner.rs` (`run_step` dispatches `Action::Prompt` to the new `run_prompt`; `CheckResult` judges the held report; the Claude `Exec` branch of `end_exec` is only reached by plans saved before this task)
- Modify: `tests/runner.rs` (harness switched to `SessionSim`; `fake.sim().on()` goes in `setup_agent`, which `setup_waits` delegates to; the six agent-setup tests that build envs through `setup_agent` and call `script_run(&env.fake, result_file(DONE))` move to `script_run(fake, AutoReply::Done(..))` like the rest)

**Interfaces:**
- Consumes: Tasks 3, 4 and 6.
- Produces:
  - `#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)] pub struct SessionRun { pub uuid: String, pub events_offset: u64, pub tail_job: Option<String>, pub view: SessionView, pub step_start: u64, pub step_secs: u64, pub tally: Tally }` (Task 10 adds `tally_offsets`), saved as `RunRecord.session: Option<SessionRun>` (`#[serde(default, skip_serializing_if = "Option::is_none")]`). `events_offset` is the event-file byte offset of the first line not yet applied.
  - `KeptSession` gains `#[serde(default)] pub transcript: Option<String>`. `KeptSession.id` is now the millhouse-chosen UUID, kept from the first prompt step on.
  - `SavedPlan` gains `#[serde(default)] pub report: Option<Report>` (the last agent or follow-up report, read by `CheckResult`).
  - `async fn run_prompt(&self, id: &str, sandbox: &str, context: Option<Context>, plan: &mut SavedPlan, sess: &mut SessionRun) -> Result<(), StepFail>`. In order: start or resume the session if `alive` is false (`Start::New` only when `KeptSession` is none). Write `Control::Next`. When the session is started here, `start_argv`'s `first` is `Some(NEXT_COMMAND)` only if `!steering && !ask_before`, otherwise `None`. Type `NEXT_COMMAND` when the session was already alive and `view.can_type()` and not held. Follow events every poll interval, saving the record (with `events_offset` and `view`) whenever it moves. Return on a report for this step. The owner moving the ticket away is `Fatal(End::Cancelled)` and leaves the session alone.
  - Outcome mapping: agent or follow-up `StepDone{pass, pr_url}` sets `plan.report` and the step passes. `CheckResult` then gives `End::Review(url)`. A `pass` without `pr_url` on these steps is `Roadblock("agent said pass but gave no pr_url")`, which cannot happen through `mh.py` (it requires `pr_url` for `pass` on kind `agent` and `follow_up`). Agent `StepDone{fail}` or `StepStuck` is `Roadblock(reason("agent stuck: ", …))`, as `judge_result` reads "stuck" today. Verdict `StepDone{fail}` or `StepStuck` is `failed(step, reason("stage {name}: ", "step failed: …"))`. A second unreported stop gives `Fatal(End::Blocked(format!("stage {name}: the agent stopped without reporting step {id}")))`.
  - Start failure: `alive` is false 10 s after a start that printed `started` → `SessionLost { why: SESSION_START_LOST, detail }`, where `pub const SESSION_START_LOST: &str = "could not start the agent's session";`. The retry after it: if no `session_start` event was seen for the kept UUID, start `New` with a fresh UUID and replace `KeptSession.id` (never `--session-id` twice with one UUID); otherwise `Resume`.
  - `events_offset` is set at each run's first prompt step to the event file's current size (from `slice`'s `size`, or a stat argv), never to 0 unless `prepare` removed the file. Step IDs repeat across a follow-up run (`plan.index + 1`), so replaying old `given`/`step_done` lines would judge the follow-up by the old report.
  - On `SessionStart` with a new `session_id` (source `clear`), set `KeptSession.id` and `.transcript` to the new values and reset `step_start` and the tally offsets to 0 for the new file.
  - At a run's start, after `Control::Reset`, if `TicketState.queue` is not empty write `Control::SetSteering` again, so messages held before the run started do not wait for steps.
  - The event tail: started at the first prompt step of a run from `events_offset`, its job kept in `SessionRun.tail_job`, cancelled at the run's end. A tail job found ended or lost is started again from `events_offset`.
  - A bad event line becomes the comment `runner: bad session event: {err}`. `events_offset` still moves past it.
  - `step_start` = the session file's `size` from `slice` when the step is given (0 before `session_start` names the file).

- [ ] **Step 1: Switch the test harness.** `setup_waits` calls `fake.sim().on()`. `script_run(fake, result)` becomes `script_run(fake, reply: AutoReply)`: it scripts `sandbox_apply`, then `sandbox_exec` with `job("j-prepare")` only, and `job_status` `[running(), exited(0)]`. The sim answers the rest. `DONE` becomes `AutoReply::Done(Some("https://github.com/o/app/pull/7".into()))`. Rewrite the assertions of `queued_ticket_runs_all_stages_in_order_and_ends_in_review_with_pr_url`: one `sandbox_exec` (prepare); `sim.controls(id)` holds `Next{step:"2",kind:"agent"}`; the start argv has `--session-id <uuid>` equal to `state.ticket(id).session.unwrap().id`. Delete the tests of `tests/runner.rs` that exercise only the removed headless path (inbox, replay, quick turns, relay, question files, result-file parsing). Note each deleted test's name in the commit body. Tests of behaviour that stays (slots, priorities, osh errors, sandbox create, attachments, screenshots, playbook retries, cleanup) are kept and moved to `AutoReply`.
- [ ] **Step 2: Write the new failing tests** in `tests/runner.rs`:

```rust
#[tokio::test] async fn agent_step_is_given_by_next_and_done_ends_in_review() {}
#[tokio::test] async fn session_starts_once_per_ticket_with_the_agent_model_and_effort() { /* playbook [budget] model="opus" effort="high"; instruction step model="sonnet": start argv has --model opus --effort high once; instruction prompt contains "sub-agent using `sonnet`" */ }
#[tokio::test] async fn instruction_step_fail_is_a_roadblock_and_retries_in_the_same_session() { /* attempts=1: second Next is step "agent (try 2)" with the retry prompt; one start call */ }
#[tokio::test] async fn agent_stuck_blocks_without_retries() { /* blocked_reason == "agent stuck: no access" */ }
#[tokio::test] async fn after_shell_steps_run_once_the_agent_reports() { /* exec order: prepare, after-step; after Next agent */ }
#[tokio::test] async fn a_second_unreported_stop_blocks_and_keeps_the_session() { /* AutoReply::Silent then emit stop{reported:false,nudged:true}; no kill call */ }
#[tokio::test] async fn bad_event_line_is_a_comment_not_a_crash() { /* emit {"v":1,"kind":"step_done","step":"2","result":"maybe"} → comment "runner: bad session event: result …"; run goes on to the good line */ }
#[tokio::test] async fn moving_the_ticket_away_cancels_without_killing_the_session() {}
#[tokio::test] async fn session_that_dies_at_start_is_session_lost() {}
#[tokio::test] async fn the_retry_after_a_lost_start_uses_a_fresh_uuid_when_no_session_start_was_seen() { /* second start argv has --session-id <new uuid>, KeptSession.id replaced */ }
#[tokio::test] async fn a_follow_up_run_starts_its_events_at_the_current_file_size() { /* old given{2}/step_done{2} are not replayed */ }
#[tokio::test] async fn a_restart_while_steering_starts_the_session_bare() { /* start argv has no NEXT_COMMAND; same for ask_before */ }
#[tokio::test] async fn session_start_with_a_new_id_updates_the_kept_session() { /* source clear → KeptSession.id/transcript new, step_start 0 */ }
#[tokio::test] async fn held_messages_survive_the_run_start_reset() { /* queue non-empty → controls() ends with Reset, SetSteering */ }
```

- [ ] **Step 3: Run** `cargo test --test runner`. Expected: the new tests FAIL.
- [ ] **Step 4: Implement** per Interfaces. `end_exec`'s Claude-report branch, `open_inbox`, `close_inbox`, `check_question`, `read_report` and `report_line*` stay, for plans saved before this change. Their removal is Task 15.
- [ ] **Step 5: Run** `cargo test`. Expected: PASS.
- [ ] **Step 6: Commit** `git commit -am "feat: runner gives Claude steps to one interactive session"`

### Task 8: Questions through `ask_owner`, answers in the session

**Files:**
- Modify: `src/runner.rs` (`run_prompt` handles `AskOwner`; `Runner::answer`; `wait_answer` reads the session view)
- Modify: `src/runner_state.rs` (`Asked`: `job` becomes the step ID for interactive records; doc updated)
- Test: `tests/runner.rs`, `tests/api.rs`, `tests/mcp.rs`

**Interfaces:**
- Consumes: `SessionView.asked` / `.answer` (Task 3), `SessionCtl::type_text` (Task 4), `Runner::ask`, `answer_if`, `Question`.
- Produces:
  - On `AskOwner{step, question}`: save `Asked { job: step, session_id: uuid, text: question, choices: vec![], answer: None, session_cost_usd: 0.0 }` on the record (the view's `asked` is set by the `AskOwner` apply rule, Task 3), then `ask(...)` (the ticket goes needs_you). The step clock stops (Task 10).
  - An answer typed in the session (`Prompt{answer:true,text}`) is written with `answer_if(id, text, OWNER)` (history `answered: …`), and the ticket goes back to working.
  - `Runner::answer(id, text)` keeps its checks and its errors (`Empty`, `TooLong`, `NoRun`, `NotWaiting`) and saves the answer on the record. The run task then types it with `type_text` once `view.idle`, and sets the ticket working with `answer_if`. If a `Prompt{answer:true}` arrives first (the owner typed too), the record's answer is dropped and nothing is typed.
  - `QUESTION_UNREADABLE`, `QUESTION_NO_SESSION` and `SESSION_LOST` are `pub` and still used (`check_question`, `answer_lost`); leave them as they are and delete them in Task 15.
  - `waits_for_answer` is updated: an interactive plan (`plan.interactive`) whose current step's ID equals `asked.job` (the step ID) waits, so a restart while asked does not lose the ticket as `LOST_RUN` (Task 12 tests it).

- [ ] **Step 1: Write the failing tests:**

```rust
#[tokio::test] async fn ask_owner_sets_needs_you_with_the_question() {}
#[tokio::test] async fn an_answer_typed_in_the_session_resumes_and_is_in_history() {}
#[tokio::test] async fn answer_from_the_api_is_typed_once_the_session_is_idle() { /* sim.typed(id) == ["yes, use v2"] after a stop event */ }
#[tokio::test] async fn answer_given_twice_is_typed_once() { /* api answer, then owner types → typed() is empty or one entry; history has one answered line */ }
#[tokio::test] async fn done_ticket_refuses_an_answer() {}
```

- [ ] **Step 2: Run** `cargo test --test runner ask_ answer_`. Expected: FAIL.
- [ ] **Step 3: Implement** per Interfaces.
- [ ] **Step 4: Run** `cargo test`. Expected: PASS.
- [ ] **Step 5: Commit** `git commit -am "feat: ask_owner questions and answers through the session"`

### Task 9: Steering, hand-back and "ask before each step"

**Files:**
- Modify: `src/runner_state.rs` (`TicketState.ask_before: bool` with `#[serde(default, skip_serializing_if = "is_false")]`; `StepProgress` gains `steering: bool`, `held: bool`, `ready: Option<String>`)
- Modify: `src/runner.rs` (`Runner::hand_back`, `Runner::set_ask_before`, give-time logic)
- Modify: `src/http.rs` (routes `POST /tickets/{id}/next` and `POST /tickets/{id}/ask-before` with body `{"on": bool}`; step JSON gains the three fields)
- Test: `tests/runner.rs`, `tests/api.rs`

**Interfaces:**
- Produces:
  - `pub fn steering_line(p: &StepProgress) -> Option<String>` in `runner_state.rs`, with exact copy: steering → `◆ you're steering · step {n} ready: {name}`, or `◆ you're steering` when nothing is ready yet; held, not steering → `◆ step {n} ready: {name} · /next to start it`; otherwise None.
  - `pub enum HandBack { Typed, Cleared }` and `pub enum HandBackError { NoSession, Done, Store(String) }` (no `Busy`: a busy session gives `Cleared`). `pub async fn hand_back(&self, id: &str) -> Result<HandBack, HandBackError>`: `Control::ClearSteering`, then type `NEXT_COMMAND` if `view.idle` (`Typed`), otherwise `Cleared` (the Stop hook hands over at the next stop). HTTP: 200 `{"handed_back":"typed"|"cleared"}`, 409 for `NoSession` and for `Done`.
  - `pub async fn set_ask_before(&self, id: &str, on: bool) -> Result<(), String>` writes `TicketState.ask_before` and, when a session is live, `Control::Hold(on)`. Every give writes `Hold(ticket.ask_before)` before `Next`.
  - Give-time rule in `run_prompt`: after `Control::Next`, type `NEXT_COMMAND` only if `view.can_type() && !ask_before`. Otherwise `show_step` sets `ready = Some(step name)` and `steering`/`held`, and the run waits for `Given`.
  - A report during steering is judged at once (Task 7's mapping). The next step's `Next` is written and only waits for `/next`.

- [ ] **Step 1: Write the failing tests:**

```rust
#[tokio::test] async fn a_prompt_event_during_a_step_pauses_the_next_give() { /* emit prompt{steering:true} then step_done: next Next written, typed() has no NEXT_COMMAND; step_of(id).steering && ready == Some("review") */ }
#[tokio::test] async fn hand_back_types_next_into_an_idle_session() {}
#[tokio::test] async fn hand_back_while_busy_only_clears_steering() { /* controls() ends with ClearSteering; typed() empty */ }
#[tokio::test] async fn ask_before_holds_every_step_until_next() { /* Hold(true) before each Next; no NEXT_COMMAND typed; given only after hand_back */ }
#[tokio::test] async fn a_report_made_while_steering_is_judged_at_once() { /* agent step_done pass while steering → after-step shell job runs before /next */ }
#[tokio::test] async fn typing_waits_for_a_stop_after_the_last_prompt() { /* prompt event, no stop yet → nothing typed; stop → typed */ }
#[test] fn steering_line_texts() { /* the three exact strings */ }
```

  In `tests/api.rs`: `next_endpoint_hands_back_and_refuses_without_a_session` and `ask_before_endpoint_sets_the_switch`.
- [ ] **Step 2: Run** `cargo test --test runner steering hand_back ask_before typing_`. Expected: FAIL.
- [ ] **Step 3: Implement** per Interfaces.
- [ ] **Step 4: Run** `cargo test`. Expected: PASS.
- [ ] **Step 5: Commit** `git commit -am "feat: steering, hand-back and ask before each step"`

### Task 10: Timeouts, budget, cost and usage limits

**Files:**
- Modify: `src/runner.rs` (`run_prompt` clock and tally; `limit_hit` and `pause_clean` for prompt steps)
- Modify: `src/session_ctl.rs` (`files_argv`, `SessionCtl::files(sandbox, dir) -> Result<Vec<(String, u64)>, OshError>`, running `mh.py files <dir>`)
- Test: `tests/runner.rs`

**Interfaces:**
- Consumes: `Tally`, `is_usage_limit` (Task 5), `SessionCtl::slice`, `SessionView.steer_windows`.
- Produces:
  - Clock: `SessionRun.step_secs` grows by the wall time between polls while `given == this step && !steering && asked.is_none()`, and is saved with the record. At `step_secs >= max_secs` the step is `Fatal(End::Blocked(format!("stage {name} ran out of time ({max} s)")))`.
  - Tally: every 30 s and at the report, read `slice(transcript, tally_offset, 1 MiB)` (repeating while `next < size`), and `tally.add_line(line, &view.steer_windows)` (a window still open is passed as `(since, now)`). `SessionRun` gains `tally_offsets: BTreeMap<String, u64>` (the main transcript plus each sub-agent file; a new file starts at 0). Sub-agent files are found by `SessionCtl::files` on the sub-agent dir (conditional on Task 1 (g): expected the transcript path without `.jsonl`, plus `/subagents`), and each is sliced into the same `Tally`. `plan.spent_usd += tally.usd` at the report. `budget.max_usd` reached gives `Fatal(End::Blocked(format!("{name} hit its budget (~${x:.2}, estimate)")))`.
  - At the report, the comment `runner: {step}: {turns} turns, ~${usd:.2} (estimate, with sub-agents)`.
  - Usage limit: `ApiError` with `is_usage_limit(Some(&error), last isApiErrorMessage line)` → `limit_hit` (the record saved, the context paused, the same comment as today) → `StepFail::Again`. Once the pause is over, the step is given again with `Control::Next{ prompt: continue_prompt(id) }` and `NEXT_COMMAND` is typed. An `ApiError` that is not a limit gets the comment `runner: {step}: Claude API error, the step waits for the owner` and the run waits (the owner steers or `/next`s).
  - `--max-turns` and `--max-budget-usd` are never passed, and `Budget.max_turns` is ignored.

- [ ] **Step 1: Write the failing tests:**

```rust
#[tokio::test(start_paused = true)] async fn max_secs_blocks_and_leaves_the_session() {}
#[tokio::test(start_paused = true)] async fn the_clock_stops_while_steering_or_asked() {}
#[tokio::test] async fn step_budget_counts_usage_without_steering_turns() { /* sim.session_file lines with usage inside and outside a steer window */ }
#[tokio::test] async fn sub_agent_files_are_tallied_with_their_own_offsets() { /* usage in subagents/*.jsonl counts once; the comment says "with sub-agents" */ }
#[tokio::test] async fn budget_passed_blocks_and_gives_no_more_steps() {}
#[tokio::test] async fn usage_limit_pauses_the_context_then_gives_the_step_again() { /* controls(): Next(agent prompt), Next(continue_prompt("2")) */ }
#[tokio::test] async fn spent_usd_reaches_the_run_budget_check() { /* run_max_usd stops a retry as today */ }
```

- [ ] **Step 2: Run** `cargo test --test runner max_secs clock budget usage_limit spent_usd`. Expected: FAIL.
- [ ] **Step 3: Implement** per Interfaces.
- [ ] **Step 4: Run** `cargo test`. Expected: PASS.
- [ ] **Step 5: Commit** `git commit -am "feat: step timeouts, budgets and usage limits from the session file"`

### Task 11: History from the session file

**Files:**
- Modify: `src/transcripts.rs` (`StepMeta.format`; a writer from slices)
- Modify: `src/live.rs` (`ClaudeParser` reads session-file lines: it skips `summary`, `file-history-snapshot` and `system`, skips lines with `isMeta: true`, and maps `isSidechain: true` lines to their agent)
- Modify: `src/runner.rs` (`spawn_save` for prompt steps copies `step_start..` of the session file through the runner's `SessionCtl`, since `OutputReader` has no exec; update the doc comments of `start_with` and `set_save_osh`, which say saves read through the followers' client)
- Test: `src/transcripts.rs` unit tests, `tests/runner.rs`

**Interfaces:**
- Produces:
  - `StepMeta` gains `#[serde(default = "stream")] pub format: String`, `"stream"` (old headless stdout) or `"session"`. `job` holds the step ID for session copies.
  - `fn save_session_slice(&self, transcripts: &Transcripts, id: &str, run_start: &str, index: usize, path: &str, from: u64, meta: StepMeta) -> Result<(), String>` reads `slice` chunks of 1 MiB until `next >= size`, into `Transcripts::writer`. It is spawned like `spawn_save`, and `wait_idle` waits for it.
  - `read_page` is unchanged: both formats go through `ClaudeParser`.

- [ ] **Step 1: Write the failing tests:**

```rust
#[test] fn session_fixture_parses_to_text_tool_and_user_events() { /* tests/fixtures/session/session-2.1.332.jsonl → at least one Text, Tool, User; no event from summary lines */ }
#[test] fn old_stream_json_copies_still_read() { /* an existing saved-step test file, StepMeta without format → reads as before */ }
#[tokio::test] async fn each_prompt_step_saves_its_slice_of_the_session_file() { /* runs/<id>/<started>/run.json lists the agent step with format "session" */ }
```

- [ ] **Step 2: Run** `cargo test session_fixture old_stream each_prompt_step`. Expected: FAIL.
- [ ] **Step 3: Implement** per Interfaces.
- [ ] **Step 4: Run** `cargo test`. Expected: PASS.
- [ ] **Step 5: Commit** `git commit -am "feat: history from Claude's session file"`

### Task 12: Restart recovery and cleanup

**Files:**
- Modify: `src/runner.rs` (`resume`, `resume_ticket`, `resumed`, `clean_done`)
- Test: `tests/runner.rs`

**Interfaces:**
- Produces:
  - A record with `plan.interactive` and a current `Action::Prompt` step resumes with no osh job. `rereadable` in `resume` counts it as resumable even when `rec.job` is none. The run cancels the old `tail_job`, starts a new tail from `events_offset`, applies any events it missed (a report arrives once, because the offset moves past applied lines in the same save), and goes on in `run_prompt`. In `run_prompt`, on resume, write `Next` only when `view.given != Some(step id)` and no report is held for it.
  - `alive == false` after a restart means `Start::Resume` with the kept UUID when the step is next given. `Start::New` is never used when `KeptSession` exists.
  - A record whose current step is an old `Exec` with `claude: true` (saved before Task 7) is blocked `format!("{LOST_RUN} (stage {name}): millhouse was upgraded while the step ran; queue the ticket again")` and forgotten.
  - `CLEANUP_SCRIPT` is called with the ticket id as `$4` (done in Task 4), so a done ticket's tmux session goes.
  - A retry after `SESSION_START_LOST` with no `session_start` seen starts `New` with a fresh UUID (Task 7); `Resume` only once a session file exists.
  - `waits_for_answer` (Task 8) lets a restart while `asked` keep the ticket in needs_you.

- [ ] **Step 1: Write the failing tests:**

```rust
#[tokio::test] async fn restart_mid_step_follows_events_from_the_saved_offset() {}
#[tokio::test] async fn restart_after_report_judges_it_once() { /* one "→ in_review" history entry, one usage comment */ }
#[tokio::test] async fn restart_with_next_written_types_next_once() {}
#[tokio::test] async fn gone_session_is_resumed_and_the_step_given_again() { /* sim.kill(id); start argv has --resume <uuid>, never a second --session-id */ }
#[tokio::test] async fn a_record_from_the_headless_runner_is_blocked_as_lost() {}
#[tokio::test] async fn restart_while_asked_keeps_the_ticket_needs_you() { /* Asked.job == step ID, plan.interactive → not blocked LOST_RUN */ }
#[tokio::test] async fn done_ticket_cleanup_kills_its_session() { /* cleanup argv.last() == id */ }
```

- [ ] **Step 2: Run** `cargo test --test runner restart_ gone_session a_record_from done_ticket_cleanup`. Expected: FAIL.
- [ ] **Step 3: Implement** per Interfaces.
- [ ] **Step 4: Run** `cargo test`. Expected: PASS.
- [ ] **Step 5: Commit** `git commit -am "feat: restart recovery for interactive sessions"`

### Task 13: Messages and follow-ups through the session

**Files:**
- Modify: `src/runner.rs` (`deliver`, `route`, `after_run`; `run_quick`, `quick_turn` and their kin no longer reachable)
- Modify: `src/inbox.rs` (`Sent::Held` added; `SlashCommand` kept until Task 15; a message with `agent` set is refused with `MessageError::BadAgent`, text "sub-agents are reached through the session")
- Modify: `src/mcp.rs`, `src/http.rs` (`Held` answers 202 `{"status":"held"}`, the shape HEAD's `sent|queued|started` reply uses, and the MCP text "held: it will be typed when the agent stops"; the `mode` doc says `quick` types into the session without a run)
- Test: `tests/runner.rs`, `tests/api.rs`, `tests/mcp.rs`

**Interfaces:**
- Produces:
  - `Sent::Held` (new variant): the message was queued and will be typed at the next idle stop.
  - Routing, in this order: `done` → `Done`; `needs_you` → `NeedsYou`; `working`/`queued` → typed if `view.idle` (owner messages need `idle` only, not `can_type()`; it counts as steering, `Sent::Sent`), else pushed onto `TicketState.queue` + `Control::SetSteering` (`Sent::Held`), including a `working` ticket still in `prepare` or a `queued` one with no `KeptSession` yet; then no `KeptSession` → `NoSession`; then `in_review`/`blocked`/`backlog` by mode. At each idle `stop` event with a non-empty queue the runner types all held messages as one paste, joined by a blank line, with one Enter, before anything else; if `asked` is pending at that stop, the paste is the answer (`mh.py` reads it as one). For `in_review`/`blocked`/`backlog`: `Mode::FollowUp` → `start_follow_up` as today; `Mode::Quick` → start or resume the session, then type it (`Sent::Sent`). The `/` ban goes: a message may start with `/`.
  - Images: staged with `stage_images`. The typed text is the message text, then one line per image: `[image: <sandbox path of the staged file>]`. The share copy is kept until the ticket is done.
  - A follow-up run: `follow_up_plan` gives `FOLLOW_UP` as `Action::Prompt{kind: FollowUp}` to the kept session (resumed if gone), then `check-result` and the `after` steps. Its prompt is `FOLLOW_UP_LEAD` + the message + `RULE_REPORT_AGENT` + the PR line.
  - `TicketState.queue` holds the held messages and the follow-up's first message, and is drained when typed; there is no second queue.

- [ ] **Step 1: Write the failing tests:**

```rust
#[tokio::test] async fn message_to_an_idle_working_session_is_typed_and_steers() {}
#[tokio::test] async fn message_to_a_busy_session_is_held_and_typed_at_the_next_stop() { /* Sent::Held; controls() has SetSteering; after stop typed() has the text; no Next given */ }
#[tokio::test] async fn a_second_message_to_an_idle_steered_session_is_typed() { /* view.idle, steering already set → typed, not held */ }
#[tokio::test] async fn a_message_to_a_working_ticket_still_in_prepare_is_held() { /* no KeptSession yet → Sent::Held, not NoSession; same for queued */ }
#[tokio::test] async fn several_held_messages_are_typed_as_one_paste() { /* typed() has one entry: "a\n\nb" */ }
#[tokio::test] async fn held_messages_typed_while_asked_are_the_answer() {}
#[tokio::test] async fn a_message_with_an_agent_is_refused_with_bad_agent() {}
#[tokio::test] async fn follow_up_gives_the_message_to_the_same_session() { /* start argv --resume <kept uuid>; Next kind follow_up; ends in_review */ }
#[tokio::test] async fn quick_mode_types_into_the_session_without_a_run() { /* status stays in_review; typed() has the text */ }
#[tokio::test] async fn a_message_may_start_with_a_slash() {}
#[tokio::test] async fn images_are_typed_as_sandbox_paths() {}
```

  `tests/api.rs`: `message_to_a_busy_session_is_202_held` (body `{"status":"held"}`).
- [ ] **Step 2: Run** `cargo test --test runner message_ follow_up_gives quick_mode a_message_may images_are`. Expected: FAIL.
- [ ] **Step 3: Implement** per Interfaces.
- [ ] **Step 4: Run** `cargo test`. Expected: PASS.
- [ ] **Step 5: Commit** `git commit -am "feat: owner messages and follow-ups go to the session"`

### Task 14: Interim clients (terminal app and web)

**Files:**
- Modify: `src/http.rs` (`POST /tickets/{id}/session` → `Runner::ensure_session(id) -> Result<(String /* sandbox */, String /* tmux name */), HandBackError>`, which starts or resumes the session bare (`start_argv` with `first: None`) so no step is given and is refused for `done` or with no `KeptSession`)
- Modify: `src/runner.rs` (`ensure_session`)
- Modify: `src/tui/tmux.rs` (`attach_argv(sandbox: &str, ticket: &str, narrow: bool) -> Vec<String>` = `tmux split-window -h|-v openshell sandbox exec -n <sandbox> --tty -- tmux attach -t =<ticket>`; `attach(...)`; `claude_argv`, `claude`, `split_argv` and `split_live` removed)
- Modify: `src/tui/input.rs` (`L` in the live part and `F` removed; `Enter` in the live part, not zoomed → `AttachSession`; `p` → `HandBack`; `a` → `ToggleAskBefore`; key help updated)
- Modify: `src/tui/actions.rs`, `src/tui/client.rs` (`Api::ensure_session`, `Api::hand_back`, `Api::ask_before`; the message reply parser accepts `{"status":"held"}` and the box shows "held: it will be typed when the agent stops")
- Modify: `src/tui/view/live.rs` (border title shows `steering_line`; the Claude step body shows `enter: open the agent's session · p: hand back (/next) · a: ask before each step [on|off]`)
- Modify: `web/src/lib/live.ts`, `web/src/lib/Live.svelte`, `web/src/lib/live.test.ts`, `web/src/lib/types.ts` (`MessageReply` status gains `'held'`)
- Remove: `millhouse follow`'s `--agent` (the relay picker) only if Task 15 removes the relay; keep the `follow` command for shell-step output.

**Interfaces:**
- Consumes: `steering_line` and the `StepProgress.{steering,held,ready}` JSON (Task 9), the `/next`, `/ask-before` and `/session` routes.
- Produces (web): `StepEvent` gains `steering?: boolean`, `held?: boolean`, `ready?: string | null`. `export function steeringText(step: StepEvent | null): string | null` returns the same three strings as `steering_line`. Live.svelte shows that banner, a "Hand back (/next)" button (POST `/api/tickets/{id}/next`, shown when steering or held), an "ask before each step" checkbox (POST `/ask-before`), and for a Claude step the note "The agent works in its own Claude Code session. Open it from the terminal app (enter on the live part)." Shell-step output, the message box (a 202 held reply shown as "held: it will be typed when the agent stops") and saved runs stay.

- [ ] **Step 1: Write the failing tests:**

```rust
// src/tui/tmux.rs
#[test] fn attach_argv_targets_the_ticket_session_exactly() { /* ends with ["--","tmux","attach","-t","=T-1"]; refuses a bad ticket id */ }
// src/tui/view/tests.rs
#[test] fn live_border_shows_the_steering_line() {}
// src/tui/input.rs tests
#[test] fn enter_in_live_attaches_and_l_f_are_gone() {}
```

```ts
// web/src/lib/live.test.ts
it('steeringText matches the server copy', () => { /* three cases */ })
```

  `tests/api.rs`: `session_endpoint_starts_or_finds_the_session`.
- [ ] **Step 2: Run** `cargo test attach_argv live_border enter_in_live session_endpoint` and `pnpm --dir web test`. Expected: FAIL.
- [ ] **Step 3: Implement** per Interfaces.
- [ ] **Step 4: Run** `just check`. Expected: PASS.
- [ ] **Step 5: Commit** `git commit -am "feat: attach to the agent's session from the terminal app; steering banner on the web"`

### Task 15: Remove the headless path

**Files:**
- Delete: `src/inbox.rs`. Move `NewImage`, `ImageIn`, `image_type`, `image_ext`, `image_name`, `check_images`, `size_text`, `image_label`, `label_name`, `MAX_IMAGES`, `MAX_IMAGE_BYTES`, `MESSAGE_BODY_BYTES`, `Sent` and `MessageError` (without `SlashCommand`, `Unsent`, `MaybeUnsent`; `BadAgent` and `Message.agent`/`Queued.target` stay, the field only for reading and refusing) to `src/images.rs`, and fix the imports. Also delete the `pub` constants `QUESTION_UNREADABLE`, `QUESTION_NO_SESSION` and `SESSION_LOST`.
- Modify: `src/playbook.rs`: remove `STEP_SCRIPT`'s result and question arguments (shell steps get `sh -c STEP_SCRIPT sh <dir> cmd…`), `CLAUDE_STEP_SCRIPT`, `CLAUDE_IMAGE_STEP_SCRIPT`, `takes_messages`, `with_first_images`, `plain_first_line`, `answer_argv`, `claude_argv`, `plain_claude_argv`, `quick_plan`, `QUICK_TURN`, `rule_result`, `rule_verdict`, `rule_question`, `judge_verdict`, `ClaudeReport`, `parse_report`, `classify`, `Usage`, `usage_line`, `parse_question`, `TicketFiles::{result, step_result, quick_result, question, inbox}`, `Action::Exec.verdict` (kept as `#[serde(default)]` for reading), and the `settings.json`/`stop-hook.sh` heredocs and `rm -f result.json …` in `PREPARE_SCRIPT`. Rename `*_v2` prompts to the plain names. `legacy_plan` stays only to read records from before playbooks, and the resume path blocks them as in Task 12.
- Modify: `src/runner.rs`: remove `end_exec`'s Claude branch, `open_inbox`, `close_inbox`, `check_question`, `read_report`, `report_line*`, `ReportScan`, `wait_job`'s inbox mode, `flush_queue`, `scan_output`, `append_message`, `count_inbox`, `run_quick` and every `quick_*`, `keep_cancelled`, `first_line_read`, `first_images`, `judge_result`, `read_result`, the `QUICK_*`, `INBOX_POLL`, `MESSAGE_COUNT_*`, `RECOUNT_IDLE_POLLS`, `REPORT_MAX_BYTES` and `LINE_MAX_BYTES` constants, and the `inboxes` map.
- Modify: `src/runner_state.rs`: `QuickTurn` and `TicketState.quick` stay deserialisable (`#[serde(default, skip_serializing)]`) and are dropped on load. `Mode::Quick` stays (API).
- Modify: `src/live.rs`: remove relay parsing (`RelayTo`) and `FirstLine::Owner`-only replay handling. `src/follow.rs`: `subscribe(job)` loses its `claude` flag; shell output only. `src/tui/agents.rs` keeps listing sub-agents only from saved session files.
- Modify: `src/osh.rs`: `FakeTransport::answer_no_question` removed.
- Modify: `README.md` / `docs/` where they describe the inbox, quick turns, `L`/`F` or result files.

**Interfaces:**
- Consumes: everything above. Produces nothing new.

- [ ] **Step 1: Write the failing test** `tests/runner.rs::no_headless_flags_are_ever_sent`: across a full run with retries, no `sandbox_exec` argv contains `-p`, `--input-format`, `--replay-user-messages`, `--max-turns`, `--max-budget-usd`, `result.json` or `question.json`. Add `prepare_writes_no_result_file_hook` in `src/playbook.rs`.
- [ ] **Step 2: Run** them. Expected: FAIL (`PREPARE_SCRIPT` still writes `stop-hook.sh` and removes `result.json`).
- [ ] **Step 3: Delete** per Files. Every `#[expect(dead_code, reason = "removed in Task 15")]` must be gone: `grep -rn "removed in Task 15" src tests` prints nothing.
- [ ] **Step 4: Run** `just check`. Expected: PASS.
- [ ] **Step 5: Commit** `git commit -am "refactor: remove the headless inbox path"`

---

## Self-review notes

- Spec coverage: §1 is Tasks 4, 7 and 12. §2 is Tasks 6, 7 and 10. §3 is Tasks 2, 3 and 7. §4 is Tasks 2 and 9. §5 is Tasks 2, 8, 9 and 13. §6 (interim) is Task 14. §8 is Tasks 5 and 10. §9 is Tasks 11 and 13. §10 is Task 12. §11 is Tasks 13 and 15. §7 and §9b are out of scope.
- Type names are used consistently from the task that defines them on: `SessionEvent`, `Stamped`, `SessionView`, `Report`, `Verdict`, `SessionRun`, `Tally`, `PromptKind`, `Control`, `Start`, `SessionCtl`, `SessionSim`, `AutoReply`, `HandBack`, `HandBackError`, `NEXT_COMMAND`, `CONTINUE_PROMPT`, `SESSION_START_LOST`.
