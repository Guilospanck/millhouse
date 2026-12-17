//! The image box: what building a project's new sandbox image does, from the server's
//! preview (`GET /api/projects/{name}/image`), and the owner's answer. No drawing, no I/O.
//! Mirrored by `web/src/lib/image-box.ts`.
//!
//! Keys: each answer's own (`y` build, `d` delete and recreate, `n` run without it), `j/k`
//! scroll, `esc` closes. An answer the server marks `refused` (runs use the sandbox) says
//! why instead of being sent. `d` only arms the delete (the box opens by itself, so a key
//! meant for the board can land here): the sandbox's name is typed and enter sends it; esc
//! goes back to the answers.

use super::actions::clean;
use super::line_input::LineInput;
use crate::ticket::{Status, Ticket};
use crate::toolchains::IMAGE_KIND;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Choice {
    /// The answer's text, as the server takes it (`build`, `delete and recreate`, ...).
    pub answer: String,
    pub key: char,
    pub steps: Vec<String>,
    pub keeps: Vec<String>,
    pub loses: Vec<String>,
    pub refused: Option<String>,
}

/// The answer that deletes the sandbox: armed first, then confirmed by its typed name.
pub const DELETE_ANSWER: &str = "delete and recreate";

/// The most characters the typed sandbox name holds.
const MAX_TYPED: usize = 100;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Phase {
    Choosing,
    /// `d` armed the delete: the sandbox's name is being typed (`wrong`: enter was pressed
    /// on another name).
    Armed {
        typed: LineInput,
        wrong: bool,
    },
    /// The answer is on its way.
    Sending(String),
    /// The server took it: what happens now; any key closes.
    Sent(Vec<String>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Out {
    None,
    Close,
    /// Send this answer with the box's code.
    Confirm(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageBox {
    pub project: String,
    pub sandbox: String,
    pub sandbox_exists: bool,
    /// `id: why` of each toolchain the sandbox lacks.
    pub needs: Vec<String>,
    pub tag: String,
    pub base: String,
    pub built: bool,
    pub dockerfile: Vec<String>,
    pub verify: Vec<String>,
    pub notes: Vec<String>,
    pub problem: Option<String>,
    pub choices: Vec<Choice>,
    pub code: String,
    /// The sandbox's image work, as one line, when there is one.
    pub work: Option<String>,
    /// Lines scrolled off the top.
    pub scroll: usize,
    pub phase: Phase,
    pub error: Option<String>,
}

fn strs(v: &Value) -> Vec<String> {
    v.as_array()
        .map(|a| a.iter().filter_map(Value::as_str).map(clean).collect())
        .unwrap_or_default()
}

/// The answer's label on a button or a key line.
pub fn label(answer: &str) -> &'static str {
    match answer {
        "build" => "Build",
        "build and move" => "Build and move",
        "delete and recreate" => "Delete and recreate",
        "run without it" => "Run without it",
        _ => "?",
    }
}

/// The sandbox's image work (`image_work` of a project or a preview) as one line.
pub fn work_line(w: &Value) -> Option<String> {
    let step = w.get("step")?.as_str()?;
    let image = clean(w.get("image").and_then(Value::as_str).unwrap_or(""));
    let what = match step {
        "build" => format!("building the image {image}"),
        "park" => "stopping the sandbox's agents and closing its sessions".to_string(),
        "export" => "archiving the sandbox's home on this computer".to_string(),
        "delete" => "deleting the sandbox".to_string(),
        "recreate" => format!("creating the sandbox from {image}"),
        "import" => "unpacking the archive into the new sandbox".to_string(),
        "resume" => "starting the stopped agents again".to_string(),
        "write" => format!("writing {image} into the project files"),
        "requeue" => "queuing the tickets that waited for it".to_string(),
        "done" => format!("done: the sandbox's projects have the image {image}"),
        _ => return None,
    };
    if let Some(e) = w.get("error").and_then(Value::as_str) {
        return Some(format!(
            "stopped while {what}: {}",
            crate::tui::actions::clean_lines(e)
        ));
    }
    if w.get("running").and_then(Value::as_bool) == Some(true) {
        Some(format!("{what}…"))
    } else {
        Some(what)
    }
}

/// What the server's answer to a confirm says happens now.
pub fn sent_lines(v: &Value) -> Vec<String> {
    if v.get("done").and_then(Value::as_bool) == Some(true) {
        let mut out = vec![];
        for g in v["ignored"].as_array().into_iter().flatten() {
            out.push(format!(
                "{} left out of {} (T adds it back)",
                strs(&g["ids"]).join(", "),
                clean(g["project"].as_str().unwrap_or(""))
            ));
        }
        let q = strs(&v["queued"]);
        if !q.is_empty() {
            out.push(format!("queued again: {}", q.join(", ")));
        }
        if out.is_empty() {
            out.push("nothing to change".into());
        }
        return out;
    }
    let image = clean(v["image"].as_str().unwrap_or(""));
    let answer = clean(v["answer"].as_str().unwrap_or(""));
    if answer == "build and move" {
        let sandbox = clean(v["sandbox"].as_str().unwrap_or(""));
        return vec![
            format!("started: {answer}"),
            format!(
                "{sandbox}'s agents stop, its home moves into {sandbox} made again from \
                 {image}, then they go on where they were; the project shows each step"
            ),
        ];
    }
    vec![
        format!("started: {answer}"),
        format!(
            "{image} is being made; the project shows each step, and the waiting tickets \
             are queued once it is written"
        ),
    ]
}

/// The warning under a project whose toolchain needs an image, and what to do about it.
pub const NEEDS_IMAGE: &str = "⚠ needs an image";
/// The hint on a row of its own under the warning: each part, and whether it is a key (bold
/// bright; the rest is normal text). Never cut in the middle of a key.
pub const NEEDS_IMAGE_HINT: &[(&str, bool)] = &[
    ("T", true),
    (" then ", false),
    ("b", true),
    (" builds it", false),
];

/// The hint's text, `T then b builds it`.
pub fn needs_image_hint() -> String {
    NEEDS_IMAGE_HINT.iter().map(|(t, _)| *t).collect()
}

/// The line under a project in the left part about its image, from its list entry:
/// `(warn, text)`. While the image is made, the step; when it stopped, why; else, when a
/// toolchain needs an image (or `waits`: a ticket of it waits for one), `⚠ needs an image`
/// and, true, the hint ([`NEEDS_IMAGE_HINT`]) that goes on a row under it.
pub fn project_line(entry: &Value, waits: bool) -> Option<(bool, String, bool)> {
    if let Some(w) = entry.get("image_work").filter(|w| !w.is_null()) {
        let line = work_line(w)?;
        // one row: a runtime hint is short here, the whole of it shows in the image box
        let line = crate::tui::rich::one_line(&line);
        if w.get("running").and_then(Value::as_bool) == Some(true) {
            return Some((false, format!("🧰 {line}"), false));
        }
        if w.get("error").is_some_and(|e| !e.is_null()) {
            return Some((true, format!("⚠ image {line}"), false));
        }
    }
    let needs = entry["toolchains"]
        .as_array()
        .is_some_and(|a| a.iter().any(|t| t["state"].as_str() == Some("needs_image")));
    (needs || waits).then(|| (true, NEEDS_IMAGE.to_string(), true))
}

/// Whether `t` waits for a new image.
pub fn waits_for_image(t: &Ticket) -> bool {
    t.status == Status::Blocked && t.blocked_kind.as_deref() == Some(IMAGE_KIND)
}

impl ImageBox {
    /// The box for a preview; `None` when the preview lacks the project, the code or the
    /// Dockerfile.
    pub fn from_preview(v: &Value) -> Option<ImageBox> {
        let project = clean(v["project"].as_str()?);
        let code = clean(v["confirm_code"].as_str()?);
        let dockerfile = v["dockerfile"]
            .as_str()?
            .lines()
            .map(clean)
            .collect::<Vec<_>>();
        let choices = v["choices"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|c| {
                        Some(Choice {
                            answer: clean(c["answer"].as_str()?),
                            key: c["key"].as_str()?.chars().next()?,
                            steps: strs(&c["steps"]),
                            keeps: strs(&c["keeps"]),
                            loses: strs(&c["loses"]),
                            refused: c["refused"].as_str().map(clean),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        Some(ImageBox {
            project,
            sandbox: clean(v["sandbox"].as_str().unwrap_or("")),
            sandbox_exists: v["sandbox_exists"].as_bool() == Some(true),
            needs: v["needs"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|n| {
                    Some(format!(
                        "{}: {}",
                        clean(n["id"].as_str()?),
                        clean(n["why"].as_str().unwrap_or(""))
                    ))
                })
                .collect(),
            tag: clean(v["tag"].as_str().unwrap_or("")),
            base: clean(v["base"].as_str().unwrap_or("")),
            built: v["built"].as_bool() == Some(true),
            dockerfile,
            verify: strs(&v["verify"]),
            notes: strs(&v["notes"]),
            problem: v["problem"].as_str().map(clean),
            choices,
            code,
            work: v.get("work").and_then(work_line),
            scroll: 0,
            phase: Phase::Choosing,
            error: None,
        })
    }

    pub fn title(&self) -> String {
        format!("new image for {}", self.project)
    }

    /// The key line: each open answer's key, then scrolling and closing.
    pub fn hint(&self) -> String {
        if let Phase::Armed { typed, .. } = &self.phase {
            return if !self.sandbox.is_empty() && *typed == self.sandbox {
                "enter deletes and recreates · esc goes back".into()
            } else {
                "type the sandbox's name · esc goes back".into()
            };
        }
        // an answer the server refused is not offered here: its reason is in the text
        let mut parts: Vec<String> = self
            .choices
            .iter()
            .filter(|c| c.refused.is_none())
            .map(|c| format!("{} {}", c.key, label(&c.answer).to_lowercase()))
            .collect();
        parts.push("j/k scroll".into());
        parts.push("esc closes".into());
        parts.join(" · ")
    }

    pub fn key(&mut self, k: KeyEvent) -> Out {
        match &self.phase {
            Phase::Sending(_) => {
                return if k.code == KeyCode::Esc {
                    Out::Close
                } else {
                    Out::None
                };
            }
            Phase::Sent(_) => return Out::Close,
            Phase::Armed { .. } => return self.armed_key(k),
            Phase::Choosing => {}
        }
        if k.modifiers.contains(KeyModifiers::CONTROL) {
            return Out::None;
        }
        match k.code {
            KeyCode::Esc => Out::Close,
            KeyCode::Down | KeyCode::Char('j') => {
                self.scroll += 1;
                Out::None
            }
            KeyCode::Up | KeyCode::Char('k') => {
                self.scroll = self.scroll.saturating_sub(1);
                Out::None
            }
            KeyCode::Char(c) => match self.choices.iter().find(|ch| ch.key == c) {
                Some(ch) => match &ch.refused {
                    Some(why) => {
                        self.error = Some(why.clone());
                        Out::None
                    }
                    None if ch.answer == DELETE_ANSWER => {
                        if self.sandbox.is_empty() {
                            self.error =
                                Some("the preview names no sandbox; esc and b again".into());
                        } else {
                            self.error = None;
                            self.phase = Phase::Armed {
                                typed: LineInput::new(),
                                wrong: false,
                            };
                        }
                        Out::None
                    }
                    None => {
                        self.error = None;
                        Out::Confirm(ch.answer.clone())
                    }
                },
                None => Out::None,
            },
            _ => Out::None,
        }
    }

    /// A key while the delete is armed: typing, backspace, enter (the exact sandbox name
    /// sends the delete), esc (back to the answers).
    fn armed_key(&mut self, k: KeyEvent) -> Out {
        let Phase::Armed { typed, wrong } = &mut self.phase else {
            return Out::None;
        };
        match k.code {
            KeyCode::Esc => self.phase = Phase::Choosing,
            KeyCode::Enter => {
                if !self.sandbox.is_empty() && *typed == self.sandbox {
                    return Out::Confirm(DELETE_ANSWER.into());
                }
                *wrong = true;
            }
            _ => {
                // one more character fits only below the cap (a paste is cut at it)
                let before = typed.clone();
                if typed.key(k) {
                    if typed.chars().count() > MAX_TYPED {
                        *typed = before;
                    }
                    *wrong = false;
                }
            }
        }
        Out::None
    }

    /// The lines under the box while the delete is armed: the ask, what is typed, and
    /// whether enter was pressed on another name. Empty otherwise.
    pub fn armed_lines(&self) -> Vec<String> {
        let Phase::Armed { typed, wrong } = &self.phase else {
            return vec![];
        };
        let mut v = vec![
            format!("type {} and enter to delete it:", self.sandbox),
            format!("> {}", typed.with_cursor()),
        ];
        if *wrong {
            v.push(format!("that is not {}", self.sandbox));
        }
        v
    }

    /// Every line of the box's text, top to bottom (the drawing scrolls and styles them).
    pub fn lines(&self) -> Vec<String> {
        let mut v = vec![];
        for n in &self.needs {
            v.push(format!("needs {n}"));
        }
        v.push(format!(
            "image: {} ({}), from {}",
            self.tag,
            if self.built { "built" } else { "not built yet" },
            self.base
        ));
        v.push(if self.sandbox_exists {
            format!("sandbox: {} exists", self.sandbox)
        } else {
            format!("sandbox: {} does not exist yet", self.sandbox)
        });
        for n in &self.notes {
            v.push(format!("note: {n}"));
        }
        if let Some(p) = &self.problem {
            v.push(format!("osh refused the Dockerfile: {p}"));
        }
        v.push(String::new());
        v.push("Dockerfile:".into());
        for l in &self.dockerfile {
            v.push(format!("  {l}"));
        }
        if !self.verify.is_empty() {
            v.push(format!(
                "checked in the new image: {}",
                self.verify.join(" ; ")
            ));
        }
        for c in &self.choices {
            v.push(String::new());
            v.push(format!("{} {}", c.key, label(&c.answer)));
            for (i, s) in c.steps.iter().enumerate() {
                v.push(format!("  {}. {s}", i + 1));
            }
            for l in &c.loses {
                v.push(format!("  loses: {l}"));
            }
            for k in &c.keeps {
                v.push(format!("  keeps: {k}"));
            }
            if let Some(r) = &c.refused {
                v.push(format!("  {r}"));
            }
        }
        if self.choices.is_empty() && self.work.is_none() {
            v.push(String::new());
            v.push("no answer is open now".into());
        }
        if let Some(w) = &self.work {
            v.push(String::new());
            v.push(w.clone());
        }
        v
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn key(c: KeyCode) -> KeyEvent {
        KeyEvent::new(c, KeyModifiers::NONE)
    }

    pub(crate) fn preview(exists: bool) -> Value {
        let mut choices = vec![];
        if exists {
            choices.push(json!({"answer": "delete and recreate", "key": "d",
                "steps": ["build the image mh-tc-1:latest (downloads a lot)", "delete mh-p-bob"],
                "keeps": ["branches already pushed"],
                "loses": ["everything in /sandbox of mh-p-bob"]}));
        } else {
            choices.push(json!({"answer": "build", "key": "y",
                "steps": ["build the image mh-tc-1:latest (downloads a lot)"], "keeps": [], "loses": []}));
        }
        choices.push(json!({"answer": "run without it", "key": "n",
            "steps": ["stop asking for rust"], "keeps": ["mh-p-bob as it is"], "loses": []}));
        json!({
            "project": "bob", "sandbox": "mh-p-bob", "sandbox_exists": exists,
            "needs": [{"id": "rust", "why": "cargo needs a C linker (cc), which needs root"}],
            "image": "mh-tc-1", "tag": "mh-tc-1:latest", "base": "claude-code:latest",
            "built": false,
            "dockerfile": "FROM claude-code:latest\nUSER root\nRUN apt-get update\nUSER node\n",
            "verify": ["cargo --version && cc --version"], "notes": [],
            "answers": choices.iter().map(|c| c["answer"].clone()).collect::<Vec<_>>(),
            "choices": choices, "waiting": ["bob/T-0003"], "confirm_code": "c0de1234",
        })
    }

    #[test]
    fn the_box_shows_the_whole_dockerfile_and_each_answer() {
        let b = ImageBox::from_preview(&preview(false)).unwrap();
        assert_eq!(b.title(), "new image for bob");
        assert_eq!(b.code, "c0de1234");
        let text = b.lines().join("\n");
        for want in [
            "needs rust: cargo needs a C linker (cc), which needs root",
            "image: mh-tc-1:latest (not built yet), from claude-code:latest",
            "sandbox: mh-p-bob does not exist yet",
            "  FROM claude-code:latest",
            "  USER node",
            "y Build",
            "  1. build the image mh-tc-1:latest (downloads a lot)",
            "n Run without it",
        ] {
            assert!(text.contains(want), "{want}\n{text}");
        }
        assert_eq!(
            b.hint(),
            "y build · n run without it · j/k scroll · esc closes"
        );
        let b = ImageBox::from_preview(&preview(true)).unwrap();
        let text = b.lines().join("\n");
        assert!(text.contains("d Delete and recreate"), "{text}");
        assert!(
            text.contains("  loses: everything in /sandbox of mh-p-bob"),
            "{text}"
        );
        assert!(!text.contains("y Build"), "{text}");
        assert!(ImageBox::from_preview(&json!({"project": "bob"})).is_none());
    }

    #[test]
    fn keys_send_an_offered_answer_and_scroll_and_close() {
        let mut b = ImageBox::from_preview(&preview(true)).unwrap();
        assert_eq!(b.key(key(KeyCode::Char('y'))), Out::None, "not offered");
        b.key(key(KeyCode::Char('j')));
        b.key(key(KeyCode::Char('j')));
        b.key(key(KeyCode::Char('k')));
        assert_eq!(b.scroll, 1);
        assert_eq!(
            b.key(key(KeyCode::Char('n'))),
            Out::Confirm("run without it".into())
        );
        assert_eq!(b.key(key(KeyCode::Esc)), Out::Close);
        b.phase = Phase::Sending("run without it".into());
        assert_eq!(b.key(key(KeyCode::Char('d'))), Out::None);
        assert_eq!(b.key(key(KeyCode::Esc)), Out::Close);
        b.phase = Phase::Sent(vec![]);
        assert_eq!(b.key(key(KeyCode::Char('x'))), Out::Close);
    }

    fn typed(b: &mut ImageBox, s: &str) -> Out {
        let mut out = Out::None;
        for c in s.chars() {
            out = b.key(key(KeyCode::Char(c)));
        }
        out
    }

    #[test]
    fn the_typed_sandbox_name_inserts_at_the_cursor() {
        let mut b = ImageBox::from_preview(&preview(true)).unwrap();
        b.key(key(KeyCode::Char('d')));
        typed(&mut b, "mh-pbob");
        for _ in 0..3 {
            b.key(key(KeyCode::Left));
        }
        typed(&mut b, "-");
        assert!(matches!(&b.phase, Phase::Armed { typed, .. } if typed == "mh-p-bob"));
        assert_eq!(
            b.key(key(KeyCode::Enter)),
            Out::Confirm("delete and recreate".into())
        );
    }

    #[test]
    fn the_hint_offers_enter_only_on_the_full_name_and_skips_refused_answers() {
        let mut b = ImageBox::from_preview(&preview(true)).unwrap();
        assert_eq!(
            b.hint(),
            "d delete and recreate · n run without it · j/k scroll · esc closes"
        );
        b.choices[1].refused = Some("runs use the sandbox".into());
        assert_eq!(b.hint(), "d delete and recreate · j/k scroll · esc closes");
        b.key(key(KeyCode::Char('d')));
        for c in "mh-p-bob".chars() {
            b.key(key(KeyCode::Char(c)));
        }
        assert_eq!(b.hint(), "enter deletes and recreates · esc goes back");
    }

    #[test]
    fn d_only_arms_the_delete_and_the_typed_sandbox_name_confirms_it() {
        let mut b = ImageBox::from_preview(&preview(true)).unwrap();
        // A stray `d` (the box opens by itself) sends nothing.
        assert_eq!(b.key(key(KeyCode::Char('d'))), Out::None);
        assert_eq!(
            b.phase,
            Phase::Armed {
                typed: LineInput::new(),
                wrong: false
            }
        );
        assert_eq!(b.hint(), "type the sandbox's name · esc goes back");
        assert!(
            b.armed_lines()
                .contains(&"type mh-p-bob and enter to delete it:".to_string()),
            "{:?}",
            b.armed_lines()
        );
        // While armed, the answers' keys are only typed.
        assert_eq!(typed(&mut b, "n"), Out::None);
        assert_eq!(b.key(key(KeyCode::Enter)), Out::None, "wrong name");
        assert!(matches!(&b.phase, Phase::Armed { wrong: true, typed } if typed == "n"));
        assert!(
            b.armed_lines()
                .contains(&"that is not mh-p-bob".to_string())
        );
        b.key(key(KeyCode::Backspace));
        assert!(matches!(&b.phase, Phase::Armed { wrong: false, typed } if typed.is_empty()));
        // esc goes back to the answers, and does not close.
        typed(&mut b, "mh-p");
        assert_eq!(b.key(key(KeyCode::Esc)), Out::None);
        assert_eq!(b.phase, Phase::Choosing);
        // Armed again, the typed name starts empty; the exact name and enter send it.
        b.key(key(KeyCode::Char('d')));
        typed(&mut b, "mh-p-bob");
        assert_eq!(
            b.key(key(KeyCode::Enter)),
            Out::Confirm("delete and recreate".into())
        );
    }

    #[test]
    fn d_does_not_arm_without_a_sandbox_name() {
        let mut v = preview(true);
        v["sandbox"] = json!("");
        let mut b = ImageBox::from_preview(&v).unwrap();
        assert_eq!(b.key(key(KeyCode::Char('d'))), Out::None);
        assert_eq!(b.phase, Phase::Choosing);
        assert!(b.error.is_some());
        assert_eq!(b.key(key(KeyCode::Enter)), Out::None);
    }

    #[test]
    fn a_refused_answer_says_why_and_is_not_sent() {
        let mut v = preview(true);
        v["choices"][0]["refused"] = json!("not now: bob/T-0002 uses mh-p-bob");
        let mut b = ImageBox::from_preview(&v).unwrap();
        assert_eq!(b.key(key(KeyCode::Char('d'))), Out::None);
        assert_eq!(b.phase, Phase::Choosing, "a refused delete does not arm");
        assert_eq!(
            b.error.as_deref(),
            Some("not now: bob/T-0002 uses mh-p-bob")
        );
        assert!(
            b.lines()
                .join("\n")
                .contains("  not now: bob/T-0002 uses mh-p-bob")
        );
    }

    #[test]
    fn work_lines_say_the_step_and_how_it_ended() {
        let w = |step: &str, running: bool, error: Option<&str>| {
            let mut v = json!({"step": step, "running": running, "image": "mh-tc-1:latest"});
            if let Some(e) = error {
                v["error"] = json!(e);
            }
            work_line(&v).unwrap()
        };
        assert_eq!(w("build", true, None), "building the image mh-tc-1:latest…");
        assert_eq!(
            w("build", false, Some("osh may still be working")),
            "stopped while building the image mh-tc-1:latest: osh may still be working"
        );
        assert_eq!(
            w("done", false, None),
            "done: the sandbox's projects have the image mh-tc-1:latest"
        );
        assert_eq!(w("delete", true, None), "deleting the sandbox…");
        assert!(work_line(&json!({"step": "x"})).is_none());
        // The steps of build and move.
        assert_eq!(
            w("park", true, None),
            "stopping the sandbox's agents and closing its sessions…"
        );
        assert_eq!(
            w("export", true, None),
            "archiving the sandbox's home on this computer…"
        );
        assert_eq!(
            w("recreate", true, None),
            "creating the sandbox from mh-tc-1:latest…"
        );
        assert_eq!(
            w("import", false, Some("the import failed: manifest differs")),
            "stopped while unpacking the archive into the new sandbox: the import failed: \
             manifest differs"
        );
        assert_eq!(
            w("resume", true, None),
            "starting the stopped agents again…"
        );
    }

    #[test]
    fn y_moves_at_once_when_the_sandbox_exists() {
        let mut v = preview(true);
        v["choices"].as_array_mut().unwrap().insert(
            0,
            json!({"answer": "build and move", "key": "y",
                "steps": ["stop every agent of mh-p-bob (bob/T-0002); its open sessions close",
                          "archive /sandbox of mh-p-bob on this computer and check it"],
                "keeps": ["questions waiting for you"],
                "loses": ["anything installed outside /sandbox in mh-p-bob (system packages, /tmp)"]}),
        );
        let mut b = ImageBox::from_preview(&v).unwrap();
        let text = b.lines().join("\n");
        assert!(text.contains("y Build and move"), "{text}");
        assert!(text.contains("  2. archive /sandbox of mh-p-bob"), "{text}");
        assert!(
            b.hint()
                .starts_with("y build and move · d delete and recreate"),
            "{}",
            b.hint()
        );
        assert_eq!(
            b.key(key(KeyCode::Char('y'))),
            Out::Confirm("build and move".into())
        );
    }

    #[test]
    fn the_project_line_says_what_the_image_is_doing() {
        let needs = json!({"toolchains": [{"id": "rust", "state": "needs_image"}]});
        assert_eq!(
            project_line(&needs, false),
            Some((true, "⚠ needs an image".into(), true))
        );
        assert_eq!(project_line(&json!({"toolchains": []}), false), None);
        assert_eq!(
            project_line(&json!({}), true),
            Some((true, "⚠ needs an image".into(), true))
        );
        let mut v = needs.clone();
        v["image_work"] = json!({"step": "delete", "running": true, "image": "i"});
        assert_eq!(
            project_line(&v, false),
            Some((false, "🧰 deleting the sandbox…".into(), false))
        );
        v["image_work"] = json!({"step": "build", "running": false, "image": "i", "error": "e"});
        assert_eq!(
            project_line(&v, false),
            Some((
                true,
                "⚠ image stopped while building the image i: e".into(),
                false
            ))
        );
        // A finished image: the toolchains say the rest.
        let done = json!({"toolchains": [], "image_work": {"step": "done", "running": false, "image": "i"}});
        assert_eq!(project_line(&done, false), None);
    }

    #[test]
    fn sent_lines_tell_what_happens_now() {
        assert_eq!(
            sent_lines(
                &json!({"done": true, "ignored": [{"project": "bob", "ids": ["rust"]}],
                "queued": ["bob/T-0003"]})
            ),
            [
                "rust left out of bob (T adds it back)",
                "queued again: bob/T-0003"
            ]
        );
        let l = sent_lines(&json!({"started": true, "answer": "build", "image": "mh-tc-1:latest"}));
        assert_eq!(l[0], "started: build");
        assert!(l[1].contains("mh-tc-1:latest is being made"), "{l:?}");
        let l = sent_lines(&json!({"started": true, "answer": "build and move",
            "sandbox": "mh-p-bob", "image": "mh-tc-1:latest"}));
        assert_eq!(l[0], "started: build and move");
        assert_eq!(
            l[1],
            "mh-p-bob's agents stop, its home moves into mh-p-bob made again from \
             mh-tc-1:latest, then they go on where they were; the project shows each step"
        );
    }
}
