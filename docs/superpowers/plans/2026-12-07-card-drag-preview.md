# Card Drag Preview Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** While a card is dragged on the TUI board, a copy of it follows the pointer, the lane under the pointer shows green (drop moves it) or red (it does not), and the original card is dimmed.

**Architecture:** `Mouse` (in `src/tui/input.rs`) records the drag in progress as a `CardDrag`; the actions layer copies it into `App::drag` after every mouse event and clears it on `Esc`; the board view reads `App::drag` to dim the card and colour the target lane, and `view::draw` paints the floating copy last. What a drop does (`Action::Drag` → `run_move`) is unchanged.

**Tech Stack:** Rust, ratatui, crossterm.

**Spec:** `docs/superpowers/specs/2026-12-07-card-drag-preview-design.md`

## Global Constraints

- Green is `theme::DONE` (`0x9ece6a`), red is `theme::FAILED` (`0xf7768e`).
- Whether a lane accepts the ticket is `crate::tui::actions::moves::drop_target(status, lane, has_pr).is_some()`; never a second copy of the rules.
- A drag shows only after the pointer leaves the cell it was pressed on.
- Targeted tests per task; `just check` once at the end (no full suite between tasks).
- Commit straight to `main`.

## Review Focus

- A press then release on the same cell (click, double click) never shows a drag and never moves the card — Task 1 test `click_on_a_card_is_not_a_drag`.
- `Esc` mid-drag, then release over an accepting lane: nothing moves — Task 2 test `esc_cancels_a_card_drag`.
- Pointer over the card's own lane: no colour (not red) — Task 3 test `own_lane_gets_no_colour`.
- Pointer near the right or bottom edge: the copy stays inside the board, no panic — Task 3 test `drag_copy_is_clamped_inside_the_board`.
- Ticket disappears (finished, moved by the runner) mid-drag: view draws no copy and no colour, no panic — Task 3 test `drag_of_a_vanished_ticket_draws_nothing`.

---

### Task 1: `Mouse` records the card drag in progress

**Files:**
- Modify: `src/tui/input.rs:285-372` (`Mouse`, `Mouse::event`)
- Test: `src/tui/input/tests.rs` (mouse section, uses `hits()`, `ev`, `left`)

**Interfaces:**
- Produces:
  ```rust
  #[derive(Debug, Clone, PartialEq)]
  pub struct CardDrag {
      pub id: String,
      /// Lane the card was pressed in.
      pub from: Option<usize>,
      /// Pointer now.
      pub x: u16,
      pub y: u16,
      /// Pointer's offset from the card's top-left at the press.
      pub grab: (u16, u16),
      /// Lane under the pointer now.
      pub over: Option<usize>,
  }
  impl Mouse {
      pub fn card_drag(&self) -> Option<&CardDrag>;
      /// Drops the drag and the press: the next release moves nothing.
      pub fn cancel_drag(&mut self);
  }
  ```

- [ ] **Step 1: Write the failing tests** (in the `hits()` map the card `T-1` is `Rect(0,2,19,4)` in lane 2; lane 4 is `Rect(20,1,20,15)`)

```rust
#[test]
fn dragging_a_card_tracks_pointer_and_lane() {
    let (mut m, h, t0) = (Mouse::default(), hits(), Instant::now());
    m.event(ev(left(MouseEventKind::Down), 3, 3), &h, t0);
    assert_eq!(m.card_drag(), None);
    assert_eq!(m.event(ev(left(MouseEventKind::Drag), 25, 5), &h, t0), None);
    let d = m.card_drag().unwrap();
    assert_eq!((d.id.as_str(), d.from, d.x, d.y, d.grab, d.over),
               ("T-1", Some(2), 25, 5, (3, 1), Some(4)));
    assert_eq!(m.event(ev(left(MouseEventKind::Up), 25, 5), &h, t0),
               Some(Action::Drag("T-1".into(), 4)));
    assert_eq!(m.card_drag(), None);
}

#[test]
fn click_on_a_card_is_not_a_drag() {
    let (mut m, h, t0) = (Mouse::default(), hits(), Instant::now());
    m.event(ev(left(MouseEventKind::Down), 3, 3), &h, t0);
    m.event(ev(left(MouseEventKind::Drag), 3, 3), &h, t0);
    assert_eq!(m.card_drag(), None);
}

#[test]
fn cancelled_drag_moves_nothing() {
    let (mut m, h, t0) = (Mouse::default(), hits(), Instant::now());
    m.event(ev(left(MouseEventKind::Down), 3, 3), &h, t0);
    m.event(ev(left(MouseEventKind::Drag), 25, 5), &h, t0);
    m.cancel_drag();
    assert_eq!(m.card_drag(), None);
    assert_eq!(m.event(ev(left(MouseEventKind::Up), 25, 5), &h, t0), None);
}
```

- [ ] **Step 2: Run them to see them fail**

Run: `cargo test --lib -- tui::input::tests::drag tui::input::tests::click_on_a_card tui::input::tests::cancelled_drag`
Expected: compile errors (`card_drag`, `cancel_drag` not found).

- [ ] **Step 3: Implement**

Extend `pressed` to keep the press cell and the grab offset (card rect from `hits.area_of(&Hit::Ticket(id))`); add `dragging: Option<CardDrag>`. In `Drag(Left)`: keep the edge-resize branch first; otherwise, with a press, once `(x, y)` differs from the press cell set/update `dragging` (`over = lane_at(hits, x, y)`), return `None`. `Down` and `Up` clear `dragging`. `cancel_drag` clears `dragging` and `pressed`.

