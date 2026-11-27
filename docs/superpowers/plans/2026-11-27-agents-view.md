# Agents view, step summary and tiling zoom — Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** The terminal app's bottom part becomes a herdr-style agents view (every agent left, the selected one's real session right), details gains a steps summary with a full-screen transcript reader, and zoom behaves like a tiling manager.

**Architecture:** Pure model functions build the agent rows and the step rows from state the app already has (runner entry, live streams, saved runs); the views draw them; a new overlay reads one step's transcript. Caps on panes, terminals and streams are removed.

**Tech Stack:** Rust, ratatui 0.30, crossterm 0.29, tui-term 0.3.4, axum 0.8.9.

**Spec:** `docs/superpowers/specs/2026-11-27-agents-view-design.md` (approved 2026-11-27). Mockups (real app capture): https://claude.ai/artifact/XkuEKVBySuofpUxUjcZwAB, option 1.

## Global Constraints

- Agent marks and colours (theme): `●` working (blue), `◆` needs you (orange), `◌` preparing (purple), `○` in review / idle (faint). Rows grouped under `<computer> › <project>` (faint). Two rows per agent: ` <mark> <id> <title>` (cut with `…`) and `   <step> <i>/<n> · <state>`, or during a shell step `   <step> · <last output line>`.
- Agents: every ticket that is `working`, `needs_you` or `in_review` and has a kept session, plus `working` tickets still in shell steps before the session exists (`◌`). Order: needs you, working, preparing, in review; board order within each.
- No caps: no `MAX_PANES` (panes connect on first selection and stay while the agent is listed), no server `MAX_TERMINALS`, no `MAX_STREAMS` (follow every working / needs you / in review ticket; never backlog, queued, done).
- Agents view keys (part focused): `j/k` agent, `enter`/`i` into the session, `ctrl-]` leaves, `t` shell, `p` hand back, `a` ask before each step, `z` zoom. Removed with their tests: `claude | steps` tabs, `v`, `LiveTab`, `LiveFocus`, `h/l` lane, the live feed in this part, the live message box.
- Steps summary marks: `✓` done, `✗` failed, `●` running, `·` not started, `↻` retried (`t<N>`). Cost only for Claude steps (saved `cost_usd`).
- Reader keys: `j/k`/arrows/PageUp/PageDown/wheel, `g`/`G`, `/` search with `n`/`N`, `esc`/`q` close. Opening it sets `in_session = false`; `esc` returns focus to where it was.
- Tiling zoom: `toggle(p)` while `zoom == Some(z)`, `p != z` → zoom ends, hidden = all parts except `z` and `p` (Live stays shown), focus = `p`.
- Owner's rule: targeted tests per task; `just check` once at the end (Task 7).

## Review Focus

1. 30 agents on a 46-row screen: the list scrolls and the selected row is always visible. Task 4.
2. A ticket moves from preparing (`◌`, no session) to working with a session while selected: its row and the right side switch without the selection jumping. Task 3.
3. A step whose saved transcript is large (several MB): the reader pages it and stays responsive. Task 6.
4. Board cursor on a backlog/done ticket: nothing highlighted in the list, right side `<id> · no agent`. Task 3.
5. Zoomed on Live, pressing the details key twice: first shows details beside live, second hides it again (normal toggle once zoom has ended). Task 1.

---

### Task 1: Tiling zoom

**Files:** `src/tui/layout.rs` (`Layout::toggle` ~:45), its tests.

- [ ] Tests: `showing_a_part_while_zoomed_tiles_it_beside` (zoom Live, toggle Left → zoom None, visible {Left, Live}, hidden {Board, Details}, focus Left), `zoomed_board_plus_details_keeps_live` (Live never hidden), `toggle_after_tiling_is_the_normal_toggle` (Review Focus 5), `own_key_while_zoomed_leaves_zoom` (existing behaviour).
- [ ] Run: `timeout -k 5 180 cargo test --lib -- layout::`
- [ ] Commit: `feat: zoom tiles another part beside it when shown`

