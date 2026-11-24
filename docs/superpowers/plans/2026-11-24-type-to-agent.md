# Type to the Agent Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** The owner can type to a running Claude step from the TUI (terminal user interface), the web board and MCP (Model Context Protocol), and the live part shows the session the way Claude Code does.

**Architecture:** Every Claude step reads its stdin from a per-ticket inbox file through `tail -F`; the step's prompt is the inbox's first line. The runner appends the owner's messages to that file with one `exec_wait`, under a per-ticket lock, and ends the step itself (cancels the job) once a `result` has come and every line it wrote has been replayed on stdout. Part 2 enriches the live events (diffs, todo lists, result line counts) and redraws the TUI and web feeds as boxes.

**Tech Stack:** Rust (tokio, axum, rmcp, serde_json), ratatui 0.30 + crossterm, Svelte 5 + Vitest. No new dependencies.

**Spec:** `docs/superpowers/specs/2026-11-24-type-to-agent-design.md` (approved by the owner). Read it first; this plan only adds the decisions it leaves open.

## Global Constraints

- Claude step command, in this order: `claude -p --input-format stream-json --replay-user-messages --dangerously-skip-permissions [--settings /sandbox/.millhouse/settings.json] --output-format stream-json --verbose [--model M] [--effort E] [--max-turns N] [--max-budget-usd X]`. No prompt argument after `-p`.
- Inbox: `/sandbox/tickets/<id>/inbox.jsonl` (`TicketFiles::inbox()`); its fifo `/sandbox/tickets/<id>/inbox.jsonl.fifo`. One message per line: `{"type":"user","message":{"role":"user","content":"<text>"}}` made by `serde_json`, never by shell text.
- A replayed message is a stdout line with `"type":"user"` and `"isReplay":true` (checked today on claude 2.1.331: the replay of `{"type":"user","message":{"role":"user","content":"..."}}` came back as the same object plus `session_id`, `parent_tool_use_id`, `uuid`, `timestamp`, `"isReplay": true`; `tool_result` and skill-text `user` lines carry no `isReplay`).
- Message size: 1 to `ANSWER_MAX_CHARS` (4000) characters, not only blanks.
- Messages are taken only while a Claude step runs (agent, retry agent, instruction, skill). In `needs_you` the answer box is the way. Refusal after the end decision, verbatim: `the agent just finished; your message is kept as a comment`.
- `POST /api/tickets/:id/message {text}`: 202 `{"sent":true}`; 409 `{"error":"<reason>"}`; 400 for empty or over 4000 (as the answer route); 404 for an unknown ticket.
- MCP tool `message_agent(id, text)`.
- TUI: `i` opens the message box in the live part; `enter` sends, `shift-enter` new line, `esc` closes.
- Live view (Part 2): your messages `› text` in their own colour; tool calls as boxes with name and main argument; `Edit`/`Write` diff, red removed and green added, up to 20 lines then `+N more`; `TodoWrite` with `☐` / `◐` / `☑`; tool output collapsed to 3 lines with `+N lines`; `enter` on a box in the zoomed live part expands it; helpers as today.
- House rules: `just check` is the gate (fmt-check, clippy `-D warnings`, `cargo test`, `pnpm --dir web test`, `pnpm --dir web check`). Every sandbox command runs under `timeout -k 5 60`. Never `--no-verify`. No background shells left running. Commits end with `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`.

## Review Focus

Most likely first. Each line has its test in the named task.

- Claude ends by itself (turn or budget limit, crash) with messages still unread: each unread message becomes an owner comment, none is silently dropped (Task 4, `messages_unread_when_the_step_ends_are_kept_as_comments`).
- A message sent in the first seconds of a step, before the step script has written the inbox: refused as "starting", nothing appended, so it cannot be lost to the script's truncation (Task 4, `a_message_before_the_prompt_is_replayed_is_refused_as_starting`).
- The server restarts while a step with messages runs: after the restart the runner counts the inbox's lines, still ends the step on its `result`, and takes messages again (Task 3, `a_step_followed_again_after_a_restart_counts_the_inbox_and_ends_on_its_result`).
- osh refuses or times out the append: the owner is told it was not sent and the count is not raised, so the step can still end (Task 4, `an_append_osh_cannot_do_is_not_counted`).
- Message text with newlines, quotes, `$(...)`, `\u0000`-style control characters or 4000 multi-byte characters: one JSON line, passed as an argument, replayed verbatim; 4001 characters is 400 (Task 2 `user_line_is_one_json_line_for_any_text`, Task 5 `message_route_refuses_empty_and_over_long_text`).

---

## Decisions taken here (the spec leaves them open, the code answers them)

