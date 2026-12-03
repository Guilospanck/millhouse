//! Playbook files: `<millhouse home>/playbooks/<project>.toml`, one per project. A file
//! gives the steps to run before and after the agent, plus what to do on a roadblock.
//! `load_project` reads a project's file and `selection` turns it into what a run uses.

use std::path::Path;

use serde::{Deserialize, Serialize};

/// The error for a playbook that still has a `match` table.
pub const MATCH_GONE: &str =
    "playbooks are per project now: remove `match` and name the file `<project>.toml`";
/// Attempts at a roadblock when no file says otherwise.
pub const DEFAULT_ATTEMPTS: u32 = 2;
/// Largest `roadblock.attempts` a file may set.
pub const MAX_ATTEMPTS: u32 = 10;
/// Longest default step name taken from a `run` command.
const NAME_LEN: usize = 40;
/// Largest `max_turns` a file may set.
const MAX_TURNS: i64 = 1000;
/// Largest `max_usd` / `run_max_usd` a file may set.
const MAX_USD: f64 = 1000.0;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StepKind {
    /// Shell command.
    Run(String),
    /// Text handed to the agent.
    Instruction(String),
    /// Name of a skill for the agent to use.
    Skill(String),
}

/// Claude call limits; every key is optional. Dollar amounts are estimates. `max_turns` is
/// still parsed but ignored from the interactive-session runner on (a session has no turn
/// limit).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Budget {
    pub model: Option<String>,
    pub effort: Option<String>,
    pub max_turns: Option<u32>,
    pub max_usd: Option<f64>,
}

impl Budget {
    /// `self`'s keys win; missing ones come from `base`.
    pub fn or(&self, base: &Budget) -> Budget {
        Budget {
            model: self.model.clone().or_else(|| base.model.clone()),
            effort: self.effort.clone().or_else(|| base.effort.clone()),
            max_turns: self.max_turns.or(base.max_turns),
            max_usd: self.max_usd.or(base.max_usd),
        }
    }

