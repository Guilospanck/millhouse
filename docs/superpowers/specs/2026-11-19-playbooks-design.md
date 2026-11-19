# Playbooks (build step 3): design

Status: for the owner's approval. Date: 2026-11-19. Parent designs: `design.md` (section Playbooks, Build order step 3) and `2026-11-19-runner-design.md` (step 2, built). Items marked **(my call)** are choices I made, not ones the owner made.

## Intent and why

Today the runner follows one fixed list for every ticket: `prepare` (clone, branch), `agent` (Claude does the ticket and opens a pull request), and nothing after. The owner wants to write, once, the steps that must always happen for a kind of work (for example "run the tests before the pull request counts", "a `work` ticket also runs the linter", "a `visual` ticket takes screenshots") and have the runner follow them every time, without the agent being able to skip them. When a step fails or the agent gets stuck, the runner should try again with a fresh agent that knows what went wrong, and only give up (status `blocked`) after a set number of tries.

## Goals

1. Playbooks are files on the owner's machine that the owner writes in an editor. No playbook files means the runner behaves exactly as today.
2. Which playbooks apply to a ticket is chosen by its `context`, `project` and `tags`.
3. Each step is a shell command, an instruction (a separate Claude call), or a Claude skill. Each step runs as its own osh job, as today's stages do (approach B of step 2).
4. Phases: `before` (after the clone, before the agent), `after` (after the agent says it is done), `on_roadblock` (before each retry).
5. Roadblock handling: a failed `after` step, the agent reporting `stuck`, or a step running out of time starts a retry: a fresh agent in the same sandbox, told what failed. Default 2 retries, configurable. After the last one the ticket is `blocked`, and its history says what each try hit.
6. Screenshots: files the agent saves in `/sandbox/screenshots/` are copied into the ticket's attachments, where the board shows them (decided by the owner: attachments, not committed on the branch).

## Non-goals and anti-goals

- No playbooks in the project repository, and none edited from the board or through MCP in this step **(my call)**. The owner edits files.
- No token budget. osh does not report token use; only time limits exist.
- No browser in the default image. A `visual` ticket needs an image with one (for example headless Chromium for Playwright); building it is the owner's choice through osh's image tools.
- Screenshots are not put in the pull request.
- Anti-goal: a restart of `millhouse serve` runs a step twice, skips one, or switches a running ticket to a changed playbook.
- Anti-goal: ticket text (title, description, tags, attachment names) ever becomes part of a shell command. It reaches Claude only as prompt text inside the untrusted-data markers, as today.
- Anti-goal: a broken playbook file makes the runner run a ticket with fewer steps than the owner wrote. A file that does not parse blocks the ticket instead.

## Constraints

- osh has no tool to copy files out of a sandbox. The runner reads files through a `sandbox_exec` command's output; `job_output` returns at most 65536 bytes per stream per call, with offsets, so a file of any size is read in chunks (checked in `oh-my-openshell/tui/core/src/mcp.rs`).
- Ticket files are written only by `millhouse serve` through `Store` (`Store::add_attachment(id, name, bytes, actor)`, limit `max_attachment_mb`, default 25).
- The runner's restart record today is `RunRecord { ticket, sandbox, stage, job }`, and resume rebuilds the stage list from the ticket and finds the stage by name (`src/runner.rs`, resume around line 590). That has to change: see the design.
- Stages today: `playbook::Stage { name: &'static str, argv }`, built by `before_stages`, `agent_argv`, `after_stages` in `src/playbook.rs`. The agent is `claude -p` run through `AGENT_SCRIPT`, with values only as positional arguments.

## Approaches considered

- **A. Expand the playbook into a fixed list when the run starts and save that list (chosen by the owner).** The runner reads the matching files once at the claim, expands them into a numbered list of steps with every command fully resolved, and saves the list with the run record. A retry appends steps to the saved list. After a restart the runner continues from the saved list, never from the files. An edit to a playbook applies from the next ticket.
- **B. Re-read the playbook files at each step.** Edits apply mid-run, but a restart can land on changed steps (the anti-goal above), and it needs more state. Rejected.
- **C. Give the agent the playbook as prompt text and only check the `after` commands.** The agent could skip steps; rejected by the owner for step 2 already.

