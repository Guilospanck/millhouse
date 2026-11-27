# Session pane fixes (owner's first hand test) — Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Fix what the owner hit in the first hand test of the session pane: stale key hints, a `t` shell that silently does nothing, shift-enter not adding a line inside tmux, and image paste into the agent's session.

**Architecture:** Four independent fixes in the terminal app, plus one small server route for the image paste. No change to the pane protocol.

**Tech Stack:** Rust (ratatui 0.30, crossterm 0.29, axum 0.8.9), tmux 3.5 inside the sandbox, macOS `osascript` for the clipboard.

**Spec:** `docs/superpowers/specs/2026-11-26-interactive-sessions-design.md` §6 (keys, focus levels). Owner decisions 2026-11-27: build image paste as proposed; shift-enter is for the message box.

## Global Constraints

- Tests between tasks (owner's rule): each task runs only the targeted tests it names. `just check` runs once, after the last task.
- The GitHub 500 the owner saw comes from an expired openshell provider credential (`credential resolution rejected: credential is expired`), not from millhouse. Out of scope.
- `L` and `F` stay removed (the `claude` and `steps` tabs replace them). Hints must never name a key that no longer does what they say.
- No image bytes in an osh call argument (README: images travel as files in the attachments share).
- Image upload limits: the existing per-image limit and type check (`images::check_images`, `image_type`: PNG/JPEG/GIF/WebP only).

## Review Focus

1. The hint bar for every part and tab (board, left, details, live `claude` tab part-focused, in session, `steps` tab) names only keys that work there. Task 1.
2. `t` on a ticket whose prepare failed (no worktree): a shell opens and says why it is not in the worktree. Task 2.
3. Shift-enter inside the owner's tmux (`extended-keys on`, `extended-keys-format csi-u`, no kitty protocol) adds a line in the message box; enter still sends. Task 3.
4. ctrl-v in the session with text (no image) on the clipboard still reaches Claude unchanged. Task 4.
5. A failed image upload (server down, too big, done ticket) flashes the reason and types nothing. Task 4.

---

### Task 1: Key hints match the keys

**Files:** `src/tui/view/bottom.rs` (hint tables ~:50-70), `src/tui/input.rs` (`KEYS`, `keys()`), `src/tui/view/tests.rs`.

- The live part's hints depend on the tab and focus level:
  - `claude` tab, part focused: `enter/i` "go in", `v` "steps", `tab` "next session", `t` "shell", `p` "hand back", `z` "zoom".
  - in session: only `ctrl-]` "leave the session" (every other key goes to Claude).
  - `steps` tab: `v` "claude", `i` "type", `enter` "open", `j/k` "agent", `l` "transcript", `t` "shell", `z` "zoom".
- Remove every `L` "claude", `F` "feed split" and `enter` "show" hint. `L` and `H` keep meaning "move card" on the board part only — check `key_action` maps them only when the board (or the left list, if it does today) is focused; if they fire with the live part focused, make them do nothing there.
- Tests: `hints_never_name_removed_keys` (render each part/tab/level; no `feed split`, no `L` + `claude`); `live_hints_follow_tab_and_level` (the three sets above); `l_and_h_do_not_move_cards_from_the_live_part` (input test).
- Run: `timeout -k 5 180 cargo test --lib -- view:: input::`
- Commit: `fix: key hints match the live part's tabs and focus`

### Task 2: `t` opens a shell even without a worktree

**Files:** `src/tui/tmux.rs` (`shell_argv` ~:44), its tests.

- Drop `--workdir`. The shell command becomes `sh -c 'cd <worktree> 2>/dev/null || { echo "<ticket> has no worktree yet (prepare has not finished); this shell starts in <ticket dir>"; cd <ticket dir> 2>/dev/null || cd; }; exec "${SHELL:-sh}" -l'`, where `<worktree>` = `/sandbox/tickets/<T>/repo` and `<ticket dir>` = `/sandbox/tickets/<T>`, both from `TicketFiles`. Ticket ids are already validated (`ticket_id_ok`), so they are safe inside the single-quoted script.
- Tests: update `shell_argv` tests to the exact new argv; `shell_falls_back_when_the_worktree_is_missing` runs the generated `sh -c` script locally with a temp dir standing in for `/sandbox/tickets/<T>` (substitute the paths through a test-only helper `shell_script(worktree, ticket_dir, ticket) -> String`) and checks the message and the cwd.
- Run: `timeout -k 5 180 cargo test --lib -- tmux::`
- Commit: `fix: the ticket shell opens even when the worktree is missing`

### Task 3: Shift-enter adds a line inside tmux

**Files:** `src/tui/run.rs` (`enter()` ~:170-210, `restore()`, `push_enhancement`, `ENHANCED`), `src/tui/input.rs` (`newline_key`), tests.

- When the kitty keyboard enhancement is not supported and `$TMUX` is set, write xterm modifyOtherKeys level 2 (`ESC [ > 4 ; 2 m`) after entering raw mode, and `ESC [ > 4 m` (reset) in `restore()` (which also runs from the panic hook). tmux with `extended-keys on` then sends shift-enter as `CSI 13;2u` (format `csi-u`), which crossterm 0.29 parses as `Enter` + SHIFT. Verify that parse with a crossterm unit test on the raw bytes if crossterm exposes a parser; otherwise state in the report that it is verified by the owner's hand check.
- Set `app.shift_enter = true` (so hints say `shift-enter`) when either the enhancement or this mode is on. Keep alt-enter as a newline key too (always works).
- Check that `ctrl-]` and ctrl-letter keys still map correctly under modifyOtherKeys (`CSI 93;5u` → `Char(']')` + CONTROL, which `key_action` already accepts).
- Add to `docs/manual-checks/session-pane.md`: check (11) shift-enter adds a line in the message box inside tmux; enter sends.
- Tests: `modify_other_keys_is_written_only_in_tmux_without_enhancement` (factor the decision into a pure fn `fn modify_other_keys(enhanced: bool, in_tmux: bool) -> bool`), `restore_resets_modify_other_keys` (the restore bytes include `ESC[>4m` when it was turned on).
- Run: `timeout -k 5 180 cargo test --lib -- run:: input::`
- Commit: `fix: shift-enter adds a line in the message box inside tmux`

### Task 4: Paste an image into the agent's session

**Files:**
- Server: `src/http.rs` (route `POST /api/tickets/{id}/pane-image`, bearer, body `{"image": <ImageIn as the message route takes it>}`, limit `images::MESSAGE_BODY_BYTES`), `src/runner.rs` or `src/images.rs` (copy the checked image into the ticket's attachments share now, the way a typed message's images are copied, and return its sandbox path), `tests/api.rs`.
- Terminal app: `src/tui/clipboard.rs` (new), `src/tui/actions.rs` (`SessionKey`), `src/tui/client.rs` (`Api::pane_image`), `src/tui/actions/tests.rs`.

**Interfaces:**
- Route reply 200 `{"path": "/sandbox/attachments/<id>/pane/<name>"}`; errors: 400 bad image (from `check_images`), 404 unknown ticket, 409 done ticket or no share for it (the `no-attachments` tag), 413 too big — `{"error": …}`.
- `pub trait Clipboard { fn image(&self) -> Option<Vec<u8>>; }` with `MacClipboard` using `osascript -e 'the clipboard as «class PNGf»'` (hex output decoded to bytes; `None` on any failure or non-macOS) under a 5 s limit, and a test fake.
- In session, a `ctrl-v` press (`Char('v')` + CONTROL, no other modifier) on a Live pane: read `Clipboard::image()` off the UI loop (spawn_blocking). `None` → send ctrl-v to the pane as today (0x16). `Some(bytes)` → `Api::pane_image` → on success `pane.send(encode_paste(path + " "))`; on failure flash `image paste failed: <reason>` and send nothing. Flash `uploading the image…` while it runs.

- [ ] Tests:
  - `tests/api.rs`: `pane_image_lands_in_the_attachments_share` (file exists at the returned path's share location, bytes equal), `pane_image_refuses_a_non_image` (400), `pane_image_refuses_a_done_ticket` (409).
  - `actions/tests.rs`: `ctrl_v_with_text_clipboard_goes_to_claude` (fake clipboard `None` → pane gets `[0x16]`), `ctrl_v_with_an_image_types_its_path` (fake clipboard bytes, fake api path → pane gets the bracketed path), `failed_upload_flashes_and_types_nothing`.
- [ ] Run: `timeout -k 5 180 cargo test --lib -- actions:: clipboard` and `timeout -k 5 180 cargo test --test api pane_image`
- [ ] Docs: README session-pane bullet (ctrl-v pastes an image on macOS) and manual check 3 updated: an image paste with `ctrl-v` arrives as an attached image.
- [ ] Commit: `feat: paste an image into the agent's session`

### Task 5: Full check

- [ ] Run `timeout -k 5 900 just check` once (controller). Fix any failure with one fix agent.
