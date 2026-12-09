# Pane size, all lanes, card sizes — design

Date: 2026-12-09. Status: approved by the owner in conversation ("go with all").

## Why

1. The agent pane flickers between sizes. The terminal app and the web page are two tmux
   clients of one tmux window, and the session sets `window-size latest`, so any input or
   scroll in either viewer resizes the window to that viewer; the other one then shows tmux's
   dot fill (or a cropped view) and Claude redraws on every flip.
2. The owner wants every lane of the board visible at all times. Today the terminal app
   gives 4–6 lanes a column by width and folds the rest (often backlog) into a summary line.
3. Cards should show more or less depending on the room the board has.

## Goals

- The pane's tmux window takes the size of the viewer the owner is typing in. Scrolling,
  clicking or typing into the other viewer never resizes it.
- The terminal app always draws all 6 lanes as columns (needs you, working, queued,
  in review, backlog, done; blocked tickets stay in "needs you", as today).
- Terminal-app cards come in three sizes chosen from the room available.

## Non-goals

- The web redesign (separate design; it will fit the web's 7 lanes to the width and give web
  cards the same three sizes).
- Giving two viewers two different window sizes (tmux cannot).

## Approaches considered (pane size)

1. Smallest viewer wins (`window-size smallest`): stable, but the bigger viewer shows dots
   while both are open. Not picked.
2. **Focused viewer wins (picked by the owner).** Each viewer reports keyboard focus; only
   the focused viewer's size counts.

## Design: focused viewer wins

- tmux 3.2+ client flag `ignore-size`: a client with it does not count when tmux sizes the
  window. When every client ignores size, the window keeps its size. Verified on tmux 3.8
  (Mac) with two nested clients; the sandbox has tmux 3.5a.
- Two private keys, so a viewer can flip its own flag without knowing its tmux client name:
  `user-keys[90]` = ESC `[9990~` bound in the root table to `refresh-client -f ignore-size`,
  `user-keys[91]` = ESC `[9991~` bound to `refresh-client -f !ignore-size`. tmux consumes
  bound keys, so Claude never sees them. The server writes these bytes into a viewer's pty.
- The setup (`set-option -g user-keys[90]`, `[91]`, two `bind-key -n`) runs in the attach
  command chain (`attach_argv` in `src/terminal.rs`), before `attach`, so sessions that are
  already running get it too. The keys must be set before any viewer sends one; otherwise
  the bytes would reach Claude as typed text.
- Who owns the size is decided on the server, per ticket, across all live bridges of that
  ticket (a registry in `Terminals` or beside it):
  - A viewer reports focus over its websocket with a text frame
    `{"type":"focus","on":true|false}` (beside today's `{"type":"resize",...}`).
  - `on: true` from bridge B: B becomes the owner — every other bridge of that ticket gets
    the ignore key, B gets the use key.
  - `on: false`: nothing changes; the window keeps the owner's size.
  - A new bridge, when its ticket has no live owner: it becomes the owner (it is the only
    or the newest viewer, so its size should count). Otherwise it gets the ignore key at
    once, so connecting never steals the size from the viewer being typed in.
  - The owner disconnects: the most recently connected remaining bridge becomes the owner.
- Viewers send their focus state right after the socket opens and on every change:
  - web: `focused` prop of `web/src/lib/Terminal.svelte`;
  - terminal app: `in_session` for the pane's ticket (`src/tui/pane.rs` sends frames).

## Design: all lanes (terminal app)

- `src/tui/view/board.rs`: 6 lanes always get a column. Only when `inner.width / 6 < MIN_COL`
  (8) does the existing fallback apply (fewer columns by `LANE_PRIORITY`, the rest in the
  summary line).

## Design: card sizes (terminal app)

Per lane, from the column's inner width and the lane's height:

| size | when | shows |
|---|---|---|
| compact | column inner width < 16 | 1 row, no border: state bar `▌` + title |
| normal | 16–29 | today's 4-row card: title, state line |
| wide | ≥ 30 | 5–6 rows: title wrapped to at most 2 lines, state line, a meta line `T-0003 · tag tag · PR #17` (PR left out when the state line already shows it) |

- If a lane's cards do not all fit its height at the chosen size, step down one size
  (wide → normal → compact) while that makes them fit; at compact the lane scrolls as today.
- Recomputed on every draw, so new tickets, moves and resizes take effect at once.
- Selection, mouse hits, drag and the lane's scroll offset follow the card's real height.

## Left to the builder

- Where the size-owner registry lives and its exact types.
- Exact wrapping of the wide card's title.
