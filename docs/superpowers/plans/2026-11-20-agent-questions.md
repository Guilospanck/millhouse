# Agent Questions Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A Claude step can stop with a question; the ticket shows `needs_you`; the owner's answer continues the same Claude session.

**Architecture:** The agent writes `/sandbox/question.json`; a `Stop` hook (written by `prepare`, passed with `--settings`) sends it back once if it stops with neither file. The runner reads the question after the job, saves it on the ticket and in the run record, frees the slot and waits. `Runner::answer` stores the answer in the record and sets the ticket `working`; the waiting run then starts the same step again as `claude -p <answer> --resume <session_id>`.

**Tech Stack:** Rust (tokio, axum, serde), the fake osh in `tests/runner.rs`, Svelte 5 + TypeScript (vitest) for the board.

**Spec:** `docs/superpowers/specs/2026-11-20-agent-questions-design.md`

## Global Constraints

- Paths: `/sandbox/question.json`, `/sandbox/.millhouse/stop-hook.sh`, `/sandbox/.millhouse/settings.json`.
- Limits: question file at most 16 KB; `question` 1 to 2000 characters after control characters are removed; at most 6 choices of at most 200 characters each; an answer 1 to 4000 characters.
- No limit on the number of questions per run.
- Status name: `needs_you` (Rust `Status::NeedsYou`), ordered between `working` and `in_review`. Only the runner sets it.
- History texts, exact: `runner: <step> asks: <first 200 characters>`; `owner answered: <first 200 characters>`; `runner: <step> left a question but finished; question ignored: <first 200 characters>`.
- Roadblock reasons, exact: `asked a question the runner could not read`; `asked a question, but its report has no session id`; `could not continue the session after the answer`.
- Resumed prompt, exact prefix: `The owner answered your question: `.
- No value from a ticket, a question or an answer is ever part of a shell script's text: each is its own argv entry or is only stored.
- Order after a Claude step's job: usage-limit hit first; then question (only when the step's result file is absent); otherwise judged as today.
- Never bypass git hooks. Wrap anything that may hang in `timeout -k 5`. `just check` must pass at the end of every task.
- Records and tickets written before this change must still load (`#[serde(default)]` on every new field).

## Review Focus

- A restart while a ticket waits in `needs_you`: the run waits again, asks nothing twice, starts no job.
- A restart between "answer saved" and "resumed job started": the resumed job starts exactly once.
- The owner moves a `needs_you` ticket to another status by hand: the run ends as cancelled and the record is forgotten.
- An answer for a ticket whose run is gone (record lost): the call is refused with a clear error, the ticket stays `needs_you`.
- Question text holding control characters, newlines or 5000 characters: stored cleaned and cut, never executed, shown as text on the board.

---

### Task 0: Check the facts in a real sandbox (done by the controller, not a subagent)

No code. With `millhouse serve` and osh running, in a throwaway sandbox:

- [ ] Write a `Stop` hook and settings file under `/sandbox/.millhouse/`, run `claude -p "<a task that needs the owner>" --settings /sandbox/.millhouse/settings.json --output-format json --dangerously-skip-permissions` as one osh job: `question.json` is written and the report has `session_id`.
- [ ] As a second job in the same sandbox: `claude -p "The owner answered your question: X" --resume <session_id> ...` finishes the task. Note `total_cost_usd` of both reports (per call, or session total).
- [ ] Have the agent start a subagent: the report's cost includes it; note whether `claude -p` can end while a background subagent still runs.
- [ ] Record the three results at the top of the SDD ledger. If the resume fails, stop and tell the owner.

### Task 1: The `needs_you` status and the question on a ticket

**Files:** Modify `src/ticket.rs`, `src/store.rs`, `src/mcp.rs` (status lists and names only), `web/src/lib/types.ts`, `web/src/lib/board.ts`, `web/src/lib/board.test.ts`, `tools/go/src/*.rs` where statuses are listed, `scripts/real-run.sh`.

**Interfaces — Produces:**
- `Status::NeedsYou`, serialized `needs_you`.
- `pub struct Question { pub text: String, #[serde(default)] pub choices: Vec<String>, pub step: String, pub asked_at: OffsetDateTime }` in `ticket.rs`; `Ticket.question: Option<Question>` (front matter key `question`, omitted when `None`).
- `Store::ask_if(&self, id: &str, expect: Status, q: Question, actor: &str) -> Result<IfStatus>`: in one write, only when the status is `expect`: set `question`, status `needs_you`, history `"{step} asks: {first 200 chars}"` (the actor `runner` gives the `runner:` prefix as elsewhere).
- `Store::answer_if(&self, id: &str, text: &str, actor: &str) -> Result<IfStatus>`: only when `needs_you`: clear `question`, status `working`, history `"owner answered: {first 200 chars}"`.
- `set_status` to `needs_you` from the API/MCP/hand is refused (`StoreError::Invalid`), and any other status change clears `question`.

