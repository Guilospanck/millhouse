# Resizable Parts and Jump Sections Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Drag the edges between the terminal UI's parts with the mouse (sizes kept in `tui.toml`), reset them from the jump box, and make the jump box scrollable and grouped in sections.

**Architecture:** `Layout` (src/tui/layout.rs) gains `sizes: Sizes`, three optional per-mille values saved in `tui.toml`. `view::draw` gets its rects from a pure `view::areas(layout, main)` that applies the sizes and minimums, and pushes `Hit::Edge` items over the edges. `input::Mouse` turns press-on-edge + drag into `Action::Resize`, and the button release into `Action::ResizeEnd` (saves). The jump box returns items tagged with a `Section`; the overlay draws headers and a 12-row window that follows the selection.

**Tech Stack:** Rust, ratatui, crossterm. Tests: `cargo test` (unit tests next to the code).

**Spec:** docs/superpowers/specs/2026-12-04-resizable-parts-and-jump-sections-design.md

## Global Constraints

- Work on `main`, commit per task. Never `--no-verify`.
- Tests never touch `~/.config/millhouse`, real tickets, tmux, sandboxes or port 7878 (use `tempfile`).
- Draggable edges: projects | middle, middle | details, board / agents. Nothing else.
- Minimums: side parts (projects, details) 12 columns, middle 20 columns, board 4 rows, agents 4 rows.
- Sizes are stored as fractions (per-mille, `u16` 0..=1000) so a terminal resize keeps proportions. `None` means "today's formula", so defaults look exactly as now.
- An old `tui.toml` with only `hidden = [...]` loads with default sizes.
- Jump command label: `reset view to default` (was `layout reset`). It clears hidden parts, zoom and sizes, focus Board. Listed whenever anything differs from default (hidden, zoom or any size set).
- Jump box keeps its size: query line + 12 list rows (headers count as rows). `SHOWN = 12` becomes the window height, not a cut.
- Section order and names: `View`, `Ticket <id>` (e.g. `Ticket millhouse/T-0001`), `Project`, `Go to`, `Millhouse`.
- Section membership: View = hide/show/zoom/unzoom/reset view; Ticket = open, edit, queue, unqueue, move, open the pull request, shell, github token, hand back, ask before each step, go into the session; Project = new ticket, new project, edit playbook, refresh the claude setup; Go to = next ticket that needs you, search, computers, projects, tickets; Millhouse = start server, mcp, keys, quit.
- Headers are not selectable. Sections with no match are left out. Matching uses `"<section name> <line>"`, so typing `view` lists all View commands.
- Keys in the jump box: ↑/↓ and Tab/Shift+Tab one item, PageUp/PageDown 12 rows' worth of items, Home/End first/last item, mouse wheel 3 items. Faint `↑ more` / `↓ more` on the box border when the list goes on above/below.

## Review Focus

1. Terminal narrower than the minimums add up to (e.g. 50 columns, or 60 with both sides shown): parts must never get negative/zero widths or panic; the side parts give way first. Test in Task 2.
2. A saved size from a wide terminal applied on a small one: clamped at draw time, the stored value unchanged. Test in Task 2.
3. Dragging past the screen edge or onto the other side's edge: clamped, no panic, no `u16` underflow. Test in Task 2.
4. Releasing the button outside any hit, or a drag event with no press on an edge: no resize, existing ticket drag-and-drop unchanged. Test in Task 2.
5. Selection after the query shrinks the list (sel past the end) and window after PageDown on a short list: stays in range, never selects a header. Test in Task 3.

---

### Task 1: Sizes in `Layout`, saved, and reset

**Files:**
- Modify: `src/tui/layout.rs`
- Modify: `src/tui/actions/overlays.rs:265-269` (the `JumpCmd::LayoutReset` arm)
- Modify: `src/tui/forms.rs:578-580` (label and condition); `src/tui/forms/tests.rs` (tests that type `layout reset`)
- Modify: `README.md:278-279`

