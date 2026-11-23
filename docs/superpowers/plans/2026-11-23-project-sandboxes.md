# Project Sandboxes Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** One osh sandbox per project and context, with a git worktree and branch per ticket inside it; a ticket moved to `done` loses its worktree, local branch and remote branch.

**Architecture:** `sandbox_name` takes the project instead of the ticket. Every per-ticket file the runner reads moves from fixed `/sandbox/...` paths into `/sandbox/tickets/<id>/`, described by one `TicketFiles` value that `SavedPlan` carries (old saved plans keep the old root, so a restart mid-run still reads the right files). The prepare script clones once per sandbox and adds a worktree per ticket under a lock. Attachments go through one read-only share per sandbox that the runner fills per ticket. A runner pass cleans up `done` tickets.

**Tech Stack:** Rust (existing crate), osh MCP (`sandbox_apply`, `sandbox_exec`), POSIX `sh` scripts run in the sandbox, git worktrees.

**Spec:** `docs/superpowers/specs/2026-11-23-project-sandboxes-design.md`

## Checked facts

Date: 2026-11-23. `osh --version`: osh 0.7.2. `openshell --version`: openshell 0.1.9. Sandboxes made with `osh sandbox create --spec F --gateway G --allow-share` (image `claude-code:latest`, repo grant `MILLHOUSE_GITHUB_TOKEN`, read-only share of a scratch folder); all deleted afterwards.

