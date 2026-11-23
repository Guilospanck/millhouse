# Terminal app: vim quit, starting the server, the MCP panel, other computers

Date: 2026-11-23. Follows `2026-11-21-terminal-app-design.md` (item 4).

## Why

After the first real use of `millhouse tui` the owner hit three gaps:

1. Quitting: `Q` works, but nothing on screen says so; the owner reached for Ctrl+C. The owner
   wants vim's `:q`.
2. The server stopped (it had been started with a 1 hour limit) and the app could only say
   "server not reachable, retrying...". The owner wants to start it from the app.
3. There are two MCP (Model Context Protocol) servers and no way to see or manage them:
   millhouse's own `/mcp` (Claude creates tickets through it) and osh's MCP server (the
   sandboxes). On 2026-11-23 `claude mcp get millhouse` said "No MCP server named millhouse",
   so Claude could not reach millhouse and nobody could see that.

The owner also wants all of this to keep working when the server runs on another computer.

## Facts (read in the code on 2026-11-23)

- `serve` listens on `127.0.0.1` only (`src/main.rs`, `Serve`). Port in `<home>/config.toml`,
  bearer token in `<home>/token`. `client::local()` reads both from local files.
- The jump box (`src/tui/forms.rs`, `JumpBox`, `JumpCmd`) opens on `:` or Cmd+K and lists
  commands, projects and tickets that match the typed text.
- `Q` quits (`src/tui/input.rs`); plain `q` queues the selected ticket. Checked: `Q` quits
  while the server is down.
- Claude's registration lives in the `justfile` (`mcp-add`, `mcp-remove`, `mcp-status`):
  `claude mcp add-json --scope user millhouse {"type":"http","url":".../mcp","headersHelper":
  "bash scripts/mcp-headers.sh <home>"}`. The helper prints `{"Authorization":"Bearer <token>"}`
  so the token never sits in argv or in Claude's config. It needs this repository checked out.
- osh: `osh mcp status` prints `MCP server: on, listening on 127.0.0.1:17800, 0 clients`;
  `osh mcp start|stop [--yes]` turns the service on and off. `src/setup.rs` already parses the
  status line (`mcp_on`).
- `/api/computers` returns one fixed entry, "this Mac".
- `M` and `S` are not bound in the app.

## Goals

- `:q`, `:wq`, `:q!`, `:qa`, `:x` + Enter quit the app.
- When the server is down, the app says so and `S` (or "start server" in the jump box) starts
  it in the background; it keeps running after the app quits.
- `M` (or "mcp" in the jump box) opens an MCP panel over the screen with, per computer: the
  millhouse server (address, up or down), Claude's registration on that computer (registered or
  not, register, remove), the last MCP calls the server handled, and osh's MCP server (on or
  off, address, clients, start, stop).
- All of the above works for a computer reached over SSH (Secure Shell), the same as for this
  Mac, including when that computer's server is down.
- The board can be pointed at another computer's server.

## Non-goals

- One board merging the tickets of several computers (item 8).
- Registering this Mac's Claude with another computer's millhouse (the token would have to
  cross machines; its own design later).
- Opening `serve` beyond localhost, or any new daemon or password.
- Managing Claude MCP servers other than `millhouse`.

## Approaches

- **A. Every management step is a `millhouse` command; the app runs it locally or over SSH**
  (chosen). Works while a server is down, needs only SSH keys the owner already has, and `just`
  uses the same commands.
- B. The server does all of it through its API. Ready for remote use, but empty exactly when
  the server is down, and a server cannot start itself. Rejected.
- C. Make `serve` listen on the VPN and call it directly. Needs firewall care, cannot start a
  stopped server, cannot run `claude mcp`. Rejected.

## Design

### 1. Vim quit

In the jump box, when the typed text (trimmed) is exactly one of `q`, `wq`, `q!`, `qa`, `qa!`,
`wqa`, `x`, Enter quits, before any ticket or project match. The results list shows a first row
`quit` for those inputs. `Q` stays. The bottom line gets `:q quit`. In the MCP panel and other
overlays, `:` is not special; `Esc` closes the overlay.

### 2. Commands (the contract between the app and a computer)

