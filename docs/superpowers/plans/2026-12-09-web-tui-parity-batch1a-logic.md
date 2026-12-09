# Web and terminal app parity, batch 1a (logic, key map, parity list) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Build every logic module the web page needs for batch 1 (card moves, next ticket that needs you, toasts and notifications, usage meters, plan and budget, agents view rows, jump box, key map, project actions, card cursor), the API client for the routes it reaches, and the parity list with its Rust and Vitest tests, all without any Svelte change.

**Architecture:** Each terminal app rule is ported to a pure TypeScript module in `web/src/lib/` with a Vitest file next to it, using the same cases as the Rust tests where they exist. The key map is a data table (`BINDINGS`) plus a pure `keyAction`, so the parity test can compare it with `docs/parity.json`. Plan 1b (`2026-12-09-web-tui-parity-batch1b-ui.md`) wires these modules into Svelte after the owner picks the looks.

**Tech Stack:** TypeScript, Vitest 5, Svelte 5 (only types here), Rust (one test in `src/tui/input/tests.rs`), `serde_json`.

**Spec:** `docs/superpowers/specs/2026-12-09-web-tui-parity-design.md` (with the audit `docs/web-vs-tui.md`). Plan 1b continues this plan.

## Global Constraints

- Work on `main`, commit after each task, conventional commit messages, never push. `git add` only the files the task names.
- Targeted tests only: each task runs its own Vitest file (`pnpm --dir web exec vitest run src/lib/<file>.test.ts`) or its own Rust filter (`cargo test --lib <filter>`). No `just check`, no full `cargo test`, no full `pnpm test` in this plan; plan 1b ends with the one `just check`.
- Logic lives in `web/src/lib/*.ts` with a `*.test.ts` next to it; no Svelte file changes in this plan. No new npm or Rust dependency.
- The terminal app is the reference: same rules, same texts. Every text quoted in this plan is copied from the Rust source named next to it and must be used byte for byte (including `…`, `·`, `→`, `–`).
- The page reaches data only through `web/src/lib/api.ts` (routes under `/api`, bearer token, JSON).
- Single-letter keys never act while focus is in `input`, `textarea`, `select`, a `contenteditable` element or the xterm terminal, nor while a dialog is open; `Tab`, `Ctrl-C`, `Cmd-L`, `Cmd-W`, `Cmd-T` stay the browser's.
- `Ctrl-h/j/k/l` are bound only on macOS (`navigator.userAgentData?.platform`, else `navigator.platform`). `Cmd-K` and `:` open the jump box everywhere, `Ctrl-K` too off macOS. Leaving the session pane is `Ctrl-]` matched on `event.code === "BracketRight"`.
- The single-letter keys setting (WCAG 2.1.4) is kept in `localStorage`, on by default; every storage access is wrapped in try/catch.
- Not bound on the web page: `q`, `S`, `Ctrl-C`, `[`, `-`, `]`, `=`, `z`, `M` (batch 2), `t` as the sandbox shell (batch 2).

## Review Focus

1. **Typing in a text field.** A user typing `j`, `n`, `?` or `:` in the drawer's inputs, the card's answer box, the jump box or the xterm pane expects text, never a shortcut. Pinned in Task 9 (`isTextTarget` and the `typing` cases).
2. **Toasts after a reconnect or at first load.** The first ticket list and a failed load give no ticket toast; the owner's own clicks in the drawer (status select, queue, answer) give none for 5 s. Pinned in Task 4 (`unownedChanges` with `touched`) and Task 1 (api calls `touch`).
3. **Removing the project the board is filtered on.** The filter moves to the next project, else the previous, else "All", as the terminal app's `finish_remove`. Pinned in Task 10 (`afterRemoval`).
4. **A drop on the card's own column or on a column that refuses it.** Nothing is sent; a refused move shows the terminal app's reason text. Pinned in Task 2 (`dropTarget`, `stepTarget` errors).
5. **Keys that must survive the single-letter setting and keyboard layouts.** With single-letter keys off, `Enter`, arrows, `Escape`, `Cmd-K` and `Ctrl-]` still work; `Ctrl-]` is matched on `code`, so a layout that types `]` with AltGr still leaves the pane. Pinned in Task 9.

---

## File map

| File | Responsibility |
|---|---|
| `web/src/lib/types.ts` (modify) | New response shapes: plan, usage, cost, removal, playbook, sandbox sync; extra runner and project fields |
| `web/src/lib/own.ts` (create) | When the owner's own action last touched a ticket (for toasts) |
| `web/src/lib/api.ts` (modify) | Client functions for the batch 1 routes; mutating ticket calls `touch` |
| `web/src/lib/moves.ts` | Port of `src/tui/actions/moves.rs` plus the call sequence of `run_move` |
| `web/src/lib/needs-you.ts` | Port of `App::asking` / `next_needs_you` (`src/tui/state.rs`) |
| `web/src/lib/toasts.ts` | Port of `src/tui/toasts.rs` and `src/tui/notify.rs` rules; flash life |
| `web/src/lib/usage.ts` | Port of `src/tui/view/usage.rs` and the meter helpers of `src/tui/theme.rs` |
| `web/src/lib/plan.ts` | Plan rows and the budget bar (`src/tui/view/details.rs:177`) |
| `web/src/lib/agents.ts` | Port of `agent_rows`, `select_agent`, `next_tab`, `kept_session` |
| `web/src/lib/board-nav.ts` | Card cursor: port of `step_card`, `step_lane`, `step_project`, `keyed_ticket`, `focus_part` |
| `web/src/lib/jump.ts` | Port of the jump box (`src/tui/forms.rs` `commands` / `results`) and search |
| `web/src/lib/keymap.ts` | Key table, `keyAction`, help rows, text-target and platform checks |
| `web/src/lib/settings.ts` | The single-letter keys setting in `localStorage` |
| `web/src/lib/project-actions.ts` | Remove box, removal progress, refresh summary, playbook texts, `clean` |
| `web/src/lib/token-box.ts` (modify) | `projectWhy` with the token age line; `tokenForProject` / `tokenForTicket` |
| `docs/parity.json` | Every terminal app `Action` with its web status, web-only keys, ported rules |
| `src/tui/input/tests.rs` (modify) | Rust parity test |
| `web/src/lib/parity.test.ts` | Vitest parity test |

---

### Task 1: Types, own-change tracking and the API client

**Files:**
- Modify: `web/src/lib/types.ts`, `web/src/lib/api.ts`
- Create: `web/src/lib/own.ts`, `web/src/lib/api.test.ts`

**Interfaces:**
- Produces (types.ts), shapes read from `src/http.rs`, `src/usage.rs`, `src/playbooks.rs`, `src/projects.rs`, `src/projects/removal.rs`, `src/runner_state.rs`:
  - `RunnerStep` gains `claude?: boolean; held?: boolean; waiting?: string | null`.
  - `Chat` gains `session_id?: string` (left out when no session is kept).
  - `RemovalStepName = 'stop_runs' | 'sandbox' | 'secret' | 'files'`; `ProjectEntry` gains `removing?: { step: RemovalStepName; error?: string; started_at: string }`.
  - `UsageWindow { name: string; utilization: number; resets?: string }`; `UsageReading { windows: UsageWindow[]; read_at: string }` (`GET /api/usage` answers `{}` when there is none, typed `Partial<UsageReading>`).
  - `CostToday { total_usd: number; hours: number[] }`.
  - `PlanStep { name: string; kind: 'run' | 'instruction' | 'skill' }`; `TicketPlan { files: string[]; steps: PlanStep[]; run_max_usd: number | null; attempts: number }`.
  - `RemovalPreview { project: string; context: Context; tickets: number; running: number; sandbox: string; confirm_code: string; repo_url?: string; deletes: string[]; keeps: string[]; unfinished?: string }`; `Removed { project: string; done: string[] }`.
  - `SandboxSync { sandbox: string; context: string; message: string }`.
  - `PlaybookView { exists: boolean; text: string; steps: string | null; error: string | null }`.