1. **Feeder (spec conflict).** The spec's `tail -n +1 -F inbox.jsonl | claude …` would never end when claude exits by itself: `tail -F` only notices the closed pipe on its next write. Claude does exit by itself (probe today: `--max-turns 1` gave `result` `error_max_turns` and exit 1 with stdin still open). So the step script runs `tail` in the background into a fifo, runs claude in the foreground from it, and kills `tail` when claude exits (script in Task 3).
2. **Cancel ends tail and claude.** osh's `CANCEL` signals the wrapper, every descendant (found through `/proc` parent links) and everything in its session, each by pid, TERM then KILL after 3 s (`oh-my-openshell/tui/core/src/jobs.rs:270-329`; jobs start under `setsid`, `jobs.rs:217-235`). Both processes are descendants of the step's `sh`. Task 3 still checks it in a real sandbox.
3. **Start race.** `exec_start` returns before the step script has written the inbox; an append in that window could be truncated away. The runner takes messages only once the prompt's replay (`isReplay`) has appeared on stdout; before that a send gets 409 `the agent is starting; try again in a few seconds`.
4. **Poll rate.** The runner polls every `poll_secs` (default 30, `src/config.rs:126`). A step with an inbox is polled every `min(poll, INBOX_POLL)`, `INBOX_POLL = 5 s`, reading `job_status` and the new stdout each time.
5. **Judging an ended step.** `end_exec` only reads a report when `info.state == JobState::Exited` (`src/runner.rs:1964`). A step the runner ends is followed as `JobInfo { state: Exited, exit_code: Some(0) }` when its last `result` has outcome `success`, else `Some(1)`; the report, question and verdict are then read exactly as today.
6. **Restart.** The runner does not know how many lines it wrote before a restart: it reads `wc -l < inbox` once (`COUNT_SCRIPT`) when it follows a job again. If that read fails it counts 1 (the prompt) and adds the note `runner: <step>: could not count the inbox after a restart`.
7. **History.** A delivered message is not written to the history (it is in the transcript, as a replay). A message refused after the end decision becomes an owner comment `message to the agent, kept (the agent had just finished): <text>`; one written but never replayed becomes `message to the agent, not read before the step ended: <text>`. Unread messages whose text is unknown (after a restart) give the runner note `runner: <step> ended with N message(s) unread`.
8. **Old saved plans.** A plan saved before this change keeps `claude -p <prompt>` in its argv: it runs and ends as today, and a message to it is refused as "no agent step is running on this ticket". `takes_messages(argv)` tells the two apart.
9. **Part 2 events.** The server sends a computed `diff` (Edit, Write) and `todos` (TodoWrite) on the `tool` event, and the total line count on `tool_result`, instead of the raw tool input: bounded in size, and the TUI and the web draw the same thing.
10. **Web visibility.** The live `step` event gains `claude: bool` (`#[serde(default)]`), so the web shows the message box only while a Claude step with a job runs. The TUI reads the same facts from `/api/runner` (`claude`, `job`).
11. **Known limit, not fixed.** `millhouse follow` (tmux pane) still stops at the last step's first successful `end`; a later turn after a message is not printed there.

## File Structure

- `src/inbox.rs` (new): message line, append and count scripts, the replay scan, the per-ticket `Inbox` state and `MessageError`. Pure, unit-tested.
- `src/playbook.rs`: the Claude step script and argv, `TicketFiles::inbox`, `answer_argv` for both argv forms.
- `src/runner.rs`: the inbox map, scanning in `wait_job`, ending a step, `Runner::message`.
- `src/runner_state.rs`, `src/http.rs`, `src/mcp.rs`: the messenger, the route, the tool.
- `src/live.rs`, `src/follow.rs`: `user` events; Part 2 diff, todos, line counts.
- `src/tui/…`: message box, key `i`; Part 2 feed drawing.
- `web/src/lib/…`: message box; Part 2 rows.

---

# Part 1: messages

### Task 1: `user` live events for replayed messages

**Files:**
- Modify: `src/live.rs:22-70` (Event), `src/live.rs:255-345` (`parse_line`), tests at the end of `src/live.rs`
- Modify: `src/follow.rs:58-80` (`seq_of`, `set_seq`), `src/http.rs:1157` (`step_event`)
- Modify: `src/tui/view/live.rs:180` (`event_lines`), `src/tui/follow.rs:38` (`render`), `src/tui/agents.rs:45` (`apply`), every `Event::Step { … }` literal (`src/live.rs:872`, `src/tui/client.rs:869`, `src/tui/follow.rs:309`, `src/tui/agents.rs` tests)
- Modify: `web/src/lib/types.ts:94-102`, `web/src/lib/Live.svelte` (`label`)

**Interfaces:**
- Produces: `Event::User { seq: u64, text: String }` (serialized `{"kind":"user","seq":N,"text":"…"}`), text cleaned with layout kept and cut to `TEXT_CHARS` (4000); `Event::Step` gains `#[serde(default)] claude: bool`. `ClaudeParser::feed` emits `User` only for `type: user` lines with `isReplay: true` and string `message.content` (an array content: the `text` blocks joined with `\n`).

- [ ] **Step 1: Write the failing tests** in `src/live.rs`:

```rust
#[test]
fn a_replayed_user_message_becomes_a_user_event() {
    let line = json!({"type":"user","message":{"role":"user","content":"stop and\nrun the tests"},"isReplay":true}).to_string();
    assert_eq!(parse(&line), vec![Event::User { seq: 1, text: "stop and\nrun the tests".into() }]);
}
#[test]
fn a_user_line_without_is_replay_gives_no_user_event() {
    let line = json!({"type":"user","message":{"role":"user","content":[{"type":"text","text":"skill body"}]}}).to_string();
    assert!(parse(&line).is_empty());
}
```
In `events_serialize_with_the_spec_field_names` add the `User` case `json!({"seq":7,"kind":"user","text":"hi"})` and give the `Step` case `claude: true` → `"claude":true`. In `src/tui/agents.rs` tests: `a_message_after_the_end_makes_the_main_agent_work_again` (apply `End` then `User`: `list()[0].state == AgentState::Working`).

- [ ] **Step 2: Run** `cargo test --lib live:: agents::` — Expected: FAIL (no variant `User`).
- [ ] **Step 3: Implement.** Add the variant and the `isReplay` branch in `parse_line`; `seq_of`/`set_seq` handle `User`; `step_event` sets `claude: p.claude`; `event_lines` draws `User` as one `Line` `› {first line}` in `theme::WORKING` (Part 2 redraws it); `follow::render` prints `› text`; `Agents::apply` sets `main_done = false` on `User`. Web: add `{ kind: 'user'; seq: number; text: string }` to `LiveEvent`, `claude: boolean` to the `step` member, and `case 'user': return \`› ${e.text}\`` in `label`.
- [ ] **Step 4: Run** `cargo test` and `pnpm --dir web test && pnpm --dir web check` — Expected: PASS.
- [ ] **Step 5: Commit** `git commit -m "Live: show replayed user messages as user events"`.