New subcommands in the main binary. Each runs on the computer it manages; every `--json` prints
one JSON object on stdout and nothing else there.

- `millhouse serve --detach`: start `serve` as its own background process (new session,
  stdin from `/dev/null`, stdout and stderr appended to `<home>/serve.log`), wait until
  `/api/health` (or the existing lightest route) answers or 10 s pass, print
  `{"started":true,"pid":N,"port":P}` or the reason it did not start. When `serve.lock` is
  held it starts nothing and says `already running`.
- `millhouse mcp status --json`:
  `{"server":{"running":bool,"port":P,"url":"http://127.0.0.1:P/mcp"},
    "claude":{"registered":bool,"scope":"user"|null,"points_here":bool},
    "osh":{"on":bool,"listen":"127.0.0.1:17800"|null,"clients":N|null,"error":null|"..."}}`.
  `claude` comes from `claude mcp get millhouse`; `points_here` is true when its URL is this
  computer's `/mcp`. A missing `claude` or `osh` program is an `error` text, not a failure.
- `millhouse mcp add` / `millhouse mcp remove`: what `just mcp-add` / `mcp-remove` do today,
  in Rust; the `justfile` recipes call these.
- `millhouse mcp headers [--home H]`: prints `{"Authorization":"Bearer <token>"}`. It replaces
  `scripts/mcp-headers.sh` as Claude's `headersHelper` (so no repository checkout is needed on a
  computer) and is how the app reads a remote computer's token (below).
- osh is driven with its own `osh mcp start --yes` / `osh mcp stop --yes`.

Every command gets a hard time limit in the app: 10 s for status, 20 s for start/stop/add/
remove, 15 s for `serve --detach`.

### 3. Computers and how commands reach them

`<home>/computers.toml` holds the list (not `tui.toml`: `Layout::save` rewrites that file); "this Mac" is always first and needs no entry:

```toml
[[computers]]
name = "mini"
ssh = "me@mini.local"        # what goes after `ssh`
millhouse = "millhouse"      # program on that computer (PATH of a non-login shell); optional
osh = "osh"                  # optional
claude = "claude"            # optional
```

A `Runner` runs a command line on a computer: locally it runs it directly; for an SSH computer
it runs `ssh -o BatchMode=yes -o ConnectTimeout=5 <ssh> -- <program> <args...>` with each
argument quoted for the remote shell. `BatchMode` means no password prompt ever hangs the app;
a computer that needs one shows "ssh needs a key" instead. Tests use a fake `ssh` on `PATH`.

### 4. The board on another computer

`millhouse tui --computer mini` (and "computer mini" in the jump box, which reconnects) points
the board at that computer:

1. `ssh … millhouse mcp status --json` gives the remote port.
2. The app opens a tunnel `ssh -N -o ExitOnForwardFailure=yes -o BatchMode=yes
   -o ServerAliveInterval=15 -L 127.0.0.1:<free local port>:127.0.0.1:<remote port> <ssh>`
   and keeps it as a child; it is killed when the app quits or switches computer, and reopened
   with the same 1, 2, 4, 8, 10 s backoff as the event stream when it dies.
3. The token: `ssh … millhouse mcp headers` on the remote side; the app reads the header from
   the pipe into memory. It is never in argv, on screen, in a log or in a file on this Mac.
4. `Api` then talks to `127.0.0.1:<free local port>` exactly as today.

The status line names the computer the board shows (`this Mac` or `mini`). `S` starts the
server of that computer.

### 5. Server down

