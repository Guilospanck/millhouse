//! Session control in the sandbox: the files `prepare` installs, the scripts and argv
//! builders for the ticket's tmux session, the control files `mh.py` reads, the event
//! tail and session-file slices, and [`SessionCtl`], which runs them through osh.
//!
//! No ticket text is ever part of a script's text: every value is a positional argument,
//! and the scripts check the ticket id, the ticket folder and the session UUID again
//! before using them. Ticket text (a prompt, an owner's message) only ever goes in as one
//! argument that a script writes to a file, never through a shell's parsing.

use std::sync::Arc;

use serde_json::json;

use crate::osh::{ExecResult, OshClient, OshError, OshTransport, PROBE_OFFSET};
use crate::playbook::TicketFiles;
use crate::playbooks::Budget;
use crate::session_events::{EVENT_LINE_MAX, Stamped, is_uuid, parse_line};
use crate::ticket_id::{FLAT_MAX, TicketId};

/// The reporter, hooks, `/next` body and slicer, written by `prepare` to [`MH_PATH`].
pub const MH_PY: &str = include_str!("../sandbox/mh.py");
/// The version of the reporter in [`MH_PY`]: `REPORTER_VERSION` there, which its server
/// (`mh.py mcp`) writes to the session's [`reporter_path`] when it starts. The server is
/// one process per Claude session that keeps the code it loaded, so a session alive
/// across an upgrade keeps the old reporter; the runner resumes such a session before it
/// gives it a step. Bump both whenever the reporter's tool contract changes (its tools,
/// their arguments, or what a step's kind makes them accept or refuse).
pub const REPORTER_VERSION: &str = "2";
pub const MH_PATH: &str = "/sandbox/.millhouse/mh.py";
pub const SESSION_SETTINGS: &str = "/sandbox/.millhouse/session-settings.json";
pub const MCP_CONFIG: &str = "/sandbox/.millhouse/mcp.json";
pub const PLUGIN_DIR: &str = "/sandbox/.millhouse/plugin";
/// The user command file in the sandbox's Claude home (`HOME` is `/sandbox` there), which
/// makes `/next` a command (ruling C5).
pub const USER_NEXT_COMMAND_FILE: &str = "/sandbox/.claude/commands/next.md";
/// Claude Code's own config file in the sandbox, where `prepare` seeds the first-run
/// state (ruling C7).
pub const CLAUDE_CONFIG: &str = "/sandbox/.claude.json";

/// What the owner types to hand the session the waiting step: the user command
/// [`USER_NEXT_COMMAND_FILE`]. Task 1 did not prove it runs as a positional prompt, so
/// millhouse itself never types it (ruling C22).
pub const NEXT_COMMAND: &str = "/next";
/// The same command shipped by the plugin at [`PLUGIN_DIR`] (the session starts with
/// `--plugin-dir`): what millhouse types and gives as a start's first prompt, the form
/// Task 1 proved runs (ruling C22). `mh.py` treats both as "not steering".
pub const NEXT_COMMAND_PLUGIN: &str = "/millhouse:next";

/// The session's `--settings`: the four hooks, each through `mh.py` with a 10 s limit, and
/// the bypass-permissions prompt skipped.
macro_rules! settings_json {
    () => {
        r#"{"hooks":{"SessionStart":[{"hooks":[{"type":"command","command":"python3 /sandbox/.millhouse/mh.py hook session-start","timeout":10}]}],"UserPromptSubmit":[{"hooks":[{"type":"command","command":"python3 /sandbox/.millhouse/mh.py hook prompt","timeout":10}]}],"Stop":[{"hooks":[{"type":"command","command":"python3 /sandbox/.millhouse/mh.py hook stop","timeout":10}]}],"StopFailure":[{"hooks":[{"type":"command","command":"python3 /sandbox/.millhouse/mh.py hook stop-failure","timeout":10}]}]},"skipDangerousModePermissionPrompt":true}"#
    };
}

/// The session's `--mcp-config`: the reporter server.
macro_rules! mcp_json {
    () => {
        r#"{"mcpServers":{"reporter":{"command":"python3","args":["/sandbox/.millhouse/mh.py","mcp"]}}}"#
    };
}

/// The `/next` command: its body is what `mh.py next` prints (the waiting step's prompt).
macro_rules! next_command_md {
    () => {
        "---
description: Hand the session back to millhouse and take the next step
allowed-tools: Bash(python3 /sandbox/.millhouse/mh.py next)
---
!`python3 /sandbox/.millhouse/mh.py next`"
    };
}

/// The plugin's manifest; the plugin name makes its command `/millhouse:next`.
macro_rules! plugin_json {
    () => {
        r#"{"name":"millhouse","description":"Hands a millhouse session its next step"}"#
    };
}

/// One file written through a quoted heredoc: to `$f.tmp.$$`, then `mv -f` onto `$f`, so
/// another ticket's hook never runs a half-written file.
macro_rules! install_file {
    ($path:expr, $marker:literal, $body:expr) => {
        concat!(
            "f=",
            $path,
            "\ncat > \"$f.tmp.$$\" <<'",
            $marker,
            "'\n",
            $body,
            "\n",
            $marker,
            "\nmv -f \"$f.tmp.$$\" \"$f\"\n"
        )
    };
}

/// `prepare`'s install of the session files. Fails with exit 3 when python3 is missing.
macro_rules! install_snippet {
    () => {
        concat!(
            r#"command -v python3 >/dev/null || { echo "the sandbox image has no python3" >&2; exit 3; }
mkdir -p /sandbox/.millhouse/plugin/.claude-plugin /sandbox/.millhouse/plugin/commands /sandbox/.claude/commands
f=/sandbox/.millhouse/mh.py
cat > "$f.tmp.$$" <<'MILLHOUSE_MH_PY_END'
"#,
            include_str!("../sandbox/mh.py"),
            "MILLHOUSE_MH_PY_END\nmv -f \"$f.tmp.$$\" \"$f\"\n",
            $crate::session_ctl::install_file!(
                "/sandbox/.millhouse/session-settings.json",
                "MILLHOUSE_EOF",
                $crate::session_ctl::settings_json!()
            ),
            $crate::session_ctl::install_file!(
                "/sandbox/.millhouse/mcp.json",
                "MILLHOUSE_EOF",
                $crate::session_ctl::mcp_json!()
            ),
            $crate::session_ctl::install_file!(
                "/sandbox/.millhouse/plugin/.claude-plugin/plugin.json",
                "MILLHOUSE_EOF",
                $crate::session_ctl::plugin_json!()
            ),
            $crate::session_ctl::install_file!(
                "/sandbox/.millhouse/plugin/commands/next.md",
                "MILLHOUSE_EOF",
                $crate::session_ctl::next_command_md!()
            ),
            $crate::session_ctl::install_file!(
                "/sandbox/.claude/commands/next.md",
                "MILLHOUSE_EOF",
                $crate::session_ctl::next_command_md!()
            ),
        )
    };
}

/// The seed of Claude Code's first-run state (at `prepare` and at each session start), so a fresh `claude` shows none of
/// its four first-run dialogs (theme, onboarding with the security notes, folder trust,
/// bypass permissions; ruling C7). `$wt` is the folder the session starts in. The config
/// file is merged, never replaced: a theme already chosen and every other key stay. It is
/// rewritten (to a temp file, then renamed) only when something changed. A file that is
/// not JSON is kept beside it as `.corrupt`, as Claude Code itself does. It is written under
/// Claude Code's own lock (the folder `.claude.json.lock`), so a Claude that runs in the
/// sandbox does not write an older copy over it; a lock that stays is waited for 5 s only.
macro_rules! seed_snippet {
    () => {
        r#"python3 - /sandbox/.claude.json "$wt" <<'MILLHOUSE_SEED_END'
import atexit, json, os, sys, time
path, wt = sys.argv[1], sys.argv[2]
lock = path + ".lock"
for _ in range(100):
    try:
        os.mkdir(lock)
        atexit.register(os.rmdir, lock)
        break
    except FileExistsError:
        try:
            # its owner renews it every few seconds: an old one was left by a killed program
            if time.time() - os.stat(lock).st_mtime > 20:
                os.rmdir(lock)
                continue
        except OSError:
            pass
        time.sleep(0.05)
cfg = {}
try:
    with open(path, encoding="utf-8") as f:
        cfg = json.load(f)
except FileNotFoundError:
    pass
except ValueError:
    os.replace(path, path + ".corrupt")
    print(f"{path} was not JSON; kept as {path}.corrupt", file=sys.stderr)
if not isinstance(cfg, dict):
    cfg = {}
before = json.dumps(cfg, sort_keys=True)
cfg.setdefault("theme", "dark")
cfg["hasCompletedOnboarding"] = True
cfg["bypassPermissionsModeAccepted"] = True
projects = cfg.get("projects")
if not isinstance(projects, dict):
    projects = cfg["projects"] = {}
p = projects.get(wt)
if not isinstance(p, dict):
    p = projects[wt] = {}
p["hasTrustDialogAccepted"] = True
p.setdefault("hasCompletedProjectOnboarding", True)
if json.dumps(cfg, sort_keys=True) != before:
    tmp = f"{path}.tmp.{os.getpid()}"
    fd = os.open(tmp, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
    with os.fdopen(fd, "w", encoding="utf-8") as f:
        json.dump(cfg, f, indent=2)
        f.write("\n")
    os.replace(tmp, path)
MILLHOUSE_SEED_END
"#
    };
}

pub(crate) use {
    install_file, install_snippet, mcp_json, next_command_md, plugin_json, seed_snippet,
    settings_json,
};

pub const SETTINGS_JSON: &str = settings_json!();
pub const MCP_JSON: &str = mcp_json!();
pub const NEXT_COMMAND_MD: &str = next_command_md!();

/// Checks `$1` (the ticket id) and that the folder argument named by `$dir_arg` is
/// `/sandbox/tickets/$1`; exit 2 otherwise.
macro_rules! check_ticket {
    ($dir_arg:literal) => {
        concat!(
            r#"case "$1" in ""|-*|*[!A-Za-z0-9_-]*) echo "bad ticket id" >&2; exit 2;; esac
if [ ""#,
            $dir_arg,
            r#"" != "/sandbox/tickets/$1" ]; then echo "bad ticket folder" >&2; exit 2; fi
"#
        )
    };
}

/// Positional arguments: $1 ticket id (the tmux session's name), $2 the worktree, $3 the
/// ticket folder, $4 the session UUID, $5 `new` or `resume`, then Claude's extra
/// arguments (`--model m`, `--effort e`, the first prompt). Prints `alive` when the
/// session exists already (and starts nothing), else starts it and prints `started`.
/// `tmux new-session` gets Claude's argv as separate words, so no shell parses them.
/// The tmux server keeps the environment it started with, and osh swaps a renewed GitHub
/// token into new programs only, so the script (a new program) first gives the server its
/// own `GITHUB_TOKEN`. The value is osh's stand-in, never the token itself.
/// The sandbox's toolchains file (`~/.millhouse/toolchains.env`) is sourced when there is
/// one: the session gets its `PATH` (`-e`), and the other variables it exports are given to
/// the tmux server's environment like the token (names only from the `export NAME=` lines).
/// The worktree is first marked as trusted again ([`seed_snippet`]): without it Claude asks
/// about the folder with "No, exit" chosen, and the Enter of the typed command ends it.
pub const START_SCRIPT: &str = concat!(
    "set -eu\n",
    check_ticket!("$3"),
    r#"case "$4" in ""|*[!0-9a-fA-F-]*) echo "bad session id" >&2; exit 2;; esac
case "$4" in ????????-????-????-????-????????????) ;; *) echo "bad session id" >&2; exit 2;; esac
case "$5" in
  new) how=--session-id;;
  resume) how=--resume;;
  *) echo "bad start mode" >&2; exit 2;;
