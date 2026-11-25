# Live view (transcript), messages any time, and messages to sub-agents

Status: approved by the owner, 2026-11-25. Items marked **(my call)** are choices I made, not ones the owner made. Builds on `2026-11-24-type-to-agent-design.md` (inbox, `Runner::message`, the first live view), which is merged.

## Why

The owner tried the first live view on T-0004 and disliked it (2026-11-24): the playbook's prompt looked like their own message, markdown showed raw, long commands were cut, folded output left stray `+22 lines` rows, half the part was empty, and `i` silently did nothing after the step ended. They want the view to read like Claude Code, and to be able to talk to the agent at any time, including to a single sub-agent.

## Decisions (owner, 2026-11-24)

- Look: mockup **A, Transcript**, for both the terminal app and the web, with the agents listed **on the left** (as the steps in mockup B), not as tabs on top. Mockups: https://claude.ai/artifact/AJgBJMjSy21z1sKFFBNSsP (`A · Transcript` and `A · Transcript, busy`).
- "Helper" is renamed **sub-agent** everywhere.
- A message after a step ended: **option C**. By default it starts a **follow-up run**; the owner can instead send it as a **quick turn**.
- A message while a non-agent step runs is **queued** and goes in at the next point it can.
- Messages to a sub-agent: **(a), relayed by the main agent** with its `SendMessage` tool.

## Checked facts (2026-11-24, claude 2.1.331, headless as millhouse runs it)

- A `parent_tool_use_id` on an input message is ignored: the message goes to the main agent. Main then forwarded it to the sub-agent with its `SendMessage` tool (`{"to": "<agent id>", "message": …}`), which resumed the sub-agent although it had already finished; the sub-agent answered.
- The sub-agent's agent id appears in the `Agent`/`Task` tool's result text; its own events carry `parent_tool_use_id` = that tool call's id.
- From the earlier spec: a mid-turn message folds into the running turn; claude does not exit on stdin EOF; `--replay-user-messages` echoes input messages with `isReplay: true`.

## Approaches

- **Chosen: A, Transcript, agents on the left.** Close to Claude Code; one column of what happened, in order.
- B, Steps timeline (steps on the left, one line per tool call, a result box). Clear history, less of the agent's own words.
- C, Conversation (chat bubbles, tool calls folded to one line). Reads well, hides what the agent did.

## Design

### 1. The live part (terminal app and web, the same layout)

```
┌ ✓ T-0004 Test README ───────────────────── instruction 5/5 · try 1 · $0.08 ┐
│ agents             │ ▸ step prompt (23 lines)                              │
│ ◐ main      2m14s  │ ⏺ Bash(git diff main --stat && git diff main | tail …) │
│   ◐ find auth 1m02 │   ⎿ 1 file changed, 2 insertions(+)                    │
│   ✓ read tests 38s │     … +14 lines                                        │
│                    │ > use the existing session cookie                      │
│                    │   you · 14:06 · read                                   │
│                    │ ⏺ Understood: I'll reuse **SessionCookie** …           │
│ j/k agent · enter  │ ┌───────────────────────────────────────────────────┐ │
│                    │ │ > _                     enter send · tab follow-up │ │
└────────────────────┴─┴───────────────────────────────────────────────────┴─┘
```

- **Header:** status mark, id and title on the left; step `name n/N`, try, time and cost on the right.
- **Agents list (left):** `main`, then each sub-agent indented under it, with ◐ running / ✓ done / ✕ failed and its time. `j`/`k` move, `enter` shows that agent's transcript. A one-line note says sub-agents run inside main. In the web it is a column of buttons. The list hides itself when the live part is narrower than 60 columns **(my call)**; then `tab` cycles agents as today.
- **Transcript (right), in order:**
  - Step separators: `── instruction · try 1 ──` between steps of a run.
  - The step's prompt (the inbox's first line) folds to `▸ step prompt (N lines)`; `enter` on it unfolds. It is never drawn as the owner's message.
  - A tool call: `⏺ Tool(main argument)` wrapped, never cut; its output under `⎿`, 3 lines, then `… +N lines` on the same block. Diffs and todo lists as today (red/green, `☐ ◐ ☑`), with tab indentation kept.
  - A sub-agent call (`Agent`/`Task`): while running, its own tool calls indented under it behind a thin rule, the newest with ◐; when done, it folds to one line with its answer's first line and `N tool calls · time`.
  - The agent's text: markdown drawn — bold, inline code, bullets, numbered lists, headings, fenced code blocks (monospace, no highlighting). TUI and web use the same subset **(my call)**.
  - The owner's messages: `>` on a shaded row, with a status line (below, §3).
  - The end of a step: `✓ step passed · 3 turns · 41s · $0.08` or `✕ …` with the reason.