## The design

### Where playbooks live

`<millhouse home>/playbooks/*.toml`, where the home is `MILLHOUSE_HOME` or `~/.config/millhouse` (the same rule as `config.toml`). Files are read when a ticket is claimed, so an edit applies to the next ticket without a restart. Other files in the folder are ignored. A missing folder is the same as an empty one.

### File format

```toml
# ~/.config/millhouse/playbooks/millhouse.toml
match = { project = "millhouse" }          # keys: context, project, tag; omitted = every ticket

[[before]]
run = "cargo fetch"

[[after]]
run = "cargo test"
max_secs = 1200                            # optional; default is the context's stage_max_secs

[[after]]
instruction = "Check that README.md still describes the change. If not, fix it, commit and push."

[[after]]
skill = "pre-pr"

[[on_roadblock]]
run = "git checkout -- . && git clean -fd"   # put the tree back before a retry

[roadblock]
attempts = 2                               # retries after the first try
```

- A step has exactly one of `run`, `instruction`, `skill`, plus optional `name` (shown in history and status; default derived from the step, **my call**) and `max_secs`.
- `match`: every key given must fit. `context` is `personal` or `work`; `project` is compared exactly; `tag` fits when the ticket has that tag. Each key takes one value **(my call; a list can come later)**.
- Unknown keys are an error **(my call)**, so a typo (`atfer`) is caught rather than silently dropping steps.

### Which files apply, and in what order

All files whose `match` fits. Their steps are joined phase by phase, from the most general file to the most specific: files with fewer `match` keys first; among files with the same number of keys, compare the sets of keys they use, with `context` before `project` before `tag` (so `{context}` < `{project}` < `{tag}`, and `{context, project}` < `{context, tag}` < `{project, tag}`); then by file name **(my call)**. So `base.toml` (no match) runs before `work.toml` before `millhouse.toml` before `visual.toml`. `roadblock.attempts` is taken from the most specific file that sets it; default 2.

If any file in the folder fails to parse, every ticket claimed while it is broken is `blocked` with the file name and the parse error **(my call: one broken file could be the one that adds the tests, and running without it is the anti-goal)**.

### The expanded list (approach A)

At the claim the runner builds:

