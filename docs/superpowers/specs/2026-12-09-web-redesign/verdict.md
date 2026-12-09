# Verdict: round 3 web redesign

Judged from all 18 screenshots in `shots/` (4 TUI (terminal app) references, 4 of today's web,
10 variant frames) plus `NOTES.md` and the style values in `project/*.dc.html`.

## The pick

**Variant A as the base, with the details pane and two small behaviours borrowed from B and C.**

A is the only variant that reads as "the TUI in a browser" at first glance, which is the first
half of the owner's request. Its weak spots (the details pane and discoverability) are exactly
where B4 and C1 are strongest, and those parts can be lifted without disturbing A's frame grid.

## Ranking

### 1. A (A1, A2, A3)
1. Closest to the TUI: same four framed panes with the name in the top border, same rail with
   project tiles and marks, same bottom status and key-hint line, same agents split. Side by side
   with `TuiBoard.png` it is the same application.
2. Clearest state on the board: the needs-you lane gets the most room (flex 3.4) and its card is
   the only bright, focus-framed one; working is next (2.1). The eye lands on the question in
   under a second in A1 and in A3.
3. The three card sizes all appear and all work in one frame (A1): title-only in backlog and
   queued, title + state line in working and in review, full card in needs you. Lane widths come
   from fixed weights per lane, so they do not jump around as cards move.
4. Best form for this owner: A2 is the TUI dialog (`> field` cursor, `< high >` cycle) and the
   project picker is a framed list attached to the field, with match highlight, badges, repo,
   "+ new project" and its own key hints. It covers nothing else in the form.
5. Best 900 px frame (A3): all 7 lane headers stay readable in full, the rail folds to tiles,
   agents fold to one line. Easiest to build: one CSS grid, flex weights, two container queries.

Weaknesses: details pane always open (about 330 px of board), the details question area is the
plainest of the three, and there is almost no hover feedback for mouse users.

### 2. C (C1, C2, C3)
1. Strongest "what needs me" signal and best use of width; the details pane (C1) is well ordered:
   question first, then ticket fields, description, plan.
2. New ticket in the details pane (C2) keeps the board usable while writing, and the letter-keyed
   priority row (u/h/n/l) is a neat TUI-style control.
3. Collapsed vertical strips ("done 1", and "queued 1" in C3) hide cards behind a click and put
   rotated text on screen. That bends the "all 7 lanes always visible" requirement and has no
   counterpart in the TUI.
4. Frameless filled cards and hairline lane separators look less like the TUI than A's framed
   cards (the real TUI frames every card).
5. Hardest to build well: attention-driven widths that move as work moves, collapse state, tabs,
   and a command line that is a feature of its own, not a restyle.

### 3. B (B1, B2, B3, B4)
1. Furthest from the TUI: a top bar with buttons, padded panels and uppercase field labels make
   it "a web app with a terminal theme", which is close to what the owner wants to leave.
2. Lane width follows card count, so backlog (the least urgent lane) is the widest thing on the
   page in B1 while the needs-you card is cut to "Pick a retention pe…".
3. Worst 900 px frame (B3): lane headers truncate to "queue…", "in revie…", "blocked…".
4. The hover action block inside the card (B1, working lane) is bulky and shifts the cards below
   it; the picker popover in B2 covers the tags and computer fields.
5. Its one clear win is B4: the docked drawer with the framed orange "the agent asks" box, a
   send button, and framed ticket / description / plan / history sections is the best details
   view of all three variants.

## Borrowed elements

- **From B4: the details pane content.** The orange-framed "the agent asks" box (numbered
  choices, free-text field, `send` button, "press 1 or 2, or type"), then framed `ticket`,
  `description`, `plan`, `history` sections, with the segmented priority row and the status
  picker. Put it inside A's `details` frame in place of A1's flat list.
- **From B4: open/closed details.** Details is not permanent. Closed: the board takes the width
  (as in A3). Open: it docks on the right and the lanes reflow to smaller cards. Bind it to the
  TUI's `]` key and to `esc`.
- **From C2: the picker row detail.** The `recent` mark on the last-used project and the
  "type to filter · 3 projects" header line, added to A2's picker.
- **From B1: the agents session tabs** (`bob/T-0001`, `larkspur/T-0002`, `kestrel/T-0004` above
  the session) as a mouse shortcut. Optional; drop it if it costs time.

Not borrowed: B's top bar, B's count-based lane widths, C's collapsed strips, C's command line.

## Fixes the pick needs before it is built

1. **Contrast of faint text.** `--faint: #5c5c5c` on `--bg: #161616` is about 2.9:1, and it
   carries ids, tags, "asked at step agent · 4m ago" and every key hint. Raise it to roughly
   `#7d7d7d` (about 4.6:1) for anything the owner must read; keep the darker value for frames
   and separators only.
2. **Mid-word breaks in narrow cards.** A3 shows "Upgrad / e the…", "Migrat / e cro…", "Cache /
   avata…" (from `overflow-wrap: break-word`). In the title-only size use one or two lines with
   `text-overflow: ellipsis` and break at spaces only; give lanes a floor of about 9 characters.
3. **Mouse affordances, without B's bulk.** Add a hover state on cards and rows (frame goes to
   `--focus`, pointer cursor), make the `< high >` arrows and the key hints in the status line
   clickable, and make the `create` / `cancel` buttons in A2 look as pressable as B2's.
4. **Type for written text.** In A2 the title field is monospace while the description is
   proportional. Titles are text people write: use the proportional font inside the title input
   and for the ticket title in the details pane (as B4 does); keep ids, labels and card titles
   on the board monospace. Raise the base monospace size from 12.5 px to 13 px.
5. **Lane weights when needs-you is empty.** A fixed 3.4 weight leaves a wide empty lane when
   nothing needs the owner. Use the fixed weight only while the lane has cards; otherwise give
   the room to working. Change widths only on that empty / not-empty edge, so lanes never move
   as individual cards move (C's main risk).

## Buildability in Svelte

A is one page grid (`rail | board+agents | details`), lanes as flex children with a weight prop,
and one `Card` component whose three sizes are two `@container` rules. The picker is one
`Picker` component (input + framed list + key handling) reused for project, status and
computer. The B4 details content adds a few framed section components and no new layout logic.
Nothing here needs a library.
