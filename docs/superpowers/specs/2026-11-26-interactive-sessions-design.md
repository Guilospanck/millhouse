# Interactive agent sessions — design

Date: 2026-11-26. Status: draft for the owner's approval.

## Intent

Today each ticket's agent is a headless `claude -p --input-format stream-json` process fed by an
inbox fifo, and millhouse draws its own picture of the transcript. That picture can never be the
real thing: slash commands are refused, `esc` does nothing, sub-agents need a home-made relay, and
the `L` split starts a *second* Claude on the same session that neither sees nor is seen by the
running agent (the history forks).

The owner wants each ticket's agent to be **one real, interactive Claude Code session** running
inside the sandbox, which they can look at and type into from the terminal app and the web page
exactly as they would any Claude Code session — the way herdr shows agents. Millhouse keeps
running the ticket pipeline around that session.

Success: the live part *is* the agent's Claude Code screen; whatever works in Claude Code (slash
commands, `esc`, `@file`, images, its own sub-agent views and messaging) works there; the
pipeline still drives tickets to review on its own; and millhouse never confuses the owner's own
turns with the end of a step.

## Goals

- One interactive `claude` per ticket, in a tmux session inside the sandbox.
- Pipeline Claude steps (the agent step, instruction steps, skill steps, follow-ups) become
  prompts given to that one session, each with a step ID.
- Step outcome comes from an explicit report by the agent (a tool call), not from inferring it.
- Terminal app live part renders the real pane and forwards keys to it.
- Web page shows the real pane in a browser terminal.
- The owner can steer any time; the pipeline pauses when they do and resumes only when they say.
- The sandboxed Claude has the owner's `CLAUDE.md`, skills and plugins (via osh's agent sync).

## Non-goals