**Interfaces:**
- Produces:
  - `#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)] pub struct Sizes { pub left: Option<u16>, pub details: Option<u16>, pub board: Option<u16> }` in layout.rs (per-mille: `left`/`details` of the main width, `board` of the middle height).
  - `Layout { hidden, zoom, focus, pub sizes: Sizes }`.
  - `pub enum Edge { Left, Details, Board }` (derive `Debug, Clone, Copy, PartialEq, Eq`) in layout.rs.
  - `impl Layout { pub fn resize(&mut self, e: Edge, permille: u16); pub fn reset(&mut self); pub fn is_default(&self) -> bool }`. `resize` clamps to 0..=1000 and sets the matching size. `reset` = hidden cleared, zoom None, focus Board, sizes default. `is_default` = no hidden, no zoom, sizes default.
  - `JumpCmd::LayoutReset` is kept as the variant name; its label becomes `reset view to default`.

- [ ] **Step 1: Write the failing tests** in layout.rs `mod tests`:

```rust
#[test]
fn sizes_round_trip_and_old_files_load() {
    let d = tempfile::tempdir().unwrap();
    let mut l = Layout::default();
    l.resize(Edge::Left, 250);
    l.resize(Edge::Board, 600);
    l.save(d.path()).unwrap();
    let back = Layout::load(d.path());
    assert_eq!(back.sizes, Sizes { left: Some(250), details: None, board: Some(600) });
    std::fs::write(d.path().join("tui.toml"), "hidden = [\"details\"]\n").unwrap();
    let old = Layout::load(d.path());
    assert_eq!(old.sizes, Sizes::default());
    assert!(!old.visible(Part::Details));
}

#[test]
fn resize_clamps_and_reset_restores_everything() {
    let mut l = Layout::default();
    l.resize(Edge::Details, 5000);
    assert_eq!(l.sizes.details, Some(1000));
    l.toggle(Part::Left);
    l.zoom = Some(Part::Board);
    assert!(!l.is_default());
    l.reset();
    assert_eq!(l, Layout::default());
    assert!(l.is_default());
}
```

In forms tests: a layout with only `sizes.left = Some(300)` lists `reset view to default`; the default layout does not. Update the existing test at `src/tui/forms/tests.rs:168` to the new words.

- [ ] **Step 2: Run** `cargo test --lib tui::layout tui::forms` — expected FAIL (no `Sizes`/`Edge`).
- [ ] **Step 3: Implement.** `File` gains `#[serde(default)] sizes: Sizes`; `load` keeps the existing `hidden` filter. The `LayoutReset` arm calls `layout.reset()`. In `commands()`, push `("reset view to default", JumpCmd::LayoutReset)` when `!layout.is_default()`. README line 279: `layout reset` → `reset view to default`; line 278: add one sentence: drag the edge between two parts with the mouse to resize them (projects | middle, middle | details, board / agents); sizes are kept in `<home>/tui.toml`, and `reset view to default` in the jump box puts everything back.
- [ ] **Step 4: Run** `cargo test --lib tui::layout tui::forms` — PASS.
- [ ] **Step 5: Commit** `feat(tui): keep part sizes in tui.toml and reset them with "reset view to default"`.

### Task 2: Rects from sizes, edge hits, mouse drag

**Files:**
- Modify: `src/tui/view.rs:28-50` (`Hit`), `:336-441` (`draw`)
- Modify: `src/tui/input.rs` (`Action`, `Mouse`)
- Modify: `src/tui/actions.rs` (`perform` arms for the two new actions)
- Test: `src/tui/view/tests.rs`, `src/tui/input/tests.rs`