    /// The set keys as `model=… effort=… max_turns=… max_usd=$…`; empty when none.
    fn summary(&self) -> String {
        let mut v = Vec::new();
        if let Some(m) = &self.model {
            v.push(format!("model={m}"));
        }
        if let Some(e) = &self.effort {
            v.push(format!("effort={e}"));
        }
        if let Some(t) = self.max_turns {
            v.push(format!("max_turns={t}"));
        }
        if let Some(u) = self.max_usd {
            v.push(format!("max_usd=${u}"));
        }
        v.join(" ")
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct StepDef {
    pub name: String,
    pub kind: StepKind,
    pub max_secs: Option<u64>,
    pub budget: Budget,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PlaybookFile {
    /// File name, e.g. `millhouse.toml`.
    pub file: String,
    pub before: Vec<StepDef>,
    pub after: Vec<StepDef>,
    pub on_roadblock: Vec<StepDef>,
    pub attempts: Option<u32>,
    pub budget: Budget,
    pub run_max_usd: Option<f64>,
}

/// What a run uses from its project's playbook file.
#[derive(Debug, Clone, PartialEq)]
pub struct Selection {
    /// The file used: none or one name.
    pub files: Vec<String>,
    pub before: Vec<StepDef>,
    pub after: Vec<StepDef>,
    pub on_roadblock: Vec<StepDef>,
    pub attempts: u32,
    /// The merged `[budget]` keys, applied to every Claude step.
    pub budget: Budget,
    pub run_max_usd: Option<f64>,
}

impl Default for Selection {
    fn default() -> Self {
        Selection {
            files: Vec::new(),
            before: Vec::new(),
            after: Vec::new(),
            on_roadblock: Vec::new(),
            attempts: DEFAULT_ATTEMPTS,
            budget: Budget::default(),
            run_max_usd: None,
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawFile {
    #[serde(rename = "match")]
    matcher: Option<toml::Value>,
    #[serde(default)]
    before: Vec<RawStep>,
    #[serde(default)]
    after: Vec<RawStep>,
    #[serde(default)]
    on_roadblock: Vec<RawStep>,
    roadblock: Option<RawRoadblock>,
    budget: Option<RawBudget>,
}

/// A TOML number; integers are fine where a dollar amount is wanted.
#[derive(Deserialize, Clone, Copy)]
#[serde(untagged)]
enum Num {
    Int(i64),
    Float(f64),
}

impl Num {
    fn f64(self) -> f64 {
        match self {
            Num::Int(i) => i as f64,
            Num::Float(f) => f,
        }
    }
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct RawBudget {
    model: Option<String>,
    effort: Option<String>,
    max_turns: Option<i64>,
    max_usd: Option<Num>,
    run_max_usd: Option<Num>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawStep {
    name: Option<String>,
    run: Option<String>,
    instruction: Option<String>,
    skill: Option<String>,
    max_secs: Option<u64>,
    model: Option<String>,
    effort: Option<String>,
    max_turns: Option<i64>,
    max_usd: Option<Num>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawRoadblock {
    attempts: Option<u32>,
}

fn non_blank(what: &str, v: Option<String>) -> Result<Option<String>, String> {
    match v {
        Some(s) if s.trim().is_empty() => Err(format!("{what} must not be empty")),
        v => Ok(v),
    }
}

/// Validate the four budget keys; `at` prefixes errors (`[budget]`, `[[before]]`).
fn budget(
    at: &str,
    model: Option<String>,
    effort: Option<String>,
    max_turns: Option<i64>,
    max_usd: Option<Num>,
) -> Result<Budget, String> {
    let err = |m: &str| format!("{at}: {m}");
    if let Some(m) = &model
        && (m.is_empty()
            || !m
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | ':' | '-')))
    {
        return Err(err(
            "model must be non-empty and only contain letters, digits, '.', '_', ':' and '-'",
        ));
    }
    if let Some(e) = &effort
        && !matches!(e.as_str(), "low" | "medium" | "high" | "xhigh" | "max")
    {
        return Err(err("effort must be one of low, medium, high, xhigh, max"));
    }
    let max_turns = match max_turns {
        Some(t) if !(1..=MAX_TURNS).contains(&t) => {
            return Err(err(&format!("max_turns must be between 1 and {MAX_TURNS}")));
        }
        t => t.map(|t| t as u32),
    };
    let max_usd = usd(at, "max_usd", max_usd)?;
    Ok(Budget {
        model,
        effort,
        max_turns,
        max_usd,
    })
}

fn usd(at: &str, key: &str, v: Option<Num>) -> Result<Option<f64>, String> {
    match v.map(Num::f64) {
        Some(u) if !(u > 0.0 && u <= MAX_USD) => Err(format!(
            "{at}: {key} must be greater than 0 and at most {MAX_USD}"
        )),
        u => Ok(u),
    }
}

fn step(raw: RawStep, section: &str) -> Result<StepDef, String> {
    let err = |m: &str| format!("[[{section}]]: {m}");
    let kind = match (raw.run, raw.instruction, raw.skill) {
        (Some(r), None, None) if !r.trim().is_empty() => StepKind::Run(r),
        (None, Some(i), None) if !i.trim().is_empty() => StepKind::Instruction(i),
        (None, None, Some(s)) => {
            let ok = !s.is_empty()
                && s.chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, ':' | '_' | '-'));
            if !ok {
                return Err(err(
                    "skill may only contain letters, digits, ':', '_' and '-'",
                ));
            }
            StepKind::Skill(s)
        }
        _ => {
            return Err(err(
                "needs exactly one non-empty key out of run, instruction, skill",
            ));
        }
    };
    if raw.max_secs == Some(0) {
        return Err(err("max_secs must be at least 1"));
    }
    let name = match non_blank("name", raw.name).map_err(|e| err(&e))? {
        Some(n) => n,
        None => match &kind {
            StepKind::Run(r) => r
                .trim()
                .lines()
                .next()
                .unwrap_or_default()
                .trim()
                .chars()
                .take(NAME_LEN)
                .collect(),
            StepKind::Instruction(_) => "instruction".to_string(),
            StepKind::Skill(s) => format!("skill {s}"),
        },
    };
    let budget = budget(
        &format!("[[{section}]]"),
        raw.model,
        raw.effort,
        raw.max_turns,
        raw.max_usd,
    )?;
    Ok(StepDef {
        name,
        kind,
        max_secs: raw.max_secs,
        budget,
    })
}

fn steps(raw: Vec<RawStep>, section: &str) -> Result<Vec<StepDef>, String> {
    raw.into_iter().map(|s| step(s, section)).collect()
}

/// Parse one playbook file. `file` is only used as its name.
pub fn parse(file: &str, text: &str) -> Result<PlaybookFile, String> {
    let raw: RawFile = toml::from_str(text).map_err(|e| e.to_string())?;
    if raw.matcher.is_some() {
        return Err(MATCH_GONE.into());
    }
    let attempts = raw.roadblock.and_then(|r| r.attempts);
    if attempts.is_some_and(|a| a > MAX_ATTEMPTS) {
        return Err(format!("roadblock.attempts must be at most {MAX_ATTEMPTS}"));
    }
    let rb = raw.budget.unwrap_or_default();
    let run_max_usd = usd("[budget]", "run_max_usd", rb.run_max_usd)?;
    let budget = budget("[budget]", rb.model, rb.effort, rb.max_turns, rb.max_usd)?;
    Ok(PlaybookFile {
        file: file.to_string(),
        before: steps(raw.before, "before")?,
        after: steps(raw.after, "after")?,
        on_roadblock: steps(raw.on_roadblock, "on_roadblock")?,
        attempts,
        budget,
        run_max_usd,
    })
}

/// The starter file for a new playbook: every section and key, all commented out. Lines
/// starting `## ` are prose; lines starting `# ` are the keys and sections, which a reader
/// enables by removing the `# `.
pub const TEMPLATE: &str = r##"## Playbook for this project's tickets. millhouse applies this file to every ticket of
## the project it is named after (<project>.toml). A run goes through these steps, in order:
##   prepare -> before -> agent -> check-result -> after -> pull request
## prepare, agent, check-result and pull request are built in; you add the before and
## after steps, and what to do when the agent hits a roadblock. Everything below is
## commented out: remove the "# " in front of a line to turn it on. An edit applies to
## the next run that starts.

## Steps that run before the agent starts, in order. Each is a [[before]] block.
# [[before]]
## A shell command, run in the repository.
# run = "cargo fetch"
## A short label shown in the plan (default: the first words of the command).
# name = "fetch dependencies"
## Seconds the command may take before it is stopped.
# max_secs = 600

## Steps that run after the agent and check-result. Each is an [[after]] block with
## exactly one of run, instruction or skill.
# [[after]]
## A shell command, run in the repository.
# run = "cargo test"
## Seconds the command may take before it is stopped.
# max_secs = 1200

# [[after]]
## Text handed to the agent as its next task.
# instruction = "Check that the README still matches the code."
## Model for this step only (overrides [budget]).
# model = "sonnet"
## Effort for this step only: low, medium, high, xhigh or max.
# effort = "high"
## Turn limit for this step, 1 to 1000 (ignored by interactive sessions).
# max_turns = 30
## Dollar limit for this step, more than 0 and at most 1000 (an estimate).
# max_usd = 2.5

# [[after]]
## The name of a skill for the agent to use.
# skill = "pre-pr"

## Steps that run first when the agent is sent back after a roadblock.
# [[on_roadblock]]
## A shell command that cleans up before the retry.
# run = "git checkout -- ."

## What happens at a roadblock.
# [roadblock]
## How many times the agent is sent back, 0 to 10 (default 2).
# attempts = 2

## Limits for every Claude step of this project; a step's own keys win.
# [budget]
## Model name, e.g. "sonnet".
# model = "sonnet"
## Effort: low, medium, high, xhigh or max.
# effort = "high"
## Turn limit, 1 to 1000 (ignored by interactive sessions).
# max_turns = 100
## Dollar limit per Claude call, more than 0 and at most 1000 (an estimate).
# max_usd = 5
## Dollar limit for the whole run, more than 0 and at most 1000 (an estimate).
# run_max_usd = 20
"##;

/// The playbook file name of `project`.
pub fn file_name(project: &str) -> String {
    format!("{project}.toml")
}

/// Load `<dir>/<project>.toml`. A missing file or folder is `Ok(None)`; a file that cannot
/// be read or parsed is `playbook <file>: <error>`. Links are followed.
pub fn load_project(dir: &Path, project: &str) -> Result<Option<PlaybookFile>, String> {
    if !crate::projects::valid_name(project) {
        return Err(format!("playbook: not a valid project name: {project}"));
    }
    let name = file_name(project);
    let text = match std::fs::read_to_string(dir.join(&name)) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("playbook {name}: {e}")),
    };
    parse(&name, &text)
        .map(Some)
        .map_err(|e| format!("playbook {name}: {e}"))
}

/// The most a saved playbook may hold.
pub const MAX_PLAYBOOK_BYTES: usize = 65536;

/// A project's playbook as the API and the TUI show it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlaybookView {
    /// Whether the project has a playbook file.
    pub exists: bool,
    /// The file's text, or the starter template when there is no file.
    pub text: String,
    /// The steps a run would use (the built-in ones with no file); none when the file is broken.
    pub steps: Option<String>,
    /// Why the file cannot be used.
    pub error: Option<String>,
}

/// Read `<dir>/<project>.toml` for display. A missing file shows the template and the
/// built-in steps; a broken one shows its text and its error.
pub fn view_project(dir: &Path, project: &str) -> Result<PlaybookView, String> {
    if !crate::projects::valid_name(project) {
        return Err(format!("playbook: not a valid project name: {project}"));
    }
    let name = file_name(project);
    let text = match std::fs::read_to_string(dir.join(&name)) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok(PlaybookView {
                exists: false,
                text: TEMPLATE.to_string(),
                steps: Some(describe(&selection(None))),
                error: None,
            });
        }
        Err(e) => return Err(format!("playbook {name}: {e}")),
    };
    Ok(match parse(&name, &text) {
        Ok(f) => PlaybookView {
            exists: true,
            steps: Some(describe(&selection(Some(&f)))),
            text,
            error: None,
        },
        Err(e) => PlaybookView {
            exists: true,
            text,
            steps: None,
            error: Some(format!("playbook {name}: {e}")),
        },
    })
}

