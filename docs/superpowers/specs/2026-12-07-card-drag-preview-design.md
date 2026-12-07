# Card drag preview (TUI)

## Why

Dragging a card on the board shows nothing until the mouse button is released: the
press and release are the only events the TUI reads (`src/tui/input.rs`, `Mouse::event`).
The owner cannot see what is being moved, where it will land, or whether that lane
accepts it; a drop on a lane that does not accept the ticket silently does nothing.

## Goals

- While a card is dragged, a copy of it follows the pointer.
- The lane under the pointer shows whether letting go there moves the ticket:
  green when `moves::drop_target` accepts it, red when it does not.
- The card being dragged is shown dimmed in its own lane until the drop.

## Non-goals

- No change to which moves are allowed, or to what a drop does (`Action::Drag` and
  `run_move` stay as they are).
- No reordering of cards inside a lane.
- No keyboard drag.

## Approaches

1. **Copy of the card follows the pointer.** Shows what is moving; says nothing about
   whether the drop works.
2. **Lane under the pointer lights up.** Shows whether the drop works; the card itself
   does not move.
3. **Both** (picked by the owner). The copy shows what moves, the lane shows whether
   the drop works.

## Design

- `Mouse` keeps the drag in progress: the ticket id, its starting lane, the cell where
  the button went down, and the pointer's current position. A drag begins only once the
  pointer leaves the cell it was pressed on, so a click or double click never shows a
  drag.
- `Drag(Left)` events on a pressed card update the position and ask for a redraw; they
  produce no action. `Up(Left)` ends the drag and works as today.
- The view reads the drag in progress:
  - the original card is drawn dimmed;
  - the lane (or the `backlog · done` footer target) under the pointer gets a green
    border when `drop_target` accepts the ticket and a red one when it does not; its own
    lane gets no colour;
  - a one-line copy of the card (its title, in a box) is drawn last, over everything, at
    the pointer, kept as far from it as the card was when grabbed, and clamped inside
    the board.

## Calls made by the builder (Claude)

- `Esc` during a drag cancels it: nothing moves.
- A release outside every lane moves nothing (as today).
- The copy is one line high whatever the card's real height, so it hides little of the
  board.
