# All computers at once — design

Date: 2026-12-13. Status: direction approved by the owner (approach B), written for planning.

## Why

Today the terminal app (TUI) and the web page show one computer at a time: the projects part
lists the board computer ("this Mac" or one from `computers.toml`) and its projects, and
another computer is reached by switching (⌘K jump box, or `tui --computer NAME`), which
replaces the whole screen. The owner wants to see at a glance what every computer is working
on, without switching. It also lets the README screenshot show several computers.

## What the owner asked for

- The projects part and the agents part show every computer at once: this Mac first, then
  each computer of `computers.toml`, each as its own group with its projects and the agents
  working there.
- The board shows the project selected in the projects part, whichever computer it is on.
- The details part shows the selected ticket, as today.
- Nothing ever freezes: no key, draw or tick waits on a slow or unreachable computer.
- A computer that is off or cannot be reached shows its name, `off` and when it was last seen.
  It shows no old (cached) projects or tickets.
- Approach B: this Mac's server gathers every computer; both the TUI and the web page read only
  from this Mac's server.

## Proposals (calls made while writing; the owner can override)

1. The bottom line counts across all computers (`4 need you · 4 working · $x today`), so a
   question from an agent anywhere is never missed. `n` (next needs you) goes across computers
   too, switching the selected project when needed. Toasts and notifications for "needs you"
   come from every computer.
2. Every action (queue, move card, new ticket, answer, comment, open a session, playbook,
   GitHub token, remove project...) works on the computer of the selected project, as it
   works on the board computer today.
3. The web page gets the same view (parity with the TUI, as the owner asked before).
4. The usage block shows the usage of the selected project's computer, with that computer's
   name in its title when it is not this Mac. `$x today` in the bottom line is the sum over
   computers that answered.
5. `tui --computer NAME` stays, and only chooses which computer's first project is selected
   at start. Switching in the jump box becomes "select that computer's first project".
6. A computer's group header line shows its state: `local`, `ssh`, `connecting…`, `off · seen
   3 h ago`, or the reason it cannot be reached (`ssh needs a key`, `no millhouse there`,
   `setup isn't finished there`). The app keeps trying in the background (the existing
   backoff), and the rest of the screen stays live.

## Goals

1. One view of every computer in the projects and agents parts, kept live.
2. Selecting any project on any computer makes the board, details, session pane and actions
   use that computer.
3. Same in the TUI and the web page.
4. Works with remote computers that run an older millhouse: the gathering uses only routes
   remote servers already have (see "How it is built").

## Non-goals

- A board that mixes several projects or computers in one set of columns.
- Moving a ticket from one computer to another.
- Showing anything of a computer that is off (no cache).
- Running agents across computers, or any change to where tickets run.

## Anti-goals

- Freezing, as above. Also: one slow computer must not delay another computer's updates.
- No token of a remote computer may reach the browser, the TUI, a log or an error text (the
  rule `src/computers/remotes.rs` already holds).
- No new way for a request to reach a remote beyond today's allowed routes and methods
  (`allowed` in `src/computers/remotes.rs`).
- No ssh prompt or wait: links stay `BatchMode=yes`, as today.

## How it is built (approach B)

### This Mac's server

- It keeps a link (tunnel, remote token, event stream) to every computer of `computers.toml`
  for as long as it runs, not only while the web page uses one. It reconnects with the
  existing backoff (`src/backoff.rs`). The 5-minute idle close (`IDLE`) does not apply to
  these links. Adding or removing a computer (CLI, TUI, web, by hand) starts or stops its link,
  as removal already closes links today.
- For each computer it keeps a small summary in memory, built from routes every server has:
  `/api/projects`, `/api/tickets`, `/api/runner`, `/api/cost/today` (and this Mac's own data
  directly). It rebuilds a computer's summary when that computer's `/api/events` says
  `changed`, at most once per short interval. The summary holds what the projects and agents
  parts draw: the computer's state and last seen time, its projects with their counts (needs
  you, working, blocked), and its working and waiting tickets with step and try.
