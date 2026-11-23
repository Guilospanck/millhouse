# One sandbox per project, a worktree per ticket

Status: approved by the owner 2026-11-23. Date: 2026-11-23. Changes `design.md` (Runner: "one sandbox per ticket") and `2026-11-19-runner-design.md` (Prepare, `before`). Items marked **(my call)** are choices I made, not ones the owner made.

## Why

The owner wants one sandbox per project, and inside it a git worktree and branch per ticket (2026-11-23). Today every ticket gets its own sandbox (`mh-p-t-0007`) and its own osh repo provider. That costs a fresh clone, a fresh dependency install and a provider per ticket, and a leftover provider blocks a re-created sandbox (T-0001: `provider already exists`).

## Decisions

- One sandbox per project and context (owner, 2026-11-23).
- A worktree and branch `millhouse/<ticket id>` per ticket inside it (owner).
- Agents sharing a sandbox is accepted: each agent works only in its own worktree, as its instructions say; no extra fencing (owner: "agents follow their instructions").

## Approaches

- **A. Sandbox per project, worktree per ticket (chosen by the owner).** One clone, one provider, a warm build cache; tickets running together share the sandbox's CPU, memory and disk.
- B. Sandbox per ticket (today). Full isolation; a clone, install and provider per ticket.
- C. Sandbox per project, a full clone per ticket. Same sharing as A, more disk and slower starts, no gain over worktrees.

## Design

**Name.** `mh-<p|w>-<project slug>`. The slug is the project name lower-cased, with anything outside `a-z0-9-` turned into `-`. The gateway takes at most 19 characters, which leaves 14 for the slug. A longer slug becomes its first 9 characters, `-`, and 4 hex characters of a hash of the full name, so two long names do not collide **(my call)**. The context stays in the name, as today, so a project moved to another context never reuses the old credentials.

**Layout in the sandbox** **(my call)**:

```
/sandbox/<project>/                 the clone; stays on the default branch, nobody works here
/sandbox/tickets/<ticket id>/repo/  the ticket's worktree, branch millhouse/<ticket id>
/sandbox/tickets/<ticket id>/result.json, step-result.json, question.json, screenshots/
/sandbox/attachments/<ticket id>/   the ticket's attachments (read-only share, below)
/sandbox/.millhouse/                the Stop hook and its settings, shared by all tickets
```

Every file the runner reads today at a fixed `/sandbox/...` path (`RESULT_FILE`, `STEP_RESULT_FILE`, `QUESTION_FILE`, `SCREENSHOT_DIR`, `src/playbook.rs:22-30`) moves under the ticket's folder, so two tickets never read each other's results. The Stop hook gets the question path from a new `MILLHOUSE_QUESTION_FILE` variable, set by `STEP_SCRIPT` beside `MILLHOUSE_RESULT_FILE`. The agent's rules name the ticket's own paths.

**Prepare** (the `PREPARE_SCRIPT`, `src/playbook.rs:49`):
1. Write the hook files, which are the same for every ticket.
2. Take a sandbox-wide lock, because `git fetch` and `git worktree add` on one clone cannot run side by side. Use `flock` if the image has it, else a `mkdir` lock with a timeout **(my call; the builder checks which the image has)**.
3. Clone the repository if absent, else fetch.
4. Add the worktree if absent. The branch is the local branch if it exists, else `origin/millhouse/<id>`, else new from `origin/<default branch>`. Release the lock.
5. Clear the ticket's old result files and screenshots, and set the git identity in the clone as today.

Steps start in the worktree. Claude keeps its sessions per working folder, so `--resume` keeps working per ticket.

**Attachments.** osh fixes a share when it creates a sandbox and has no upload tool. The runner keeps a host folder per project, `<home>/shares/<project>/`. It copies each ticket's attachments into `<ticket id>/` there before the ticket's run, and shares that folder read-only as `/sandbox/attachments` when it creates the sandbox **(my call)**. Only tickets of that project, so one context, ever land there; no work file can reach a personal sandbox. The builder checks that files copied after the sandbox was created show up inside it, for both gateway drivers. If they do not, a sandbox made before the first attachment is re-created once, and the history says so.

**Running together.** The computer's `max_concurrent` limit is unchanged; tickets of one project may run side by side in its sandbox. The sandbox's CPU and memory come from the context's settings, as today.

**When a ticket ends.** The worktree is kept, as the sandbox is today, so retries and `t` (take over) find it. When a ticket moves to `done`, the runner removes its worktree, its `/sandbox/tickets/<id>/` folder and its local branch, and deletes `millhouse/<id>` on the remote if it is still there (GitHub may have deleted it on merge) (owner, 2026-11-23). The delete runs inside the sandbox (`git push origin --delete millhouse/<id>`) through the repo provider, so the runner still never holds a token; the builder checks the sandbox policy allows it. A failed delete is a history line, not a blocked ticket.

**Take over (`t`) and the live view.** `t` opens a shell in the project's sandbox, in the ticket's worktree (`src/tui/tmux.rs:60,76` use `sandbox_name(context, ticket)` today; they take the project instead).

**Old sandboxes.** None are left (owner, 2026-11-23). Their branches are on the remote, so a re-queued ticket picks its branch up in the project sandbox. Their three repo providers (`github-mh-p-t-000{1,2,3}-millhouse`) are still on the gateway, unused.

## Related, separate

- osh: when a sandbox's own repo provider already exists, osh reuses it (refreshing its token) instead of failing. Project sandboxes make this rare, but a re-created project sandbox would hit it the same way. Small change in `oh-my-openshell` (`run_plan`, `tui/core/src/ops.rs:966`).
- The blocked reason shown in full in the details part.

## Left to the builder

- Slug and hash function; the exact lock command; the exact prompt wording for the per-ticket paths.
- Tests: names (short, long, colliding long names, context in the name), the prepare script for a new branch, a local branch and a remote-only branch, two tickets' result files kept apart, the hook reading `MILLHOUSE_QUESTION_FILE`, the attachments copy, worktree, local and remote branch removal on `done` (remote already gone included), `t` opening the worktree.