- Produces (own.ts): `touched: Map<string, number>`; `touch(id: string, now = Date.now()): void` (also drops entries older than 60 000 ms, as `note_changes` does).
- Produces (api.ts):
  - `getPlan(id) => json<TicketPlan>(`${base(id)}/plan`)`
  - `getUsage() => json<Partial<UsageReading>>('/api/usage')`
  - `getCostToday() => json<CostToday>('/api/cost/today')`
  - `removalPreview(name) => json<RemovalPreview>(`/api/projects/${enc(name)}/removal`)`
  - `removeProject(name, code) =>` `DELETE /api/projects/{name}` with JSON body `{ confirm: name, code }`, returns `Removed`
  - `refreshAgentSetup(name) => post<SandboxSync[]>(`/api/projects/${enc(name)}/agent-setup`)`
  - `getPlaybook(name) => json<PlaybookView>(...)`; `putPlaybook(name, text) =>` `PUT` with `{ text }`, returns `PlaybookView`
  - `paneImage(id, image: ImageIn) => post<{ path: string }>(`${base(id)}/pane-image`, { image })`
  - `setStatus`, `queue`, `unqueue`, `answerTicket`, `handBack`, `setAskBefore` call `touch(id)` before the request.

- [ ] **Step 1: Write the failing test** `web/src/lib/api.test.ts`. Stub `fetch` with `vi.stubGlobal` returning `new Response(JSON.stringify(x))` and stub the token (`vi.mock('./token', () => ({ getToken: () => 'tok' }))`). Tests:
  - `it('removeProject sends DELETE with confirm and code')`: `await removeProject('bob', '3f9c')`; expect the call's URL `'/api/projects/bob'`, `method: 'DELETE'`, `JSON.parse(body)` equal `{ confirm: 'bob', code: '3f9c' }`, `Content-Type: application/json`, `Authorization: Bearer tok`.
  - `it('putPlaybook sends PUT with text')`: URL `'/api/projects/a%20b/playbook'` for name `'a b'`, method `PUT`, body `{ text: 'x' }`.
  - `it('paneImage posts the image under image')`: for id `'p/T-0001'` URL ends `'/pane-image'`, body `{ image: { name: 'a.png', media_type: 'image/png', data: 'AA==' } }`.
  - `it('GET routes')`: `getPlan('p/T-0001')`, `getUsage()`, `getCostToday()`, `removalPreview('bob')`, `getPlaybook('bob')` hit `${ticketPath('p/T-0001')}/plan`, `'/api/usage'`, `'/api/cost/today'`, `'/api/projects/bob/removal'`, `'/api/projects/bob/playbook'`; `refreshAgentSetup('bob')` is a `POST` to `'/api/projects/bob/agent-setup'`.
  - `it('ticket changes touch the ticket')`: after `await queue('p/T-0001')`, `touched.get('p/T-0001')` is a number; same for `setStatus`, `unqueue`, `answerTicket`, `handBack`, `setAskBefore`.
  - `it('touch forgets entries older than a minute')`: `touch('a', 0); touch('b', 60_001)`; `touched.has('a')` is false.

- [ ] **Step 2: Run it to make sure it fails**
  Run: `pnpm --dir web exec vitest run src/lib/api.test.ts`
  Expected: FAIL (`removeProject` is not exported).

- [ ] **Step 3: Implement** the types, `own.ts` and the api functions above. `removeProject` and `putPlaybook` go through the existing `json<T>()` with `method` and a JSON body and header, like `patchTicket`.

