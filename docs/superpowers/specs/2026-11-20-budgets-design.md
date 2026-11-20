# Claude usage budgets: design

Status: approved in conversation by the owner on 2026-11-20 ("ok" to the proposal); this document writes it down. Parent: `2026-11-19-playbooks-design.md` (built). Items marked **(my call)** are choices I made, not ones the owner made.

## Intent and why

The runner spends the owner's Claude subscription. Playbooks multiply that: every retry and every `instruction`/`skill` step is another `claude -p` call. The owner wants a configurable limit on how much one ticket can use, and wants to see what each run used.

## Facts this rests on (checked 2026-11-20, Claude Code 2.1.329, subscription login)

- `claude -p ... --max-budget-usd X` stops a run with result `subtype: "error_max_budget_usd"`, `terminal_reason: "budget_exhausted"`. It works under subscription login. The figure is Claude Code's client-side estimate from list prices (`costBasis: "list"`), not billing, and it can overshoot.
- `--max-turns N` stops with `subtype: "error_max_turns"`. Very low values stop even trivial tasks (1 stopped a "say hi" prompt after 2 turns).
- `--model`, `--effort low|medium|high|xhigh|max` lower usage per turn.
- `--output-format json` prints one JSON object at the end with `subtype`, `is_error`, `num_turns`, `total_cost_usd`, `modelUsage` (per-model token counts), `result`.
- A script cannot ask how much subscription quota is left. Hitting the 5-hour or weekly limit fails the call with a message like `You've hit your session limit · resets 3:45pm`.
- Sources: code.claude.com docs `cli-reference`, `headless`, `agent-sdk/cost-tracking`, `errors`, `costs`; the two test calls above.

## Goals

1. A playbook can set a `[budget]`, and any step can override it.
2. Each Claude call gets the matching flags. Hitting a per-call limit is a roadblock (a retry), with a clear reason.
3. A whole-run cap across all retries: when it is used up, no further retry starts and the ticket is `blocked`.
4. The owner sees what each Claude call used (history) and the run's running total (board card).
5. Hitting the subscription's own limit does not burn retries or block the ticket: the run waits and then re-runs the step that hit it (decided by the owner: wait inside the run). The owner's own plan may never hit such a limit; this is for plans that do.

## Non-goals and anti-goals

- No real billing figures: the dollar amounts are estimates and are always labelled so.
- No quota prediction or a "% of plan used" figure; the subscription does not expose it.
- No budget in `config.toml` in this step **(my call)**: playbooks are where the owner already describes how a ticket runs. A `base.toml` with only `[budget]` gives a global default.
- Anti-goal: a budget value becomes shell text, or a ticket can change its own budget. Budgets come only from the owner's playbook files and go to `claude` as separate argv entries.
- Anti-goal: a session-limit hit blocks the ticket or uses up its retries.
- Anti-goal: the restart rules of playbooks break (a resumed run must keep its spent total and must not run a step twice).

## Approaches considered

- **A. Claude Code's own flags plus its JSON report (chosen).** Exact per-call limits enforced by Claude Code; the runner only adds flags, reads the report and keeps a sum. Little code, and the numbers match what Claude Code shows.
- **B. Time limits only (`max_secs`, already built).** No new code, but time is a poor proxy for usage: a slow tool call and a long reasoning loop cost very differently.
- **C. Count tokens from a streamed transcript (`stream-json`) and kill the job past a cap.** Finer control, but the runner would parse every message, the output would be large, and a kill mid-turn loses the turn. Rejected.

## The design

### Where budgets are set

```toml
# in any playbook file
[budget]
model = "sonnet"       # --model
effort = "medium"      # --effort: low | medium | high | xhigh | max
max_turns = 80         # --max-turns, per Claude call
max_usd = 3.00         # --max-budget-usd, per Claude call (estimate)
run_max_usd = 10.00    # the whole run, all retries together (estimate)

[[after]]
instruction = "Check the README."
max_turns = 20         # a step may override model, effort, max_turns, max_usd
model = "haiku"
```

- Every key is optional. Per key, the most specific file that sets it wins, in the playbook order already built (general to specific) **(my call: per key, so `base.toml` can set `run_max_usd` and `work.toml` only `model`)**.
- A step's own value beats the `[budget]` value. `run_max_usd` exists only in `[budget]`.
- Validation (a bad value is a parse error, which blocks the ticket, as for other playbook errors): `model` non-empty, characters `[A-Za-z0-9._:-]`; `effort` one of the five; `max_turns` 1–1000; `max_usd` and `run_max_usd` > 0 and ≤ 1000 **(my call on the ranges)**.
- Applies to Claude steps only: `agent` (and its retries), `instruction`, `skill`. Not to `run` steps.

### What a Claude call looks like