- Reading the screen to infer state (herdr's screen manifests). Hooks and explicit reports only.
- A pane per Task-tool sub-agent. Sub-agents run inside the main Claude; Claude Code's own
  sub-agent views in the pane cover them.
- Opening network access from the sandbox to the host.
- Changing `prepare`, plain shell (`run`) steps, cleanup, or the board/ticket model.

## Anti-goals (a failure even if it technically works)

- Two Claude processes on one session, ever.
- Millhouse continuing the pipeline while the owner is steering.
- An agent that can finish a step without saying so, or a step "finished" by the owner's own turn.
- Losing a running agent because a connection, the server, or the laptop's sleep dropped.

## Approaches considered

**Where the session lives**
- **tmux inside the sandbox (chosen).** Claude survives connection drops, server restarts and
  sleep. Every control action goes through `openshell` / osh. Clients attach with
  `openshell sandbox exec --tty … tmux attach`.
- tmux on the owner's machine running `openshell sandbox exec --tty -- claude …`. Simpler to
  drive, but a dropped connection kills Claude mid-step. Rejected.

**How the agent's reports reach millhouse**
- **In-sandbox event file (chosen).** Verified 2026-11-26: the sandbox cannot reach the host
  (`curl http://host.docker.internal:7878` → "Could not resolve host"; `openshell forward` is
  host→sandbox only). Reports stay inside the sandbox; the server follows them with a long-running
  osh job, as it follows job output today. Cost: ~2 s latency, a reporter installed in the sandbox.
- Sandbox policy rule + millhouse MCP over HTTP. Direct, but punches a hole in the isolation of an
  agent that runs with permissions skipped. Rejected.

**Knowing when a step is done**
- **Explicit report tools (chosen)** — `step_done`, `ask_owner`, `step_stuck`, each carrying the
  step ID.
- Inferring from the `Stop` hook / result files. Rejected by the owner as hacky: it cannot tell
  the owner's turn from the step's end.

**How the next step reaches Claude**
- **`Stop` hook returning `decision: block` with the next prompt as reason (chosen).** Nothing is
  typed into the input box, so half-typed owner text is never mixed with it.
- `tmux send-keys`. Kept only for owner-initiated actions on an idle session (see below).

**Showing the session** — owner chose real terminal rendering in both clients (A/A) over a
read-only preview + attach split (terminal app) and a transcript drawing (web).

## Design

### Verified environment (sandbox `mh-p-millhouse`, 2026-11-26)

tmux 3.5a at `/usr/bin/tmux`; Claude Code 2.1.332 at `/usr/local/bin/claude`, which has
`--session-id <uuid>`, `--resume`, `--mcp-config`, `--settings`, `--append-system-prompt`.
No sandbox→host network.

### 1. The session

- Started after `prepare`, when the ticket's first Claude step is reached:
  `tmux new-session -d -s <ticket-id> -c <worktree> -- claude --session-id <uuid>
  --dangerously-skip-permissions --settings <hooks settings> --mcp-config <reporter>
  "<first step prompt>"`. Millhouse chooses the session UUID, so it knows it from the start.
- tmux option `window-size latest` so the most recent client sets the size; clients don't fight.
- Lives while the ticket is working, needs_you or in_review. Killed when the ticket is done
  (cleanup). If it is gone (sandbox restarted) and is needed — a step to give or a client
  attaching — it is restarted with `claude --resume <uuid>` (same flags).
- Permissions stay skipped, as today, with the existing settings that suppress the skip prompt.
- One sandbox is shared by a project's tickets; one tmux server in it holds one session per ticket.

### 2. Steps as prompts

- `prepare`, plain shell steps and cleanup stay as osh exec commands, unchanged.
- The agent step, instruction steps, skill steps and follow-ups become prompts given to the
  ticket's session. Each prompt names its step ID and tells the agent to finish by calling a
  report tool with that ID. Retries (`agent (try N)`, `on_roadblock`) are prompts to the same
  session, not fresh sessions.
- The runner's result check (`check-result`, `judge_result`) and `after` steps run as today,
  reading the outcome from the agent's report instead of `result.json` / `step-result.json`.
- Cost: shared context, so long tickets compact sooner; gain: every step knows what came before.
- **Per-step `model` / `effort`** (owner's decision): the session starts with the agent step's
  model and effort. A step whose `model` or `effort` differs gets it as an instruction in its
  prompt ("do this step in a sub-agent using `sonnet`, low effort"), the way the owner's
  `CLAUDE.md` model rules already work. No refusal at validation, no check of what actually ran.
- **Timeouts** (my call): a Claude step's `max_secs` blocks the ticket when it passes but never
  kills or interrupts the session. The clock stops while the owner is steering or an `ask_owner`
  is pending.

### 3. Reports (the event file)

- Per ticket: `/sandbox/tickets/<id>/events.jsonl`, append-only, one JSON object per line.
- Writers:
  - **Reporter tools** exposed to Claude via `--mcp-config`:
    `step_done(step, result: pass|fail, summary, pr_url?)`, `ask_owner(step, question)`,
    `step_stuck(step, reason)`. They validate arguments before writing and return the error to
    the agent (e.g. "`pass` on the agent step needs `pr_url`") so it can correct itself.
  - **Hooks** in the session's settings: `SessionStart` (records session ID; catches `/clear`,
    which changes it), `UserPromptSubmit` (the owner spoke — see §5), `Stop` (idle; also the
    hand-off point, §4).
- Reader: one long-running osh job per ticket (`tail -F` from a saved offset) followed like job
  output is today. The offset is persisted in runner state for restart recovery.
- The server re-validates every line; a bad line becomes a ticket comment, never a crash.

### 4. Hand-off between steps (the `Stop` hook)

The `Stop` hook decides, from files the server writes into the ticket folder:

| State when Claude stops | Hook answer |
|---|---|
| Owner is steering (§5) | allow stop |
| Current step reported (`step_done`/`step_stuck`) and a next-step prompt is waiting | `block`, reason = next prompt (consumed) |
| Current step reported, no next prompt yet (server still judging) | allow stop; server delivers later (below) |
| `ask_owner` pending | allow stop (ticket shows needs_you) |
| Current step not reported | `block`, reason = "Report step N with step_done, ask_owner or step_stuck" (once per stop, honouring `stop_hook_active` as today) |

When the server has a next prompt but the session is already idle and not steered, it delivers it
by typing `/next` (below) into the idle pane. This is the only pipeline-initiated typing, and only
into an idle, unsteered session.

### 5. Steering

- **The pipeline runs on its own by default**, whether or not anyone is attached. Being attached is
  not a signal.
- **The owner typing a prompt is the signal.** `UserPromptSubmit` fires only for prompts submitted
  in the session (hook-delivered steps do not trigger it). It sets the ticket to *steering*:
  the pipeline pauses; when Claude stops, nothing new is given.
- While steering, the next step shows as ready everywhere (live part border, board card, left
  list, web): `◆ you're steering · step 4 ready: run review`.
- **Only the owner hands back** — never on a timer. Ways: `/next` in the session (a Claude Code
  custom command millhouse installs; its body runs a reporter command that prints the next step
  prompt and clears steering; `UserPromptSubmit` must not count `/next` as steering), a key in the
  terminal app, or a button on the web page (both type `/next` into the idle pane).
- **A report made during a steered turn counts** (my call): if the agent calls `step_done` while
  the owner is steering, the server judges it at once (result check, in_review, `after` steps).
  Only the *next prompt* waits for `/next`. The report is the agent's explicit act, so it does not
  break the "step finished by the owner's turn" anti-goal.
- Per-ticket switch **"ask before each step"**: every step waits for `/next`, even unsteered.
  Kept in runner state, not as a new ticket field (my call).
- Answering `ask_owner`: the owner just types the answer in the session. A prompt submitted while
  a question is pending is the answer, not steering; it clears needs_you. Answers given elsewhere
  (MCP `answer_ticket`, web) are typed into the idle pane.

### 6. Terminal app live part

- **Amended 2026-11-27 (owner's decision):** the terminal app does not spawn `openshell` itself.
  It connects to the same server websocket bridge as the web page (§7), so one attach path serves
  both clients and a terminal app driving another computer's server over its ssh tunnel still gets
  the pane. The server spawns `openshell sandbox exec -n <sandbox> --tty -- tmux set-option -t
  =<ticket-id> mouse on ; attach -t =<ticket-id>` in a pseudo-terminal per connection. The terminal app parses the bytes with
  `vt100`, draws with `tui-term`, and writes keys back over the websocket. The pane takes the live part's size; `z` (zoom) gives Claude the full screen.
- Two focus levels: **part focused** — millhouse keys work (`tab` between tickets' sessions,
  `ctrl-h/j/k/l` between parts); **in the session** (`enter` or `i`) — every key, `esc`
  included, goes to Claude. One reserved key leaves; the border shows the level.
- `tab` switches between tickets' sessions. No millhouse sub-agent tabs; the left part may still
  list sub-agents read from Claude's session files.
- `L` and `F` splits are removed (the live part is the session). `t` (shell) stays.
- Shell step output (`prepare`, `run`, `on_roadblock`, `after`) gets a **"steps" tab** in the live
  part beside the Claude pane, fed by the existing follower code (my call). Same on the web.

### 7. Web page

- A websocket endpoint per ticket on the server bridges a browser terminal (xterm.js) to a
  pseudo-terminal running the same `openshell … tmux attach` command. Same steering banner and
  hand-back button.
- **Amended 2026-11-27:** the websocket is not behind the bearer token (browsers cannot set
  headers on a websocket). A client asks for it with the token (`POST
  /api/tickets/{id}/terminal`) and gets a single-use nonce good for 30 s; `GET
  /ws/terminal/{nonce}` redeems it, under the same Host check as the API, and a foreign `Origin`
  is refused.

### 8. Status, cost, limits

- working / needs_you / in_review / blocked follow from reports and the runner's checks as today
  (`ask_owner` → needs_you; agent `step_done pass` + pr_url → result check → in_review; `step_stuck`
  or failed checks → blocked).
- Cost is estimated from the token usage in Claude's session file (`~/.claude/projects/…/<uuid>.jsonl`
  in the sandbox), read with the event follower or after each step.
- `--max-turns` / `--max-budget-usd` do not exist interactively. Budget stays **per step**
  (my call): usage counted from the step's prompt to its report, the owner's steering turns not
  counted. When it passes, millhouse stops giving steps and blocks the ticket; it leaves the
  session alone. The turn cap is dropped.
- Usage limits: detected from the session file's API-error entry; the context-wide pause works as
  today, then the same step is re-given.

### 9. History

- History is Claude's session file, copied into `<home>/runs/<ticket>/…` after each step (replacing
  the copy of headless stdout). The saved-runs views read that format, and keep reading the old
  headless-stdout copies so older runs still open (my call).