- [ ] Tests in `store.rs`: `ask_if_sets_question_status_and_history`, `ask_if_from_another_status_writes_nothing`, `answer_if_clears_question_and_sets_working`, `answer_if_refuses_a_ticket_not_waiting`, `set_status_to_needs_you_is_refused`, `moving_out_of_needs_you_clears_the_question`, `old_ticket_file_without_question_loads`. In `ticket.rs`: `needs_you_round_trips_as_snake_case`.
- [ ] Run them: they fail to compile.
- [ ] Implement. Board: add `needs_you` to `STATUSES` after `working`, label `Needs you`; `real-run.sh` treats `needs_you` as "still running" and prints the question once.
- [ ] `just check` passes. Commit.

### Task 2: Prompts, hook files and command lines

**Files:** Modify `src/playbook.rs`.

**Interfaces — Produces:**
- `pub const QUESTION_FILE: &str = "/sandbox/question.json";` `pub const HOOK_DIR: &str = "/sandbox/.millhouse";`
- `pub const RULE_QUESTION: &str` — says: if you cannot go on without the owner's decision, write `/sandbox/question.json` as `{"question":"...","choices":["...","..."]}` (`choices` optional) and stop, without writing the result file; ask only what you cannot find out yourself; only the main agent asks, a subagent reports back to it; if you go on after all, delete the file. Added to `agent_prompt`, `instruction_prompt`, `skill_prompt` and (through the base) `retry_prompt`.
- `PREPARE_SCRIPT` also removes `QUESTION_FILE` and writes the two hook files (fixed text, `chmod +x` on the script). The hook: reads stdin; exits 0 when `stop_hook_active` is true, or `$MILLHOUSE_RESULT_FILE` or `/sandbox/question.json` exists; otherwise prints `Write $MILLHOUSE_RESULT_FILE, or /sandbox/question.json if you need the owner's decision, before stopping.` to stderr and exits 2. It must be valid POSIX `sh` and use no `jq`.
- `STEP_SCRIPT` becomes: remove `$1` and `/sandbox/question.json`, `cd "$2"`, `export MILLHOUSE_RESULT_FILE="$1"`, `shift 2`, `exec "$@"`.
- `claude_argv` adds `--settings /sandbox/.millhouse/settings.json` right after `--dangerously-skip-permissions`.
- `PlanStep.result_file` is not added: `pub fn answer_argv(argv: &[String], session_id: &str, answer: &str) -> Option<Vec<String>>` takes a Claude step's saved argv, replaces the entry after `-p` with `"The owner answered your question: {answer}"` and appends `--resume <session_id>`; `None` when the argv has no `claude -p`.
- `ClaudeReport.session_id: Option<String>` (`#[serde(default)]`).
- `pub fn parse_question(bytes: &[u8]) -> Result<(String, Vec<String>), String>`: applies the limits in Global Constraints (control characters removed before measuring; a longer question or choice list is an error, not cut).

- [ ] Tests: `prepare_writes_hook_files_and_removes_a_stale_question`, `stop_hook_is_valid_sh` (`sh -n`), `stop_hook_blocks_once_then_allows` (run the script text with real `sh` in a temp dir: no files → exit 2; with `stop_hook_active":true` on stdin → 0; with the result file → 0; with the question file → 0), `step_script_removes_the_question_file_and_exports_the_result_file`, `every_claude_step_gets_settings_and_the_question_rule`, `answer_argv_swaps_the_prompt_and_resumes`, `answer_argv_keeps_budget_flags`, `answer_argv_refuses_a_run_step`, `parse_question_*` (ok with and without choices, empty, 2001 characters, 7 choices, control characters removed, not JSON, over 16 KB), `report_reads_session_id`.
- [ ] Run: fail. Implement. Existing tests that pin `STEP_SCRIPT` / argv positions are updated to the new shape, not deleted.
- [ ] `just check` passes. Commit.

### Task 3: The runner asks, waits and continues (Opus: state machine)

**Files:** Modify `src/runner.rs`, `src/runner_state.rs`, `tests/runner.rs`.

**Interfaces — Consumes:** Task 1 `Store::ask_if`, `answer_if`; Task 2 `QUESTION_FILE`, `parse_question`, `answer_argv`, `ClaudeReport.session_id`.

**Produces:**
- `RunRecord.asked: Option<Asked>` (`#[serde(default, skip_serializing_if = "Option::is_none")]`), `pub struct Asked { pub session_id: String, pub text: String, pub choices: Vec<String>, pub answer: Option<String>, pub session_cost_usd: f64 }`. `session_cost_usd` is the asking report's `total_cost_usd`. Checked in a sandbox (Task 0): a resumed call's `total_cost_usd` is the whole session's total, so for a step run with `--resume` the runner adds `max(0, report cost - session_cost_usd)` to `spent_usd`, and the usage history line shows that difference. `SavedPlan` keeps it across a restart: the record saved with the resumed job's id keeps `asked` (with its answer) until that job has been judged; a further question replaces it with the new session total.
- `pub enum AnswerError { NotWaiting, NoRun, TooLong, Empty, Store(String) }` and `pub async fn Runner::answer(&self, id: &str, text: &str) -> Result<Ticket, AnswerError>`: checks 1–4000 characters; requires a record with `asked` and no answer yet (`NoRun` otherwise); saves the record with `answer: Some(text)` first, then `Store::answer_if`.
- `StepProgress.question: Option<String>` so `GET /api/runner` can show it (Task 4 exposes it).

