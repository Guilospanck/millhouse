# Resizable parts, reset view, and a sectioned, scrollable jump box

Approved 2026-12-04.

## Why

The terminal UI has four parts: projects (left), board (top middle), agents (bottom
middle) and details (right). Their sizes are fixed in `src/tui/view.rs` (sides 30% of
the width clamped to 20-36 columns, projects capped at 34; board 45% of the middle
height). The owner wants to drag the edges with the mouse, keep the sizes across
restarts, and get back to the defaults easily.

The jump box (Cmd+K or `:`) cuts its list at 12 lines (`SHOWN` in `src/tui/forms.rs`),
so commands past the 12th can only be found by typing their exact words. The owner
wants to scroll through every command, and to see them grouped by section.

## Goals

1. **Resize with the mouse.** Three edges can be dragged: projects | middle,
   middle | details, board / agents. Press the left button on the border line of
   either part at the edge and drag; the edge follows the pointer. Each part keeps a
   minimum size (side parts 12 columns, middle 20 columns, board and agents 4 rows
   each). Sizes are kept as fractions, so a terminal resize keeps the proportions.
2. **Sizes survive a restart.** They are saved in `<home>/tui.toml` next to the
   hidden parts. An old `tui.toml` without sizes loads with the default sizes.
3. **Reset view.** The jump command `layout reset` becomes `reset view to default`.
   It shows every part, leaves zoom and puts every size back to its default. It is
   listed whenever anything differs from the default, sizes included.
4. **Scrollable jump box.** The box keeps its current size: 12 rows of list under the
   query line. Every matching command is in the list; the 12 rows are a window that
   follows the selection. ↑/↓ and Tab/Shift+Tab move one row, PageUp/PageDown move a
   window, Home/End go to the first/last item, and the mouse wheel scrolls. A faint
   "↑ more" / "↓ more" marker shows when the list goes on above or below.
5. **Sections.** Each item sits under a faint section header:
   - **View**: hide, show, zoom, unzoom, reset view to default.
   - **Ticket <id>**: open, edit, queue, unqueue, move, open the pull request,
     shell, github token, hand back, ask before each step, go into the session.
   - **Project**: new ticket, new project, edit playbook, refresh the claude setup.
   - **Go to**: next ticket that needs you, search, computers, projects, and (once
     something is typed) tickets.
   - **Millhouse**: start server, mcp, keys, quit.

   Headers are not selectable; the selection skips them. Sections with no match are
   left out. A section's name also counts in matching, so typing `view` lists every
   View command.

## Non-goals

- No keyboard resizing.
- Zoom and the "side parts share the width when board and agents are hidden" case
  keep working as today; dragging does nothing in those cases.
- No change to which commands exist (beyond the rename) or when they are listed.

## Approaches

Only one sensible way was found: store per-edge fractions in `Layout` (it already owns
what is shown and is already saved to `tui.toml`), have `view::draw` compute rects from
them and record the edges in the `HitMap`, and extend the existing `Mouse` drag state
in `input.rs` with an edge drag. A separate resize mode (press a key, then use arrows)
was dropped: the owner asked for the mouse.

For the jump box, `results()` returns every item with its section, and the box keeps a
scroll offset. Drawing a taller box was dropped: the owner wants the current size.

## Left to the builder

- Exact defaults stay equal to today's look on a common terminal width.
- Whether a click on an edge without a drag also selects what is under it: it does not;
  pressing on an edge only starts a resize.
- How the drag is shown while it moves (live re-layout on each drag event is fine).
