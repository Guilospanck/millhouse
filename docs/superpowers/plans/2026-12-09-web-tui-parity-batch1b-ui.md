# Web and terminal app parity, batch 1b (UI pieces) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Put the batch 1 logic of plan 1a on the web page: keys with a cursor and part focus, the keys overlay and its setting, the jump box and search, toasts and browser notifications, usage meters and "$ today", the agents view with its session pane and image paste, card moves by drag and drop and `H`/`L`, the plan and budget in the drawer, and project management (remove, refresh the Claude setup, playbook editor, project token box), each in the look the owner picks from mockups.

**Architecture:** `App.svelte` owns the page state the keys act on (focus, cursor, overlay, flash, toasts) and one `svelte:window` key handler that calls `keyAction` (plan 1a Task 9) and dispatches. New pieces are thin Svelte components over the plan 1a modules. Two mockup rounds come before the UI tasks that need them; each picked look is recorded in this file's "Mockup picks" table and is what the implementer builds.

**Tech Stack:** Svelte 5 (runes), TypeScript, Vitest 5, xterm 6, the browser Notification and HTML drag and drop APIs.

**Spec:** `docs/superpowers/specs/2026-12-09-web-tui-parity-design.md`. Depends on plan `docs/superpowers/plans/2026-12-09-web-tui-parity-batch1a-logic.md` being done (its modules and names are used here as its Interfaces blocks define them).

## Global Constraints

- Everything in plan 1a's Global Constraints holds here.
- Logic stays in `web/src/lib/*.ts` (plan 1a); a component holds only wiring and markup. A rule found missing while building goes into its `.ts` module with a test first.
- Every piece with a new look is built only from the owner's pick recorded under "Mockup picks"; the implementer does not invent a look. A task whose pick is not recorded stops and asks the coordinator.
- Every keyed action also has a mouse way (button, menu entry or click).
- Targeted checks per task: the Vitest files the task names, plus `pnpm --dir web check` (svelte-check) for Svelte changes. No `just check`, no full `cargo test`, no full `pnpm test` until Task 12, which runs `just check` once.
- Flash texts and toast texts are the terminal app's, quoted in plan 1a or below; a flash stays `FLASH_LIFE` (5 s).
- Do not start background servers from a task. The coordinator checks the page in the browser at the mockup rounds and at the end.

## Review Focus

1. **Escape with several layers open.** With the drawer open and a jump box over it, `Esc` closes only the jump box; the drawer's own `Esc` handler must not also fire. Pinned in Task 2 (drawer `escapeEnabled` is false while `overlay` is set).
2. **A drag that ends outside every column, or is cancelled with `Esc`.** Nothing moves and the dimmed card comes back. Pinned in Task 7 (`dragend` without a `drop` clears the drag state).
3. **The session pane and `Ctrl-]`.** xterm must not swallow `Ctrl-]`; leaving puts the focus back on the agents list so `j`/`k` work at once. Pinned in Task 6 (`attachCustomKeyEventHandler` with `isLeaveKey`).
4. **Notifications permission.** The page never calls `Notification.requestPermission()` except from the control's click; with permission denied or no `Notification` in `window`, nothing breaks and nothing is posted. Pinned in Task 4.
5. **A removal that fails or outlives the dialog.** The failed step's text stays in the dialog; closing it during "removing" leaves the removal running and the toast `removed <name>` still appears when it ends. Pinned in Task 10.

---

## Mockup picks

The coordinator fills this table at Tasks 1 and 8. The implementer builds exactly the picked variant.

