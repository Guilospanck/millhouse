# Agents can ask the owner (cockpit item 1): design

Status: approved by the owner on 2026-11-20. Parents: `2026-11-19-playbooks-design.md` and `2026-11-20-budgets-design.md` (both built). Items marked **(my call)** are choices I made, not ones the owner made.

## Intent and why

The owner wants to "know exactly when an agent needs me: either a question, a blocker". Today a running agent cannot ask anything: it runs headless (`claude -p`) and can only end as `stuck`, which costs a retry or blocks the ticket. This step lets an agent stop with a question, shows that the ticket needs the owner, and continues the same Claude session when the owner answers. It is the first of the cockpit items; the terminal app and the web page (later items) only display what this step produces.

## Decided by the owner

- Agents stay headless and step-by-step (option C): questions are cards, not a live terminal to type into.
- A `Stop` hook makes sure an agent that wants to ask does so through the file.
- No limit on how many questions a run may ask (2026-11-20).
- millhouse grows its own cockpit; Herdr and Shepherdr are references only.

## Facts this rests on (checked 2026-11-20, Claude Code 2.1.329, on the host)

- In `claude -p`, the `AskUserQuestion` tool is not available and the `Notification` hook does not fire. Claude writes its question into the final text and ends with `subtype: "success"`.
- The `Stop` hook fires in `claude -p`. A hook that exits 2 with a message on stderr sends Claude back to work. With a hook that demanded `result.json` or `question.json`, Claude wrote `question.json` (`{"question": "...", "choices": [...]}`) and stopped.
- The JSON report has `session_id`. `claude -p "<answer>" --resume <session_id>` continued that session and finished the task.
- Checked the same day inside an osh sandbox (`mh-p-t-0002`, two separate `exec` calls): the hook fires with `--settings`, the second call resumes the first one's session, and a subagent's usage is in the report. A resumed call's `total_cost_usd` is the whole session's total (its `modelUsage` token counts were the sum of both calls), so the runner adds only the difference to the run total. Not checked: whether `claude -p` can end while a background subagent still runs (the main agent waited for its subagent in the test); and whether `--max-budget-usd` on a resumed call counts the earlier calls. If it does, a resumed call's budget is effectively smaller; the roadblock reason stays correct.

## Goals

1. Any Claude step (`agent` and its retries, `instruction`, `skill`) can ask one question at a time and wait for the answer.
2. A waiting ticket is visible as such everywhere tickets are visible, with the question.
3. The owner can answer from the board, from MCP (their own Claude) and from the command line.
4. The answer continues the same Claude session in the same sandbox; steps that already passed are not redone.
5. Waiting costs nothing: no run slot, no retry, no time limit.

## Non-goals and anti-goals

- No typing into a running agent, and no live view of it (item 2).
- No permission prompts: agents in the sandbox already run with permissions skipped.
- No new cockpit screens: only the smallest change to today's board (item 5 redoes it).
- Anti-goal: question text, which the agent may have copied from untrusted ticket data, becomes shell text or changes what the runner does. It is only stored and shown.
- Anti-goal: a restart of `millhouse serve` loses a question, asks it twice, or runs a step twice.

## Approaches considered

- **A. Question file plus resume (chosen by the owner).** The agent writes `/sandbox/question.json` and stops; the answer starts a new job that resumes the session. Keeps one job per step, the budgets and the saved plan.
- **B. Interactive Claude in a terminal inside the sandbox.** The owner could type at any time and Claude's own notification event would work, but a step would no longer be one job with one report, so the step runner and budget checks would be rebuilt. Rejected.
- **C. An MCP tool inside the sandbox that blocks until the owner answers.** One job stays alive for the whole wait, so the wait holds a run slot and a job time limit, and a restart mid-wait loses the call. Rejected.

## The design

### How an agent asks

- The prompt of every Claude step gains a rule: if you cannot go on without the owner's decision, write `/sandbox/question.json` as `{"question":"...","choices":["...","..."]}` (`choices` optional) and stop; do not write the result file in that case. Ask only what you cannot find out yourself. Only the main agent asks: a subagent that needs a decision reports back to the main agent, which writes the file.
- A `Stop` hook runs in every Claude step. It lets Claude stop when the step's result file (`result.json`, or `step-result.json` for `instruction`/`skill`) or `question.json` exists. Otherwise it sends Claude back once with the message "write the result file, or `question.json` if you need the owner". On the second stop of the same turn (`stop_hook_active` is true) it lets Claude stop, so it can never loop **(my call)**. A step that still wrote nothing is judged as today (a roadblock).
- The hook script and its settings file are written by `prepare` into `/sandbox/.millhouse/`, outside the project folder, and passed with `--settings`. They hold no ticket data. This is a guard against a forgetful agent, not a security boundary: the agent could edit the file, and the worst result is today's behaviour.
- The step script removes `question.json` before each Claude step, as it does the result file.