- [ ] **Step 4: Run the mouse tests**

Run: `cargo test --lib tui::input::tests`
Expected: all pass.

- [ ] **Step 5: Commit**

```bash
git add src/tui/input.rs src/tui/input/tests.rs
git commit -m "feat(tui): the mouse keeps the card being dragged"
```

### Task 2: `App::drag` follows the mouse; `Esc` cancels

**Files:**
- Modify: `src/tui/state.rs:32` (`App`: add `pub drag: Option<CardDrag>`)
- Modify: `src/tui/actions.rs:613-640` (`key`: `Esc` with a drag cancels it first), `src/tui/actions.rs:~732` (`mouse`: after `ui.mouse.event`, set `app.drag = ui.mouse.card_drag().cloned()`)
- Test: `src/tui/actions/tests.rs` (near the `Action::Drag` tests at line ~273)

**Interfaces:**
- Consumes: `CardDrag`, `Mouse::card_drag`, `Mouse::cancel_drag` (Task 1).
- Produces: `App::drag: Option<CardDrag>` (read by Task 3).

- [ ] **Step 1: Write the failing tests**

`card_drag_shows_in_app_while_dragging`: feed the fixture a mouse down on a card, a drag to another lane, and assert `app.drag.as_ref().map(|d| d.id.as_str()) == Some(<id>)`; after the up, `app.drag == None` and the ticket moved as today.

`esc_cancels_a_card_drag`: down, drag over an accepting lane, key `Esc`, then up at the same place: `app.drag == None`, the ticket's status is unchanged, and no move request was sent. `Esc` must not also clear toasts or reach other handlers in that case.

Use the fixture's existing mouse helper if there is one; otherwise drive `Actor::mouse` with the board's real `HitMap` from rendering the fixture app.

- [ ] **Step 2: Run them to see them fail**

Run: `cargo test --lib -- tui::actions::tests::card_drag_shows tui::actions::tests::esc_cancels`
Expected: FAIL (no `drag` field / ticket moved).

- [ ] **Step 3: Implement** as listed under Files. In `key`, the check goes before the toast `Esc` and only when `app.drag.is_some() && !app.in_session`.

- [ ] **Step 4: Run the action tests**

Run: `cargo test --lib tui::actions::tests`
Expected: all pass.

- [ ] **Step 5: Commit**

```bash
git add src/tui/state.rs src/tui/actions.rs src/tui/actions/tests.rs
git commit -m "feat(tui): the board knows the card being dragged; esc cancels the drag"
```

### Task 3: The board draws the drag

**Files:**
- Modify: `src/tui/view/board.rs:27-148` (`draw`: dim the dragged card, colour the target lane / footer entry), `src/tui/view/board.rs:161` (`card`: a `dimmed: bool`)
- Modify: `src/tui/view.rs:349` (`draw`: paint the copy last, over every part, clamped to the board's area)
- Modify: `README.md:283` (Mouse line: what a drag shows, `Esc` cancels)
- Test: `src/tui/view/tests.rs` (helpers `app`, `ticket`, `render`, `fgs`)

**Interfaces:**
- Consumes: `App::drag` (Task 2), `moves::drop_target`.

Look, decided:
- Dragged card: drawn with `theme::faint()` for title, state line and border.
- Target lane (pointer's `over`, not equal to `from`): a rounded border in green or red drawn over the lane's `Hit::Lane` rect inside the board's columns; a footer entry (backlog/done collapsed line) is drawn bold in green or red instead.
- Copy: a 3-row rounded box (`border` in `theme::WORKING`, the title truncated to fit) whose top-left is `(x - grab.0, y - grab.1)`, width = the original card's width, then shifted so it lies fully inside the board part's area.

- [ ] **Step 1: Write the failing tests** (render at 120×30 with a ticket `W-1` in a lane and `app.drag` set)

```rust
#[test] fn dragged_card_is_dimmed()                  // the card's title cells use faint fg
#[test] fn target_lane_is_green_when_drop_moves_it() // a border cell of Hit::Lane(target) has fg paint(theme::DONE)
#[test] fn target_lane_is_red_when_drop_is_refused() // same with paint(theme::FAILED)
#[test] fn own_lane_gets_no_colour()                 // over == from: no DONE/FAILED border cells in that lane
#[test] fn drag_copy_follows_the_pointer()           // the title text appears on row y - grab.1 near column x - grab.0
#[test] fn drag_copy_is_clamped_inside_the_board()   // pointer at the board's bottom-right: copy fully inside the board's Hit::Part rect, no panic
#[test] fn drag_of_a_vanished_ticket_draws_nothing() // app.drag names an id not in app.tickets: buffer equals the render without drag
```

Pick the green/red cases from `moves` (e.g. `Blocked` → queued lane accepted; a lane `targets` lacks for that status refused).

- [ ] **Step 2: Run them to see them fail**

Run: `cargo test --lib -- tui::view::tests::drag tui::view::tests::target_lane tui::view::tests::own_lane tui::view::tests::dragged_card`
Expected: FAIL.

- [ ] **Step 3: Implement** as decided above.

- [ ] **Step 4: Run the view tests**

Run: `cargo test --lib tui::view`
Expected: all pass.

- [ ] **Step 5: Full check**

Run: `just check`
Expected: exit 0.

- [ ] **Step 6: Commit**

```bash
git add src/tui/view/board.rs src/tui/view.rs src/tui/view/tests.rs README.md
git commit -m "feat(tui): show the card and the target lane while dragging"
```
