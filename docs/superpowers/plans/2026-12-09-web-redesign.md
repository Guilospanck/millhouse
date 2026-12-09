# Web redesign in the TUI's look — Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** The web board looks like the terminal app (TUI) in a browser: TUI palette, framed panes with the name in the top border, all 7 lanes fitted to the width, three card sizes, a docked details pane, and one custom `Picker` in place of every native choice control.

**Architecture:** A restyle of the existing Svelte components plus a few small primitives (`Pane`, `Picker`, `Cycle`, `Toggle`, `StatusLine`, `Ask`). Every choice the restyle makes from data (tile colour, lane weights, card state line, picker filtering and keys, status hints, the `]` toggle) lives in a pure `.ts` function with a vitest test; the components only render. `App.svelte` becomes one CSS grid: rail | board over agents | details, with a status line below.

**Tech Stack:** Svelte 5 runes, TypeScript, Vite, vitest, CSS container queries. No new runtime dependency.

**Spec:** `docs/superpowers/specs/2026-12-09-web-redesign-design.md`. Reference frames in `docs/superpowers/specs/2026-12-09-web-redesign/` (`A1` 1440 px page, `A2` new ticket + picker, `A3` 900 px, `B4` details content, `C2` picker header and `recent` mark; each `.png` + `.dc.html` with the exact CSS). Executors read the spec and open the frames their task names.

## Global Constraints