- (a) File added to a share after creation is visible inside:
  - `openshell-vm`: YES. Added `b.txt` on the host after create, then `osh sandbox exec mh-probe-vm --gateway openshell-vm -- sh -c 'ls /sandbox/attachments; cat /sandbox/attachments/b.txt'` gave `"stdout":"a.txt\nb.txt\nsecond\n"`.
  - `openshell-docker`: NOT TESTABLE here. Create fails before the share is used: `ControlSupervisorStartFailed: create Docker supervisor staging container: Docker responded with status code 404: No such image: sha256:f1ec231b...` (the gateway's supervisor image is missing; unrelated to the share). Needs the owner to fix that gateway, or accept vm only. The docker bind mount is the same kind of mount (`driver-config-json` `docker.mounts` type `bind`), but this is unverified.
- (b) `flock` in `claude-code:latest`: YES. `command -v flock` printed `/usr/bin/flock`.
- (c) Push and delete of `millhouse/probe` from a sandbox with the repo grant: YES. `git push origin millhouse/probe` gave `* [new branch] millhouse/probe -> millhouse/probe`; `git push origin --delete millhouse/probe` gave `- [deleted] millhouse/probe`; `git ls-remote --heads https://github.com/Guilospanck/millhouse millhouse/probe` printed nothing afterwards.
- (d) `openshell sandbox connect` runs a command: NO. Usage is `openshell sandbox connect [OPTIONS] [NAME]`; its only options are `--editor` and the gateway flags. For a shell in a folder use `openshell sandbox exec [OPTIONS] [SANDBOX] -- <COMMAND>...` with `--workdir <WORKDIR>` and `--tty`, for example `openshell sandbox exec -n NAME --tty --workdir /sandbox/proj -- bash -l`.


## Global Constraints

- Sandbox name: `mh-<p|w>-<slug>`, at most `SANDBOX_NAME_MAX` = 19 characters; slug = project lower-cased, every char outside `a-z0-9-` → `-`; a slug over 14 chars → its first 9 chars + `-` + 4 lower-case hex chars of a hash of the full project name.
- Layout: clone `/sandbox/<project>`; ticket folder `/sandbox/tickets/<id>/` holding `repo/` (worktree, branch `millhouse/<id>`), `result.json`, `step-result.json`, `question.json`, `screenshots/`; attachments `/sandbox/attachments/<id>/`; hook files stay in `/sandbox/.millhouse/`.
- The runner never calls the `openshell` CLI and never holds a repository token: everything in the sandbox goes through osh's `sandbox_exec`.
- Ticket-derived values are never part of a script's text: positional arguments only (as `PREPARE_SCRIPT` and `STEP_SCRIPT` do today).
- A work attachment must never reach a personal sandbox: the share folder is per sandbox name, and the name holds the context.
- A failed remote branch delete is a history line, never a blocked ticket.
- Work on a branch `project-sandboxes`, not on `main`. Run `cargo fmt`, `cargo clippy --all-targets` (no warnings) and `cargo test` before each commit.

## Review Focus

- Two tickets of one project admitted in the same tick both run prepare at once: the lock must serialise fetch and `worktree add`, and both must end with their own worktree (Task 4 test `prepare_lock_serialises_two_runs`).
- A prepare killed mid-way (osh restart, timeout) must not leave a lock that hangs every later prepare: `flock` frees itself; the `mkdir` fallback breaks a lock older than 600 s (Task 4 test `stale_mkdir_lock_is_broken`).
- A ticket re-queued after its `done` cleanup deleted its branches starts a fresh branch from the default branch, not an error (Task 4 test `prepare_new_branch_when_none_exists`).
- A server restart with an in-flight record written before this change must keep reading `/sandbox/result.json` etc. (Task 3 test `saved_plan_without_ticket_dir_uses_legacy_root`).
- Two long project names with the same first 9 chars get different sandboxes (Task 2 test `long_names_with_same_start_differ`).

---

### Task 1: Check the four facts the design rests on

No code. The implementer runs these on the host and writes the answers at the top of this plan under "Checked facts", with the date and osh/OpenShell versions. Stop and report to the owner if (a) or (c) is "no".

- [ ] **Step 1:** Create a throwaway sandbox through osh with a share: `osh mcp` tool `sandbox_create` (or `osh` CLI equivalent) with `share: {"path": "<scratch>/attachments", "rw": false}`. Then copy a new file into `<scratch>/attachments/` and `cat` it from inside with `sandbox_exec`. **(a)** Does a file added after creation show up? Check on the active gateway (`openshell-vm`) and on `openshell-docker`.
- [ ] **Step 2:** In that sandbox (image `claude-code:latest`): `command -v flock`. **(b)** Is `flock` there?
- [ ] **Step 3:** In a sandbox with millhouse's repo grant, push a test branch `millhouse/probe`, then `git push origin --delete millhouse/probe`. **(c)** Does the policy allow the delete?
- [ ] **Step 4:** `openshell sandbox connect --help`. **(d)** Can `connect` run a command (to start the shell in a folder)?
- [ ] **Step 5:** Delete the throwaway sandboxes with osh's `sandbox_delete` (it also drops their providers). Confirm with `openshell sandbox list`. Commit the plan file with the facts.

### Task 2: Sandbox name per project

**Files:**
- Modify: `src/runner.rs:293-306` (`sandbox_name`), `src/runner.rs:1324` (caller in `drive`)
- Modify: `src/tui/tmux.rs:52-80` (`get_argv`, `shell_argv`) and their callers in `src/tui/actions.rs`
- Test: `src/runner.rs` tests (replace `sandbox_name_holds_context_and_lowercased_id`, line 2887), `src/tui/tmux.rs` tests

**Interfaces:**
- Produces: `pub fn sandbox_name(context: Context, project: &str) -> String`; `fn slug(project: &str) -> String` (private); `get_argv(project: &str, context: Context)`, `shell_argv(ticket: &str, project: &str, context: Context)` (the window stays named after the ticket).

- [ ] **Step 1: Failing tests**

```rust
#[test]
fn sandbox_name_is_per_project_and_context() {
    assert_eq!(sandbox_name(Context::Personal, "millhouse"), "mh-p-millhouse");
    assert_eq!(sandbox_name(Context::Work, "millhouse"), "mh-w-millhouse");
    assert_eq!(sandbox_name(Context::Personal, "My_App.v2"), "mh-p-my-app-v2");
}

#[test]
fn long_names_with_same_start_differ() {
    let a = sandbox_name(Context::Personal, "elyria-admin-dashboard");
    let b = sandbox_name(Context::Personal, "elyria-admin-backend");
    assert_ne!(a, b);
    for n in [&a, &b] {
        assert!(n.len() <= SANDBOX_NAME_MAX, "{n}");
        assert!(n.starts_with("mh-p-elyria-ad-"), "{n}");
    }
    assert_eq!(a, sandbox_name(Context::Personal, "elyria-admin-dashboard")); // stable
}
```

Plus in `tmux.rs`: `shell_argv("T-0007", "millhouse", Context::Personal)` ends with `"mh-p-millhouse"` and has `-n T-0007`.

- [ ] **Step 2:** `cargo test --lib sandbox_name long_names tmux` → FAIL (signature).
- [ ] **Step 3:** Implement. Hash: FNV-1a 32-bit over the full project name's bytes, low 16 bits as 4 hex chars. Update the doc comment (context still in the name for the credentials reason). `drive` passes `project`; TUI callers pass the ticket's `project` (a ticket without one: flash "ticket has no project").
- [ ] **Step 4:** Tests pass; fmt, clippy, full `cargo test`.
- [ ] **Step 5:** Commit `Runner: one sandbox per project, named mh-<p|w>-<project>`.

### Task 3: Per-ticket file paths

**Files:**
- Modify: `src/playbook.rs` (constants at 22-39, `STEP_SCRIPT` at 90, hook text in `PREPARE_SCRIPT` at 57-66, `step_argv`/`claude_argv`/`agent_steps`/`Resolver`, `build_plan`, `legacy_plan`, prompts, `without_question_rule`, `judge_verdict` messages at 602-622, `SavedPlan` at ~126)
- Modify: `src/runner.rs` (`step_result_file` 458, `read_result` 2514, question read 1638, verdict read 1616, `collect_screenshots` 2368)
- Test: `src/playbook.rs` tests, `src/runner_state.rs` tests

**Interfaces:**
- Produces in `src/playbook.rs`:
  - `pub struct TicketFiles { pub dir: String }` with `pub fn for_ticket(id: &str) -> Self` (`/sandbox/tickets/<id>`), `pub fn legacy() -> Self` (`/sandbox`), and `result()`, `step_result()`, `question()`, `screenshots()`, `worktree()` (`<dir>/repo`), each `-> String`.
  - `SavedPlan.ticket_dir: String`, `#[serde(default = "legacy_ticket_dir")]` returning `"/sandbox"`; `impl SavedPlan { pub fn files(&self) -> TicketFiles }`.
  - `build_plan(...)` unchanged signature; it sets `ticket_dir` from `t.id` and `project_dir` to `files.worktree()`.
  - Rule texts become `fn rule_result(f: &TicketFiles) -> String`, `rule_verdict`, `rule_question` (same wording, the ticket's paths).
  - `STEP_SCRIPT` positional args: `$1` result file, `$2` question file, `$3` folder, then the command; it exports `MILLHOUSE_RESULT_FILE` and `MILLHOUSE_QUESTION_FILE`.
  - Hook: question path is `${MILLHOUSE_QUESTION_FILE:-/sandbox/question.json}`.
  - `RESULT_FILE`, `STEP_RESULT_FILE`, `QUESTION_FILE`, `SCREENSHOT_DIR` constants are removed (the legacy values live in `TicketFiles::legacy()`); `runner.rs` re-export at line 40 goes.
- Runner readers take `&TicketFiles` (from `plan.files()`), e.g. `async fn read_result(&self, sandbox: &str, f: &TicketFiles) -> End`, `fn step_result_file(step: &PlanStep, f: &TicketFiles) -> String`.

- [ ] **Step 1: Failing tests**

```rust
#[test]
fn ticket_files_live_under_the_ticket_folder() {
    let f = TicketFiles::for_ticket("T-0007");
    assert_eq!(f.result(), "/sandbox/tickets/T-0007/result.json");
    assert_eq!(f.step_result(), "/sandbox/tickets/T-0007/step-result.json");
    assert_eq!(f.question(), "/sandbox/tickets/T-0007/question.json");
    assert_eq!(f.screenshots(), "/sandbox/tickets/T-0007/screenshots");
    assert_eq!(f.worktree(), "/sandbox/tickets/T-0007/repo");
    assert_eq!(TicketFiles::legacy().result(), "/sandbox/result.json");
}

#[test]
fn saved_plan_without_ticket_dir_uses_legacy_root() {
    // a record from before this change: JSON with no "ticket_dir"
    let p: SavedPlan = serde_json::from_value(/* existing fixture minus ticket_dir */).unwrap();
    assert_eq!(p.files().question(), "/sandbox/question.json");
}

#[test]
fn build_plan_points_steps_and_prompt_at_the_ticket() {
    let p = build_plan(/* ticket T-0007, project "app" */);
    assert_eq!(p.project_dir, "/sandbox/tickets/T-0007/repo");
    assert!(p.agent_prompt.contains("/sandbox/tickets/T-0007/result.json"));
    assert!(p.agent_prompt.contains("/sandbox/tickets/T-0007/question.json"));
    // the agent step's argv passes result, question, folder in that order
    let argv = /* argv of the agent step */;
    let at = argv.iter().position(|a| a == STEP_SCRIPT).unwrap();
    assert_eq!(argv[at + 2..at + 5], ["/sandbox/tickets/T-0007/result.json",
        "/sandbox/tickets/T-0007/question.json", "/sandbox/tickets/T-0007/repo"]);
}
```

Extend the existing hook test (`playbook.rs:957`, which runs the hook text with `sh`): with `MILLHOUSE_QUESTION_FILE` set to a temp path holding a file, the hook exits 0; with it set to a missing path and no result file, exit 2. Update `answer_argv` tests (1111-1155) for the shifted positions if they index into `STEP_SCRIPT` args. `without_question_rule` must still strip the (now per-ticket) question rule: test with a `build_plan` prompt.

- [ ] **Step 2:** `cargo test --lib playbook runner_state` → FAIL.
- [ ] **Step 3:** Implement. `legacy_plan` uses `TicketFiles::legacy()` and the old root `project_dir` `/sandbox/<project>` so a pre-playbook record behaves exactly as before.
- [ ] **Step 4:** Full `cargo test` passes (runner tests with fake osh: update the paths they `cat`).
- [ ] **Step 5:** Commit `Runner: each ticket's result, question and screenshots in its own folder`.

### Task 4: Prepare: one clone, a worktree per ticket, under a lock

**Files:**
- Modify: `src/playbook.rs:43-84` (`PREPARE_SCRIPT` and its comment), the prepare step in `build_plan` (argv)
- Test: `src/playbook.rs` tests (script tests at 852-930 run pieces with `sh`; add a git-backed test)

**Interfaces:**
- Consumes: `TicketFiles` (Task 3).
- Produces: prepare argv `["sh","-c",PREPARE_SCRIPT,"sh", project, repo_url, branch, ticket_dir]`.

Script order (exact behaviour; wording of the code is the implementer's):
1. Write the hook files (as today).
2. `case "$1"` name check (as today). `case "$4" in /sandbox/tickets/*) ;; *) exit 2;; esac`.
3. Lock `/sandbox/.millhouse/git.lock`: `flock` (fd 9, wait up to 300 s) when `command -v flock` succeeds; else `mkdir` lock, retry each second for 300 s, and remove a lock dir older than 600 s first (`find ... -mmin +10`). Release on exit (`trap`).
4. Clone `$2` to `/sandbox/$1` if no `.git`, else `git -C ... fetch origin --prune`. Git identity as today, in the clone.
5. Worktree at `$4/repo` if absent: `git worktree prune` first; branch = local `$3` if it exists, else `origin/$3` tracked, else new from `origin/HEAD`. If the worktree exists, leave it (a retry keeps its work).
6. Release the lock. Then `rm -f $4/result.json $4/step-result.json $4/question.json`, `rm -rf $4/screenshots && mkdir -p $4/screenshots`.

- [ ] **Step 1: Failing tests** (run the real script with `sh` against a local bare repo standing in for the remote; `/sandbox` replaced by a temp root through an env var the test sets, e.g. the script reads `${MILLHOUSE_ROOT:-/sandbox}` **(implementer's call how, as long as production text uses `/sandbox`)**):
  - `prepare_new_branch_when_none_exists`: worktree created on `millhouse/T-1` at `origin/HEAD`.
  - `prepare_uses_remote_branch`: bare repo has `millhouse/T-1` with a commit; the worktree has that commit.
  - `prepare_keeps_an_existing_worktree`: second run leaves an untracked file in the worktree in place.
  - `prepare_lock_serialises_two_runs`: two scripts for `T-1` and `T-2` started together both exit 0 with their own worktree.
  - `stale_mkdir_lock_is_broken`: with `flock` hidden from `PATH` and a lock dir aged 11 minutes (`touch -d`), the script exits 0.
  - `prepare_clears_only_its_ticket_files`: `T-2`'s `result.json` survives `T-1`'s prepare.
- [ ] **Step 2:** Run them → FAIL.
- [ ] **Step 3:** Implement the script and the argv.
- [ ] **Step 4:** Tests pass; full `cargo test`.
- [ ] **Step 5:** Commit `Runner: prepare clones once per sandbox and adds a worktree per ticket`.

### Task 5: Attachments through one share per sandbox

**Files:**
- Modify: `src/runner.rs:1290-1308` (`attachments`), `src/runner.rs:1340-1365` (`drive`: share always set; the "reused sandbox keeps the share" note goes)
- Modify: `src/playbook.rs` `AttachmentNote::Provided { dir }` users (prompt text names `/sandbox/attachments/<id>`)
- Test: runner tests with the fake osh

**Interfaces:**
- Produces: `fn share_dir(&self, sandbox: &str) -> PathBuf` = `<home>/shares/<sandbox>/attachments` (osh mounts a share at `/sandbox/<basename>`, so this lands at `/sandbox/attachments`); `fn stage_attachments(&self, t: &Ticket, sandbox: &str) -> io::Result<AttachmentNote>` copies `<store>/<id>.attachments/*` into `<share_dir>/<id>/` (replacing what was there), mode 0700 folders.

- [ ] **Step 1: Failing tests**
  - `every_sandbox_spec_carries_its_share`: `drive` for a ticket with no attachments still sends `spec.share = {"path": ".../shares/mh-p-proj/attachments", "rw": false}`.
  - `attachments_are_copied_under_the_ticket_id`: after the run, `<home>/shares/mh-p-proj/attachments/T-1/<file>` exists with the same bytes; the prompt says `/sandbox/attachments/T-1`.
  - `work_and_personal_shares_differ`: a work ticket of a project with the same name uses `shares/mh-w-proj/...`.
  - The `no-attachments` tag: nothing copied, prompt says files were left out (existing behaviour kept).
- [ ] **Step 2:** FAIL. **Step 3:** Implement (if Task 1 (a) found late files invisible on a driver, stop and report; do not build the re-create fallback without the owner). **Step 4:** pass. **Step 5:** Commit `Runner: attachments through one read-only share per sandbox`.

### Task 6: Clean up `done` tickets

**Files:**
- Modify: `src/playbook.rs` (new `pub const CLEANUP_SCRIPT: &str`)
- Modify: `src/runner.rs` (`tick` at 793 calls `self.clean_done().await` first; new `async fn clean_done(&self)`)
- Test: runner tests with fake osh; script test with `sh` + local bare repo as in Task 4

**Interfaces:**
- `CLEANUP_SCRIPT` args: `$1` project, `$2` branch, `$3` ticket dir. Under the same lock as prepare: `git worktree remove --force $3/repo` (missing is fine), `git branch -D $2` (missing is fine), `rm -rf $3`; then, outside the lock, if `git ls-remote --exit-code --heads origin $2` finds it, `git push origin --delete $2`. Exit 0 all done, exit 3 remote delete failed (stderr says why), exit 2 bad arguments.
- `clean_done`: for each `done` ticket with a project and context whose history has a runner `started` entry and no `runner: cleaned up` entry after its last `→ done` entry: if `sandbox_list` lacks the project sandbox, comment `runner: cleaned up (sandbox gone; branch left on the remote)`; else `exec_wait` the script, then comment `runner: cleaned up` (exit 0) or `runner: cleaned up; remote branch not deleted: <stderr head>` (exit 3). An osh error leaves no comment, so the next tick retries. At most 3 tickets per tick **(my call: keeps a tick short)**.

- [ ] **Step 1: Failing tests**
  - `cleanup_script_removes_worktree_and_both_branches` (sh + bare repo): afterwards no worktree, no local branch, `ls-remote` finds nothing.
  - `cleanup_script_with_remote_already_gone_exits_0`.
  - `done_ticket_is_cleaned_once`: two ticks → one `exec_wait` of `CLEANUP_SCRIPT`, one history line.
  - `done_again_after_reopen_cleans_again`: done → cleaned → backlog → queued → done → a second cleanup.
  - `remote_delete_failure_is_a_history_line_not_blocked`: fake exit 3 → status stays `done`, comment names the reason.
  - `osh_down_leaves_it_for_the_next_tick`.
- [ ] **Step 2:** FAIL. **Step 3:** Implement. **Step 4:** pass. **Step 5:** Commit `Runner: a done ticket loses its worktree and branches`.

### Task 7: Take over opens the ticket's worktree

**Files:**
- Modify: `src/tui/tmux.rs` `shell_argv` (Task 2 signature)
- Test: `src/tui/tmux.rs` tests

- [ ] **Step 1: Failing test** `shell_argv_starts_in_the_worktree`: if Task 1 (d) found that `connect` runs a command, the argv ends with that command running `cd /sandbox/tickets/T-0007/repo && exec "${SHELL:-sh}" -l` (the path from `TicketFiles::for_ticket(..).worktree()`); else the window name is `T-0007` and the test asserts the bottom-line flash text `shell in mh-p-millhouse; the ticket is in /sandbox/tickets/T-0007/repo` set by the `t` action.
- [ ] **Step 2:** FAIL. **Step 3:** Implement. **Step 4:** pass. **Step 5:** Commit `TUI: take over starts in the ticket's worktree`.

### Task 8: Docs

**Files:**
- Modify: `README.md` (runner paragraph at line 50: one sandbox per project and context, a worktree per ticket, cleanup on `done`), `design.md` (Runner bullets at 48, 51, 99: point at the new design), `src/runner.rs` doc comments that still say "the ticket's sandbox".

- [ ] **Step 1:** `grep -n "per ticket\|ticket's sandbox\|mh-p-t-" README.md design.md src/*.rs src/tui/*.rs` and fix each hit that describes the old model (tests that check legacy records keep theirs).
- [ ] **Step 2:** Commit `Docs: project sandboxes`.
