# Web board and terminal app: feature parity

Date: 2026-12-09. Status: design, approved approach B (two batches under one design).

## Intent

The owner wants the web board (`web/`, Svelte) to do everything the terminal app (`millhouse tui`,
`src/tui/`) does, wherever that makes sense in a browser, so either one can be used without
missing anything. "1:1 feature-wise when possible."

This changes one earlier decision: the cockpit direction (2026-11-20) said the web page has no
keyboard shortcuts. The owner now wants the web page to get the terminal app's keys too, where a
browser allows them.

The starting point is the audit in `docs/web-vs-tui.md` (2026-12-09): 13 features present, 2
partial, 14 missing, 1 unclear. The web page also has features the terminal app lacks (comments,
attachments, the broken-ticket banner, the free status select); those stay and are not part of
this work.

## Goals

- Every terminal app feature that makes sense in a browser exists on the web page, with the same
  behaviour and the same words where the terminal app has them (questions, confirm texts, toasts).
- The terminal app's keys work on the web page, with the browser exceptions below.
- Every keyed action also works with the mouse (a button, a menu entry or a click), as on the
  terminal app, which is mouse-enabled.
- A parity test keeps the two from drifting apart again.

## Non-goals

- Starting the server from the page (`S`): the page needs a running server to load.
- Hiding, zooming and resizing parts (`[`, `-`, `]`, `=`, `z`, layout persistence): the web page
  has its own layout model.
- Quitting (`q`, `Ctrl-C`): nothing to quit in a browser tab; `Ctrl-C` stays "copy".
- Changing the terminal app, apart from what the parity test needs (a list of its actions).
- Web-only features on the terminal app (the reverse direction).

## Anti-goals

- Shortcuts that fire while the owner types in a text box, or that take away browser keys people
  rely on (`Tab` focus order, `Ctrl-C` copy, `Cmd-L`, `Cmd-W`, `Cmd-T`).
- A web page that only works with the keyboard: the keys are a second way, never the only one.
- New looks settled in text: every new visual piece is chosen from mockups (below).

## Constraints

- The web page keeps its structure: logic in `web/src/lib/*.ts` with Vitest tests next to it,
  Svelte components thin (`*.svelte`), the API client in `web/src/lib/api.ts`, live updates over
  Server-Sent Events (SSE) in `web/src/lib/events.ts` and `sse.ts`.
- The server API (`src/http.rs`) is the only way the page reaches data. New routes follow the
  existing ones: under `/api`, bearer token, JSON.
- The terminal app's behaviour is the reference. When the web page has to differ, the design or
  the plan says why.