/// Check `text`, then write it to `<dir>/<project>.toml` through a temp file in the same
/// folder and a rename. A parse failure is the parser's message and writes nothing.
pub fn save_project(dir: &Path, project: &str, text: &str) -> Result<PlaybookFile, String> {
    use std::io::Write;
    if !crate::projects::valid_name(project) {
        return Err(format!("not a valid project name: {project}"));
    }
    let name = file_name(project);
    let parsed = parse(&name, text)?;
    std::fs::create_dir_all(dir).map_err(|e| format!("playbooks folder: {e}"))?;
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    // A symlinked file keeps its link: the new text goes in next to the target and replaces it.
    let mut dest = dir.join(&name);
    if dest.symlink_metadata().is_ok_and(|m| m.is_symlink()) {
        dest = std::fs::canonicalize(&dest).map_err(|e| format!("playbook {name}: {e}"))?;
    }
    let tmp = dest.with_file_name(format!("{name}.tmp-{}-{nanos}", std::process::id()));
    let written = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp)
        .and_then(|mut f| f.write_all(text.as_bytes()).and_then(|()| f.sync_all()))
        .and_then(|()| std::fs::rename(&tmp, &dest));
    if let Err(e) = written {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("playbook {name}: {e}"));
    }
    Ok(parsed)
}

