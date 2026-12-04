# GitHub token refresh, arrow keys, a leaner bottom bar, and toasts

Approved 2026-12-04.

## Why

- The owner needs to put a new GitHub token on a project whenever they want (rotated on
  GitHub, revoked, early renewal). Today `t` on a project row in the terminal app opens the
  token box only when the token expires within 7 days or none is recorded
  (`TokenBox::for_project` in `src/tui/token_box.rs`); otherwise there is no way in.
- The bottom bar repeats keys the screen already shows (`[`, `-`, `]` are in each part's
  top border) and names `j/k`, while the arrow keys do nothing outside the jump box.
- Status changes happen in the background (an agent needs you, a ticket is blocked, in
  review, done, a token is about to expire) and are easy to miss. The owner wants toasts
  like herdr's: a small box in the top-right corner, plus a macOS notification when the
  terminal is not in front.

## Goals

1. **Token box any time.** `t` on a project row (left part focused, no ticket selected)
   opens the token box for any project whose repo is on GitHub, whatever the token's age.
   When the token is fine, the box's reason line reads `token stored N days ago, expires in M days`
   (from `github_token.days_left`, 30-day assumption: N = 30 - M); with no record it keeps
   today's "missing" wording, and within 7 days today's "expiring" wording. Saving works as
   today (`POST /api/projects/{name}/github-token`).
2. **Jump command.** The jump box lists `github token for <project>` in its Project section
   for the selected project when it is on GitHub. It opens the same box.
3. **Bottom bar.**
   - On the left part (projects), the hint shows `t github token` when the selected project
     row is on GitHub and no ticket is selected.
   - `[`, `-`, `]` are removed from the global hint. `n next needs you` and `⌘K jump` stay.
   - Every `j/k` pair is removed from the hints (`move`, `card`, `scroll`, `step`, `agent`,
     `computer`).
   - The `?` key list still documents everything, arrows included.
4. **Arrow keys.** Everywhere `j`/`k` moves (projects, board cards, details scroll and
   steps, the agents list, the MCP panel's computer list, the reader), ↑/↓ do the same.
   ←/→ do what `h`/`l` do (change lane). `j`/`k`/`h`/`l` keep working. Arrows with ctrl or
   shift are left alone. Inside the agent's session every key still goes to Claude; overlays
   with their own arrow handling (jump box, forms, answer box) keep it.
5. **Toasts in the terminal app.** A toast appears in the top-right corner, over the parts,
   when, compared with the previous ticket list or project list:
   - a ticket becomes `needs_you`: `<id> needs you: <title>`;
   - a ticket becomes `blocked`: `<id> blocked: <reason>` (the GitHub token case included);
   - a ticket becomes `in_review`: `<id> in review: <title>`;
   - a ticket becomes `done`: `<id> done: <title>`;
   - a project's token enters the 7-day window: `GitHub token for <project> expires in N days` (once per project
     per run of the terminal app).

   No ticket toast for the first list loaded at start (a token expiry toast does show at
   start, once per project per run), for a ticket that changed because of a key
   the owner pressed in this terminal app in the last 5 seconds, or for a ticket that
   disappears. At most 3 toasts show at once, newest on top; each lasts 6 seconds; more
   wait in a queue. Clicking a toast selects that ticket (board and details follow) or
   that project; `esc` with no overlay open closes all toasts. Colors follow the theme:
   needs you and blocked in the attention color, in review and done in the calm one.
6. **macOS notifications.** When the terminal app knows its window is not in front, each toast
   is also posted as a macOS notification (title `millhouse`, the toast text as the body),
   through `osascript -e 'display notification ...'` with the text passed as an argument,
   never spliced into the script. Focus is known from terminal focus events (crossterm's
   `EnableFocusChange`). Until a focus event arrives, the window counts as in front (no
   macOS notification), so a terminal or tmux without focus events never spams.
   The README says tmux needs `set -g focus-events on`. Off macOS nothing is posted.

## Non-goals

- No web page changes (no project view there to hang a button on).
- No sounds; no click-to-focus from the macOS notification (osascript cannot do it).
- No settings for toasts in this change.

## Approaches

The token change reuses the existing box and endpoint; only the gate changes. Toasts are
computed in the terminal app by diffing the ticket and project lists it already reloads
(`take!(t, set_tickets)` in `src/tui/run.rs`), rather than adding a new server event:
the app already gets every change, and a server-side notifier would need a new stream for
one client. A desktop notifier crate was dropped for `osascript`, which the app already
uses for the clipboard.

## Left to the builder

- Toast width (fits the text up to about 50 columns, wrapped to 2 lines at most).
- Where "a key the owner pressed" is recorded (a map of ticket id → time on `Ui` set by the
  actions that change a ticket's status: queue, unqueue, move, hand back, answer).
