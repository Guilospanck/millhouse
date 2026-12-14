//! Mac-only work: a `Bash` command of an agent's session that ran in the Linux sandbox
//! and was not found, for a command that only macOS has (`xcodebuild`, `codesign`...).
//!
//! The runner scans the session transcripts it already reads for its tally
//! (`Runner::read_tally`). Nothing here parses shell: a hit is a `Bash` tool result,
//! paired with its tool use by `tool_use_id`, whose text says `<name>: command not found`
//! or `<name>: not found` for a listed name. So `command -v xcodebuild && ...`, a heredoc or
//! a commit message that mentions `codesign`, or a `Read` of a log holding the text are no
//! hits. Transcript lines are untrusted: only a listed name ever leaves this module.
//!
//! Known misses: a command run without a shell (`make`, `env`, a Node `spawn` say `ENOENT`
//! or `No such file or directory`), a `run_in_background` Bash (its output comes through
//! another tool), a result too large to show whose not-found line is past the saved
//! preview, and zsh's `command not found: NAME` form (the sandbox image has bash only).

use std::collections::VecDeque;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

/// The commands only macOS has. `swift` is not here: Swift exists on Linux, and the
/// agents' rule (`playbook::RULE_LINUX`) covers Swift builds for Apple platforms.
pub const NAMES: [&str; 12] = [
    "xcodebuild",
    "xcrun",
    "simctl",
    "xcode-select",
    "codesign",
    "notarytool",
    "altool",
    "productbuild",
    "pkgbuild",
    "hdiutil",
    "instruments",
    "xctrace",
];

/// What bash prints before the name when a probe built-in did not find it.
const PROBES: [&str; 3] = ["type: ", "hash: ", "command: "];

/// How many recent `Bash` tool uses a transcript's scan keeps waiting for their result.
pub const RECENT: usize = 64;

/// The scan of one transcript: the ids of its recent `Bash` tool uses whose result has
/// not been read yet (the last [`RECENT`]).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Scan {
    #[serde(default)]
    bash: VecDeque<String>,
}

impl Scan {
    /// One transcript line: the listed name a `Bash` result of this line says was not
    /// found, if any. Lines stamped inside `skip` (the owner's steering windows) are left
    /// out: a command the owner asked for is not the agent's mistake.
    pub fn line(
        &mut self,
        line: &str,
        skip: &[(OffsetDateTime, OffsetDateTime)],
    ) -> Option<&'static str> {
        if !line.contains("tool_use") {
            return None;
        }
        let v: Value = serde_json::from_str(line).ok()?;
        // Only the session's own lines, as `pricing::Tally::add_line` does: an
        // `api-request-blob` line repeats their blocks with no timestamp, so it would get
        // past the steering windows and pair a result again.
        if !matches!(
            v.get("type").and_then(Value::as_str),
            Some("assistant" | "user")
        ) {
            return None;
        }
        if let Some(at) = v
            .get("timestamp")
            .and_then(Value::as_str)
            .and_then(|s| OffsetDateTime::parse(s, &Rfc3339).ok())
            && skip.iter().any(|(from, to)| at >= *from && at <= *to)
        {
            return None;
        }
        let blocks = v
            .get("message")
            .and_then(|m| m.get("content"))
            .and_then(Value::as_array)?;
        let mut hit = None;
        for b in blocks {
            match b.get("type").and_then(Value::as_str) {
                Some("tool_use") if b.get("name").and_then(Value::as_str) == Some("Bash") => {
                    if let Some(id) = b.get("id").and_then(Value::as_str) {
                        if self.bash.len() >= RECENT {
                            self.bash.pop_front();
                        }
                        self.bash.push_back(id.to_string());
                    }
                }
                Some("tool_result") => {
                    let Some(id) = b.get("tool_use_id").and_then(Value::as_str) else {
                        continue;
                    };
                    let Some(at) = self.bash.iter().position(|x| x == id) else {
                        continue;
                    };
                    self.bash.remove(at);
                    if hit.is_none() {
                        hit = not_found(&result_text(b));
                    }
                }
                _ => {}
            }
        }
        hit
    }
}

