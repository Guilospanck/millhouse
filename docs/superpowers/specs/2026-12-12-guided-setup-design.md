# Guided first-run setup — design

Date: 2026-12-12. Status: approved direction (owner), written for planning.

## Why

A new user who installs millhouse with Homebrew today has to chain about seven commands
(`millhouse setup`, `claude setup-token`, `osh mcp provider add claude-code`, `millhouse serve`,
`millhouse mcp add`, open the board, add a project), with nothing guiding them from one to the
next. Typing `millhouse` alone prints the command list. The owner wants the first run to be a
beautiful, step-by-step guided setup inside the terminal app (TUI), after which `millhouse`
simply opens the board.

## Goals

1. `millhouse` with no subcommand: if setup is not done, open the guided setup; when it is
   done (or once it finishes), open the TUI board, the same as `millhouse tui`.
2. `millhouse web`: open the board in the browser with the token in the link (what `just open`
   does today).
3. `millhouse setup`: opens the same guided TUI setup (owner's choice).
4. Every command that acts inside millhouse first runs a quick "is setup done" check. With a
   person at the keyboard it offers to finish setup (opening the guided setup at the missing
   step); without one it prints what is missing and how to fix it, and exits non-zero.
5. The guided setup does the outside work itself, inside the TUI, so the user never needs a
   second terminal. The one exception is getting the Claude token (`claude setup-token`), which
   the user runs elsewhere and pastes into a hidden field.

## Non-goals

- Using millhouse without osh. osh sandboxes are required (owner: "millhouse MUST be used with
  sandboxes"). There is no "board only" mode.
- Creating a project during setup. The last screen only tells the user they can now create a
  project (`N` on the projects part) and start working.
- Per-project GitHub tokens in setup. No project exists yet; they stay where they are today
  (the token box on a project row / blocked ticket).
- A web-based setup.

## Anti-goals

- A command run without a person (Claude running `millhouse mcp headers`, scripts, CI,
  `install.sh`, `just restart-server`) must never open a setup screen or wait for input.
- No secret on a command line, in a log, in millhouse's files, or on screen.
- Redoing steps that already passed.

## Steps

Required (setup is "done" only when all pass):

1. **osh sandboxes** — `osh setup` (OpenShell, container runtime, ssh). It asks its own
   questions; it runs in a live terminal pane embedded in the setup screen, the way the TUI
   already embeds agent sessions. Afterwards millhouse checks with `osh doctor`. The
   claude-code image not being built yet is shown as information (osh builds it on the first
   run), not a failure.
2. **osh MCP server** — running, and millhouse has saved its token (`osh-token`, 0600). Includes
   today's restart-when-osh-was-upgraded logic.
3. **attachments folder** — osh may share millhouse's shares folder with sandboxes
   (`mcp.allow_share`, `mcp.share_roots`), as today's `shares` check does.
4. **Claude for agents** — the `claude-code` provider has its credential. Done the same way
   millhouse stores GitHub tokens today (owner's choice): a masked, paste-only box like the
   TUI's GitHub token box (`src/tui/token_box.rs`), and the token reaches osh only on the stdin
   of `osh mcp provider add claude-code` (as `src/github_token.rs` does with
   `osh mcp secret set <NAME>`), never as an argument, never written or logged by millhouse.
   The screen tells the user to run `claude setup-token` in another terminal and paste what it
   prints. **To verify first:** that `osh mcp provider add` reads the credential from piped
   stdin the way `osh mcp secret set` does (osh's usage says "the credential is asked for,
   never an argument"; `src/setup.rs` notes osh's hidden prompt reads piped input when stdin is
   not a terminal). If it does not, fall back to running osh's own prompt in the embedded pane,
   like step 1, and say so in the plan.
5. **millhouse server** — running in the background (`serve --detach`, port from config).

Optional, each with "skip, do it later":

- **Connect your Claude** — `millhouse mcp add`. Skipping shows where to do it later (`M`
  then `r` on the board, or `millhouse mcp add`).

Done screen: lists what passed and what was skipped, then "Next, on the board: `N` on the
projects part creates a project, `N` on the board a ticket, `Q` queues it"; `enter` opens the
board.

## Look and keys (owner picked variant A)

Mockups: https://claude.ai/artifact/EYMcrqooYgPUYcu7UaM33g (variant A, all six screens).

- Left: a `setup` part in the projects part's place, listing the required steps, then
  `optional`, each with a state glyph (`·` not yet, `⠹` running, `◉` needs you, `✓` passed,
  `✕` failed, `–` skipped) and a `required ███░░ n/5` progress bar at the bottom.
- Right: the current step's part: what it does, what it will run, and its input or pane.
- Bottom hint line like the board's: `n of 5 required done`, `this Mac`, then the keys.
- Keys: `j/k` move between steps (look only), `enter` start / continue / store / connect,
  `s` skip (optional step only), `r` try again (failed step), `esc` back, `q` quit,
  `?` keys. In the embedded pane every key goes to osh; `ctrl-]` leaves the pane, as in agent
  sessions. Token box: paste only, typing off, `backspace` clears, `enter` stores, `esc` back.
- Same TUI theme, frames, fonts, spinner and card style as the board (`src/tui/theme.rs`).

## Resume and state

Setup records each step's result (passed, failed with the error text and time, skipped) in a
state file in the config folder, without any secret. On the next run it starts at the first
step that did not pass, shows last time's error and the commands it ran, and offers `r` try
again. Steps that passed are re-verified cheaply on entry; one that no longer holds (e.g. osh's
server stopped) goes back to "not yet".

## The quick check (every command)

- Must be fast: read the saved setup state and a few files (config, `osh-token`), plus at most
  one cheap local probe; never `osh doctor` or anything that can take seconds.
- Which commands check: every command that acts on millhouse (`tui`, `web`, `serve`, ticket
  and project commands, `computers`, `mcp add`...). Exempt: `mcp headers` (run by Claude),
  `--version`, `--help`, `stop`, `reset`, `setup` itself. The builder lists the final split in
  the plan.
- Interactive (stdin and stdout are terminals): "Setup isn't finished: <missing step>. Finish
  it now? [Y/n]" then opens the guided setup at that step; after it is done the original
  command continues.
- Not interactive: print the missing step and the fix (`run: millhouse setup`), exit non-zero.

## `millhouse setup` without a terminal

Builder's call, recorded here: `millhouse setup --yes`, or `millhouse setup` with no terminal,
keeps today's plain-text behaviour (used by `just restart-server`, `install.sh`, CI). Only the
interactive form opens the guided TUI.

## Approaches considered

- **Guided setup as a mode of the existing TUI** (chosen): same binary and look, reuses the
  embedded terminal pane, token box, theme and key handling; `millhouse`, `millhouse setup` and
  the quick check all open it.
- Line-by-line prompts in the shell (today's `setup`, or a prompt library): cheaper, but not
  the "beautiful TUI" the owner asked for, and `osh setup` would interleave with it.
- Setup in the web page: needs a server before setup can even start, and the browser cannot
  run `osh setup`.

## Also update

- The Homebrew formula's caveats (`scripts/render-formula`): "run `millhouse`".
- `install.sh`: it runs `millhouse setup` today; keep it working (non-interactive path or
  hand the user to `millhouse`).
- README: install section, the new `millhouse` / `millhouse web` behaviour, the check.
- `docs/parity.json` if anything web-facing changes (`millhouse web` only opens the page).

## Decisions after the builder check

These answer the questions a builder raised; each is marked as the owner's or as a call made
while writing (the owner can override).

1. **The embedded pane (owner's intent).** The owner wants everything inside the TUI, and picked
   variant A, which draws `osh setup` in a pane on the right. Today's `src/tui/pane.rs` only
   talks to a server's websocket, and no server exists yet at step 1. So this is new work: a
   local pane source that runs the program in a pseudo-terminal (`portable-pty`, already a
   dependency) and feeds the same terminal rendering the session pane uses. Do not suspend the
   TUI and hand over the real terminal.
2. **Step 4 either way (call).** The plan's first task verifies whether
   `osh mcp provider add claude-code` reads the credential from piped stdin, from osh's source
   or with a throwaway osh home, never by changing the owner's osh. Design step 4 so both
   outcomes fit: the token box when stdin works, otherwise osh's own hidden prompt in the local
   pane from decision 1, with the same instructions above it.
3. **Today's checks (call).** `osh_setup` is step 1; `osh_server`, `osh_server_age` and
   `osh_token` are step 2; `shares` is step 3; `provider` is step 4. `image` is information
   only, shown on step 4's result line and on the done screen ("built on the first run"); it
   never fails setup. `repo_secret` (per-project GitHub tokens) is not part of the guided
   setup or of "setup done", as in the non-goals. `millhouse setup --yes` keeps running every
   check it runs today, so the scriptable path does not lose anything.
4. **The quick check (call).** It trusts the state file for steps that passed, plus file
   checks (config, `osh-token`) and one probe: `osh` is on `PATH` (or the configured program
   exists). It does not re-run osh. Real re-verification happens when the guided setup opens.
   Anything that breaks later still surfaces as today's clear runtime errors (`runner off:
   <reason>` etc.).
5. **Plain `millhouse` without a terminal (call).** Setup not done: print the missing step and
   `run: millhouse setup` in a terminal, exit 1. Setup done: print the same message `tui` gives
   without a terminal, exit 1. Never print the command list as if nothing were wrong.
6. **Server and the check (call).** The check for `serve` covers steps 1 to 4 only, so the
   guided setup's own `serve --detach` (step 5) and `just restart-server` never loop.
   `millhouse`, `tui` and `web` start the server in the background when setup is done and the
   server is not running, the same as `serve --detach`, and say so in one line.
7. **`millhouse web` (call).** Opens the `board:` link (with the token in its `#token=` part)
   in the default browser and prints the link without the token part. `millhouse web --print`
   prints the full link instead of opening a browser (there is no `millhouse url` today; the
   justfile's `url` recipe reads the token file itself). With no browser available, `web`
   says so and points to `--print`.

## Left to the builder

- Module layout (a `src/tui/setup/` module reusing `src/setup.rs`'s checks is suggested).
- The exact state file name and format.
- The final list of commands that run the quick check.
- Test approach (fake osh/claude programs as `src/setup.rs`'s tests already do; TUI render
  tests like `src/tui/view/tests.rs`).