- Colours (from `src/tui/theme.rs`): bg `#161616`, frame `#393939`, focus `#c6c6c6`, text `#a8a8a8`, bright `#f2f4f8`, selection `#262626`, shade `#1d2433`, code `#e0af68`, needs you `#ff9e64`, you `#7aa2f7`, working `#7dcfff`, in review `#bb9af7`, done `#9ece6a`, failed `#f7768e`, tiles `[#7aa2f7, #ff9e64, #9ece6a, #bb9af7]`.
- `--faint-line: #5c5c5c` only for frames and separators. `--faint: #808080` for any text (ids, tags, timestamps, key hints). (`#7d7d7d` measures 4.40:1 on `#161616`, below the spec's 4.5:1 floor; `#808080` is 4.58:1.)
- Type: base `13px` monospace, stack `ui-monospace, "SF Mono", SFMono-Regular, Menlo, Consolas, monospace` (system fonts, no web font: the board is embedded in the binary). Proportional `system-ui, -apple-system, "Segoe UI", Roboto, sans-serif` only for: ticket title inputs, the details title, descriptions, the agent's question, answers, plans.
- Dark only. `color-scheme: dark`. The old light tokens are removed (Task 8).
- No `<select>`, `<datalist>`, `type="checkbox"`, `type="radio"`, `type="color"`, `type="date"` (or other date/time/range inputs) in any `.svelte` file once Task 3 lands. The attachments `type="file"` input stays, visually hidden behind a styled label.
- Every control is a real `<button>`, `<input>`, `<textarea>` or `<a>`; icon-only controls have an `aria-label`; focus is visible (`:focus-visible` outline `1px solid var(--focus)`, offset `1px`); text meets 4.5:1.
- A component that consumes a key (Picker, Cycle, Ask's number keys) calls `preventDefault()` and `stopPropagation()`, so the window keymap in `App.svelte` never also acts on it.
- No behaviour from batch 1 is lost: keys, overlays, drag and drop, toasts, the drawer's edit/save/revert, status, queue, attachments, comments, PR link, session (`Live`), history, token box. The terminal stays lazy-loaded (`LazyTerminal.svelte`).
- `docs/parity.json` is unchanged except the `Hide` row, which becomes `"web": "key", "keys": ["]"]` (Task 7). This is the one deviation from the spec's "unchanged" constraint: the spec's `]` key cannot be bound otherwise without bypassing `parity.test.ts`.
- Not built (spec leaves them to the builder or the data does not exist): session tabs above the terminal; a "computer" field (tickets have none on the web); ticket sub-rows under projects in the rail; the "this Mac" label.
- Per task: `pnpm --dir web test -- <files>` for touched tests, then `pnpm --dir web check` and `pnpm --dir web build`. `just check` runs once, in Task 10. Commit straight to `main`; never `--no-verify`. Commit messages end with the two attribution lines the controller gives.

## Review Focus

1. **Picker with no match or no projects:** typing a name no project has, or opening the form with zero projects, shows a header like `0 of 0 projects` and only the `+ new project` row; `enter` on it opens the new-project form; nothing throws. Pinned in Task 2 (`filterItems`, `pickerKey` with `rows: 1`).
2. **Keys leaking out of a control:** `↑ ↓ enter esc` in an open picker, `← →` on a cycle, and `1`/`2` in the ask box must not move the board cursor or lanes, and `esc` with the picker list open closes only the list (the dialog or details pane stays). Pinned in Task 2 (`pickerKey` returns `null` for `Escape` when closed, so the dialog handles it) and the `defaultPrevented` check added to `NewTicket` in Task 2 (the drawer already has one).
3. **Lanes jumping while cards move:** moving cards between non-empty lanes, or a second card arriving in needs you, must not change any lane's width; only empty ↔ non-empty changes it. Pinned in Task 5 (`laneWeights` equal for 1 and 5 needs-you cards).
4. **Hand-edited tickets:** a ticket with `title: null`, `project: null`, a needs-you ticket without `question`, or a project named `""`: cards show `(untitled)`, the state line says `needs you`, `tileColor('')` is a palette colour and the tile letter is `?`. Pinned in Tasks 1 and 5.
5. **Long unbroken text in narrow lanes:** a 60-character one-word title, a long id or tag in a title-only card (under 120 px), and in the details title: no horizontal page scroll, no mid-word breaks in the title-only size (clipped with an ellipsis instead). Checked in the Task 10 visual run with seeded data.

---

### Task 1: Tokens, theme helpers and the Pane frame

**Files:**
- Modify: `web/src/app.css` (all of it)
- Create: `web/src/lib/theme.ts`, `web/src/lib/theme.test.ts`, `web/src/lib/Pane.svelte`
- Modify: `web/src/lib/projects.ts`, `web/src/lib/projects.test.ts`

**Interfaces:**
- Produces:
  - CSS custom properties on `:root`: `--bg --frame --focus --text --bright --faint --faint-line --sel --shade --code --needs --you --work --review --done --fail --mono --sans`.
  - Temporary aliases so components not yet restyled stay legible: `--border: var(--frame)`, `--muted: var(--faint)`, `--accent: var(--you)`, `--add: var(--done)`, `--del: var(--fail)`, `--column: var(--bg)`, `--card: var(--sel)`. Removed in Task 8.
  - Global classes in `app.css`: `.sans` (proportional font), `.spin::before` (braille spinner `⠋⠙⠹⠸⠼⠴⠦⠧⠇⠏`, `1s steps(1) infinite`, as in `A1.dc.html`), `.tile` (18×16 px, radius 3 px, bg text `#161616`, bold 11 px), `kbd` (inherit font, `--bright`, bold), global `:focus-visible` outline, `button` reset (`font: inherit; color: inherit; background: none; border: 0; padding: 0; cursor: pointer`).
  - `theme.ts`: `export const TILES: readonly string[]` (the four tile colours); `export function tileColor(project: string): string` (FNV-1a 32-bit over UTF-8 bytes, offset `0x811c9dc5`, prime `0x01000193`, `TILES[h % 4]`, same as `tile_color` in `src/tui/theme.rs`); `export function tileLetter(project: string | null): string` (first char upper-cased, `?` when empty/null); `export function contrast(fg: string, bg: string): number` (WCAG ratio of two `#rrggbb`).
  - `projects.ts`: `export interface ProjectMark { glyph: '◉' | '●' | '✕'; n: number; tone: 'needs' | 'work' | 'fail' }`; `export function projectMarks(c: StatusCounts): ProjectMark[]` (order needs_you ◉, working ●, blocked ✕; zero counts left out), as in `src/tui/view/left.rs`.
  - `Pane.svelte` props: `title: string`, `sub?: string` (shown after the title as ` · sub`, e.g. `all projects`), `focused?: boolean`, `tone?: 'needs' | null` (frame in `--needs`, for the ask box), `right?: Snippet` (the label inset at the right of the top border, e.g. `zoom`), `children: Snippet`, `class?: string`. Renders `<section class="pane" aria-label={title}>` with the title in an `<h2>` inset in the top border. CSS copied from `.fr`, `.fr.on`, `.fr>.ft`, `.fr>.fk` in `A1.dc.html` (1 px `--frame` border, radius 6 px, title at `top:-8px; left:9px; padding:0 5px; background: var(--bg)`, bold; focused frame and title use `--focus` / `--bright`).

- [ ] **Step 1: Write the failing tests** in `theme.test.ts`:
  - `tileColor matches the TUI`: `tileColor('kestrel') === '#ff9e64'`, `tileColor('bob') === '#7aa2f7'`, `tileColor('larkspur') === '#ff9e64'`, `tileColor('millhouse') === '#ff9e64'`; `TILES.includes(tileColor(''))`.
  - `tileLetter`: `'kestrel' → 'K'`, `'' → '?'`, `null → '?'`.
  - `contrast`: `contrast('#ffffff', '#000000')` ≈ 21 (to 1 decimal); `contrast('#7d7d7d', '#161616') < 4.5`.
  - `text tokens meet 4.5:1`: import `../app.css?raw`, read the `--bg`, `--text`, `--bright`, `--faint`, `--needs`, `--you`, `--work`, `--review`, `--done`, `--fail`, `--code` values with a regex on `:root`, and assert each `contrast(v, bg) >= 4.5`. Assert `--faint-line` is `#5c5c5c`.
  - In `projects.test.ts`, `projectMarks`: counts `{needs_you: 1, working: 0, blocked: 1, …0}` → `[{glyph:'◉',n:1,tone:'needs'},{glyph:'✕',n:1,tone:'fail'}]`; all zero → `[]`.
- [ ] **Step 2: Run** `pnpm --dir web test -- theme projects` — expect FAIL (module/functions missing).
- [ ] **Step 3: Implement** `theme.ts`, `projectMarks`, the new `app.css` (tokens, aliases, globals, `body { margin:0; background: var(--bg); color: var(--text); font: 13px/1.45 var(--mono) }`), and `Pane.svelte`.
- [ ] **Step 4: Run** `pnpm --dir web test -- theme projects` — PASS; `pnpm --dir web check` — 0 errors; `pnpm --dir web build` — succeeds.
- [ ] **Step 5: Commit** `feat(web): TUI tokens, tile colours and the pane frame`.

### Task 2: The Picker, replacing the datalists and the status and agent selects

**Files:**
- Create: `web/src/lib/picker.ts`, `web/src/lib/picker.test.ts`, `web/src/lib/Picker.svelte`
- Modify: `web/src/lib/NewTicket.svelte` (project field, lines ~60-66), `web/src/lib/TicketDrawer.svelte` (project field ~387-393, status select ~419-423), `web/src/lib/Live.svelte` (agent select ~513-516), `web/src/App.svelte` (pass `projects` entries and `onnewproject`)
- Modify: `web/src/lib/settings.ts`, `web/src/lib/settings.test.ts` (recent project)

**Interfaces:**
- Consumes: `tileColor`, `tileLetter` (Task 1), `projectMarks` (Task 1).
- Produces:
  - `picker.ts`:
    - `export interface PickItem { value: string; label: string; detail?: string /* right-aligned, e.g. repo */; tile?: { letter: string; color: string }; marks?: ProjectMark[]; dot?: string /* css colour of a leading ● (status picker) */; recent?: boolean }`
    - `export function filterItems(items: PickItem[], query: string): PickItem[]` — case-insensitive substring on `label`, order kept, empty/blank query returns all.
    - `export function matchParts(label: string, query: string): { text: string; hit: boolean }[]` — splits at the first case-insensitive match; no match or blank query → one part `hit: false`.
    - `export function pickerHeader(shown: number, total: number, noun: string, query: string): string` — blank query: `type to filter · ${total} ${noun}`; otherwise `${shown} of ${total} ${noun}`.
    - `export type PickerStep = { kind: 'open' } | { kind: 'move'; active: number } | { kind: 'pick'; index: number } | { kind: 'close' } | null`
    - `export function pickerKey(key: string, s: { open: boolean; active: number; rows: number }): PickerStep` — closed: `ArrowDown`/`ArrowUp` → `open`, anything else (including `Escape`, `Enter`) → `null`; open: `ArrowDown`/`ArrowUp` → `move` wrapping over `rows`, `Enter` → `pick` of `active` (null when `rows === 0`), `Escape` → `close`, other → `null`. `rows` counts the `+ new` row when there is one.
    - `export function projectItems(projects: ProjectEntry[], recent: string | null): PickItem[]` — value/label = name, `detail` = `repo_url` without `https://github.com/` (null → none), tile from Task 1, `marks = projectMarks(counts)`, `recent` on the one named `recent`, that one first.
  - `settings.ts`: `export const RECENT_PROJECT = 'millhouse.recent-project'`; `readRecentProject(store): string | null`; `writeRecentProject(name: string, store): void` (both swallow storage throws, as `readSingleKeys` does).
  - `Picker.svelte` props: `value: string` (`$bindable`), `items: PickItem[]`, `noun: string` (e.g. `projects`, `statuses`, `agents`), `label: string` (aria-label of the input), `filter?: boolean` (default true; false for short fixed lists like status, where the input is a read-only button-like field and typing does nothing), `newLabel?: string` (e.g. `new project`), `onnew?: (query: string) => void` (shows the `+ {newLabel} “{query}”` row when set), `onpick?: (value: string) => void`, `placeholder?: string`.
  - Markup and look from `A2` and `C2`: a framed input with `▾` at the right; when open, a framed list attached under the field (not covering anything else: absolutely positioned below the input, `z-index` above the form fields, width = field width), header from `pickerHeader`, rows with tile, `matchParts` highlight (underline + `--bright`), marks, right-aligned `detail` and `recent` (faint), the active row on `--sel` with a 3 px `--you` left bar, an optional `+ new …` row, and a footer `↑↓ move · enter pick · esc close` with `kbd` keys.
  - ARIA combobox pattern: input `role="combobox"`, `aria-expanded`, `aria-controls`, `aria-activedescendant`; list `role="listbox"`; rows `role="option"` with `aria-selected`; rows picked on `mousedown` (`preventDefault`, so the input keeps focus) + click.
  - Opening: focus or click opens; typing opens and filters; blur closes. Picking sets `value`, closes, calls `onpick`. Consumed keys follow the Global Constraints rule.

- [ ] **Step 1: Write the failing tests** in `picker.test.ts`:
  - `filterItems` on labels `['kestrel','bob','larkspur']`: `'k'` → `kestrel, larkspur`; `'K'` same; `''` → all three; `'zzz'` → `[]`; `[]` with any query → `[]`.
  - `matchParts('larkspur','k')` → `[{text:'lar',hit:false},{text:'k',hit:true},{text:'spur',hit:false}]`; `matchParts('bob','')` → `[{text:'bob',hit:false}]`.
  - `pickerHeader(3,3,'projects','')` → `'type to filter · 3 projects'`; `pickerHeader(2,3,'projects','k')` → `'2 of 3 projects'`; `pickerHeader(0,0,'projects','x')` → `'0 of 0 projects'`.
  - `pickerKey`: closed + `ArrowDown` → `{kind:'open'}`; closed + `Escape` → `null`; closed + `Enter` → `null`; open, active 2, rows 3, `ArrowDown` → `{kind:'move',active:0}`; open, active 0, `ArrowUp` → `active: 2`; open + `Enter` → `{kind:'pick',index:active}`; open, rows 0, `Enter` → `null`; open, rows 1 (only `+ new`), `Enter` → `{kind:'pick',index:0}`; open + `Escape` → `{kind:'close'}`; open + `'j'` → `null`.
  - `projectItems` with recent `'larkspur'`: first item is larkspur with `recent: true`; `detail` of repo `https://github.com/example-org/kestrel` is `example-org/kestrel`; `repo_url: null` → `detail` undefined.
  - In `settings.test.ts`: `readRecentProject` null store → `null`, throwing store → `null`; `writeRecentProject` writes `[RECENT_PROJECT, name]` and swallows throws.
- [ ] **Step 2: Run** `pnpm --dir web test -- picker settings` — FAIL.
- [ ] **Step 3: Implement** `picker.ts`, the settings functions and `Picker.svelte`.
- [ ] **Step 4: Replace the native controls**:
  - `NewTicket.svelte`: prop `projects` becomes `ProjectEntry[]` (App passes `projects`, not names; `unknownProject` gets `projects.map(p => p.name)`); new props `onnewproject?: (name: string) => void` and `escapeEnabled?: boolean` (default true). The project field is a `Picker` with `projectItems(projects, readRecentProject(...))`, `noun="projects"`, `newLabel="new project"`, `onnew={onnewproject}`. A successful create calls `writeRecentProject`. The window Escape handler becomes `e.key === 'Escape' && !e.defaultPrevented && escapeEnabled && cancel()`.
  - `TicketDrawer.svelte`: prop `projects` becomes `ProjectEntry[]`; the project field is a `Picker` (same items, `onnew` from a new optional prop `onnewproject`); the status `<select>` is a `Picker` with `filter={false}`, `noun="statuses"`, items from `statusOptions` (label `STATUS_LABELS[s]` lower-cased, `dot` = the lane colour token `var(--needs)` etc.).
  - `Live.svelte`: the agent `<select class="pick">` is a `Picker` with `filter={false}`, `noun="agents"`, items `{value: a.key, label: \`${mark(a)} ${a.label}\`}`.
  - `App.svelte`: pass `{projects}` to both; `onnewproject={(name) => { newProjectName = name; creatingProject = true }}`; NewTicket gets `escapeEnabled={!creatingProject}`; `NewProject` gets a new optional prop `name?: string` that pre-fills its name field (add it in `NewProject.svelte`).
- [ ] **Step 5: Run** `pnpm --dir web test` (all — props of shared components changed) — PASS; `pnpm --dir web check` — 0 errors; `pnpm --dir web build` — succeeds. `grep -rn "<datalist" web/src` — no output.
- [ ] **Step 6: Commit** `feat(web): custom picker replaces the project datalists and status/agent selects`.

### Task 3: Cycle and Toggle, replacing every other native control

**Files:**
- Create: `web/src/lib/cycle.ts`, `web/src/lib/cycle.test.ts`, `web/src/lib/Cycle.svelte`, `web/src/lib/Toggle.svelte`, `web/src/lib/no-native-controls.test.ts`
- Modify: `web/src/lib/NewTicket.svelte` (priority select), `web/src/lib/TicketDrawer.svelte` (priority select), `web/src/lib/NewProject.svelte` (mode radios, context select, public checkbox), `web/src/lib/KeysOverlay.svelte` (single-keys checkbox), `web/src/lib/Live.svelte` (ask-before checkbox, mode radios), `web/src/App.svelte` (notifications checkbox)

**Interfaces:**
- Produces:
  - `cycle.ts`: `export function cycleStep<T>(values: readonly T[], current: T, dir: 1 | -1): T` — wraps at both ends; a `current` not in `values` (e.g. `''`) gives `values[0]` for `dir 1` and the last value for `dir -1`.
  - `Cycle.svelte` props: `values: readonly string[]`, `value: string` (`$bindable`), `label: string` (aria-label), `segmented?: boolean`, `labels?: Record<string, string>` (display text per value), `onchange?: (v: string) => void`.
    - Default (cycle, A2): `‹ value ›` where `‹`/`›` are `<button>`s with `aria-label="previous {label}"` / `"next {label}"`, then the faint list of all values with the current one bright and bold, then the hint `←→ change`. The wrapper is `role="group"`, `tabindex="0"`, `aria-label={label}`; `←`/`→` call `cycleStep`.
    - Segmented (B4): `role="radiogroup"`; each value a `<button role="radio" aria-checked>` in one framed row, the checked one bright on `--sel`; roving `tabindex`; `←`/`→` move and select.
  - `Toggle.svelte` props: `checked: boolean` (`$bindable`), `label: string`, `onchange?: (on: boolean) => void`. A `<button type="button" role="switch" aria-checked={checked}>` showing `[x] label` / `[ ] label` (`[x]` in `--done`).

- [ ] **Step 1: Write the failing tests**:
  - `cycle.test.ts`: values `['urgent','high','normal','low']`: `cycleStep(v,'high',1)` → `'normal'`; `('low',1)` → `'urgent'`; `('urgent',-1)` → `'low'`; `('nope',1)` → `'urgent'`; `('nope',-1)` → `'low'`.
  - `no-native-controls.test.ts`: `import.meta.glob('../**/*.svelte', { query: '?raw', import: 'default', eager: true })` (covers `App.svelte` and `lib/`); for each file assert no match of `/<select\b|<datalist\b|type="(checkbox|radio|color|date|datetime-local|time|month|week|range)"/`, failing with the file name.
- [ ] **Step 2: Run** `pnpm --dir web test -- cycle no-native-controls` — FAIL (module missing; the guard lists the files from the Files block).
- [ ] **Step 3: Implement** `cycle.ts`, `Cycle.svelte`, `Toggle.svelte`.
- [ ] **Step 4: Replace**:
  - Priority in `NewTicket.svelte`: `Cycle` (default look), values `['urgent','high','normal','low']`.
  - Priority in `TicketDrawer.svelte`: `Cycle segmented`.
  - `NewProject.svelte`: mode radios → `Cycle segmented` values `['new','existing']`, labels `{new:'new repository', existing:'existing repository'}`; context select → `Cycle` values `['personal','work']` (the form keeps requiring a choice: start empty as today and show the cycle with no value bright until one is picked; `required` logic moves to the existing `ready` check); public checkbox → `Toggle`.
  - `KeysOverlay.svelte`: single-keys checkbox → `Toggle` calling `onsinglekeys`.
  - `Live.svelte`: ask-before checkbox → `Toggle` calling `toggleAsk`; mode radios → `Cycle segmented` values `['follow_up','quick']`, labels `{follow_up:'follow-up run', quick:'type to the session'}`.
  - `App.svelte`: the notifications `<label><input type="checkbox">` → `<button type="button" onclick={enableNotifications}>○ notify off</button>` (moved to the status line in Task 4).
- [ ] **Step 5: Run** `pnpm --dir web test` — PASS (the guard now passes); `pnpm --dir web check`; `pnpm --dir web build`.
- [ ] **Step 6: Commit** `feat(web): cycle and toggle controls replace selects, radios and checkboxes`.

### Task 4: Page grid and status line

**Files:**
- Create: `web/src/lib/status-line.ts`, `web/src/lib/status-line.test.ts`, `web/src/lib/StatusLine.svelte`
- Modify: `web/src/App.svelte` (markup 717-814 and the `<style>` block), `web/src/lib/Board.svelte` (drop the `Next` button and its `onnext` prop)

**Interfaces:**
- Consumes: `Pane` (Task 1), `today()` from `usage.ts`, `BINDINGS`/`WebAction` from `keymap.ts`, `asking()` from `needs-you.ts`.
- Produces:
  - `status-line.ts`:
    - `export interface StatusHint { keys: string; text: string; action?: WebAction; key?: string /* the BINDINGS key it stands for */ }`
    - `export function statusHints(mac: boolean): StatusHint[]` — in order: `n` next needs you (`NextNeedsYou`, key `n`); `⌘K` (mac) / `ctrl-K` jump (`Jump`, key `Cmd-K` / `Ctrl-K`); `H/L` move card (no action: shown as text); `Q` queue (`Queue`, key `Q`); `N` new ticket (`NewTicket`, key `N`); `enter` open (`Open`, key `Enter`); `?` keys (`Keys`, key `?`).
    - `export function statusCounts(tickets: Ticket[]): { needs: number; working: number }`.
  - `StatusLine.svelte` props: `counts: { needs: number; working: number }`, `cost: string` (e.g. `$0.00`), `flash: string | null`, `hints: StatusHint[]`, `notify: boolean` (show the `○ notify off` button), `onnotify: () => void`, `onhint: (a: WebAction) => void`. Left: `◉ {needs} needs you` in `--needs` (always shown; faint at 0), `● {working} working` in `--work`, `{cost} today`; middle: `flash` in `--bright`; right: hints, each with an action a `<button>` (`kbd` keys bright bold, text faint, hover text `--text`), the rest plain spans; then the notify button.
  - `App.svelte` layout (values from `.A` in `A1.dc.html`): `main` is `height: 100vh; display: grid; grid-template-columns: 232px minmax(0,1fr) var(--detw); grid-template-rows: minmax(0,1fr) minmax(0, 300px) 20px; gap: 12px 4px; padding: 10px 6px 2px`. `--detw` is `0` while no details pane is docked (Task 7 sets it). Rail = column 1, rows 1-2; board `Pane` (title `board`, `sub` = project filter or `all projects`) = column 2 row 1; agents = column 2 row 2; status line = row 3, all columns. The header is removed: its New ticket / Jump buttons are covered by the clickable hints, New project by the rail row (Task 6), notifications by the status line.
  - Search moves into the board pane's top-border right label: the existing `searchEl` input (same `bind`, `onsearchkey`), placeholder `/ search`, width `16ch`, no border, faint text.
  - The stream/load error paragraph moves to the top of the board pane content, framed in `--fail`; the `flash` paragraph is gone (the status line shows `flashText`).

- [ ] **Step 1: Write the failing tests** in `status-line.test.ts`:
  - `statusHints(true)` keys in order `['n','⌘K','H/L','Q','N','enter','?']`; `statusHints(false)[1].keys === 'ctrl-K'`.
  - `every clickable hint is a real binding`: for each hint with `action`, `BINDINGS.some(b => b.key === hint.key && b.action.name === hint.action.name)` for both `mac` values.
  - `statusCounts` of tickets with statuses `needs_you, needs_you, working, done` → `{needs: 2, working: 1}`; `[]` → `{needs: 0, working: 0}`.
- [ ] **Step 2: Run** `pnpm --dir web test -- status-line` — FAIL.
- [ ] **Step 3: Implement** `status-line.ts`, `StatusLine.svelte`, the App grid, search, error and flash moves; remove Board's `Next` button and `onnext` prop (App stops passing it; `nextTicket` stays, reached by the key and the hint).
- [ ] **Step 4: Run** `pnpm --dir web test` — PASS; `pnpm --dir web check`; `pnpm --dir web build`.
- [ ] **Step 5: Commit** `feat(web): one page grid with a TUI status line`.

### Task 5: Board lanes and the three card sizes

**Files:**
- Create: `web/src/lib/lanes.ts`, `web/src/lib/lanes.test.ts`, `web/src/lib/Ask.svelte`
- Modify: `web/src/lib/Board.svelte` (markup and `<style>`), `web/src/lib/Card.svelte` (all), `web/src/lib/TicketDrawer.svelte` (render `<Ask>` at the top, under the header)

**Interfaces:**
- Consumes: `stepLine`, `safePrUrl`, `flagLabel`, `STATUS_LABELS` (`board.ts`); `blockedText` (`token-box.ts`); `answerText` (`question.ts`); `RunnerStep` (`types.ts`).
- Produces:
  - `lanes.ts`:
    - `export const LANE_WEIGHT: Record<Status, number> = { backlog: 1, queued: 1, working: 2.1, needs_you: 3.4, in_review: 1.9, blocked: 1, done: 1 }` (from `A1.dc.html`).
    - `export function laneWeights(counts: Record<Status, number>): Record<Status, number>` — `LANE_WEIGHT`, except when `counts.needs_you === 0`: `needs_you: 1` and `working: 2.1 + 2.4` (the room goes to working). Depends only on whether needs you is empty.
    - `export type Tone = 'needs' | 'work' | 'review' | 'done' | 'fail' | 'faint' | 'text'`
    - `export const LANE_TONE: Record<Status, Tone>` — backlog `text`, queued `text`, working `work`, needs_you `needs`, in_review `review`, blocked `fail`, done `done` (lane header colour and the card's left `▌` bar).
    - `export function prNumber(url?: string): number | null` — from `/pull/<n>` of a `safePrUrl`.
    - `export interface CardState { glyph: string; text: string; tone: Tone; spin: boolean }`
    - `export function cardState(t: Ticket, entry: RunnerStep | null): CardState` — the TUI's `state_line` (`src/tui/view/board.rs`) on web data: needs_you `◉` first line of `question.text` or `needs you`, `needs`; blocked `✕` first line of `blockedText(t.history)` (prefixed `🔑 token ` when `blocked_kind === 'github_token'`), `fail`; working with `entry?.waiting_until` or `entry?.waiting` → `◌` that text, `faint`; working with an entry → `spin: true`, `${step} ${index}/${total}`, `text`; working without entry → `●` `working`, `work`; queued with `entry?.waiting` → `◌` it, `faint`; queued → `◌` `any free computer`, `faint`; in_review `◆` `PR #n` or `in review`, `review`; backlog `·` `backlog`, `faint`; done `✓` `done`, `done`.
    - `export function cardMeta(t: Ticket): string` — `[id, ...tags as '#tag', PR #n unless in_review].join(' ')`.
  - `Card.svelte` props: `ticket`, `problems`, `context`, `selected`, `step` (full-size current-step line, as today), `entry: RunnerStep | null` (new), `dragging`, `onselect`, `ondragbegin`, `ondragfinish`. The ask box, `send` and its state move out to `Ask.svelte`. Drag start code is unchanged.
  - `Ask.svelte` props: `ticket: Ticket`. Holds the moved `typed/sending/error/send` logic unchanged; renders only when `ticket.status === 'needs_you' && ticket.question` (restyled in Task 7).
  - Card sizes by `@container` on the lane (`container-type: inline-size`), CSS from `A1.dc.html` (`.c-title`, `.c-state`, `.c-meta`, the two `@container` rules): under 120 px title only (two lines, ellipsis, `overflow-wrap: normal; word-break: normal; hyphens: none` so lines break at spaces only); 120–209 px title (one line) + state line; 210 px and up title (two lines) + state line + `cardMeta` + the step line + problem flag + context badge + PR link. Card frame `1px solid var(--frame)`, radius 4 px, left `3px` bar in the lane tone; hover and `selected` frame `--focus` with `cursor: pointer`, nothing moves; selected title bright bold; `dragging` opacity 0.35.
  - `Board.svelte`: lanes are a flex row, each lane `flex: {weight} 1 0; min-width: 9ch` with weights from `laneWeights(counts of groups)`; header `{label lower-cased} {count}` (label bold in its tone, count faint), no uppercase; no column backgrounds; drop marks: `ok` lane gets a dashed `--done` outline, `no` lane a dashed `--fail` outline, refusal text in `--fail`; banners (runner, broken files) framed in `--needs` / `--fail`. Board passes `entry={runner?.tickets?.find(x => x.id === ticket.id) ?? null}`.

- [ ] **Step 1: Write the failing tests** in `lanes.test.ts`:
  - `laneWeights` with needs_you 1 → equals `LANE_WEIGHT`; with needs_you 5 → equal to the needs_you 1 result (`toEqual`); with needs_you 0 → `needs_you: 1`, `working: 4.5` (`toBeCloseTo`), others unchanged; changing backlog from 0 to 9 changes nothing.
  - `cardState`: needs_you with question `'Keep logs?\nmore'` → `{glyph:'◉',text:'Keep logs?',tone:'needs',spin:false}`; needs_you without question → text `'needs you'`; working with entry `{step:'agent',index:3,total:8,…}` → `{text:'agent 3/8',spin:true}`; working, entry with `waiting: 'waiting for a computer'` → glyph `◌`, tone `faint`; working, no entry → `{glyph:'●',text:'working',tone:'work'}`; queued, no entry → text `'any free computer'`; in_review with `pr_url` `https://github.com/o/r/pull/42` → `'PR #42'`; in_review with `pr_url: 'javascript:x'` → `'in review'`; blocked with `blocked_kind: 'github_token'` → text starts with `'🔑 token '`; backlog → `{glyph:'·',text:'backlog',tone:'faint'}`; done → `{glyph:'✓',tone:'done'}`.
  - `cardMeta`: `{id:'kestrel/T-0004', tags:['compliance','backend'], status:'needs_you'}` → `'kestrel/T-0004 #compliance #backend'`; with PR 42 and status working → ends `' PR #42'`; in_review with PR → no `PR`; no tags → just the id.
- [ ] **Step 2: Run** `pnpm --dir web test -- lanes` — FAIL.
- [ ] **Step 3: Implement** `lanes.ts`, `Ask.svelte` (moved logic), `Card.svelte`, `Board.svelte`, and put `<Ask ticket={current} />` in `TicketDrawer.svelte` above `<Plan>`.
- [ ] **Step 4: Run** `pnpm --dir web test` — PASS; `pnpm --dir web check`; `pnpm --dir web build`.
- [ ] **Step 5: Commit** `feat(web): weighted lanes and three card sizes`.

### Task 6: Rail, usage, agents and terminal

**Files:**
- Modify: `web/src/lib/ProjectList.svelte`, `web/src/lib/Usage.svelte`, `web/src/lib/Agents.svelte`, `web/src/lib/Terminal.svelte` (xterm theme, ~line 63-70, and styles), `web/src/App.svelte` (wrap rail and agents in `Pane`, pass focus)

**Interfaces:**
- Consumes: `Pane`, `tileColor`, `tileLetter`, `projectMarks` (Task 1); `MARK_GLYPH`, `groupStarts` (`agents.ts`).
- Produces (props unchanged unless named):
  - Rail = `Pane` title `projects`, `focused={focus === 'projects'}`, right label `[` faint. `ProjectList` (vertical): an `all` row (`● all` when no filter), then one row per project: tile (`tileLetter`, bg `tileColor`), name (`--bright` bold when selected, row on `--sel`), marks from `projectMarks` coloured by tone, `removing` / problem text faint; the actions `⋯` button (`aria-label="actions for {name}"`) visible on row hover/focus-within (menu logic unchanged); then a `N new project` row (`<button>`, `kbd N`) calling a new prop `onnew: () => void` (App: `creatingProject = true`). Usage at the bottom of the rail pane.
  - `Usage.svelte`: title `claude usage` faint; rows `name ▮▮▮░░░ 24% now` as in `A1`: keep the `role="meter"` span, fill `--you` (amber/red levels use `--needs` / `--fail`), track a dotted `--faint-line` pattern 120 px wide; `today $0.00` bright + the spark in `--you`.
  - Agents = `Pane` title `agents`, `focused={focus === 'agents'}`, right label `=` faint; inside a grid `230px minmax(0,1fr)` (from `.agents` in `A1.dc.html`): list on the left (`this Mac › {project}` group heads faint via `groupStarts`, rows `glyph id title` one line + `step` faint second line, selected row `--sel` + bright), session on the right. The `Leave ctrl-]` button keeps its handler, restyled as a framed small button. Placeholder text faint.
  - `Terminal.svelte` xterm options: `fontFamily` = the `--mono` stack, `fontSize: 12`, theme `{ background: '#161616', foreground: '#a8a8a8', cursor: '#f2f4f8', selectionBackground: '#262626' }` read from the CSS variables as it does today for `--bg`. Session input line (if any) framed in `--faint-line` per `A1`.

- [ ] **Step 1: Implement** the four components and App wiring. (No new logic: marks, tiles and groups come from tested functions.)
- [ ] **Step 2: Run** `pnpm --dir web test` — PASS (`agents.test.ts`, `usage.test.ts`, `projects.test.ts` unchanged); `pnpm --dir web check`; `pnpm --dir web build`.
- [ ] **Step 3: Commit** `feat(web): TUI rail, usage meters and agents pane`.

### Task 7: Details pane (B4), docked, toggled with `]`

**Files:**
- Modify: `web/src/lib/TicketDrawer.svelte` (markup 353-507 and `<style>`), `web/src/lib/Ask.svelte` (look + number keys), `web/src/lib/Plan.svelte`, `web/src/lib/Live.svelte` (styles), `web/src/App.svelte` (grid column 3, `--detw`, `]`), `web/src/lib/keymap.ts` (+`Hide` action and binding, `KEY_HELP` row), `web/src/lib/board-nav.ts`, `web/src/lib/board-nav.test.ts`, `web/src/lib/keymap.test.ts`, `docs/parity.json` (`Hide` row only)

**Interfaces:**
- Consumes: `Pane`, `Picker`, `Cycle` (Tasks 1-3); `Ask` (Task 5); `confirmDiscard` (`board.ts`).
- Produces:
  - `keymap.ts`: `ActionName` gains `'Hide'`; `BINDINGS` gains `{ key: ']', action: { name: 'Hide', dir: 'right' } }` (all parts); `KEY_HELP` gains `{ label: ']', keys: [']'], text: 'show / hide the details pane' }`.
  - `docs/parity.json` `Hide` row: `"web": "key", "keys": ["]"]`, `why` removed or reworded to `"] shows / hides the details pane; [ has no web counterpart"`.
  - `board-nav.ts`: `export function toggleDetails(selectedId: string | null, cursorId: string | null): string | null` — open (non-null) → `null`; closed → `cursorId` (null when there is no cursor).
  - App `perform` case `'Hide'`: when closing, `if (confirmDiscard(drawerDirty)) selectedId = null`; when opening, `select(id)` with `toggleDetails`' result. `esc` keeps closing through the drawer's existing `requestClose`.
  - Docking: the drawer is no longer `position: fixed`; App renders it in grid column 3, rows 1-2, and sets `--detw: 340px` while `selected?.kind === 'ok'`, `0` otherwise (the board then takes the full width and lanes reflow through their container queries). The `.part` wrapper and `part('drawer')` click focus stay.
  - Content order (B4): header row `{id}` bright bold + `● {status}` in the lane tone + `close esc` framed button (`aria-label="close details"`); title in `.sans` `--bright` 16 px; `<Ask>`; flagged / error / token box notices; `ticket` pane (title input `.sans`, project `Picker`, priority `Cycle segmented`, status `Picker` + blocked note + `set status`, tags input, queue/unqueue); `description` pane (`.sans` textarea + `save` / `revert`, which save all ticket fields as today); `plan` pane (`Plan.svelte`, right label `built-in`/playbook name); `attachments`, `comment`, `pull request`, `session` (`Live`) panes; `history` pane (`HH:MM actor text`, actor bright, text faint, one line each with ellipsis, `title` holding the full text). Each pane is a `Pane`; field rows are a `110px minmax(0,1fr)` grid with faint labels (from `.det` rules in `B4.dc.html`).
  - `Ask.svelte` look (B4): `Pane` title `the agent asks`, `tone="needs"`; faint `step {step} · {age} ago` (`age()` from `usage.ts` on `asked_at`); question `.sans` bright; choice buttons `1 90 days`, `2 1 year` (number faint, framed, hover/focus frame `--needs`); `.sans` textarea placeholder `Or write your own answer…`; footer hint `press 1 or 2, or type` (built from the choice count: `press 1, 2 or 3, or type` etc.; single choice `press 1, or type`; none: `type an answer`) and a `send ⏎` button framed in `--needs`. A keydown on the ask box root (not from the textarea) with key `1`-`9` within the choice count calls `send(choice)` and consumes the key.
  - Add `export function askHint(n: number): string` to `question.ts`.

- [ ] **Step 1: Write the failing tests**:
  - `board-nav.test.ts`: `toggleDetails('a/T-1','a/T-2')` → `null`; `toggleDetails(null,'a/T-2')` → `'a/T-2'`; `toggleDetails(null,null)` → `null`.
  - `keymap.test.ts`: `keyAction({key:']'}, ctx with focus 'board')` → `{name:'Hide',dir:'right'}`; with `typing: true` → `null`; with `overlay: true` → `null`.
  - `question.test.ts`: `askHint(0)` → `'type an answer'`; `askHint(1)` → `'press 1, or type'`; `askHint(2)` → `'press 1 or 2, or type'`; `askHint(3)` → `'press 1, 2 or 3, or type'`.
  - `parity.test.ts` stays as is and must pass with the new binding and the edited `Hide` row.
- [ ] **Step 2: Run** `pnpm --dir web test -- board-nav keymap question parity` — FAIL (the parity test fails until `docs/parity.json` is edited).
- [ ] **Step 3: Implement** the binding, `parity.json` row, `toggleDetails`, `askHint`, the App wiring and docking, and the B4 restyle of `TicketDrawer`, `Ask`, `Plan`, `Live`.
- [ ] **Step 4: Run** `pnpm --dir web test` — PASS; `pnpm --dir web check`; `pnpm --dir web build`.
- [ ] **Step 5: Commit** `feat(web): docked details pane in the B4 layout, toggled with ]`.

### Task 8: Forms and overlays

**Files:**
- Modify: `web/src/lib/NewTicket.svelte`, `NewProject.svelte`, `RemoveProject.svelte`, `PlaybookEditor.svelte`, `TokenBox.svelte`, `KeysOverlay.svelte`, `JumpBox.svelte`, `Toasts.svelte` (markup and styles only), `web/src/App.svelte` (token panel, backdrop styles), `web/src/app.css` (remove the Task 1 aliases)

**Interfaces:**
- Consumes: `Pane`, `Picker`, `Cycle`, `Toggle`.
- Produces (no prop or logic changes):
  - New ticket = the TUI dialog in `A2` (values in `A2.dc.html`): a `Pane` titled `new ticket` with right label `esc`, 640 px wide, centred, over a scrim `rgba(10,10,10,.62)`; rows `label | field` in a `110px minmax(0,1fr)` grid; the row holding focus shows `>` before its label in `--you` and its label bright (`:focus-within`); title and description inputs `.sans`; text inputs framed `1px solid var(--frame)`, radius 3 px, focus frame `--focus`; footer `tab next field · enter saves · esc cancels` (kbd bright) and two real buttons: `cancel esc` (framed `--frame`) and `create ⌘⏎` (framed `--you`, text `--you`; hover bg `--sel`; disabled faint); both with visible focus.
  - Every other form and overlay listed gets the same `Pane` frame, field style, scrim and button style: `NewProject`, `RemoveProject`, `PlaybookEditor` (editor textarea mono), `TokenBox`, the App token panel, `KeysOverlay` (key column bright bold, text faint), `JumpBox` (input on top, results styled like picker rows, active row `--sel` + `--you` bar), `Toasts` (framed, bottom-right above the status line, tone frame by kind: needs `--needs`, blocked `--fail`, in review `--review`).
  - `app.css`: delete the `--border --muted --accent --add --del --column --card --you(old)` aliases; every remaining `var(--…)` in `web/src` names a Task 1 token. Hard-coded light-theme colours left in components (`#b42318`, `#d92d20`, `#f79009`, `#2e90fa`, `#7a5af8`, `#98a2b3`, `#fff`, `rgba(217,45,32,…)`) are replaced by tokens.

- [ ] **Step 1: Implement** the restyles and remove the aliases.
- [ ] **Step 2: Verify no stale tokens**: `grep -rnoE "var\(--(border|muted|accent|add|del|column|card)\)" web/src` — no output; `grep -rnE "#(b42318|d92d20|f79009|2e90fa|7a5af8|98a2b3|fff)\b" web/src --include=*.svelte` — no output.
- [ ] **Step 3: Run** `pnpm --dir web test` — PASS; `pnpm --dir web check`; `pnpm --dir web build`.
- [ ] **Step 4: Commit** `feat(web): forms and overlays in the TUI frame style`.

### Task 9: The 900 px layout

**Files:**
- Modify: `web/src/App.svelte` (`<style>` media rules, an `agentsOpen` state), `web/src/lib/ProjectList.svelte`, `web/src/lib/Usage.svelte`, `web/src/lib/Agents.svelte` (a `compact` prop), `web/src/lib/TicketDrawer.svelte` (overlay styles)

**Interfaces:**
- Consumes: everything above.
- Produces (values from `A3.dc.html`), under `@media (width < 1200px)`:
  - Grid columns `44px minmax(0,1fr)`; the rail folds to project tiles: `ProjectList` and `Usage` get a `compact` prop (App passes `compact={narrow}` where `narrow` comes from a `matchMedia('(width < 1200px)')` listener in App). Compact rail: `●` for all, then tile + mark count (`●1` under the tile, tone colour, 10 px), each a `<button aria-label="{name}, {marks as text}">`; `aria-pressed` for the selected one; usage as vertical text `24% · $0.00` at the bottom (`writing-mode: vertical-rl; transform: rotate(180deg)`).
  - Details opens over the board: `position: fixed`, right-docked, width `min(340px, 100vw)`, top 10 px to bottom 22 px, `z-index: 10`, bg `--bg`, with the scrim behind it only over the board; `--detw` stays `0`.
  - Agents fold to a one-line strip: `Agents` with `compact` renders a `Pane` `agents {n}` holding one row of `glyph id step` per agent (each a `<button>` that calls `onselect`) and the right label `= expand` as a `<button>` that toggles App's `agentsOpen`; open = the full Task 6 pane (grid row 2 grows to `300px`; strip height `44px`).
  - All 7 lane headers readable in full at 900 px with details closed (lane `min-width: 9ch` from Task 5; check `in review 1` and `needs you 1` fit).
  - Below 700 px the board may scroll sideways (`overflow-x: auto` on the lanes row); no other rule.

- [ ] **Step 1: Implement** the media rules, `compact` props and `agentsOpen`.
- [ ] **Step 2: Run** `pnpm --dir web test` — PASS; `pnpm --dir web check`; `pnpm --dir web build`.
- [ ] **Step 3: Commit** `feat(web): 900 px layout with folded rail and agents`.

### Task 10: Full gate and visual check

**Files:** none in the repo (scratch only), unless the check finds a defect: then fix it in the component the defect lives in, with its own commit.

- [ ] **Step 1: Full gate.** `gtimeout -k 5 1200 just check` — passes.
- [ ] **Step 2: Build to a scratch dir.** `S=<scratchpad>/redesign-check; mkdir -p $S; pnpm --dir web build --outDir "$S/dist" --emptyOutDir` and `gtimeout -k 5 900 cargo build` — both succeed.
- [ ] **Step 3: Throwaway server with made-up data.**
  - `H=$S/home; T=$S/tickets; mkdir -p $H/projects $T`; pick a free port: `PORT=$(python3 -c 'import socket;s=socket.socket();s.bind(("127.0.0.1",0));print(s.getsockname()[1])')`.
  - `$H/config.toml`: `tickets_dir = "$T"`, `port = $PORT`, `web_dir = "$S/dist"` (absolute paths).
  - Projects `kestrel`, `bob`, `larkspur` as `$H/projects/<name>.toml` (fields `context`, `repo_url = "https://github.com/example-org/<name>"`, `created_at`; see `ProjectFile` in `src/projects.rs` and `add_project` in `src/setup.rs` tests).
  - Tickets as `$T/<project>/T-000N.md` (`+++` TOML front matter, see `src/ticket.rs` and `write_ticket` in `tests/playbook_show.rs`): the A1 set (4 backlog, 1 queued, 2 working, 1 needs you with a 2-choice question, 1 in review with `pr_url` `…/pull/42`, 1 blocked, 1 done), plus one backlog ticket whose title is a single 60-character word and one with no title (Review Focus 4 and 5).
  - Start: `MILLHOUSE_HOME=$H gtimeout -k 5 300 target/debug/millhouse serve > $S/serve.log 2>&1 &` (hard limit 300 s). Token: `$H/token`. URL `http://127.0.0.1:$PORT/#token=<token>`. Wait for the port with a bounded loop (`for i in $(seq 1 30); do curl -sf …/api/tickets -H "Authorization: Bearer <token>" && break; sleep 1; done`).
- [ ] **Step 4: Screenshots** with headless Chrome (`"/Applications/Google Chrome.app/Contents/MacOS/Google Chrome" --headless=new --disable-gpu --hide-scrollbars --virtual-time-budget=5000 --window-size=W,900 --screenshot=$S/shot-W.png "<url>"`, each wrapped in `gtimeout -k 5 60`) at `W=1440` and `W=900`. A deep link that opens details is not needed; the closed-details board is what A1 minus details and A3 show.
- [ ] **Step 5: Compare** `shot-1440.png` with `A1.png` and `shot-900.png` with `A3.png` (Read both images): framed panes with inset titles, TUI palette, all 7 lanes visible with no horizontal scrollbar, needs-you lane widest, title-only cards in backlog/queued, state lines in working/in review, the full card in needs you, the status line with counts and hints, folded rail and agents strip at 900. The long one-word title is clipped with an ellipsis and does not widen its lane. List every visible difference that is not explained by data; fix real defects (own commit each, rerun Steps 2-5).
- [ ] **Step 6: Clean up.** Copy the two screenshots to the scratchpad root, then kill the server (`kill %1` or by PID; confirm with `ps -axo pid,command | grep "millhouse serve" | grep -v grep` → no output), remove `$S`, and run `ps -axo pid,etime,command | grep -E 'sleep|until |while |tail -f|watch ' | grep -v grep` plus `jobs` — nothing left from this task.
- [ ] **Step 7: Report** the screenshot paths, the differences found and the fix commits.