The resolved argv (built at the claim, saved in the plan, as today) gains, after `claude -p <prompt> --dangerously-skip-permissions`: `--output-format json` always **(my call: so usage is recorded even with no budget)**, then `--model M`, `--effort E`, `--max-turns N`, `--max-budget-usd X` when set. Retry agents get the agent step's values.

### Reading the report

After a Claude step's job ends, the runner reads its stdout (the JSON object; capped at 1 MB **(my call)**, an over-size or unparseable report is logged in history and treated as "no usage known" — the step's own pass/fail rules still apply).

- `subtype: "error_max_turns"` → roadblock, reason `<step> hit its turn limit (<N> turns)`.
- `subtype: "error_max_budget_usd"` → roadblock, reason `<step> hit its budget (~$<X>, estimate)`.
- A session or weekly limit → the subscription case below; it takes precedence over the step's exit code and verdict. **Amended by Ruling R11** (Claude Code 2.1.329 reports a usage-limit hit as `subtype: "success"`, `is_error: true`, `api_error: "usage_limit_reached"`, `api_error_status: 429`, with the limit text in `result`): a report is a limit hit iff `subtype` is neither `error_max_turns` nor `error_max_budget_usd` AND (`api_error` is `usage_limit_reached`, OR `is_error` is true and `api_error_status` is 429, OR `is_error` is true, `api_error_status` is present and the error text (`result`, or `errors[]`) contains `hit your` and `limit`, case-insensitive). `terminal_reason: "blocking_limit"` is not a limit hit: it is the context-window limit. A report with `is_error` false and no `api_error` is never a hit, so text the model writes, which may echo untrusted ticket text, can never trigger it. Only the stdout JSON report is read for this, never stderr.
- Otherwise the step is judged exactly as today (exit code, result file, verdict file).
- With JSON output, Claude's plain text no longer reaches stdout. Where the runner today uses the end of a Claude step's output (a failure reason, the retry agent's "what failed" section), it uses the report's `result` text instead, falling back to the stderr tail when there is no readable report **(my call)**.
- Every Claude step with a readable report adds one history entry: `runner: <step>: <num_turns> turns, ~$<total_cost_usd> (estimate)`, and adds `total_cost_usd` to the run total.

### The run total

`SavedPlan` gains `spent_usd: f64` (serde default 0, so older records load). It is updated and saved with the record after each Claude step. Before a retry is appended, if `run_max_usd` is set and `spent_usd >= run_max_usd`, no retry: status `blocked`, reason `run budget used (~$<spent> of $<max>, estimate): <last failure>`. The cap is checked only at retry time **(my call: a step already running is never cut off by the run cap; per-call `max_usd` covers single calls)**.

### When the subscription limit is hit

**The run waits in place (decided by the owner).** The ticket stays `working`; history gets `runner: <step>: Claude usage limit reached; waiting until HH:MM UTC`. The step that hit the limit is not advanced: after the pause the runner starts that same step again as a new job (its script removes its result file first, as every step does). Steps that already passed are not redone; `spent_usd`, `attempt` and the saved list carry on. The wait checks the ticket every poll interval, so the owner moving it out of `working` cancels the run as today.

**The pause is per context (my call):** `work` and `personal` may use different Claude logins (their own `providers`), so a hit pauses only Claude steps of tickets in that context. While a context is paused, the runner claims no new ticket of that context, and its running tickets wait before their next Claude step (`run` steps still go on).

**Length (my call):** 15 minutes, doubling up to 60 minutes on further hits. Several hits at about the same time count once: the pause only doubles for a hit from a step that started after the current pause began. It resets to 15 minutes when a Claude step of that context that started after the latest hit ends without a limit hit. (The reset time in the message is local wall-clock text and not reliable to parse.)

**Restart:** the pause end per context is kept in memory only **(my call)**. After a restart, a resumed run whose last step hit the limit follows its ended job, sees the hit again from its report, and pauses again (15 minutes): at worst one extra wait, never a skipped or doubled step.

`GET /api/runner` reports `paused: [{context, until}]` (RFC 3339), each `tickets[]` entry gains `waiting_until` when that ticket waits, the board banner says `Claude usage limit reached (personal); paused until HH:MM`, and a waiting card shows `waiting for Claude limit until HH:MM`.

### What the owner sees

- History: the per-call usage line, roadblock and block reasons above.
- `GET /api/runner` `tickets[]` gains `spent_usd`; a `working` card shows `… · ~$1.20` after the step line when it is above 0.
- `millhouse playbook show` prints the resolved budget per Claude step and `run budget: $X` when set.

## What is left to the builder

The serde shape of budget keys, where flag building lives, how the report is read (the existing `job_stdout`), exact banner wording, test layout (the fake osh in `tests/runner.rs`).