**Interfaces:**
- Consumes: `Sizes`, `Edge`, `Layout::resize` from Task 1; `save_layout` in actions.rs.
- Produces:
  - `pub struct Areas { pub left: Option<Rect>, pub board: Option<Rect>, pub live: Option<Rect>, pub details: Option<Rect> }` and `pub fn areas(layout: &Layout, main: Rect) -> Areas` in view.rs (not zoomed; `draw` keeps its zoom early-return).
  - `Hit::Edge { edge: Edge, start: u16, len: u16 }`: `start..start+len` is the span the edge's fraction is measured over (main x/width for Left/Details, middle y/height for Board).
  - `Action::Resize(Edge, u16)` (per-mille) and `Action::ResizeEnd`.

Rules for `areas`:
- Width under 60 or only side parts shown: exactly today's behaviour (code at view.rs:374-402).
- Side widths: `None` → today's formula (`side = (w*3/10).clamp(20,36)`, projects `side.min(34)`); `Some(p)` → `w*p/1000`. Then clamp each side to ≥ 12 and the middle to ≥ 20 by shrinking the sides (details first, then projects, never below 12); if still too narrow, the sides may go below 12 but never below 0 and the middle gets the rest.
- Board height: `None` → today's (`h*9/20`, ≥ 6 when h ≥ 10); `Some(p)` → `h*p/1000`, then clamped to `4..=h-4` when h ≥ 8.
- Edge hits, pushed after all parts so they are on top: Left = the 2 columns `left.right()-1` and `middle.x`, rows `main.y+1 .. main.bottom()` (skip the top border row: titles and hide keys live there); Details likewise around `details.x`; Board = the board's bottom border row only, full middle width. An edge exists only when both of its sides are shown.

- [ ] **Step 1: Write the failing tests.** view tests:
  - `default_sizes_match_todays_rects`: 120×40 default layout → projects width 34, details width 36, board height `39*9/20`.
  - `saved_sizes_apply_and_clamp`: `left=Some(500), details=Some(500)` at width 120 → middle ≥ 20, both sides ≥ 12, total == 120. `board=Some(990)` with middle height 39 → agents height 4. At width 60 with both sides `Some(400)`: no panic, widths sum to 60, middle ≥ 20.
  - `edges_are_hit_only_between_shown_parts`: default layout → `hits.at(left.right()-1, 5)` is `Hit::Edge{edge: Edge::Left, ..}`; with projects hidden, no `Edge::Left` anywhere; the top row at that column is not an edge.
  
  input tests:
  - `drag_on_an_edge_resizes`: hits with `Hit::Edge{edge: Edge::Left, start: 0, len: 100}` at (29,5); Down(Left) at (29,5) → `None` (no click); Drag(Left) at (40,5) → `Some(Action::Resize(Edge::Left, 400))`; Up(Left) → `Some(Action::ResizeEnd)`.
  - `drag_past_the_screen_is_clamped`: Drag at x=250 with `len 100` → `Resize(Edge::Left, 1000)`; with `start 10`, Drag at x=3 → `Resize(Edge::Left, 0)`.
  - `drag_without_edge_press_does_nothing`: Drag(Left) with no prior press → `None`; existing ticket drag test still passes.
- [ ] **Step 2: Run** `cargo test --lib tui::view tui::input` — FAIL.
- [ ] **Step 3: Implement.** `Mouse` gets `resizing: Option<(Edge, u16, u16)>`. Down on `Hit::Edge` sets it and returns `None`. `MouseEventKind::Drag(MouseButton::Left)` with `resizing` → `Resize(edge, ((pos - start).clamp(0,len) * 1000 / len))` where pos is x for Left/Details and y for Board, using saturating math. For `Edge::Details` the fraction is the details width: `(start+len - pos)`. Up while resizing → clear it, `ResizeEnd`. In `perform`: `Resize` → `layout.resize`; `ResizeEnd` → `save_layout`.
- [ ] **Step 4: Run** `cargo test --lib tui::view tui::input tui::actions` — PASS.
- [ ] **Step 5: Commit** `feat(tui): drag the edges between parts to resize them`.