1. `prepare` (built in, as today; it now also empties `/sandbox/screenshots/`)
2. the `before` steps
3. `agent` (built in, as today)
4. `check-result` (built in): reads `/sandbox/result.json`. `done` with a pull request URL: go on. Anything else is a roadblock: `stuck`, no file, invalid JSON, `done` without `pr_url`, an unknown status (every outcome of today's `judge_result` other than success).
5. the `after` steps

**Roadblock or blocked at once (my call).**
- Roadblock (a retry starts if any remain): an `agent`, `instruction`, `skill` or `after` step that exits non-zero, fails its verdict (see Step kinds) or hits its time limit; any `check-result` failure above.
- Blocked at once, no retry, exactly as today: a `prepare` or `before` step that fails (a fresh agent cannot fix a failed clone); a job that could not start, was lost, or could not be followed; osh unreachable (`Requeue` before anything started, as today). Retrying these could start a second copy of a job, or run in a broken sandbox.
- The owner moving the ticket out of `working` is `Cancelled`, as today.

On a roadblock, if retries remain, the runner appends to the list:

`on_roadblock` steps, then `agent` (retry *n*), `check-result`, then the `after` steps again,

and saves the list before running on. The retry agent gets the ticket prompt plus a section saying which step failed and the last part of its output (the same length the runner keeps today for reasons), inside the untrusted-data markers, and is told to update the existing pull request rather than open another. The whole retry is resolved when it is appended, so a restart resumes it unchanged. The ticket text is the one read at the claim (approach A); edits to the ticket during a run apply from the next run **(my call)**.

`on_roadblock` is for putting the sandbox back into a state a fresh agent can start from (reset files, stop a dev server). Its output does not reach the retry agent, which can look at the repository itself **(my call)**. An `on_roadblock` step that fails is recorded in history and the retry goes on **(my call)**.

When retries run out: status `blocked`, reason naming the last failure; one history entry per try with the step and the reason.

When the list ends with every step passed: status `in_review` with the pull request URL from the last `check-result`.

### Restart record

`RunRecord` gains the saved list (each step: name, kind, resolved argv, max secs), the index of the current step, and the attempt number. Resume uses the saved list only; it never reads the playbook files again. A record from the step 2 format (no list) is resumed by rebuilding today's fixed list, as today **(my call, so an upgrade does not block a running ticket)**. The record holds prompt text with ticket data; it is in the config home, mode 0600, and never holds a token.

### Step kinds

- `run`: `sh -c <text>` in `/sandbox/<project>`. The text is the owner's, from the playbook file, never ticket data.
- `instruction`: a separate `claude -p` call in `/sandbox/<project>` with: the same rules as the agent (work dir, branch, never merge, untrusted data), the ticket inside the markers, and the instruction. `claude -p` exits 0 almost always, so the exit code alone cannot tell a failed check. The prompt therefore tells Claude to finish by writing `/sandbox/step-result.json` as `{"status":"pass"}` or `{"status":"fail","reason":"..."}`. The runner removes that file before the step and reads it after. `fail`, a missing file, or invalid JSON is a roadblock with that reason **(my call: missing counts as fail, so a check that never reported cannot pass)**. A non-zero exit is a roadblock too.
- `skill`: the same as `instruction`, with the prompt asking Claude to run that skill (`/name`) and then write the same verdict file. If the skill does not exist in the sandbox image, Claude reports `fail`, or the file is missing; either way it is a roadblock.

### Screenshots

When a run ends, by any outcome except `Cancelled`, the runner lists `/sandbox/screenshots/` (PNG, JPEG and WebP only, at most 20 files, each within `max_attachment_mb`; **my call**), reads each through `sandbox_exec` output in chunks (for example `base64`), and saves it with `Store::add_attachment` under the name `screenshot-<run start, UTC, YYYYMMDDTHHMMSS>-<file name>`, actor `runner` **(my call)**. Collection happens once per run, not per try: `prepare` empties the folder at the start and the agent may overwrite files across tries, so what is left at the end is the latest state. The time stamp keeps a second run (the ticket queued again in its kept sandbox) from colliding with the first, since `add_attachment` never overwrites (`src/store.rs:845`). A name that still collides is skipped with a history entry. Anything over the limits is skipped with one history entry. A `visual.toml` playbook supplies the instruction that makes the agent take them; the runner itself has no `visual` special case.

### Seeing what will run

New command `millhouse playbook show T-0007` prints the expanded list for that ticket (files that fit, then each step), without running anything **(my call)**. It is how the owner checks a playbook after editing it.

### What the owner sees

- History: one entry per roadblock (`runner: attempt 2: cargo test failed: …`), and the final outcome as today. No entry per step **(my call, to keep history readable)**.
- `GET /api/runner` today returns one runner-wide `{running, reason}` (`src/http.rs:538`). It gains a per-ticket list, `tickets: [{id, step, index, total, attempt}]`, keeping the existing fields. On the board, a `working` card shows one line such as `cargo test · 6/7 · try 2`. Nothing more on the board in this step; the redesign is step 4 **(my call)**.

## What is left to the builder

Module layout (a `playbook` module split into loading and expansion), the TOML structs, how a step's default name is derived, the exact retry prompt wording, how files are read out of the sandbox (`base64` or another command) and how chunks are joined, the `RunRecord` JSON shape and its versioning, the CLI (command line interface) wiring of `playbook show`, tests (the fake osh server in `tests/` extended for multi-step and retry runs).

## Open points for the owner

- Whether a failing `before` step should also retry (my call: no).
- Whether a missing verdict file should fail an `instruction` or `skill` step (my call: yes).
- A per-step `on_fail = "ignore"` for steps that should only report: not in this step.