esac
if tmux has-session -t "=$1" 2>/dev/null; then echo alive; exit 0; fi
wt=$2
seed() {
"#,
    seed_snippet!(),
    r#"}
seed || echo "could not mark $wt as trusted" >&2
t=$(printenv GITHUB_TOKEN || true); if [ -n "$t" ]; then tmux set-environment -g GITHUB_TOKEN "$t" 2>/dev/null || true; fi
f="$HOME/.millhouse/toolchains.env"
if [ -f "$f" ] && ( . "$f" ) >/dev/null 2>&1; then
  . "$f"
  for v in $(sed -n 's/^export \([A-Z_][A-Z0-9_]*\)=.*/\1/p' "$f" | sort -u); do
    [ "$v" = PATH ] && continue
    w=$(printenv "$v" || true); if [ -n "$w" ]; then tmux set-environment -g "$v" "$w" 2>/dev/null || true; fi
  done
fi
id=$1 dir=$3 uuid=$4
shift 5
tmux new-session -d -s "$id" -x 200 -y 50 -c "$wt" -e MILLHOUSE_TICKET_DIR="$dir" -e PATH="$PATH" -- claude "$how" "$uuid" --dangerously-skip-permissions --settings /sandbox/.millhouse/session-settings.json --mcp-config /sandbox/.millhouse/mcp.json --plugin-dir /sandbox/.millhouse/plugin "$@"
tmux set-option -t "=$id:" window-size latest
echo started
"#
);

/// Positional arguments: $1 ticket id, $2 the ticket folder, $3 the text. The text is
/// written to `session/typed.txt` (temp file, then renamed), loaded into the ticket's own
/// tmux buffer and pasted as one bracketed paste (so its newlines do not submit), then
/// Enter submits it.
pub const TYPE_SCRIPT: &str = concat!(
    "set -eu\n",
    check_ticket!("$2"),
    r#"mkdir -p "$2/session"
f="$2/session/typed.txt"
printf '%s' "$3" > "$f.tmp.$$"
mv -f "$f.tmp.$$" "$f"
tmux load-buffer -b "mh-$1" "$f"
tmux paste-buffer -p -d -b "mh-$1" -t "=$1:"
sleep 0.2
tmux send-keys -t "=$1:" Enter
"#
);

