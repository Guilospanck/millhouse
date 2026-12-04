# Token Refresh, Arrow Keys, Bottom Bar and Toasts Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Open the GitHub token box for a project at any time, make arrows move like j/k (and h/l), trim the bottom bar, and show herdr-style toasts (plus macOS notifications when the terminal is not in front) for status changes.

**Architecture:** The token gate in `TokenBox::for_project` loosens and gains a "fine" reason; a jump command and a bottom-bar hint expose it. Arrow keys map onto existing `Action`s in `key_action`. Toasts are a pure diff of the old and new ticket/project lists (`src/tui/toasts.rs`) feeding a small queue on `App`, drawn over the parts and clickable; a `Notifier` trait posts macOS notifications through `osascript` while a focus flag (crossterm focus events) says the window is not in front.

**Tech Stack:** Rust, ratatui, crossterm. Tests: `cargo test --lib`.

**Spec:** docs/superpowers/specs/2026-12-04-token-refresh-keys-and-toasts-design.md

## Global Constraints

- Work on `main`, commit per task. Never `--no-verify`.
- Tests never touch `~/.config/millhouse`, real tickets, tmux, sandboxes, port 7878, and never run `osascript` (use a fake `Notifier`).
- Token reason line when fine: `token stored N days ago, expires in M days` with N = 30 - M.
- Jump command words: `github token for <project>`, in the `Project` section.
- Bottom bar: on the left part `t github token` when the selected project row is on GitHub and no ticket is selected; `[`, `-`, `]` removed from the global hint; every `j/k` pair removed.
- Arrows: ↑/↓ = j/k, ←/→ = h/l, everywhere those letters move. Arrows with ctrl or shift untouched. In the agent's session every key still goes to Claude.
- Toast texts: `<id> needs you: <title>`, `<id> blocked: <reason>`, `<id> in review: <title>`, `<id> done: <title>`, `GitHub token for <project> expires in N days`.
- Toasts: top-right corner, at most 3 shown, newest on top, 6 seconds each, the rest queued; none for the first list, for a ticket changed by the owner's key in the last 5 seconds, or for a removed ticket; expiry toast once per project per run; click selects the ticket or project; `esc` with no overlay closes all.
- Toast colors: needs you and blocked `theme::NEEDS_YOU`; in review `theme::IN_REVIEW`; done `theme::DONE`; token expiry `theme::NEEDS_YOU`.
- macOS notification: title `millhouse`, body = toast text, via `osascript` with the text passed as an argv item (`on run argv` script), never spliced into the script. Only when a focus event said the window is not in front; before any focus event, counts as in front. Only on macOS (`cfg!(target_os = "macos")`).

## Review Focus

1. A ticket whose title or block reason contains quotes, backslashes or newlines: the macOS notification must not break or inject (argv, not script text); the toast shows one line per line, at most 2 lines. Test in Task 4 (argv shape) and Task 3 (wrapping).
2. Many tickets change at once (a reload after the server restarts): only 3 show, the rest queue, nothing panics, the queue drains as they expire. Test in Task 3.
3. A ticket that moves needs_you → working → needs_you between two reloads shows as one change per reload, not a duplicate for an unchanged status. Test in Task 3.
4. A toast over a click target: clicks on the toast go to the toast, clicks elsewhere still work (edge drags, cards). Test in Task 3.
5. Arrow keys inside the jump box, forms and answer box keep their own meaning (not doubled into the board). Test in Task 2.

---

### Task 1: Token box any time, jump command, bottom-bar hint

**Files:**
- Modify: `src/tui/token_box.rs` (`TokenWhy`, `for_project`, `why_line`) and its tests
- Modify: `src/tui/forms.rs` (`JumpAct`, `commands()` Project section)
- Modify: `src/tui/view/bottom.rs` (`LEFT` hint, conditional `t`)
- Modify: `README.md` ("GitHub tokens" terminal app bullet)

**Interfaces:**
- Produces: `TokenWhy::Fine { days_left: i64 }`; `TokenBox::for_project(app, project) -> Option<TokenBox>` returns `Some` for any project with a GitHub repo and a `github_token` entry. `JumpAct::ProjectToken` (maps to `Action::TokenDialog`).

