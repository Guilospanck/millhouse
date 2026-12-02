# The pull request is opened last

Approved by the owner on 2026-12-02: "make the agent open the PR last"; the agent's own
session opens it (chosen over a plain `gh` call, for a richer description).

## Why

Today the agent opens the pull request inside its own step, and the playbook's `after`
steps (checks) run afterwards. So a PR exists while the ticket is still `working`, and a
PR stays open even when a later check fails and the ticket is blocked. The owner wants a PR
only for work that passed every check.

## Goals

- The `agent` step (and its retries, and follow-up runs) commits and pushes to the
  ticket's branch `millhouse/<id>` but does **not** open a pull request. Its rules say so
  (replace `RULE_PR`; keep "never merge"). It reports `step_done` `pass` without needing a
  `pr_url`. If it gives one anyway, it is ignored for passing (the last step decides).
- `check-result` no longer requires a pull request: it accepts the agent's `pass` report.
  (If that leaves it doing nothing useful, the builder may drop it from new plans; the
  saved one-line record of it, added in commit 464786d, must stay consistent either way.)
- A new built-in **last** step, named `pull request`, runs after every `after` step:
  a prompt to the same Claude session (the ticket's tmux session, like `instruction`
  steps) telling it to open the pull request for `millhouse/<id>` with `gh pr create`
  (a clear title and a description of what changed and how it was checked), or, if a pull
  request for the branch is already open (a follow-up run, a retry), to update its
  description if needed and not open another; then report `step_done` `pass` with the
  `pr_url`. Never merge.
  - It passes only with a `pr_url`; no `pr_url` (or `fail`) is a roadblock, handled like
    today's "agent gave no pull request" (on_roadblock steps, retry prompt, the checks and
    this step again; after the last retry the ticket is `blocked`).
  - Only when it passes does the ticket get its `pr_url` and move to `in_review`.
  - It is a Claude step: the agent's budget (model, effort, max_usd) applies, as do
    `max_secs`, steering, "ask before each step" and usage-limit pauses, like any prompt
    step. Its session slice is saved like other prompt steps.
- Retry and follow-up prompts: drop the wording that assumes a PR is already open during
  the run ("A pull request for the branch may already be open: update it ..."); a follow-up
  run's PR is updated by the last step.
- `millhouse playbook show` lists the new last step (`N. pull request (built-in)`), and the
  steps summary / runner `total` count it.
- README: the Runner and Playbooks sections describe the new order
  (prepare → before → agent → check-result → after → pull request) and that the PR is opened
  only after the checks pass.

## Constraints

- A run that started before this change (its plan is saved in the runner state with the
  old steps) must still load and finish with the steps it began with; do not make old
  saved plans fail to parse. A plan saved after the change has the new steps.
- Tests never touch `~/.config/millhouse`, real tickets, real tmux sessions, sandboxes or
  the owner's server on port 7878. Keep `just check` green.
- Work directly on `main` (the owner's rule): commit there, no branches or worktrees.

## Left to the builder

- Whether the new step is a new `Action`/`PromptKind` variant or a phase; the exact prompt
  wording (it must contain the rules above); the exact names of new types.
