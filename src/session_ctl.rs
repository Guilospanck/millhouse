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

/// The reporter, hooks, `/next` body and slicer, written by `prepare` to [`MH_PATH`].
pub const MH_PY: &str = include_str!("../sandbox/mh.py");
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

/// What hands the session the waiting step: the user command [`USER_NEXT_COMMAND_FILE`].
/// Task 1 proved only the plugin form ([`NEXT_COMMAND_PLUGIN`]) runs as a positional
/// prompt; the end-to-end task must confirm this one does too, else switch to that.
pub const NEXT_COMMAND: &str = "/next";
/// The same command shipped by the plugin at [`PLUGIN_DIR`]: the fallback. `mh.py`
/// treats both as "not steering".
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

/// `prepare`'s seed of Claude Code's first-run state, so a fresh `claude` shows none of
/// its four first-run dialogs (theme, onboarding with the security notes, folder trust,
/// bypass permissions; ruling C7). `$wt` is the folder the session starts in. The config
/// file is merged, never replaced: a theme already chosen and every other key stay. It is
/// rewritten (to a temp file, then renamed) only when something changed. A file that is
/// not JSON is kept beside it as `.corrupt`, as Claude Code itself does.
macro_rules! seed_snippet {
    () => {
        r#"python3 - /sandbox/.claude.json "$wt" <<'MILLHOUSE_SEED_END'
import json, os, sys
path, wt = sys.argv[1], sys.argv[2]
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
id=$1 wt=$2 dir=$3 uuid=$4
shift 5
tmux new-session -d -s "$id" -x 200 -y 50 -c "$wt" -e MILLHOUSE_TICKET_DIR="$dir" -- claude "$how" "$uuid" --dangerously-skip-permissions --settings /sandbox/.millhouse/session-settings.json --mcp-config /sandbox/.millhouse/mcp.json --plugin-dir /sandbox/.millhouse/plugin "$@"
tmux set-option -t "=$id" window-size latest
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
tmux paste-buffer -p -d -b "mh-$1" -t "=$1"
sleep 0.2
tmux send-keys -t "=$1" Enter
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
  reset) rm -f -- "$s/next.json" "$s/hold" "$s/steering" "$s/step" "$s/kind" "$s/reported" "$s/nudged" "$s/asked" "$s/typed.txt" "$s"/.tmp-* "$s"/*.tmp.*;;
  *) echo "bad control" >&2; exit 2;;
esac
"#;

/// Longest ticket id the session scripts take.
const TICKET_MAX: usize = 64;

/// A ticket id fit for a tmux session name and a folder: `[A-Za-z0-9_-]`, not starting
/// with `-`, at most 64 bytes. The scripts check the same.
pub fn valid_ticket(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= TICKET_MAX
        && !id.starts_with('-')
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// The ticket id of a folder `/sandbox/tickets/<id>`, when the id is valid.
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
/// `first` is the positional first prompt, given only as [`NEXT_COMMAND`] for a step that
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

/// `tmux has-session` for the ticket: exit 0 alive, 1 gone.
pub fn alive_argv(ticket: &str) -> Vec<String> {
    ["tmux", "has-session", "-t", &format!("={ticket}")]
        .map(String::from)
        .into()
}

/// The argv that types `text` into the ticket's session and submits it: see
/// [`TYPE_SCRIPT`]. The text is one argument, never script text.
pub fn type_argv(ticket: &str, f: &TicketFiles, text: &str) -> Vec<String> {
    sh(TYPE_SCRIPT, &[ticket, &f.dir, text])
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
        ticket: &str,
        f: &TicketFiles,
        uuid: &str,
        how: Start,
        budget: &Budget,
        first: Option<&str>,
    ) -> Result<bool, OshError> {
        if ticket_of(f) != Some(ticket) || !is_uuid(uuid) {
            return Err(refuse("bad ticket or session id"));
        }
        let argv = start_argv(ticket, f, uuid, how, budget, first);
        match self.run(sandbox, "session start", &argv).await?.trim() {
            "started" => Ok(true),
            "alive" => Ok(false),
            _ => Err(OshError::Bad(
                "session start printed neither started nor alive".into(),
            )),
        }
    }

    /// Whether the ticket's tmux session exists.
    pub async fn alive(&self, sandbox: &str, ticket: &str) -> Result<bool, OshError> {
        if !valid_ticket(ticket) {
            return Err(refuse("bad ticket id"));
        }
        let r = self.osh.exec_wait(sandbox, &alive_argv(ticket)).await?;
        match r.exit_code {
            0 => Ok(true),
            1 => Ok(false),
            _ => Err(failed("tmux has-session", &r)),
        }
    }

    /// Types `text` into the ticket's session and submits it.
    pub async fn type_text(
        &self,
        sandbox: &str,
        ticket: &str,
        f: &TicketFiles,
        text: &str,
    ) -> Result<(), OshError> {
        if ticket_of(f) != Some(ticket) {
            return Err(refuse("bad ticket id"));
        }
        self.run(sandbox, "typing", &type_argv(ticket, f, text))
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

    fn tf() -> TicketFiles {
        TicketFiles::for_ticket("T-7")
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
        let a = start_argv("T-7", &f, UUID, Start::New, &budget(), Some(NEXT_COMMAND));
        assert_eq!(a.last().map(String::as_str), Some(NEXT_COMMAND));
        assert_eq!(a.iter().filter(|s| *s == NEXT_COMMAND).count(), 1);
        for how in [Start::New, Start::Resume] {
            let a = start_argv("T-7", &f, UUID, how, &budget(), None);
            assert!(!a.iter().any(|s| s.starts_with('/') && s.contains("next")));
            assert_eq!(a.last().map(String::as_str), Some("high"));
        }
    }

    #[test]
    fn start_argv_puts_no_ticket_text_in_the_script() {
        let f = tf();
        let a = start_argv("T-7", &f, UUID, Start::New, &budget(), None);
        assert!(!START_SCRIPT.contains('{'));
        assert_eq!(&a[..4], ["sh", "-c", START_SCRIPT, "sh"]);
        assert_eq!(
            &a[4..],
            [
                "T-7",
                "/sandbox/tickets/T-7/repo",
                "/sandbox/tickets/T-7",
                UUID,
                "new",
                "--model",
                "sonnet",
                "--effort",
                "high"
            ]
        );
        let r = start_argv("T-7", &f, UUID, Start::Resume, &Budget::default(), None);
        assert_eq!(
            &r[4..],
            [
                "T-7",
                "/sandbox/tickets/T-7/repo",
                "/sandbox/tickets/T-7",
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
        assert_eq!(alive_argv("T-7"), ["tmux", "has-session", "-t", "=T-7"]);
    }

    #[test]
    fn type_argv_passes_text_as_an_argument() {
        let text = "fix it\"; rm -rf / #\n$(id)\nline three";
        let a = type_argv("T-7", &tf(), text);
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
    fn tail_argv_starts_after_the_offset() {
        let ev = "/sandbox/tickets/T-7/events.jsonl";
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

        /// Runs `argv` (an `sh -c SCRIPT sh …` argv) with `/sandbox` moved to the root.
        fn run(&self, argv: &[String], has: i32) -> std::process::Output {
            let root = self.root();
            let path = format!(
                "{}:{}",
                self.tmp.path().join("bin").display(),
                std::env::var("PATH").unwrap_or_default()
            );
            std::process::Command::new(&argv[0])
                .args(argv[1..].iter().map(|a| a.replace("/sandbox", &root)))
                .env("PATH", path)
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
        let a = start_argv("T-7", &f, UUID, Start::New, &budget(), Some(NEXT_COMMAND));
        let out = sh.run(&a, 0);
        assert_eq!(String::from_utf8_lossy(&out.stdout), "alive\n");
        assert_eq!(sh.tmux_calls(), [["has-session", "-t", "=T-7"]]);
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
                "T-7",
                "-x",
                "200",
                "-y",
                "50",
                "-c",
                "/sandbox/tickets/T-7/repo",
                "-e",
                "MILLHOUSE_TICKET_DIR=/sandbox/tickets/T-7",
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
            ["set-option", "-t", "=T-7", "window-size", "latest"]
        );
        let r = start_argv("T-7", &f, UUID, Start::Resume, &Budget::default(), None);
        assert!(sh.run(&r, 1).status.success());
        assert_eq!(sh.tmux_calls()[5][14..16], ["--resume", UUID]);
        // Bad values never reach tmux.
        let n = sh.tmux_calls().len();
        for (ticket, dir, uuid, how) in [
            ("T-7;id", "/sandbox/tickets/T-7;id", UUID, "new"),
            ("-T", "/sandbox/tickets/-T", UUID, "new"),
            ("T-7", "/sandbox/tickets/T-8", UUID, "new"),
            ("T-7", "/sandbox/tickets/T-7", "not-a-uuid", "new"),
            (
                "T-7",
                "/sandbox/tickets/T-7",
                &UUID.replace('7', "$"),
                "new",
            ),
            ("T-7", "/sandbox/tickets/T-7", UUID, "fork"),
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
    fn type_script_writes_the_text_and_pastes_it() {
        let sh = ShFixture::new();
        let text = "it's \"quoted\"; $(id) `id`\nsecond line\n";
        let out = sh.run(&type_argv("T-7", &tf(), text), 0);
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let typed = format!("{}/tickets/T-7/session/typed.txt", sh.root());
        assert_eq!(std::fs::read_to_string(&typed).unwrap(), text);
        assert_eq!(
            sh.tmux_calls(),
            [
                vec![
                    "load-buffer",
                    "-b",
                    "mh-T-7",
                    "/sandbox/tickets/T-7/session/typed.txt"
                ],
                vec!["paste-buffer", "-p", "-d", "-b", "mh-T-7", "-t", "=T-7"],
                vec!["send-keys", "-t", "=T-7", "Enter"],
            ]
        );
        let bad = sh_argv(TYPE_SCRIPT, &["T-7", "/sandbox/tickets/T-8", "x"]);
        assert_eq!(sh.run(&bad, 0).status.code(), Some(2));
    }

    #[test]
    fn control_script_writes_and_removes_the_control_files() {
        let sh = ShFixture::new();
        let f = tf();
        let s = format!("{}/tickets/T-7/session", sh.root());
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
        let a = sh_argv(CONTROL_SCRIPT, &["/sandbox/tickets/T-7", "rm"]);
        assert_eq!(sh.run(&a, 0).status.code(), Some(2));
    }

    #[tokio::test]
    async fn bad_ids_are_refused_before_any_call() {
        let (fake, ctl) = ctl();
        let f = tf();
        assert!(
            ctl.start("s", "T-8", &f, UUID, Start::New, &budget(), None)
                .await
                .is_err()
        );
        assert!(
            ctl.start("s", "T-7", &f, "x", Start::New, &budget(), None)
                .await
                .is_err()
        );
        assert!(ctl.alive("s", "a b").await.is_err());
        let legacy = TicketFiles::legacy();
        assert!(ctl.control("s", &legacy, Control::Reset).await.is_err());
        assert!(ctl.start_tail("s", &legacy, 0).await.is_err());
        assert!(ctl.slice("s", "relative.jsonl", 0, 10).await.is_err());
        assert!(fake.calls().is_empty());
        assert!(fake.sim().controls("T-7").is_empty());
    }

    #[tokio::test]
    async fn set_steering_is_a_control_and_the_sim_records_it() {
        let a = control_argv(&tf(), Control::SetSteering);
        assert_eq!(&a[..4], ["sh", "-c", CONTROL_SCRIPT, "sh"]);
        assert_eq!(&a[4..], ["/sandbox/tickets/T-7", "steer"]);
        let (fake, ctl) = ctl();
        ctl.control("mh-p-app", &tf(), Control::SetSteering)
            .await
            .unwrap();
        ctl.control("mh-p-app", &tf(), Control::Hold(true))
            .await
            .unwrap();
        assert_eq!(
            fake.sim().controls("T-7"),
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
        fake.output("events-T-7", &format!("{given}\n{cut}"));
        let (mut read_to, mut carry) = (0u64, String::new());
        let got = ctl
            .read_events("events-T-7", &mut read_to, &mut carry)
            .await
            .unwrap();
        assert_eq!(got.len(), 1);
        assert_eq!(
            got[0].as_ref().unwrap().event,
            SessionEvent::Given { step: "2".into() }
        );
        assert_eq!(read_to, given.len() as u64 + 1);
        assert_eq!(carry, cut);
        fake.output("events-T-7", &format!("{given}\n{cut}{rest}\nnot json\n"));
        let got = ctl
            .read_events("events-T-7", &mut read_to, &mut carry)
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

    #[tokio::test]
    async fn sim_gives_the_auto_reply_after_next_is_typed() {
        let (fake, ctl) = ctl();
        let f = tf();
        fake.sim().auto(
            "T-7",
            AutoReply::Done(Some("https://github.com/o/r/pull/1".into())),
        );
        assert!(!ctl.alive("mh-p-app", "T-7").await.unwrap());
        assert!(
            ctl.start("mh-p-app", "T-7", &f, UUID, Start::New, &budget(), None)
                .await
                .unwrap()
        );
        assert!(ctl.alive("mh-p-app", "T-7").await.unwrap());
        // A second start finds it alive and starts nothing.
        assert!(
            !ctl.start("mh-p-app", "T-7", &f, UUID, Start::Resume, &budget(), None)
                .await
                .unwrap()
        );
        let job = ctl.start_tail("mh-p-app", &f, 0).await.unwrap();
        assert_eq!(job, "events-T-7");
        let (mut read_to, mut carry) = (0, String::new());
        assert!(
            ctl.read_events(&job, &mut read_to, &mut carry)
                .await
                .unwrap()
                .is_empty()
        );
        ctl.control(
            "mh-p-app",
            &f,
            Control::Next {
                step: "3",
                kind: "agent",
                prompt: "do it",
            },
        )
        .await
        .unwrap();
        ctl.type_text("mh-p-app", "T-7", &f, NEXT_COMMAND)
            .await
            .unwrap();
        let got: Vec<SessionEvent> = ctl
            .read_events(&job, &mut read_to, &mut carry)
            .await
            .unwrap()
            .into_iter()
            .map(|r| r.unwrap().event)
            .collect();
        assert_eq!(got.len(), 3, "{got:?}");
        assert_eq!(got[0], SessionEvent::Given { step: "3".into() });
        assert!(
            matches!(&got[1], SessionEvent::StepDone { step, pr_url: Some(u), .. } if step == "3" && u.ends_with("/1"))
        );
        assert!(matches!(
            got[2],
            SessionEvent::Stop {
                reported: true,
                blocked: false,
                ..
            }
        ));
        assert_eq!(fake.sim().typed("T-7"), [NEXT_COMMAND]);
        assert_eq!(
            fake.sim().controls("T-7"),
            [json!({"op": "next", "step": "3", "kind": "agent", "prompt": "do it"})]
        );
        // Typing again gives nothing: no step is waiting.
        ctl.type_text("mh-p-app", "T-7", &f, NEXT_COMMAND)
            .await
            .unwrap();
        assert!(
            ctl.read_events(&job, &mut read_to, &mut carry)
                .await
                .unwrap()
                .is_empty()
        );
        // A killed session is gone, and typing into it fails.
        fake.sim().kill("T-7");
        assert!(!ctl.alive("mh-p-app", "T-7").await.unwrap());
        assert!(ctl.type_text("mh-p-app", "T-7", &f, "hi").await.is_err());
        // Session-file slices come from the sim.
        fake.sim().session_file("T-7", &["{\"a\":1}", "{\"b\":2}"]);
        let path = format!("/sandbox/.claude/projects/-sandbox-tickets-T-7-repo/{UUID}.jsonl");
        let (lines, next, size) = ctl.slice("mh-p-app", &path, 0, 1).await.unwrap();
        assert_eq!(lines, ["{\"a\":1}"]);
        assert_eq!((next, size), (8, 16));
        assert!(fake.calls().is_empty(), "{:?}", fake.calls());
    }
}
