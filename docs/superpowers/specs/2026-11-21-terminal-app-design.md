# Terminal app (cockpit item 4): design

Status: draft for the owner, 2026-11-21, with a builder check's answers folded in. Parents: the cockpit direction agreed on 2026-11-20, `2026-11-20-agent-questions-design.md`, `2026-11-20-live-view-design.md` and `2026-11-21-projects-design.md` (all built). Items marked **(my call)** are choices I made, not ones the owner made.

Mockups: https://claude.ai/artifact/UWmKbDYLkCzwWMHtJoei2Z (private to the owner). "Look 5" is the chosen one; the "Now" frame and round 5 (frames 6 to 8) show the behaviour.

## Intent and why

The owner wants one cockpit to run the herd from the terminal they live in (Ghostty plus tmux): see every project's board, know at once when an agent needs them, answer it, watch agents work, and jump into a sandbox when needed. Today the only screen is the web board, which has no live agent view next to the board, no per-project kanban and no keyboard flow. Herdr and herdr.world are the references (board and live agents on one screen, an always-visible "needs you", computers as zones, a dot per agent); millhouse grows its own.

Success: the owner keeps `millhouse tui` open in a tmux window all day and does not need the web board for daily work.

## Decided by the owner

- A terminal app first, the web redone later (2026-11-20). Keys follow the owner's Ghostty and tmux setup (2026-11-20, see "Keys").
- Live agents and the sandbox shell open as real tmux panes: `L` a live split, `t` the sandbox shell in a new tmux window (option B, 2026-11-21).
- Layout: round 3's B (a project list, the project's board, the agent you follow under it) with C's ticket details column (2026-11-21).
- Every part can be hidden, or made to fill the window (2026-11-21).
- Several agents per ticket and several computers are shown in the design now; the engine work for them comes later (2026-11-21).
- A ticket goes to a computer the owner selects, or to "any free" one (2026-11-21).
- The look is "Look 5": rounded frames with the title in the top border, grey everywhere, Tokyo Night colours for tickets and states (2026-11-21).
- The bottom line is one slim line, as in the "Now" frame (2026-11-21).
- The usage block spans the left panel's width (2026-11-21).
- Mouse works as well as keys (2026-11-21).
- Built as `millhouse tui`, a subcommand of the main program that talks to the running `millhouse serve` over its API (approach A, 2026-11-21).

## Facts this rests on (read in the code on 2026-11-21)

