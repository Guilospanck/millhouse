# Session pane: web page terminal — Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** The web page's live view shows the agent's real Claude Code session in a browser terminal (xterm.js) the owner can type into, beside a "steps" tab with shell-step output, with the steering banner and hand-back button kept.

**Architecture:** The page asks the server for a one-time terminal path (`POST /api/tickets/{id}/terminal`, bearer token) and opens a websocket on it. The bridge from plan `2026-11-27-session-pane-tui.md` (Tasks 1–2) spawns the tmux attach on the server. A pure module `web/src/lib/terminal.ts` holds the protocol helpers (tested with Vitest). A component `Terminal.svelte` owns the xterm.js instance, fit addon, resize and reconnect. `Live.svelte` gets `claude` / `steps` tabs.

**Tech Stack:** Svelte 5, TypeScript, Vite, Vitest (node environment), `@xterm/xterm` 6.0.0, `@xterm/addon-fit` 0.11.0.

**Spec:** `docs/superpowers/specs/2026-11-26-interactive-sessions-design.md` §7 and the "steps" tab line of §6. Depends on: plan `2026-11-27-session-pane-tui.md` Tasks 1–2 merged (the routes and the vite `/ws` proxy).

## Global Constraints

- Dependencies, exact: `"@xterm/xterm": "6.0.0"`, `"@xterm/addon-fit": "0.11.0"` under `dependencies` in `web/package.json`, added with `pnpm --dir web add`.
- The websocket protocol is the one in the bridge plan's Global Constraints, verbatim: binary frames carry raw bytes both ways; the client sends text `{"type":"resize","cols":N,"rows":N}` (cols 2..=500, rows 2..=200); the server sends text `{"type":"exit","code":N|null}` and then closes 1000; an input frame over 131072 bytes closes 1009.
- The token is never put in a URL. The page gets the path with the bearer header (`api.ts` `request`), and the path carries only the one-time nonce.
- Websocket URL: `ws://` + `location.host` + path, or `wss://` when `location.protocol === 'https:'`.
- Reconnect after a lost socket: 1 s, doubling, capped at 10 s, while the Claude tab is shown. A fresh `POST …/terminal` is needed per attempt (nonces are single use).
- Closing the tab, the drawer or the browser never stops the agent (only the attach client dies).
- Tests between tasks (owner's rule): each task runs only the targeted commands it names. `just check` runs once, after the last task (Task 3).
- Mouse: xterm.js passes clicks, drags and the wheel to the session on its own once tmux enables mouse reporting (the bridge sets `mouse on` at attach). Do not turn that off.

## Review Focus

1. Pasting a multi-KB block into the browser terminal arrives whole (xterm.js brackets it when Claude enabled bracketed paste); an `onData` chunk over 131072 bytes is split into several frames, never sent as one oversized frame. Test in Task 1 (`chunks`).
2. The drawer is resized or the window shrinks: the terminal refits and sends one resize, not a flood (debounced 100 ms). Test in Task 1 (`debounce`).
3. The page's token expired or is wrong: the `POST` answers 401 and the pane says so once instead of retrying forever. Test in Task 1 (`nextStep`).
4. A done ticket or no kept session (409): the pane shows "no agent session" and does not retry. Test in Task 1 (`nextStep`).
5. The owner switches tickets in the drawer: the old socket is closed and its xterm disposed (no leaked sockets). Covered in Task 2 by `onDestroy` cleanup, checked by hand in Task 3.

---

### Task 1: Protocol helpers and API call (`web/src/lib/terminal.ts`)

**Files:**
- Create: `web/src/lib/terminal.ts`, `web/src/lib/terminal.test.ts`
- Modify: `web/src/lib/api.ts` (`export async function openTerminal(id: string, size: {cols: number, rows: number}): Promise<string /* path */>` → `POST {base(id)}/terminal`, JSON body, returns `reply.path`; errors keep the HTTP status on the thrown error as the other helpers do)

**Interfaces:**
- Produces (all pure):
  - `export const MAX_FRAME = 131072;`
  - `export function wsUrl(loc: {protocol: string, host: string}, path: string): string`
  - `export function resizeFrame(cols: number, rows: number): string | null` → the JSON text, or `null` when out of bounds.
  - `export type ServerText = {type: 'exit', code: number | null} | null; export function parseServerText(s: string): ServerText` (anything else → `null`).
  - `export function chunks(bytes: Uint8Array, max = MAX_FRAME): Uint8Array[]`
  - `export function backoff(attempt: number): number` → ms: 1000, 2000, 4000, 8000, 10000, 10000…
  - `export type Step = {kind: 'retry', ms: number} | {kind: 'stop', message: string}; export function nextStep(status: number | null, attempt: number): Step` — `401` → stop "The access token was refused. Reopen the page with a fresh token."; `409` → stop "No agent session for this ticket."; `404` → stop "Unknown ticket."; `503` and network errors (`null`) and anything else → retry with `backoff(attempt)`.
  - `export function debounce<A extends unknown[]>(f: (...a: A) => void, ms: number, timer?: {set: typeof setTimeout, clear: typeof clearTimeout}): (...a: A) => void`

- [ ] **Step 1: Write the failing tests** in `terminal.test.ts`: `wsUrl` for http and https; `resizeFrame(100,30)` equals `'{"type":"resize","cols":100,"rows":30}'` and `resizeFrame(1,30)`/`(501,30)`/`(100,201)` are `null`; `parseServerText` for the exit frame, `code:null`, junk and other types; `chunks` of 300000 bytes → 3 parts, each ≤ 131072, joined equal to the input; `backoff` sequence; `nextStep` for 401, 409, 404, 503, null; `debounce` with an injected fake timer calls once after a burst. Also an `api.ts` test (injected fetch, as in `live.test.ts`): `openTerminal` posts `{cols,rows}` with the bearer header to `/api/tickets/T-1/terminal` and returns the path.
- [ ] **Step 2: Run** `pnpm --dir web test` — Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** `pnpm --dir web exec vitest run src/lib/terminal.test.ts` — Expected: PASS.
- [ ] **Step 5: Commit** `git commit -am "feat(web): terminal protocol helpers and openTerminal"`

### Task 2: `Terminal.svelte` and the live view tabs

**Files:**
- Modify: `web/package.json`, `web/pnpm-lock.yaml` (`pnpm --dir web add @xterm/xterm@6.0.0 @xterm/addon-fit@0.11.0`)
- Create: `web/src/lib/Terminal.svelte`
- Modify: `web/src/lib/Live.svelte`

**Interfaces:**
- Consumes: Task 1 helpers and `openTerminal`.
- `Terminal.svelte` props: `id: string`, `active: boolean` (connect only while true). Behaviour:
  - On mount: `new Terminal({ cursorBlink: true, fontFamily: <the page's monospace stack>, scrollback: 0 })` (tmux keeps scrollback), `FitAddon`, `term.open(el)`, `fit.fit()`. Import `@xterm/xterm/css/xterm.css`.
  - Connect: `openTerminal(id, {cols: term.cols, rows: term.rows})` → `new WebSocket(wsUrl(location, path))`, `binaryType = 'arraybuffer'`. Server binary → `term.write(new Uint8Array(data))`. Text → `parseServerText`; exit → status `ended`.
  - Input: `term.onData(d => chunks(new TextEncoder().encode(d)).forEach(c => ws.send(c)))`.
  - Resize: a `ResizeObserver` on the container calls `debounce(() => { fit.fit(); send resizeFrame(term.cols, term.rows) }, 100)`.
  - Failures go through `nextStep`: retry (status `connecting`, the last screen stays) or stop (status `stopped` with the message).
  - `onDestroy` and `active → false`: close the socket, disconnect the observer, `term.dispose()`.
  - Status line under the terminal: `connecting…`, `connection lost · retrying in Ns`, `the session's terminal closed` with a "Reopen" button, or the stop message.
- `Live.svelte`:
  - When `following` and the step is a Claude step (`view.step?.claude`) or the ticket has a session (`chat` non-null), show tabs `claude` | `steps` above the body; default `claude`.
  - The `claude` tab renders `<Terminal {id} active={active && tab === 'claude'} />` and replaces the note "The agent works in its own Claude Code session. Open it from the terminal app (enter on the live part)." (delete that note).
  - The `steps` tab is today's body (agents nav, transcript rows, composer) unchanged.
  - The steering banner, the "Hand back (/next)" button and the "ask before each step" checkbox stay above the tabs, shown in both.

- [ ] **Step 1: Add the dependencies** and run `pnpm --dir web check` — Expected: PASS (nothing uses them yet).
- [ ] **Step 2: Implement** `Terminal.svelte` and the `Live.svelte` tabs per Interfaces. (No component tests: the Vitest setup is node-only, so the logic lives in Task 1's tested helpers.)
- [ ] **Step 3: Run** `pnpm --dir web check && pnpm --dir web exec vitest run src/lib/terminal.test.ts && pnpm --dir web build` — Expected: PASS; the build output includes the xterm CSS.
- [ ] **Step 4:** (no full run here; Task 3 runs `just check`.)
- [ ] **Step 5: Commit** `git commit -am "feat(web): the live view shows the agent's Claude Code session"`

### Task 3: Docs and hand check

**Files:**
- Modify: `README.md` (web section: the `claude` / `steps` tabs, typing into the session from the browser, closing the page never stops the agent)
- Modify: `docs/manual-checks/session-pane.md` (from the bridge plan's Task 6): add (7) the web terminal and the terminal app attached to the same ticket both stay alive and the most recent one sets the size; (8) switch tickets in the drawer five times, then `lsof -i :7878 | grep -c ESTABLISHED` stays at the expected count (one per open view); (9) `esc` and `ctrl-c` in the browser terminal reach Claude (the browser may keep some shortcuts, such as `ctrl-w`; note which); (10) the wheel scrolls tmux history and a click lands where it points, in both the browser and the terminal app.

- [ ] **Step 1: Write the docs.**
- [ ] **Step 2: Run** `timeout -k 5 900 just check` (the one full run of this plan) — Expected: PASS.
- [ ] **Step 3: Commit** `git commit -am "docs: the session pane on the web page"`

## Self-review notes

- Spec §7 coverage: websocket per ticket, xterm.js, same auth (bearer for the path, single-use nonce for the socket; bridge plan Task 2), steering banner and hand-back button (Task 2 keeps them), steps tab (Task 2).
- Browser-reserved shortcuts (`ctrl-w`, `ctrl-t`, `ctrl-n`) cannot be captured by a page; that is a browser limit, recorded in the hand check rather than worked around.