### What the runner does with a question

After a Claude step's job ends, in this order: a usage-limit hit (as built) wins; then, if `question.json` exists and the step's result file does not, it is a question; otherwise the step is judged as today.

A correct agent never leaves both files: the prompt rule says to write one or the other, and to delete `question.json` if it decides to go on after all. Both can exist only by an agent's mistake (it wrote the question, kept working and finished). In that case the step is judged by its result file, the question is dropped, and history gets `runner: <step> left a question but finished; question ignored: <first 200 characters>` **(my call: the work is done, so waiting for an answer would hold a finished ticket)**.

- Limits **(my call)**: the file at most 16 KB; `question` 1 to 2000 characters after control characters are removed; at most 6 choices of at most 200 characters each. An invalid file is a roadblock with reason `asked a question the runner could not read`.
- The report must have a `session_id`; without one the question cannot be answered, so it is a roadblock.
- The run is paused: the ticket gets status `needs_you` (new), the question is saved on the ticket and in the run record, history gets `runner: <step> asks: <first 200 characters>`, and the run gives up its slot. The step is not advanced. `spent_usd`, `attempt` and the saved plan carry on.
- There is no limit on the number of questions (decided by the owner). Each one waits for the owner, so a run cannot ask in a loop without the owner seeing it; the owner ends such a run by moving the ticket out of `needs_you`.

### The ticket while it waits

- New status `needs_you`, between `working` and `in_review`. Only the runner sets it. The ticket's front matter gains `question = { text, choices, step, asked_at }`, removed when answered.
- The owner moving the ticket out of `needs_you` by hand cancels the run, as moving out of `working` does today. `blocked` stays its own status: "needs you" views show both.
- There is no time limit on the wait. The sandbox is kept, as today.

### Answering

- `POST /api/tickets/<id>/answer` with `{ "text": "..." }`; MCP tool `answer_ticket(id, text)`; command `millhouse answer T-0007 "text"`. A choice is answered with its text. The answer is 1 to 4000 characters. Answering a ticket that is not `needs_you` is an error.
- An answer sets the ticket to `working`, adds history `owner answered: <first 200 characters>` and wakes the run. The run waits for a free slot like any queued work, and for a usage-limit pause if one is on.
- The same step then runs again as a new job: the same command and flags as before, with the prompt replaced by `The owner answered your question: <text>` and `--resume <session_id>` added. The answer is one argv entry, never shell text. The step's time limit and per-call budget apply to this job on their own; its cost is added to the run total.
- If the sandbox or the session is gone when the answer arrives (the job fails to start, or Claude reports no such session), the step is a roadblock with reason `could not continue the session after the answer`, and the retry agent gets the question and the answer in its "what failed" section **(my call)**.

### Restart

The question lives in the ticket file and the run record; a waiting run has no job. After a restart the runner finds the record in the waiting state and waits again. An answer is written to the record before the resumed job starts, so a restart between the two starts the resumed job once (the same "job id saved before following" rule the runner uses today).

### What the owner sees in this step

- `GET /api/runner` `tickets[]` and the ticket itself carry the question.
- Today's board gains a `needs you` column; a card there shows the question, the choices as buttons and a text box. Nothing else changes on the board.

## What is left to the builder

First, before anything else, check in a real osh sandbox: the `Stop` hook fires there with `--settings`; a second job in the same sandbox can `--resume` the first job's session; and what `total_cost_usd` means on a resumed call (if it is the session total, the runner adds only the difference). If the resume fails in a sandbox, stop and report: the design depends on it. Also check subagents: that the report's cost includes their usage, and whether `claude -p` can end while a background subagent is still running. If it can, the `Stop` hook also refuses to stop while one runs (the hook input or the transcript must show it; if neither does, report back).

Then: the record's shape for the waiting state, the hook script's wording, the exact prompt rule, how the board card is laid out, tests (the fake osh in `tests/runner.rs` extended with a question and an answer, a restart while waiting, both files present, a lost session).

## Open points for the owner

- Whether `needs_you` should be its own status (my call: yes, so every view and your own Claude over MCP see it without new rules).