/// Positional arguments: $1 the ticket folder, $2 the operation, $3 its data. Writes or
/// removes the control files under `$1/session` that `mh.py` reads: `next` writes
/// `next.json` ($3), `hold`/`release` the `hold` marker, `steer`/`unsteer` the `steering`
/// marker; `reset` removes every control file. Writes go to a temp file, then `mv -f`.
pub const CONTROL_SCRIPT: &str = r#"set -eu
case "$1" in /sandbox/tickets/*) ;; *) echo "bad ticket folder" >&2; exit 2;; esac
case "${1#/sandbox/tickets/}" in ""|-*|*[!A-Za-z0-9_-]*) echo "bad ticket folder" >&2; exit 2;; esac
s="$1/session"
mkdir -p "$s"
put() { printf '%s' "$2" > "$s/$1.tmp.$$" && mv -f "$s/$1.tmp.$$" "$s/$1"; }
case "$2" in
  next) put next.json "${3-}";;
  hold) put hold "";;
  release) rm -f -- "$s/hold";;
  steer) put steering "";;
  unsteer) rm -f -- "$s/steering";;
  ask) case "${3-}" in [1-9]|[1-9][0-9]|[1-9][0-9][0-9]|[1-9][0-9][0-9][0-9]|[1-9][0-9][0-9][0-9][0-9]|[1-9][0-9][0-9][0-9][0-9][0-9]) ;; *) echo "bad step" >&2; exit 2;; esac
    put asked "$3"; rm -f -- "$s/reported";;
  unask) rm -f -- "$s/asked";;
  reset) rm -f -- "$s/next.json" "$s/hold" "$s/steering" "$s/step" "$s/kind" "$s/reported" "$s/nudged" "$s/asked" "$s/typed.txt" "$s"/.tmp-* "$s"/*.tmp.*;;
  *) echo "bad control" >&2; exit 2;;
esac
"#;

/// Longest ticket name the session scripts take: the longest flat name.
const TICKET_MAX: usize = FLAT_MAX;

/// A ticket's flat name (see [`TicketId::flat`]) fit for a tmux session name and a
/// folder: `[A-Za-z0-9_-]`, not starting with `-`, at most [`TICKET_MAX`] bytes. The
/// scripts check the same, but for the length.
pub fn valid_ticket(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= TICKET_MAX
        && !id.starts_with('-')
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// A sandbox name as millhouse builds it: letters, digits, `-` and `_`, not starting with
/// `-` (so it is never read as a flag), at most 128 characters.
pub fn valid_sandbox(name: &str) -> bool {
    (1..=128).contains(&name.len())
        && !name.starts_with('-')
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// The flat name of a folder `/sandbox/tickets/<flat>`, when the name is valid.
fn ticket_of(f: &TicketFiles) -> Option<&str> {
    f.dir
        .strip_prefix("/sandbox/tickets/")
        .filter(|id| valid_ticket(id))
}

fn sh(script: &str, args: &[&str]) -> Vec<String> {
    let mut a: Vec<String> = ["sh", "-c", script, "sh"].map(String::from).into();
    a.extend(args.iter().map(|s| s.to_string()));
    a
}

pub enum Start {
    New,
    Resume,
}

/// The argv that starts the ticket's session (or finds it alive): see [`START_SCRIPT`].
/// `first` is the positional first prompt, given only as [`NEXT_COMMAND_PLUGIN`] for a step that
/// would be typed anyway; `None` starts the session bare.
pub fn start_argv(
    ticket: &str,
    f: &TicketFiles,
    uuid: &str,
    how: Start,
    budget: &Budget,
    first: Option<&str>,
) -> Vec<String> {
    let how = match how {
        Start::New => "new",
        Start::Resume => "resume",
    };
    let mut a = sh(START_SCRIPT, &[ticket, &f.worktree(), &f.dir, uuid, how]);
    if let Some(m) = &budget.model {
        a.extend(["--model".to_string(), m.clone()]);
    }
    if let Some(e) = &budget.effort {
        a.extend(["--effort".to_string(), e.clone()]);
    }
    if let Some(p) = first {
        a.push(p.to_string());
    }
    a
}

/// A fresh random (version 4) session UUID.
pub fn new_uuid() -> String {
    let mut b = [0u8; 16];
    if getrandom::fill(&mut b).is_err() {
        // No randomness: still unique within this process and over time.
        let n = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        b = n.to_le_bytes();
    }
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let h: String = b.iter().map(|x| format!("{x:02x}")).collect();
    format!(
        "{}-{}-{}-{}-{}",
        &h[0..8],
        &h[8..12],
        &h[12..16],
        &h[16..20],
        &h[20..32]
    )
}

/// `tmux has-session` for the ticket: exit 0 alive, 1 gone.
pub fn alive_argv(ticket: &str) -> Vec<String> {
    ["tmux", "has-session", "-t", &format!("={ticket}")]
        .map(String::from)
        .into()
}

/// `tmux kill-session` for the ticket: exit 0 killed, 1 gone already.
pub fn kill_argv(ticket: &str) -> Vec<String> {
    ["tmux", "kill-session", "-t", &format!("={ticket}")]
        .map(String::from)
        .into()
}

/// The control file where the session's reporter server writes its version
/// ([`REPORTER_VERSION`]) when it starts. A run's reset leaves it: it belongs to the
/// session, not to a step.
pub fn reporter_path(f: &TicketFiles) -> String {
    format!("{}/session/reporter", f.dir)
}

/// The argv that types `text` into the ticket's session and submits it: see
/// [`TYPE_SCRIPT`]. The text is one argument, never script text, and goes in with its
/// control characters dropped but newline and tab ([`typeable`]).
pub fn type_argv(ticket: &str, f: &TicketFiles, text: &str) -> Vec<String> {
    sh(TYPE_SCRIPT, &[ticket, &f.dir, &typeable(text)])
}

/// `text` as it may be typed into a pane: every control character (Unicode `Cc`) but
/// newline and tab is dropped. An escape would end tmux's bracketed paste early
/// (`ESC[201~`) and turn what follows into keystrokes; a carriage return would submit.
pub fn typeable(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
        .collect()
}

/// A change to the control files `mh.py` reads.
pub enum Control<'a> {
    /// The waiting step (`next.json`), handed over by the Stop hook or `/next`.
    Next {
        step: &'a str,
        kind: &'a str,
        prompt: &'a str,
    },
    /// The `hold` marker: while it is there the Stop hook hands nothing over.
    Hold(bool),
    /// The empty `steering` marker, as if the owner had typed.
    SetSteering,
    ClearSteering,
    /// The `asked` marker for this step, and no `reported`: the runner asked the owner
    /// itself (a Mac-only command, see `mac_only`). The Stop hook then lets the turn end
    /// without a hand-over or a nudge, and the prompt hook takes the next prompt as the
    /// answer, as after the agent's own `ask_owner`.
    Asked(&'a str),
    /// Removes the `asked` marker: the runner's question is withdrawn.
    Unasked,
    /// Removes every control file; used at the start of a run.
    Reset,
}

/// The argv for one control change: see [`CONTROL_SCRIPT`]. `next.json` is built here as
/// JSON and passed as one argument.
pub fn control_argv(f: &TicketFiles, c: Control) -> Vec<String> {
    let data;
    let args: Vec<&str> = match c {
        Control::Next { step, kind, prompt } => {
            data = json!({"step": step, "kind": kind, "prompt": prompt}).to_string();
            vec!["next", &data]
        }
        Control::Hold(true) => vec!["hold"],
        Control::Hold(false) => vec!["release"],
        Control::SetSteering => vec!["steer"],
        Control::ClearSteering => vec!["unsteer"],
        Control::Asked(step) => vec!["ask", step],
        Control::Unasked => vec!["unask"],
        Control::Reset => vec!["reset"],
    };
    let mut all = vec![f.dir.as_str()];
    all.extend(args);
    sh(CONTROL_SCRIPT, &all)
}

/// The ticket's event file.
pub fn events_path(f: &TicketFiles) -> String {
    format!("{}/events.jsonl", f.dir)
}

/// Follows the ticket's event file from byte `offset` on, across its removal and
/// re-creation (`-F`).
pub fn tail_argv(f: &TicketFiles, offset: u64) -> Vec<String> {
    [
        "tail".to_string(),
        "-c".into(),
        format!("+{}", offset + 1),
        "-F".into(),
        "--".into(),
        events_path(f),
    ]
    .into()
}

/// `mh.py slice`: the complete lines of `path` from `offset`, at most about `max` bytes,
/// then a `millhouse_slice` line with the next offset and the file's size.
pub fn slice_argv(path: &str, offset: u64, max: u64) -> Vec<String> {
    [
        "python3".to_string(),
        MH_PATH.into(),
        "slice".into(),
        path.into(),
        offset.to_string(),
        max.to_string(),
    ]
    .into()
}

/// `mh.py files`: one `<name> <size>` line for each regular file in `dir`, sorted, the
/// `.meta.json` ones left out.
pub fn files_argv(dir: &str) -> Vec<String> {
    ["python3", MH_PATH, "files", dir].map(String::from).into()
}

/// What a script printed to stderr, cut short, for an error.
fn failed(what: &str, r: &ExecResult) -> OshError {
    let err: String = r.stderr.trim().chars().take(300).collect();
    OshError::Bad(format!("{what} exited {}: {err}", r.exit_code))
}

fn refuse(what: &str) -> OshError {
    OshError::Bad(format!("not run: {what}"))
}

/// Runs the session scripts through osh.
pub struct SessionCtl<T: OshTransport> {
    osh: Arc<OshClient<T>>,
}

impl<T: OshTransport> SessionCtl<T> {
    pub fn new(osh: Arc<OshClient<T>>) -> Self {
        Self { osh }
    }

    async fn run(&self, sandbox: &str, what: &str, argv: &[String]) -> Result<String, OshError> {
        let r = self.osh.exec_wait(sandbox, argv).await?;
        if r.exit_code != 0 {
            return Err(failed(what, &r));
        }
        Ok(r.stdout)
    }

    /// Starts the ticket's session; `true` when it was started now, `false` when it was
    /// alive already (then `first` is not typed: the caller types what it needs).
    #[allow(clippy::too_many_arguments)]
    pub async fn start(
        &self,
        sandbox: &str,
        ticket: &TicketId,
        f: &TicketFiles,
        uuid: &str,
        how: Start,
        budget: &Budget,
        first: Option<&str>,
    ) -> Result<bool, OshError> {
        let name = ticket.flat();
        if ticket_of(f) != Some(name.as_str()) || !is_uuid(uuid) {
            return Err(refuse("bad ticket or session id"));
        }
        let argv = start_argv(&name, f, uuid, how, budget, first);
        match self.run(sandbox, "session start", &argv).await?.trim() {
            "started" => Ok(true),
            "alive" => Ok(false),
            _ => Err(OshError::Bad(
                "session start printed neither started nor alive".into(),
            )),
        }
    }

    /// Whether the ticket's tmux session exists.
    pub async fn alive(&self, sandbox: &str, ticket: &TicketId) -> Result<bool, OshError> {
        let name = ticket.flat();
        if !valid_ticket(&name) {
            return Err(refuse("bad ticket id"));
        }
        let r = self.osh.exec_wait(sandbox, &alive_argv(&name)).await?;
        match r.exit_code {
            0 => Ok(true),
            1 => Ok(false),
            _ => Err(failed("tmux has-session", &r)),
        }
    }

    /// Ends the ticket's tmux session (its Claude with it); one gone already is fine.
    pub async fn kill(&self, sandbox: &str, ticket: &TicketId) -> Result<(), OshError> {
        let name = ticket.flat();
        if !valid_ticket(&name) {
            return Err(refuse("bad ticket id"));
        }
        let r = self.osh.exec_wait(sandbox, &kill_argv(&name)).await?;
        match r.exit_code {
            0 | 1 => Ok(()),
            _ => Err(failed("tmux kill-session", &r)),
        }
    }

    /// The version the session's reporter server wrote when it started; `None` when it
    /// wrote none (a reporter older than versions).
    pub async fn reporter_version(
        &self,
        sandbox: &str,
        f: &TicketFiles,
    ) -> Result<Option<String>, OshError> {
        if ticket_of(f).is_none() {
            return Err(refuse("bad ticket folder"));
        }
        let (lines, _, _) = self.slice(sandbox, &reporter_path(f), 0, 256).await?;
        Ok(lines
            .first()
            .map(|l| l.trim().to_string())
            .filter(|v| !v.is_empty()))
    }

    /// Types `text` into the ticket's session and submits it.
    pub async fn type_text(
        &self,
        sandbox: &str,
        ticket: &TicketId,
        f: &TicketFiles,
        text: &str,
    ) -> Result<(), OshError> {
        let name = ticket.flat();
        if ticket_of(f) != Some(name.as_str()) {
            return Err(refuse("bad ticket id"));
        }
        self.run(sandbox, "typing", &type_argv(&name, f, text))
            .await
            .map(|_| ())
    }

    pub async fn control(
        &self,
        sandbox: &str,
        f: &TicketFiles,
        c: Control<'_>,
    ) -> Result<(), OshError> {
        if ticket_of(f).is_none() {
            return Err(refuse("bad ticket folder"));
        }
        self.run(sandbox, "control", &control_argv(f, c))
            .await
            .map(|_| ())
    }

    /// Starts the long-running tail of the ticket's event file from `offset`; the job id.
    pub async fn start_tail(
        &self,
        sandbox: &str,
        f: &TicketFiles,
        offset: u64,
    ) -> Result<String, OshError> {
        if ticket_of(f).is_none() {
            return Err(refuse("bad ticket folder"));
        }
        self.osh
            .exec_start(sandbox, &tail_argv(f, offset), None)
            .await
    }

    /// The event lines the tail `job` printed since the last read, complete lines only:
    /// each parsed, a bad one an `Err` naming its fault. `read_to` counts the stdout bytes
    /// of the complete lines read so far; `carry` holds the partial line after them. A
    /// partial line past twice the event-line limit is dropped (counted in `read_to`) as
    /// "line is too long", so a forged line without a newline cannot fill memory.
    pub async fn read_events(
        &self,
        job: &str,
        read_to: &mut u64,
        carry: &mut String,
    ) -> Result<Vec<Result<Stamped, String>>, OshError> {
        let mut out = Vec::new();
        let mut at = *read_to + carry.len() as u64;
        loop {
            let c = self.osh.job_output_from(job, at, PROBE_OFFSET).await?;
            let progressed = c.stdout_offset > at;
            carry.push_str(&c.stdout);
            at = c.stdout_offset.max(at);
            while let Some(i) = carry.find('\n') {
                let line: String = carry.drain(..=i).collect();
                *read_to += line.len() as u64;
                let line = line.trim_end_matches(['\n', '\r']);
                if !line.trim().is_empty() {
                    out.push(parse_line(line));
                }
            }
            if carry.len() > 2 * EVENT_LINE_MAX {
                *read_to += carry.len() as u64;
                carry.clear();
                out.push(Err("line is too long".into()));
            }
            if !c.more || !progressed {
                return Ok(out);
            }
        }
    }

    /// The files of directory `dir` as (name, size in bytes) pairs, the `.meta.json` ones
    /// left out; none when the directory is not there.
    pub async fn files(&self, sandbox: &str, dir: &str) -> Result<Vec<(String, u64)>, OshError> {
        if !dir.starts_with('/') || dir.contains(['\n', '\r']) || dir.contains("/../") {
            return Err(refuse("bad directory path"));
        }
        let out = self.run(sandbox, "files", &files_argv(dir)).await?;
        out.lines()
            .map(|l| {
                l.rsplit_once(' ')
                    .and_then(|(n, size)| Some((n.to_string(), size.parse().ok()?)))
                    .ok_or_else(|| OshError::Bad(format!("files printed a bad line: {l}")))
            })
            .collect()
    }

    /// A slice of a session file: its complete lines from `offset`, the offset after
    /// them, and the file's size (0 when it is missing).
    pub async fn slice(
        &self,
        sandbox: &str,
        path: &str,
        offset: u64,
        max: u64,
    ) -> Result<(Vec<String>, u64, u64), OshError> {
        if !path.starts_with('/') || path.contains(['\n', '\r']) || path.contains("/../") {
            return Err(refuse("bad session file path"));
        }
        let out = self
            .run(sandbox, "slice", &slice_argv(path, offset, max))
            .await?;
        let mut lines: Vec<String> = out.lines().map(String::from).collect();
        let last = lines
            .pop()
            .and_then(|l| serde_json::from_str::<serde_json::Value>(&l).ok())
            .filter(|v| v["type"] == "millhouse_slice")
            .ok_or_else(|| OshError::Bad("slice ended without its millhouse_slice line".into()))?;
        match (last["next"].as_u64(), last["size"].as_u64()) {
            (Some(next), Some(size)) => Ok((lines, next, size)),
            _ => Err(OshError::Bad("slice line without next and size".into())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::osh::{AutoReply, FakeTransport};
    use crate::session_events::SessionEvent;
    use serde_json::{Value, json};

    fn t7() -> TicketId {
        "p/T-0007".parse().unwrap()
    }

    fn t8() -> TicketId {
        "p/T-0008".parse().unwrap()
    }

    fn tf() -> TicketFiles {
        TicketFiles::for_ticket(&t7())
    }

    const UUID: &str = "7d16c633-0f44-434c-b6e9-c82984011ef2";

    fn budget() -> Budget {
        Budget {
            model: Some("sonnet".into()),
            effort: Some("high".into()),
            ..Budget::default()
        }
    }

    fn ctl() -> (Arc<FakeTransport>, SessionCtl<Arc<FakeTransport>>) {
        let fake = Arc::new(FakeTransport::new());
        fake.sim().on();
        let ctl = SessionCtl::new(Arc::new(OshClient::new(fake.clone())));
        (fake, ctl)
    }

    #[test]
    fn settings_have_four_hooks_with_ten_second_timeouts() {
        let v: Value = serde_json::from_str(SETTINGS_JSON).unwrap();
        let hooks = v["hooks"].as_object().unwrap();
        let mut seen = Vec::new();
        for (event, arg) in [
            ("SessionStart", "session-start"),
            ("UserPromptSubmit", "prompt"),
            ("Stop", "stop"),
            ("StopFailure", "stop-failure"),
        ] {
            let h = &hooks[event][0]["hooks"][0];
            assert_eq!(h["type"], "command", "{event}");
            assert_eq!(
                h["command"],
                format!("python3 /sandbox/.millhouse/mh.py hook {arg}"),
                "{event}"
            );
            assert_eq!(h["timeout"], 10, "{event}");
            seen.push(event);
        }
        assert_eq!(hooks.len(), 4, "{seen:?}");
        assert_eq!(v["skipDangerousModePermissionPrompt"], true);
        let m: Value = serde_json::from_str(MCP_JSON).unwrap();
        assert_eq!(
            m,
            json!({"mcpServers":{"reporter":{"command":"python3","args":[MH_PATH,"mcp"]}}})
        );
        assert!(NEXT_COMMAND_MD.starts_with(
            "---\ndescription: Hand the session back to millhouse and take the next step\nallowed-tools: Bash(python3 /sandbox/.millhouse/mh.py next)\n---\n"
        ));
        assert!(
            NEXT_COMMAND_MD
                .lines()
                .any(|l| l == "!`python3 /sandbox/.millhouse/mh.py next`")
        );
        assert_eq!(NEXT_COMMAND, "/next");
    }

    #[test]
    fn start_argv_ends_with_the_first_prompt_only_when_given() {
        let f = tf();
        let a = start_argv(
            "p-T-0007",
            &f,
            UUID,
            Start::New,
            &budget(),
            Some(NEXT_COMMAND),
        );
        assert_eq!(a.last().map(String::as_str), Some(NEXT_COMMAND));
        assert_eq!(a.iter().filter(|s| *s == NEXT_COMMAND).count(), 1);
        for how in [Start::New, Start::Resume] {
            let a = start_argv("p-T-0007", &f, UUID, how, &budget(), None);
            assert!(!a.iter().any(|s| s.starts_with('/') && s.contains("next")));
            assert_eq!(a.last().map(String::as_str), Some("high"));
        }
    }

    #[test]
    fn start_argv_puts_no_ticket_text_in_the_script() {
        let f = tf();
        let a = start_argv("p-T-0007", &f, UUID, Start::New, &budget(), None);
        assert_eq!(&a[..4], ["sh", "-c", START_SCRIPT, "sh"]);
        assert_eq!(
            &a[4..],
            [
                "p-T-0007",
                "/sandbox/tickets/p-T-0007/repo",
                "/sandbox/tickets/p-T-0007",
                UUID,
                "new",
                "--model",
                "sonnet",
                "--effort",
                "high"
            ]
        );
        let r = start_argv(
            "p-T-0007",
            &f,
            UUID,
            Start::Resume,
            &Budget::default(),
            None,
        );
        assert_eq!(
            &r[4..],
            [
                "p-T-0007",
                "/sandbox/tickets/p-T-0007/repo",
                "/sandbox/tickets/p-T-0007",
                UUID,
                "resume"
            ]
        );
        // The script maps new/resume onto the flag, then the uuid follows it.
        assert!(START_SCRIPT.contains("new) how=--session-id;;"));
        assert!(START_SCRIPT.contains("resume) how=--resume;;"));
        assert!(START_SCRIPT.contains(r#"claude "$how" "$uuid" --dangerously-skip-permissions"#));
        for path in [SESSION_SETTINGS, MCP_CONFIG, PLUGIN_DIR] {
            assert!(START_SCRIPT.contains(path), "{path}");
        }
        assert_eq!(
            alive_argv("p-T-0007"),
            ["tmux", "has-session", "-t", "=p-T-0007"]
        );
    }

    #[test]
    fn the_reporter_version_is_mh_pys_and_outlives_a_runs_reset() {
        let line = format!("\nREPORTER_VERSION = \"{REPORTER_VERSION}\"\n");
        assert!(MH_PY.contains(&line), "mh.py must say {line:?}");
        assert_eq!(
            reporter_path(&tf()),
            "/sandbox/tickets/p-T-0007/session/reporter"
        );
        // The file is the session's: a run's reset leaves it.
        assert!(!CONTROL_SCRIPT.contains("reporter"));
        assert_eq!(
            kill_argv("p-T-0007"),
            ["tmux", "kill-session", "-t", "=p-T-0007"]
        );
    }

    #[test]
    fn new_uuids_are_uuids_and_differ() {
        let (a, b) = (new_uuid(), new_uuid());
        assert!(is_uuid(&a) && is_uuid(&b), "{a} {b}");
        assert_ne!(a, b);
        assert_eq!(&a[14..15], "4");
    }

    #[test]
    fn type_argv_passes_text_as_an_argument() {
        let text = "fix it\"; rm -rf / #\n$(id)\nline three";
        let a = type_argv("p-T-0007", &tf(), text);
        assert_eq!(&a[..4], ["sh", "-c", TYPE_SCRIPT, "sh"]);
        assert_eq!(a.iter().filter(|s| s.as_str() == text).count(), 1);
        assert_eq!(a.last().map(String::as_str), Some(text));
        assert!(!TYPE_SCRIPT.contains("rm -rf"));
        for want in [
            "session/typed.txt",
            r#"load-buffer -b "mh-$1""#,
            "paste-buffer -p -d",
            "sleep 0.2",
            "send-keys",
            "Enter",
        ] {
            assert!(TYPE_SCRIPT.contains(want), "{want}");
        }
    }

    #[test]
    fn typed_text_loses_its_control_characters_but_newline_and_tab() {
        let text = "a\u{1b}[201~b\rc\u{7}\u{0}d\u{9b}e\n\tf";
        let a = type_argv("p-T-0007", &tf(), text);
        assert_eq!(a.last().map(String::as_str), Some("a[201~bcde\n\tf"));
        assert_eq!(typeable("plain\ntext"), "plain\ntext");
    }

    #[test]
    fn tail_argv_starts_after_the_offset() {
        let ev = "/sandbox/tickets/p-T-0007/events.jsonl";
        assert_eq!(tail_argv(&tf(), 0), ["tail", "-c", "+1", "-F", "--", ev]);
        assert_eq!(
            tail_argv(&tf(), 120),
            ["tail", "-c", "+121", "-F", "--", ev]
        );
        assert_eq!(
            slice_argv("/sandbox/.claude/projects/x/a.jsonl", 5, 100),
            [
                "python3",
                MH_PATH,
                "slice",
                "/sandbox/.claude/projects/x/a.jsonl",
                "5",
                "100"
            ]
        );
    }

    #[tokio::test]
    async fn files_lists_sub_agent_transcripts_without_meta() {
        assert_eq!(
            files_argv("/sandbox/.claude/projects/x/u/subagents"),
            [
                "python3",
                MH_PATH,
                "files",
                "/sandbox/.claude/projects/x/u/subagents"
            ]
        );
        let (fake, ctl) = ctl();
        let dir = "/sandbox/.claude/projects/-sandbox-tickets-p-T-0007-repo/u/subagents";
        assert_eq!(ctl.files("s", dir).await.unwrap(), []);
        let line = r#"{"type":"user"}"#;
        fake.sim()
            .subagent_file("p-T-0007", "agent-a.jsonl", &[line]);
        fake.sim()
            .subagent_file("p-T-0007", "agent-a.meta.json", &["{}"]);
        assert_eq!(
            ctl.files("s", dir).await.unwrap(),
            [("agent-a.jsonl".to_string(), line.len() as u64 + 1)]
        );
        assert!(ctl.files("s", "relative/dir").await.is_err());
    }

    /// A temp root standing in for `/sandbox`, with a stub `tmux` that logs each call's
    /// arguments (separated by \x1f) and answers `has-session` with `$STUB_HAS`.
    struct ShFixture {
        tmp: tempfile::TempDir,
    }

    impl ShFixture {
        fn new() -> Self {
            let tmp = tempfile::tempdir().unwrap();
            let bin = tmp.path().join("bin");
            std::fs::create_dir(&bin).unwrap();
            let tmux = bin.join("tmux");
            std::fs::write(
                &tmux,
                "#!/bin/sh\n{ for a in \"$@\"; do printf '%s\\037' \"$a\"; done; printf '\\n'; } >> \"$LOG\"\ncase \"$1\" in has-session) exit \"$STUB_HAS\";; esac\nexit 0\n",
            )
            .unwrap();
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&tmux, std::fs::Permissions::from_mode(0o755)).unwrap();
            std::fs::create_dir(tmp.path().join("sandbox")).unwrap();
            Self { tmp }
        }

        fn root(&self) -> String {
            self.tmp
                .path()
                .join("sandbox")
                .to_str()
                .unwrap()
                .to_string()
        }

        /// The `PATH` the scripts run with.
        fn path(&self) -> String {
            format!(
                "{}:{}",
                self.tmp.path().join("bin").display(),
                std::env::var("PATH").unwrap_or_default()
            )
        }

        /// Runs `argv` (an `sh -c SCRIPT sh …` argv) with `/sandbox` moved to the root,
        /// which is also `$HOME`.
        fn run(&self, argv: &[String], has: i32) -> std::process::Output {
            let root = self.root();
            std::process::Command::new(&argv[0])
                .args(argv[1..].iter().map(|a| a.replace("/sandbox", &root)))
                .env("PATH", self.path())
                .env("HOME", &root)
                .env("LOG", self.tmp.path().join("tmux.log"))
                .env("STUB_HAS", has.to_string())
                .output()
                .unwrap()
        }

        fn tmux_calls(&self) -> Vec<Vec<String>> {
            let log = std::fs::read_to_string(self.tmp.path().join("tmux.log")).unwrap_or_default();
            log.lines()
                .map(|l| {
                    l.split('\x1f')
                        .filter(|a| !a.is_empty())
                        .map(|a| a.replace(&self.root(), "/sandbox"))
                        .collect()
                })
                .collect()
        }
    }

    #[test]
    fn start_script_hands_tmux_each_value_as_one_word() {
        let sh = ShFixture::new();
        let f = tf();
        let a = start_argv(
            "p-T-0007",
            &f,
            UUID,
            Start::New,
            &budget(),
            Some(NEXT_COMMAND),
        );
        let out = sh.run(&a, 0);
        assert_eq!(String::from_utf8_lossy(&out.stdout), "alive\n");
        assert_eq!(sh.tmux_calls(), [["has-session", "-t", "=p-T-0007"]]);
        let out = sh.run(&a, 1);
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(String::from_utf8_lossy(&out.stdout), "started\n");
        let calls = sh.tmux_calls();
        assert_eq!(calls.len(), 4);
        assert_eq!(
            calls[2],
            [
                "new-session",
                "-d",
                "-s",
                "p-T-0007",
                "-x",
                "200",
                "-y",
                "50",
                "-c",
                "/sandbox/tickets/p-T-0007/repo",
                "-e",
                "MILLHOUSE_TICKET_DIR=/sandbox/tickets/p-T-0007",
                "-e",
                &format!("PATH={}", sh.path()),
                "--",
                "claude",
                "--session-id",
                UUID,
                "--dangerously-skip-permissions",
                "--settings",
                SESSION_SETTINGS,
                "--mcp-config",
                MCP_CONFIG,
                "--plugin-dir",
                PLUGIN_DIR,
                "--model",
                "sonnet",
                "--effort",
                "high",
                NEXT_COMMAND,
            ]
        );
        assert_eq!(
            calls[3],
            ["set-option", "-t", "=p-T-0007:", "window-size", "latest"]
        );
        let r = start_argv(
            "p-T-0007",
            &f,
            UUID,
            Start::Resume,
            &Budget::default(),
            None,
        );
        assert!(sh.run(&r, 1).status.success());
        assert_eq!(sh.tmux_calls()[5][16..18], ["--resume", UUID]);
        // Each start says again that the folder is trusted: a Claude that runs in the sandbox
        // may have written its own copy of the config over what `prepare` put there, and a
        // session that asks about its folder ends at the first Enter.
        let cfg = format!("{}/.claude.json", sh.root());
        let trusted = || {
            let v: serde_json::Value =
                serde_json::from_str(&std::fs::read_to_string(&cfg).unwrap()).unwrap();
            let wt = format!("{}/tickets/p-T-0007/repo", sh.root());
            (v["projects"][&wt]["hasTrustDialogAccepted"].clone(), v)
        };
        assert_eq!(trusted().0, true);
        std::fs::write(&cfg, r#"{"theme":"light","projects":{"/x":{"k":1}}}"#).unwrap();
        // a lock that a killed Claude left is no reason to wait
        let lock = format!("{cfg}.lock");
        std::fs::create_dir(&lock).unwrap();
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(60);
        std::fs::File::open(&lock)
            .unwrap()
            .set_modified(old)
            .unwrap();
        let began = std::time::Instant::now();
        assert!(sh.run(&r, 1).status.success());
        assert!(began.elapsed() < std::time::Duration::from_secs(4));
        assert!(!std::path::Path::new(&lock).exists());
        let (yes, v) = trusted();
        assert_eq!(yes, true);
        assert_eq!(v["theme"], "light");
        assert_eq!(v["projects"]["/x"]["k"], 1);
        // Bad values never reach tmux.
        let n = sh.tmux_calls().len();
        for (ticket, dir, uuid, how) in [
            ("p-T-0007;id", "/sandbox/tickets/p-T-0007;id", UUID, "new"),
            ("-T", "/sandbox/tickets/-T", UUID, "new"),
            ("p-T-0007", "/sandbox/tickets/p-T-0008", UUID, "new"),
            ("p-T-0007", "/sandbox/tickets/p-T-0007", "not-a-uuid", "new"),
            (
                "p-T-0007",
                "/sandbox/tickets/p-T-0007",
                &UUID.replace('7', "$"),
                "new",
            ),
            ("p-T-0007", "/sandbox/tickets/p-T-0007", UUID, "fork"),
        ] {
            let a = sh_argv(START_SCRIPT, &[ticket, "/w", dir, uuid, how]);
            assert_eq!(
                sh.run(&a, 1).status.code(),
                Some(2),
                "{ticket} {dir} {uuid} {how}"
            );
        }
        assert_eq!(sh.tmux_calls().len(), n);
    }

    fn sh_argv(script: &str, args: &[&str]) -> Vec<String> {
        sh(script, args)
    }

    #[test]
    fn start_script_sources_the_toolchains_file() {
        let sh = ShFixture::new();
        std::fs::create_dir(sh.tmp.path().join("sandbox/.millhouse")).unwrap();
        std::fs::write(
            sh.tmp.path().join("sandbox/.millhouse/toolchains.env"),
            "PATH=\"/sandbox/.local/go/bin:$PATH\"\nexport PATH\nexport CGO_ENABLED=0\nexport GOTOOLCHAIN=auto\n",
        )
        .unwrap();
        let a = start_argv("p-T-0007", &tf(), UUID, Start::New, &budget(), None);
        let out = sh.run(&a, 1);
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let calls = sh.tmux_calls();
        let new = calls.iter().find(|c| c[0] == "new-session").unwrap();
        let at = new.iter().position(|a| a.starts_with("PATH=")).unwrap();
        assert_eq!(new[at - 1], "-e");
        assert_eq!(
            new[at],
            format!("PATH=/sandbox/.local/go/bin:{}", sh.path())
        );
        // The other variables go to the tmux server, PATH does not.
        let set: Vec<&Vec<String>> = calls.iter().filter(|c| c[0] == "set-environment").collect();
        assert!(
            set.iter().any(|c| c[2..] == ["CGO_ENABLED", "0"]),
            "{set:?}"
        );
        assert!(
            set.iter().any(|c| c[2..] == ["GOTOOLCHAIN", "auto"]),
            "{set:?}"
        );
        assert!(!set.iter().any(|c| c[2] == "PATH"), "{set:?}");
    }

    #[test]
    fn start_script_survives_a_toolchains_file_with_a_syntax_error() {
        let sh = ShFixture::new();
        std::fs::create_dir(sh.tmp.path().join("sandbox/.millhouse")).unwrap();
        std::fs::write(
            sh.tmp.path().join("sandbox/.millhouse/toolchains.env"),
            "if then\nexport CGO_ENABLED=0\n",
        )
        .unwrap();
        let a = start_argv("p-T-0007", &tf(), UUID, Start::New, &budget(), None);
        let out = sh.run(&a, 1);
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let calls = sh.tmux_calls();
        assert!(calls.iter().any(|c| c[0] == "new-session"));
        assert!(
            !calls
                .iter()
                .any(|c| c[0] == "set-environment" && c[2] == "CGO_ENABLED")
        );
    }

    #[test]
    fn type_script_writes_the_text_and_pastes_it() {
        let sh = ShFixture::new();
        let text = "it's \"quoted\"; $(id) `id`\nsecond line\n";
        let out = sh.run(&type_argv("p-T-0007", &tf(), text), 0);
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let typed = format!("{}/tickets/p-T-0007/session/typed.txt", sh.root());
        assert_eq!(std::fs::read_to_string(&typed).unwrap(), text);
        assert_eq!(
            sh.tmux_calls(),
            [
                vec![
                    "load-buffer",
                    "-b",
                    "mh-p-T-0007",
                    "/sandbox/tickets/p-T-0007/session/typed.txt"
                ],
                vec![
                    "paste-buffer",
                    "-p",
                    "-d",
                    "-b",
                    "mh-p-T-0007",
                    "-t",
                    "=p-T-0007:"
                ],
                vec!["send-keys", "-t", "=p-T-0007:", "Enter"],
            ]
        );
        let bad = sh_argv(TYPE_SCRIPT, &["p-T-0007", "/sandbox/tickets/p-T-0008", "x"]);
        assert_eq!(sh.run(&bad, 0).status.code(), Some(2));
    }

    #[test]
    fn control_script_writes_and_removes_the_control_files() {
        let sh = ShFixture::new();
        let f = tf();
        let s = format!("{}/tickets/p-T-0007/session", sh.root());
        let read = |n: &str| std::fs::read_to_string(format!("{s}/{n}")).ok();
        let prompt = "step \"3\"\n$(id); `rm -rf /`";
        let ok = |c: Control| {
            let out = sh.run(&control_argv(&f, c), 0);
            assert!(
                out.status.success(),
                "{}",
                String::from_utf8_lossy(&out.stderr)
            );
        };
        ok(Control::Next {
            step: "3",
            kind: "agent",
            prompt,
        });
        let v: Value = serde_json::from_str(&read("next.json").unwrap()).unwrap();
        assert_eq!(v, json!({"step": "3", "kind": "agent", "prompt": prompt}));
        ok(Control::Hold(true));
        ok(Control::SetSteering);
        assert_eq!(
            (read("hold"), read("steering")),
            (Some(String::new()), Some(String::new()))
        );
        ok(Control::Hold(false));
        ok(Control::ClearSteering);
        assert_eq!((read("hold"), read("steering")), (None, None));
        for n in [
            "step", "kind", "reported", "nudged", "asked", ".tmp-x", "hold",
        ] {
            std::fs::write(format!("{s}/{n}"), "1").unwrap();
        }
        ok(Control::Reset);
        assert_eq!(std::fs::read_dir(&s).unwrap().count(), 0);
        for dir in [
            "/sandbox/tickets/../x",
            "/sandbox/tickets/a/b",
            "/etc",
            "/sandbox/tickets/",
        ] {
            let a = control_argv(&TicketFiles { dir: dir.into() }, Control::SetSteering);
            assert_eq!(sh.run(&a, 0).status.code(), Some(2), "{dir}");
        }
        let a = sh_argv(CONTROL_SCRIPT, &["/sandbox/tickets/p-T-0007", "rm"]);
        assert_eq!(sh.run(&a, 0).status.code(), Some(2));
    }

    #[test]
    fn asked_writes_the_marker_and_removes_reported_then_unasked_removes_it() {
        let sh = ShFixture::new();
        let f = tf();
        let s = format!("{}/tickets/p-T-0007/session", sh.root());
        let read = |n: &str| std::fs::read_to_string(format!("{s}/{n}")).ok();
        let run = |c: Control| sh.run(&control_argv(&f, c), 0);
        std::fs::create_dir_all(&s).unwrap();
        std::fs::write(format!("{s}/reported"), "12").unwrap();
        assert!(run(Control::Asked("12")).status.success());
        assert_eq!((read("asked"), read("reported")), (Some("12".into()), None));
        assert!(run(Control::Unasked).status.success());
        assert_eq!(read("asked"), None);
        // Only a step ID is written.
        for bad in ["", "0", "012", "1234567", "1;id", "-1", "a"] {
            assert_eq!(run(Control::Asked(bad)).status.code(), Some(2), "{bad:?}");
        }
        assert_eq!(read("asked"), None);
    }

    #[test]
    fn valid_ticket_takes_the_longest_flat_name() {
        let id = TicketId::new(&"_".repeat(100), u64::MAX).unwrap();
        let flat = id.flat();
        assert_eq!(flat.len(), FLAT_MAX);
        assert!(valid_ticket(&flat));
        assert!(valid_ticket(&t7().flat()));
        for bad in [
            "",
            "p-T-0007;id",
            "-T",
            "/sandbox/tickets/../x",
            "p/T-0007",
            "p.x-T-0007",
        ] {
            assert!(!valid_ticket(bad), "{bad:?}");
        }
        assert!(!valid_ticket(&"a".repeat(FLAT_MAX + 1)));
    }

    #[tokio::test]
    async fn bad_ids_are_refused_before_any_call() {
        let (fake, ctl) = ctl();
        let f = tf();
        assert!(
            ctl.start("s", &t8(), &f, UUID, Start::New, &budget(), None)
                .await
                .is_err()
        );
        assert!(
            ctl.start("s", &t7(), &f, "x", Start::New, &budget(), None)
                .await
                .is_err()
        );
        let legacy = TicketFiles::legacy();
        assert!(ctl.control("s", &legacy, Control::Reset).await.is_err());
        assert!(ctl.start_tail("s", &legacy, 0).await.is_err());
        assert!(ctl.slice("s", "relative.jsonl", 0, 10).await.is_err());
        assert!(fake.calls().is_empty());
        assert!(fake.sim().controls("p-T-0007").is_empty());
    }

    #[tokio::test]
    async fn set_steering_is_a_control_and_the_sim_records_it() {
        let a = control_argv(&tf(), Control::SetSteering);
        assert_eq!(&a[..4], ["sh", "-c", CONTROL_SCRIPT, "sh"]);
        assert_eq!(&a[4..], ["/sandbox/tickets/p-T-0007", "steer"]);
        let (fake, ctl) = ctl();
        ctl.control("mh-p-app", &tf(), Control::SetSteering)
            .await
            .unwrap();
        ctl.control("mh-p-app", &tf(), Control::Hold(true))
            .await
            .unwrap();
        assert_eq!(
            fake.sim().controls("p-T-0007"),
            [json!({"op": "steer"}), json!({"op": "hold"})]
        );
        assert!(fake.calls().is_empty(), "{:?}", fake.calls());
    }

    #[tokio::test]
    async fn read_events_keeps_a_partial_line_for_the_next_read() {
        let fake = Arc::new(FakeTransport::new());
        let ctl = SessionCtl::new(Arc::new(OshClient::new(fake.clone())));
        let given = r#"{"v":1,"at":"2026-11-26T12:00:00Z","kind":"given","step":"2"}"#;
        let stop =
            r#"{"v":1,"at":"2026-11-26T12:00:01Z","kind":"stop","reported":true,"nudged":false}"#;
        let (cut, rest) = stop.split_at(20);
        fake.output("events-p-T-0007", &format!("{given}\n{cut}"));
        let (mut read_to, mut carry) = (0u64, String::new());
        let got = ctl
            .read_events("events-p-T-0007", &mut read_to, &mut carry)
            .await
            .unwrap();
        assert_eq!(got.len(), 1);
        assert_eq!(
            got[0].as_ref().unwrap().event,
            SessionEvent::Given { step: "2".into() }
        );
        assert_eq!(read_to, given.len() as u64 + 1);
        assert_eq!(carry, cut);
        fake.output(
            "events-p-T-0007",
            &format!("{given}\n{cut}{rest}\nnot json\n"),
        );
        let got = ctl
            .read_events("events-p-T-0007", &mut read_to, &mut carry)
            .await
            .unwrap();
        assert_eq!(got.len(), 2);
        assert!(matches!(
            got[0].as_ref().unwrap().event,
            SessionEvent::Stop { reported: true, .. }
        ));
        assert_eq!(got[1], Err("line is not JSON".to_string()));
        assert_eq!(
            read_to,
            (given.len() + stop.len() + "not json".len() + 3) as u64
        );
        assert!(carry.is_empty());
    }

    /// Reads what the tail printed since the last read, as plain JSON (kind first).
    async fn read(
        ctl: &SessionCtl<Arc<FakeTransport>>,
        job: &str,
        at: &mut (u64, String),
    ) -> Vec<Value> {
        let before = at.0;
        let n = ctl
            .read_events(job, &mut at.0, &mut at.1)
            .await
            .unwrap()
            .len();
        // The same lines again, raw, from the job output the reader just consumed.
        let fake_lines = ctl
            .osh
            .job_output_from(job, before, crate::osh::PROBE_OFFSET)
            .await
            .unwrap()
            .stdout;
        let v: Vec<Value> = fake_lines
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(v.len(), n, "{v:?}");
        v
    }

    fn kinds(v: &[Value]) -> Vec<&str> {
        v.iter().map(|e| e["kind"].as_str().unwrap()).collect()
    }

    fn stop_of(e: &Value) -> (bool, bool, bool) {
        assert_eq!(e["kind"], "stop", "{e}");
        let b = |k: &str| e[k].as_bool().unwrap();
        (b("reported"), b("nudged"), b("blocked"))
    }

    /// A started session with its tail, the session_start already read.
    async fn started(
        reply: AutoReply,
    ) -> (
        Arc<FakeTransport>,
        SessionCtl<Arc<FakeTransport>>,
        String,
        (u64, String),
    ) {
        let (fake, ctl) = ctl();
        fake.sim().auto("p-T-0007", reply);
        assert!(
            ctl.start("s", &t7(), &tf(), UUID, Start::New, &budget(), None)
                .await
                .unwrap()
        );
        let job = ctl.start_tail("s", &tf(), 0).await.unwrap();
        let mut at = (0, String::new());
        let v = read(&ctl, &job, &mut at).await;
        assert_eq!(kinds(&v), ["session_start"]);
        (fake, ctl, job, at)
    }

    async fn next(ctl: &SessionCtl<Arc<FakeTransport>>, step: &str) {
        let c = Control::Next {
            step,
            kind: "agent",
            prompt: "do it",
        };
        ctl.control("s", &tf(), c).await.unwrap();
    }

    #[tokio::test]
    async fn sim_gives_the_auto_reply_after_next_is_typed() {
        let (fake, ctl, job, mut at) = started(AutoReply::Done(Some(
            "https://github.com/o/r/pull/1".into(),
        )))
        .await;
        let f = tf();
        // A second start finds it alive, starts nothing and emits nothing.
        assert!(
            !ctl.start("s", &t7(), &f, UUID, Start::Resume, &budget(), None)
                .await
                .unwrap()
        );
        assert!(ctl.alive("s", &t7()).await.unwrap());
        next(&ctl, "3").await;
        ctl.type_text("s", &t7(), &f, NEXT_COMMAND).await.unwrap();
        // mh.py: the prompt hook, then the /next body (given, handed_back), then the report.
        let v = read(&ctl, &job, &mut at).await;
        assert_eq!(kinds(&v), ["prompt", "given", "handed_back", "step_done"]);
        assert_eq!(
            (v[0]["steering"].clone(), v[0]["answer"].clone()),
            (json!(false), json!(false))
        );
        assert_eq!(v[1]["step"], "3");
        assert_eq!(v[3]["pr_url"], "https://github.com/o/r/pull/1");
        // Claude stops a moment later: the next read finds the stop.
        let v = read(&ctl, &job, &mut at).await;
        assert_eq!(stop_of(&v[0]), (true, false, false));
        assert_eq!(v.len(), 1);
        assert_eq!(fake.sim().typed("p-T-0007"), [NEXT_COMMAND]);
        assert_eq!(
            fake.sim().controls("p-T-0007"),
            [json!({"op": "next", "step": "3", "kind": "agent", "prompt": "do it"})]
        );
        // /next again with nothing waiting: the prompt, steering ended (mh.py says so),
        // and a stop for the reported step.
        ctl.type_text("s", &t7(), &f, NEXT_COMMAND_PLUGIN)
            .await
            .unwrap();
        let v = read(&ctl, &job, &mut at).await;
        assert_eq!(kinds(&v), ["prompt", "handed_back", "stop"]);
        assert_eq!(stop_of(&v[2]), (true, false, false));
        // A killed session is gone, and typing into it fails.
        fake.sim().kill("p-T-0007");
        assert!(!ctl.alive("s", &t7()).await.unwrap());
        assert!(ctl.type_text("s", &t7(), &f, "hi").await.is_err());
        assert!(fake.calls().is_empty(), "{:?}", fake.calls());
    }

    #[tokio::test]
    async fn sim_start_emits_session_start_and_runs_the_first_prompt() {
        let (fake, ctl) = ctl();
        fake.sim().auto("p-T-0007", AutoReply::Stuck("no".into()));
        next(&ctl, "2").await;
        let f = tf();
        assert!(
            ctl.start(
                "s",
                &t7(),
                &f,
                UUID,
                Start::New,
                &budget(),
                Some(NEXT_COMMAND)
            )
            .await
            .unwrap()
        );
        let job = ctl.start_tail("s", &f, 0).await.unwrap();
        let mut at = (0, String::new());
        let v = read(&ctl, &job, &mut at).await;
        assert_eq!(
            kinds(&v),
            [
                "session_start",
                "prompt",
                "given",
                "handed_back",
                "step_stuck"
            ]
        );
        assert_eq!(v[0]["session_id"], UUID);
        assert_eq!(v[0]["source"], "startup");
        assert_eq!(
            v[0]["transcript"],
            format!("/sandbox/.claude/projects/-sandbox-tickets-p-T-0007-repo/{UUID}.jsonl")
        );
        // The first prompt is not typed text.
        assert!(fake.sim().typed("p-T-0007").is_empty());
        fake.sim().finish("p-T-0007");
        fake.sim().kill("p-T-0007");
        assert!(
            ctl.start("s", &t7(), &f, UUID, Start::Resume, &budget(), None)
                .await
                .unwrap()
        );
        let v = read(&ctl, &job, &mut at).await;
        assert_eq!(kinds(&v), ["stop", "session_start"]);
        assert_eq!(v[1]["source"], "resume");
    }

    #[tokio::test]
    async fn sim_hands_the_waiting_step_over_at_the_stop() {
        // Ruling C12: next.json written after the report is handed over by the Stop hook,
        // in mh.py's order: stop{blocked}, then given.
        let (fake, ctl, job, mut at) =
            started(AutoReply::Done(Some("https://x/pull/1".into()))).await;
        next(&ctl, "3").await;
        ctl.type_text("s", &t7(), &tf(), NEXT_COMMAND)
            .await
            .unwrap();
        assert_eq!(
            kinds(&read(&ctl, &job, &mut at).await).last(),
            Some(&"step_done")
        );
        next(&ctl, "4").await;
        let v = read(&ctl, &job, &mut at).await;
        assert_eq!(kinds(&v), ["stop", "given", "step_done"]);
        assert_eq!(stop_of(&v[0]), (true, false, true));
        assert_eq!(v[1]["step"], "4");
        // Held: the stop lets Claude stop, and the waiting step stays for later.
        ctl.control("s", &tf(), Control::Hold(true)).await.unwrap();
        let v = read(&ctl, &job, &mut at).await;
        assert_eq!(stop_of(&v[0]), (true, false, false));
        next(&ctl, "5").await;
        assert!(read(&ctl, &job, &mut at).await.is_empty());
        ctl.control("s", &tf(), Control::Hold(false)).await.unwrap();
        ctl.type_text("s", &t7(), &tf(), NEXT_COMMAND)
            .await
            .unwrap();
        let v = read(&ctl, &job, &mut at).await;
        assert_eq!(kinds(&v), ["prompt", "given", "handed_back", "step_done"]);
        assert_eq!(v[1]["step"], "5");
        // Steering at the stop: Claude stops; nothing is handed over.
        ctl.control("s", &tf(), Control::SetSteering).await.unwrap();
        let v = read(&ctl, &job, &mut at).await;
        assert_eq!(stop_of(&v[0]), (true, false, false));
        next(&ctl, "6").await;
        fake.sim().finish("p-T-0007");
        assert!(read(&ctl, &job, &mut at).await.is_empty());
    }

    #[tokio::test]
    async fn sim_silent_step_is_nudged_once_then_let_stop() {
        // mh.py hook_stop (reporter.rs stop_nudges_an_unreported_step_once): first a
        // blocking nudge, then the second stop goes through with nudged.
        let (_fake, ctl, job, mut at) = started(AutoReply::Silent).await;
        next(&ctl, "3").await;
        ctl.type_text("s", &t7(), &tf(), NEXT_COMMAND)
            .await
            .unwrap();
        let v = read(&ctl, &job, &mut at).await;
        assert_eq!(
            kinds(&v),
            ["prompt", "given", "handed_back", "stop", "stop"]
        );
        assert_eq!(stop_of(&v[3]), (false, false, true));
        assert_eq!(stop_of(&v[4]), (false, true, false));
    }

    #[tokio::test]
    async fn sim_typed_text_is_steering_an_answer_or_neither() {
        // The rules of mh.py hook_prompt (reporter.rs prompt_* tests).
        let (fake, ctl, job, mut at) = started(AutoReply::Ask("A or B?".into())).await;
        next(&ctl, "3").await;
        ctl.type_text("s", &t7(), &tf(), NEXT_COMMAND)
            .await
            .unwrap();
        assert_eq!(
            kinds(&read(&ctl, &job, &mut at).await).last(),
            Some(&"ask_owner")
        );
        // Asked: Claude stops; the stop is not reported and hands nothing over.
        let v = read(&ctl, &job, &mut at).await;
        assert_eq!(stop_of(&v[0]), (false, false, false));
        // A prompt while asked is the answer (cut to 4000 chars), then Claude goes on.
        fake.sim()
            .auto("p-T-0007", AutoReply::Fail("B broke".into()));
        let long = "é".repeat(5000);
        ctl.type_text("s", &t7(), &tf(), &long).await.unwrap();
        let v = read(&ctl, &job, &mut at).await;
        assert_eq!(kinds(&v), ["prompt", "step_done"]);
        assert_eq!(
            (v[0]["steering"].clone(), v[0]["answer"].clone()),
            (json!(false), json!(true))
        );
        assert_eq!(v[0]["text"].as_str().unwrap().chars().count(), 4000);
        assert_eq!(v[1]["result"], "fail");
        // Any other text is steering: no report, and the stop lets Claude stop.
        ctl.type_text("s", &t7(), &tf(), "also fix the README")
            .await
            .unwrap();
        let v = read(&ctl, &job, &mut at).await;
        // The report's pending stop comes first, then the steering turn.
        assert_eq!(kinds(&v), ["stop", "prompt", "stop"]);
        assert_eq!(
            (v[1]["steering"].clone(), v[1]["answer"].clone()),
            (json!(true), json!(false))
        );
        assert!(v[1].get("text").is_none());
        assert_eq!(stop_of(&v[2]), (true, false, false));
        // A background sub-agent's report is neither, and steering stays.
        ctl.type_text(
            "s",
            &t7(),
            &tf(),
            "<task-notification>done</task-notification>",
        )
        .await
        .unwrap();
        let v = read(&ctl, &job, &mut at).await;
        assert_eq!(kinds(&v), ["prompt", "stop"]);
        assert_eq!(
            (v[0]["steering"].clone(), v[0]["answer"].clone()),
            (json!(false), json!(false))
        );
        // /next clears steering and gives the waiting step.
        next(&ctl, "4").await;
        assert!(
            read(&ctl, &job, &mut at).await.is_empty(),
            "steering: no hand-over"
        );
        fake.sim()
            .auto("p-T-0007", AutoReply::Done(Some("https://x/pull/2".into())));
        ctl.type_text("s", &t7(), &tf(), "/millhouse:next ")
            .await
            .unwrap();
        let v = read(&ctl, &job, &mut at).await;
        assert_eq!(kinds(&v), ["prompt", "given", "handed_back", "step_done"]);
        assert_eq!(v[0]["steering"], false);
        fake.sim().finish("p-T-0007");
        let v = read(&ctl, &job, &mut at).await;
        assert_eq!(stop_of(&v[0]), (true, false, false));
    }

    #[tokio::test]
    async fn sim_new_prepare_removes_the_event_file() {
        let (fake, ctl, job, mut at) = started(AutoReply::Silent).await;
        fake.script(
            "sandbox_exec",
            vec![Ok(json!({"exit_code": 0, "stdout": "", "stderr": ""}))],
        );
        let t = crate::ticket::Ticket::parse("p/T-0007", "+++\ntitle = \"x\"\n+++\nd\n").unwrap();
        let p = crate::playbook::build_plan(
            &crate::playbooks::Selection::default(),
            &t,
            "https://x/r.git",
            "app",
            &crate::playbook::AttachmentNote::None,
            None,
            String::new(),
        );
        let crate::playbook::Action::Exec { argv, .. } = &p.steps[0].action else {
            panic!("prepare is a command")
        };
        let mut follow = argv.clone();
        *follow.last_mut().unwrap() = "follow".into();
        // A follow-up's prepare keeps the file.
        ctl.osh.exec_wait("s", &follow).await.unwrap();
        assert_eq!(
            kinds(
                &read(
                    &ctl,
                    &ctl.start_tail("s", &tf(), 0).await.unwrap(),
                    &mut (0, String::new())
                )
                .await
            ),
            ["session_start"]
        );
        ctl.osh.exec_wait("s", argv).await.unwrap();
        // A tail from 0 after it sees nothing of the earlier run.
        let fresh = ctl.start_tail("s", &tf(), 0).await.unwrap();
        assert!(read(&ctl, &fresh, &mut (0, String::new())).await.is_empty());
        fake.sim().emit(
            "p-T-0007",
            json!({"v": 1, "at": "2026-11-26T12:00:00Z", "kind": "handed_back"}),
        );
        assert_eq!(
            kinds(&read(&ctl, &fresh, &mut (0, String::new())).await),
            ["handed_back"]
        );
        // The prepare calls are the only ones recorded.
        assert_eq!(fake.calls().len(), 2);
        let _ = (job, &mut at);
    }

    #[tokio::test]
    async fn sim_knobs_for_the_runner_tests() {
        let (fake, ctl) = ctl();
        let f = tf();
        // A sim-wide reply answers a ticket without one; one-shot replies come first.
        fake.sim().auto_all(AutoReply::Stuck("all".into()));
        fake.sim()
            .replies("p-T-0007", vec![AutoReply::Fail("once".into())]);
        // A start that dies: `started`, no event, and nothing alive.
        fake.sim().die_at_start("p-T-0007");
        assert!(
            ctl.start("s", &t7(), &f, UUID, Start::New, &budget(), None)
                .await
                .unwrap()
        );
        assert!(!ctl.alive("s", &t7()).await.unwrap());
        next(&ctl, "2").await;
        assert!(
            ctl.start(
                "s",
                &t7(),
                &f,
                UUID,
                Start::Resume,
                &budget(),
                Some(NEXT_COMMAND)
            )
            .await
            .unwrap()
        );
        let starts = fake.sim().starts("p-T-0007");
        assert_eq!(starts.len(), 2);
        assert_eq!(starts[0][3..5], [UUID.to_string(), "new".into()]);
        assert_eq!(starts[1][4], "resume");
        assert_eq!(starts[1].last().map(String::as_str), Some(NEXT_COMMAND));
        let job = ctl.start_tail("s", &f, 0).await.unwrap();
        let mut at = (0, String::new());
        let v = read(&ctl, &job, &mut at).await;
        assert_eq!(
            kinds(&v),
            [
                "session_start",
                "prompt",
                "given",
                "handed_back",
                "step_done"
            ]
        );
        assert_eq!(v[4]["summary"], "once");
        next(&ctl, "3").await;
        let v = read(&ctl, &job, &mut at).await;
        assert_eq!(kinds(&v), ["stop", "given", "step_stuck"]);
        assert_eq!(v[2]["reason"], "all");
        // `slice` reads the event file too: its size is what the tail printed so far.
        let (_, _, size) = ctl.slice("s", &events_path(&f), 0, 1).await.unwrap();
        assert_eq!(size, at.0);
        assert!(fake.calls().is_empty(), "{:?}", fake.calls());
    }

    #[tokio::test]
    async fn sim_slice_gives_mh_pys_offsets() {
        // The same file and expectations as reporter.rs
        // slice_returns_whole_lines_and_the_next_offset.
        let (fake, ctl) = ctl();
        fake.sim()
            .session_text("p-T-0007", "{\"a\":1}\n{\"a\":2}\n{\"a\":3");
        let path = format!("/sandbox/.claude/projects/-sandbox-tickets-p-T-0007-repo/{UUID}.jsonl");
        let s = |o, m| ctl.slice("s", &path, o, m);
        assert_eq!(
            s(0, 100).await.unwrap(),
            (vec!["{\"a\":1}".into(), "{\"a\":2}".into()], 16, 22)
        );
        assert_eq!(s(0, 10).await.unwrap(), (vec!["{\"a\":1}".into()], 8, 22));
        assert_eq!(s(8, 100).await.unwrap(), (vec!["{\"a\":2}".into()], 16, 22));
        assert_eq!(s(16, 100).await.unwrap(), (vec![], 16, 22));
        // Past the end, and a missing file: next is the offset asked for (ruling C13).
        assert_eq!(s(40, 100).await.unwrap(), (vec![], 40, 22));
        let sub = format!(
            "/sandbox/.claude/projects/-sandbox-tickets-p-T-0007-repo/{UUID}/subagents/agent-1.jsonl"
        );
        assert_eq!(
            ctl.slice("s", &sub, 30, 100).await.unwrap(),
            (vec![], 30, 0)
        );
        fake.sim().session_file("p-T-0007", &["{\"b\":1}"]);
        assert_eq!(s(0, 100).await.unwrap(), (vec!["{\"b\":1}".into()], 8, 8));
        assert!(fake.calls().is_empty());
    }

    /// osh swaps a renewed token into new programs only; the sandbox's tmux server keeps the
    /// one it started with and hands it to every session. The start script's refresh line
    /// gives the server the token of the script's own (fresh) environment, and does nothing,
    /// without failing, when no server runs yet.
    #[test]
    fn start_script_gives_tmux_the_current_github_token() {
        if std::process::Command::new("tmux")
            .arg("-V")
            .output()
            .is_err()
        {
            eprintln!("tmux not installed; skipped");
            return;
        }
        let refresh = START_SCRIPT
            .lines()
            .find(|l| l.contains("set-environment"))
            .expect("refresh line");
        let dir = tempfile::tempdir().unwrap();
        let run = |script: &str, token: &str| {
            std::process::Command::new("sh")
                .args(["-c", &format!("set -eu\n{script}")])
                .env("TMUX_TMPDIR", dir.path())
                .env("GITHUB_TOKEN", token)
                .env_remove("TMUX")
                .output()
                .unwrap()
        };
        assert!(run(refresh, "new").status.success(), "no server yet");
        struct Server<'a>(&'a std::path::Path);
        impl Drop for Server<'_> {
            fn drop(&mut self) {
                let _ = std::process::Command::new("tmux")
                    .arg("kill-server")
                    .env("TMUX_TMPDIR", self.0)
                    .env_remove("TMUX")
                    .output();
            }
        }
        assert!(
            run("tmux new-session -d -s p-T-0007 -x 40 -y 5 cat", "old")
                .status
                .success()
        );
        let _server = Server(dir.path());
        let shown = |token: &str| {
            String::from_utf8(run("tmux show-environment -g GITHUB_TOKEN", token).stdout).unwrap()
        };
        assert_eq!(shown("old"), "GITHUB_TOKEN=old\n");
        assert!(run(refresh, "new").status.success());
        assert_eq!(shown("new"), "GITHUB_TOKEN=new\n");
        // An empty token never wipes the one tmux has.
        assert!(run(refresh, "").status.success());
        assert_eq!(shown(""), "GITHUB_TOKEN=new\n");
    }

    /// Our scripts' pane-targeting tmux lines, run against a real tmux server of the test's own
    /// (TMUX_TMPDIR in a temp dir, so the owner's tmux is never touched). A fake tmux cannot
    /// tell a session target (`=p-T-0007`) from a pane target (`=p-T-0007:`); real tmux refuses the former
    /// for set-option, paste-buffer and send-keys.
    #[test]
    fn real_tmux_accepts_our_pane_targets() {
        if std::process::Command::new("tmux")
            .arg("-V")
            .output()
            .is_err()
        {
            eprintln!("tmux not installed; skipped");
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let run = |script: &str| {
            std::process::Command::new("sh")
                .args(["-c", script])
                .env("TMUX_TMPDIR", dir.path())
                .env_remove("TMUX")
                .output()
                .unwrap()
        };
        // Stops the test's tmux server even when an assertion below fails.
        struct Server<'a>(&'a std::path::Path);
        impl Drop for Server<'_> {
            fn drop(&mut self) {
                let _ = std::process::Command::new("tmux")
                    .arg("kill-server")
                    .env("TMUX_TMPDIR", self.0)
                    .env_remove("TMUX")
                    .output();
            }
        }
        assert!(
            run("tmux new-session -d -s p-T-0007 -x 40 -y 5 cat")
                .status
                .success()
        );
        let _server = Server(dir.path());
        let lines: Vec<String> = [START_SCRIPT, TYPE_SCRIPT]
            .iter()
            .flat_map(|s| s.lines())
            .filter(|l| {
                ["tmux set-option", "tmux paste-buffer", "tmux send-keys"]
                    .iter()
                    .any(|p| l.starts_with(p))
            })
            .map(|l| l.replace("$1", "p-T-0007").replace("$id", "p-T-0007"))
            .collect();
        assert_eq!(lines.len(), 3, "{lines:?}");
        let load = run(
            "printf hi > \"$TMUX_TMPDIR/b\" && tmux load-buffer -b mh-p-T-0007 \"$TMUX_TMPDIR/b\"",
        );
        assert!(load.status.success(), "{load:?}");
        for l in &lines {
            let o = run(l);
            assert!(
                o.status.success(),
                "{l}: {}",
                String::from_utf8_lossy(&o.stderr)
            );
        }
        let attach = crate::terminal::attach_argv("sb", "p-T-0007");
        let i = attach.iter().position(|a| a == "tmux").unwrap();
        let end = attach.iter().position(|a| a == ";").unwrap();
        let o = std::process::Command::new(&attach[i])
            .args(&attach[i + 1..end])
            .env("TMUX_TMPDIR", dir.path())
            .env_remove("TMUX")
            .output()
            .unwrap();
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    }
}