- API (all behind `Authorization: Bearer <token>`, token in `<home>/token`, port from `config.toml`, default 7878): `GET/POST /api/tickets`, `GET/PATCH /api/tickets/{id}`, `POST .../status`, `.../queue`, `.../unqueue`, `.../comments`, `.../answer`, `GET .../live` (SSE, query `job`, `after`), `GET .../runs`, `GET .../runs/{started}/{file}` (pages, `after`, `limit`), `GET/POST /api/projects`, `POST /api/projects/existing`, `GET /api/events` (SSE: one `changed` event per change, nothing more), `GET /api/runner` (running, reason, per-ticket step/index/total/attempt/spent_usd/waiting_until/question, paused contexts). `src/http.rs`.
- The live feed's events (`src/live.rs` `Event`): `tool`, `tool_result`, `text`, `output`, `end`, `note`, `step`, `waiting`. `tool`, `tool_result` and `text` carry `parent`: the id of the Task tool call that started the subagent, or none for the main agent. That is what tells helpers apart today.
- Ticket statuses: `backlog`, `queued`, `working`, `needs_you`, `in_review`, `blocked`, `done` (`src/ticket.rs`). A ticket has no computer, branch or playbook field; the branch is `millhouse/<id>` (`src/playbook.rs`); the playbook comes from `playbooks::select`.
- Saved steps carry `turns`, `cost_usd`, `outcome` (`src/transcripts.rs` `StepMeta`).
- The CLI's client is a small hand-written HTTP/1.1 client with `Connection: close` (`src/main.rs` `api_request`); it cannot read a stream. `reqwest` is already in the dependency tree (through `rmcp`'s client feature).
- One osh connection (`config.osh.url`), one machine. Runs go one at a time by default (`runner.max_concurrent = 1`); a run's steps go one after another; only the step's main agent can ask a question.
- osh knows several gateways (local, VM, remote endpoints; every MCP tool takes an optional `gateway`), and `osh mcp serve` can listen beyond localhost behind a VPN. `openshell sandbox connect <name>` opens a shell in a sandbox; sandboxes are named `mh-<p|w>-<lower-cased id>`, e.g. `mh-p-t-0007` (`runner::sandbox_name`).
- Playbooks carry the money and tries: `max_usd` per step, `run_max_usd` per run, `roadblock.attempts` (default 2, at most 10) (`src/playbooks.rs`). `playbooks::select` gives a ticket's files and steps.
- `GET /api/runner` returns less than `StepProgress` holds: not `job`, `claude` or `waiting`.
- The store refuses setting `needs_you` by hand ("set only when an agent asks a question"), and queueing a ticket with problems (no context or project, for example).
- `⌘K` reaches the terminal as U+E135 (the owner's Ghostty: `super+k=text:\u{e135}`).
- `tools/go` already uses `ratatui` 0.30 (a separate developer tool, not the product).

## Goals

1. One screen with four parts: computers and agents (left), the selected project's board (top middle), the agent you follow (bottom middle), the selected ticket's details (right).
2. "Needs you" is never out of sight: its lane, its count in the bottom line, amber in the agent tree, and `n` to jump to the next one.
3. Answer a question in place, with a vim text box.
4. Watch any agent live, including a step's helpers; split one out as a tmux pane; open the sandbox shell in a tmux window.
5. Create tickets and projects, move tickets, queue and unqueue, from keys or mouse.
6. Hide any part or zoom any part; the layout is remembered.
7. Screens already shaped for several computers and several agents per ticket, showing one computer and today's helpers until the engine catches up.

## Non-goals and anti-goals

- No engine work for several computers, steps running side by side, or helpers asking questions; those are later items (see "Later"). **(my call: the design says how they will show, the build shows what exists.)**
- No editing of playbooks, config or project files from the app. No deleting tickets or projects.
- No typing into a running agent: answers go through questions; the shell is the take-over.
- Anti-goal: the app sees or prints a token other than reading `<home>/token` for its own requests. Nothing from a transcript reaches a shell command line.
- Anti-goal: the app changes a run. It is a client of the API like the web board; everything it does, the web board could do.
- Anti-goal: a lost server connection that looks like an empty board. It says "server not reachable" and retries.
- Anti-goal: keys that fight the owner's tmux (Alt+hjkl, prefix C-a, Cmd keys) or Ghostty.

## Approaches considered (decided: A)

- **A. `millhouse tui` in the main program (chosen).** ratatui and crossterm in the main crate; shares the ticket and event types with the server; one program to install.
- **B. A separate program in its own folder.** Keeps the server lean, but two programs to keep in step and the API types copied.
- **C. The server draws the screens.** Dropped: `serve` runs in the background and the screen would die with every restart.

## The design

### Shape

`millhouse tui` starts, reads the port and token as `millhouse answer` does, and opens two streams: `GET /api/events` and, for the followed ticket, `GET /api/tickets/{id}/live`. On every `changed` event it reloads `GET /api/tickets`, `GET /api/projects` and `GET /api/runner` (debounced to at most 4 reloads a second) **(my call)**. It draws with ratatui on crossterm, in the alternate screen, with mouse capture on. It needs a real terminal; without one it says so and exits 1.

A streaming HTTP client replaces the hand-written ones (`api_request`, `api_request_unlimited`) for the TUI: `reqwest` added as a direct dependency with the `stream` and `json` features (it is already compiled through `rmcp`) **(my call)**. New direct dependencies: `ratatui` 0.30 (as `tools/go`), `crossterm`, `reqwest`; a text-area crate such as `tui-textarea` is allowed for the answer box if it fits the listed keys **(my call)**.

The TUI opens one live stream per `working` or `needs_you` ticket, at most 8, so the tree and cards know every ticket's helpers, not only the followed one's **(my call: `max_concurrent` is small; a server-side summary is not worth it yet)**. When the followed ticket's step changes, its feed shows the `step` line and goes on, as the live view does.

### Server additions (read-only)

The app stays a client: nothing it does changes a run. Small read-only API additions are part of this item **(my call)**:
- `GET /api/runner` also returns each ticket's `job`, `claude` and `waiting` (already in `StepProgress`).
- `GET /api/tickets/{id}/plan`: the selected playbook files, the step list (names and kinds), `run_max_usd`, `attempts` (from `playbooks::select`). This feeds the timeline's next steps, "try 1 of 3" and the budget bar (`spent_usd / run_max_usd`; no bar when no budget is set).
- `GET /api/computers`: one entry today, `{ name: "this Mac", local: true, max_concurrent, in_use }`; "seen" is the server's own clock while it answers, so it is always green while reachable **(my call: no heartbeat exists yet)**.
- `GET /api/cost/today`: dollars per hour for today, summed from saved steps (`cost_usd`, dated by their run's `started`) plus running steps' `spent_usd`.
- `GET /api/usage`: Claude usage per context (see below).

### Claude usage meters

The owner wants the usage meters (2026-11-21: "they do matter to me").

- **Source (checked 2026-11-21 with `claude -p --output-format stream-json --verbose`):** Claude's stream prints `{"type":"rate_limit_event","rate_limit_info":{"status","resetsAt","rateLimitType","unifiedWindows":{"seven_day":{"utilization":0.02,"resetsAt":1795820400,"status":"allowed"}, ...}}}`. `utilization` is the used share of each window (0 to 1), `resetsAt` its end in Unix seconds. The probe showed only `seven_day`; other windows (the five-hour one) are shown when Claude reports them, by their key **(my call: show what is reported, never a guessed window)**.
- **Where millhouse reads it:** the runner already reads every Claude step's stream (`src/follow.rs`, `src/live.rs`; `live.rs` drops `rate_limit_event` today). The reader keeps the newest `rate_limit_info` per context. Nothing else from the line is kept.
- **Per context, not per computer:** a context (`personal`, `work`) is one Claude login given to the sandbox, so usage belongs to the context. With several computers, the same context's figures are shared **(my call)**.
- **Kept:** in `<home>/usage.json` (0600, temp file then rename), so a restart still shows the last figures with their age.
- **Shown:** in the left panel's bottom block, full width, one meter row per window per context: `personal 5h ▰▰▰▱▱ 62%`, `personal week ▰▰▱▱▱ 39%`, with the time since the figure was read (`12m ago`) in faint text, and the window's reset time on hover or in the details when zoomed. A figure older than its window's reset shows as `–` (the window has rolled over). Amber from 80% used, red from 95% **(my call)**. A context that has never run shows "no reading yet".
- **Freshness:** figures update only while Claude runs. No extra Claude calls are made to refresh them **(my call: a probe call costs usage and needs a sandbox; can be added later as a manual "refresh" if the owner wants)**.
- Millhouse still never reads Claude's login or calls Anthropic's API itself. A stream that drops is reopened with backoff (1, 2, 4, up to 10 s); the live stream resumes with its `job` and `after` so no event is shown twice (the live-view design already supports this).

### The four parts

**Left: agents by computer.** A tree: computer, then project, then the agents working in it.
- Computer line: state dot, name, `local` or `ssh · seen 3m`. Today there is one computer, named `this Mac` **(my call: from the host name, with `this Mac` as the label when it is local)**. A computer not seen for 2 minutes turns red with "off".
- Project line: a coloured letter tile (colour fixed per project name, from Look 5's palette), the name, and counts (`◉1` needs you, `●1` working, `✕1` blocked).
- Agent lines under a project: one per running ticket (`main` with the ticket id, `agent asks` in amber when it waits for the owner), and under `main` its helpers (from the live feed's `parent` ids), each with its state: working spinner, `◉ asks` (later), `✓` done in green.
- At the bottom, full width: the Claude usage meters per context (see "Claude usage meters"), and today's cost with a sparkline per hour.
- Clicking or `j/k` moves; `enter` on a project shows its board; `enter` on an agent follows it.

**Top middle: the board of the selected project.** Lanes: needs you (`needs_you` and `blocked`), working, queued, in review; backlog and done collapsed into a "backlog 6 · done 14" line, shown as lanes when there is room (projects hidden, or the board zoomed). Cards: title, and one line of state: the question's start for needs you, a dot per agent and "4 agents" or the step `agent 2/4` for working, the computer or "any free computer" for queued, checks and PR number for in review. The card's left bar takes the state colour. The selected card's frame takes the working colour.

**Bottom middle: the agent you follow.** Title: spinner, id and title, step `agent 2/4`, computer, cost so far. Under it, a row of agent tabs: `main` and each helper, with its state; clicking a tab or `tab` switches. The feed shows the chosen agent's events (main: events with no `parent`; a helper: events whose `parent` is that helper's Task id), with tool names in bold, the agent's text plain, results indented, failures red, passes green. `G` follows the end, `/` searches the feed. When the ticket waits, the feed ends with the reason (your answer, the usage limit, a free slot).

**Right: ticket details.** Project, computer, playbook, try `1 of 3`, branch `millhouse/T-0031`, PR; a budget bar (`$1.31 / $5`); the steps as a timeline (done green, current with its spinner and "main + 3 helpers", next ones grey); the agents with time and cost; the description's start. Zoomed, it adds the runs (each step clickable to read its saved transcript) and the history.

### Hide and zoom

- `[` hides or shows the left part, `-` the board, `]` the details. Each part's hide key sits at the right of its top border; clicking it does the same.
- `z` (or a double click on a part's title) makes the focused part fill the window; `z` or `esc` goes back. When zoomed, a needs-you count stays in the bottom line.
- With the left part hidden, the board's title names the project and `J/K` still switches project. The live part cannot be hidden on its own: with nothing to follow it shows "no agent working in <project>" **(my call)**.
- The layout (what is hidden) is saved in `<home>/tui.toml` and restored at start **(my call)**.

### Answering a question

`enter` on a needs-you card, on an `asks` agent, or `n` then `enter`, opens the answer box over the board: the question, the choices as `1`, `2`, ..., and a vim text box. It starts in insert mode; `enter` sends, `esc` goes to normal mode, where `o` adds a line, `i`/`a` go back to insert, `h/j/k/l`, `w/b`, `x`, `dd`, `u` (undo) edit, and `enter` sends **(my call; the round-2 card)**. Only these keys: no counts, visual mode or registers. The same box is used for descriptions in forms. A digit in normal mode sends that choice. The answer goes through `POST /api/tickets/{id}/answer`; an error stays in the box.

### Tickets and projects

- `n` is "next needs you"; new ticket is `c` (create) **(my call: `n` was given to "next needs you")**: a form over the board with title, project (suggested from the list), context, computer ("any free" by default, see below), tags, description (vim box). `N` is new project (both "create a repository" and "add an existing one", as the projects design says).
- `H/L` or dragging a card moves it to the next or previous lane by `POST .../status`; moving into queued uses `queue`, out of it `unqueue`. Only moves the server accepts are offered **(my call)**: `working` and `needs_you` cards belong to the runner and do not move (dragging one does nothing; `H/L` says why); a `blocked` card, shown in the needs-you lane with a red `✕`, can go to backlog or queued; in review can go to done or backlog; backlog, queued and done move freely among themselves. A queue the server refuses (a ticket with problems) opens the edit form with the server's reason on top; any other refusal shows in the bottom line for 5 seconds.
- `e` edits the selected ticket with `PATCH`: the same fields and rules as the web board's edit (the builder reads them from `patch_ticket`). The create form's "computer" shows `this Mac` and "any free", greyed, and is not stored until the engine has computers **(my call: a ticket has no computer field today)**. Context follows today's rules (needed to queue); a ticket without one is shown as it is.

### Live panes and the shell (tmux)

- `L` on a working ticket or agent runs `tmux split-window -h` (or `-v` when the window is narrow) with `millhouse follow <id> [--agent <n>]`, a new plain command that prints the live feed in colour and exits when the run ends **(my call)**. The pane is a real tmux pane: the owner's `Alt+hjkl`, `⌘W`, `C-a z` work on it.
- `millhouse follow` reads the port and `<home>/token` itself, like `millhouse answer`; nothing secret is passed to it.
- `t` first runs `openshell sandbox get <name>` (10 s limit); when it fails, the bottom line says "no sandbox for T-0031". Otherwise it runs `tmux new-window -n <id>` with `openshell sandbox connect <name>` (argv, no shell; `openshell` from `PATH`; the name made by `runner::sandbox_name` from the ticket's context, so a ticket without a context cannot use `t`).
- Outside tmux, `L` and `t` say "needs tmux" and do nothing **(my call)**.

### Keys

Follows the owner's setup (`~/repos/MyRepositories/dotfiles`: prefix C-a, vi copy mode, Alt+hjkl and Alt+arrows taken by tmux, Cmd keys sent as private-use characters). The app never binds Alt+hjkl, Alt+arrows, Alt+f or C-a.

- Move: `j/k` within a part, `h/l` across lanes, `J/K` project, `tab` agent tab, `ctrl-h/j/k/l` focus part **(my call: Alt+hjkl belongs to tmux)**.
- `n` next needs you, `enter` open or answer, `c` new ticket, `N` new project, `H/L` move card, `e` edit, `q`/`u` queue/unqueue.
- `[` `-` `]` hide, `z` zoom, `L` live split, `t` shell, `/` search, `?` all keys, `:` or `⌘K` (U+E135, read as a key) the jump box: type a ticket, project or command ("hide details", "zoom live", "layout reset").
- `Q` quits **(my call: `q` is queue)**.

The bottom line: `2 need you` (amber), `5 working`, `$5.51 today` on the left; the main keys on the right, as in the mockup.

### Mouse

Click selects (project, card, agent, tab) and focuses the part; double click on a card opens it, on a part's title zooms it; click on a hide key hides; the wheel scrolls the part under the pointer; dragging a card across lanes moves the ticket. Mouse capture is on while the app runs; holding the terminal's selection modifier (Ghostty: Shift) still selects text **(my call)**.

### Look (Look 5)

- Background `#161616`, frames `#393939` (rounded), focused frame `#c6c6c6`, text `#a8a8a8`, bright text `#f2f4f8`, faint `#5c5c5c`, selection `#262626`.
- States (Tokyo Night): needs you `#ff9e64`, working `#7dcfff`, in review `#bb9af7`, done `#9ece6a`, failed or blocked `#f7768e`. Project tiles from `#7aa2f7`, `#ff9e64`, `#9ece6a`, `#bb9af7`, chosen by a stable hash of the name.
- Titles in the top border, bold; the hide key at the right of the border. One font size, no icons beyond Unicode (`◉ ● ◌ ◆ ✓ ✕ ▰ ▱ ▁…█`, braille spinners), so it needs no Nerd Font.
- Colours as true colour; terminals without it get the nearest 256-colour **(my call)**.

### Several computers (screens now, engine later)

- The tree, the ticket's "computer" field, the queued card's "any free computer" and the bottom line's per-computer counts are drawn from a `computers` list the API returns. Until the engine has more than one, `GET /api/runner` (or a new `GET /api/computers`) returns one entry, `this Mac`, with its `max_concurrent` and slots in use **(my call: the builder picks which endpoint)**.
- A ticket's computer is chosen when created or edited: a named computer or "any free" (the owner's decision); today the only choice is `this Mac` and "any free", which mean the same.

### Several agents per ticket (screens now, engine where it exists)

- Helpers are real today (Claude's Task tool); the app shows them from `parent`. A helper is "done" when its Task call has its `tool_result`, or when the step's `end` arrives (a cut run leaves none "working").
- The `main` tab shows events with no `parent`, which includes the step's `output`, `note`, `step` and `waiting` lines; that is intended.
- Agent counts on cards and in the tree count the main agent plus helpers not yet done.
- A helper asking a question, and steps running side by side (two reviewers), are drawn the same way when the engine supports them.

## Later (not in this item)

- Several computers: one osh connection per computer (an osh MCP server or an osh gateway per machine), placement of queued tickets ("any free" or named), a "seen" heartbeat, per-computer limits and usage.
- Helpers that ask: the question feature per helper.
- Steps side by side in a playbook.
- A manual "refresh usage" that makes one small Claude call, if waiting for the next run is not enough.

## What is left to the builder

- Module layout (`src/tui/` with app state, views, input, client), how the state updates from SSE (one task per stream feeding a channel the UI loop reads), and how rendering is tested (ratatui's `TestBackend` snapshots of the main states: everything shown, each part hidden, each zoomed, answer box, server unreachable).
- The `millhouse follow` command's exact output (reuse the live event types; colours off when not a terminal).
- The JSON shapes of the read-only additions above.
- PR number parsed from `pr_url`; "checks" on in-review cards are left out until the server reads them **(my call)**.
- The exact text of errors and empty states.
- Tests for: the `parent` grouping into helpers, debounced reloads, stream resume without repeats, every key in "Keys" and every mouse action in "Mouse" doing what this says, `L`/`t` building argv only from a validated ticket id, the token never in argv or output.

## Open points for the owner

- Key choices marked **(my call)**: `c` new ticket, `Q` quit, `q`/`u` queue/unqueue, `ctrl-h/j/k/l` to move between parts.
- `enter` sends the answer (and `o` in normal mode adds a line), as on the round-2 card.