- Accessibility: the W3C Web Content Accessibility Guidelines (WCAG) rule 2.1.4 "Character Key
  Shortcuts" requires a way to turn single-character shortcuts off. The page gets a setting for
  that (kept in the browser's storage, on by default).
- Keys follow the owner's setup as the terminal app does: plain letters, `Cmd-K` for the jump box,
  `Ctrl-]` to leave a session pane.

## Approaches considered

- **A. One feature at a time**, each with its own design and plan. Safe, but about 15 rounds of
  design, build and review.
- **B. Two batches under one design, plus a parity test (picked).** Batch 1 is web page work on
  routes that already exist; batch 2 needs server work as well. The parity test is a list of every
  terminal app action with its web counterpart, checked by a test.
- **C. One shared key table read by both apps.** Strongest guarantee, but the terminal app's key
  handling (`src/tui/input.rs`, `key_action`) would be rewritten before anything appears on the
  web page. The parity test gives most of the benefit for much less work.

The owner picked B.

## Keys on the web page

Single-letter keys only act when the focus is not in a text field (`input`, `textarea`,
`contenteditable`, the xterm terminal) and no dialog is open, the same rule GitHub and Gmail use.
`Esc` closes the top dialog. The table is the terminal app's (`src/tui/input.rs:196-280`); "part"
means the web page's equivalent region (project list, board, ticket drawer, agents view).

| Key | Action | Web note |
|---|---|---|
| `j` / `k`, `Down` / `Up` | move the selection | in the focused part |
| `h` / `l`, `Left` / `Right` | previous / next lane | board only |
| `J` / `K` | previous / next project | |
| `H` / `L` | move the selected card a lane left / right | not in the agents view |
| `Enter` | open the selection; in the agents view, enter the session pane | |
| `i` | enter the session pane | agents view |
| `Ctrl-]` | leave the session pane | |
| `Tab` | next agent | only while the agents view has the focus; elsewhere the browser's focus order |
| `Ctrl-h/j/k/l` | focus the part left / down / up / right | macOS; on Windows and Linux Chrome keeps these, so the page does not bind them there |
| `n` | next ticket that needs you | |
| `N` | new ticket (board) / new project (project list) | |
| `e` | edit ticket; on the project list, edit the playbook | |
| `Q` / `u` | queue / unqueue | |
| `p` | hand back (`/next`) | |
| `a` | toggle "ask before each step" | |
| `o` | open the pull request | |
| `R` | refresh the project's Claude setup | |
| `D` | remove project (preview, asks first) | project list |
| `t` | GitHub token dialog when a token is needed, else a shell in the ticket's sandbox | |
| `M` | MCP panel | |
| `/` | search | |
| `:` / `Cmd-K` | jump box | |
| `?` | keys overlay | lists exactly the keys this table binds |

Not bound on the web page: `q`, `S`, `Ctrl-C`, `[`, `-`, `]`, `=`, `z`.

## Batch 1: web page only, existing routes

1. **Agents view**: every agent across projects with its state marks, as the terminal app's
   (`src/tui/agents_view.rs`, `view/live.rs`); entering one opens its session pane (the existing
   `Terminal.svelte` / `Live.svelte` pieces). Data: `GET /api/runner`, the ticket list.
2. **Next ticket that needs you** (`n` and a button): the first `needs_you` ticket in the terminal
   app's order.
3. **Moving cards**: drag and drop on the board and `H`/`L`, through the existing status route.
   The terminal app's drag preview rules apply (`docs/superpowers/specs/2026-12-07-card-drag-preview-design.md`).
4. **Project management**: remove a project with its preview and confirm code
   (`GET /api/projects/{name}/removal`, `DELETE /api/projects/{name}`, same texts as
   `src/tui/remove_box.rs` and `docs/superpowers/specs/2026-12-08-remove-project-design.md`);
   refresh the Claude setup (`POST /api/projects/{name}/agent-setup`); edit the playbook
   (`GET`/`PUT /api/projects/{name}/playbook`).
5. **Ticket plan and budget bar** in the ticket drawer (`GET /api/tickets/{p}/{n}/plan`; the budget
   comes with the plan, as in `src/tui/view/details.rs:177`).
6. **Usage meters and "$ today"** beside the project list (`GET /api/usage`,
   `GET /api/cost/today`), as `src/tui/view/usage.rs`.
7. **Toasts and browser notifications** for needs you, blocked, review, done and token expiry, with
   the terminal app's rules (`src/tui/toasts.rs`, `src/tui/notify.rs`,
   `docs/superpowers/specs/2026-12-04-token-refresh-keys-and-toasts-design.md`), driven by the
   SSE stream. Browser notifications use the Notification API and ask for permission only after a
   click on a "turn on notifications" control.
8. **Keys, search, jump box and keys overlay** as in the table above, with the setting to turn
   single-letter keys off.
9. **Image paste into the session pane** (`Ctrl-V`), finishing the partial row: the existing
   message-with-images route if it gives the same result as the terminal app's
   `POST /api/tickets/{p}/{n}/pane-image`, else that route.
10. **Token age** ("token stored N days ago, expires in M days") in the token dialog, if the API
    already returns what the terminal app shows (`src/tui/token_box.rs:246`); otherwise it moves to
    batch 2.

## Batch 2: server and web page

