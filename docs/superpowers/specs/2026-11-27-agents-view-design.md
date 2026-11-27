# Agents view, step summary and tiling zoom — design

Date: 2026-11-27. Status: approved by the owner 2026-11-27.

## Intent

The terminal app's bottom part should work like herdr: every running agent on the left, the
selected agent's real session on the right, nothing else. Step output and transcripts move out
of that part: the details part summarises a ticket's steps, and any step's full transcript opens
in a reader when asked for. Separately, zoom must behave like a tiling window manager: showing
another part while zoomed must show it.

Mockups (built on a capture of the real app): https://claude.ai/artifact/XkuEKVBySuofpUxUjcZwAB —
the owner chose **option 1**.

## Goals

- Agents view: a list of every agent with a session, its state and its current step; the
  selected one's session on the right.
- Details: a summary of the selected ticket's steps (name, try, status, time, cost) for the
  current run and earlier runs; `enter` on a step opens its full transcript.
- Zoom: while a part is zoomed, the show/hide key of another part ends the zoom and shows the
  zoomed part plus that part.

## Non-goals

- Changing the web page (it keeps its own live view and tabs).
- New server data: the steps summary and transcripts come from what the server already gives
  (`GET /api/runner`, `GET /api/tickets/{id}/runs`, `GET /api/tickets/{id}/runs/{started}/{file}`,
  the live SSE stream).
- Separate panes per sub-agent (they run inside the main session, as today).

## Anti-goals

- Losing a shell step's output from the app (it must stay reachable from details).
- A layout change that leaves the owner unable to get back a part (every part reachable from
  any state with its key).

## Approaches considered

- **Agents view, step line in the row (option 1, chosen):** two rows per agent; the second shows
  the step and, during a shell step, its last output line.
- Step output in the details part (option 2): rejected by the owner in favour of a summary there.
- **Transcript in a full-screen reader (chosen)** over the whole screen, vs replacing the agents
  view with it (rejected: the layout should not change).
- **Zoom: zoomed part + the part shown (chosen)**, vs going back to the full layout.

## Design

### 1. Agents view (the live part)

- Title `agents`, hide key `z` as today. Left column 30 wide (narrower screens: 40% of the part,
  at least 18); right: the session pane.
- Rows: grouped under `<computer> › <project>` headers (faint). Each agent takes two rows:
  1. ` <mark> <ticket id> <title>` (title cut with `…`), marks: `●` working (blue),
     `◆` needs you (orange), `◌` preparing — a shell step before the first Claude step (purple),
     `○` in review or idle (faint).
  2. three spaces, then `<step> <i>/<n> · <state>`; during a shell step, `<step> · <last output
     line>` instead (from the live stream's last `Output` line, control characters removed).
- Which agents: every ticket of the shown computer(s) and project filter that is `working`,
  `needs_you` or `in_review` and has a kept session, plus `working` tickets still in their shell
  steps before the session exists (they show `◌` and their prepare line).
- Order: needs you first, then working, preparing, in review; within each, board order.
- Selection follows the board: selecting a card selects its agent; `j/k` in the list moves the
  selection and the board's cursor to that ticket. The right side shows the selected agent's
  session (the existing pane from the session-pane plan), or for a ticket without a session
  `<id> · no session yet` with `the agent starts when <step> is done`.
- Keys in the agents view (part focused): `j/k` agent, `enter`/`i` go into the session,
  `ctrl-]` leaves it, `t` shell, `p` hand back, `a` ask before each step, `z` zoom. The
  `claude | steps` tabs, `v`, the transcript, the agents sub-list (`h/l` lane), the `i` message
  box and its hints are removed. Mouse: click a row selects it; click the pane goes in.
- The message box is removed from this part; typing to the agent happens in its session. MCP
  `message`/`answer` and the web message box keep working (the server types them in).

### 2. Steps summary in details

- Under the ticket's fields, a `steps` section lists the **current run** (from the runner entry)
  then **earlier runs** (from `/runs`, newest first, collapsed to one line each until selected):
  ```
  steps · run 2 (now)
   ✓ prepare      12s
   ▸● agent  t2   4m   $0.12
   · after        —
  earlier runs
   ✗ run 1 · 1:02 PM · blocked at prepare
  ```
  Marks: `✓` done, `✗` failed, `●` running, `·` not started, `↻` retried (with `t<N>`).
  Times are wall-clock per step; cost only for Claude steps (from the saved step's `cost_usd`).
- Focus in details: `j/k` moves over steps (and earlier runs; `enter` on a run expands it).
- `enter` on a step opens the reader (§3). A Claude step that is still running has no saved
  transcript yet (it is saved when the step ends), so instead the flash says `this step is
  running: go into its session (enter on the agents view)` and the agents view selects that
  agent.

### 3. Transcript reader

- A full-screen overlay over the whole app: title `<id> · <step> · try <n> · <run time>`,
  the step's transcript (saved steps paged from `/runs/{started}/{file}` as the zoomed details
  do today; a running shell step from the live stream), drawn with the existing feed renderer.
- Keys: `j/k`/arrows/PageUp/PageDown/mouse wheel scroll, `g`/`G` top/end, `/` search with `n`/`N`,
  `esc` or `q` close. Hint row at the bottom.
- The existing zoomed-details saved-run view is replaced by this reader (one way to read a step).

### 4. Tiling zoom

- `Layout::toggle(p)` while `zoom == Some(z)` and `p != z`: zoom ends; hidden becomes every part
  except `z` and `p` (Live keeps its "cannot be hidden" rule, so it stays shown); focus moves to
  `p`. Pressing `z`'s own key while zoomed leaves zoom (today's behaviour). Outside zoom,
  `toggle` is unchanged.
