# Live view of a working agent (cockpit item 2): design

Status: approved by the owner on 2026-11-20. Parents: `2026-11-20-agent-questions-design.md` (built) and the cockpit direction agreed the same day. Items marked **(my call)** are choices I made, not ones the owner made.

## Intent and why

The owner wants "an easy way to see my autonomous agents working on sandboxes environments". Today a `working` ticket shows only the step name, the try and the cost. This step lets the owner see what the agent is doing, step by step, while it runs, and read it back afterwards. It is engine work: the API produces the events; today's board gets one plain section, and the terminal app and the redone web page (items 4 and 5) will display the same events properly.

## Decided by the owner

- Read-only. Typing into a running agent is not part of this (answers go through questions, item 1; a "take over" shell comes with item 4).
- Option C: the server reads from the sandbox only while someone watches; when a step ends, the runner saves its whole transcript once.

## Facts this rests on (checked 2026-11-20, Claude Code 2.1.329, on the host; osh source)

- `claude -p ... --output-format stream-json --verbose` prints one JSON object per line: `system` lines (init, hooks), `assistant` lines (content blocks `text`, `tool_use` with `id`, `name`, `input`), `user` lines (`tool_result` blocks with `tool_use_id`), `rate_limit_event`, and a last `result` line with the same fields as today's JSON report (`subtype`, `is_error`, `num_turns`, `total_cost_usd`, `session_id`, `result`). `assistant` and `user` lines carry `parent_tool_use_id` (set for a subagent's events).
- `parse_report` (`src/playbook.rs`) already takes the last line that is an object with `"type":"result"`, so it reads this format unchanged.
- osh keeps a job's stdout as a file in the sandbox. `job_output` returns it from any byte offset, at most 65536 bytes per call, with the next offset and `more`; each call is one command run in the sandbox. It works while the job runs and for 7 days after.
- Checked the same day in an osh sandbox: the flags work together with `--settings` and the `Stop` hook, the last line is the `result` object, and a 4 MB tool result arrived as one line of about 33 KB (Claude cuts it), so the line limit below is only a guard.

## Goals

1. While a Claude step runs, a client can follow its events with a delay of a few seconds.
2. After a step ends, its transcript is kept on the owner's machine and can be read back, per ticket, per run, per step.
3. A `run` step (a shell command such as `cargo test`) can be followed live too, as plain output lines.
4. Watching never changes a run: a failure to read, parse or save a transcript is a note, never a roadblock.
5. Budgets, usage-limit pauses, questions and restarts work exactly as before.

## Non-goals and anti-goals

- No input to the agent, no terminal in the page.
- No new cockpit screens: one plain "Live" section in today's ticket drawer.
- No search across transcripts, no MCP tool for them, in this step **(my call)**.
- Anti-goal: transcript text reaches a ticket file, the ticket history, a pull request or a shell command. A transcript can hold anything the agent printed, including secrets it read.
- Anti-goal: the runner calls into sandboxes for output nobody is watching.
- Anti-goal: one huge tool result makes the server use unbounded memory or stops the step's report from being read.

## Approaches considered

- **A. Live only**: nothing stored; past steps readable only while osh keeps the job (7 days) and the sandbox exists.
- **B. Always record**: the runner follows every Claude step all the time. Full history, but a call into every running sandbox every few seconds even when nobody watches.
- **C. Live on demand, saved at the end (chosen by the owner).** Reads while someone watches; one full read when the step ends, which the runner needs anyway for the report.

## The design

### What changes in a Claude call

Every Claude step built from now on uses `--output-format stream-json --verbose` in place of `--output-format json`. Steps in a plan saved before this change keep their saved command; both formats give the same report.

### Events

The server turns Claude's lines into its own small event shape, so clients do not depend on Claude's format **(my call)**:

```json
{ "seq": 12, "kind": "tool", "id": "toolu_…", "parent": null, "tool": "Bash", "summary": "cargo test --lib" }
{ "seq": 13, "kind": "tool_result", "for": "toolu_…", "parent": null, "ok": true, "head": "running 250 tests…" }
{ "seq": 14, "kind": "text", "parent": null, "text": "All tests pass. Opening the pull request." }
{ "seq": 31, "kind": "end", "turns": 34, "cost_usd": 1.2, "outcome": "success" }
```