/// What a run uses: the file's steps and limits, or (no file) the built-in steps with no
/// retries.
pub fn selection(file: Option<&PlaybookFile>) -> Selection {
    match file {
        None => Selection {
            attempts: 0,
            ..Selection::default()
        },
        Some(f) => Selection {
            files: vec![f.file.clone()],
            before: f.before.clone(),
            after: f.after.clone(),
            on_roadblock: f.on_roadblock.clone(),
            attempts: f.attempts.unwrap_or(DEFAULT_ATTEMPTS),
            budget: f.budget.clone(),
            run_max_usd: f.run_max_usd,
        },
    }
}

/// What the runner would run for a ticket: the project's file, the numbered steps by
/// phase and the retries. No file means the built-in steps and no retries.
pub fn describe(sel: &Selection) -> String {
    use std::fmt::Write;
    fn line(
        out: &mut String,
        n: &mut usize,
        row: (&str, &str, &str),
        text: Option<&str>,
        budget: &Budget,
    ) {
        *n += 1;
        let _ = writeln!(out, "{n}. {}  {}  ({})", row.0, row.1, row.2);
        let b = budget.summary();
        if !b.is_empty() {
            let _ = writeln!(out, "      budget: {b}");
        }
        for l in text.into_iter().flat_map(str::lines) {
            let _ = writeln!(out, "      {l}");
        }
    }
    fn defs(out: &mut String, n: &mut usize, phase: &str, steps: &[StepDef], base: &Budget) {
        for s in steps {
            let (kind, text) = match &s.kind {
                StepKind::Run(t) => ("run", t.as_str()),
                StepKind::Instruction(t) => ("instruction", t.as_str()),
                StepKind::Skill(t) => ("skill", t.as_str()),
            };
            let b = match s.kind {
                StepKind::Run(_) => Budget::default(),
                _ => s.budget.or(base),
            };
            line(out, n, (phase, &s.name, kind), Some(text), &b);
        }
    }
    let mut out = String::new();
    if sel.files.is_empty() {
        out.push_str("no playbook for this project; the runner uses its built-in steps\n");
    } else {
        let _ = writeln!(out, "file: {}", sel.files.join(", "));
    }
    let n = &mut 0;
    let none = Budget::default();
    line(&mut out, n, ("prepare", "prepare", "built-in"), None, &none);
    defs(&mut out, n, "before", &sel.before, &sel.budget);
    line(
        &mut out,
        n,
        ("agent", "agent", "built-in"),
        None,
        &sel.budget,
    );
    line(
        &mut out,
        n,
        ("check", "check-result", "built-in"),
        None,
        &none,
    );
    defs(&mut out, n, "after", &sel.after, &sel.budget);
    // The agent's session opens the pull request, with the agent's budget.
    line(
        &mut out,
        n,
        ("last", crate::playbook::PULL_REQUEST, "built-in"),
        None,
        &sel.budget,
    );
    if !sel.on_roadblock.is_empty() {
        out.push_str("on a retry, first:\n");
        defs(&mut out, n, "on_roadblock", &sel.on_roadblock, &sel.budget);
    }
    let _ = writeln!(out, "retries: {}", sel.attempts);
    if let Some(u) = sel.run_max_usd {
        let _ = writeln!(out, "run budget: ${u} (estimate)");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parses_every_step_kind_and_roadblock() {
        let p = parse(
            "m.toml",
            r#"
[[before]]
run = "cargo fetch"
[[after]]
run = "cargo test\n# more"
max_secs = 1200
[[after]]
instruction = "Check the README."
[[after]]
skill = "pre-pr"
name = "pre pr"
[[on_roadblock]]
run = "git checkout -- ."
[roadblock]
attempts = 3
"#,
        )
        .unwrap();
        assert_eq!(p.before[0].kind, StepKind::Run("cargo fetch".into()));
        assert_eq!(p.after[0].name, "cargo test");
        assert_eq!(p.after[0].max_secs, Some(1200));
        assert_eq!(p.after[1].name, "instruction");
        assert_eq!(p.after[2].name, "pre pr");
        assert_eq!(p.on_roadblock.len(), 1);
        assert_eq!(p.attempts, Some(3));
    }

    #[test]
    fn default_names() {
        let long = format!("  {}\nsecond", "x".repeat(50));
        let p = parse(
            "a.toml",
            &format!("[[after]]\nrun = {long:?}\n[[after]]\nskill = \"pre-pr\"\n"),
        )
        .unwrap();
        assert_eq!(p.after[0].name, "x".repeat(40));
        assert_eq!(p.after[1].name, "skill pre-pr");
    }

    #[test]
    fn unknown_keys_are_errors() {
        assert!(
            parse("a.toml", "[[atfer]]\nrun = \"x\"")
                .unwrap_err()
                .contains("atfer")
        );
        assert!(parse("a.toml", "[[after]]\nrun = \"x\"\nmaxsecs = 3").is_err());
    }

    #[test]
    fn a_step_needs_exactly_one_kind() {
        assert!(parse("a.toml", "[[after]]\nname = \"n\"").is_err());
        assert!(parse("a.toml", "[[after]]\nrun = \"x\"\nskill = \"y\"").is_err());
        assert!(parse("a.toml", "[[after]]\nrun = \"  \"").is_err());
    }

    #[test]
    fn bad_values_are_errors() {
        assert!(parse("a.toml", "[roadblock]\nattempts = 11").is_err());
        assert!(parse("a.toml", "[roadblock]\nattempts = 10").is_ok());
        assert!(parse("a.toml", "[[after]]\nrun = \"x\"\nmax_secs = 0").is_err());
        assert!(parse("a.toml", "[[after]]\nskill = \"a b\"").is_err());
        assert!(parse("a.toml", "[[after]]\nskill = \"a:b_c-d\"").is_ok());
    }

    #[test]
    fn parses_budget_section_and_step_overrides() {
        let p = parse(
            "b.toml",
            "[budget]\nmodel = \"claude-sonnet-4.5:x_1\"\neffort = \"high\"\nmax_turns = 40\nmax_usd = 2.5\nrun_max_usd = 10\n[[after]]\ninstruction = \"Review.\"\nmodel = \"haiku\"\nmax_usd = 1\n[[before]]\nrun = \"make\"\n",
        )
        .unwrap();
        assert_eq!(
            p.budget,
            Budget {
                model: Some("claude-sonnet-4.5:x_1".into()),
                effort: Some("high".into()),
                max_turns: Some(40),
                max_usd: Some(2.5),
            }
        );
        assert_eq!(p.run_max_usd, Some(10.0));
        assert_eq!(
            p.after[0].budget,
            Budget {
                model: Some("haiku".into()),
                max_usd: Some(1.0),
                ..Budget::default()
            }
        );
        assert_eq!(p.before[0].budget, Budget::default());
        let none = parse("n.toml", "").unwrap();
        assert_eq!((none.budget, none.run_max_usd), (Budget::default(), None));
    }

    #[test]
    fn budget_values_are_validated() {
        let bad = [
            ("[budget]\nmodel = \"\"", "model"),
            ("[budget]\nmodel = \"a b\"", "model"),
            ("[budget]\nmodel = \"a;b\"", "model"),
            ("[budget]\neffort = \"extreme\"", "effort"),
            ("[budget]\nmax_turns = 0", "max_turns"),
            ("[budget]\nmax_turns = 1001", "max_turns"),
            ("[budget]\nmax_turns = -3", "max_turns"),
            ("[budget]\nmax_usd = 0", "max_usd"),
            ("[budget]\nmax_usd = -1.5", "max_usd"),
            ("[budget]\nmax_usd = 1000.5", "max_usd"),
            ("[budget]\nrun_max_usd = 0", "run_max_usd"),
            ("[budget]\nrun_max_usd = 1001", "run_max_usd"),
            ("[[before]]\ninstruction = \"x\"\nmodel = \"\"", "model"),
            ("[[before]]\ninstruction = \"x\"\neffort = \"no\"", "effort"),
            ("[[after]]\nskill = \"x\"\nmax_turns = 0", "max_turns"),
            ("[[after]]\nskill = \"x\"\nmax_usd = 0", "max_usd"),
        ];
        for (toml, key) in bad {
            let e = parse("b.toml", toml).unwrap_err();
            assert!(e.contains(key), "{toml}: {e}");
        }
        for ok in [
            "effort = \"max\"",
            "max_turns = 1000",
            "max_usd = 1000",
            "run_max_usd = 1000",
        ] {
            parse("b.toml", &format!("[budget]\n{ok}")).unwrap();
        }
    }

    #[test]
    fn run_max_usd_on_a_step_is_an_error() {
        let e = parse("b.toml", "[[before]]\nrun = \"x\"\nrun_max_usd = 5").unwrap_err();
        assert!(e.contains("run_max_usd"), "{e}");
    }

    #[test]
    fn describe_shows_budgets() {
        let p = parse(
            "m.toml",
            "[budget]\nmodel = \"sonnet\"\nmax_turns = 30\nrun_max_usd = 12.5\n[[before]]\nrun = \"make\"\n[[after]]\ninstruction = \"Review.\"\neffort = \"low\"\nmax_usd = 1.5\n[[after]]\nskill = \"pre-pr\"\n",
        )
        .unwrap();
        let out = describe(&selection(Some(&p)));
        assert!(
            out.contains("(agent)")
                || out.contains(
                    "agent  agent  (built-in)\n      budget: model=sonnet max_turns=30\n"
                ),
            "{out}"
        );
        assert!(
            out.contains(
                "(instruction)\n      budget: model=sonnet effort=low max_turns=30 max_usd=$1.5\n"
            ),
            "{out}"
        );
        assert!(
            out.contains("(skill)\n      budget: model=sonnet max_turns=30\n"),
            "{out}"
        );
        assert!(out.contains("(run)\n      make\n"), "{out}");
        assert!(!out.contains("prepare  (built-in)\n      budget"), "{out}");
        assert!(
            out.ends_with("retries: 2\nrun budget: $12.5 (estimate)\n"),
            "{out}"
        );
        let plain = describe(&selection(Some(&parse("p.toml", "").unwrap())));
        assert!(!plain.contains("budget"), "{plain}");
    }

    #[test]
    fn describe_lists_files_steps_and_retries() {
        let none = describe(&selection(None));
        assert!(
            none.starts_with("no playbook for this project; the runner uses its built-in steps\n")
        );
        assert!(none.contains("retries: 0\n"));

        let p = parse(
            "m.toml",
            "[[before]]\nrun = \"cargo fetch\"\n[[after]]\ninstruction = \"Check the README.\"\n[[after]]\nskill = \"pre-pr\"\n[[on_roadblock]]\nrun = \"git clean -fd\"\n[roadblock]\nattempts = 3\n",
        )
        .unwrap();
        let out = describe(&selection(Some(&p)));
        assert!(out.contains("file: m.toml\n"));
        assert!(out.contains("1. prepare  prepare  (built-in)\n"));
        assert!(out.contains("2. before  cargo fetch  (run)\n      cargo fetch\n"));
        assert!(out.contains("3. agent  agent  (built-in)\n"));
        assert!(out.contains("4. check  check-result  (built-in)\n"));
        assert!(out.contains("(instruction)\n      Check the README.\n"));
        assert!(out.contains("(skill)\n      pre-pr\n"));
        // The pull request is opened last, after every `after` step.
        assert!(out.contains("7. last  pull request  (built-in)\n"), "{out}");
        assert!(out.find("pre-pr").unwrap() < out.find("pull request").unwrap());
        assert!(out.find("pull request").unwrap() < out.find("on a retry").unwrap());
        assert!(out.contains("on_roadblock"));
        assert!(out.ends_with("retries: 3\n"));
    }

    fn dir(tag: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("mh-pb-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn match_table_is_an_error() {
        let e = parse("a.toml", "[match]\nproject = \"a\"\n").unwrap_err();
        assert_eq!(e, MATCH_GONE);
    }

    #[test]
    fn load_project_missing_is_none() {
        let d = dir("missing");
        assert_eq!(load_project(&d, "a"), Ok(None));
        assert_eq!(load_project(&d.join("nope"), "a"), Ok(None));
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn load_project_refuses_bad_names_and_reads_nothing_outside() {
        let d = dir("bad");
        std::fs::create_dir_all(d.join("in")).unwrap();
        std::fs::write(d.join("x.toml"), "").unwrap();
        std::fs::write(d.join("in/.x.toml"), "").unwrap();
        std::fs::write(d.join("in/a"), "").unwrap();
        for name in ["../x", ".x", "a/b", "", "-x"] {
            let e = load_project(&d.join("in"), name).unwrap_err();
            assert_eq!(e, format!("playbook: not a valid project name: {name}"));
        }
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn load_project_reads_only_its_file() {
        let d = dir("only");
        std::fs::write(d.join("a.toml"), "").unwrap();
        std::fs::write(d.join("b.toml"), "nonsense =").unwrap();
        assert!(matches!(load_project(&d, "a"), Ok(Some(_))));
        let e = load_project(&d, "b").unwrap_err();
        assert!(e.starts_with("playbook b.toml: "), "{e}");
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn load_project_follows_symlinks() {
        let d = dir("link");
        std::fs::create_dir_all(d.join("real")).unwrap();
        std::fs::write(d.join("real/r.toml"), "[roadblock]\nattempts = 4").unwrap();
        std::os::unix::fs::symlink("real/r.toml", d.join("a.toml")).unwrap();
        let f = load_project(&d, "a").unwrap().unwrap();
        assert_eq!((f.file.as_str(), f.attempts), ("a.toml", Some(4)));
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn save_project_keeps_a_symlink_and_writes_its_target() {
        let d = dir("savelink");
        std::fs::create_dir_all(d.join("real")).unwrap();
        std::fs::write(d.join("real/r.toml"), "").unwrap();
        std::os::unix::fs::symlink("real/r.toml", d.join("a.toml")).unwrap();
        save_project(&d, "a", "[roadblock]\nattempts = 5\n").unwrap();
        let meta = d.join("a.toml").symlink_metadata().unwrap();
        assert!(meta.is_symlink(), "still a link");
        let got = std::fs::read_to_string(d.join("real/r.toml")).unwrap();
        assert!(got.contains("attempts = 5"), "{got}");
        let left: Vec<_> = std::fs::read_dir(d.join("real")).unwrap().collect();
        assert_eq!(left.len(), 1, "no temp file left");
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn selection_defaults() {
        let none = selection(None);
        assert!(none.attempts == 0 && none.files.is_empty());
        let s = selection(Some(&parse("a.toml", "").unwrap()));
        assert_eq!(s.attempts, DEFAULT_ATTEMPTS);
        assert_eq!(s.files, ["a.toml"]);
        let s = selection(Some(
            &parse(
                "a.toml",
                "[roadblock]\nattempts = 1\n[budget]\nrun_max_usd = 3",
            )
            .unwrap(),
        ));
        assert_eq!((s.attempts, s.run_max_usd), (1, Some(3.0)));
    }

    #[test]
    fn template_parses_to_an_empty_playbook() {
        let f = parse("p.toml", TEMPLATE).unwrap();
        assert!(f.before.is_empty() && f.after.is_empty() && f.on_roadblock.is_empty());
        assert_eq!(f.attempts, None);
        assert_eq!(f.budget, Budget::default());
        assert_eq!(f.run_max_usd, None);
    }

    #[test]
    fn template_uncommented_parses() {
        let text: String = TEMPLATE
            .lines()
            .map(|l| match l.strip_prefix("# ") {
                Some(rest) => rest,
                None => l,
            })
            .collect::<Vec<_>>()
            .join("\n");
        let f = parse("p.toml", &text).unwrap();
        assert!(!f.before.is_empty() && !f.after.is_empty() && !f.on_roadblock.is_empty());
        assert!(f.attempts.is_some() && f.run_max_usd.is_some());
    }

    #[test]
    fn template_shows_every_key_the_parser_accepts() {
        for key in [
            "name",
            "run",
            "instruction",
            "skill",
            "max_secs",
            "model",
            "effort",
            "max_turns",
            "max_usd",
            "attempts",
            "run_max_usd",
        ] {
            assert!(TEMPLATE.contains(&format!("# {key} =")), "{key}");
        }
        for section in [
            "[[before]]",
            "[[after]]",
            "[[on_roadblock]]",
            "[roadblock]",
            "[budget]",
        ] {
            assert!(TEMPLATE.contains(&format!("# {section}")), "{section}");
        }
        // The parser rejects a key the template (and so this list) does not know.
        assert!(parse("a.toml", "[[after]]\nrun = \"x\"\ncolour = 1").is_err());
    }
}