- A `done` ticket still refuses follow-ups and answers, as today (my call), so killing its
  session at done loses nothing.

### 9b. The owner's Claude setup in the sandbox

Goal (owner): whatever the owner does in a sandboxed session works as on the host — same
`CLAUDE.md`, skills, plugins.

- Millhouse reuses osh's agent sync (the `K` "Install agent skills" action, `osh sync-agents`,
  oh-my-openshell `tui/core/src/agents.rs`) rather than copying files itself. That sync already:
  reinstalls `npx skills` skills at a pinned CLI version, copies own skills with symlinks
  dereferenced, reinstalls plugins with `claude plugin install` (skipping host-only LSP plugins),
  copies `CLAUDE.md` and cleaned tmux/workmux/git config, never copies `settings.json`, `hooks`,
  `~/.claude.json` or `skills/synced`, and checks/generates the network policy the installs need
  (`--preflight`, `--gen-profile`).
- When millhouse creates a sandbox it runs that sync for `claude-code` with the default items.
- No automatic updates, as with `K`. A "refresh agent setup" action (terminal app key + MCP tool)
  re-runs the sync for a project's sandbox.
- Millhouse's own hooks, reporter MCP and `/next` command are passed per session
  (`--settings`, `--mcp-config`, a commands dir) so a sync never overwrites them.