- [ ] **Step 1: Failing tests.** token_box tests: a project with `days_left: 18` → `Some`, `why == TokenWhy::Fine{days_left: 18}`, `why_line() == "token stored 12 days ago, expires in 18 days"`; `days_left: 5` → `Expiring(5)`; no `days_left` → `Missing`; a non-GitHub repo → `None`. forms test: with the selected project on GitHub, `commands()` holds `github token for <name>` under `Section::Project`; with a non-GitHub project it does not. bottom test: left part focused on a GitHub project row → hint contains `("t", "github token")`; with a ticket selected or a non-GitHub project → not.
- [ ] **Step 2: Run** `cargo test --lib tui::token_box tui::forms tui::view::bottom` → FAIL.
- [ ] **Step 3: Implement.** `Action::TokenDialog` already opens `project_token_box` (actions.rs ~567) on a project row; check that path uses `for_project` and works for the jump command too (if the jump runs with focus elsewhere, open the box for `app.project`). README: `t` on a project row opens the box at any time; the jump command too.
- [ ] **Step 4: Run** `cargo test --lib tui::` → PASS.
- [ ] **Step 5: Commit** `feat(tui): open a project's GitHub token box at any time`.

### Task 2: Arrow keys and a leaner bottom bar

**Files:**
- Modify: `src/tui/input.rs` (`key_action` ~200-240, `keys()` list ~180)
- Modify: `src/tui/view/bottom.rs` (`GLOBAL` and every hint with `j/k`)
- Modify: the reader's and MCP panel's key handling if they match `'j'`/`'k'` themselves (search `Char('j')` in src/tui)
- Modify: `README.md` (Keys bullet: arrows; no change to listed letters)

**Interfaces:**
- Consumes/produces nothing new: arrows map onto the same `Action`s (`Move(Dir::Down/Up)`, the lane change of `h`/`l`).

- [ ] **Step 1: Failing tests.** input tests: `KeyCode::Down`/`Up`/`Left`/`Right` with no modifiers give the same `Action` as `j`/`k`/`h`/`l` in each `KeyCtx` that has them; arrows with ctrl or shift keep whatever they did before (assert they do not become `Move`). actions test: on the board, `Down` twice then `Up` lands where `j j k` lands (reuse the existing j/k test shape at actions/tests.rs:876). Jump box: `Down` moves its selection and does not move the board (existing behaviour, assert board selection unchanged). bottom tests: no hint contains `j/k`, `[`, `-` or `]`; `n` and `⌘K` still in the focus hint.
- [ ] **Step 2: Run** `cargo test --lib tui::input tui::actions tui::view::bottom` → FAIL.
- [ ] **Step 3: Implement.** Map arrows in `key_action` beside the letters. Apply the same in the reader and MCP panel if they read letters directly. `keys()` (the `?` list) says `j/k ↑/↓` and `h/l ←/→`.
- [ ] **Step 4: Run** `cargo test --lib tui::` → PASS.
- [ ] **Step 5: Commit** `feat(tui): arrow keys move like j/k and h/l; trim the bottom bar`.

### Task 3: Toasts in the terminal app

**Files:**
- Create: `src/tui/toasts.rs` (pure: diff + queue), with tests
- Modify: `src/tui/state.rs` (`App` gains `toasts: Toasts`, `touched: HashMap<String, Instant>`)
- Modify: `src/tui/run.rs:390-405` (after the reload, compute toasts from the old and new lists)
- Modify: `src/tui/actions.rs` (record `touched` on queue, unqueue, move, hand back, answer; `esc` with no overlay clears toasts; click on `Hit::Toast`)
- Modify: `src/tui/view.rs` (`Hit::Toast(usize)`; draw toasts last, top-right, push their hits last)
- Modify: `README.md` (a "Toasts" bullet in the terminal app section)