- **Input line (bottom), always visible:** it says what a message would do now (§2): `> type to the agent`, `> queued: goes in after "tests"`, `> follow-up run (tab: quick turn)`, or why none can be sent (`the ticket is done`). In the terminal app `i` focuses it; `enter` sends, `shift-enter`/`alt-enter` new line, `tab` switches follow-up run / quick turn when that choice exists, `esc` leaves. In the web it is the text box with a small "follow-up run / quick turn" switch.
- **Zoomed live part keys:** `j`/`k` scroll, `{`/`}` pick a tool block, `enter` folds/unfolds it (as merged). The agents list takes `j`/`k` only when focused **(my call)**: `h`/`l` move focus between list and transcript.
- The empty-top problem: the transcript fills from the top and follows the end (`G`) as today.

### 2. What a message does, by the ticket's state

| Ticket state | What happens | Input line says |
|---|---|---|
| A claude step runs | Into its inbox now (merged behaviour) | `> type to the agent` |
| A non-agent step runs (tests, prepare, checks) | **Queued.** Goes in when the next claude step of this run starts, as extra lines after its prompt; if the run ends with no claude step left, it starts a follow-up run | `> queued: goes in after "<step>"` |
| `needs_you` | The answer box, as today | `> answer the question` |
| `queued` (with or without a saved session; owner ruling 2026-11-25) | **Queued** for the coming run: goes in after the prompt of its first claude step | `> queued: goes in when the run starts` |
| `in_review`, `blocked`, `backlog` with a saved session | **Follow-up run** (default) or **quick turn** | `> follow-up run (tab: quick turn)` |
| No agent session yet (never ran) | Refused: "no agent has worked on this ticket yet; queue it" | the reason |
| `done` | Refused: "the ticket is done; its worktree is gone" | the reason |

- **Follow-up run:** the ticket moves to `working` and gets a run slot like any run. The runner prepares the worktree as usual, then runs one claude step that resumes the main agent's last session (`--resume <session id>`) with the owner's message as the inbox's first line; then the playbook's `after` steps (check result, commits, push, as configured). The ticket ends `in_review` or `blocked` as a normal run does. Details in §5.
- **Quick turn:** the same resumed claude step, with no `after` steps and no status change; the ticket keeps its status (the live part shows the turn). It still takes a run slot and the worktree lock, so it never runs beside another run of the same ticket **(my call)**. Meant for questions that should not touch code; if the agent does change files, nothing pushes them until the next run, and the live part says so at the end **(my call)**. Details in §5.
- **Queue:** queued messages are kept per ticket in the runner's state file, so a restart keeps them **(my call)**; details in §5. They are delivered in order. A message queued for a run that then blocks starts nothing by itself: it waits, shown as queued, until the owner re-queues the ticket or sends a follow-up **(my call)**.
- **No message is lost:** every message ends as read by an agent (replayed), still queued (visible), or refused with a reason; a message that cannot be delivered when its run ends becomes an owner comment, as merged.

### 3. Messages to a sub-agent (relay through main)

