# Session pane: server terminal bridge and terminal-app pane — Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** The terminal app's live part *is* the agent's real Claude Code screen: a server websocket bridge attaches to the ticket's tmux session in a pseudo-terminal, and the terminal app draws it with `vt100` + `tui-term` and forwards every key.

**Architecture:** The server gains a terminal bridge (`src/terminal.rs`). An authenticated `POST /api/tickets/{id}/terminal` ensures the session and returns a one-time nonce. `GET /ws/terminal/{nonce}` upgrades to a websocket, spawns `openshell sandbox exec -n <sandbox> --tty -- tmux attach -t =<ticket>` in a pseudo-terminal (`portable-pty`), and pipes bytes both ways. The terminal app keeps one connected pane per ticket (`src/tui/pane.rs`), feeds output into a `vt100::Parser`, and draws it with `tui_term::widget::PseudoTerminal`. The live part gets two tabs, `claude` (the pane) and `steps` (today's feed), and two focus levels. Plan 4 (web, xterm.js) reuses the same bridge.

**Tech Stack:** Rust, axum 0.8.9 `ws` feature, tokio-tungstenite 0.29.0 (the version axum 0.8.9 uses), portable-pty 0.9.0, vt100 0.16.2, tui-term 0.3.4, ratatui 0.30, crossterm 0.29.

**Spec:** `docs/superpowers/specs/2026-11-26-interactive-sessions-design.md` §6 (as amended 2026-11-27: one server bridge for both clients) and the bridge half of §7. Out of scope: the web page's terminal (plan `2026-11-27-session-pane-web.md`).

## Global Constraints

- Dependencies, exact: `axum = { version = "0.8.9", features = ["ws"] }`, `tokio-tungstenite = "0.29.0"`, `portable-pty = "0.9.0"`, `vt100 = "0.16.2"`, `tui-term = "0.3.4"`. `vt100` must stay on 0.16.x: `tui-term 0.3.4` requires `^0.16.2`, and a second vt100 would make `Screen` types not match.
- Attach command, exact: `openshell sandbox exec -n <sandbox> --tty -- tmux set-option -t =<ticket> mouse on ; attach -t =<ticket>` (the `;` is its own argv element, so tmux runs both commands; no shell). The `=` makes tmux match the name exactly. `mouse on` is set at every attach so sessions started before this plan get it too: the wheel scrolls tmux history and clicks reach Claude. The child's env gets `TERM=xterm-256color`.
- Closing a bridge kills only the attach client (the pseudo-terminal's child), never the tmux session or Claude. Anti-goal: losing a running agent because a connection dropped.
- Nonce: 32 random bytes from `getrandom`, lowercase hex (64 chars), single use, expires 30 s after issue, bound to one ticket. Looked up by key (no constant-time compare needed). A used or expired nonce is removed and answers 401.
- At most 16 bridges open at once per server (`MAX_TERMINALS = 16`); the 17th `POST …/terminal` answers 503 `{"error":"too many terminals open"}`.
- Websocket protocol (plan 4 depends on it verbatim):
  - client → server **binary** frame: raw bytes written to the pseudo-terminal. A frame over 131072 bytes closes the socket with code 1009.
  - client → server **text** frame: JSON `{"type":"resize","cols":<u16>,"rows":<u16>}`; cols must be 2..=500 and rows 2..=200, otherwise the frame is ignored. Any other text frame is ignored.
  - server → client **binary** frame: raw pseudo-terminal output, at most 65536 bytes per frame.
  - server → client **text** frame: `{"type":"exit","code":<i32 or null>}` when the child exits, then a normal close (1000).
- `POST /api/tickets/{id}/terminal` body (optional): `{"cols":<u16>,"rows":<u16>}`, same bounds, default 120×40. Reply 200 `{"path":"/ws/terminal/<nonce>"}`. Errors come from the existing sessioner (409 for no runner, no kept session, or a done ticket; 404 unknown ticket) in the usual `{"error": …}` shape.
- `GET /ws/terminal/{nonce}` sits outside the bearer-token layer (browsers cannot set headers on a websocket) but inside `guard_host`. It refuses (403) a request whose `Origin` header is present and is not `http://127.0.0.1:<port>` or `http://localhost:<port>`. A missing `Origin` (the terminal app) is allowed.
- Mouse (owner's rule): clicks, drags and the wheel over the pane are passed into the pane, encoded the way the inner terminal asked for (vt100 `mouse_protocol_mode` / `mouse_protocol_encoding`: X10 default, UTF-8 or SGR). The web terminal gets this from xterm.js on its own.
- Reserved "leave the session" key: `ctrl-]`. It is the only key not forwarded while in the session. Shown on the border as `ctrl-] leaves`.
- No new reads of screen content to infer state (spec non-goal). The pane is display and input only.
- Tests between tasks (owner's rule): each task runs only the targeted tests it names. Do not run `just check`, a bare `cargo test`, or `pnpm --dir web test` between tasks. `just check` runs once, after the last task (Task 6).

## Review Focus

1. A websocket that drops mid-turn (laptop sleep, tunnel restart): the tmux session and Claude keep running, and the pane reconnects on its own within 10 s once the server is reachable. Test in Task 2 and Task 4.
2. Pasting a large block into the session (several KB): it must arrive whole, bracketed when the inner app enabled bracketed paste, and not be split into keystrokes that submit early. Test in Task 3.
3. Two clients attached to the same ticket (terminal app + web, or two terminal apps): `window-size latest` lets the most recent one set the size, and neither connection kills the other. Test in Task 2 (two bridges on one ticket both get output).
4. `ctrl-c`, `esc` and `ctrl-d` while in the session go to Claude, not to millhouse (ctrl-c must not quit the terminal app). Test in Task 5.
5. A nonce replayed or used after 30 s cannot open a terminal. Test in Task 1.

---

### Task 1: Terminal bridge core (`src/terminal.rs`)

**Files:**
- Create: `src/terminal.rs` (registered in `src/lib.rs`)
- Modify: `Cargo.toml` (`portable-pty = "0.9.0"`)
- Modify: `src/session_ctl.rs` (move `sandbox_ok` here from `src/tui/tmux.rs` as `pub fn valid_sandbox(name: &str) -> bool`; `tmux.rs` calls it)

**Interfaces:**
- Produces:
  - `pub const MAX_TERMINALS: usize = 16; pub const NONCE_TTL: Duration = Duration::from_secs(30);`
  - `pub type ArgvFn = Arc<dyn Fn(&str /* sandbox */, &str /* ticket */) -> Vec<String> + Send + Sync>;`
  - `pub fn attach_argv(sandbox: &str, ticket: &str) -> Vec<String>` (the exact command from Global Constraints).
  - `pub struct Terminals` with `pub fn new(argv: ArgvFn) -> Arc<Self>`, `pub fn openshell() -> Arc<Self>` (uses `attach_argv`).
  - `pub fn issue(&self, ticket: &str, sandbox: &str, tmux: &str, size: Size) -> Result<String /* nonce */, TerminalError>`. It refuses `TerminalError::TooMany` when open + pending ≥ `MAX_TERMINALS`, and `TerminalError::BadName` when `valid_sandbox`/`valid_ticket` fail.
  - `pub fn redeem(&self, nonce: &str, now: Instant) -> Option<Pending>`: removes the entry; `None` if unknown or expired.
  - `pub fn spawn(self: &Arc<Self>, p: Pending) -> Result<Bridge, TerminalError>`: opens a pty of `p.size`, spawns the argv with `TERM=xterm-256color`, counts it as open until the `Bridge` drops.
  - `pub struct Bridge { pub output: mpsc::Receiver<Vec<u8>> /* chunks ≤ 65536 */, pub exit: oneshot::Receiver<Option<i32>> }` with `pub fn write(&self, bytes: &[u8]) -> io::Result<()>`, `pub fn resize(&self, size: Size) -> io::Result<()>`. Drop kills the child and reaps it.
  - `#[derive(Clone, Copy, Debug, PartialEq, Deserialize)] pub struct Size { pub cols: u16, pub rows: u16 }` with `pub fn checked(cols: u16, rows: u16) -> Option<Size>` (bounds from Global Constraints) and `Default` = 120×40.
- The pty reader is blocking: run it on `spawn_blocking` (or a std thread) feeding the `mpsc` channel; the child wait likewise feeds `exit`.

- [ ] **Step 1: Write the failing tests** in `src/terminal.rs`:

```rust
#[test] fn attach_argv_is_exact() {
    assert_eq!(attach_argv("mh-p-x", "T-1"),
        ["openshell","sandbox","exec","-n","mh-p-x","--tty","--","tmux","set-option","-t","=T-1","mouse","on",";","attach","-t","=T-1"]);
}
#[test] fn nonce_is_single_use_and_expires() { /* issue; redeem once → Some; again → None;
    issue; redeem at now + 31 s → None; nonce is 64 lowercase hex chars */ }
#[test] fn issue_refuses_bad_names_and_the_seventeenth() { /* "-x" sandbox, "T-1;rm" ticket → BadName;
    16 pending → 17th TooMany */ }
#[test] fn size_bounds() { /* checked(1,40)=None, (2,2)=Some, (501,40)=None, (500,201)=None */ }
#[tokio::test] async fn bridge_echoes_and_resizes() {
    // argv = sh -c 'stty raw -echo; read x; stty size; cat'  (via Terminals::new)
    // write "go\n" after resize(Size{cols:100,rows:30}); output contains "30 100";
    // write "ping"; output contains "ping"
}
#[tokio::test] async fn drop_kills_the_child_and_frees_the_slot() { /* argv sleep 60; drop bridge;
    open count back to 0 within 2 s; no `sleep 60` child left (check pid with kill(pid,0)) */ }
#[tokio::test] async fn exit_reports_the_code() { /* argv sh -c 'exit 3' → exit == Some(3) */ }
```

- [ ] **Step 2: Run** `timeout -k 5 120 cargo test terminal::` — Expected: FAIL (module missing).
- [ ] **Step 3: Implement** per Interfaces.
- [ ] **Step 4: Run** `timeout -k 5 120 cargo test terminal::` — Expected: PASS, and `ps -axo pid,command | grep -E 'sleep 60' | grep -v grep` prints nothing.
- [ ] **Step 5: Commit** `git commit -am "feat: terminal bridge spawns the tmux attach in a pseudo-terminal"`

### Task 2: Terminal routes (`POST /api/tickets/{id}/terminal`, `GET /ws/terminal/{nonce}`)

**Files:**
- Modify: `Cargo.toml` (`axum` `ws` feature; `tokio-tungstenite = "0.29.0"` as a normal dependency — Task 4 uses it in the terminal app too)
- Modify: `src/http.rs` (`AppState.terminals: Arc<Terminals>`; new innermost `pub fn router_with_terminals(<router_with_calls params>, terminals: Arc<Terminals>) -> Router`; `router_with_calls` passes `Terminals::openshell()`; handlers `open_terminal`, `terminal_ws`)
- Modify: `web/vite.config.ts` (proxy `'/ws': { target: 'http://127.0.0.1:7878', ws: true }`)
- Test: `tests/terminal_ws.rs` (real server on a real port, like `tests/tui_client.rs`, with `guard_host`)

**Interfaces:**
- Consumes: Task 1; `s.runner.sessioner()` → `ensure_session(id) -> Result<(sandbox, tmux), HandBackError>` (existing; map its errors as the `/session` handler does).
- `open_terminal`: bearer-protected, under `/api`; sessioner first, then `terminals.issue(...)`; reply `{"path":"/ws/terminal/<nonce>"}`.
- `terminal_ws`: outside the token layer; Origin check; `redeem` (401 on `None`); `spawn` (500 with the error text on failure); then the frame loop from Global Constraints. When the socket closes or errors, drop the `Bridge`. When `exit` fires, send the exit text frame and close 1000.

- [ ] **Step 1: Write the failing tests** in `tests/terminal_ws.rs` (fake sessioner returning `("sb","T-1")`; `Terminals::new` with `sh -c 'stty raw -echo; cat'`):

```rust
#[tokio::test] async fn terminal_round_trip() { /* POST with bearer → path; ws connect; send binary "hi";
    receive binary containing "hi" */ }
#[tokio::test] async fn post_needs_the_bearer_token() { /* no header → 401 */ }
#[tokio::test] async fn nonce_cannot_be_replayed() { /* second ws connect with same path → HTTP 401 */ }
#[tokio::test] async fn foreign_origin_is_refused() { /* Origin: http://evil.example → 403;
    Origin: http://127.0.0.1:<port> → upgrades */ }
#[tokio::test] async fn oversized_input_closes_1009() { /* 131073-byte binary frame → close code 1009 */ }
#[tokio::test] async fn exit_frame_then_close() { /* argv sh -c 'exit 0' → text {"type":"exit","code":0}, close 1000 */ }
#[tokio::test] async fn two_bridges_on_one_ticket_both_live() { /* two POST+connect; each echoes its own input */ }
#[tokio::test] async fn dropping_the_socket_frees_the_slot() { /* connect, drop client; within 2 s 16 more POSTs succeed */ }
```

  In `tests/api.rs`: `terminal_post_maps_sessioner_errors` (no kept session → 409; done → 409).
- [ ] **Step 2: Run** `timeout -k 5 180 cargo test --test terminal_ws` — Expected: FAIL.
- [ ] **Step 3: Implement** per Interfaces.
- [ ] **Step 4: Run** `timeout -k 5 180 cargo test --test terminal_ws` and `timeout -k 5 180 cargo test --test api terminal` — Expected: PASS.
- [ ] **Step 5: Commit** `git commit -am "feat: websocket terminal routes bridge a ticket's tmux session"`

### Task 3: Key, paste and mouse encoding (`src/tui/pane/keys.rs`)

**Files:**
- Create: `src/tui/pane/keys.rs` (and `src/tui/pane.rs` as the module root, empty but for `pub mod keys;` until Task 4)

**Interfaces:**
- Produces:
  - `pub struct Modes { pub app_cursor: bool, pub bracketed_paste: bool, pub mouse: vt100::MouseProtocolMode, pub mouse_enc: vt100::MouseProtocolEncoding }` (filled from `vt100::Screen::application_cursor()`, `bracketed_paste()`, `mouse_protocol_mode()`, `mouse_protocol_encoding()` by Task 4).
  - `pub fn encode_mouse(ev: &MouseEvent, origin: (u16, u16) /* pane top-left cell */, size: (u16, u16), m: Modes) -> Option<Vec<u8>>`: `None` when the mode is `None`, the event is outside the pane, or the mode does not report that kind (`Press`: down + wheel only; `PressRelease`: + up; `ButtonMotion`: + drag; `AnyMotion`: + plain move). Coordinates are 1-based and pane-relative. Button codes: left 0, middle 1, right 2, release 3 (non-SGR), wheel up 64, down 65, left 66, right 67; drag adds 32, motion with no button is 35; shift +4, alt +8, ctrl +16. SGR: `ESC[<b;x;yM` for press/drag/wheel, `ESC[<b;x;ym` for release (button kept). Default: `ESC[M` then bytes `32+b`, `32+x`, `32+y`; `None` when x or y > 223. UTF-8: as default but each of `32+x`/`32+y` written as a UTF-8 char (up to 2015).
  - `pub fn encode_key(k: &KeyEvent, m: Modes) -> Option<Vec<u8>>`: `None` for `KeyEventKind::Release` and for keys with no xterm encoding. `Press` and `Repeat` encode.
  - `pub fn encode_paste(text: &str, m: Modes) -> Vec<u8>`: `ESC[200~` + text + `ESC[201~` when `bracketed_paste`, else the text with `\n` turned into `\r`. Any `ESC[201~` inside the text is removed first so a paste cannot end its own bracket.
- Encodings (xterm): printable char → UTF-8; ctrl+`a`..`z` → 0x01..0x1a; ctrl+`[`/`\`/`]`/`^`/`_` → 0x1b/0x1c/0x1d/0x1e/0x1f; ctrl+space → 0x00; alt+X → `ESC` + encoding of X; Enter → `\r`; shift+Enter → `ESC \r` (Claude Code reads it as a newline); Tab → `\t`; BackTab → `ESC[Z`; Backspace → 0x7f; Esc → 0x1b; Up/Down/Right/Left → `ESC[A/B/C/D`, or `ESC O A/B/C/D` with `app_cursor`; Home/End → `ESC[H`/`ESC[F`; Insert/Delete → `ESC[2~`/`ESC[3~`; PageUp/PageDown → `ESC[5~`/`ESC[6~`; F1–F4 → `ESC O P/Q/R/S`; F5–F12 → `ESC[15~ 17~ 18~ 19~ 20~ 21~ 23~ 24~`; arrows/Home/End with modifiers → `ESC[1;<m><X>` where m = 1 + shift(1) + alt(2) + ctrl(4).
- Note for Task 5: `ctrl-]` (0x1d) is the leave key and is intercepted before `encode_key` is called; `encode_key` itself still encodes it.

- [ ] **Step 1: Write the failing tests** — a table test `encodes_the_xterm_table` with one row per bullet above (including `ctrl-c → [0x03]`, `esc → [0x1b]`, `ctrl+Up → ESC[1;5A`, `app_cursor Up → ESC O A`, `é → UTF-8 bytes`), plus `release_is_none`, `paste_brackets_when_asked`, `paste_strips_a_nested_end_bracket`, `unbracketed_paste_sends_cr`, and `big_paste_stays_one_buffer` (8 KiB text → one `Vec`, bracketed, bytes intact), and `encodes_mouse` (table: SGR left down at pane cell (0,0) → `ESC[<0;1;1M`; SGR left up → `ESC[<0;1;1m`; SGR wheel down with ctrl → `ESC[<81;…M`; default-encoding right down at (9,4) → `ESC[M` + `[34, 42, 37]`; drag in `PressRelease` mode → `None`; any event in mode `None` → `None`; an event left of the origin → `None`; default encoding at x=300 → `None`).
- [ ] **Step 2: Run** `cargo test pane::keys` — Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** `cargo test pane::keys` — Expected: PASS.
- [ ] **Step 5: Commit** `git commit -am "feat: encode keys, pastes and mouse for the session pane"`

### Task 4: Pane connections in the terminal app (`src/tui/pane.rs`)

**Files:**
- Modify: `Cargo.toml` (`vt100 = "0.16.2"`, `tui-term = "0.3.4"`)
- Modify: `src/tui/pane.rs`, `src/tui/client.rs` (`Api::open_terminal(&self, id: &str, size: (u16,u16)) -> Result<String /* path */, ApiErr>`; `Msg::Pane { ticket: String, ev: PaneEv }`), `src/tui/actions.rs` (`ApiLike::open_terminal`, test fake), `src/tui/state.rs` (`App.panes: BTreeMap<String, Pane>`, `App.pane_size: Cell<(u16,u16)>`, `App.pane_origin: Cell<(u16,u16)>`), `src/tui/run.rs` (apply `Msg::Pane`; after each draw, `sync_panes`)

**Interfaces:**
- Produces:
  - `pub enum PaneEv { Connected, Output(Vec<u8>), Exit(Option<i32>), Lost(String) }`.
  - `pub struct Pane { pub parser: vt100::Parser, pub state: PaneState, input: Option<mpsc::Sender<Frame>>, retry_at: Option<Instant>, last_used: Instant }` with `pub enum PaneState { Connecting, Live, Lost(String), Ended }`.
  - `pub fn connect(api: Api /* a clone of the real client; derive Clone if missing */, port: u16, ticket: String, size: (u16,u16), tx: mpsc::Sender<Msg>) -> mpsc::Sender<Frame>`: spawns a task: `open_terminal` → `tokio_tungstenite::connect_async(format!("ws://127.0.0.1:{port}{path}"))` → forwards server binary frames as `PaneEv::Output`, exit frame as `PaneEv::Exit`, errors/close as `PaneEv::Lost(reason)`; sends `Frame`s (`Frame::Bytes(Vec<u8>)`, `Frame::Resize(u16,u16)`) from the returned channel. `port` is the same port `Api` talks to, so a tunnelled remote server works.
  - `impl Pane { pub fn apply(&mut self, ev: PaneEv); pub fn send(&self, bytes: Vec<u8>); pub fn resize(&mut self, cols: u16, rows: u16); pub fn modes(&self) -> keys::Modes }`. `resize` calls `parser.set_size(rows, cols)` and sends `Frame::Resize` only when the size changed. The parser is `vt100::Parser::new(rows, cols, 0)` (no scrollback; tmux keeps it).
  - `pub fn sync_panes(app: &mut App, ...)` (in `run.rs` after draw): the followed ticket, when the live part shows the `claude` tab and the ticket has a kept session (`kept_session()`, actions.rs) and no `done` status, gets a pane if it has none (`Connecting`) and is resized to `app.pane_size`. A `Lost` pane retries after 1 s, doubling to at most 10 s, while it is still followed. At most 4 panes stay connected; opening a fifth closes the least recently used. A pane for a ticket that became `done` is closed.
- `Lost` keeps the last screen (parser untouched) so the owner still sees it while reconnecting.

- [ ] **Step 1: Write the failing tests:**
  - `src/tui/pane.rs`: `output_updates_the_screen` (apply `Output(b"hello")` → `parser.screen().contents()` contains `hello`), `resize_sends_only_on_change`, `lost_keeps_the_screen_and_schedules_a_retry` (retry at +1 s, then +2 s, capped at 10 s).
  - `src/tui/actions/tests.rs`: `followed_session_ticket_gets_one_pane`, `fifth_pane_closes_the_least_recent`, `done_ticket_pane_is_closed`, `no_pane_without_a_kept_session`.
  - `tests/tui_client.rs`: `pane_connects_through_the_bridge` (real server with a `cat` argv; `connect`; send `Bytes("x")`; receive `Output` containing `x`), and `pane_reconnects_after_the_server_drops_the_socket`.
- [ ] **Step 2: Run** `timeout -k 5 180 cargo test pane --test tui_client` — Expected: FAIL.
- [ ] **Step 3: Implement** per Interfaces.
- [ ] **Step 4: Run** the same — Expected: PASS.
- [ ] **Step 5: Commit** `git commit -am "feat: terminal app keeps a live pane per ticket session"`

### Task 5: Live part: `claude` and `steps` tabs, focus levels, key forwarding

**Files:**
- Modify: `src/tui/view/live.rs`, `src/tui/view/tests.rs`, `src/tui/input.rs`, `src/tui/input/tests.rs`, `src/tui/actions.rs`, `src/tui/actions/select.rs`, `src/tui/actions/tests.rs`, `src/tui/state.rs` (`App.live_tab: LiveTab { Claude, Steps }`, `App.in_session: bool`), `src/tui/run.rs` (paste routing)
- Remove: `Action::AttachSession`, `Job::Attach`, `Job::AttachPane`, `resolve_attach`, `Tmux::attach`, `tmux::attach_argv`/`attach` and their tests (the pane replaces the tmux split). `t` (shell) stays.

**Interfaces:**
- Consumes: Task 3 `encode_key`/`encode_paste`, Task 4 `App.panes`, `Pane::send`, `Pane::modes`, `App.pane_size`.
- `KeyCtx` gains `in_session: bool` and `live_tab: LiveTab`. `key_action`:
  - In session: `ctrl-]` → `Action::LeaveSession`; every other key (Press/Repeat, any modifiers, `esc`, `ctrl-c`, `ctrl-h/j/k/l`, `tab`) → `Action::SessionKey(KeyEvent)`. Nothing else.
  - Part focused, focus = Live, tab = Claude: `enter` and `i` → `EnterSession`. Tab = Steps: `enter`/`i` keep today's meaning (`Open`/`Message`).
  - `v` (focus = Live) → `ToggleLiveTab`. `tab` → `NextTab`, which now moves `followed` to the next ticket of the current project that has a kept session and is working, needs_you or in_review (board order, wrapping); the narrow sub-agent tab row stays clickable.
  - Add `v` and `ctrl-]` to `KEYS` (the `?` overlay): `v` "switch the live part between the agent's session and step output", `enter/i` "go into the agent's session (ctrl-] leaves)".
- `EnterSession` needs a `Live` pane, else flashes "the agent's session is not connected yet" (or the `Lost` reason). It sets `in_session = true` and `layout.focus = Live`. `LeaveSession` clears it. `FocusPart` and any mouse click outside the live part also clear it; a click inside the `claude` tab's pane area enters it.
- Mouse over the `claude` tab's pane area (in session or part focused): `encode_mouse` with the pane's inner origin and size; `Some` bytes are sent to the pane. A click there also enters the session (the click is still forwarded). Wheel over the pane goes to the pane, not to the feed's scroll. Mouse elsewhere keeps today's behaviour and leaves the session on a click.
- `SessionKey(k)` → `pane.send(encode_key(&k, pane.modes()))`. A paste while in session → `pane.send(encode_paste(..))` (not replayed as keys).
- Drawing (`live.rs`), `claude` tab: a top row `claude │ steps` (active one bold, `Hit::LiveTab(LiveTab)` clickable); then `tui_term::widget::PseudoTerminal::new(pane.parser.screen())` filling the rest; its inner size stored in `app.pane_size`. The cursor shows only when `in_session`. Border title: in session → `● in session · ctrl-] leaves` replaces the focus marker; part focused → the existing title plus `enter: go in · v: steps`. Pane states: `Connecting` → centred "connecting to the agent's session…"; `Lost(r)` → the last screen plus a bottom row `connection lost (r) · retrying`; `Ended` → "the session's terminal closed · enter to reopen"; no kept session → "no agent session yet". The steering banner stays in the title (`live_title`). The old `session_keys` row becomes `p: hand back (/next) · a: ask before each step [on|off]`.
- `steps` tab: today's feed, list and input row, unchanged.
- The default tab when `followed` changes: `Claude` if the ticket has a kept session, else `Steps`.

- [ ] **Step 1: Write the failing tests:**
  - `input/tests.rs`: `in_session_forwards_everything_but_ctrl_close_bracket` (table: `esc`, `ctrl-c`, `ctrl-d`, `ctrl-h`, `tab`, `q`, `?`, `alt-x` → `SessionKey`; `ctrl-]` → `LeaveSession`), `enter_and_i_go_in_on_the_claude_tab`, `steps_tab_keeps_open_and_message`, `v_toggles_the_live_tab`; update `every_key_of_the_map`.
  - `actions/tests.rs`: `ctrl_c_in_session_does_not_quit` (`ui.quit` stays false, pane received `[0x03]`), `enter_session_needs_a_live_pane`, `paste_in_session_is_one_bracketed_send`, `tab_cycles_session_tickets`, `focus_change_leaves_the_session`, `wheel_over_the_pane_goes_to_the_pane` (pane in `PressRelease`+SGR mode receives `ESC[<65;…M`; `live_scroll` unchanged), `click_on_the_pane_enters_and_forwards`.
  - `view/tests.rs`: `claude_tab_draws_the_pane_screen` (pane fed `b"\x1b[1mREADY\x1b[0m"` → row contains `READY`), `border_shows_in_session`, `lost_pane_keeps_screen_and_says_retrying`, `steps_tab_shows_the_feed`, `pane_size_is_the_inner_area` (render 100×30 → `pane_size` matches the area below the tab row inside the border).
- [ ] **Step 2: Run** `cargo test input:: actions:: view::` — Expected: FAIL.
- [ ] **Step 3: Implement** per Interfaces, and delete the interim attach path listed under Remove.
- [ ] **Step 4: Run** `timeout -k 5 180 cargo test input:: actions:: view:: pane` — Expected: PASS; `grep -rn 'split-window' src/` finds only `shell_argv`'s neighbours, not an attach.
- [ ] **Step 5: Commit** `git commit -am "feat: the live part is the agent's Claude Code session"`

### Task 6: Docs and hand check

**Files:**
- Modify: `README.md` (terminal app section: the `claude`/`steps` tabs, `enter`/`i` to go in, `ctrl-]` to leave, `v`, `tab` between tickets' sessions, that closing the terminal app never stops the agent; the `/ws/terminal` route and its one-time nonce in the HTTP API section)
- Create: `docs/manual-checks/session-pane.md` — a checklist for the owner, run against a real sandbox: (1) `ctrl-]` is not bound by Claude Code 2.1.332 (press it in a bare `claude` and see nothing happen); (2) `esc` interrupts Claude from inside the pane; (3) `/clear`, `@file` completion and an image paste work; (4) the terminal app's pane and the web page attached together keep both alive; (5) sleep the laptop for 2 minutes, wake it: the agent kept working and the pane reconnects; (6) a remote computer over the ssh tunnel shows the pane.

- [ ] **Step 1: Write the docs.**
- [ ] **Step 2: Run** `timeout -k 5 900 just check` (the one full run of this plan) — Expected: PASS. A failure is fixed here, then `just check` is rerun.
- [ ] **Step 3: Commit** `git commit -am "docs: the session pane in the terminal app"`

## Self-review notes

- Spec §6 coverage: pane rendering (Tasks 4, 5), size follows the part and `z` zoom (Task 5 `pane_size` is computed from whatever area the part is drawn in, zoomed or not), two focus levels and the reserved key (Task 5, checked by hand in Task 6), `tab` between tickets (Task 5), `L`/`F` already gone, `t` stays, "steps" tab (Task 5). §7 bridge half and auth (Tasks 1, 2). Left to plan 4: xterm.js, the web steps tab.
- Mouse is forwarded (owner's decision 2026-11-27); tmux `mouse on` at attach makes the wheel scroll history.
