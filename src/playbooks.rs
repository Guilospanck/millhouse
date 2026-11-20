//! Playbook files: `<millhouse home>/playbooks/*.toml`. Each file says which tickets it
//! applies to (`match`) and the steps to run before and after the agent, plus what to
//! do on a roadblock. `select` merges every file that fits a ticket, general to specific.

use std::path::Path;

use serde::Deserialize;

use crate::ticket::{Context, Ticket};

/// Attempts at a roadblock when no file says otherwise.
pub const DEFAULT_ATTEMPTS: u32 = 2;
/// Largest `roadblock.attempts` a file may set.
pub const MAX_ATTEMPTS: u32 = 10;
/// Longest default step name taken from a `run` command.
const NAME_LEN: usize = 40;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StepKind {
    /// Shell command.
    Run(String),
    /// Text handed to the agent.
    Instruction(String),
    /// Name of a skill for the agent to use.
    Skill(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StepDef {
    pub name: String,
    pub kind: StepKind,
    pub max_secs: Option<u64>,
}

/// Which tickets a file applies to; every key given must fit, none given fits all.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Match {
    pub context: Option<Context>,
    pub project: Option<String>,
    pub tag: Option<String>,
}

impl Match {
    pub fn fits(&self, t: &Ticket) -> bool {
        self.context.is_none_or(|c| t.context == Some(c))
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlaybookFile {
    /// File name, e.g. `millhouse.toml`.
    pub file: String,
    pub matcher: Match,
    pub before: Vec<StepDef>,
    pub after: Vec<StepDef>,
    pub on_roadblock: Vec<StepDef>,
    pub attempts: Option<u32>,
}

/// The merged result of every file that fits a ticket.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Selection {
    /// Names of the files used, in merge order.
    pub files: Vec<String>,
    pub before: Vec<StepDef>,
    pub after: Vec<StepDef>,
    pub on_roadblock: Vec<StepDef>,
    pub attempts: u32,
}

impl Default for Selection {
    fn default() -> Self {
        Selection {
            files: Vec::new(),
            before: Vec::new(),
            after: Vec::new(),
            on_roadblock: Vec::new(),
            attempts: DEFAULT_ATTEMPTS,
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
    Ok(StepDef {
        name,
        kind,
        max_secs: raw.max_secs,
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
pub fn select(files: &[PlaybookFile], t: &Ticket) -> Selection {
    let mut fit: Vec<&PlaybookFile> = files.iter().filter(|f| f.matcher.fits(t)).collect();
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
    }
    s
}

/// What the runner would run for a ticket: the files that fit, the numbered steps by
/// phase and the retries. No fitting file means the built-in steps and no retries.
pub fn describe(sel: &Selection) -> String {
    use std::fmt::Write;
    fn line(out: &mut String, n: &mut usize, row: (&str, &str, &str), text: Option<&str>) {
        *n += 1;
        let _ = writeln!(out, "{n}. {}  {}  ({})", row.0, row.1, row.2);
        for l in text.into_iter().flat_map(str::lines) {
            let _ = writeln!(out, "      {l}");
        }
    }
    fn defs(out: &mut String, n: &mut usize, phase: &str, steps: &[StepDef]) {
        for s in steps {
            let (kind, text) = match &s.kind {
                StepKind::Run(t) => ("run", t.as_str()),
                StepKind::Instruction(t) => ("instruction", t.as_str()),
                StepKind::Skill(t) => ("skill", t.as_str()),
            };
            line(out, n, (phase, &s.name, kind), Some(text));
        }
    }
    let mut out = String::new();
    if sel.files.is_empty() {
        out.push_str("no playbook files fit; the runner uses its built-in steps\n");
    } else {
        let _ = writeln!(out, "files: {}", sel.files.join(", "));
    }
    let n = &mut 0;
    line(&mut out, n, ("prepare", "prepare", "built-in"), None);
    defs(&mut out, n, "before", &sel.before);
    line(&mut out, n, ("agent", "agent", "built-in"), None);
    line(&mut out, n, ("check", "check-result", "built-in"), None);
    defs(&mut out, n, "after", &sel.after);
    if !sel.on_roadblock.is_empty() {
        out.push_str("on a retry, first:\n");
        defs(&mut out, n, "on_roadblock", &sel.on_roadblock);
    }
    let attempts = if sel.files.is_empty() {
        0
    } else {
        sel.attempts
    };
    let _ = writeln!(out, "retries: {attempts}");
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ticket::{Context, Ticket};

    fn ticket(project: Option<&str>, context: Option<Context>, tags: &[&str]) -> Ticket {
        let mut t = Ticket::parse("t-1", "+++\n+++\nbody\n").unwrap();
        t.project = project.map(String::from);
        t.context = context;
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
        let t = ticket(Some("a"), Some(Context::Work), &["x", "visual"]);
        assert!(Match::default().fits(&t));
        let m = |c, p: Option<&str>, g: Option<&str>| Match {
            context: c,
            project: p.map(String::from),
            tag: g.map(String::from),
        };
        assert!(m(Some(Context::Work), None, None).fits(&t));
        assert!(!m(Some(Context::Personal), None, None).fits(&t));
        assert!(m(None, None, Some("visual")).fits(&t));
        assert!(!m(None, None, Some("nope")).fits(&t));
        assert!(m(None, Some("a"), Some("visual")).fits(&t));
        assert!(!m(None, Some("b"), Some("visual")).fits(&t));
        assert!(!m(None, Some("a"), None).fits(&ticket(None, None, &[])));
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
        let t = ticket(Some("millhouse"), Some(Context::Work), &["visual"]);
        let s = select(&files, &t);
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
        let none = select(&files, &ticket(None, None, &[]));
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
        let t = ticket(Some("millhouse"), None, &["visual"]);
        assert_eq!(select(&[vis.clone(), mh, base.clone()], &t).attempts, 1);
        assert_eq!(select(&[base], &t).attempts, 5);
        assert_eq!(select(&[vis], &t).attempts, DEFAULT_ATTEMPTS);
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
    fn describe_lists_files_steps_and_retries() {
        let none = describe(&Selection::default());
        assert!(none.starts_with("no playbook files fit; the runner uses its built-in steps\n"));
        assert!(none.contains("retries: 0\n"));

        let p = parse(
            "m.toml",
            "[[before]]\nrun = \"cargo fetch\"\n[[after]]\ninstruction = \"Check the README.\"\n[[after]]\nskill = \"pre-pr\"\n[[on_roadblock]]\nrun = \"git clean -fd\"\n[roadblock]\nattempts = 3\n",
        )
        .unwrap();
        let t = ticket(Some("x"), None, &[]);
        let out = describe(&select(&[p], &t));
        assert!(out.contains("files: m.toml\n"));
        assert!(out.contains("1. prepare  prepare  (built-in)\n"));
        assert!(out.contains("2. before  cargo fetch  (run)\n      cargo fetch\n"));
        assert!(out.contains("3. agent  agent  (built-in)\n"));
        assert!(out.contains("4. check  check-result  (built-in)\n"));
        assert!(out.contains("(instruction)\n      Check the README.\n"));
        assert!(out.contains("(skill)\n      pre-pr\n"));
        assert!(out.contains("on_roadblock"));
        assert!(out.ends_with("retries: 3\n"));
    }
}