### Task 2: Remove the caps

**Files:** `src/tui/actions.rs` (`MAX_PANES` ~:1226, `sync_panes` LRU), `src/terminal.rs` (`MAX_TERMINALS`, `TooMany`), `src/http.rs` (503 path), `src/tui/run.rs` (`MAX_STREAMS` ~:52, `sync_streams`), tests (`tests/terminal_ws.rs` 17th-terminal test removed; unit tests updated).

**Interfaces:** Produces `sync_panes(app, now)` that returns connections for every listed agent first selected and never closes a pane of a still-listed agent; closes panes of tickets that left the list. `sync_streams` follows exactly the tickets whose status is working, needs_you or in_review.
- [ ] Tests: `panes_are_never_evicted_while_listed` (open 6 panes → all kept), `pane_closes_when_its_ticket_leaves_the_list`, `streams_follow_every_active_ticket` (10 working + 3 needs_you + 2 in_review + backlog/queued/done → exactly 15 followed), `many_terminals_can_be_open` (server: 20 issues succeed).
- [ ] Run: `timeout -k 5 180 cargo test --lib -- actions:: terminal:: run::` and `timeout -k 5 180 cargo test --test terminal_ws`
- [ ] Commit: `feat: no cap on agent panes, terminals or followed streams`

### Task 3: Agents model and board sync

**Files:** Create `src/tui/agents_view.rs` (pure model); modify `src/tui/state.rs` (`App.agent_sel: Option<String>` ticket id, `App.agents_scroll: usize`), `src/tui/actions/select.rs` (board ↔ list sync), tests.

**Interfaces:**
- `pub enum AgentMark { Working, NeedsYou, Preparing, Idle }`
- `pub struct AgentRow { pub computer: String, pub project: String, pub ticket: String, pub title: String, pub mark: AgentMark, pub step_line: String, pub has_session: bool }`
- `pub fn agent_rows(app: &App) -> Vec<AgentRow>` — the Global Constraints' membership, order and step line (last output line from `app.agents[ticket]`'s latest `Output` event during a shell step, control chars removed).
- `pub fn select_from_board(app: &mut App)` (board cursor → `agent_sel` = that ticket if listed, else None); `pub fn select_agent(app: &mut App, dir: i32)` (j/k over `agent_rows`, also moves the board cursor to that ticket).
- [ ] Tests: `rows_follow_membership_and_order`, `preparing_ticket_shows_its_prepare_line`, `shell_step_shows_its_last_output_line`, `board_cursor_on_backlog_selects_nothing` (Review Focus 4), `j_moves_list_and_board_together`, `preparing_to_session_keeps_the_selection` (Review Focus 2).
- [ ] Run: `timeout -k 5 180 cargo test --lib -- agents_view select::`
- [ ] Commit: `feat: agents view model and board sync`

### Task 4: Draw the agents view; remove the old live part

**Files:** `src/tui/view/live.rs` (rewrite to the agents view), `src/tui/input.rs`, `src/tui/actions.rs`, `src/tui/state.rs` (remove `LiveTab`, `LiveFocus`, live feed/message-box state used only here), `src/tui/view/bottom.rs` (hints), `src/tui/view/tests.rs`, `src/tui/input/tests.rs`, `src/tui/actions/tests.rs`.

**Interfaces:** Consumes Task 3 (`agent_rows`, `agent_sel`, `agents_scroll`, `select_agent`), the existing `Pane`/`PseudoTerminal` drawing, `pane_size`/`pane_origin`.
- Layout: title `agents`, hide key `z`; left column 30 wide (narrow: 40% of the part, min 18) with a `│` separator; headers and rows per Global Constraints; selected row on the selection background; scrollbar when rows overflow; `agents_scroll` keeps the selected row visible. Right: header line `<id> · <agent name>` (+ `enter: go in` faint, or the in-session notice), then the pane; for no session `<id> · no session yet` with `the agent starts when <step> is done` centred; nothing selected: `no agent selected`.
- Keys as Global Constraints; mouse: click a row selects; wheel over the list scrolls; click on the pane goes in.
- [ ] Tests: `draws_rows_with_marks_and_step_lines`, `thirty_agents_scroll_and_keep_the_selection_visible` (Review Focus 1), `no_session_says_when_the_agent_starts`, `old_tabs_and_message_box_are_gone` (no `claude │ steps`, no `i to type`), `keys_follow_the_new_map`, `hints_name_only_working_keys`.
- [ ] Run: `timeout -k 5 180 cargo test --lib -- view:: input:: actions::`
- [ ] Commit: `feat: the live part is a herdr-style agents view`

