# Type to the agent, and a Claude Code-like live view

Status: approved by the owner 2026-11-24. Items marked **(my call)** are choices I made, not ones the owner made.

## Why

The owner wants to talk to a running agent ("type to the agent") and to see what it does the way Claude Code shows it (2026-11-23). Today an agent can only be reached when it asks (needs you, answer box), and the live part shows one line per tool call.

## Decisions

- Approach B (owner, 2026-11-23): agents stay headless (`claude -p`), with `--input-format stream-json` so the runner can send the owner's messages into the running session. millhouse draws the Claude Code-like view itself.
- Rejected, A: interactive `claude` in tmux (Herdr's way). It reverses the 2026-11-20 headless decision and loses the stream-json events the runner uses for results, cost, helpers and the live feed.

## Checked facts (2026-11-24, claude 2.1.331 on the host)

- A message written to stdin while a turn is busy is folded into that turn. A message was sent 4 s into a 10 s Bash call, and the one `result` answered both messages.
- After stdin closes, claude does not exit: still alive and idle 40 s later. So the runner must end the step itself.
- `--replay-user-messages` echoes stdin messages on stdout. The live feed can show them in order with the agent's events.
- osh exec jobs run with stdin closed (`.stdin(Stdio::null())` throughout osh). Messages cannot go through osh's stdin.

## Design

**Transport (my call).** Each claude step reads its stdin from a per-ticket inbox file, `/sandbox/tickets/<id>/inbox.jsonl`. The step script removes the inbox and makes it anew (a new file for each step), then runs `tail -n +1 -f inbox.jsonl` in the background into a fifo, runs `claude -p --input-format stream-json --replay-user-messages --output-format stream-json --verbose …` from that fifo, and kills `tail` when claude exits. A plain `tail -F … | claude` pipe would never end when claude exits by itself (a turn or budget limit), since `tail` only notices on its next write (changed 2026-11-24 while planning). `tail -f` follows the file it opened, not the name, so a feeder an earlier step left running (its cancel failed) stays on that step's old file and never reads the next step's prompt or messages (changed 2026-11-24 at the final review; it was `tail -F`). The step's prompt, which is today the `-p` argument, becomes the inbox's first line. To send a message, the runner appends one `{"type":"user",…}` line through `exec_wait`, under the ticket's lock. osh needs no change.

**Ending a step.** The runner counts the lines it wrote to the inbox and the user messages replayed on stdout. A step ends when a `result` event arrives and every written message has been replayed. The runner then cancels the job. A step ended this way is judged by its `result` event, as today, not by the exit code of the cancelled job. A `result` with messages still unread lets claude run on: it reads them and starts another turn. From the moment the runner decides to end the step, a new message is refused: "the agent just finished; your message is kept as a comment". The message goes into the ticket's history.

**When messages are accepted.** Only while a claude step runs (agent, retry agent, instruction, skill). In `needs_you` the answer box stays the way to reply. At any other time the send is refused with the reason **(my call)**.

**Interfaces.**
- `POST /api/tickets/:id/message {text}` answers 202 when the message is sent, or 409 with the reason. The size limit is `ANSWER_MAX_CHARS` (4000).
- MCP tool `message_agent(id, text)`, so the owner's own Claude can send one too **(my call)**.
- TUI: `i` opens a message box in the live part when the ticket's agent runs. `enter` sends, `shift-enter` starts a new line, `esc` closes. `i` is unbound today and fits nvim habits **(my call)**.
- Web: a text box under the live panel, shown while the agent runs.

**Live view, Claude Code style** (second part, built after the message box):
- Your messages: `› text`, in their own colour.
- Agent text wrapped as prose.
- Each tool call as a box: tool name and the main argument (path, command, pattern).
- `Edit` and `Write` show a diff: red removed lines, green added lines, up to 20 lines, then "+N more".
- `TodoWrite` shows the list with ☐ / ◐ / ☑.
- Tool output collapsed to 3 lines with "+N lines". In the zoomed live part, `enter` on a box expands it.
- Helpers (subagents) indented under the call that started them, as today.

The server's live events gain what this needs: the tool's `input` for Edit, Write and TodoWrite, and a `user` event for replayed messages. The rest of each tool's input stays out of the feed, as today **(my call)**.

## Goals, non-goals

- Goal: type to the running agent from the TUI, the web and MCP, and see the answer in the live part.
- Goal: the live part reads like Claude Code for the common tools.
- Non-goal: a full terminal emulator, or Claude Code's slash commands and permission prompts (agents run with permissions skipped).
- Anti-goal: a message that seems sent but is lost. Every message is either replayed into the session, or refused and kept as a comment.

## Left to the builder

- The exact feeder command if `tail -F` is missing in the image or does not stop when the job is cancelled. Check both in a real sandbox.
- Whether a cancelled job's process group kills `tail` and `claude` together.
- Where the per-ticket send lock lives (beside the `applying` map is the obvious spot).
- Tests: the inbox's first line is the prompt; a message mid-turn ends with one `result` and the step ends; a `result` with an unread message keeps the step running; a send after the end decision becomes a comment; a send with no claude step running is a 409; resume after an answer still works; the TUI box opens only while an agent runs.