- In the agents list, choosing a sub-agent makes the input line say `> to <sub-agent> (via main)`.
- millhouse sends main one message: `The owner says to sub-agent "<name>" (agent id <id>): <text>. Forward it to that sub-agent with SendMessage, unchanged, then continue.` (exact wording: the builder's, kept short).
- The transcript shows `> to find auth code: <text>` with a status: `sent` → `read by main` (replayed) → `forwarded` (main's `SendMessage` to that id seen). If the step ends before `forwarded`, the status says `not forwarded` and the message becomes an owner comment.
- A finished sub-agent can be messaged too: the forward resumes it (checked).
- Before any step has run, or when the sub-agent's agent id is unknown (not yet in its tool result), the box offers only main.

### 4. Rename

"helper" → "sub-agent" in the terminal app, the web, the README and the live events' wording.

## Goals, non-goals

- Goal: the live part reads like Claude Code, the same in terminal and web.
- Goal: the owner can message the agent at any time before `done`, and a single sub-agent through main.
- Non-goal: a direct line to a sub-agent (headless claude has none); syntax highlighting; editing a sent message.
- Anti-goal: a message that seems sent but goes nowhere; a follow-up that changes code and skips the checks without saying so.

### 5. Settled after the builder check (all **(my call)**)

- **Session id.** Today only a question keeps one (`Asked.session_id`, `src/runner_state.rs:46`); a normal run's report has `session_id` (`src/playbook.rs:992`) but drops it. The runner now keeps, per ticket, the main agent's latest session id and the step it came from, in the runner's state file, written after every claude step and kept after the run ends and across restarts. "No agent session yet" means none was ever kept. `done` clears it with the worktree.
- **A follow-up's plan.** A fresh plan from `build_plan`, the ticket's current playbook: its `prepare` steps (the worktree exists, so they are quick), then one claude step `follow-up` that resumes the kept session with first line `The owner sent you a message after your work ended: <text>`, then the playbook's `after` steps exactly as a normal run (check-result, retries and `on_roadblock` as configured; same branch, so the same pull request). The `before` steps are left out. `check-result` always follows the claude step, even in a playbook with no `after` steps, since only it ends a run with a pull request; so the first line also gives the rule on the result file and the ticket's known pull request (amended 2026-11-25, ruling F1). The message leaves the queue once the follow-up's job runs: a run that blocks before then, or whose kept session is gone (a roadblock `could not continue the agent's session for the owner's message`, with no retry left), keeps it queued. History: `runner: follow-up run for the owner's message`.
- **Quick turn.** A run with one claude step (the resumed session, same first-line wording) and nothing else. It never changes the ticket's status, so the restart logic that keys on `working` does not apply: it is not saved as a resumable run; a quick turn cut by a restart ends, and its message, if unread, becomes an owner comment. It counts against `max_concurrent`, pause and budget like a run, and holds the worktree lock. When it ends, if `git status` in the worktree shows changes, the live part says `files changed; a follow-up run would check and push them`.
- **Queue.** A new per-ticket list in the runner's state file (not `RunRecord`, which is per run), each entry `{text, target, queued_at}`. At the start of a claude step, after its prompt's replay is seen, the queued messages are appended through the inbox like any send and leave the queue; their status then follows the normal one (sent → read). A queue left when the run ends starts a follow-up run; a queue left when the run blocks waits, as said in §2.
- **Inbox everywhere.** Follow-up and quick-turn steps use the inbox argv, so mid-turn messages work in them too.
- **Sub-agent id and the relay.** The id is read from the `Agent`/`Task` tool result text; the builder confirms the exact text on claude 2.1.331 (the 2026-11-24 test showed an id like `a6f2fde616f365df0`). The name shown is the call's `description`, else `sub-agent N`. "Forwarded" = a `SendMessage` tool call whose `to` is that id. The `read by the sub-agent` status is dropped: a resumed sub-agent's events cannot be tied to the forward reliably. A sub-agent target is kept by queued messages; when no claude step runs, a follow-up or quick turn carries the relay wording as its first line.
- **Telling the prompt from the owner's message.** The live `step` event gains `first_line: "prompt" | "owner"`; only `"prompt"` folds to `▸ step prompt`.
- **API and MCP.** `POST /api/tickets/{id}/message {text, mode?: "follow_up" | "quick", agent?: "<agent id>"}` answers 202 with `{"status": "sent" | "queued" | "started"}`; 409 with the reason when refused; 400 and 404 as now. MCP `message_agent` takes the same optional `mode` and `agent`. `mode` is used only when no claude step runs; default `follow_up`.
- **Rename scope.** The details part's `main + N helpers` (`src/tui/view/details.rs:157`), the TUI agent tab wording, the README and tests' names; `helper_ok` in the MCP panel is a different helper and stays.

## Left to the builder

- The markdown subset's parser (no new dependency if the code already has one; else a tiny line-based one).
- The exact relay and follow-up wording, kept short.
- Tests: every row of §2's table; the queue surviving a restart; a follow-up run that passes and one that blocks; a quick turn keeping the status and one cut by a restart; the session id kept after a run ends and a restart; the relay statuses including `not forwarded`; the prompt folded, never drawn as the owner's; markdown drawing; the agents list narrow fallback.
