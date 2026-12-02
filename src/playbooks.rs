//! Playbook files: `<millhouse home>/playbooks/*.toml`. Each file says which tickets it
//! applies to (`match`) and the steps to run before and after the agent, plus what to
//! do on a roadblock. `select` merges every file that fits a ticket, general to specific.

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::ticket::{Context, Ticket};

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

/// Which tickets a file applies to; every key given must fit, none given fits all.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Match {
    pub context: Option<Context>,
    pub project: Option<String>,
    pub tag: Option<String>,
}

impl Match {
    /// `context` is the context of the ticket's project (`None` when it has none).
    pub fn fits(&self, t: &Ticket, context: Option<Context>) -> bool {
        self.context.is_none_or(|c| context == Some(c))
            && self
                .project
                .as_ref()
                .is_none_or(|p| t.project.as_ref() == Some(p))
            && self.tag.as_ref().is_none_or(|g| t.tags.contains(g))
    }

    /// Which keys are set, as `context=0 project=1 tag=2`, for ordering.
    fn keys(&self) -> Vec<u8> {
        let mut k = Vec::new();
        if self.context.is_some() {
            k.push(0);
        }
        if self.project.is_some() {
            k.push(1);
        }
        if self.tag.is_some() {
            k.push(2);
        }
        k
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct PlaybookFile {
    /// File name, e.g. `millhouse.toml`.
    pub file: String,
    pub matcher: Match,
    pub before: Vec<StepDef>,
    pub after: Vec<StepDef>,
    pub on_roadblock: Vec<StepDef>,
    pub attempts: Option<u32>,
    pub budget: Budget,
    pub run_max_usd: Option<f64>,
}

/// The merged result of every file that fits a ticket.
#[derive(Debug, Clone, PartialEq)]
pub struct Selection {
    /// Names of the files used, in merge order.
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
    #[serde(rename = "match", default)]
    matcher: RawMatch,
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

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct RawMatch {
    context: Option<Context>,
    project: Option<String>,
    tag: Option<String>,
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
    let attempts = raw.roadblock.and_then(|r| r.attempts);
    if attempts.is_some_and(|a| a > MAX_ATTEMPTS) {
        return Err(format!("roadblock.attempts must be at most {MAX_ATTEMPTS}"));
    }
    let rb = raw.budget.unwrap_or_default();
    let run_max_usd = usd("[budget]", "run_max_usd", rb.run_max_usd)?;
    let budget = budget("[budget]", rb.model, rb.effort, rb.max_turns, rb.max_usd)?;
    let m = raw.matcher;
    Ok(PlaybookFile {
        file: file.to_string(),
        matcher: Match {
            context: m.context,
            project: non_blank("match.project", m.project)?,
            tag: non_blank("match.tag", m.tag)?,
        },
        before: steps(raw.before, "before")?,
        after: steps(raw.after, "after")?,
        on_roadblock: steps(raw.on_roadblock, "on_roadblock")?,
        attempts,
        budget,
        run_max_usd,
    })
}

/// Load every `*.toml` regular file in `dir`, sorted by name. A missing directory is
/// empty; any file that fails to parse is an error naming it.
pub fn load_dir(dir: &Path) -> Result<Vec<PlaybookFile>, String> {
    let entries = match std::fs::read_dir(dir) {
        Ok(e) => e,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(format!("playbooks {}: {e}", dir.display())),
    };
    let mut names = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|e| format!("playbooks {}: {e}", dir.display()))?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.ends_with(".toml") {
            continue;
        }
        // `fs::metadata` follows links; a dangling link is an error, not a skipped file.
        let meta =
            std::fs::metadata(dir.join(&name)).map_err(|e| format!("playbook {name}: {e}"))?;
        if meta.is_file() {
            names.push(name);
        }
    }
    names.sort();
    names
        .into_iter()
        .map(|name| {
            let text = std::fs::read_to_string(dir.join(&name))
                .map_err(|e| format!("playbook {name}: {e}"))?;
            parse(&name, &text).map_err(|e| format!("playbook {name}: {e}"))
        })
        .collect()
}

/// Merge the files that fit `t`: fewer match keys first, then by which keys, then by
/// file name; steps concatenate in that order and the last file to set attempts wins.
/// `context` is the context of the ticket's project, which `match.context` compares.
pub fn select(files: &[PlaybookFile], t: &Ticket, context: Option<Context>) -> Selection {
    let mut fit: Vec<&PlaybookFile> = files
        .iter()
        .filter(|f| f.matcher.fits(t, context))
        .collect();
    fit.sort_by_cached_key(|f| {
        let k = f.matcher.keys();
        (k.len(), k, f.file.clone())
    });
    let mut s = Selection::default();
    for f in fit {
        s.files.push(f.file.clone());
        s.before.extend(f.before.iter().cloned());
        s.after.extend(f.after.iter().cloned());
        s.on_roadblock.extend(f.on_roadblock.iter().cloned());
        if let Some(a) = f.attempts {
            s.attempts = a;
        }
        s.budget = f.budget.or(&s.budget);
        if f.run_max_usd.is_some() {
            s.run_max_usd = f.run_max_usd;
        }
    }
    s
}

/// What the runner would run for a ticket: the files that fit, the numbered steps by
/// phase and the retries. No fitting file means the built-in steps and no retries.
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
        out.push_str("no playbook files fit; the runner uses its built-in steps\n");
    } else {
        let _ = writeln!(out, "files: {}", sel.files.join(", "));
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
    let attempts = if sel.files.is_empty() {
        0
    } else {
        sel.attempts
    };
    let _ = writeln!(out, "retries: {attempts}");
    if let Some(u) = sel.run_max_usd {
        let _ = writeln!(out, "run budget: ${u} (estimate)");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ticket::{Context, Ticket};

    fn ticket(project: Option<&str>, tags: &[&str]) -> Ticket {
        let mut t = Ticket::parse("t-1", "+++\n+++\nbody\n").unwrap();
        t.project = project.map(String::from);
        t.tags = tags.iter().map(|s| s.to_string()).collect();
        t
    }

    #[test]
    fn parses_every_step_kind_and_roadblock() {
        let p = parse(
            "m.toml",
            r#"
match = { project = "millhouse" }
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
        assert_eq!(p.matcher.project.as_deref(), Some("millhouse"));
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
        assert!(parse("a.toml", "match = { projet = \"x\" }").is_err());
    }

    #[test]
    fn a_step_needs_exactly_one_kind() {
        assert!(parse("a.toml", "[[after]]\nname = \"n\"").is_err());
        assert!(parse("a.toml", "[[after]]\nrun = \"x\"\nskill = \"y\"").is_err());
        assert!(parse("a.toml", "[[after]]\nrun = \"  \"").is_err());
    }

    #[test]
    fn bad_values_are_errors() {
        assert!(parse("a.toml", "match = { context = \"home\" }").is_err());
        assert!(parse("a.toml", "match = { project = \"\" }").is_err());
        assert!(parse("a.toml", "match = { tag = \" \" }").is_err());
        assert!(parse("a.toml", "[roadblock]\nattempts = 11").is_err());
        assert!(parse("a.toml", "[roadblock]\nattempts = 10").is_ok());
        assert!(parse("a.toml", "[[after]]\nrun = \"x\"\nmax_secs = 0").is_err());
        assert!(parse("a.toml", "[[after]]\nskill = \"a b\"").is_err());
        assert!(parse("a.toml", "[[after]]\nskill = \"a:b_c-d\"").is_ok());
    }

    #[test]
    fn match_fits_every_given_key() {
        let t = ticket(Some("a"), &["x", "visual"]);
        let w = Some(Context::Work);
        assert!(Match::default().fits(&t, w));
        assert!(Match::default().fits(&t, None));
        let m = |c, p: Option<&str>, g: Option<&str>| Match {
            context: c,
            project: p.map(String::from),
            tag: g.map(String::from),
        };
        assert!(m(Some(Context::Work), None, None).fits(&t, w));
        assert!(!m(Some(Context::Work), None, None).fits(&t, None));
        assert!(!m(Some(Context::Personal), None, None).fits(&t, w));
        assert!(m(None, None, Some("visual")).fits(&t, w));
        assert!(!m(None, None, Some("nope")).fits(&t, w));
        assert!(m(None, Some("a"), Some("visual")).fits(&t, w));
        assert!(!m(None, Some("b"), Some("visual")).fits(&t, w));
        assert!(!m(None, Some("a"), None).fits(&ticket(None, &[]), w));
    }

    fn file(name: &str, toml: &str) -> PlaybookFile {
        parse(name, toml).unwrap()
    }

    #[test]
    fn select_orders_general_to_specific_then_file_name() {
        let step = |n: &str| {
            format!(
                "[[before]]\nrun = \"{n}\"\n[[after]]\nrun = \"{n}\"\n[[on_roadblock]]\nrun = \"{n}\"\n"
            )
        };
        let mk = |name: &str, m: &str| file(name, &format!("match = {m}\n{}", step(name)));
        let files = vec![
            mk("visual.toml", "{ tag = \"visual\" }"),
            mk("base.toml", "{}"),
            mk("z.toml", "{}"),
            mk("millhouse.toml", "{ project = \"millhouse\" }"),
            mk("work.toml", "{ context = \"work\" }"),
            mk("wv.toml", "{ context = \"work\", tag = \"visual\" }"),
            mk("wp.toml", "{ context = \"work\", project = \"millhouse\" }"),
            mk("pv.toml", "{ project = \"millhouse\", tag = \"visual\" }"),
        ];
        let t = ticket(Some("millhouse"), &["visual"]);
        let s = select(&files, &t, Some(Context::Work));
        let want = [
            "base.toml",
            "z.toml",
            "work.toml",
            "millhouse.toml",
            "visual.toml",
            "wp.toml",
            "wv.toml",
            "pv.toml",
        ];
        assert_eq!(s.files, want);
        let names = |v: &[StepDef]| v.iter().map(|d| d.name.clone()).collect::<Vec<_>>();
        assert_eq!(names(&s.before), want);
        assert_eq!(names(&s.after), want);
        assert_eq!(names(&s.on_roadblock), want);
        let none = select(&files, &ticket(None, &[]), None);
        assert_eq!(none.files, ["base.toml", "z.toml"]);
    }

    #[test]
    fn attempts_come_from_the_most_specific_file_that_sets_them() {
        let base = file("base.toml", "[roadblock]\nattempts = 5");
        let mh = file(
            "millhouse.toml",
            "match = { project = \"millhouse\" }\n[roadblock]\nattempts = 1",
        );
        let vis = file("visual.toml", "match = { tag = \"visual\" }");
        let t = ticket(Some("millhouse"), &["visual"]);
        assert_eq!(
            select(&[vis.clone(), mh, base.clone()], &t, None).attempts,
            1
        );
        assert_eq!(select(&[base], &t, None).attempts, 5);
        assert_eq!(select(&[vis], &t, None).attempts, DEFAULT_ATTEMPTS);
        assert_eq!(Selection::default().attempts, DEFAULT_ATTEMPTS);
    }

    #[test]
    fn load_dir_missing_is_empty_and_ignores_other_files() {
        let d = std::env::temp_dir().join(format!("mh-pb-{}-a", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        assert_eq!(load_dir(&d.join("nope")).unwrap().len(), 0);
        std::fs::create_dir_all(d.join("sub.toml")).unwrap();
        std::fs::write(d.join("a.toml"), "").unwrap();
        std::fs::write(d.join("notes.md"), "x").unwrap();
        let f = load_dir(&d).unwrap();
        assert_eq!(f.len(), 1);
        assert_eq!(f[0].file, "a.toml");
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn load_dir_follows_symlinks_and_errors_on_dangling_ones() {
        let d = std::env::temp_dir().join(format!("mh-pb-{}-c", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("real")).unwrap();
        std::fs::write(d.join("real").join("r.toml"), "").unwrap();
        std::os::unix::fs::symlink("real/r.toml", d.join("link.toml")).unwrap();
        let f = load_dir(&d).unwrap();
        assert_eq!(f.len(), 1, "{f:?}");
        assert_eq!(f[0].file, "link.toml");

        std::os::unix::fs::symlink("real/gone.toml", d.join("dangling.toml")).unwrap();
        let e = load_dir(&d).unwrap_err();
        assert!(e.starts_with("playbook dangling.toml: "), "{e}");
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn load_dir_names_the_broken_file() {
        let d = std::env::temp_dir().join(format!("mh-pb-{}-b", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("good.toml"), "").unwrap();
        std::fs::write(d.join("bad.toml"), "[[atfer]]").unwrap();
        let e = load_dir(&d).unwrap_err();
        assert!(e.starts_with("playbook bad.toml: "), "{e}");
        std::fs::remove_dir_all(&d).unwrap();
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
    fn budget_merges_per_key_most_specific_wins() {
        let base = file(
            "base.toml",
            "[budget]\nrun_max_usd = 10\nmodel = \"sonnet\"\nmax_turns = 9",
        );
        let work = file(
            "work.toml",
            "match = { context = \"work\" }\n[budget]\nmodel = \"haiku\"",
        );
        let t = ticket(None, &[]);
        let s = select(&[work.clone(), base.clone()], &t, Some(Context::Work));
        assert_eq!(s.budget.model.as_deref(), Some("haiku"));
        assert_eq!(s.budget.max_turns, Some(9));
        assert_eq!(s.run_max_usd, Some(10.0));
        let s = select(&[base], &t, Some(Context::Work));
        assert_eq!(s.budget.model.as_deref(), Some("sonnet"));
        assert_eq!(select(&[work], &t, Some(Context::Work)).run_max_usd, None);
        assert_eq!(Selection::default().budget, Budget::default());
    }

    #[test]
    fn describe_shows_budgets() {
        let p = parse(
            "m.toml",
            "[budget]\nmodel = \"sonnet\"\nmax_turns = 30\nrun_max_usd = 12.5\n[[before]]\nrun = \"make\"\n[[after]]\ninstruction = \"Review.\"\neffort = \"low\"\nmax_usd = 1.5\n[[after]]\nskill = \"pre-pr\"\n",
        )
        .unwrap();
        let out = describe(&select(&[p], &ticket(None, &[]), None));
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
        let plain = describe(&select(&[file("p.toml", "")], &ticket(None, &[]), None));
        assert!(!plain.contains("budget"), "{plain}");
    }

    #[test]
    fn describe_lists_files_steps_and_retries() {
        let none = describe(&Selection::default());
        assert!(none.starts_with("no playbook files fit; the runner uses its built-in steps\n"));
        assert!(none.contains("retries: 0\n"));

        let p = parse(
            "m.toml",
            "[[before]]\nrun = \"cargo fetch\"\n[[after]]\ninstruction = \"Check the README.\"\n[[after]]\nskill = \"pre-pr\"\n[[on_roadblock]]\nrun = \"git clean -fd\"\n[roadblock]\nattempts = 3\n",
        )
        .unwrap();
        let t = ticket(Some("x"), &[]);
        let out = describe(&select(&[p], &t, None));
        assert!(out.contains("files: m.toml\n"));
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
}