- New routes (they need this server's token and refuse a foreign `Origin`/`Host`, like the
  other computer routes):
  - `GET /api/overview`: every computer's summary, this Mac first, then `computers.toml`
    order.
  - `GET /api/overview/events`: a server-sent event stream that says which computer changed
    (`{"computer": "<name>"}`), including link state changes.
- Everything else (board, details, plan, live feed, runs, session terminal, actions) goes
  through the existing routes: this Mac's own routes, or `/api/computers/<name>/proxy/<path>`
  and `/ws/computers/<name>/terminal/<nonce>` for another computer. Those routes already
  exist for the web page.

### The TUI

- It talks only to this Mac's server (it already starts it when it is not running). It
  stops opening its own ssh tunnels; another computer's board goes through this Mac's server's
  relay routes. The left and agents parts read `/api/overview` and follow
  `/api/overview/events`. The board, details and session pane follow the selected project's
  computer, through the relay for another computer.
- The projects part draws one group per computer (header line with state, then its projects
  and working tickets, as today's single group does), and the usage block at the bottom.
- The agents part lists agents of every computer, grouped as `<computer> › <project>` (it
  already groups that way).

### The web page

- The same: the project list draws every computer's group from `/api/overview`; selecting a
  project points the board's requests at that computer's relay routes (the page already knows
  how to talk to another computer through them).

## Constraints

- Remote servers may be older: only today's routes are used on them.
- `src/computers/remotes.rs`'s rules hold unchanged (allowed routes, headers, token handling).
- The docs that describe one-computer-at-a-time (README "Other computers" and "Terminal app",
  `docs/parity.json`) are updated.

## Approaches considered

- **A. Each screen connects to every computer itself.** No server change, and `tui --computer`
  works without this Mac's server, but the gathering is written twice (Rust and Svelte) and
  the two drift.
- **B. This Mac's server gathers, both screens read from it (chosen).** Written once, the two
  screens stay the same, every computer stays live. Costs: the TUI needs this Mac's server
  (it already starts it), and links stay open while the server runs.
- **C. Live for the selected computer, others polled every few seconds.** Cheapest, but other
  computers lag by seconds, against the goal of seeing what each one is doing.

## Decisions after the builder check

1. **Which server keeps links open (call).** Only a server that has a watcher: the links to
   every computer start when a TUI or web page opens `/api/overview/events`, stay open while
   any watcher is connected, and close `IDLE` (5 minutes) after the last one leaves. A
   headless server on another computer, with nobody watching, opens no permanent tunnels (its
   `computers.toml` may list this Mac). Links opened only for relay requests keep today's
   idle rule.
2. **An older server already running (owner).** When `millhouse`, `tui` or `web` finds this
   Mac's server running but without `/api/overview` (an older build, e.g. after `brew
   upgrade`), it restarts it in the background and says so in one line, the same way
   `just restart-server` does (stop, then `serve --detach`); runs in progress resume when it
   starts. Without a terminal it does the same (it is not a question). The TUI's own switch
   and tunnel code can then go.
3. **Reachable, server not running (call).** Shown as `server not running` on the group's
   header line; `S` on that computer starts it (`serve --detach` over ssh), as today. `S` and
   the MCP panel jobs keep running their ssh commands from the TUI, as today; only the board's
   data moves behind this Mac's server.
4. **"Seen" time (call).** Kept in memory only, nothing written to disk. After this Mac's
   server restarts, a computer that has not been reached since shows plain `off`.
5. **The selected project's computer goes off (call).** The board, details and session pane
   clear at once (nothing old is shown) and the board says `<computer> is off`. The selection
   stays on that project; when the computer comes back, the board fills again. Keys that act
   on the board say `<computer> is off` instead of acting.

## Left to the builder

- The summary's exact JSON shape and the module layout.
- How often a summary may be rebuilt, and the request time limits (they must keep "never
  freeze" and "one slow computer does not delay others").
- How the TUI's existing switch, pending-connection and tunnel code is removed or reused.
- Test approach: fake remote servers in temp homes (as `src/computers` tests do), never real
  ssh; TUI render tests as in `src/tui/view/tests.rs`.
