# Web redesign in the terminal app's look — design

Date: 2026-12-09. Status: approved. The owner picked approach B and told us to "go with
all". The owner asked Fable 5.2 to pick the mockup, and its verdict is
`2026-12-09-web-redesign/verdict.md`.

## Why

The owner's words: "do a overall redesign of the web and make its design as close as possible to
the TUI. where it can't, please make it as beautiful and UI/UX friendly as possible". This came
after a native `<datalist>` dropdown appeared on the web (it is in `NewTicket.svelte` and
`TicketDrawer.svelte`). The web works like the terminal app (TUI) feature for feature (batch 1
parity work), but it looks like a generic web app.

## Goals

- The web reads as "the TUI in a browser". It uses the same palette, the same framed panes with
  each pane's name in its top border, the same layout and the same marks.
- Monospace for everything the TUI shows: ids, keys, status lines, meters, lists, card titles.
  A readable proportional font for long text people read or write: ticket title inputs, the
  details title, descriptions, the agent's question, answers and plans.
- No native browser controls anywhere: no `<select>`, no `<datalist>`, no native
  date/colour pickers. Every picker is one custom framed `Picker` component.
- All 7 web lanes (backlog, queued, working, needs you, in review, blocked, done) are always
  visible and fit the width. There is no sideways scroll at 900 px and up.
- Cards come in three sizes, set by each lane's own width: title only, title + state line,
  and full (adds the id, tags, PR and current step).

## Non-goals

- A light theme. The mockups are dark only, so this ships dark only.
- Removing the existing light tokens is the builder's call.
- New features. This is a restyle plus the custom picker. Every behaviour from batch 1 stays
  as it is, including keys, overlays, drag and drop, and toasts.
- The TUI. It is unchanged here. Its lanes and cards were the previous design,
  `2026-12-09-pane-size-lanes-cards-design.md`.

## Approaches

| | Look | Verdict |
|---|---|---|
| A | Near-literal TUI grid of framed panes | **Picked**: the only one that reads as the TUI; clearest state; best form (A2) and best 900 px frame (A3) |
| B | TUI frames with web padding, top bar, hover actions, docked drawer | Furthest from the TUI; backlog widest; headers truncate at 900 px. Its docked details content (B4) is borrowed |
| C | Width by attention, collapsing lane strips, tabbed details, command line | Collapsing strips bend "all lanes visible"; lane widths move; hardest to build. Its picker details (C2) are borrowed |

## The design: A, with borrowings

The reference frames are in `docs/superpowers/specs/2026-12-09-web-redesign/`:

- `A1` is the full page at 1440 px.
- `A2` is the new-ticket form with the picker open.
- `A3` is the page at 900 px.
- `B4` is the details content.
- `C2` is the picker's "recent" mark and filter header.
- Each frame has a `.png` and a `.dc.html` with the exact CSS values.
- `TuiBoard.png` is the real TUI and `WebBoard.png` is today's web.

### Tokens (`web/src/app.css`)

The colours come from `src/tui/theme.rs`:

- bg `#161616`, frame `#393939`, focus frame `#c6c6c6`
- text `#a8a8a8`, bright `#f2f4f8`, selection `#262626`, shade `#1d2433`, code `#e0af68`
- needs you `#ff9e64`, you `#7aa2f7`, working `#7dcfff`, in review `#bb9af7`,
  done `#9ece6a`, failed `#f7768e`
- project tiles `[#7aa2f7, #ff9e64, #9ece6a, #bb9af7]`

The faint colour is split in two. `--faint-line` is `#5c5c5c` and is used only for frames and
separators. `--faint` is about `#7d7d7d`, at least 4.5:1 on the bg, and is used for any text
the owner reads: ids, tags, timestamps, key hints.

Type:

- The base is monospace at 13 px. The stack is `ui-monospace, "SF Mono", Menlo, monospace`,
  or one Google Fonts mono that is the builder's call.
- A proportional stack, `system-ui`, is used for the reading and writing text listed in Goals.

### Layout

- There is one page grid: the rail, then the board with agents below it, then details.
- **Panes:** each pane is a frame (a 1 px border) with its name inset in the top border, as in
  the TUI. A focused pane's frame uses the focus colour.
- **Rail:** the projects list with coloured project tiles and marks, and the usage meters
  at the bottom.