- [ ] **Step 4: Run the test**
  Run: `pnpm --dir web exec vitest run src/lib/api.test.ts src/lib/token-box.test.ts`
  Expected: PASS (token-box's api mock still works).

- [ ] **Step 5: Commit**
  ```bash
  git add web/src/lib/types.ts web/src/lib/api.ts web/src/lib/own.ts web/src/lib/api.test.ts
  git commit -m "feat(web): api client and types for the batch 1 routes"
  ```

---

### Task 2: Card moves (port of `moves.rs`)

**Files:**
- Create: `web/src/lib/moves.ts`, `web/src/lib/moves.test.ts`

**Interfaces:**
- Consumes: `Status` (types.ts), `STATUSES` (board.ts).
- Produces:
  - `type Side = 'left' | 'right'`
  - `TUI_LANE: Record<Status, number>` = `{ needs_you: 0, blocked: 0, working: 1, queued: 2, in_review: 3, backlog: 4, done: 5 }` (Rust `lane_of`).
  - `WEB_LANE: Record<Status, number>`: the index of each status in `STATUSES` (the web board's column order).
  - `fixedReason(s: Status): string | null`
  - `targets(from: Status, hasPr: boolean): Status[]`
  - `stepTarget(from: Status, side: Side, hasPr: boolean, lane: Record<Status, number> = WEB_LANE): { ok: Status } | { err: string }`
  - `dropTarget(from: Status, onto: Status, hasPr: boolean): Status | null`
  - `type MoveCall = { kind: 'queue' } | { kind: 'unqueue' } | { kind: 'status'; status: Status }`
  - `moveCalls(from: Status, to: Status): MoveCall[]` (Rust `run_move`, `src/tui/actions.rs:1210`)
  - `queueCheck(t: Ticket): { ok: true } | { err: string }` and `unqueueCheck(t: Ticket): { ok: true } | { err: string }` (the `Q` / `u` guards of `actions.rs:933-957`).

Exact texts (from `src/tui/actions/moves.rs` and `src/tui/actions.rs`):
- working: `working belongs to the runner; it cannot be moved`
- needs you: `answer the question first; a ticket that needs you cannot be moved`
- no lane that way: `nowhere to move it that way`
- `Q` on a queued ticket: `already queued`; `Q` elsewhere not allowed: `fixedReason` else `it cannot be queued from here`
- `u` on a non-queued ticket: `fixedReason` else `not queued`

Decision (the spec leaves the web lane order open): the web board has one column per status in `STATUSES` order, so `H`/`L` use `WEB_LANE` ("the nearest offered column on that side", as on screen). The same function with `TUI_LANE` gives the terminal app's results, which the tests pin.

- [ ] **Step 1: Write the failing tests**
  - `it('matches the Rust table with the terminal app lanes')` (Rust `table`), with `T = TUI_LANE`: `stepTarget('blocked','right',false,T)` → `{ok:'queued'}`; `('blocked','left')` → has `err`; `('in_review','right')` → `{ok:'backlog'}`; `('backlog','left')` → `{ok:'queued'}`; `('done','left')` → `{ok:'backlog'}`; `('queued','right')` → `{ok:'backlog'}`; `('working','right')` → `err` containing `'runner'`. `dropTarget('blocked','backlog',false)` → `'backlog'`; `('blocked','done')` → null; `('working','done')` → null; `('done','in_review',false)` → null.
  - `it('a ticket with a PR goes back to review')` (Rust `a_ticket_with_a_pr_goes_back_to_review`): `stepTarget('backlog','left',true,T)` → `{ok:'in_review'}`; `dropTarget('done','in_review',true)` → `'in_review'`; `dropTarget('backlog','in_review',true)` → `'in_review'`; `stepTarget('backlog','left',false,T)` → `{ok:'queued'}`; `dropTarget('backlog','in_review',false)` → null.
  - `it('steps along the web columns')`: default lane: `('blocked','left',false)` → `{ok:'queued'}`; `('blocked','right',false)` → `{err:'nowhere to move it that way'}`; `('in_review','left')` → `{ok:'backlog'}`; `('in_review','right')` → `{ok:'done'}`; `('backlog','right')` → `{ok:'queued'}`; `('queued','right')` → `{ok:'done'}`; `('done','left',false)` → `{ok:'queued'}`; `('done','left',true)` → `{ok:'in_review'}`; `('needs_you','left')` → `{err:'answer the question first; a ticket that needs you cannot be moved'}`.
  - `it('a drop on its own column moves nothing')`: `dropTarget('queued','queued',false)` → null.
  - `it('calls the routes run_move calls')`: `moveCalls('backlog','queued')` → `[{kind:'queue'}]`; `('queued','done')` → `[{kind:'unqueue'},{kind:'status',status:'done'}]`; `('queued','backlog')` → `[{kind:'unqueue'}]`; `('in_review','done')` → `[{kind:'status',status:'done'}]`.
  - `it('queue and unqueue guards')`: queued ticket → `queueCheck` err `'already queued'`; working → err `'working belongs to the runner; it cannot be moved'`; in review → err `'it cannot be queued from here'`; backlog → ok. `unqueueCheck`: queued → ok; backlog → err `'not queued'`; needs you → the needs-you text.

- [ ] **Step 2: Run** `pnpm --dir web exec vitest run src/lib/moves.test.ts` — Expected: FAIL (module missing).
- [ ] **Step 3: Implement** `moves.ts`. `stepTarget`: fixed reason first; then targets sorted by lane; left = the last with lane < here, right = the first with lane > here (exactly `step_target`).
- [ ] **Step 4: Run** the same command — Expected: PASS.
- [ ] **Step 5: Commit**
  ```bash
  git add web/src/lib/moves.ts web/src/lib/moves.test.ts
  git commit -m "feat(web): card move rules ported from the terminal app"
  ```

---

### Task 3: Next ticket that needs you

**Files:**
- Create: `web/src/lib/needs-you.ts`, `web/src/lib/needs-you.test.ts`

**Interfaces:**
- Produces: `asking(tickets: Ticket[]): Ticket[]` (status `needs_you` or `blocked`, ordered by `Date.parse(question?.asked_at ?? created_at)` then `id`); `nextNeedsYou(tickets: Ticket[], cursor: string | null): string | null` (after the cursor, cycling; the first when the cursor is not in the list); `NOTHING_NEEDS_YOU = 'nothing needs you'` (`src/tui/actions.rs:860`).

- [ ] **Step 1: Write the failing tests** with a helper `t(id, status, secs)` whose `created_at` is `2026-01-01T00:00:<secs padded>Z`.
  - `it('cycles oldest first')` (Rust `next_needs_you_cycles_oldest_first`): tickets `N2 needs_you 20`, `N1 needs_you 10`, `N3 needs_you 30`, `W working 1`: cursor null → `'N1'`; `'N1'` → `'N2'`; `'N3'` → `'N1'`; `'W'` → `'N1'`; empty list → null.
  - `it('finds a blocked ticket')` (Rust `next_needs_you_finds_a_blocked_ticket`): `B blocked 10`, `R in_review 5` → `'B'`.
  - `it('orders by the question time when there is one')`: `A needs_you 10` with `question.asked_at` at second 40, `B needs_you 30` → `asking` ids `['B','A']`.
- [ ] **Step 2: Run** `pnpm --dir web exec vitest run src/lib/needs-you.test.ts` — Expected: FAIL.
- [ ] **Step 3: Implement** `needs-you.ts`.
- [ ] **Step 4: Run** the same command — Expected: PASS.
- [ ] **Step 5: Commit**
  ```bash
  git add web/src/lib/needs-you.ts web/src/lib/needs-you.test.ts
  git commit -m "feat(web): next ticket that needs you, as the terminal app orders it"
  ```

---

### Task 4: Toast and notification rules

**Files:**
- Create: `web/src/lib/toasts.ts`, `web/src/lib/toasts.test.ts`

**Interfaces:**
- Consumes: `blockedText(history)` (token-box.ts), `touched` (own.ts, passed in).
- Produces:
  - `SHOW = 3`, `LIFE = 6000`, `OWN = 5000`, `WARN_DAYS = 7`, `FLASH_LIFE = 5000` (ms; `src/tui/toasts.rs`, flash `src/tui/state.rs` "under 5 seconds old").
  - `type ToastKind = 'needs_you' | 'blocked' | 'in_review' | 'done' | 'token_expiring' | 'removed'`
  - `type ToastTarget = { ticket: string } | { project: string }`
  - `interface Toast { kind: ToastKind; text: string; target: ToastTarget }`
  - `ticketChanges(old: Ticket[], next: Ticket[]): Toast[]`
  - `unownedChanges(old: Ticket[], next: Ticket[], touched: Map<string, number>, now: number): Toast[]`
  - `expiryPhrase(days: number): string`
  - `tokenWarnings(projects: ProjectEntry[], warned: Set<string>): Toast[]`
  - `removedToast(name: string): Toast` → `{ kind: 'removed', text: `removed ${name}`, target: { project: name } }`
  - `class ToastQueue { push(t: Toast, now: number): void; tick(now: number): void; shown(now: number): Toast[]; clear(): void; remove(i: number): void; isEmpty(): boolean }` (port of `Toasts`)
  - `shouldNotify(inFront: boolean, permission: NotificationPermission | 'unsupported'): boolean` (true only when not in front and permission is `'granted'`)
  - `announce(toasts: Toast[], inFront: boolean, permission: NotificationPermission | 'unsupported', post: (title: string, body: string) => void): void` (title `millhouse`, body the toast text; `src/tui/notify.rs`)

Exact texts (`src/tui/toasts.rs`): `<id> needs you: <title>`, `<id> blocked: <reason>`, `<id> in review: <title>`, `<id> done: <title>`, `GitHub token for <name> <expiryPhrase>`; `expiryPhrase`: `expired` (≤ 0), `expires in 1 day`, `expires in <d> days`. Title falls back to the id. The blocked reason is `blockedText(t.history)`, or `no reason given` when that is empty (Rust `blocked_text`).

Decision: "in front" on the web is `document.visibilityState === 'visible' && document.hasFocus()`; the caller passes it in. Notifications go out only after the owner granted permission through the control in plan 1b.

- [ ] **Step 1: Write the failing tests**, same cases as the Rust tests in `src/tui/toasts.rs` and `src/tui/notify.rs`, helper `tk(id, status)` with title `title <id>`:
  - `it('a ticket entering one of the four statuses gives a toast')`: old T-1..T-4 working; new T-1 needs_you, T-2 blocked with a history entry `{ actor: 'x', text: 'set status working → blocked: no disk' }`, T-3 in_review, T-4 done → texts `['T-1 needs you: title T-1','T-2 blocked: no disk','T-3 in review: title T-3','T-4 done: title T-4']`, kinds in that order, `target` of the first `{ ticket: 'T-1' }`.
  - `it('nothing for unchanged, new, removed or other statuses')`: the Rust case (T-1 unchanged, T-2 → queued, T-3 done → backlog, T-5 new, T-4 removed) → `[]`.
  - `it('five pushed show three newest first and the queue drains')`: push `T-n done: x` for n=1..5 at t0 → shown `['T-3 done: x','T-2 done: x','T-1 done: x']`; at t0+5000 still 3; `tick(t0+LIFE)` → `['T-5 done: x','T-4 done: x']`; at t0+LIFE+5000 still 2; `tick(t0+2*LIFE)` → shown empty and `isEmpty()`.
  - `it('clear and remove')`: Rust case → after `remove(0)` and `tick(t0)`: `['T-4 done: x','T-2 done: x','T-1 done: x']`; `clear()` empties; `remove(7)` does nothing.
  - `it('token warnings once per project')`: projects a (3 days), b (20), c (no days_left), d (no github_token), e (7) → `['GitHub token for a expires in 3 days','GitHub token for e expires in 7 days']`, kind `token_expiring`, target `{ project: 'a' }`; a second call with the same set → `[]`.
  - `it('the expiry text reads right for every count of days')`: days 5, 1, 0, -3 → `expires in 5 days`, `expires in 1 day`, `expired`, `expired`.
  - `it('own changes are skipped for five seconds')`: T-1 touched at `now`; at `now+4000` only T-2's toast; at `now+OWN` both.
  - `it('a blocked ticket with no history says no reason given')` → `'T-9 blocked: no reason given'`.
  - `it('notifies only when not in front and allowed')`: `shouldNotify(true,'granted')` false; `(false,'default')` false; `(false,'denied')` false; `(false,'unsupported')` false; `(false,'granted')` true. `announce([one, two], false, 'granted', post)` posts `[['millhouse','one'],['millhouse','two']]`; with `inFront` true posts nothing.
- [ ] **Step 2: Run** `pnpm --dir web exec vitest run src/lib/toasts.test.ts` — Expected: FAIL.
- [ ] **Step 3: Implement** `toasts.ts`. `ToastQueue` keeps `[toast, startedAt | null][]` exactly as Rust `Toasts` (start when shown, `LIFE` from then, at most `SHOW` started).
- [ ] **Step 4: Run** the same command — Expected: PASS.
- [ ] **Step 5: Commit**
  ```bash
  git add web/src/lib/toasts.ts web/src/lib/toasts.test.ts
  git commit -m "feat(web): toast and notification rules ported from the terminal app"
  ```

---

### Task 5: Usage meters and "$ today"

**Files:**
- Create: `web/src/lib/usage.ts`, `web/src/lib/usage.test.ts`

**Interfaces:**
- Produces:
  - `STALE_MS = 30 * 60 * 1000`; `SPARK = ['▁','▂','▃','▄','▅','▆','▇','█']`
  - `age(secs: number): string` (`now`, `<m>m ago`, `<h>h ago`, `<d>d ago`; `src/tui/theme.rs:174`)
  - `type Level = 'ok' | 'amber' | 'red'`; `meterLevel(used: number): Level` (amber from 0.8, red from 0.95)
  - `usd(v: number): string` → `$1.50`; `usdShort(v: number): string` → `$5` for whole dollars, else `usd`
  - `interface UsageRow { name: string; used: number; value: string; level: Level; age: string | null }`
  - `usageRows(r: Partial<UsageReading> | null, nowMs: number): UsageRow[] | null` (null: no reading, shown as `no reading yet`)
  - `NO_READING = 'no reading yet'`, `USAGE_TITLE = 'claude usage'`
  - `today(c: CostToday | null): { total: string; spark: string }` (`total` `–` and `spark` `''` when null)

Rules (`src/tui/view/usage.rs`): a reading older than 30 min, or without `read_at`, is expired: `value` `–` and `used` 0 for the meter; else `value` `${Math.round(used*100)}%`. `age` from `read_at`. Spark: one char per hour of `hours` (all 24 on the web), `SPARK[0]` when the max ≤ 0 or the hour ≤ 0, else `SPARK[min(7, round(h/max*7))]`.

Decision: the page fetches usage and cost on each `load()` (as the terminal app's `reload`) and every 60 s, since a reading changes without a ticket event (plan 1b).

- [ ] **Step 1: Write the failing tests**
  - `it('ages read like the terminal app')`: 0 → `now`, 59 → `now`, 60 → `1m ago`, 3599 → `59m ago`, 3600 → `1h ago`, 86400 → `1d ago`, -5 → `now`.
  - `it('meter levels')`: 0.79 → ok, 0.8 → amber, 0.95 → red.
  - `it('usd')`: `usd(1.5)` `$1.50`; `usdShort(5)` `$5`; `usdShort(2.5)` `$2.50`.
  - `it('rows of a fresh reading')`: windows `5h` 0.42 and `week` 0.9, `read_at` 2 min before now → `[{name:'5h',used:0.42,value:'42%',level:'ok',age:'2m ago'},{name:'week',used:0.9,value:'90%',level:'amber',age:'2m ago'}]`.
  - `it('a stale reading shows a dash')`: `read_at` 31 min ago → `value` `–`, `used` 0, `age` `31m ago`.
  - `it('no reading')`: `usageRows({}, now)` and `usageRows(null, now)` → null; empty `windows` → null.
  - `it('today')`: `today(null)` → `{total:'–',spark:''}`; hours `[0,1,2,4]` + 20 zeros, total 7 → total `$7.00`, spark starts `'▁▃▅█'` and has 24 chars.
- [ ] **Step 2: Run** `pnpm --dir web exec vitest run src/lib/usage.test.ts` — Expected: FAIL.
- [ ] **Step 3: Implement** `usage.ts`.
- [ ] **Step 4: Run** the same command — Expected: PASS.
- [ ] **Step 5: Commit**
  ```bash
  git add web/src/lib/usage.ts web/src/lib/usage.test.ts
  git commit -m "feat(web): usage meter and cost today maths ported from the terminal app"
  ```

---

### Task 6: Ticket plan and budget bar

**Files:**
- Create: `web/src/lib/plan.ts`, `web/src/lib/plan.test.ts`

**Interfaces:**
- Consumes: `usd`, `usdShort`, `meterLevel`, `Level` (usage.ts); `TicketPlan`, `RunnerStep`, `Status`.
- Produces:
  - `type StepState = 'done' | 'running' | 'not_started'`
  - `planRows(plan: TicketPlan, entry: RunnerStep | null, status: Status): { index: number; name: string; kind: PlanStep['kind']; state: StepState }[]` (index from 1; `done` for every step of a done ticket and for steps before the runner's `index`; `running` for the runner's `index`; else `not_started`)
  - `playbookLine(plan: TicketPlan | null): string` (`files` joined with `, `, or `–`)
  - `tryLine(entry: RunnerStep | null, plan: TicketPlan | null): string | null` → `${attempt} of ${attempts}` when both are known (`details.rs` `try`)
  - `budget(plan: TicketPlan | null, spent: number | null): { used: number; level: Level; text: string } | null` (null without `run_max_usd`; `used = max > 0 ? spent / max : 1`; `text` `${usd(spent)} / ${usdShort(max)}`; spent defaults to 0)
  - Labels from `details.rs`: `'playbook'`, `'try'`, `'budget'`.

- [ ] **Step 1: Write the failing tests**
  - `it('marks steps by the runner index')`: 4 steps, entry `index: 2` → states `['done','running','not_started','not_started']`; status `done`, entry null → all `done`; entry null, status `queued` → all `not_started`.
  - `it('playbook and try lines')`: files `['bob.toml']` → `'bob.toml'`; `[]` → `'–'`; entry attempt 2, plan attempts 3 → `'2 of 3'`; no entry → null.
  - `it('budget bar')`: max 5, spent 1.25 → `{used:0.25,level:'ok',text:'$1.25 / $5'}`; max 2.5, spent 2.4 → level `red`, text `'$2.40 / $2.50'`; max 0 → used 1; `run_max_usd` null → null; spent null → text `'$0.00 / $5'`.
- [ ] **Step 2: Run** `pnpm --dir web exec vitest run src/lib/plan.test.ts` — Expected: FAIL.
- [ ] **Step 3: Implement** `plan.ts`.
- [ ] **Step 4: Run** the same command — Expected: PASS.
- [ ] **Step 5: Commit**
  ```bash
  git add web/src/lib/plan.ts web/src/lib/plan.test.ts
  git commit -m "feat(web): ticket plan rows and budget bar"
  ```

---

### Task 7: Agents view rows

**Files:**
- Create: `web/src/lib/agents.ts`, `web/src/lib/agents.test.ts`

**Interfaces:**
- Produces:
  - `type AgentMark = 'needs_you' | 'working' | 'preparing' | 'idle'`; `MARK_GLYPH: Record<AgentMark, string>` = `{ working: '●', needs_you: '◆', preparing: '◌', idle: '○' }`
  - `keptSession(r: RunnerStatus | null, id: string): string | null` (`chat[id].session_id`, non-empty)
  - `interface AgentRow { project: string; ticket: string; title: string; mark: AgentMark; stepLine: string; hasSession: boolean; onClaudeStep: boolean }`
  - `agentRows(tickets: Ticket[], runner: RunnerStatus | null, projects: ProjectEntry[]): AgentRow[]`
  - `selectAgent(rows: AgentRow[], sel: string | null, dir: 1 | -1): string | null` (no wrap; none selected → first or last)
  - `nextTab(rows: AgentRow[], sel: string | null): string | null` (wraps; none → first)
  - `groupStarts(rows: AgentRow[]): Set<number>` (indexes where a project group starts, for the header line)

Rules (`src/tui/agents_view.rs` `agent_rows`): listed when needs_you with a session (`needs_you`), working with one (`working`), working without (`preparing`), in_review with one (`idle`); grouped by project in the project list's order, then projects only tickets name, in ticket order; inside a project ranked needs_you, working, preparing, idle; ties keep the ticket list's order. Step line: `in review` for idle; from the runner entry: a non-Claude step of a working ticket is its name, else `${step} ${index}/${total}` plus ` · try ${attempt}`; no entry: `preparing` for preparing, else `''`.

Decision: the web has no per-ticket live feed for every agent, so the shell step's `· <last output line>` is left out (name only) and the group header is the project name only (other computers are later).

- [ ] **Step 1: Write the failing tests**, same cases as `src/tui/agents_view.rs` tests:
  - `it('rows follow membership and order')`: the Rust case (R1 in_review, W1, P1 working, N1 needs_you, W2 working, B1 backlog, Q1 queued, D1 done, R2 in_review without session, X1 working in project q; runner entries `index 2, total 4, attempt 1`, claude for agent steps; sessions for R1, W1, N1, W2) → ids `['N1','W1','W2','P1','R1','X1']`; marks `needs_you, working, …, preparing (index 3), idle (index 4)`; row 3 `hasSession` false; row 0 title `'title N1'`, project `'p'`, `stepLine` `'agent 2/4 · try 1'`.
  - `it('in review says in review')`: R1 in_review with session, no entry → mark `idle`, stepLine `'in review'`.
  - `it('preparing ticket shows its prepare line')`: P1 working, entry step `prepare`, claude false, no session → mark `preparing`, stepLine `'prepare'`.
  - `it('select and tab')`: rows A,B,C: `selectAgent(rows,null,1)` `'A'`; `(rows,null,-1)` `'C'`; `(rows,'C',1)` `'C'`; `(rows,'A',-1)` `'A'`; `nextTab(rows,'C')` `'A'`; `nextTab([],null)` null.
  - `it('group starts')`: rows in projects p,p,q → `new Set([0,2])`.
- [ ] **Step 2: Run** `pnpm --dir web exec vitest run src/lib/agents.test.ts` — Expected: FAIL.
- [ ] **Step 3: Implement** `agents.ts`.
- [ ] **Step 4: Run** the same command — Expected: PASS.
- [ ] **Step 5: Commit**
  ```bash
  git add web/src/lib/agents.ts web/src/lib/agents.test.ts
  git commit -m "feat(web): agents view rows ported from the terminal app"
  ```

---

### Task 8: Card cursor and focus between parts

**Files:**
- Create: `web/src/lib/board-nav.ts`, `web/src/lib/board-nav.test.ts`

**Interfaces:**
- Consumes: `STATUSES` (board.ts), `Dir` (defined here and re-used by keymap.ts).
- Produces:
  - `type Part = 'projects' | 'board' | 'agents' | 'drawer'` (the terminal app's Left, Board, Live, Details)
  - `type Dir = 'left' | 'right' | 'up' | 'down'`
  - `firstCard(groups: Record<Status, Ticket[]>): string | null` (first card of the first non-empty column, `STATUSES` order)
  - `stepCard(groups, cursor: string | null, down: boolean): string | null` (`step_card`: same column, clamped; no cursor → `firstCard`)
  - `stepLane(groups, cursor: string | null, side: 'left' | 'right'): string | null` (`step_lane`: nearest non-empty column that side, same row clamped; no cursor → `firstCard`; none that side → the cursor)
  - `stepProject(names: string[], current: string | null, down: boolean): string | null` (`step_project`: wraps; null → first / last; empty → null)
  - `stepProjectRow(names: string[], current: string | null, down: boolean): string | null` (j/k on the project list, whose first row is "All" = null; clamps)
  - `keyedTicket(focus: Part, cursor: string | null, drawer: string | null, agentSel: string | null): string | null` (`keyed_ticket`: agents → agentSel ?? cursor; drawer → drawer ?? cursor; else cursor ?? drawer)
  - `filterAfterSelect(filter: string | null, ticketProject: string | null): string | null` (`select_ticket` makes the board follow: null stays null, else the ticket's project)
  - `focusPart(focus: Part, dir: Dir, visible: { agents: boolean; drawer: boolean }): Part | null` (`focus_part`, `src/tui/actions/select.rs:254`: board/agents left → projects; drawer left → board; projects right → board; board/agents right → drawer; board down → agents; agents up → board; null when the target is hidden or no rule)

- [ ] **Step 1: Write the failing tests**
  - `it('j and k stay in the column and clamp')`: queued `[A,B]` → `stepCard(g,'A',true)` `'B'`; `(g,'B',true)` `'B'`; `(g,'A',false)` `'A'`; `(g,null,true)` the first card.
  - `it('h and l skip empty columns and keep the row')`: backlog `[A,B]`, queued `[]`, working `[C]` → `stepLane(g,'B','right')` `'C'`; `stepLane(g,'C','left')` `'B'`; `stepLane(g,'A','left')` `'A'`.
  - `it('J and K wrap over projects')`: names `['a','b']`: `('b',true)` `'a'`; `('a',false)` `'b'`; `(null,true)` `'a'`; `(null,false)` `'b'`; `([],null,true)` null.
  - `it('j and k on the project list include All')`: `stepProjectRow(['a','b'],null,true)` `'a'`; `('a',false)` null; `('b',true)` `'b'`.
  - `it('the keys act on the focused part's ticket')`: `keyedTicket('agents','c','d','x')` `'x'`; `('agents','c','d',null)` `'c'`; `('drawer','c','d','x')` `'d'`; `('board','c','d','x')` `'c'`; `('board',null,'d',null)` `'d'`.
  - `it('focus moves like the terminal app')`: all visible: board left → projects, drawer left → board, projects right → board, board right → drawer, agents right → drawer, board down → agents, agents up → board, projects up → null; drawer hidden: board right → null; agents hidden: board down → null.
  - `it('the board follows a selected ticket')`: `filterAfterSelect(null,'p')` null; `('q','p')` `'p'`.
- [ ] **Step 2: Run** `pnpm --dir web exec vitest run src/lib/board-nav.test.ts` — Expected: FAIL.
- [ ] **Step 3: Implement** `board-nav.ts`.
- [ ] **Step 4: Run** the same command — Expected: PASS.
- [ ] **Step 5: Commit**
  ```bash
  git add web/src/lib/board-nav.ts web/src/lib/board-nav.test.ts
  git commit -m "feat(web): card cursor and part focus ported from the terminal app"
  ```

---

### Task 9: Key map and the single-letter keys setting

**Files:**
- Create: `web/src/lib/keymap.ts`, `web/src/lib/keymap.test.ts`, `web/src/lib/settings.ts`, `web/src/lib/settings.test.ts`

**Interfaces:**
- Consumes: `Part`, `Dir` (board-nav.ts).
- Produces (keymap.ts):
  - `type ActionName` = the Rust `Action` names the web binds: `'Move' | 'Lane' | 'Project' | 'NextTab' | 'FocusPart' | 'NextNeedsYou' | 'Open' | 'EnterSession' | 'LeaveSession' | 'NewTicket' | 'NewProject' | 'RefreshAgents' | 'RemoveProject' | 'MoveCard' | 'Edit' | 'EditPlaybook' | 'Queue' | 'Unqueue' | 'HandBack' | 'ToggleAskBefore' | 'OpenPr' | 'TokenDialog' | 'Search' | 'Keys' | 'Jump'`, plus the web-only `'Close'`.
  - `type WebAction = { name: ActionName; dir?: Dir }`
  - `interface Binding { key: string; action: WebAction; parts?: Part[]; mac?: boolean; token?: true }` (`parts` absent = every part; `mac` absent = every platform; `token` = only when `ctx.tokenNeeded`)
  - `BINDINGS: Binding[]` (the table below)
  - `interface KeyInput { key: string; code: string; ctrlKey: boolean; metaKey: boolean; altKey: boolean; shiftKey: boolean }`
  - `keyName(e: KeyInput, mac: boolean): string | null`
  - `interface KeyCtx { focus: Part; inSession: boolean; typing: boolean; overlay: boolean; mac: boolean; singleKeys: boolean; tokenNeeded: boolean }`
  - `keyAction(e: KeyInput, ctx: KeyCtx): WebAction | null`
  - `isLeaveKey(e: KeyInput): boolean` (`ctrlKey && code === 'BracketRight'`, for the xterm custom key handler)
  - `isTextTarget(el: { tagName: string; isContentEditable?: boolean; closest?: (s: string) => unknown } | null): boolean` (INPUT, TEXTAREA, SELECT, contenteditable, or inside `.xterm`)
  - `isMac(nav: { userAgentData?: { platform?: string }; platform?: string }): boolean` (`/mac/i`)
  - `interface HelpRow { label: string; keys: string[]; text: string; mac?: boolean }`; `KEY_HELP: HelpRow[]`; `helpFor(mac: boolean): HelpRow[]` (drops `mac: true` rows off macOS and `mac: false` rows on it)
- Produces (settings.ts): `SINGLE_KEYS = 'millhouse.single-keys'`; `readSingleKeys(store: Pick<Storage, 'getItem'> | null): boolean` (false only for the stored value `'off'`; a throw counts as on); `writeSingleKeys(on: boolean, store: Pick<Storage, 'setItem'> | null): void` (`'on'` / `'off'`, swallows throws).

`keyName` rules: `Ctrl` + `code BracketRight` → `Ctrl-]`; `Meta` + `k`/`K` (no Ctrl, no Alt) → `Cmd-K`; `Ctrl` + `h/j/k/l` → `Ctrl-h` … on macOS, and `Ctrl` + `k` → `Ctrl-K` off macOS; any other key with Ctrl, Meta or Alt → null; `Shift` with an arrow or `Tab` → null; else `e.key` (so `J`, `?`, `:`, `Enter`, `Tab`, `Escape`, `ArrowDown`).

`keyAction` order (port of `key_action`, `src/tui/input.rs:196`): name null → null; `inSession` → `Ctrl-]` gives `LeaveSession`, anything else null; `overlay` → `Escape` gives `Close`, anything else null; `typing` → null; `!singleKeys` and a one-character name → null; then the first binding whose `key` matches, whose `parts` (if any) holds `ctx.focus`, whose `mac` (if set) equals `ctx.mac`, and whose `token` (if set) holds.

`BINDINGS` (key → action [parts]):

| key | action | parts / flags |
|---|---|---|
| `j`, `ArrowDown` / `k`, `ArrowUp` | `Move` down / up | |
| `h`, `ArrowLeft` / `l`, `ArrowRight` | `Lane` left / right | `['board']` |
| `J` / `K` | `Project` down / up | |
| `Tab` | `NextTab` | `['agents']` |
| `Ctrl-h` / `Ctrl-j` / `Ctrl-k` / `Ctrl-l` | `FocusPart` left / down / up / right | `mac: true` |
| `n` | `NextNeedsYou` | |
| `Enter` | `EnterSession` | `['agents']` |
| `Enter` | `Open` | `['projects','board']` |
| `i` | `EnterSession` | `['agents']` |
| `Ctrl-]` | `LeaveSession` | (only reached through `inSession`) |
| `N` | `NewTicket` / `NewProject` | `['board']` / `['projects']` |
| `R` | `RefreshAgents` | |
| `D` | `RemoveProject` | `['projects']` |
| `H` / `L` | `MoveCard` left / right | `['projects','board','drawer']` |
| `e` | `EditPlaybook` / `Edit` | `['projects']` / `['board','agents','drawer']` |
| `Q` | `Queue` | `['board']` |
| `u` | `Unqueue` | |
| `p` | `HandBack` | |
| `a` | `ToggleAskBefore` | |
| `o` | `OpenPr` | |
| `t` | `TokenDialog` | `token: true` |
| `/` | `Search` | |
| `?` | `Keys` | |
| `:`, `Cmd-K` | `Jump` | |
| `Ctrl-K` | `Jump` | `mac: false` |
| `Escape` | `Close` | |

`KEY_HELP` rows, texts from `KEYS` in `src/tui/input.rs:108`, changed only where the web differs (marked *web*):
- `j / k, ↓ / ↑`: `move down / up in the focused part (the agents view: agent)`
- `h / l, ← / →`: `previous / next lane of the board (not in the agents view)`
- `J / K`: `next / previous project`
- `D`: `on the projects part: remove the project (asks first)`
- `tab`: `next agent`
- `ctrl-h/j/k/l` (mac): `focus the part to the left / below / above / right`
- `n`: `next ticket that needs you`
- `enter`: `open the ticket, or answer its question`
- `N`: `new ticket (on the board) / new project (on the projects part)`
- `R`: `refresh the Claude setup (skills, plugins, CLAUDE.md) in the project's sandboxes`
- `H / L`: `move the card to the previous / next lane (not in the agents view)`
- `e`: *web* `edit the ticket; on a project, its playbook`
- `o`: `open the ticket's pull request in the browser`
- `Q`: `queue the selected ticket (on the board)`
- `u`: `unqueue the ticket`
- `enter/i`: `agents view: go into the selected agent's session (ctrl-] leaves)`
- `ctrl-]`: `leave the agent's session`
- `p`: `hand the session back to the pipeline (/next)`
- `a`: `toggle ask before each step`
- `t`: *web* `on a token-blocked ticket or a project whose token is expiring: the GitHub token box`
- `/`: `search`
- `?`: `this list`
- `: or cmd-k` (mac) / `: or ctrl-k` (not mac): `jump box: a ticket, a project or a command`
- `esc`: *web* `close the open box; with none open, the toasts`

- [ ] **Step 1: Write the failing tests** (`keymap.test.ts`, `settings.test.ts`). Helper `ev(key, mods = {}, code = '')`, `ctx(over = {})` with defaults `{focus:'board', inSession:false, typing:false, overlay:false, mac:true, singleKeys:true, tokenNeeded:false}`.
  - `it('letters by part')`: `N` on board → `NewTicket`, on projects → `NewProject`, on agents → null; `e` on projects → `EditPlaybook`, on board → `Edit`; `D` on board → null; `Q` on drawer → null; `h` on agents → null; `H` on agents → null; `Enter` on agents → `EnterSession`, on board → `Open`; `Tab` on board → null, on agents → `NextTab`; `t` → null, with `tokenNeeded` → `TokenDialog`.
  - `it('never acts while typing')`: `j`, `?`, `:` and `Cmd-K` with `typing: true` → null.
  - `it('a dialog takes everything but Escape')`: `overlay: true`: `j` → null, `Escape` → `{name:'Close'}`.
  - `it('the session pane takes every key but ctrl-]')`: `inSession: true`: `j` → null; `Escape` → null; `ev(']', {ctrlKey:true}, 'BracketRight')` → `LeaveSession`; `ev('5', {ctrlKey:true}, 'BracketRight')` (AltGr layout reporting another key) → `LeaveSession`.
  - `it('platform keys')`: `Ctrl-k` (`ev('k',{ctrlKey:true})`) on mac → `FocusPart` up, off mac → `Jump`; `ev('h',{ctrlKey:true})` off mac → null; `ev('k',{metaKey:true})` → `Jump` on both.
  - `it('browser keys stay the browser's')`: `ev('c',{ctrlKey:true})`, `ev('l',{metaKey:true})`, `ev('w',{metaKey:true})`, `ev('t',{metaKey:true})`, `ev('Tab',{shiftKey:true})`, `ev('ArrowDown',{shiftKey:true})` → null; `ev('j',{altKey:true})` → null.
  - `it('unbound terminal app keys are not bound')`: `q`, `S`, `[`, `-`, `]`, `=`, `z`, `M` → null on every part.
  - `it('single-letter keys can be turned off')`: `singleKeys: false`: `j`, `n`, `?`, `:` → null; `Enter`, `ArrowDown`, `Escape`, `Cmd-K`, `Ctrl-k` (mac) still act.
  - `it('text targets')`: INPUT, TEXTAREA, SELECT → true; `{tagName:'DIV', isContentEditable:true}` → true; a DIV whose `closest('.xterm')` returns an object → true; a BUTTON → false; null → false.
  - `it('isMac')`: `{userAgentData:{platform:'macOS'}}` true; `{platform:'MacIntel'}` true; `{platform:'Win32'}` false; `{userAgentData:{platform:'Linux'}, platform:'MacIntel'}` false.
  - `it('help lists exactly the bound keys')`: the union of `helpFor(true)` keys equals the set of `BINDINGS` keys without `mac: false`; the union of `helpFor(false)` keys equals the set without `mac: true`.
  - settings: `readSingleKeys(null)` true; store with `'off'` → false; `'on'` → true; a `getItem` that throws → true; `writeSingleKeys(false, store)` stores `'off'`; a throwing `setItem` does not throw.
- [ ] **Step 2: Run** `pnpm --dir web exec vitest run src/lib/keymap.test.ts src/lib/settings.test.ts` — Expected: FAIL.
- [ ] **Step 3: Implement** `keymap.ts` and `settings.ts`.
- [ ] **Step 4: Run** the same command — Expected: PASS.
- [ ] **Step 5: Commit**
  ```bash
  git add web/src/lib/keymap.ts web/src/lib/keymap.test.ts web/src/lib/settings.ts web/src/lib/settings.test.ts
  git commit -m "feat(web): key map ported from the terminal app, with a single-letter keys setting"
  ```

---

### Task 10: Jump box, search, project actions and the token box's project case

**Files:**
- Create: `web/src/lib/jump.ts`, `web/src/lib/jump.test.ts`, `web/src/lib/project-actions.ts`, `web/src/lib/project-actions.test.ts`
- Modify: `web/src/lib/token-box.ts`, `web/src/lib/token-box.test.ts`

**Interfaces:**
- Consumes: `stepTarget` (moves.ts), `keptSession` (agents.ts), `ownerRepo` (token-box.ts), types.
- Produces (token-box.ts):
  - `tokenForTicket(t: Ticket, projects: ProjectEntry[]): ProjectEntry | null` (`TokenBox::for_ticket`: blocked, `blocked_kind === 'github_token'`, project entry with a GitHub `repo_url` and a `github_token.link`)
  - `tokenForProject(p: ProjectEntry | undefined): boolean` (`TokenBox::for_project`: GitHub repo and `github_token.link`)
  - `tokenNeededOnProject(p: ProjectEntry | undefined): boolean` (`token_project`: `tokenForProject` and `days_left` null or ≤ 7)
  - `projectWhy(info: ProjectEntry['github_token']): string` (`why_line` of `for_project`): `days_left` null → `no token is stored for this repo yet`; ≤ 0 → `the stored token has expired`; ≤ 7 → `the stored token expires in ${d} days`; else `token stored ${30 - d} days ago, expires in ${d} days` (`src/tui/token_box.rs:246`; spec item 10: the API already returns `days_left`, so it stays in batch 1).
- Produces (jump.ts):
  - `type Section = { kind: 'ticket'; id: string } | { kind: 'project' } | { kind: 'goto' } | { kind: 'millhouse' }`; `sectionName(s)` → `Ticket ${id}`, `Project`, `Go to`, `Millhouse` (ranks 1-4; the terminal app's `View` section is n/a on the web).
  - `type JumpAct = 'NewTicket' | 'NewProject' | 'Open' | 'Edit' | 'EditPlaybook' | 'Queue' | 'Unqueue' | 'MoveLeft' | 'MoveRight' | 'OpenPr' | 'NextNeedsYou' | 'EnterSession' | 'HandBack' | 'AskBefore' | 'TokenDialog' | 'ProjectToken' | 'RefreshAgents' | 'Search' | 'Keys'`
  - `interface JumpCtx { tickets: Ticket[]; projects: ProjectEntry[]; project: string | null; keyed: Ticket | null; agentSel: string | null; runner: RunnerStatus | null }`
  - `commands(ctx: JumpCtx): { section: Section; name: string; act: JumpAct }[]`
  - `type JumpItem = { kind: 'command'; act: JumpAct } | { kind: 'project'; name: string } | { kind: 'ticket'; id: string }`
  - `results(query: string, ctx: JumpCtx): { section: Section; item: JumpItem; line: string }[]`
  - `jumpSel(sel: number, n: number, key: string, shift: boolean): number` (`ArrowDown`/`Tab` +1, `ArrowUp`/shift-`Tab` −1, `PageDown`/`PageUp` ±12, `Home` 0, `End` n−1; clamped)
  - `matchesSearch(t: Ticket, q: string): boolean` (`matches_search`: empty → true; id or title contains, case-insensitive)
- Produces (project-actions.ts):
  - `clean(s: string): string` (control characters removed, trimmed; `src/tui/actions.rs` `clean`)
  - `type RemoveState = { kind: 'asking' } | { kind: 'removing' } | { kind: 'failed'; message: string }`
  - `interface RemoveBox { project: string; code: string; deletes: string[]; keeps: string[]; unfinished: string | null; typed: string; wrong: boolean; state: RemoveState }`
  - `removeBox(p: Partial<RemovalPreview>): RemoveBox | null` (null without `project` or `confirm_code`; lines `clean`ed)
  - `MAX_TYPED = 100`; `confirmRemove(b: RemoveBox): RemoveBox | 'confirm'` (exact match → `'confirm'`, else `wrong: true`)
  - `REMOVAL_STEPS: [RemovalStepName, string][]` = `stop_runs` `stopping agents`, `sandbox` `deleting the sandbox`, `secret` `removing the token secret`, `files` `deleting files` (`src/projects.rs:174`)
  - `removalProgress(entry: ProjectEntry | undefined): { label: string; mark: '✓' | '…' | ' ' }[]` (step from `entry.removing.step`, default `stop_runs`)
  - `afterRemoval(names: string[], removed: string, current: string | null): string | null` (`finish_remove`: current ≠ removed → current; else the next name, else the previous, else null)
  - Texts (`src/tui/view/overlay.rs:320-365`, `src/tui/actions.rs`): `removePrompt(p) = `type ${p} to remove it:``, `REMOVE_HINT = 'enter removes · esc cancels'`, `REMOVING_HINT = 'esc closes; the removal goes on'`, `DELETES = 'deletes:'`, `KEEPS = 'keeps:'`, `NO_PROJECT = 'no project selected'`, `NO_TICKET = 'no ticket selected'`, `PREVIEW_INCOMPLETE = "the server's preview was incomplete"`
  - `refreshing(p: string): string` → `Refreshing the Claude setup in ${p}'s sandboxes...`; `refreshSummary(rows: SandboxSync[]): { flash: string; failed: string | null }` (`refresh_summary`: the first row's cleaned message, else `${rows.length} sandboxes refreshed`; `failed` = the first message starting `runner: agent setup:`)
  - `PLAYBOOK_SAVED = 'playbook saved'`, `PLAYBOOK_UNCHANGED = 'playbook unchanged'`, `PLAYBOOK_NOT_SAVED = 'playbook not saved'`

`commands` rules and exact names (`src/tui/forms.rs:600-790`), in this order: Project `new ticket`, `new project`; with a project filter: Project `edit playbook`, and Project `github token for ${p}` when `tokenForProject`; with a keyed ticket `id`: Ticket `open ${id}`, `edit ${id}`, `queue ${id}` (backlog or blocked), `unqueue ${id}` (queued), `move ${id} to ${status with _ as space}` for each side where `stepTarget` (web lanes) is ok (left first), `open the pull request of ${id}` (has `pr_url`), `github token for ${id}` (`tokenForTicket`), and for working or needs_you `hand ${id} back to millhouse` and `ask before each step ${on|off} (${id})` (`off` when the runner entry's `held` is true); with `agentSel` that has a kept session: Ticket(agentSel) `go into ${id}'s session`; any needs_you ticket: Go to `next ticket that needs you`; a project filter or a keyed ticket with a project: Project `refresh the claude setup in the sandboxes`; Go to `search`; Millhouse `keys`. Not listed on the web: the View commands, `shell in …` and `mcp` (batch 2), `start server`, `quit`, computers.

`results` (`JumpBox::results`): words = the query split on whitespace, lowercased; a command or project matches when every word is in `${sectionName} ${line}` (lowercased); projects are `project ${name}` lines under Go to; tickets only when there is at least one word, matched against `${id} ${title} ${project}`, shown as `${id}  ${title ?? '(no title)'}` under Go to; sorted by section rank, stable.

- [ ] **Step 1: Write the failing tests**
  - token-box: `it('project why lines')`: null → `'no token is stored for this repo yet'`; 0 → `'the stored token has expired'`; 5 → `'the stored token expires in 5 days'`; 20 → `'token stored 10 days ago, expires in 20 days'`. `it('token needed')`: `tokenNeededOnProject` true for days 3 and null, false for 20 and for a project without `github_token`; `tokenForTicket` true only for a blocked `github_token` ticket whose project has a GitHub repo and link.
  - jump: `it('commands for a backlog ticket with a project filter')` → names in order `['new ticket','new project','edit playbook','open p/T-0001','edit p/T-0001','queue p/T-0001','move p/T-0001 to queued','refresh the claude setup in the sandboxes','search','keys']` (backlog has nothing to its left on the web).
  - `it('a working ticket offers hand back and ask before')`: entry `held: true` → includes `'hand p/T-0002 back to millhouse'` and `'ask before each step off (p/T-0002)'`; no `queue`/`move` lines.
  - `it('needs you and session commands')`: a needs_you ticket in the list → `'next ticket that needs you'` under Go to; `agentSel` with `chat[id].session_id` → `"go into p/T-0003's session"`.
  - `it('every word must match, section names count')`: query `'go to proj'` returns `project a` and `project b` lines; query `'keys'` returns only `keys`; query `''` lists no tickets; query `'T-0001'` lists `'p/T-0001  title one'` under Go to; results are sorted Ticket, Project, Go to, Millhouse.
  - `it('jump selection keys')`: `jumpSel(0,5,'ArrowDown',false)` 1; `(4,5,'Tab',false)` 4; `(0,5,'Tab',true)` 0; `(0,30,'PageDown',false)` 12; `(3,5,'End',false)` 4; `(3,0,'ArrowDown',false)` 0.
  - `it('search matches id or title')`: `'t-0001'` and `'ONE'` match ticket `p/T-0001` titled `title one`; `'zzz'` does not; `''` matches.
  - project-actions: `it('remove box from a preview')`: `{project:'bob', confirm_code:'c', deletes:['a\u0007'], keeps:['k']}` → `deletes ['a']`, state asking; missing `confirm_code` → null. `it('confirm needs the exact name')`: typed `'Bob'` → `wrong: true`; `'bob'` → `'confirm'`. `it('progress marks')`: entry `removing.step 'secret'` → marks `['✓','✓','…',' ']`, labels as `REMOVAL_STEPS`; no entry → `['…',' ',' ',' ']`. `it('after removal the board moves on')`: `(['a','b','c'],'b','b')` `'c'`; `('c','c')` `'b'`; `(['a'],'a','a')` null; `('a','b','c')` with current `'a'` → `'a'`. `it('refresh summary')`: `[]` → flash `'0 sandboxes refreshed'`, failed null; rows `[{message:'synced 3 files'},{message:'runner: agent setup: boom'}]` → flash `'synced 3 files'`, failed `'runner: agent setup: boom'`; `refreshing('bob')` → `"Refreshing the Claude setup in bob's sandboxes..."`.
- [ ] **Step 2: Run** `pnpm --dir web exec vitest run src/lib/jump.test.ts src/lib/project-actions.test.ts src/lib/token-box.test.ts` — Expected: FAIL.
- [ ] **Step 3: Implement** the three modules.
- [ ] **Step 4: Run** the same command — Expected: PASS.
- [ ] **Step 5: Commit**
  ```bash
  git add web/src/lib/jump.ts web/src/lib/jump.test.ts web/src/lib/project-actions.ts web/src/lib/project-actions.test.ts web/src/lib/token-box.ts web/src/lib/token-box.test.ts
  git commit -m "feat(web): jump box, search, project actions and token age ported from the terminal app"
  ```

---

### Task 11: The parity list and its two tests

**Files:**
- Create: `docs/parity.json`, `web/src/lib/parity.test.ts`
- Modify: `src/tui/input/tests.rs` (one test; no change to the terminal app's code)

**Interfaces:**
- Consumes: `BINDINGS` (keymap.ts).
- Produces: `docs/parity.json` with this shape:
  ```json
  {
    "actions": [
      { "action": "Move", "web": "key", "keys": ["j", "k", "ArrowDown", "ArrowUp"], "where": "web/src/lib/keymap.ts" },
      { "action": "StepEnter", "web": "other", "how": "click a step in the drawer's steps tab", "where": "web/src/lib/Live.svelte" },
      { "action": "Hide", "web": "n/a", "why": "the web page has its own layout model" },
      { "action": "Mcp", "web": "later", "why": "batch 2: the MCP panel needs routes for register, osh start and stop" }
    ],
    "web_only_keys": [{ "key": "Escape", "why": "closes the open box; with none open, the toasts" }],
    "rules": [{ "rule": "next ticket that needs you", "rust": "src/tui/state.rs", "web": "web/src/lib/needs-you.ts" }]
  }
  ```
  `web` is one of `key` (needs non-empty `keys` and `where`), `other` (needs `how` and `where`), `n/a` and `later` (need `why`).

Entries (every variant of `Action`, `src/tui/input.rs:32-92`):
- `key` with keys from the `BINDINGS` table of Task 9: Move, Lane, Project, NextTab, FocusPart, NextNeedsYou (`n`), Open (`Enter`), NewTicket (`N`), NewProject (`N`), RefreshAgents (`R`), RemoveProject (`D`), MoveCard (`H`,`L`), Edit (`e`), EditPlaybook (`e`), Queue (`Q`), Unqueue (`u`), EnterSession (`Enter`,`i`), LeaveSession (`Ctrl-]`), HandBack (`p`), ToggleAskBefore (`a`), OpenPr (`o`), TokenDialog (`t`), Search (`/`), Keys (`?`), Jump (`:`,`Cmd-K`,`Ctrl-K`).
- `other`: StepEnter and OpenReader (`click a step in the drawer's steps tab`, `Live.svelte`); SessionKey (`every key typed in the session pane goes to the xterm terminal`, `Terminal.svelte`); ProjectToken (`the jump box's github token for <project>, or the project's token button`, `JumpBox.svelte`); Click (`every part is clickable`, `App.svelte`); DoubleClick (`a click opens a card; the web page has no separate double click`, `Card.svelte`); Scroll (`the browser scrolls`, `App.svelte`); Drag (`drag a card onto a column`, `Board.svelte`).
- `n/a`: Hide, Zoom, Resize, ResizeEnd (`the web page has its own layout model`); Quit (`nothing to quit in a browser tab; Ctrl-C stays copy`); StartServer (`the page needs a running server to load`).
- `later`: Shell (`batch 2: a websocket route for the shell in the ticket's sandbox`); Mcp (as above).

Rules: next ticket that needs you (`src/tui/state.rs` → `needs-you.ts`); toasts (`src/tui/toasts.rs` → `toasts.ts`); notifications (`src/tui/notify.rs` → `toasts.ts`); card moves (`src/tui/actions/moves.rs` → `moves.ts`); agents view rows (`src/tui/agents_view.rs` → `agents.ts`); usage block (`src/tui/view/usage.rs` → `usage.ts`); budget bar (`src/tui/view/details.rs` → `plan.ts`); jump box (`src/tui/forms.rs` → `jump.ts`); keys (`src/tui/input.rs` → `keymap.ts`); remove box (`src/tui/remove_box.rs` → `project-actions.ts`); token box (`src/tui/token_box.rs` → `token-box.ts`); card cursor (`src/tui/actions/select.rs` → `board-nav.ts`). Web paths are written `web/src/lib/<file>`.

- [ ] **Step 1: Write the failing Rust test** `parity_list_names_every_action` in `src/tui/input/tests.rs`:
  - `let src = include_str!("../input.rs");` take the text from `pub enum Action {` to the next line that is exactly `}`; variants are the lines that, after stripping exactly four leading spaces, start with an ASCII uppercase letter; the name is the leading alphanumeric run.
  - `let list: serde_json::Value = serde_json::from_str(include_str!("../../../docs/parity.json")).unwrap();`
  - Assert: the `action` names of `list["actions"]` are each a variant, appear once, and cover every variant (message names the missing ones); each entry's `web` is one of the four and has its required fields non-empty; every `rules[*].rust` and `rules[*].web` path exists under `env!("CARGO_MANIFEST_DIR")`.
- [ ] **Step 2: Write the failing Vitest test** `web/src/lib/parity.test.ts`:
  - `import raw from '../../../docs/parity.json?raw'` (typed by `vite/client`), `JSON.parse(raw)`. If Vite refuses the file outside `web/`, add `server: { fs: { allow: ['..'] } }` under `test` in `web/vite.config.ts` and add that file to this task's commit.
  - `it('every web key in the list is bound')`: for each `web: 'key'` entry and each key, some binding has that `key` and `action.name === entry.action`.
  - `it('the key map binds nothing the list does not name')`: every binding is matched by a `key` entry with the same action and key, or by `web_only_keys` (for `Close`).
- [ ] **Step 3: Run both and see them fail**
  Run: `cargo test --lib tui::input::tests::parity_list_names_every_action` — Expected: FAIL (no `docs/parity.json`).
  Run: `pnpm --dir web exec vitest run src/lib/parity.test.ts` — Expected: FAIL.
- [ ] **Step 4: Write `docs/parity.json`** with the entries above.
- [ ] **Step 5: Run both again**
  Run: `cargo test --lib tui::input::tests::parity_list_names_every_action` — Expected: PASS.
  Run: `pnpm --dir web exec vitest run src/lib/parity.test.ts` — Expected: PASS.
- [ ] **Step 6: Commit**
  ```bash
  git add docs/parity.json src/tui/input/tests.rs web/src/lib/parity.test.ts
  git commit -m "test(parity): list every terminal app action with its web side"
  ```

---

## Self-review notes

- Spec coverage: items 2 (Task 3), 3 rules (Task 2), 4 logic (Task 10), 5 (Task 6), 6 (Task 5), 7 (Task 4), 8 logic (Tasks 8-10), 10 (Task 10), parity list (Task 11), keys-off setting (Task 9). Items 1, 9 and every look are in plan 1b.
- Decisions taken here, for the owner to correct: `H`/`L` follow the web board's column order (Task 2); the agents view's shell step shows its name without the last output line and groups by project only (Task 7); usage and cost refresh every 60 s besides each load (Task 5); `t` outside a token case is unbound until the sandbox shell of batch 2 (Task 9).