| Piece | Round | Pick (variant name, artifact link) |
|---|---|---|
| Page arrangement: project list column with usage meters and "$ today", agents view placement | 1 | A "left rail": meters at the foot of the project rail, agents strip under the board (`Arrange-A-left-rail`, https://claude.ai/artifact/TVQ3PRfkDx5dNt4h75fUbp#artboard-Arrange-A-left-rail) |
| Keyboard cursor on a card and the focused-part marker | 1 | Today: the cursor card uses the existing `.card.selected` style (`web/src/lib/Card.svelte:183`); no extra focused-part marker (`Cursor-today`, https://claude.ai/artifact/TVQ3PRfkDx5dNt4h75fUbp#artboard-Cursor-today) |
| "Next ticket that needs you" button | 1 | B "column": a Next button in the Needs you column heading (`Next-B-column`, https://claude.ai/artifact/TVQ3PRfkDx5dNt4h75fUbp#artboard-Next-B-column) |
| Toasts, the flash line and the "turn on notifications" control | 1 | C "labelled": labelled cards with an Open button, flash under the header, notifications checkbox (`Toasts-C-labelled`, https://claude.ai/artifact/TVQ3PRfkDx5dNt4h75fUbp#artboard-Toasts-C-labelled) |
| Keys overlay with the single-letter keys setting | 1 | C "sheet": wide three-column sheet, setting at the foot (`Keys-C-sheet`, https://claude.ai/artifact/TVQ3PRfkDx5dNt4h75fUbp#artboard-Keys-C-sheet) |
| Jump box and the search field | 1 | A "palette": centred box with all sections (`Jump-A-palette`, https://claude.ai/artifact/TVQ3PRfkDx5dNt4h75fUbp#artboard-Jump-A-palette) |
| Agents view rows and the session pane with its "leave" button | 1 | A "split": list and session side by side, Leave in the pane header (`Agents-A-split`, https://claude.ai/artifact/TVQ3PRfkDx5dNt4h75fUbp#artboard-Agents-A-split) |
| Drag preview (dragged copy, dimmed card, green/red column) | 1 | B "card ghost": whole-card copy with a dashed edge (`Drag-B-card-ghost`, https://claude.ai/artifact/TVQ3PRfkDx5dNt4h75fUbp#artboard-Drag-B-card-ghost) |
| Plan and budget bar in the drawer | 2 | A: its own Plan section at the top of the drawer, steps as a list (`PlanA`, https://claude.ai/artifact/1tXo2cL36YBAw9cK9LqDuB#artboard-PlanA) |
| Remove-project dialog (asking, removing, failed) | 2 | A: centred dialog in the New project look (`RemoveA`, https://claude.ai/artifact/1tXo2cL36YBAw9cK9LqDuB#artboard-RemoveA) |
| Playbook editor (with its "playbook not saved" state) | 2 | C: the main column becomes the playbook page (`PlaybookC`, https://claude.ai/artifact/1tXo2cL36YBAw9cK9LqDuB#artboard-PlaybookC) |
| Where the project actions live (remove, refresh the Claude setup, edit playbook, GitHub token with token age) | 2 | A: a menu on the project row in the rail (`ActionsA`, https://claude.ai/artifact/1tXo2cL36YBAw9cK9LqDuB#artboard-ActionsA) |

---

### Task 1: Mockup round 1 (board-level pieces)

**Files:** this plan (the "Mockup picks" table) only.

- [ ] **Step 1: Coordinator: publish 2-4 mockups in one artifact page drawn into a real capture of today's web board (screenshot or real markup/styles), today's screen beside them; wait for the owner's pick; record the pick in the plan.** One artifact page covers every round 1 row of the table, each with 2-4 variants and today's screen beside them. The variants use the real texts of plan 1a (toast texts, `KEY_HELP`, jump box lines, `claude usage`, `no reading yet`, the agent marks `● ◆ ◌ ○`). The arrangement variants keep the terminal app's part positions available (projects left, board centre, agents below the board, drawer right), since `Ctrl-h/j/k/l` follow them (plan 1a `focusPart`).
- [ ] **Step 2: Record** each pick (variant name and artifact link) in the "Mockup picks" table and commit:
  ```bash
  git add docs/superpowers/plans/2026-12-09-web-tui-parity-batch1b-ui.md
  git commit -m "docs: record the owner's round 1 mockup picks"
  ```

---

### Task 2: Keys, cursor, part focus, flash line and "next ticket that needs you"

**Files:**
- Modify: `web/src/App.svelte`, `web/src/lib/Board.svelte`, `web/src/lib/Card.svelte`, `web/src/lib/ProjectList.svelte`, `web/src/lib/TicketDrawer.svelte` (only `escapeEnabled` and an `editFocus` prop)
- Create: `web/src/lib/actions.ts`, `web/src/lib/actions.test.ts`

**Interfaces:**
- Consumes: `keyAction`, `isTextTarget`, `isMac`, `KeyCtx`, `WebAction` (keymap.ts); `readSingleKeys` (settings.ts); `stepCard`, `stepLane`, `stepProject`, `stepProjectRow`, `firstCard`, `keyedTicket`, `filterAfterSelect`, `focusPart`, `Part` (board-nav.ts); `nextNeedsYou`, `NOTHING_NEEDS_YOU` (needs-you.ts); `stepTarget`, `moveCalls`, `queueCheck`, `unqueueCheck` (moves.ts); `tokenForTicket`, `tokenNeededOnProject` (token-box.ts); `NO_TICKET`, `NO_PROJECT`, `clean` (project-actions.ts); `FLASH_LIFE` (toasts.ts); `groupByStatus`, `safePrUrl` (board.ts); api `queue`, `unqueue`, `setStatus`, `handBack`, `setAskBefore`.
- Produces (actions.ts, pure helpers with the terminal app's texts, `src/tui/actions.rs:1033-1105`):
  - `runMove(t: Ticket, to: Status, api: { queue; unqueue; setStatus }): Promise<string | null>` (runs `moveCalls` in order; returns null on success or the error's `clean`ed message)
  - `handBackText(how: 'typed' | 'cleared'): string` → `handed back: /next typed` / `handed back: the next step starts when the agent stops`
  - `askBeforeText(on: boolean): string` → `ask before each step: on` / `ask before each step: off`
  - `prOpening(url: string): string` → `opening PR #${last path segment}...`; `NO_PR = (id) => `${id} has no pull request``
  - `NO_TICKET_IN_LIVE = 'no ticket in the live part'`, `NO_TOKEN_HERE = 'nothing here needs a GitHub token'`
- Produces (App.svelte state other tasks use): `focus: Part`, `cursorId: string | null`, `overlay: Overlay | null` with `type Overlay = { kind: 'keys' } | { kind: 'jump' } | { kind: 'remove'; box: RemoveBox } | { kind: 'playbook'; project: string } | { kind: 'token'; project: string }`, `flash(text: string): void`, `singleKeys: boolean`, `agentSel: string | null`, `inSession: boolean`.

Behaviour (port of `perform_inner`, `src/tui/actions.rs:835-1130`):
- One `<svelte:window onkeydown>` in App: builds `KeyCtx` (`typing = isTextTarget(document.activeElement)`, `overlay = overlay !== null || creating || creatingProject`, `mac = isMac(navigator)`, `tokenNeeded` = the keyed ticket passes `tokenForTicket`, or focus is projects and `tokenNeededOnProject(filtered project)`), calls `keyAction`, and on a result calls `preventDefault()` and dispatches.
- The cursor (`cursorId`) is separate from the open drawer (`selectedId`): `Move`/`Lane` move the cursor on the board (`stepCard`, `stepLane` over `groupByStatus` of the filtered entries), the project filter on projects (`stepProjectRow`), the agent on agents (`selectAgent`), and scroll the drawer on drawer; while the drawer is open it follows the cursor (through the existing `select`, which asks before dropping unsaved edits). `Project` → `stepProject` and the cursor on that project's `firstCard`. `Open` → open the drawer for the cursor (on projects: focus the board). `NextNeedsYou` → cursor and drawer on `nextNeedsYou(...)`, filter via `filterAfterSelect`, focus board; none → flash `nothing needs you`. `NewTicket`/`NewProject` open the existing forms. `Edit` → open the drawer on the keyed ticket with the title field focused (`editFocus`). `MoveCard` → `stepTarget` then `runMove`; error → flash. `Queue`/`Unqueue` → `queueCheck`/`unqueueCheck` then `runMove` to `queued` / `backlog`; a refused queue (400, 409, 422) opens the drawer and flashes the message (the terminal app opens the edit form with it). `HandBack`, `ToggleAskBefore` (new value = not the runner entry's `held`), `OpenPr` (`window.open(safePrUrl)`) flash the texts above; a missing ticket flashes `no ticket selected` (`no ticket in the live part` for `p`/`a`). `FocusPart` → `focusPart`. `Close` → close the overlay, else clear the toasts (Task 4). `Keys`, `Jump`, `Search`, `TokenDialog`, `RefreshAgents`, `RemoveProject`, `EditPlaybook`, `EnterSession`, `NextTab` are wired by the tasks that build their pieces; until then they flash nothing.
- A click on a part sets `focus` to it; the focused part and the cursor card are marked in the picked look. The drawer's `escapeEnabled` is false while `overlay` is set.
- The "next ticket that needs you" button (picked look and place) does what `n` does.
- The flash line (picked look) shows the last flash for `FLASH_LIFE`.

- [ ] **Step 1: Write the failing test** `web/src/lib/actions.test.ts`:
  - `it('runMove runs the calls in order and stops at the first error')`: fake api recording calls; queued → done records `['unqueue','status:done']`, returns null; an `unqueue` that rejects with `new Error('nope\u0007')` returns `'nope'` and never calls `setStatus`.
  - `it('flash texts')`: `handBackText('typed')`, `handBackText('cleared')`, `askBeforeText(true)`, `askBeforeText(false)`, `prOpening('https://github.com/o/r/pull/42')` → `'opening PR #42...'`, `NO_PR('p/T-1')` → `'p/T-1 has no pull request'`.
- [ ] **Step 2: Run** `pnpm --dir web exec vitest run src/lib/actions.test.ts` — Expected: FAIL.
- [ ] **Step 3: Implement** `actions.ts`, then the App wiring, cursor and focus marks, flash line and the button in the round 1 picked look.
- [ ] **Step 4: Run**
  `pnpm --dir web exec vitest run src/lib/actions.test.ts src/lib/keymap.test.ts src/lib/board-nav.test.ts` — Expected: PASS.
  `pnpm --dir web check` — Expected: 0 errors.
- [ ] **Step 5: Commit**
  ```bash
  git add web/src/App.svelte web/src/lib/Board.svelte web/src/lib/Card.svelte web/src/lib/ProjectList.svelte web/src/lib/TicketDrawer.svelte web/src/lib/actions.ts web/src/lib/actions.test.ts
  git commit -m "feat(web): terminal app keys, card cursor, part focus and next ticket that needs you"
  ```

---

### Task 3: Keys overlay with the single-letter keys setting, jump box and search

**Files:**
- Create: `web/src/lib/KeysOverlay.svelte`, `web/src/lib/JumpBox.svelte`
- Modify: `web/src/App.svelte`, `web/src/lib/Board.svelte` (search filter)

**Interfaces:**
- Consumes: `helpFor`, `isMac` (keymap.ts); `readSingleKeys`, `writeSingleKeys` (settings.ts); `results`, `sectionName`, `jumpSel`, `matchesSearch`, `JumpItem`, `JumpCtx` (jump.ts); App's `overlay`, `flash`, dispatch from Task 2.
- Produces: `KeysOverlay` props `{ mac: boolean; singleKeys: boolean; onsinglekeys: (on: boolean) => void; onclose: () => void }`; `JumpBox` props `{ ctx: JumpCtx; onrun: (item: JumpItem) => void; onclose: () => void }`; App `search: string` passed to `Board` as `search`, which filters with `matchesSearch`.

Behaviour:
- `?` (or the picked help control) opens the keys overlay: `helpFor(mac)` rows as label and text, plus the single-letter keys switch (on by default), saved with `writeSingleKeys` and read at start with `readSingleKeys(localStorage)` inside try/catch.
- `:`, `Cmd-K` (`Ctrl-K` off macOS) or the picked control opens the jump box: an input (focused) and the results grouped under `sectionName` headers; keys inside it through `jumpSel`; `Enter` runs the selected item, `Escape` closes. A ticket item opens its drawer (and moves the filter by `filterAfterSelect`); a project item sets the filter; a command runs the matching dispatch of Task 2 (`MoveLeft`/`MoveRight` = `MoveCard`, `AskBefore` = `ToggleAskBefore`, `ProjectToken` opens the project token box of Task 10).
- `/` focuses the search field (picked look); typing filters the board by `matchesSearch`; `Enter` keeps the filter and blurs; `Escape` clears it and blurs (`src/tui/actions/overlays.rs` Search). The active search shows as `/ <query>` (as the terminal app's bottom bar).

- [ ] **Step 1: Build** the two components and the search field in the picked looks and wire them in App.
- [ ] **Step 2: Run**
  `pnpm --dir web exec vitest run src/lib/jump.test.ts src/lib/keymap.test.ts src/lib/settings.test.ts` — Expected: PASS.
  `pnpm --dir web check` — Expected: 0 errors.
- [ ] **Step 3: Commit**
  ```bash
  git add web/src/lib/KeysOverlay.svelte web/src/lib/JumpBox.svelte web/src/App.svelte web/src/lib/Board.svelte
  git commit -m "feat(web): keys overlay with a single-letter keys switch, jump box and search"
  ```

---

### Task 4: Toasts and browser notifications

**Files:**
- Create: `web/src/lib/Toasts.svelte`
- Modify: `web/src/App.svelte`

**Interfaces:**
- Consumes: `ToastQueue`, `unownedChanges`, `tokenWarnings`, `announce`, `shouldNotify`, `Toast` (toasts.ts); `touched` (own.ts).
- Produces: `Toasts` props `{ toasts: Toast[]; onpick: (t: Toast) => void; ondismiss: (i: number) => void }`; App's `pushToast(t: Toast)` (used by Task 10 for `removed <name>`).

Behaviour (`src/tui/state.rs` `note_changes`, spec item 7):
- On each successful ticket list after the first, `unownedChanges(old, next, touched, Date.now())` are pushed; the first list and a failed one give none. Each projects list runs `tokenWarnings(projects, warned)` (`warned` lives for the page's life). A `setInterval(… , 500)` calls `tick` and refreshes `shown`; it is cleared on unmount.
- At most 3 show, newest on top, 6 s each; a click on a toast opens that ticket's drawer (cursor and filter follow) or sets the project filter; `Esc` with no overlay and no drawer clears them (`Close` of Task 2).
- New toasts are passed to `announce(…, inFront, permission, post)` where `inFront = document.visibilityState === 'visible' && document.hasFocus()`, `permission` is `Notification.permission` or `'unsupported'`, and `post` makes `new Notification(title, { body })` whose `onclick` focuses the window and does what a toast click does.
- The "turn on notifications" control (picked look) shows only while permission is `'default'`; its click, and nothing else, calls `Notification.requestPermission()`.

- [ ] **Step 1: Build** `Toasts.svelte` in the picked look and wire App.
- [ ] **Step 2: Run**
  `pnpm --dir web exec vitest run src/lib/toasts.test.ts src/lib/api.test.ts` — Expected: PASS.
  `pnpm --dir web check` — Expected: 0 errors.
- [ ] **Step 3: Commit**
  ```bash
  git add web/src/lib/Toasts.svelte web/src/App.svelte
  git commit -m "feat(web): toasts and browser notifications with the terminal app's rules"
  ```

---

### Task 5: Usage meters and "$ today"

**Files:**
- Create: `web/src/lib/Usage.svelte`
- Modify: `web/src/App.svelte` (fetch and placement per the arrangement pick)

**Interfaces:**
- Consumes: `getUsage`, `getCostToday` (api.ts); `usageRows`, `today`, `USAGE_TITLE`, `NO_READING` (usage.ts); `latestWins` (latest.ts).
- Produces: `Usage` props `{ reading: Partial<UsageReading> | null; cost: CostToday | null; now: number }`.

Behaviour: App fetches both with `latestWins` in `load()` and every 60 000 ms (a failed fetch keeps the last value, like the project list). The block shows `claude usage`, one meter row per window (name, bar filled `used` with the `level` colour, value, age) or `no reading yet`, then `today <total> <spark>`. A tooltip on the cost says `Claude usage is an estimate` (as `stepTitle` in board.ts).

- [ ] **Step 1: Build** `Usage.svelte` in the picked look and wire App.
- [ ] **Step 2: Run**
  `pnpm --dir web exec vitest run src/lib/usage.test.ts` — Expected: PASS.
  `pnpm --dir web check` — Expected: 0 errors.
- [ ] **Step 3: Commit**
  ```bash
  git add web/src/lib/Usage.svelte web/src/App.svelte
  git commit -m "feat(web): claude usage meters and cost today beside the project list"
  ```

---

### Task 6: Agents view, session pane and image paste

**Files:**
- Create: `web/src/lib/Agents.svelte`, `web/src/lib/paste.ts`, `web/src/lib/paste.test.ts`
- Modify: `web/src/App.svelte`, `web/src/lib/Terminal.svelte`

**Interfaces:**
- Consumes: `agentRows`, `selectAgent`, `nextTab`, `groupStarts`, `MARK_GLYPH`, `keptSession` (agents.ts); `isLeaveKey` (keymap.ts); `paneImage` (api.ts); `readImage` (images.ts); `Terminal.svelte`.
- Produces:
  - `paste.ts`: `pasteImage(id: string, file: Blob & { name?: string }, deps: { read: typeof readImage; upload: typeof paneImage }): Promise<{ type: string } | { error: string }>` returning `{ type: path + ' ' }` (the text typed into the pane, as `paste_step`) or `{ error: 'image paste failed: ' + why }`; `UPLOADING = 'uploading the image...'`, `NOT_CONNECTED = "the agent's session is no longer connected"`, `NOT_CONNECTED_YET = "the agent's session is not connected yet"`, `NO_AGENT = 'no agent selected'` (`src/tui/actions.rs:273-277, 976-999`).
  - `Terminal.svelte` new props `focused?: boolean` (true focuses the xterm, false blurs it) and `onleave?: () => void`; it installs `term.attachCustomKeyEventHandler((e) => { if (e.type === 'keydown' && isLeaveKey(e)) { onleave?.(); return false } return true })`; a `paste` listener (capture phase) on its host that, when `clipboardData` holds an image file, prevents the default, flashes `UPLOADING` through an `onflash` prop, and on success calls `term.paste(type)` (xterm applies bracketed paste when the pane asked for it); text pastes go to xterm as today.
  - `Agents` props `{ rows: AgentRow[]; sel: string | null; inSession: boolean; onselect: (id: string) => void; onenter: () => void; onleave: () => void; onflash: (t: string) => void }`.

Behaviour (spec item 1 and 9): the agents view (placement and rows from the round 1 pick) lists `agentRows(okTickets, runner, projects)` with a project header at each `groupStarts` index, the glyph and the step line. `j`/`k` (`selectAgent`), `Tab` (`nextTab`) and a click select; the board cursor follows the selected agent's ticket (`keyed_ticket`). `Enter`/`i` or the row's button enters the session when `keptSession` is set (else flash `the agent's session is not connected yet`; with none selected `no agent selected`): `inSession = true` and the `Terminal` for that ticket gets `focused`. `Ctrl-]` (through `onleave`) or the visible "leave" button set `inSession = false`, blur xterm and focus the agents list.

Item 9 decision: the message-with-images route sends a message to the agent, which is not what the terminal app's `Ctrl-V` does (it keeps the image and types its path into the pane), so the page uses `POST /api/tickets/{p}/{n}/pane-image` (an existing route; the item stays in batch 1).

- [ ] **Step 1: Write the failing test** `web/src/lib/paste.test.ts`:
  - `it('types the kept path and a space')`: fake `read` → a `PendingImage`; fake `upload` → `{ path: '/sandbox/share/a.png' }` → `{ type: '/sandbox/share/a.png ' }`; `upload` called with `{ name, media_type, data }` only.
  - `it('reports a failure as the terminal app does')`: `upload` rejects `new Error('the runner is not running')` → `{ error: 'image paste failed: the runner is not running' }`; `read` returning a string error `'too big'` → `{ error: 'image paste failed: too big' }`.
- [ ] **Step 2: Run** `pnpm --dir web exec vitest run src/lib/paste.test.ts` — Expected: FAIL.
- [ ] **Step 3: Implement** `paste.ts`, the `Terminal.svelte` additions and `Agents.svelte` in the picked look; wire App (`EnterSession`, `NextTab`, `LeaveSession`).
- [ ] **Step 4: Run**
  `pnpm --dir web exec vitest run src/lib/paste.test.ts src/lib/agents.test.ts src/lib/terminal.test.ts` — Expected: PASS.
  `pnpm --dir web check` — Expected: 0 errors.
- [ ] **Step 5: Commit**
  ```bash
  git add web/src/lib/Agents.svelte web/src/lib/paste.ts web/src/lib/paste.test.ts web/src/lib/Terminal.svelte web/src/App.svelte
  git commit -m "feat(web): agents view with its session pane, ctrl-] to leave and image paste"
  ```

---

### Task 7: Moving cards by drag and drop

**Files:**
- Modify: `web/src/lib/Board.svelte`, `web/src/lib/Card.svelte`, `web/src/App.svelte`
- Create: `web/src/lib/drag.ts`, `web/src/lib/drag.test.ts`

**Interfaces:**
- Consumes: `dropTarget` (moves.ts); `runMove` (actions.ts, Task 2).
- Produces (drag.ts): `interface CardDrag { id: string; from: Status; hasPr: boolean; over: Status | null }`; `columnMark(d: CardDrag | null, column: Status): 'ok' | 'no' | null` (null without a drag, for the card's own column and when `over` is not this column; `'ok'` when `dropTarget` accepts it, else `'no'`); `dropResult(d: CardDrag): Status | null` (`dropTarget(d.from, d.over, d.hasPr)` when `over` is set).
- Board gets `onmove: (t: Ticket, to: Status) => void`; App's handler calls `runMove` and flashes its error (the server's refusal text).

Behaviour (`docs/superpowers/specs/2026-12-07-card-drag-preview-design.md`, picked look): cards are `draggable`; `dragstart` sets the drag and a one-line drag image (the card's title in a small box, from the pick) with the grab offset; the original card is dimmed until the drop; `dragover` on a column sets `over` and marks it green (`ok`) or red (`no`), never its own column; `drop` with `dropResult` non-null calls `onmove`; `dragend` (also after `Esc` or a release outside every column) clears the drag and moves nothing. The drawer's file drop zone is not affected (it checks for files).

- [ ] **Step 1: Write the failing test** `web/src/lib/drag.test.ts`:
  - `it('marks columns like the terminal app')`: drag from `blocked`, over `backlog` → `columnMark(d,'backlog')` `'ok'`; over `done` → `'no'` on `done`; `columnMark(d,'blocked')` null; `columnMark(null,'done')` null; a column that is not `over` → null.
  - `it('drops only where allowed')`: `dropResult({id:'x',from:'blocked',hasPr:false,over:'backlog'})` `'backlog'`; over `'blocked'` null; `over: null` null; from `'done'` with a PR over `'in_review'` → `'in_review'`.
- [ ] **Step 2: Run** `pnpm --dir web exec vitest run src/lib/drag.test.ts` — Expected: FAIL.
- [ ] **Step 3: Implement** `drag.ts` and the board and card changes in the picked look.
- [ ] **Step 4: Run**
  `pnpm --dir web exec vitest run src/lib/drag.test.ts src/lib/moves.test.ts src/lib/board.test.ts` — Expected: PASS.
  `pnpm --dir web check` — Expected: 0 errors.
- [ ] **Step 5: Commit**
  ```bash
  git add web/src/lib/drag.ts web/src/lib/drag.test.ts web/src/lib/Board.svelte web/src/lib/Card.svelte web/src/App.svelte
  git commit -m "feat(web): drag cards between columns with the terminal app's drop rules"
  ```

---

### Task 8: Mockup round 2 (drawer and project pieces)

**Files:** this plan (the "Mockup picks" table) only.

- [ ] **Step 1: Coordinator: publish 2-4 mockups in one artifact page drawn into a real capture of today's web board (screenshot or real markup/styles), today's screen beside them; wait for the owner's pick; record the pick in the plan.** The capture is the board as built through Task 7 (with the round 1 picks), with the drawer open for the plan and budget piece. Rows: plan and budget in the drawer (labels `playbook`, `try`, `budget`, text `$1.25 / $5`); the remove-project dialog in its three states with the real texts (`deletes:`, `keeps:`, `type bob to remove it:`, `enter removes · esc cancels`, the four progress lines, `esc closes; the removal goes on`); the playbook editor with the `playbook not saved` error state; where the project actions live (remove, refresh the Claude setup, edit playbook, GitHub token with the line `token stored 10 days ago, expires in 20 days`).
- [ ] **Step 2: Record** the picks and commit:
  ```bash
  git add docs/superpowers/plans/2026-12-09-web-tui-parity-batch1b-ui.md
  git commit -m "docs: record the owner's round 2 mockup picks"
  ```

---

### Task 9: Plan and budget bar in the drawer

**Files:**
- Create: `web/src/lib/Plan.svelte`
- Modify: `web/src/lib/TicketDrawer.svelte`, `web/src/App.svelte` (passes the runner entry)

**Interfaces:**
- Consumes: `getPlan` (api.ts); `planRows`, `playbookLine`, `tryLine`, `budget` (plan.ts); `latestWins`.
- Produces: `Plan` props `{ plan: TicketPlan | null; entry: RunnerStep | null; status: Status }`; `TicketDrawer` gets `entry: RunnerStep | null` (App passes `runner?.tickets?.find(t => t.id === id) ?? null`).

Behaviour: the drawer fetches the plan when it opens a ticket and on each `onchange`, newest answer wins; a failed fetch shows nothing. It shows `playbook <files or –>`, `try <a> of <n>` when known, the budget bar only with a budget (fill `min(used,1)` with the `level` colour, text `$spent / $max`), and the steps to come with their state, in the picked look.

- [ ] **Step 1: Build** `Plan.svelte` and the drawer wiring in the picked look.
- [ ] **Step 2: Run**
  `pnpm --dir web exec vitest run src/lib/plan.test.ts` — Expected: PASS.
  `pnpm --dir web check` — Expected: 0 errors.
- [ ] **Step 3: Commit**
  ```bash
  git add web/src/lib/Plan.svelte web/src/lib/TicketDrawer.svelte web/src/App.svelte
  git commit -m "feat(web): ticket plan and budget bar in the drawer"
  ```

---

### Task 10: Project management: remove, refresh the Claude setup, playbook editor, project token box

**Files:**
- Create: `web/src/lib/RemoveProject.svelte`, `web/src/lib/PlaybookEditor.svelte`
- Modify: `web/src/App.svelte`, `web/src/lib/ProjectList.svelte`, `web/src/lib/TokenBox.svelte`

**Interfaces:**
- Consumes: `removalPreview`, `removeProject`, `refreshAgentSetup`, `getPlaybook`, `putPlaybook`, `addComment` (api.ts); `removeBox`, `confirmRemove`, `removalProgress`, `afterRemoval`, `removePrompt`, `REMOVE_HINT`, `REMOVING_HINT`, `DELETES`, `KEEPS`, `PREVIEW_INCOMPLETE`, `NO_PROJECT`, `refreshing`, `refreshSummary`, `PLAYBOOK_SAVED`, `PLAYBOOK_UNCHANGED`, `PLAYBOOK_NOT_SAVED`, `clean`, `MAX_TYPED` (project-actions.ts); `projectWhy`, `tokenForProject` (token-box.ts); `removedToast` (toasts.ts); `pushToast`, `flash`, `overlay` (App).
- Produces: `RemoveProject` props `{ box: RemoveBox; entry: ProjectEntry | undefined; onconfirm: () => void; onclose: () => void }`; `PlaybookEditor` props `{ project: string; onsaved: () => void; onclose: () => void; onflash: (t: string) => void }`; `TokenBox` gets an optional `forProject?: boolean` that uses `projectWhy(entry?.github_token)` for its why line.

Behaviour (`src/tui/actions.rs:883-922`, `src/tui/remove_box.rs`, `src/tui/view/overlay.rs:286-365`, `src/tui/run.rs:737-800`), with the controls placed per the round 2 pick:
- **Remove** (`D` on projects, or the control): no project → flash `no project selected`; `removalPreview` → `removeBox` (null → flash `the server's preview was incomplete`; API error → flash its `clean`ed message) → overlay `remove`. The dialog shows `unfinished` (failed colour), `deletes:` and `keeps:` lines as `- <line>`, then `type <name> to remove it:` with an input (max `MAX_TYPED`), and `enter removes · esc cancels`. `Enter` or the button runs `confirmRemove`: wrong → input marked wrong; match → state `removing`, `removeProject(name, code)`. While removing: the four `removalProgress` lines from the project list (reloaded by the change events) and `esc closes; the removal goes on`. Success → dialog closed if still open, `pushToast(removedToast(name))`, `projectFilter = afterRemoval(names, name, projectFilter)`, cursor cleared, `load()`. Failure → state `failed` with the message (dialog open), or a flash when the dialog was closed.
- **Refresh the Claude setup** (`R`, or the control): project = keyed ticket's project, else the filter; none → `no project selected`; flash `refreshing(project)`; `refreshAgentSetup` → flash `refreshSummary(rows).flash`; when `failed` is set and a ticket was keyed, `addComment(ticket, failed)` (errors ignored); API error → flash the message.
- **Edit playbook** (`e` on projects, or the control): no project → `no project selected`; `getPlaybook` → editor overlay with the text (and `error` when the file is broken, `steps` shown read-only when there is no error); Save with unchanged text → flash `playbook unchanged`, no request; else `putPlaybook`: success → flash `playbook saved`, close; any error keeps the text and shows `playbook not saved` with the server's message (a non-422 error is also flashed, as the terminal app). Closing with unsaved edits uses `confirmDiscard`.
- **Project token box** (`t` on a project that needs it, the jump box's `github token for <project>`, or the control): overlay `token` with `TokenBox forProject` for the filtered project when `tokenForProject`, else flash `nothing here needs a GitHub token`. Its why line is `projectWhy` (spec item 10: `token stored N days ago, expires in M days`).

- [ ] **Step 1: Build** the two components, the TokenBox change and the project controls in the picked looks; wire App (`RemoveProject`, `RefreshAgents`, `EditPlaybook`, `TokenDialog` on projects, jump `ProjectToken`).
- [ ] **Step 2: Run**
  `pnpm --dir web exec vitest run src/lib/project-actions.test.ts src/lib/token-box.test.ts src/lib/api.test.ts` — Expected: PASS.
  `pnpm --dir web check` — Expected: 0 errors.
- [ ] **Step 3: Commit**
  ```bash
  git add web/src/lib/RemoveProject.svelte web/src/lib/PlaybookEditor.svelte web/src/App.svelte web/src/lib/ProjectList.svelte web/src/lib/TokenBox.svelte
  git commit -m "feat(web): remove a project, refresh its Claude setup, edit its playbook and token"
  ```

---

### Task 11: Coordinator check in the browser

**Files:** none (findings go to a fix task if any).

- [ ] **Step 1: Coordinator: open the board (`just url`) on a running server and walk the parity list:** every `key` entry of `docs/parity.json` does its action from the keyboard and has a mouse way; single-letter keys off stops letters but not `Enter`, arrows, `Esc`, `Cmd-K`, `Ctrl-]`; each piece matches its recorded pick; the Review Focus items of both plans behave as written. Stop any server started for this check before moving on.
- [ ] **Step 2:** For each finding, add a fix (test first in the owning `.ts` module), run that module's Vitest file and `pnpm --dir web check`, commit `fix(web): <what>`.

---

### Task 12: The full gate

**Files:** none.

- [ ] **Step 1: Run** `just check`
  Expected: `cargo fmt --check`, clippy with `-D warnings`, `pnpm --dir web check`, every Rust and web test, and the `tools/go` checks all pass (exit 0).
- [ ] **Step 2:** If anything fails, fix the cause (never skip a hook or a check), rerun only the failing target, then rerun `just check` once more. Commit fixes as `fix: <what>`.

---

## Self-review notes

- Spec coverage: item 1 (Task 6), 2 (Task 2), 3 (Tasks 2, 7), 4 (Task 10), 5 (Task 9), 6 (Task 5), 7 (Task 4), 8 (Tasks 2, 3), 9 (Task 6), 10 (Task 10); the keys table (Tasks 2, 3, 6), the keys-off setting (Task 3), the parity list (plan 1a Task 11); looks from two mockup rounds (Tasks 1, 8).
- Decisions taken here, for the owner to correct: the drawer follows the card cursor only while it is open, and `n` opens the drawer (the terminal app's details part always shows the cursor's ticket); `Esc` with no box and no drawer clears the toasts; image paste uses the `pane-image` route; `e` on a ticket opens the drawer with its title focused (the drawer is the web page's edit form).