### Task 2: The inbox module

**Files:**
- Create: `src/inbox.rs` (with `#[cfg(test)] mod tests`); Modify: `src/lib.rs` (`pub mod inbox;`)

**Interfaces:**
- Consumes: `live::{ClaudeParser, Event}` (Task 1).
- Produces:
  - `pub fn user_line(text: &str) -> String` — `serde_json::json!({"type":"user","message":{"role":"user","content":text}}).to_string()`.
  - `pub const APPEND_SCRIPT: &str = r#"[ -f "$1" ] || { echo "no inbox" >&2; exit 3; }; printf '%s\n' "$2" >> "$1""#;` (`$1` inbox, `$2` line).
  - `pub const COUNT_SCRIPT: &str = r#"wc -l < "$1""#;`
  - `pub struct InboxScan` with `new() -> Self`, `feed(&mut self, chunk: &str)`, `replayed(&self) -> u32`, `ended(&self, written: u32) -> Option<bool>`: `Some(ok)` when a `result` (`Event::End`) came after the last replay and `replayed >= written`; `ok` is `outcome == "success"`. A replay clears the "result came" mark.
  - `pub struct Inbox { pub sandbox: String, pub path: String, pub step: String, written: u32, replayed: u32, accepting: bool, closing: bool, sent: Vec<String> }` with `new(sandbox, path, step, written: u32) -> Self` (not accepting, not closing), `admit(&self) -> Result<(), MessageError>` (`Finished` when closing, else `Starting` when not accepting), `wrote(&mut self, text: String)` (written + 1, text kept), `seen(&mut self, scan: &InboxScan) -> Option<bool>` (copies `replayed`; accepting once `replayed >= 1`; on `scan.ended(written) == Some(ok)` sets closing and returns `Some(ok)`), `close(&mut self) -> (u32, Vec<String>)` (sets closing; returns the unread count `written - replayed`, saturating, and the texts of the last that many `sent`, as many as are known).
  - `pub enum MessageError { Empty, TooLong, NoAgent, NeedsYou, Starting, Finished, Unsent(String), Store(String) }` with `Display`, exact texts: `the message is empty`, `a message is at most 4000 characters` (from `ANSWER_MAX_CHARS`), `no agent step is running on this ticket`, `the agent waits for your answer; use the answer box`, `the agent is starting; try again in a few seconds`, `the agent just finished; your message is kept as a comment`, `the message was not sent: {e}`, `{e}`.

- [ ] **Step 1: Write the failing tests** (`src/inbox.rs`), with `replay(t)` = a JSON user line with `"isReplay":true` and `result(sub)` = `{"type":"result","subtype":sub,"is_error":false}`:
  - `user_line_is_one_json_line_for_any_text`: for `"a\nb"`, `"\"q\" $(rm -rf /) `x`"`, `"\u{7}bell"`, `"é".repeat(4000)`: no `\n` in the line, and parsing it gives back `content == text` and `type == "user"`.
  - `the_append_script_passes_text_only_as_an_argument`: run `sh -c APPEND_SCRIPT sh <tmp>/inbox.jsonl <line>` with a line holding `$(touch <tmp>/pwned)`: file ends with `line + "\n"`, `<tmp>/pwned` does not exist; with no inbox file: exit 3, nothing created.
  - `a_result_after_every_replay_ends`: feed `replay(p)`, `replay(m)`, `result("success")`: `ended(2) == Some(true)`, `ended(3) == None`.
  - `a_replay_after_the_result_keeps_it_running`: feed `replay(p)`, `result`, `replay(m)`: `ended(2) == None`; then `result("error_max_turns")`: `ended(2) == Some(false)`.
  - `a_result_split_across_feeds_counts_once`: the same lines fed one byte at a time give the same `ended`.
  - `an_inbox_admits_only_while_accepting_and_open`: new → `Err(Starting)`; after `seen` with one replay → `Ok`; after `seen` returns `Some(_)` → `Err(Finished)`.
  - `close_names_the_unread_messages`: `new(.., 1)`, `wrote("a")`, `wrote("b")`, `seen` with 2 replays → `close() == (1, vec!["b"])`; an inbox made with `written = 3` and no `wrote` → `(3 - replayed, vec![])`.
- [ ] **Step 2: Run** `cargo test --lib inbox::` — Expected: FAIL (module missing).
- [ ] **Step 3: Implement** `src/inbox.rs` as specified (`InboxScan` wraps a `ClaudeParser`).
- [ ] **Step 4: Run** `cargo test --lib inbox::` — Expected: PASS.
- [ ] **Step 5: Commit** `git commit -m "Inbox: message lines, replay scan and per-ticket state"`.

### Task 3: Claude steps read the inbox; the runner ends them

**Files:**
- Modify: `src/playbook.rs:24-70` (`TicketFiles`), `:292` (scripts), `:395-456` (`plain_claude_argv`, `answer_argv`, `claude_argv`), its tests (`:1494-1560`, `:2337`, `:2511`, `:2543`, `:2913-3020`)
- Modify: `src/runner.rs:759-767` (`Inner`), `:1946-2036` (`end_exec`), `:2633-2666` (`follow_stage`), `:2725-2746` (`wait_job`)
- Test: `tests/runner.rs` (update `:285-300`; new section `// ---- Type to the agent ----`)