- `tool`: one per `tool_use` block. `summary` **(my call)**: for `Bash` the command's first line; for `Read`, `Write`, `Edit` and similar the file path; for a subagent call its description; otherwise the first text argument. At most 200 characters.
- `tool_result`: `head` is the first 20 lines, at most 2000 characters; `ok` is false when Claude marks it an error.
- `text`: the agent's own text, at most 4000 characters per event. Thinking blocks are left out **(my call)**.
- `parent`: the id of the subagent call an event belongs to, so a client can nest it.
- `output` (for `run` steps): `{ "seq", "kind": "output", "stream": "stdout"|"stderr", "text" }`, one per line, at most 2000 characters.
- `end`: from the `result` line (Claude steps) or the job's exit code (`run` steps).
- Lines of other types (`system`, `rate_limit_event`, anything unknown) and lines that are not JSON are skipped. Control characters are removed from every text. All of it is untrusted text: clients show it as text only.
- `seq` counts events of one job from 1 and is stable: the same job read again gives the same numbers.

### Following a running step

- `GET /api/tickets/<id>/live` is a server-sent event stream. It sends the events of the ticket's current step from the start, then new ones as they come, then, when the step ends, an event `{ "kind": "step", "index", "total", "name", "attempt" }` for the next step and goes on with it. It ends when the run ends. While the ticket waits (a question, a usage-limit pause, a free slot) it sends `{ "kind": "waiting", "why": "…" }` and stays open.
- A reconnecting client passes `?step=<index>&after=<seq>` and gets only what it has not seen.
- The server keeps one follower per watched job, shared by all viewers of it. It reads `job_output` every 2 seconds **(my call)** from where it stopped, and stops when the last viewer leaves or the job ends. No viewer, no reads.
- A partial last line (the job is still writing it) waits for the next read. One line may be at most 4 MB **(my call)**; a longer one is skipped, with an event `{ "kind": "note", "text": "one long line was skipped" }`.
- The follower is separate from the run: an osh error makes it send a `note` event and try again at the next interval; it never touches the run.

### Saving a transcript

- When a Claude step's job ends, the runner reads its whole stdout once, in order, writing it to a file as it goes, and takes the report from the last `result` line. This replaces today's read of at most 1 MB.
- Limits **(my call)**: at most 32 MB is saved per step; beyond that the rest is read but not saved (the report line is still found), and the file ends with a note line. Reading stops at 128 MB with today's "no usage report" note.
- Where: `<millhouse home>/runs/<ticket id>/<run start>/<NN>-<job id>.jsonl` (Claude's lines as they came), plus `run.json` in the same folder listing each saved step: index, name, attempt, job id, file, bytes, turns, cost, outcome. Folders are mode 0700 and files 0600, like the run records.
- A step that runs more than once (after a usage-limit pause, or resumed after an answer) has one file per job, so nothing is overwritten.
- `run` steps are not saved **(my call: build logs are large, and a failed one already puts its last output in the history)**.
- A failure to write (disk full, permissions) adds the history note `runner: <step>: transcript not saved (<reason>)` and the run goes on; the report is still read.
- After a restart, a step whose ended job is followed again is read again and its file written again; the result is the same file.
- Retention: `[runner] keep_transcripts_days`, default 30, `0` keeps them for ever **(my call)**. Older run folders are removed when `millhouse serve` starts and once a day.

### Reading back

- `GET /api/tickets/<id>/runs` → the runs that have saved steps, newest first, each with its `run.json` content.
- `GET /api/tickets/<id>/runs/<run start>/<file>` → that step's events as a JSON array, in the event shape above; `?after=<seq>&limit=<n>` pages through a long one (default and most 500 per call) **(my call)**.
- Path parts are checked against the listed runs and files; nothing else under the home can be read.
- All three routes are behind the same token as the rest of the API.

### What the owner sees in this step

Today's ticket drawer gains a "Live" section: the events of the current step, newest at the bottom, a tool call and its result on two lines, subagent events indented once; for a ticket that is not running, a list of its saved steps to open. Plain text, no styling work beyond what is needed to read it.

## What is left to the builder

First, in a real osh sandbox: `claude -p` with `stream-json --verbose` and the `Stop` hook settings together; the report on the last line; a step with a large tool result (read a file of a few megabytes) to see line sizes. If the format differs in the sandbox, stop and report.

Then: where the follower lives and how the HTTP layer reaches it (the answer function shows one way), the event parser's module, the exact summary rules per tool, how `run.json` is written safely (temporary file, then rename), the daily cleanup, the drawer section's layout, tests (the fake osh extended with a job whose output grows between reads).

## Open points for the owner

- 30 days of transcripts by default.
- `run` steps are shown live but not saved.
- Thinking blocks are left out of the view (they stay in the saved file).