**Interfaces:**
- Produces in toasts.rs:
  - `#[derive(Debug, Clone, PartialEq, Eq)] pub enum Target { Ticket(String), Project(String) }`
  - `#[derive(Debug, Clone, PartialEq, Eq)] pub enum Kind { NeedsYou, Blocked, InReview, Done, TokenExpiring }`
  - `#[derive(Debug, Clone, PartialEq, Eq)] pub struct Toast { pub kind: Kind, pub text: String, pub target: Target }`
  - `pub fn ticket_changes(old: &[Ticket], new: &[Ticket]) -> Vec<Toast>` (a ticket present in both whose status changed into one of the four statuses; block reason from `view::blocked_text`).
  - `pub fn token_warnings(projects: &[Value], warned: &mut HashSet<String>) -> Vec<Toast>` (days_left ≤ 7, or missing while a ticket of it is blocked on the token: pass the tickets too if needed).
  - `pub struct Toasts` with `push(&mut self, t: Toast, now: Instant)`, `shown(&self, now: Instant) -> Vec<&Toast>` (≤ 3, newest first; queued ones start their 6 s only when shown), `clear(&mut self)`, `remove(&mut self, i: usize)`.
  - `pub const SHOW: usize = 3; pub const LIFE: Duration = Duration::from_secs(6); pub const OWN: Duration = Duration::from_secs(5);`
- Produces in view.rs: `Hit::Toast(usize)` (index into `shown`).

- [ ] **Step 1: Failing tests** (toasts.rs): `ticket_changes` gives one toast per ticket entering needs_you / blocked / in_review / done with the exact texts; none for an unchanged status, a new ticket, a removed ticket, or a change into working/queued/backlog. `Toasts`: push 5 → `shown` has 3, newest first; after 6 s the first 3 expire and the next 2 show for their own 6 s; `clear` empties. `token_warnings` warns once per project. App-level test: the first reload produces no toasts; a ticket in `touched` within 5 s produces none; after 5 s it does. View test: with 2 toasts at 120×40, the top-right shows them, `hits.at` on a toast cell is `Hit::Toast(i)`, and a cell outside still hits what it did. Text with a newline or longer than the width wraps to at most 2 lines. Actions test: clicking a ticket toast selects that ticket; `esc` with no overlay clears toasts.
- [ ] **Step 2: Run** `cargo test --lib tui::toasts tui::view tui::actions tui::run` → FAIL.
- [ ] **Step 3: Implement.** The reload keeps the previous ticket list (`let old = std::mem::take(&mut app.tickets)` style or a clone before `take!`) and skips toasts when the old list was never loaded. Draw: box width min(text width + 4, 50, screen width - 2), rounded border in the kind's color, drawn after everything else in `view::draw` (and on the zoomed screen); hits pushed last.
- [ ] **Step 4: Run** `cargo test --lib tui::` → PASS.
- [ ] **Step 5: Commit** `feat(tui): toasts for tickets that need you, block, reach review or finish, and expiring tokens`.

### Task 4: macOS notifications when the terminal is not in front

**Files:**
- Create: `src/tui/notify.rs` (`Notifier` trait, `Osascript` impl, argv builder)
- Modify: `src/tui/run.rs` (enable focus change at start, disable at exit and around the editor like the other modes at :160 and :222; handle `Event::FocusGained`/`FocusLost`; call the notifier for new toasts when not in front)
- Modify: `src/tui/state.rs` (`App.focused: Option<bool>`, `None` until a focus event)
- Modify: `README.md` (toasts bullet: macOS notification when the window is not in front; tmux needs `set -g focus-events on`)

**Interfaces:**
- Consumes: `Toast` from Task 3; the point where new toasts are pushed.
- Produces: `pub trait Notifier { fn post(&self, title: &str, body: &str); }`, `pub struct Osascript;` (spawns, does not wait; errors ignored), `pub fn osascript_args(title: &str, body: &str) -> Vec<String>` returning `["-e", "on run argv", "-e", "display notification (item 2 of argv) with title (item 1 of argv)", "-e", "end run", title, body]`.

- [ ] **Step 1: Failing tests.** `osascript_args("millhouse", "a \"b\" \\ c\nd")` equals the exact vector with the body as the last item untouched. With a fake notifier: `focused == None` → no post; `Some(true)` → no post; `Some(false)` → one post per new toast with title `millhouse` and the toast text. Focus events set `focused`.
- [ ] **Step 2: Run** `cargo test --lib tui::notify tui::run` → FAIL.
- [ ] **Step 3: Implement.** Post only when `cfg!(target_os = "macos")`; the fake is injected in tests the same way other run-loop fakes are.
- [ ] **Step 4: Run** `cargo test --lib tui::` → PASS.
- [ ] **Step 5: Commit** `feat(tui): post toasts as macOS notifications when the terminal is not in front`.

### Finish

- [ ] Run `just check` once. Expected: rc 0.