When the board's computer is unreachable, the board says `server not running on <name>  S start
it` instead of `retrying...`. `S` runs `millhouse serve --detach` there (over SSH when remote),
shows `starting server...`, and the normal retry picks the server up. The app never stops a
server. "start server" is also in the jump box.

### 6. Recent MCP calls

`serve` keeps the last 50 MCP tool calls in memory (time, tool name, ticket id when the call
names one, ok or the error text; never arguments or bodies) and serves them at
`GET /api/mcp/calls` (bearer token, newest first). They are lost when the server stops. The
panel fetches them through the same tunnel as the board for the board's computer; for other
computers it shows only what `mcp status` gives.

### 7. The MCP panel

`M` or "mcp" opens it, `Esc` closes it. One block per computer, the board's computer first:

```
╭ mcp ──────────────────────────────────────────────── esc ╮
│ this Mac                                                  │
│ millhouse  http://127.0.0.1:7878/mcp        ● serving     │
│   claude   not registered          r register  x remove   │
│   recent calls                                            │
│   08:35:02  create_ticket   T-0003   ok                   │
│ osh        127.0.0.1:17800             ● on · 0 clients   │
│                                   s start  o stop (asks)  │
│ mini                                     ssh me@mini.local │
│ millhouse  not running                   S start           │
│ ...                                                       │
╰───────────────────────────────────────────────────────────╯
```

- `j`/`k` move between computers; the keys act on the selected one. The mouse can click a
  block and its key labels.
- `r` runs `millhouse mcp add`, `x` runs `millhouse mcp remove` (asks first), `s` runs
  `osh mcp start --yes`, `o` runs `osh mcp stop --yes` (asks first: running sandboxes need it),
  `S` starts that computer's millhouse server. After each, status is read again.
- Status is read when the panel opens and every 5 s while open, one command at a time per
  computer; a computer that does not answer shows its error text and does not block the others.
- Look 5 colours: `●` green `#9ece6a` for on/serving/registered, red `#f7768e` for off/not
  running, amber `#ff9e64` for "registered but points elsewhere" and for errors.

## Target for item 8 (owner, 2026-11-23)

The owner's goal for several computers is ONE millhouse server with one ticket list that sends
each ticket's agent to a chosen computer (or any free one) through osh's gateways (local, VM,
remote); those computers then need osh only, not millhouse. This design's `computers.toml` and
SSH runner are for managing and reaching millhouse servers; item 8 must be able to reuse the
same entries as places agents run (an entry names the computer; how agents reach it, osh
gateway or SSH, is a field item 8 adds), so nothing here may assume every computer runs
`millhouse serve`. The panel shows "no millhouse server" for such a computer, not an error.

## Builder-check answers (my calls, 2026-11-23)

1. `mcp status --json` reports `server.port` from that computer's `config.toml` (default 7878)
   even when the server is down. The app reads the token again on reconnect and after any 401.
2. Recent calls: one shared recorder (`Arc` ring buffer of 50) passed into `TicketTools::new`;
   every tool records through it. The ticket id is the one the call names, or for
   `create_ticket` the id it returns.
3. Computers live in `<home>/computers.toml`, read only by the app (never rewritten by it).
4. `mcp add` writes `headersHelper` as the absolute `current_exe()` path (canonicalised, quoted)
   plus `mcp headers --home <home>`. `mcp status` adds `claude.helper_ok`: false when the
   program in the helper no longer exists, shown amber with "r re-register". Registrations that
   still use `scripts/mcp-headers.sh` are left alone; they work.
5. `claude` state comes from `claude mcp get millhouse` (10 s limit): "No MCP server named" means
   not registered; otherwise the `URL:` line decides `points_here`; any other output is an
   `error` text. No reading of `~/.claude.json`.
6. `serve --detach` re-runs `current_exe() serve` with no time limit; the tickets folder comes
   from the saved config (`--tickets-dir` is passed through when given). It waits for an
   authenticated `GET /api/computers` (it runs on the computer, so it reads the token there)
   or 10 s.
7. Each computer entry may set `claude` as well as `millhouse` and `osh`; `millhouse mcp`
   calls the `claude` and `osh` it is told with `--claude P --osh P`, defaulting to `PATH`.
8. Outside the panel, `S` acts on the board's computer; inside, on the selected block. The
   board's computer is listed first and may be this Mac or another.

## Left to the builder

- Module layout (for example `src/mcp_admin.rs` for the commands, `src/tui/computers.rs` for
  the runner and tunnel).
- How a free local port is picked (bind port 0, read it, close it, hand it to `ssh`).
- Exact wording of messages, within the tone of the existing app.

## Checks the owner can run

- `:q` quits; `S` starts a stopped server; `M` shows `claude not registered`, `r` fixes it and
  `claude mcp get millhouse` agrees.
- With Remote Login on, a `[[computers]]` entry with `ssh = "localhost"` shows a second block
  and `millhouse tui --computer <that name>` shows the same board through the tunnel.