**Interfaces:**
- Consumes: `inbox::{user_line, COUNT_SCRIPT, InboxScan, Inbox}` (Task 2).
- Produces:
  - `TicketFiles::inbox(&self) -> String` = `"{dir}/inbox.jsonl"`.
  - `pub const CLAUDE_STEP_SCRIPT: &str` (below); argv of every new Claude step: `["sh","-c",CLAUDE_STEP_SCRIPT,"sh",<result>,<question>,<project dir>,<inbox>,<first line>,"claude","-p","--input-format","stream-json","--replay-user-messages","--dangerously-skip-permissions",…]`; `const FIRST_LINE_AT: usize = 8`.
  - `pub fn takes_messages(argv: &[String]) -> bool` — `argv.get(2) == Some(CLAUDE_STEP_SCRIPT)`.
  - `answer_argv(argv, session_id, answer) -> Option<Vec<String>>` (same signature): for an inbox argv, `argv[8] = user_line(&format!("The owner answered your question: {answer}"))` and `--resume <session_id>` appended; for the old form, unchanged behaviour.
  - `Runner` field `inboxes: Mutex<HashMap<String, Arc<tokio::sync::Mutex<Inbox>>>>` beside `applying`; `const INBOX_POLL: Duration = Duration::from_secs(5)`.
  - `wait_job(&self, id: &str, job: &str, inbox: Option<&Arc<tokio::sync::Mutex<Inbox>>>) -> Followed`; `follow_stage(.., resumed: bool, inbox: Option<&Arc<…>>)`.

The step script, exact text (POSIX, the sandbox shell is `dash`; no value is ever part of it):

```sh
rm -f -- "$1" "$2" && cd "$3" && export MILLHOUSE_RESULT_FILE="$1" MILLHOUSE_QUESTION_FILE="$2" || exit 1
inbox=$4 fifo=$4.fifo
printf '%s\n' "$5" > "$inbox" && rm -f -- "$fifo" && mkfifo -- "$fifo" || exit 1
shift 5
tail -n +1 -F -- "$inbox" > "$fifo" 2>/dev/null &
t=$!
"$@" < "$fifo"
s=$?
kill "$t" 2>/dev/null
rm -f -- "$fifo"
exit "$s"
```

- [ ] **Step 1: Check the feeder in a real sandbox.** Pick a ready sandbox from `timeout -k 5 60 openshell sandbox list` (`mh-p-t-0001` did not exist on 2026-11-24: "No sandboxes found."; queue any ticket to make one). Then:

```bash
S=<sandbox>
timeout -k 5 60 openshell sandbox exec -n "$S" -- sh -c 'command -v tail mkfifo setsid; tail --version 2>&1 | head -1; ls /proc/self >/dev/null && echo proc'
timeout -k 5 60 openshell sandbox exec -n "$S" -- sh -c 'd=$(mktemp -d); printf "a\n" > $d/i; mkfifo $d/f; tail -n +1 -F -- $d/i > $d/f 2>/dev/null & t=$!; (sleep 1; printf "b\n" >> $d/i) & head -n 2 < $d/f; kill $t; rm -rf $d'
```
Expected: three paths and `proc`; the second command prints `a` then `b` and returns. If `tail -F` is missing or prints nothing, use `tail -n +1 -f` in the script (and say so in the commit).

