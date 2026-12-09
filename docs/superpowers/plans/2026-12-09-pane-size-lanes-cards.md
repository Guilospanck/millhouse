# Pane size, all lanes, card sizes — Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** The agent pane's tmux window follows the focused viewer; the terminal app shows all 6 lanes; terminal-app cards have three sizes.

**Architecture:** The server keeps, per ticket, which terminal bridge owns the window size and types tmux private keys into bridges to flip their `ignore-size` flag; viewers send focus frames. The board view computes columns and per-lane card sizes on every draw.

**Tech Stack:** Rust (axum, ratatui, portable-pty), Svelte 5 + TypeScript, tmux ≥ 3.2.

**Spec:** docs/superpowers/specs/2026-12-09-pane-size-lanes-cards-design.md

## Global Constraints

- Private keys: `user-keys[90]` = `\x1b[9990~` → `refresh-client -f ignore-size`; `user-keys[91]` = `\x1b[9991~` → `refresh-client -f !ignore-size`; both `bind-key -n` (root table).
- Focus frame: text JSON `{"type":"focus","on":true}` / `{"type":"focus","on":false}`.
- Card thresholds: column inner width < 16 compact, 16–29 normal, ≥ 30 wide; `MIN_COL` stays 8.
- Commit straight to main. Run only the targeted tests per task; `just check` once at the end.
- Every command that may hang gets `gtimeout -k 5 <secs>`.

## Review Focus

1. A focus key sent before the binds exist would type `[9990~` into Claude: the setup must be in the same attach chain, before `attach`.
2. Two viewers of the same ticket connecting/disconnecting in any order: the owner is always a live bridge, or none.
3. Bridges of different tickets never affect each other.
4. A terminal 47 columns wide (6 × 8 − 1) still falls back to the summary line without panicking; 48 shows 6 lanes.
5. Wide cards with no title, no tags, or a 1-word title longer than the width.

---

### Task 1: Server — size owner and focus frames

**Files:** Modify `src/terminal.rs` (attach_argv, Terminals/Bridge registry), `src/http.rs` (text-frame handling in `bridge_socket`). Tests in those files' test modules.

**Interfaces:**
- Produces: the focus frame protocol above; `attach_argv` with the key setup before `attach`.

- [ ] Step 1: Failing tests:
  - `attach_argv_sets_size_keys_before_attach`: the argv contains `set-option -g user-keys[90] \x1b[9990~`, `[91]`, `bind-key -n User90 refresh-client -f ignore-size`, `bind-key -n User91 refresh-client -f !ignore-size`, each `;`-separated, all before `attach`. Update the existing exact-argv test.
  - Registry tests (pure, no pty; use a fake writer per bridge recording bytes):
    - first bridge of a ticket becomes owner and gets `\x1b[9991~`;
    - second bridge connects while the first owns: second gets `\x1b[9990~`;
    - focus on from second: first gets `\x1b[9990~`, second `\x1b[9991~`;
    - focus off: nothing written;
    - owner disconnects: newest remaining bridge gets `\x1b[9991~`;
    - bridges of another ticket get nothing.
- [ ] Step 2: Run; expect failures.
- [ ] Step 3: Implement. `bridge_socket` parses `{"type":"focus","on":bool}` beside resize. Registry state behind a `Mutex`, keyed by ticket id; bridges identified by a unique id; deregister on drop of the socket task. Writes to a pty go through the existing blocking write path (never block the async loop).
- [ ] Step 4: `gtimeout -k 5 300 cargo test terminal http::` (narrow to the new and touched tests) passes.
- [ ] Step 5: Commit `feat(terminal): the focused viewer owns the pane's window size`.

### Task 2: Viewers send focus

**Files:** `web/src/lib/terminal.ts` (+ test), `web/src/lib/Terminal.svelte`, `src/tui/pane.rs` (+ test).

**Interfaces:** Consumes the focus frame from Task 1.

- [ ] Step 1: Failing tests: `focusFrame(true)` returns `{"type":"focus","on":true}` (web, vitest); the TUI pane sends a focus frame on open and when `in_session` for its ticket changes (unit test on whatever function builds the outgoing frames).
- [ ] Step 2: Implement. Web: send `focusFrame(focused)` in `onopen` and in an `$effect` on `focused` when the socket is open. TUI: same, from the pane's websocket task, driven by `in_session` for that pane's ticket.
- [ ] Step 3: `pnpm --dir web test -- terminal` and `cargo test tui::pane` pass; `pnpm --dir web check` clean.
- [ ] Step 4: Commit `feat: viewers tell the server when their pane has focus`.

### Task 3: All 6 lanes in the terminal app

**Files:** `src/tui/view/board.rs`, `src/tui/view/tests.rs`.

- [ ] Step 1: Failing tests: board 80 wide shows all 6 lane headers and no summary line; 48 wide shows 6; 47 wide shows the summary line (backlog last to get a column).
- [ ] Step 2: Implement: `n = 6`, then the existing `while n > 1 && inner.width / n < MIN_COL` loop. Drop `ROOMY_COL` if unused. Fix tests that expected 4–5 lanes.
- [ ] Step 3: `cargo test tui::view` passes.
- [ ] Step 4: Commit `feat(tui): the board always shows all six lanes`.

### Task 4: Card sizes in the terminal app

**Files:** `src/tui/view/board.rs`, `src/tui/view/tests.rs`; whatever computes the lane scroll offset / selection visibility (find uses of `CARD_H`).

- [ ] Step 1: Failing tests (render to a `TestBackend`, assert on buffer text):
  - column inner width 12: a card is one row `▌<title>` with no border;
  - width 20: today's 4-row card;
  - width 34: title wraps to 2 lines, meta line `T-0003 · tagA` present; an in-review card's meta line has no PR when the state line shows it;
  - wide column whose lane has more cards than fit at wide but all fit at normal: cards are normal;
  - selected card still visible after scrolling in a compact lane; a click on a compact card selects it.
- [ ] Step 2: Implement `enum CardSize { Compact, Normal, Wide }` with `fn height(self) -> u16` (1, 4, 6 or 5 when the title fits one line — builder's call, keep it consistent with hit areas); choose per lane per draw; replace `CARD_H` uses with the lane's size.
- [ ] Step 3: `cargo test tui::` passes.
- [ ] Step 4: Commit `feat(tui): cards show more or less depending on the room`.

### Final

- [ ] `gtimeout -k 5 900 just check` passes.
- [ ] Live check: two viewers of one real session; window follows focus; nothing typed into Claude.