1. **MCP panel** (`M`): the call log (`GET /api/mcp/calls`, exists) plus register with Claude,
   start and stop osh's MCP server. Those are local command-line actions today
   (`millhouse mcp add`, `osh mcp start`); they get `/api` routes that run the same code as the
   terminal app's panel (`src/tui/mcp_panel.rs`).
2. **Shell in the ticket's sandbox** (`t`): a new websocket route like the session pane's
   (`/ws/terminal/{nonce}`), attaching to the shell the terminal app opens (`src/tui/tmux.rs`),
   shown in the same terminal component.
3. **Other computers**: list them (`GET /api/computers`, exists) and switch the board to one. Each
   computer serves its own page and token, so switching needs its own short design (tunnel or
   server-side relay). It is **not part of this work's plans**: it gets that separate design after
   batch 2 is done (agreed with the owner). The parity list marks it `later` with that reason.

## Parity test

A checked-in list (for example `docs/parity.toml` or a Rust/TypeScript table) of every terminal app
action (`Action` in `src/tui/input.rs`) with its web status: `key` plus the component that handles
it, or `n/a` with the reason from the non-goals. A Rust test fails when an `Action` variant is
missing from the list; a web test fails when a listed web key is not bound by the web key map.
Adding a terminal app action without deciding its web side then fails the build.

## Looks

Every new visual piece (agents view, usage meters, toasts, keys overlay, jump box, plan and budget,
drag preview on the web, MCP panel) is chosen from 2 to 4 mockups published in one artifact page,
drawn into a real capture of today's web board (a screenshot or its real markup and styles), with
today's screen beside the variants. The owner picks there before the piece is built.

## Decisions made after the builder check (the designer's calls; the owner may correct them)

- **Mockups and build order.** Logic and its tests (key map, toast rules, next ticket, usage maths,
  parity list) are built first. Each Svelte piece with a new look is built only after the owner
  picks its mockup; making the mockups is a step in the plan, right before that piece.
- **Platform keys.** `Ctrl-h/j/k/l` are bound only when the page detects macOS
  (`navigator.userAgentData?.platform`, falling back to `navigator.platform`). `Cmd-K` and `:` open
  the jump box everywhere (`Ctrl-K` too off macOS). Leaving the session pane: `Ctrl-]` (matched on
  `event.code === "BracketRight"`, so layouts that need AltGr for `]` still work), plus a visible
  "leave" button.
- **Moving cards.** The server's status route decides what is allowed, as it does for the terminal
  app; the web page shows the server's refusal text. Drag and drop and `H`/`L` move one lane, like
  the terminal app; the drawer's free status select stays as a web-only extra.
- **Rules ported, not shared.** The "next ticket that needs you" order and the toast and
  notification rules live in `src/tui/`; they are ported to TypeScript in `web/src/lib/` with tests
  that use the same cases as the Rust tests. The parity list names each ported rule with the Rust
  file it mirrors, so a change to one side shows up in review.
- **Parity list format.** JSON (`docs/parity.json`), read by a Rust test (`serde_json`, already a
  dependency) and a Vitest test (no new dependency). The web test checks that every key the list
  gives for the web is bound by the web key map, and that the key map binds nothing the list does
  not name.
- **Sandbox shell security.** The new shell websocket uses the same scheme as the session pane: a
  bearer-token `POST` hands out a one-time nonce, and `GET /ws/terminal/...`-style upgrade consumes
  it. It attaches to the same tmux session the terminal app's `t` uses (`src/tui/tmux.rs`), reused,
  not one per request. This route gives a shell, so its plan task gets a security review.
- **Conditional items 9 and 10.** The builder checks during the build; if the existing route does
  not give the terminal app's result, that item moves to batch 2 with the needed route.

## Left to the builder

- Where the key handling lives (one keymap module in `web/src/lib/` with tests is expected) and
  how parts get the focus.
- The order of tasks inside each batch, and how the work splits into plans.
- Exact component names and file layout, following the existing ones.
- The parity list's file format.