Behaviour:
- In `end_exec`, for a Claude step whose job exited, after the limit-hit check: read `QUESTION_FILE` and the step's result file (`RESULT_FILE` for the agent phase, `STEP_RESULT_FILE` for verdict steps). Question present and result absent → parse; errors and a missing `session_id` are roadblocks with the exact reasons; otherwise save the record (job kept, `asked` set), `ask_if(Working → NeedsYou)`, return a new `StepFail::Asked`. Both present → the history line for an ignored question, then judge as today.
- `run_from`: on `StepFail::Asked` wait like `wait_pause` does (give up the slot through `admitted`/`waiting`, poll every `poll`): ticket `working` and record has an answer → take a slot, run the step with `answer_argv` (new job; the record saved with that job id keeps `asked` with its answer, which marks the job as a resumed one after a restart), then `end_exec` as usual; ticket neither `needs_you` nor `working` → `End::Cancelled`. A resumed job that fails to start, exits non-zero with no result and no new question, or whose report is an error → roadblock `could not continue the session after the answer`; the retry prompt's detail is `question: … / answer: …`.
- `left_working` treats `needs_you` as still in the run only inside that wait.
- `resume()`: a record with `asked` whose ticket is `needs_you` or `working` re-enters the wait (no job is followed, no slot is taken). With an answer already saved and the ticket `working`, it starts the resumed job once.
- `tick` never claims a `needs_you` ticket (it only reads `queued`; add a test that pins it).

- [ ] Tests in `tests/runner.rs` (fake osh gains: a job that leaves a question file and a report with `session_id`; recording of started argv): `a_question_moves_the_ticket_to_needs_you_and_frees_the_slot`, `an_answer_resumes_the_same_step_with_the_session`, `only_the_resumed_calls_own_cost_is_added_to_the_run_total` (reports 0.40 then session total 0.51: `spent_usd` is 0.51, not 0.91), `a_restart_while_the_resumed_job_runs_still_subtracts_the_session_cost`, `a_second_question_in_the_same_run_works`, `a_result_beats_a_stray_question`, `an_unreadable_question_is_a_roadblock`, `a_question_without_session_id_is_a_roadblock`, `moving_the_ticket_out_of_needs_you_cancels_the_run`, `a_restart_while_waiting_waits_again_and_starts_no_job`, `a_restart_after_the_answer_starts_the_resumed_job_once`, `a_lost_session_is_a_roadblock_with_question_and_answer`, `answer_is_refused_without_a_waiting_run`, `a_usage_limit_hit_wins_over_a_question`, `needs_you_tickets_are_not_claimed`.
- [ ] Run: fail. Implement. `just check` passes. Commit.

### Task 4: Answering from the API, MCP and the command line

**Files:** Modify `src/http.rs`, `src/mcp.rs`, `src/main.rs`, `tests/api.rs`, `tests/mcp.rs`.

**Interfaces — Consumes:** `Runner::answer`, `AnswerError`, `StepProgress.question`.

- `POST /api/tickets/{id}/answer`, body `{"text":"..."}` → 200 with the ticket; `NotWaiting`/`NoRun` → 409 with a message; `Empty`/`TooLong` → 400.
- `GET /api/runner` `tickets[]` gains `question` (text) when waiting.
- MCP tool `answer_ticket` (`id`, `text`), same errors as text results; the ticket JSON the other tools return already carries `question`.
- `millhouse answer <ID> <TEXT>`: calls the running server's API with the token from the config home (as `scripts/real-run.sh` does; never in argv). Server not reachable → a one-line error, exit 1.

- [ ] Tests: `answer_route_resumes_a_waiting_ticket`, `answer_route_refuses_a_ticket_not_waiting_with_409`, `answer_route_refuses_empty_and_over_long_text`, `runner_status_shows_the_question`, `mcp_answer_ticket_answers`, `mcp_lists_answer_ticket`.
- [ ] Run: fail. Implement. `just check` passes. Commit.

### Task 5: The board card and the README

**Files:** Modify `web/src/lib/Card.svelte`, `web/src/lib/api.ts`, `web/src/lib/types.ts`, a new `web/src/lib/question.ts` + `question.test.ts`, `README.md`.

- `question.ts`: `answerText(choice: string | null, typed: string): string | null` (a choice wins; trimmed typed text; `null` when empty or over 4000 characters).
- A card in `needs_you` shows the question as text (never HTML), each choice as a button that answers at once, and a text box with a Send button; an API error is shown on the card.
- README: a "Questions" section (how an agent asks, the three ways to answer, moving the ticket cancels, no limit) and `needs_you` in the status list.

- [ ] Tests: `question.test.ts` for `answerText` (choice, typed, empty, over-long).
- [ ] Run: fail. Implement. `just check` passes. Commit.