- Builder must check: today the *apply* phase of the sync runs inside osh's TUI. If osh has no
  non-interactive apply, the work includes adding one to osh (e.g.
  `osh sync-agents --apply --only <ids> <sandbox>`).

### 10. Restart and recovery

- The tmux session survives a server restart. On start the server checks `tmux has-session`
  through osh, re-follows each ticket's event file from its saved offset, and continues from the
  saved step. A missing session is restarted with `--resume` when next needed.
- A working ticket whose session and record are both gone is blocked "lost run", as today.

### 11. What goes away

The inbox (fifo, `tail -f`, `COUNT_SCRIPT`, replay counting), `--replay-user-messages`, the `/`
ban, quick turns (typing in the pane replaces them), the sub-agent relay, `result.json` /
`question.json` / `step-result.json` and their Stop-hook rule, `--max-turns`, the headless
report-line parsing, and Followers polling Claude job output. Follow-ups stay, as a millhouse
action that gives the follow-up prompt and re-runs the check and `after` steps.

## Left to the builder

- The reporter's form: a stdio MCP server (Linux binary built from this crate, or a script if the
  sandbox image has a runtime) — check what the image has. Installing it into the sandbox
  belongs in `prepare` / sandbox setup.
- The reserved "leave the session" key: one Claude Code does not bind; confirm by hand.
- Price table for the cost estimate and where it lives.
- Exact event-file line schema and hook scripts.
- Order of migration on the branch; the old headless path is removed, not kept beside the new one.
- How the server tells "owner typed" from millhouse's own `/next` in `UserPromptSubmit`
  (e.g. a one-shot marker file written just before typing `/next`).