### Task 5: Steps summary in details

**Files:** Create `src/tui/steps.rs` (pure model); modify `src/tui/view/details.rs`, `src/tui/actions.rs` (focus/keys in details, runs fetch), `src/tui/state.rs` (`App.details_step: usize`, runs cache refreshed on run end), tests.

**Interfaces:**
- `pub enum StepState { Done, Failed, Running, NotStarted }`; `pub struct StepRow { pub run: RunRef, pub index: usize, pub name: String, pub attempt: u32, pub state: StepState, pub secs: Option<u64>, pub cost_usd: Option<f64>, pub saved: Option<(String /* run started */, String /* file */)> }`; `pub enum RunRef { Current, Earlier(String) }`.
- `pub fn step_rows(app: &App, ticket: &str) -> Vec<StepRow>` — current run from the runner entry, then earlier runs from the runs cache (one collapsed line per earlier run unless expanded).
- Draw per spec §2 (`steps · run N (now)`, `earlier runs`). Details focused: `j/k` over rows, `enter` on a step → `Action::OpenReader(StepRow)`, `enter` on an earlier run expands it. A running Claude step: flash `this step is running: go into its session (enter on the agents view)` and select its agent.
- Runs for the shown ticket are fetched when details shows it and when its run ends (replace today's "only when zoomed" fetch).
- [ ] Tests: `current_run_rows_from_the_runner_entry`, `retried_step_shows_t_n`, `earlier_runs_collapse_and_expand`, `running_claude_step_points_to_the_session`, `runs_refetch_when_the_run_ends`.
- [ ] Run: `timeout -k 5 180 cargo test --lib -- steps:: view:: actions::`
- [ ] Commit: `feat: steps summary in the details part`

### Task 6: Transcript reader

**Files:** Create `src/tui/reader.rs` (state: lines, scroll, search); modify `src/tui/actions.rs` (`Overlay::Reader`), `src/tui/view/overlay.rs` (draw), `src/tui/view/details.rs` (remove the zoomed saved-step view and its state in `state.rs` `Saved`), tests.

**Interfaces:** Consumes `StepRow` (Task 5), the existing saved-step paging (`SavedPage`, `/runs/{started}/{file}` via the client) and the feed renderer (`feed_lines`); a running shell step reads `app.agents[ticket]`'s events live.
- Title `<id> · <step> · try <n> · <run time>`; hint row `j/k scroll · g/G top/end · / search · n/N next/prev · esc close`. Pages load as the reader scrolls toward the end of what is loaded.
- [ ] Tests: `reader_pages_a_large_saved_step` (fake api: 5 pages; scrolling to the end requests pages lazily; Review Focus 3), `search_finds_and_n_moves_between_matches`, `esc_returns_focus_and_not_into_the_session`, `running_shell_step_shows_live_output`, `zoomed_details_no_longer_has_its_own_reader`.
- [ ] Run: `timeout -k 5 180 cargo test --lib -- reader:: overlay actions:: view::`
- [ ] Commit: `feat: full-screen transcript reader for a step`

### Task 7: Docs and full check

- [ ] README: the agents view (rows, marks, keys, scrolling, no caps), the steps summary and the reader keys, tiling zoom. Remove text about the `claude | steps` tabs, `v`, the live message box.
- [ ] Run (controller): `timeout -k 5 900 just check` — Expected: PASS.
- [ ] Commit: `docs: agents view, steps summary, reader, tiling zoom`