### Task 3: Jump box sections and scrolling

**Files:**
- Modify: `src/tui/forms.rs:438-765` (jump box)
- Modify: `src/tui/view/overlay.rs:427-450` (`jump_lines`) and the overlay `draw` (border markers for Jump)
- Modify: `src/tui/actions.rs:696-712` (`mouse`: wheel scrolls the jump box like the reader)
- Modify: `README.md:279` (jump box sentence: sections and scrolling)
- Test: `src/tui/forms/tests.rs`, overlay tests in `src/tui/view/overlay.rs`

**Interfaces:**
- Consumes: Task 1's label.
- Produces:
  - `#[derive(Debug, Clone, PartialEq, Eq)] pub enum Section { View, Ticket(String), Project, GoTo, Millhouse }` with `pub fn name(&self) -> String` (`"View"`, `"Ticket <id>"`, `"Project"`, `"Go to"`, `"Millhouse"`).
  - `commands()` returns `Vec<(Section, String, JumpCmd)>`.
  - `JumpBox::results(&self, app) -> Vec<(Section, JumpItem, String)>`: every match, no truncation, grouped in section order. Quit goes under Millhouse.
  - `pub enum JumpRow { Header(String), Item(usize) }` and `JumpBox::rows(&self, app) -> Vec<JumpRow>` (Item holds the result index).
  - `JumpBox { query, sel, top: usize, layout }`: `top` is the first row shown. `pub fn wheel(&mut self, app: &App, down: bool)` moves `sel` by 3.
  - `pub const SHOWN: usize = 12` (window height in rows).

Window rule: after every move, if the selected item's row is above `top`, set `top` so its row is first, but show its header too when the item is the first of its section; if below `top+SHOWN-1`, set `top` so it is last. Clamp `sel` to `len-1` whenever results change.

- [ ] **Step 1: Write the failing tests** (forms tests):
  - `every_command_is_reachable_by_scrolling`: an app with a selected working ticket, empty query → `results().len() > 12`; pressing Down `len-1` times then Enter runs the last result; `top + SHOWN > row of sel`.
  - `sections_group_and_order`: empty query → section order is View, Ticket <id>, Project, Go to, Millhouse (skip absent); `rows()` starts with `Header("View")`.
  - `section_name_matches`: query `view` → every result is in `Section::View` and `hide board` is among them; query `millhouse` → includes `start server`.
  - `headers_are_never_selected`: Home, End, PageUp, PageDown in any order → `rows()[row_of(sel)]` is an `Item`.
  - `sel_clamps_when_query_shrinks`: sel at the last item, then type `zzz` that matches one command → Enter runs that one.
  - Overlay test: 80×30 screen, a jump box with > 12 results → exactly 12 list rows drawn under the query line; `↓ more` appears on the border; after End, `↑ more` appears and `↓ more` does not. Headers render faint.
- [ ] **Step 2: Run** `cargo test --lib tui::forms tui::view::overlay` — FAIL.
- [ ] **Step 3: Implement.** Keys: add `PageUp`/`PageDown` (move by `SHOWN` items), `Home`/`End`. `jump_lines` draws `rows()[top..top+SHOWN]`, headers in `theme::faint()` without indent, items indented 2 as now. Markers via the box Block's top-right / bottom-right title (`↑ more` / `↓ more`, faint) so the 12 rows stay 12. In `mouse`, for `Overlay::Jump`, ScrollDown/ScrollUp call `j.wheel(app, true/false)`. README line 279: say the jump box groups commands under View, Ticket, Project, Go to and Millhouse, and scrolls (arrows, PageUp/PageDown, Home/End, wheel).
- [ ] **Step 4: Run** `cargo test --lib tui::forms tui::view tui::actions` — PASS.
- [ ] **Step 5: Commit** `feat(tui): jump box scrolls through every command, grouped in sections`.

### Finish

- [ ] Run `just check` once. Expected: rc 0.