- [ ] **Step 2: Check that cancel ends both processes.** Start a long step-shaped job through osh's own `sandbox_exec` (any osh client, e.g. the osh TUI or its MCP tool) with argv `["sh","-c",CLAUDE_STEP_SCRIPT,"sh","/tmp/r","/tmp/q","/tmp","/tmp/inbox.jsonl","{}","sleep","600"]`, then `job_cancel` it and run `timeout -k 5 60 openshell sandbox exec -n "$S" -- sh -c 'for p in /proc/[0-9]*; do c=$(tr "\0" " " < $p/cmdline 2>/dev/null); case "$c" in *inbox.jsonl*|*"sleep 600"*) echo "$p $c";; esac; done'`. Expected: no line. A line left means cancel did not reach them: stop and ask the owner.
- [ ] **Step 3: Write the failing tests.** In `src/playbook.rs`: `claude_steps_read_the_prompt_from_the_inbox` (build_plan agent step: `argv[2] == CLAUDE_STEP_SCRIPT`, `argv[7] == tf().inbox()`, `argv[8]` parses with `message.content` containing `"Users cannot log in."`, `argv[9..14] == ["claude","-p","--input-format","stream-json","--replay-user-messages"]`, no argv entry equals the prompt); `answer_argv_puts_the_answer_on_the_first_line` (inbox argv: `r[8]` content is `"The owner answered your question: use -p flag"`, `r[r.len()-2..] == ["--resume","sess-1"]`, the rest equal); `legacy_plans_keep_the_prompt_argument` (`legacy_plan` agent: `!takes_messages`, `argv[7..9] == ["claude","-p"]`). Update the index-based asserts at `:2511`/`:2543` to `[9..11]` and `tests/runner.rs:290-300` to the new layout. In `tests/runner.rs` (helpers `replay(text)`, `result_line(subtype)`; the agent job's `job_status` keeps answering `running`):
  - `a_step_ends_when_its_result_follows_every_replay`: output `replay(prompt)` + `result_line("success")` → one `job_cancel` for `j-agent`, ticket `in_review`, the usage history line present.
  - `an_error_result_is_judged_as_a_failed_exit`: `result_line("error_during_execution")` with `is_error: true` → roadblock reason starts `stage agent failed with exit code 1`.
  - `a_step_followed_again_after_a_restart_counts_the_inbox_and_ends_on_its_result`: `working_with_record` on a running inbox job; the `COUNT_SCRIPT` exec answers `"2\n"`; output `replay(p)`, `replay(m)`, `result` → ends; with output `replay(p)`, `result` only → no `job_cancel` after 5 polls.
  - `a_plan_saved_before_the_inbox_runs_as_before`: record with an old-form argv, `job_status` running then exited 0 → no `job_output` call while it ran, no `job_cancel`, `in_review`.
- [ ] **Step 4: Run** `cargo test --lib playbook:: && cargo test --test runner` — Expected: FAIL.
- [ ] **Step 5: Implement.** `claude_argv` builds the inbox form (`plain_claude_argv` stays for `legacy_plan` only). In `end_exec`, before `follow_stage`: for `step.claude && takes_messages(argv)`, make an `Inbox` (`written = 1`, or the `COUNT_SCRIPT` result through `read_file`'s retry rule when `started.is_none()`), insert it in `inboxes`; after `follow_stage` returns (any way), remove it, `close()` it, and write the comments of Decision 7 (Task 4 tests them). `wait_job` with an inbox sleeps `retry.wait(poll.min(INBOX_POLL))`; on each `running` reply it reads stdout from its own offset with `job_output_from` until `more` is false (an error only skips this poll's read), feeds an `InboxScan`, and under the inbox lock calls `seen`; `Some(ok)` → drop the lock, `self.cancel(job)`, return `Followed::Ended(JobInfo { state: Exited, exit_code: Some(if ok {0} else {1}) }, true)`.
- [ ] **Step 6: Run** `cargo test` — Expected: PASS. Fix only `job_output` call-count asserts that the new reads change; no other test may change.
- [ ] **Step 7: Commit** `git commit -m "Runner: Claude steps read an inbox; the runner ends them after their result"`.

### Task 4: `Runner::message`

**Files:**
- Modify: `src/runner.rs` (new method after `answer`, `:1231`; `pub use crate::inbox::MessageError;`), `src/runner_state.rs:310-340` and `:575-600`, `src/runner.rs:3216` (`start_with`)
- Test: `tests/runner.rs`, `src/runner_state.rs` `status_tests`

**Interfaces:**
- Consumes: `inbox::{APPEND_SCRIPT, user_line, Inbox, MessageError}`, the `inboxes` map (Task 3).
- Produces:
  - `pub async fn message(&self, id: &str, text: &str) -> Result<(), MessageError>`.
  - `runner_state`: `pub type MessageFuture = Pin<Box<dyn Future<Output = Result<(), MessageError>> + Send>>; pub type Messenger = Arc<dyn Fn(String, String) -> MessageFuture + Send + Sync>;` a 10th `RunnerStatus` field `Arc<RwLock<Option<Messenger>>>`; `set_messenger(&self, Option<Messenger>)`, `messenger(&self) -> Option<Messenger>`; `set_stopped` clears it.

Order in `message`: `Empty`/`TooLong` → the ticket's inbox from the map, else read the ticket: `NeedsYou` if `needs_you`, else `NoAgent` (store error → `Store`) → lock the inbox → `admit()`: on `Finished` write the owner comment `message to the agent, kept (the agent had just finished): <text>` and return `Finished`; other errors return → one `exec_wait(sandbox, ["sh","-c",APPEND_SCRIPT,"sh",path,user_line(text)])`, no retry: exit 0 → `wrote(text)`, `Ok(())`; other exit → `Unsent(<stderr, trimmed, first 200 chars>)`; osh error → `Unsent(e.to_string())`. The end decision never holds the inbox lock while it cancels.

- [ ] **Step 1: Write the failing tests** (`tests/runner.rs`; a `GateCancel` transport wraps the fake and holds `job_cancel` until a `watch` opens):
  - `a_message_mid_turn_ends_the_step_after_one_result`: output `replay(p)` → `message(id,"also fix the README")` is `Ok`, the append exec's argv is `["sh","-c",APPEND_SCRIPT,"sh",f.inbox(),user_line("also fix the README")]`; output then `replay(p)`, `replay(m)`, `result` → one `job_cancel`, `in_review`, no `message to the agent` comment.
  - `a_result_with_an_unread_message_keeps_the_step_running`: after the send, output `replay(p)`, `result` → no `job_cancel` after 5 more `job_output` calls; then `+ replay(m) + result` → cancelled.
  - `a_message_after_the_end_decision_becomes_a_comment`: `job_cancel` gated; once it is called, `message` returns `Err(Finished)` and its `to_string()` is the spec text; the history has the owner comment `message to the agent, kept (the agent had just finished): late`; no append exec.
  - `a_message_before_the_prompt_is_replayed_is_refused_as_starting`: empty output → `Err(Starting)`, no append exec.
  - `a_message_with_no_claude_step_running_is_refused`: backlog ticket → `Err(NoAgent)`; `needs_you` ticket → `Err(NeedsYou)`; `"  "` → `Err(Empty)`; 4001 chars → `Err(TooLong)`.
  - `an_append_osh_cannot_do_is_not_counted`: append exec answers `Err(OshError::TimedOut(..))` → `Err(Unsent(_))`; output `replay(p)`, `result` → the step still ends (count stayed 1).
  - `messages_unread_when_the_step_ends_are_kept_as_comments`: send `m1`, then `job_status` answers exited 0 with output `replay(p)`, `result` → history has `message to the agent, not read before the step ended: m1`.
  - `resume_after_an_answer_still_works` (extend the existing answer test at `:4864`): the resumed exec's `argv[8]` content is `The owner answered your question: sqlite`, and a message to the resumed step is taken once its first line is replayed.
  - `status_tests::stopping_clears_the_messenger` in `src/runner_state.rs`.
- [ ] **Step 2: Run** `cargo test --test runner message && cargo test --lib runner_state` — Expected: FAIL.
- [ ] **Step 3: Implement** `message`, the messenger field and setters, and `status.set_messenger(Some(…))` in `start_with` beside `set_answerer`.
- [ ] **Step 4: Run** `cargo test` — Expected: PASS.
- [ ] **Step 5: Commit** `git commit -m "Runner: send the owner's messages into the running Claude step"`.

### Task 5: HTTP route and MCP tool

**Files:**
- Modify: `src/http.rs:407` (route), new handler after `answer_ticket` (`:771`); `src/mcp.rs:549-578` (tool after `answer_ticket`); `README.md` (Questions section, `:88-97`: a short "Type to the agent" part naming the route, the tool, `i` and the web box)
- Test: `tests/api.rs` (after `:910`), `tests/mcp.rs:110-133` and after `:536`

**Interfaces:**
- Consumes: `RunnerStatus::messenger()`, `MessageError` (Task 4).
- Produces: `POST /api/tickets/{id}/message` with body `{text}`; MCP `message_agent` taking `AnswerParams { id, text }`, description: `Send a message to the agent working on a ticket while one of its Claude steps runs (status working); the running session reads it as if typed into Claude Code (1 to 4000 characters). Returns {"sent":true}, or why it was not sent.`

- [ ] **Step 1: Write the failing tests.** `tests/api.rs` with a `fake_messenger(store)` like `fake_answerer` (Empty/TooLong as the real one; backlog → `NoAgent`; title `late` → `Finished`; else `Ok`):
  - `message_route_sends_with_202`: 202 and body `{"sent":true}`.
  - `message_route_refuses_with_409_and_the_reason`: backlog → 409, `error` contains `no agent step is running`; title `late` → 409, `error == "the agent just finished; your message is kept as a comment"`; `set_stopped` → 409 `not running`.
  - `message_route_refuses_empty_and_over_long_text`: `"  "` and 4001 × `x` → 400.
  - `message_route_404s_an_unknown_ticket`.
  - `tests/mcp.rs`: add `"message_agent"` to the tool list; `mcp_message_agent_sends_and_refuses` (`{"sent":true}`; `" "` → error with `empty`; no runner → `not running`).
- [ ] **Step 2: Run** `cargo test --test api message_route && cargo test --test mcp` — Expected: FAIL.
- [ ] **Step 3: Implement** the handler (unknown ticket via `store.get` first, as `answer_ticket`; `Store` errors logged, sent as internal) and the tool (same mapping, `self.tracked("message_agent", Some(id), …)`), plus the README lines.
- [ ] **Step 4: Run** `cargo test` — Expected: PASS.
- [ ] **Step 5: Commit** `git commit -m "HTTP and MCP: message the running agent"`.

### Task 6: TUI message box

**Files:**
- Modify: `src/tui/client.rs:396` (new `message`), `src/tui/actions.rs:31-66` (`ApiLike`), `:87-106` (`MessageBox`, `Overlay::Message`), `src/tui/input.rs` (`Action::Message`, `'i'`, `KEYS`), `src/tui/actions/overlays.rs:52` (keys), `src/tui/editor.rs` (`newline`), `src/tui/view.rs` (`agent_runs`, `HitMap::part`), `src/tui/view/overlay.rs` (`draw_message`), `src/tui/run.rs:742-747`
- Test: `src/tui/actions/tests.rs`, `src/tui/input/tests.rs`, `src/tui/view/tests.rs`, `src/tui/editor.rs` tests, `tests/tui_client.rs`

**Interfaces:**
- Consumes: the route (Task 5); runner entry fields `claude`, `job` (`src/tui/view.rs:191`).
- Produces: `Api::message(&self, id: &str, text: &str) -> Result<(), ApiErr>` (POST, `CALL_WAIT`, `check_id` first); `ApiLike::message` (same); `pub struct MessageBox { pub ticket: String, pub editor: Editor, pub error: Option<String> }`; `Overlay::Message(MessageBox)`; `Editor::newline(&mut self)` (split the line at the cursor, insert mode); `pub fn agent_runs(app: &App, id: &str) -> bool` (ticket `working`, runner entry `claude == true` and `job` a string); `HitMap::part(&self, p: Part) -> Option<Rect>`; `pub fn draw_message(f: &mut Frame, b: &MessageBox, live: Rect)` (a bordered box over the bottom of the live part, title ` message <id> `, the editor lines, the error in `theme::FAILED`, footer `enter sends · shift-enter new line · esc closes`; height = lines + 2, at most half the live part).

- [ ] **Step 1: Write the failing tests:**
  - input: `i_is_message` (`'i'` → `Action::Message`), and `KEYS` contains `("i", "message the agent (live part, while it runs)")`.
  - actions: `i_opens_the_message_box_only_while_the_followed_agent_runs` (followed `T-1` with runner entry `{"id":"T-1","claude":true,"job":"j"}` → `Overlay::Message` for `T-1`; with `claude:false`, with `job:null`, with no followed ticket, or with the live part hidden → no overlay and the flash `no agent running in the live part`); `enter_sends_and_closes` (fake logs `message T-1 hi`, overlay gone, flash `message sent`); `shift_enter_adds_a_line` (`hi`, shift-enter, `there`, enter → logs `message T-1 hi\nthere`); `esc_closes_the_message_box` (no call); `a_refused_message_stays_open_with_the_reason` (fake fails 409 `the agent just finished; your message is kept as a comment` → overlay kept, `error` is that text).
  - view: `the_message_box_sits_in_the_live_part` (buffer rows of the box lie inside `HitMap::part(Live)`, footer text present).
  - editor: `newline_splits_the_line_at_the_cursor`.
  - `tests/tui_client.rs`: `message_posts_the_text` (fake server sees `POST /api/tickets/T-1/message` with `{"text":"hi"}`; 409 body error comes back as `ApiErr { status: Some(409), message }`).
- [ ] **Step 2: Run** `cargo test --lib tui:: && cargo test --test tui_client` — Expected: FAIL.
- [ ] **Step 3: Implement.** In `overlays.rs`, `Overlay::Message`: `Esc` closes; `Enter` with `SHIFT` → `editor.newline()`; plain `Enter` sends when the text is not blank; other keys go to `editor.key`. `run.rs` draws `Overlay::Message` after `view::draw` with `hits.part(Part::Live)` (else the screen's bottom half).
- [ ] **Step 4: Run** `cargo test` — Expected: PASS.
- [ ] **Step 5: Commit** `git commit -m "TUI: type to the running agent with i"`.

### Task 7: Web message box

**Files:**
- Modify: `web/src/lib/api.ts`, `web/src/lib/live.ts`, `web/src/lib/Live.svelte`
- Test: `web/src/lib/live.test.ts`

**Interfaces:**
- Consumes: the route (Task 5), `step.claude` (Task 1).
- Produces: `export const messageAgent = (id: string, text: string) => post<{ sent: boolean }>(\`${base(id)}/message\`, { text })`; `export function canMessage(status: Status, step: StepEvent | null): boolean` (status `working`, `step.claude`, `step.job !== null`).

- [ ] **Step 1: Write the failing test** `canMessage only while a Claude step with a job runs` (true for working + claude + job; false for `needs_you`, `claude: false`, `job: null`, `step: null`).
- [ ] **Step 2: Run** `pnpm --dir web test` — Expected: FAIL.
- [ ] **Step 3: Implement** `canMessage`, `messageAgent`, and under the rows in `Live.svelte` a form shown when `canMessage(status, view.step)`: a `<textarea rows="2" maxlength="4000" aria-label="Message to the agent">`, Enter (no Shift) submits, Shift+Enter is a new line, a Send button disabled while sending or blank; success clears it; an error shows in `.error` with `role="alert"`.
- [ ] **Step 4: Run** `pnpm --dir web test && pnpm --dir web check` — Expected: PASS.
- [ ] **Step 5: Commit** `git commit -m "Web: type to the running agent under the live panel"`.

# Part 2: the live view, Claude Code style

### Task 8: Diffs, todo lists and result line counts in live events

**Files:**
- Modify: `src/live.rs` (Event, `parse_line`, tests); every `Event::Tool { … }` / `Event::ToolResult { … }` literal (`src/tui/agents.rs`, `src/tui/follow.rs`, `src/tui/view/tests.rs`, `src/http.rs` tests, `tests/api.rs`); `web/src/lib/types.ts`

**Interfaces:**
- Produces (`src/live.rs`, all `Serialize, Deserialize, Debug, Clone, PartialEq`):
  - `pub struct DiffLine { pub added: bool, pub text: String }`, `pub struct Diff { pub lines: Vec<DiffLine>, pub more: u32 }`, `pub struct Todo { pub text: String, pub status: String }`.
  - `Event::Tool` gains `#[serde(default, skip_serializing_if = "Option::is_none")] diff: Option<Diff>` and the same for `todos: Option<Vec<Todo>>`; `Event::ToolResult` gains `#[serde(default)] lines: u32` (lines of the whole content, before `head_of` cuts it).
  - Values: `DIFF_LINES = 20` shown (Edit: `old_string` lines as removed, then `new_string` lines as added; Write: every `content` line added); `more` = total − shown; each line cleaned (no layout) and cut to 400 chars. `TodoWrite`: `input.todos[]` → `text` from `content` cut to 200, `status` `pending` | `in_progress` | `completed` (anything else `pending`), at most 50. Every other tool: both `None`.
  - Web `types.ts`: `diff?: { lines: { added: boolean; text: string }[]; more: number }`, `todos?: { text: string; status: string }[]` on `tool`; `lines: number` on `tool_result`.

- [ ] **Step 1: Write the failing tests:** `an_edit_carries_its_diff_cut_to_20_lines` (12 old + 15 new lines → 12 removed then 8 added, `more == 7`); `a_write_shows_every_line_as_added`; `a_todowrite_carries_its_list` (statuses kept, an unknown one becomes `pending`); `other_tools_carry_no_diff_or_todos` (Bash serializes without `diff`/`todos` keys); `a_tool_result_counts_its_lines` (25-line content → `lines == 25`, `head` still 20 lines); update `events_serialize_with_the_spec_field_names` (`"lines"` on `tool_result`).
- [ ] **Step 2: Run** `cargo test --lib live::` — Expected: FAIL.
- [ ] **Step 3: Implement** in `parse_line` (`tool_use` and `tool_result` arms).
- [ ] **Step 4: Run** `cargo test && pnpm --dir web check` — Expected: PASS.
- [ ] **Step 5: Commit** `git commit -m "Live: carry Edit/Write diffs, TodoWrite lists and result line counts"`.

### Task 9: TUI feed as Claude Code draws it

**Files:**
- Modify: `src/tui/view/live.rs` (feed drawing), `src/tui/view/details.rs:248` (saved transcript uses the same lines), `src/tui/state.rs:45-122` and `:170-178`, `src/tui/actions.rs:396-426` (zoomed live keys), `src/tui/input.rs` (`KEYS`), `src/tui/theme.rs` (`YOU`)
- Test: `src/tui/view/tests.rs`, `src/tui/actions/tests.rs`

**Interfaces:**
- Consumes: `Event::User`, `diff`, `todos`, `lines` (Tasks 1, 8).
- Produces:
  - `pub fn feed_lines(events: &[&Event], width: usize, open: &BTreeSet<u64>, cursor: Option<u64>) -> Vec<Line<'static>>` — a `Tool` and its `ToolResult` (matched by id, as the web does) are one box; boxes keyed by the tool event's `seq`.
  - `theme::YOU: u32 = 0x7aa2f7` (your messages).
  - `App` gains `live_open: BTreeSet<u64>`, `live_cursor: Option<u64>`, `live_width: Cell<u16>` (set by drawing); the first two clear on a `Step` event and when `followed` changes. `feed_len(app)` uses `feed_lines` at `live_width`; `Msg::Live` adds `new feed_len − old feed_len` to `live_scroll` when scrolled.
  - Drawing: `User` → `› ` + text wrapped (`theme::wrap`) in `YOU`; the first `User` of a step (the prompt) shows its first line and `+N lines` (faint). `Text` → wrapped prose, `theme::text()`. Box header `● {tool} {summary}` (tool bold bright; the cursor box on `SELECTION` background); body indented `  ⎿ ` then `    `: diff lines `- text` in `FAILED`, `+ text` in `DONE`, then `+N more` (faint); todos `☐ pending`, `◐ in_progress`, `☑ completed` (completed faint); result: the first 3 lines of `head`, then `+{lines − 3} lines` (faint), or when open all of `head` and `+{lines − shown} lines` if any are left; an error result in `FAILED`. `End`, `Step`, `Waiting`, `Note`, `Output` as today.
  - Keys, zoomed live only (`layout.zoom == Some(Part::Live)`): `j`/`k` move `live_cursor` between the boxes of the shown agent (`k` with none selected picks the newest) and keep it in view; `enter` toggles `live_open` for the cursor box; `G` clears the cursor. Elsewhere unchanged. `KEYS` gains `("j / k, enter", "in the zoomed live part: pick a tool box, expand or collapse it")`.

- [ ] **Step 1: Write the failing tests** (view tests render `feed_lines` to text and colours):
  - `your_messages_show_with_a_chevron_in_their_colour` (second `User` → line starts `› ` with fg `YOU`; the first shows one line plus `+N lines`).
  - `agent_text_wraps_to_the_feed_width` (a 120-char text at width 40 → 3 lines, no cut text).
  - `an_edit_box_shows_red_and_green_lines_then_more` (`- old` in `FAILED`, `+ new` in `DONE`, last body line `+7 more`).
  - `a_todowrite_box_shows_the_list_with_glyphs` (`☐`, `◐`, `☑` in order).
  - `tool_output_is_collapsed_to_3_lines_until_opened` (`lines: 25` → 3 result lines then `+22 lines`; with its seq in `open` → 20 lines then `+5 lines`).
  - actions: `j_k_in_the_zoomed_live_part_pick_boxes` and `enter_in_the_zoomed_live_part_opens_the_picked_box`; `enter_outside_the_zoom_still_opens_the_ticket`.
- [ ] **Step 2: Run** `cargo test --lib tui::` — Expected: FAIL.
- [ ] **Step 3: Implement** as above; `event_lines` stays only where a single event is drawn alone, or goes if unused.
- [ ] **Step 4: Run** `cargo test` — Expected: PASS. Check by eye with `just serve` and `millhouse tui` on a running ticket (Edit, TodoWrite and a long Bash output visible).
- [ ] **Step 5: Commit** `git commit -m "TUI: draw the live feed as Claude Code does"`.

### Task 10: Web rows as Claude Code draws them

**Files:**
- Modify: `web/src/lib/live.ts`, `web/src/lib/Live.svelte`
- Test: `web/src/lib/live.test.ts`

**Interfaces:**
- Consumes: Tasks 1 and 8 event fields.
- Produces: `export function collapse(head: string, lines: number, open: boolean): { shown: string[]; more: number }` (closed: first 3 lines, `more = lines − 3`; open: all of `head`, `more = lines − shown`; never negative); `export const TODO_GLYPH: Record<string, string> = { pending: '☐', in_progress: '◐', completed: '☑' }`.

- [ ] **Step 1: Write the failing tests:** `collapse shows 3 lines and counts the rest` (25 lines → 3 shown, `more` 22; open → 20 shown, `more` 5; 2 lines → 2 shown, `more` 0); `todo glyphs` (the three statuses).
- [ ] **Step 2: Run** `pnpm --dir web test` — Expected: FAIL.
- [ ] **Step 3: Implement.** In `Live.svelte`: `user` rows `› text` with class `you` (own colour); `text` rows as prose (`white-space: pre-wrap`); `tool` rows as a bordered box (`tool` name bold + `summary`), with the diff (`.del` red, `.add` green, `+N more`), the todo list with `TODO_GLYPH`, and the result through `collapse` with a `+N lines` button that toggles that row open (state per row index, reset on a new step); `sub` rows indented as today.
- [ ] **Step 4: Run** `pnpm --dir web test && pnpm --dir web check` — Expected: PASS.
- [ ] **Step 5: Commit** `git commit -m "Web: draw the live rows as Claude Code does"`.

---

## Self-review

- **Spec coverage.** Transport and first line: Task 3. Ending a step, judging by `result`, unread keeps running, refusal after the end decision with comment: Tasks 3, 4. When accepted (Claude steps only, `needs_you` → answer box, else 409 with reason): Tasks 4, 5. Route 202/409 and 4000 limit: Task 5. MCP `message_agent`: Task 5. TUI `i`/`enter`/`shift-enter`/`esc`, opens only while the agent runs: Task 6. Web box: Task 7. `user` events and the inputs for Edit, Write, TodoWrite: Tasks 1, 8. Claude Code look (chevron, prose, boxes, diff 20 + `+N more`, todo glyphs, 3-line collapse, `enter` expands when zoomed, helpers as today): Tasks 9, 10. Builder checks (`tail -F`, cancel and the process tree, lock beside `applying`): Task 3 Steps 1, 2 and Interfaces. Spec test list: inbox first line (Task 3), mid-turn single result (Task 4), unread keeps running (Task 4), send after the end decision (Task 4), 409 with no Claude step (Tasks 4, 5), resume after an answer (Task 4), TUI box only while an agent runs (Task 6).
- **Type consistency.** `Inbox`, `InboxScan`, `MessageError`, `user_line`, `APPEND_SCRIPT`, `COUNT_SCRIPT` (Task 2) are the names Tasks 3-5 use; `Messenger`/`set_messenger` (Task 4) are what Task 5 reads; `Event::User`, `Step.claude` (Task 1) and `Diff`/`Todo`/`lines` (Task 8) are what Tasks 6, 7, 9, 10 draw.
- **Review Focus.** Each of the five lines names its test in its task.
- **Proportion.** Code appears only for the step script (exact text) and test assertions; bodies are left to the implementer.