/// A tool result block's text: its `content` string, or the texts of its parts.
fn result_text(block: &Value) -> String {
    match block.get("content") {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(|i| i.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

/// The first listed name `text` says was not found: `<name>: command not found` (bash)
/// or `<name>: not found` (sh), the name standing alone (at the start of a line or after
/// a space, `:`, `/` or a quote) so `myxcrun` is not `xcrun`. A lookup by a probe
/// built-in (`type X`, `command -V X`, `hash X`: `bash: type: X: not found`) ran nothing,
/// so it is no hit.
pub fn not_found(text: &str) -> Option<&'static str> {
    for line in text.lines() {
        for name in NAMES {
            for tail in [": command not found", ": not found"] {
                let needle = format!("{name}{tail}");
                let mut from = 0;
                while let Some(i) = line[from..].find(&needle) {
                    let at = from + i;
                    let before = &line[..at];
                    let alone = before
                        .chars()
                        .next_back()
                        .is_none_or(|c| matches!(c, ' ' | ':' | '/' | '\'' | '"' | '\t'));
                    let probe = PROBES.iter().any(|p| before.ends_with(p));
                    if alone && !probe {
                        return Some(name);
                    }
                    from = at + needle.len();
                }
            }
        }
    }
    None
}

/// The question millhouse asks the owner after a hit. Only the listed name and the step's
/// name are in it, never the agent's text.
pub fn question(name: &str, step: &str) -> String {
    format!(
        "millhouse: this ticket needs a Mac. The agent ran {name} (in step {step}), which cannot run in the Linux sandbox. Do that part on your Mac, then answer with what happened, or tell the agent how to go on without it."
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn bash(id: &str, command: &str) -> String {
        json!({"type": "assistant", "timestamp": "2026-12-14T10:00:00Z", "message": {
            "content": [{"type": "tool_use", "id": id, "name": "Bash",
                "input": {"command": command}}]}})
        .to_string()
    }

    fn tool(id: &str, name: &str, input: Value) -> String {
        json!({"type": "assistant", "timestamp": "2026-12-14T10:00:00Z", "message": {
            "content": [{"type": "tool_use", "id": id, "name": name, "input": input}]}})
        .to_string()
    }

    fn result(id: &str, text: &str) -> String {
        json!({"type": "user", "timestamp": "2026-12-14T10:00:01Z", "message": {
            "content": [{"type": "tool_result", "tool_use_id": id, "content": text,
                "is_error": true}]}})
        .to_string()
    }

    fn scan(lines: &[String]) -> Option<&'static str> {
        let mut s = Scan::default();
        lines.iter().find_map(|l| s.line(l, &[]))
    }

    #[test]
    fn every_listed_name_is_a_hit_in_both_forms() {
        for name in NAMES {
            for text in [
                format!("/bin/bash: line 1: {name}: command not found"),
                format!("sh: 1: {name}: not found"),
                format!("{name}: command not found"),
            ] {
                let got = scan(&[bash("t1", &format!("{name} -h")), result("t1", &text)]);
                assert_eq!(got, Some(name), "{text}");
            }
        }
    }

    #[test]
    fn a_result_in_parts_is_read_too() {
        let r = json!({"type": "user", "message": {"content": [{"type": "tool_result",
            "tool_use_id": "t1", "content": [{"type": "text",
            "text": "Exit code 127\n/bin/bash: line 1: xcrun: command not found"}]}]}})
        .to_string();
        assert_eq!(scan(&[bash("t1", "xcrun simctl list"), r]), Some("xcrun"));
    }

    #[test]
    fn only_a_bash_result_paired_by_id_is_a_hit() {
        let text = "/bin/bash: line 1: xcodebuild: command not found";
        // A result of another id, or with no use read before it.
        assert_eq!(scan(&[bash("t1", "ls"), result("t2", text)]), None);
        assert_eq!(scan(&[result("t1", text)]), None);
        // A `Read` of a log that holds the text.
        let read = tool("t1", "Read", json!({"file_path": "/sandbox/build.log"}));
        assert_eq!(scan(&[read, result("t1", text)]), None);
        // A result is paired once.
        let mut s = Scan::default();
        assert_eq!(s.line(&bash("t1", "xcodebuild"), &[]), None);
        assert_eq!(s.line(&result("t1", text), &[]), Some("xcodebuild"));
        assert_eq!(s.line(&result("t1", text), &[]), None);
    }

    #[test]
    fn commands_that_never_run_a_missing_name_are_no_hits() {
        for (command, out) in [
            ("command -v xcodebuild && xcodebuild -version", ""),
            (
                "xcodebuild -version 2>/dev/null || echo \"no xcode\"",
                "no xcode",
            ),
            (
                "cat > .github/workflows/mac.yml <<'EOF'\nsteps:\n  - run: codesign --sign - app\nEOF",
                "",
            ),
            (
                "git commit -m 'ci: codesign and notarytool on the macOS runner'",
                "[main 1a2b3c4] ci: codesign and notarytool on the macOS runner",
            ),
            (
                "grep -rn codesign .",
                "./ci.sh:3: codesign --sign - app\n./README.md:9: run codesign first",
            ),
            // Probe built-ins only look the name up.
            ("type xcrun", "bash: type: xcrun: not found"),
            (
                "command -V xcodebuild",
                "bash: line 1: command: xcodebuild: not found",
            ),
            ("hash codesign", "bash: hash: codesign: not found"),
            (
                "type -a notarytool",
                "bash: line 1: type: notarytool: not found",
            ),
        ] {
            assert_eq!(
                scan(&[bash("t1", command), result("t1", out)]),
                None,
                "{command}"
            );
        }
    }

    #[test]
    fn a_longer_name_or_another_command_is_no_hit() {
        assert_eq!(not_found("bash: myxcrun: command not found"), None);
        assert_eq!(not_found("bash: swift: command not found"), None);
        assert_eq!(not_found("xcrun: error: unable to find utility"), None);
        assert_eq!(not_found("/usr/bin/codesign: not found"), Some("codesign"));
    }

    #[test]
    fn a_line_in_a_steering_window_is_skipped() {
        let from = OffsetDateTime::parse("2026-12-14T09:59:00Z", &Rfc3339).unwrap();
        let to = OffsetDateTime::parse("2026-12-14T10:05:00Z", &Rfc3339).unwrap();
        let mut s = Scan::default();
        let text = "/bin/bash: line 1: xcodebuild: command not found";
        assert_eq!(s.line(&bash("t1", "xcodebuild"), &[(from, to)]), None);
        assert_eq!(s.line(&result("t1", text), &[(from, to)]), None);
        // Outside the window it counts.
        let later = OffsetDateTime::parse("2026-12-14T09:00:00Z", &Rfc3339).unwrap();
        assert_eq!(s.line(&bash("t2", "xcodebuild"), &[(later, later)]), None);
        assert_eq!(
            s.line(&result("t2", text), &[(later, later)]),
            Some("xcodebuild")
        );
    }

    /// A line of `type: api-request-blob`: no timestamp, and its content repeats the
    /// blocks of real lines.
    fn blob(of: &str) -> String {
        let v: Value = serde_json::from_str(of).unwrap();
        json!({"type": "api-request-blob", "hash": "h", "sessionId": "s",
            "message": v["message"].clone()})
        .to_string()
    }

    #[test]
    fn only_assistant_and_user_lines_are_read() {
        let text = "/bin/bash: line 1: xcodebuild: command not found";
        let (u, r) = (bash("t1", "xcodebuild"), result("t1", text));
        // Outside a window, blobs alone are no hit.
        assert_eq!(scan(&[blob(&u), blob(&r)]), None);
        // The real lines in a steering window, their blobs after it: no hit.
        let from = OffsetDateTime::parse("2026-12-14T09:59:00Z", &Rfc3339).unwrap();
        let to = OffsetDateTime::parse("2026-12-14T10:05:00Z", &Rfc3339).unwrap();
        let mut s = Scan::default();
        for l in [&u, &r, &blob(&u), &blob(&r)] {
            assert_eq!(s.line(l, &[(from, to)]), None);
        }
        assert!(s.bash.is_empty());
        // Blobs before or after the real lines do not fill the scan or pair twice.
        let mut s = Scan::default();
        assert_eq!(s.line(&blob(&u), &[]), None);
        assert_eq!(s.line(&u, &[]), None);
        assert_eq!(s.line(&blob(&u), &[]), None);
        assert_eq!(s.line(&r, &[]), Some("xcodebuild"));
        assert_eq!(s.line(&blob(&r), &[]), None);
        assert!(s.bash.is_empty());
    }

    #[test]
    fn the_scan_keeps_the_last_64_uses() {
        let mut s = Scan::default();
        for n in 0..=RECENT {
            s.line(&bash(&format!("t{n}"), "ls"), &[]);
        }
        let text = "bash: codesign: command not found";
        assert_eq!(s.line(&result("t0", text), &[]), None);
        assert_eq!(s.line(&result("t1", text), &[]), Some("codesign"));
    }

    #[test]
    fn the_question_names_the_command_and_the_step() {
        assert_eq!(
            question("xcodebuild", "agent"),
            "millhouse: this ticket needs a Mac. The agent ran xcodebuild (in step agent), which cannot run in the Linux sandbox. Do that part on your Mac, then answer with what happened, or tell the agent how to go on without it."
        );
    }
}