- The saved `tui.toml` keeps only `hidden`, as today.

### 5. Answers to the builder check (my calls)

- **No cap on agents or panes (owner, 2026-11-27):** the list shows every agent and scrolls
  (`j/k`, the mouse wheel, a scrollbar) when there are more than fit. Every agent's session can
  stay connected: the terminal app's `MAX_PANES` cap and its least-recently-used closing go,
  and the server's `MAX_TERMINALS` cap (16) goes too, so the number of open bridges is the
  number of attached views. A pane connects the first time its agent is selected and stays
  connected while the agent is in the list.
- **Data for a row:** "has a session" is the existing `kept_session` (the runner entry's
  `chat.session_id`). The step line comes from the runner entry (step name, index, total, try);
  the last output line comes from the ticket's live stream. **The app follows the live stream
  of every ticket that is working, needs you or in review (owner, 2026-11-27)**: the
  `MAX_STREAMS` (8) cap goes; backlog, queued and done tickets are not followed.
- **Board and list:** two-way for agents. A board selection on a ticket that is not an agent
  (backlog, queued, done) leaves nothing highlighted in the list, and the right side says
  `<id> · no agent` (or its prepare line if it is preparing). `j/k` in the list only walks
  agents shown in the list (after the project filter).
- **Keys:** the agents view's key map replaces the old live part's in one cut; `h/l` lane,
  `v`, `LiveTab`, the transcript feed in this part, `LiveFocus` and the live message box state
  are removed with their tests. The details part and the board keep their keys.
- **Step data:** the current run's steps come from the runner entry (`plan`, step index, try,
  outcome per step); time per step from its start/end; cost only for Claude steps, from the
  saved step's `cost_usd`. Finished shell steps have a saved transcript (the job's stdout is
  saved like Claude steps' slices, `format: "stream"`), so the reader can show them; a running
  shell step is shown from the live stream.
- **Earlier runs:** fetched when details shows a ticket and again when its run ends.
- **Tiling zoom:** intended as written: showing `p` while zoomed on `z` leaves exactly `z` and
  `p` (Live always shown), even if a third part was visible before zooming, and focus moves to
  `p`.
- **Reader focus:** opening the reader leaves the session (`in_session = false`) and the pane gets
  no keys while it is open; `esc` closes it and returns focus to where it was (not back into the
  session).

## Left to the builder

- Exact column widths and how headers wrap on narrow screens.
- How the reader search highlights matches.
- Whether earlier runs load lazily when details shows a ticket (they are fetched today only when
  the details are zoomed).