- **Board:** the 7 lanes are flex children with fixed weights. The needs-you lane gets its large
  weight (about 3.4 in A1) **only while it has cards**. When it is empty, that room goes to
  working.
- **Lane widths:** they change only when a lane goes from empty to not empty, or back. Moving
  individual cards never shifts lanes.
- **Lane floor:** each lane is at least about 9 characters wide.
- **Agents:** the agents pane holds the agent list and the session terminal (`Terminal.svelte`,
  restyled).
- **Session tabs:** tabs above the session, one per open session, as in B1. They are
  optional; drop them if they cost time.
- **Status line:** the bottom line shows the counts, cost and key hints, as in the TUI. The key
  hints can be clicked.
- **Details:** this pane is not permanent (from B4).
  - When it is closed, the board takes the full width.
  - When it is open, it docks on the right and the lanes reflow to smaller cards.
  - It toggles with the TUI's `]` key, and `esc` closes it.
  - Its content follows B4:
    - First, an orange-framed "the agent asks" box with numbered choices, a free-text field, a
      `send` button and the hint "press 1 or 2, or type".
    - Then framed `ticket`, `description`, `plan` and `history` sections.
    - The `ticket` section has a segmented priority row and the status picker.
  - This replaces today's `TicketDrawer` look. Everything the drawer does today keeps working.
- **At 900 px** (from A3):
  - The rail folds to project tiles with badges.
  - Details opens over the board.
  - Agents fold to a one-line strip.
  - All 7 lane headers stay readable in full.

### Cards (`Card.svelte`)

- **Sizes:** one component, sized by `@container` queries on the lane:
  - under about 120 px: title only, with the state bar `▌`;
  - about 120–209 px: the title and the state line;
  - about 210 px and up: the id, tags, PR and current step as well.
  - The builder tunes these widths against the frames.
- **Titles:** in the title-only size, the title gets one or two lines with an ellipsis. Lines
  break at spaces only, never mid-word.
- **Marks:** the TUI's `◉ ◆ ◌ ✕ ○ ●`, the braille spinner (animated in CSS) and the spark and
  meter glyphs.
- **Hover:** the card's frame turns to the focus colour and the cursor becomes a pointer.
  Nothing moves or grows on hover, and no action blocks appear inside the card.

### Picker (`Picker.svelte`, new)

- **What it is:** an input plus a framed list attached under the field. It covers nothing else
  in the form (A2).
- **Behaviour:**
  - Typing filters the list, and the matching text is highlighted.
  - Arrow keys move the selection, `enter` picks, `esc` closes.
  - A mouse click picks.
  - The list shows its own key hints.
- **Header and rows:** the header reads "type to filter · N projects" (C2). The last-used row
  shows a `recent` mark (C2).
- **Project picker:** it shows the project badges and repo, and has a "+ new project" row
  that opens the existing new-project form.
- **Where it's used:**
  - It replaces the `<input list>` + `<datalist>` in `NewTicket.svelte` and
    `TicketDrawer.svelte`.
  - It is also used for status and computer, and for any other choice that is a native
    control today.
  - Small fixed choices, like priority, use the TUI cycle `< high >`. The arrows can be
    clicked, and `←`/`→` work.
- **Accessibility:** it follows the ARIA combobox and listbox pattern.

### Forms

- **New ticket:** it is the TUI dialog (A2): a `> field` cursor, `< value >` cycles and the
  Picker for the project.
- **Inputs:** text inputs are framed. The title and description fields use the proportional font.
- **Buttons:** `create` and `cancel` are real `<button>`s that clearly look pressable (as in
  B2). They have hover and focus states.
- **Other forms and overlays** get the same frame and field style:
  - NewProject, RemoveProject, PlaybookEditor, TokenBox, Plan
  - KeysOverlay, JumpBox, Toasts

## Constraints

- Svelte 5 runes and TypeScript. No new runtime UI library.
- The existing vitest tests and `pnpm --dir web check` stay green. The parity list
  (`docs/parity.json`) is unchanged.
- The board is embedded in the binary, so bundle size matters. The terminal stays lazy-loaded.
- Accessibility:
  - Every control is a real `<button>`, `<input>` or `<a>`.
  - Text meets 4.5:1 contrast.
  - Focus states are visible.
  - Icon-only controls have an `aria-label`.

## Left to the builder

- The exact breakpoints for the card sizes and the lane weights.
- Which monospace font to use.
- Whether to add the session tabs.
- How to split the restyle across components.
