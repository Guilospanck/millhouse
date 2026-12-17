//! The image flow without a copy (see "The image flow" in the toolchains design): the
//! preview of the image a sandbox's image toolchains need, the confirm code, and the work of
//! each answer that keeps no data:
//!
//! - `build` (no sandbox yet): build the image, write it on every project of the sandbox,
//!   queue again the tickets blocked with `toolchain_image`; the first run creates the
//!   sandbox from it.
//! - `delete and recreate`: the same, with the sandbox deleted in between. Refused while
//!   any run, waiting question or transcript save of the sandbox's projects lives (the
//!   removal's quiesce rule, `Runner::runs_of`, plus every run record of the sandbox).
//! - `run without it`: the toolchains go to `ignored`, the tickets are queued again.
//!
//! `build and move` (the migration, which copies the data) is offered here when the sandbox
//! exists, with its own choice; its work is in [`super::migration`]. While its marker
//! exists, it is the only answer (confirming it again goes on from the step reached).
//!
//! While the work of a sandbox runs, the tick admits no ticket of its projects and the
//! done cleanup leaves it alone; the delete, the image write and the check that nothing
//! uses the sandbox happen under its apply lock, which every run takes before it creates
//! the sandbox (and reads the image only once it holds it).

use super::migration::{MoveMarker, MoveStep};
use super::{Runner, lock, sandbox_name};
use crate::osh::{OshError, OshTransport, SandboxDeleted};
use crate::projects::{ignore_toolchains, is_removing, project_names, read_project, set_image};
use crate::runner_state::{ImageFail, ImageStep, ImageWork};
use crate::store::{Filter, TicketEntry};
use crate::ticket::Status;
use crate::toolchains::{self as tcs, Entry, image as img};
use serde::Serialize;
use serde_json::{Value, json};
use std::time::Duration;
use subtle::ConstantTimeEq;
use tokio::time::Instant;

/// How long a confirm code is valid after its preview.
pub const CODE_LIFE: Duration = Duration::from_secs(5 * 60);
/// The refusal of a confirm whose code is missing, wrong, spent or expired.
pub const CODE_REFUSED: &str = "preview again: the confirm code is missing, wrong or expired";
/// The refusal of a confirm whose preview no longer holds.
pub const CHANGED: &str = "preview again: the image, the sandbox, its projects or its kept \
                           sessions changed since the preview";

/// A confirm code: random, one use, [`CODE_LIFE`], tied to what its preview showed.
pub(crate) struct Code {
    code: String,
    issued: Instant,
    /// What the preview showed: the project, the sandbox and its projects, the image,
    /// whether the sandbox existed and the kept sessions a delete loses.
    shown: String,
    /// The answers the preview offered; any other is refused.
    offered: Vec<ImageAnswer>,
}

/// The owner's answer in the image box.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageAnswer {
    /// No sandbox yet: build the image and write it.
    Build,
    /// The sandbox exists: build, move its home into a new sandbox from the image, and
    /// resume its runs (the migration).
    BuildAndMove,
    /// Build, delete the sandbox (its data is lost), write the image.
    DeleteAndRecreate,
    /// Put the toolchains on the ignored list; the run goes on without them.
    RunWithoutIt,
}

impl ImageAnswer {
    pub fn text(self) -> &'static str {
        match self {
            ImageAnswer::Build => "build",
            ImageAnswer::BuildAndMove => super::migration::ANSWER,
            ImageAnswer::DeleteAndRecreate => "delete and recreate",
            ImageAnswer::RunWithoutIt => "run without it",
        }
    }

    /// The key of the answer in the image box.
    pub fn key(self) -> &'static str {
        match self {
            ImageAnswer::Build | ImageAnswer::BuildAndMove => "y",
            ImageAnswer::DeleteAndRecreate => "d",
            ImageAnswer::RunWithoutIt => "n",
        }
    }

    /// The answer `text` names, or why there is none.
    pub fn parse(text: &str) -> Result<ImageAnswer, String> {
        Ok(match text.trim() {
            "build" => ImageAnswer::Build,
            "delete and recreate" => ImageAnswer::DeleteAndRecreate,
            "run without it" => ImageAnswer::RunWithoutIt,
            "build and move" => ImageAnswer::BuildAndMove,
            other => {
                return Err(format!(
                    "unknown answer \"{}\": the answers are build, build and move, delete \
                     and recreate, run without it",
                    other.chars().take(40).collect::<String>()
                ));
            }
        })
    }
}

/// A toolchain the sandbox's image lacks.
#[derive(Debug, Clone, Serialize)]
pub struct Need {
    pub id: &'static str,
    pub why: &'static str,
}

/// One answer of the image box, with what it does.
#[derive(Debug, Clone, Serialize)]
pub struct ImageChoice {
    pub answer: &'static str,
    pub key: &'static str,
    pub steps: Vec<String>,
    /// One or two short lines on what happens, for the box's closed view (the steps are
    /// the details).
    pub blurb: Vec<String>,
    pub keeps: Vec<String>,
    pub loses: Vec<String>,
    /// Why the answer cannot go through now (runs use the sandbox); the box shows it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub refused: Option<String>,
}

/// What the image flow would do for a project, without changing anything.
#[derive(Debug, Clone, Serialize)]
pub struct ImagePreview {
    pub project: String,
    pub sandbox: String,
    pub sandbox_exists: bool,
    /// Every registered project of the sandbox (two only for a slug collision).
    pub projects: Vec<String>,
    pub needs: Vec<Need>,
    /// The decision in plain words (`tessera's agents need Rust. Rust needs a C compiler,
    /// which the standard sandbox does not have.`), built from `needs`; empty when a need
    /// has no plain words (the client then shows `needs` as they are).
    pub summary: String,
    /// The image's name (`mh-tc-<8 hex>`) and its tag.
    pub image: String,
    pub tag: String,
    /// The context's image: the Dockerfile's `FROM`.
    pub base: String,
    pub built: bool,
    pub dockerfile: String,
    pub verify: Vec<String>,
    /// The image the sandbox's projects name now; none uses the context's.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub current_image: Option<String>,
    /// The projects already name this image and it is built: building again changes
    /// nothing (a toolchain that still fails is broken in the image, not missing).
    pub up_to_date: bool,
    /// osh's note on the Dockerfile, and millhouse's on the case.
    pub notes: Vec<String>,
    /// osh refused the Dockerfile (its check): nothing can be built.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
    pub answers: Vec<&'static str>,
    pub choices: Vec<ImageChoice>,
    /// The tickets blocked with `toolchain_image`, queued again by any answer.
    pub waiting: Vec<String>,
    pub confirm_code: String,
    /// The image work of the sandbox, running or how the last one ended.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub work: Option<ImageWork>,
}

/// What the flow finds for a project, read from the project files.
struct Facts {
    /// The registered spelling.
    project: String,
    sandbox: String,
    base: String,
    projects: Vec<String>,
    removing: Option<String>,
    needs: tcs::Needs,
    set: Vec<&'static Entry>,
    /// The set's toolchains the sandbox's check has not found working.
    missing: Vec<&'static Entry>,
    dockerfile: String,
    name: String,
    tag: String,
    /// The move of the sandbox that stopped (its marker kept): the image is the marker's,
    /// and going on with it is the only answer.
    marker: Option<MoveMarker>,
}

impl Facts {
    /// What a preview shows that its confirm must still find (`kept`: the kept sessions).
    fn shown(&self, exists: bool, kept: &[String]) -> String {
        format!(
            "{}|{}|{}|{}|{exists}|{}|{:?}",
            self.project,
            self.sandbox,
            self.projects.join(","),
            self.tag,
            kept.join(","),
            self.marker.as_ref().map(|m| m.step)
        )
    }

    fn ids(set: &[&Entry]) -> String {
        set.iter().map(|e| e.id).collect::<Vec<_>>().join(", ")
    }

    /// The ids `run without it` puts on the ignored list: those not working, or all.
    fn left_out(&self) -> Vec<&'static str> {
        let from = if self.missing.is_empty() {
            &self.set
        } else {
            &self.missing
        };
        from.iter().map(|e| e.id).collect()
    }
}

/// What a toolchain that needs an image lacks in the standard sandbox, in plain words;
/// `None` for one this code has no words for.
fn plain_lack(id: &str) -> Option<&'static str> {
    match id {
        "rust" => Some("a C compiler"),
        "c" => Some("a C compiler and cmake"),
        _ => None,
    }
}

/// The decision in plain words for `project` and the toolchains `missing`; empty when there
/// are none or one has no plain words.
fn plain_summary(project: &str, missing: &[&Entry]) -> String {
    let mut lacks = vec![];
    for e in missing {
        match plain_lack(e.id) {
            Some(l) => lacks.push((e.label, l)),
            None => return String::new(),
        }
    }
    if lacks.is_empty() {
        return String::new();
    }
    let names: Vec<&str> = lacks.iter().map(|(n, _)| *n).collect();
    let mut out = format!("{project}'s agents need {}.", names.join(" and "));
    for (name, lack) in lacks {
        out.push_str(&format!(
            " {name} needs {lack}, which the standard sandbox does not have."
        ));
    }
    out
}

fn plural(n: usize, one: &str, many: &str) -> String {
    if n == 1 {
        one.to_string()
    } else {
        format!("{n} {many}")
    }
}

impl<T: OshTransport> Runner<T> {
    /// The facts of project `project`'s sandbox, from the project files now.
    fn image_facts(&self, project: &str) -> Result<Facts, ImageFail> {
        let missing = || ImageFail::NotFound(format!("no project {project}"));
        let dir = self.inner.projects_dir.as_deref().ok_or_else(missing)?;
        let (name, file) = self.project_file(project).map_err(|e| {
            if e.starts_with(crate::store::NEEDS_A_PROJECT) {
                missing()
            } else {
                ImageFail::Invalid(e)
            }
        })?;
        let ctx = self
            .contexts()
            .get(super::context_name(file.context))
            .ok_or_else(|| ImageFail::Invalid(self.missing_context(file.context)))?;
        let sandbox = sandbox_name(file.context, &name);
        let mut names = project_names(dir).map_err(|e| {
            ImageFail::Invalid(format!("the projects folder cannot be read: {}", e.kind()))
        })?;
        names.sort();
        let (mut projects, mut files) = (vec![], vec![]);
        for n in names {
            if let Ok(Some(f)) = read_project(dir, &n)
                && sandbox_name(f.context, &n) == sandbox
            {
                projects.push(n);
                files.push(f);
            }
        }
        let removing = projects.iter().find(|p| is_removing(dir, p)).cloned();
        let needs = tcs::needs(
            files
                .iter()
                .map(|f| (f.toolchains.as_slice(), f.image.as_deref())),
        );
        let marker = self.move_marker(&sandbox).map_err(|e| {
            ImageFail::Invalid(format!(
                "the move of {sandbox} stopped and its marker migrations/{sandbox}.toml \
                 cannot be read ({}): fix or remove it by hand; its archive may be the only \
                 copy of the home",
                e.kind()
            ))
        })?;
        if let Some(m) = marker {
            // The move goes on with what it began with, whatever the files say now.
            let ids: Vec<&str> = m.ids.iter().map(String::as_str).collect();
            let set = img::image_set(&ids);
            return Ok(Facts {
                project: name,
                sandbox,
                base: ctx.image.clone(),
                projects: m.projects.clone(),
                removing,
                needs,
                missing: set.clone(),
                set,
                dockerfile: m.dockerfile.clone(),
                name: m.image.clone(),
                tag: m.tag.clone(),
                marker: Some(m),
            });
        }
        let set = img::image_set(&needs.ids);
        if set.is_empty() {
            return Err(ImageFail::Invalid(format!(
                "{name} has no toolchain that needs an image (rust, c): nothing to build"
            )));
        }
        let dockerfile = img::dockerfile(&ctx.image, &set).map_err(ImageFail::Invalid)?;
        let image = img::image_name(&dockerfile);
        let ready = tcs::ready::of(&sandbox);
        let missing = set
            .iter()
            .filter(|e| !ready.contains(e.id))
            .copied()
            .collect();
        Ok(Facts {
            project: name,
            sandbox,
            base: ctx.image.clone(),
            projects,
            removing,
            needs,
            set,
            missing,
            tag: img::tag(&image),
            name: image,
            dockerfile,
            marker: None,
        })
    }

    async fn sandbox_exists(&self, sandbox: &str) -> Result<bool, String> {
        self.inner
            .osh
            .sandbox_names()
            .await
            .map(|n| n.iter().any(|n| n == sandbox))
            .map_err(|e| self.scrub_paths(&e.to_string()))
    }

    async fn image_is_built(&self, tag: &str) -> Result<bool, String> {
        self.inner
            .osh
            .image_built(tag)
            .await
            .map(|b| b == Some(true))
            .map_err(|e| self.scrub_paths(&e.to_string()))
    }

    /// Whether the image work of `sandbox` runs now.
    pub(super) fn imaging(&self, sandbox: &str) -> bool {
        lock(&self.inner.imaging).contains(sandbox)
    }

    /// Whether ticket `t`'s sandbox has image work running (it is not admitted).
    pub(super) fn imaging_ticket(&self, t: &crate::ticket::Ticket) -> bool {
        if lock(&self.inner.imaging).is_empty() {
            return false;
        }
        t.project
            .as_deref()
            .map(str::trim)
            .filter(|p| !p.is_empty())
            .and_then(|p| self.project_file(p).ok())
            .is_some_and(|(n, f)| self.imaging(&sandbox_name(f.context, &n)))
    }

    /// The tickets that use the sandbox of `f` now: runs, held-message typers and
    /// transcript saves of its projects, and every run record of the sandbox (a run that
    /// waits for an answer keeps one). Sorted, each once.
    fn sandbox_users(&self, f: &Facts) -> Vec<String> {
        let mut ids: Vec<String> = f.projects.iter().flat_map(|p| self.runs_of(p)).collect();
        ids.extend(
            self.inner
                .state
                .all()
                .into_iter()
                .filter(|r| r.sandbox == f.sandbox)
                .map(|r| r.ticket),
        );
        ids.sort();
        ids.dedup();
        ids
    }

    fn users_refusal(sandbox: &str, users: &[String]) -> String {
        format!(
            "not now: {} {} {sandbox} (a run, a question waiting for you or a transcript \
             save); let {} finish or stop {}, then preview again",
            users.join(", "),
            if users.len() == 1 { "uses" } else { "use" },
            if users.len() == 1 { "it" } else { "them" },
            if users.len() == 1 { "it" } else { "them" },
        )
    }

    /// The tickets of `f`'s projects kept with a Claude session, which a delete loses.
    fn kept_sessions(&self, f: &Facts) -> Vec<String> {
        self.inner
            .state
            .tickets()
            .into_iter()
            .filter(|(id, t)| {
                t.session.is_some()
                    && id
                        .parse::<crate::ticket_id::TicketId>()
                        .is_ok_and(|t| f.projects.contains(&t.project))
            })
            .map(|(id, _)| id)
            .collect()
    }

    /// The tickets of `f`'s projects blocked with `toolchain_image`, by id.
    async fn waiting_for_image(&self, f: &Facts) -> Vec<String> {
        self.waiting_in(&f.projects).await
    }

    /// The tickets of `projects` blocked with `toolchain_image`, by id.
    pub(super) async fn waiting_in(&self, projects: &[String]) -> Vec<String> {
        let projects = projects.to_vec();
        self.with_store(move |s| Ok(s.list(&Filter::default())))
            .await
            .unwrap_or_default()
            .into_iter()
            .filter_map(|e| match e {
                TicketEntry::Ok { ticket, .. } => Some(ticket),
                TicketEntry::Broken { .. } => None,
            })
            .filter(|t| {
                t.status == Status::Blocked
                    && t.blocked_kind.as_deref() == Some(tcs::IMAGE_KIND)
                    && t.project
                        .as_deref()
                        .map(str::trim)
                        .is_some_and(|p| projects.iter().any(|q| q.eq_ignore_ascii_case(p)))
            })
            .map(|t| t.id)
            .collect()
    }

    /// Queue again the tickets of `f`'s projects blocked with `toolchain_image`; the ids
    /// queued. A ticket that cannot be queued is logged and left as it is.
    async fn requeue_waiting(&self, f: &Facts) -> Vec<String> {
        self.requeue_in(&f.projects).await
    }

    /// Queue again the tickets of `projects` blocked with `toolchain_image`; the ids queued.
    pub(super) async fn requeue_in(&self, projects: &[String]) -> Vec<String> {
        let mut queued = vec![];
        for id in self.waiting_in(projects).await {
            let i = id.clone();
            match self.with_store(move |s| s.queue(&i, "owner")).await {
                Ok(_) => queued.push(id),
                Err(e) => eprintln!("millhouse: runner: could not queue {id} again: {e}"),
            }
        }
        queued
    }

    fn choices(
        &self,
        f: &Facts,
        answers: &[ImageAnswer],
        built: bool,
        kept: &[String],
        users: &[String],
    ) -> Vec<ImageChoice> {
        let (sandbox, tag, who) = (&f.sandbox, &f.tag, f.projects.join(", "));
        let build = if built {
            format!("the image {tag} is built already: nothing to build")
        } else {
            format!("build the image {tag} (downloads a lot)")
        };
        let write = format!("write {tag} as the image of {who}");
        let requeue = "queue the tickets that waited for it again".to_string();
        let old = format!(
            "the old image {} (other sandboxes may use it)",
            f.current_or_base()
        );
        // what the new image holds, in plain words (the longest of the set's)
        let with = f
            .set
            .iter()
            .filter_map(|e| plain_lack(e.id))
            .max_by_key(|l| l.len())
            .map(|l| format!(" with {l}"))
            .unwrap_or_default();
        let first_build = if built {
            format!("The image {tag} is built already: nothing to build.")
        } else {
            format!("Builds a new sandbox image{with} (downloads a lot).")
        };
        answers
            .iter()
            .map(|a| match a {
                ImageAnswer::Build => ImageChoice {
                    answer: a.text(),
                    key: a.key(),
                    steps: vec![
                        build.clone(),
                        write.clone(),
                        requeue.clone(),
                        format!("the first run creates {sandbox} from {tag}"),
                    ],
                    blurb: vec![
                        format!("{first_build} Then queues the waiting tickets again."),
                        format!("The first run creates {sandbox} from it."),
                    ],
                    keeps: vec![old.clone()],
                    loses: vec![],
                    refused: None,
                },
                ImageAnswer::BuildAndMove => {
                    let at = f.marker.as_ref().map(|m| m.step);
                    let after = |s: MoveStep| at.is_none_or(|a| a < s);
                    let mut steps = vec![];
                    if let Some(m) = &f.marker {
                        steps.push(format!(
                            "go on with the move begun {}: what is done is not done again",
                            m.started_at.date()
                        ));
                    }
                    if after(MoveStep::Built) {
                        steps.push(build.clone());
                    }
                    if after(MoveStep::Parked) {
                        steps.push(if users.is_empty() {
                            format!(
                                "stop every agent of {sandbox} (none runs now); its open \
                                 sessions close"
                            )
                        } else {
                            format!(
                                "stop every agent of {sandbox} ({}); its open sessions close",
                                users.join(", ")
                            )
                        });
                    }
                    if after(MoveStep::Exported) {
                        steps.push(format!(
                            "archive /sandbox of {sandbox} on this computer and check it"
                        ));
                    }
                    if after(MoveStep::Deleted) {
                        steps.push(format!("delete {sandbox}"));
                    }
                    if after(MoveStep::Recreated) {
                        steps.push(format!("create {sandbox} from {tag}"));
                    }
                    if after(MoveStep::Imported) {
                        steps.push(format!(
                            "unpack the archive into {sandbox} and check it (the archive \
                             goes once it matches)"
                        ));
                    }
                    steps.push(write.clone());
                    steps.push(format!(
                        "start the stopped agents again where they were; {requeue}"
                    ));
                    ImageChoice {
                        answer: a.text(),
                        key: a.key(),
                        steps,
                        blurb: vec![
                            format!(
                                "{first_build} Stops the agents of {sandbox}, moves its home \
                                 into {sandbox} made again from it, and starts them again."
                            ),
                            "Tickets, worktrees and conversations come along; the waiting \
                             tickets are queued again."
                                .into(),
                        ],
                        keeps: vec![
                            "the tickets, their worktrees, branches and Claude conversations \
                             (all in /sandbox)"
                                .into(),
                            "questions waiting for you".into(),
                            old.clone(),
                        ],
                        loses: vec![format!(
                            "anything installed outside /sandbox in {sandbox} (system \
                             packages, /tmp)"
                        )],
                        refused: None,
                    }
                }
                ImageAnswer::DeleteAndRecreate => {
                    let mut loses = vec![
                        format!(
                            "everything in /sandbox of {sandbox}: the clone of {who}, every \
                             ticket's worktree and unpushed branch"
                        ),
                        if kept.is_empty() {
                            "the Claude conversations of its tickets".to_string()
                        } else {
                            format!(
                                "the Claude conversations of its tickets ({} cannot be \
                                 resumed: {})",
                                plural(kept.len(), "1 kept session", "kept sessions"),
                                kept.join(", ")
                            )
                        },
                        format!(
                            "anything else installed in {sandbox} (system packages, /tmp; \
                             $HOME toolchains are installed again at the next run)"
                        ),
                    ];
                    loses.push(format!("open terminal sessions in {sandbox} close"));
                    ImageChoice {
                        answer: a.text(),
                        key: a.key(),
                        steps: vec![
                            build.clone(),
                            format!("check that nothing runs in {sandbox}"),
                            format!("delete {sandbox}"),
                            write.clone(),
                            requeue.clone(),
                            format!("the next run creates {sandbox} from {tag}"),
                        ],
                        blurb: vec![
                            format!(
                                "{first_build} Deletes {sandbox} with everything in it, then \
                                 queues the waiting tickets again."
                            ),
                            format!("The next run creates {sandbox} from it."),
                        ],
                        keeps: vec![
                            "the tickets, their comments and attachments, and the saved \
                             runs and transcripts on this computer"
                                .into(),
                            "branches already pushed and their pull requests".into(),
                            old.clone(),
                        ],
                        loses,
                        refused: (!users.is_empty()).then(|| Self::users_refusal(sandbox, users)),
                    }
                }
                ImageAnswer::RunWithoutIt => {
                    let ids = f.left_out().join(", ");
                    ImageChoice {
                        answer: a.text(),
                        key: a.key(),
                        steps: vec![
                            format!(
                                "stop asking for {ids}: {} on the ignored list of {who} \
                                 (T adds it back)",
                                if f.left_out().len() == 1 {
                                    "it goes"
                                } else {
                                    "they go"
                                }
                            ),
                            format!("{requeue}; the agents work without {ids}"),
                        ],
                        blurb: vec![format!(
                            "Stops asking for {ids} (T adds {it} back) and queues the waiting \
                             tickets again; the agents work without {it}.",
                            it = if f.left_out().len() == 1 {
                                "it"
                            } else {
                                "them"
                            },
                        )],
                        keeps: vec![format!("{sandbox} as it is")],
                        loses: vec![],
                        refused: None,
                    }
                }
            })
            .collect()
    }

    /// What the image flow would do for project `project`, with a new confirm code (its
    /// older one stops working). Asks osh which sandboxes and images exist and, for an
    /// image not built yet, checks the Dockerfile (`image_build` with `dry_run`). Changes
    /// nothing else.
    pub async fn image_preview(&self, project: &str) -> Result<ImagePreview, ImageFail> {
        let f = self.image_facts(project)?;
        if let Some(p) = &f.removing {
            return Err(ImageFail::Busy(format!(
                "project {p} is being removed: {} gets no new image",
                f.sandbox
            )));
        }
        let exists = self
            .sandbox_exists(&f.sandbox)
            .await
            .map_err(ImageFail::Osh)?;
        let built = self.image_is_built(&f.tag).await.map_err(ImageFail::Osh)?;
        let verify = img::verify(&f.set);
        let mut notes = vec![];
        let mut problem = None;
        if !built {
            match self
                .inner
                .osh
                .image_build(&f.name, &f.dockerfile, &verify, true)
                .await
            {
                Ok(v) => {
                    if let Some(n) = v["note"].as_str() {
                        notes.push(format!("osh: {}", self.scrub_paths(n)));
                    }
                }
                Err(OshError::Refused(m)) => problem = Some(self.scrub_paths(&m)),
                Err(e) => return Err(ImageFail::Osh(self.scrub_paths(&e.to_string()))),
            }
        }
        let up_to_date = built && f.needs.image.as_deref() == Some(f.tag.as_str());
        if up_to_date && exists {
            notes.push(format!(
                "{} already names the image {}, which holds {}: a toolchain that still \
                 fails its check in {} is broken in the image, not missing, so building \
                 again changes nothing. Delete and recreate helps only when {} was made \
                 before the image; else run without it",
                f.projects.join(", "),
                f.tag,
                Facts::ids(&f.set),
                f.sandbox,
                f.sandbox
            ));
        } else if up_to_date {
            notes.push(format!(
                "{} is built and written: the next run creates {} from it",
                f.tag, f.sandbox
            ));
        }
        if f.needs.images_differ {
            notes.push(format!(
                "the projects of {} name different images, so the context's image {} is \
                 used until an answer here writes one image on all of them",
                f.sandbox, f.base
            ));
        }
        if f.missing.is_empty() {
            notes.push(format!(
                "the last check found {} working in {}",
                Facts::ids(&f.set),
                f.sandbox
            ));
        }
        let work = self.inner.status.image_work(&f.sandbox);
        let mut answers = vec![];
        if let Some(m) = f.marker.as_ref().filter(|_| !self.imaging(&f.sandbox)) {
            notes.push(format!(
                "a move of {} to {} stopped after {}{}: confirm build and move to go on \
                 (nothing done is done again; the sandbox is never deleted twice)",
                f.sandbox,
                f.tag,
                m.step.label(),
                m.error
                    .as_deref()
                    .map(|e| format!(" ({})", self.scrub_paths(e)))
                    .unwrap_or_default()
            ));
            answers.push(ImageAnswer::BuildAndMove);
        } else if f.marker.is_some() {
            // The move runs now: its step is the work line.
        } else if !self.imaging(&f.sandbox) {
            if problem.is_none() {
                if exists {
                    answers.push(ImageAnswer::BuildAndMove);
                    answers.push(ImageAnswer::DeleteAndRecreate);
                } else {
                    answers.push(ImageAnswer::Build);
                }
            }
            answers.push(ImageAnswer::RunWithoutIt);
        }
        if answers.contains(&ImageAnswer::BuildAndMove) && f.marker.is_none() {
            notes.push(format!(
                "build and move: {} and this computer each need free space for one more copy \
                 of /sandbox",
                f.sandbox
            ));
        }
        let (kept, users) = (self.kept_sessions(&f), self.sandbox_users(&f));
        let choices = self.choices(&f, &answers, built, &kept, &users);
        let waiting = self.waiting_for_image(&f).await;
        let code = new_code()?;
        lock(&self.inner.image_codes).insert(
            f.project.clone(),
            Code {
                code: code.clone(),
                issued: Instant::now(),
                shown: f.shown(exists, &kept),
                offered: answers.clone(),
            },
        );
        Ok(ImagePreview {
            summary: plain_summary(&f.project, &f.missing),
            needs: f
                .missing
                .iter()
                .map(|e| Need {
                    id: e.id,
                    why: e.why,
                })
                .collect(),
            verify,
            current_image: f.needs.image.clone(),
            project: f.project,
            sandbox: f.sandbox,
            sandbox_exists: exists,
            projects: f.projects,
            image: f.name,
            tag: f.tag,
            base: f.base,
            built,
            dockerfile: f.dockerfile,
            up_to_date,
            notes,
            problem,
            answers: answers.iter().map(|a| a.text()).collect(),
            choices,
            waiting,
            confirm_code: code,
            work,
        })
    }

    /// Carries out the owner's `answer` for project `project`, confirmed with `code`, the
    /// code of its latest preview (spent whatever the outcome). `run without it` is done
    /// when this returns; `build` and `delete and recreate` start the image work and return
    /// at once (its progress is the sandbox's [`ImageWork`]).
    pub async fn image_confirm(
        &self,
        project: &str,
        code: &str,
        answer: &str,
    ) -> Result<Value, ImageFail> {
        let f = self.image_facts(project)?;
        let shown = {
            let mut codes = lock(&self.inner.image_codes);
            match codes.remove(&f.project) {
                Some(c)
                    if bool::from(c.code.as_bytes().ct_eq(code.as_bytes()))
                        && Instant::now().saturating_duration_since(c.issued) < CODE_LIFE =>
                {
                    Some((c.shown, c.offered))
                }
                _ => None,
            }
        };
        let (shown, offered) = shown.ok_or_else(|| ImageFail::Invalid(CODE_REFUSED.into()))?;
        let answer = ImageAnswer::parse(answer).map_err(ImageFail::Invalid)?;
        if !offered.contains(&answer) {
            return Err(ImageFail::Invalid(format!(
                "{} was not offered by the preview: preview again",
                answer.text()
            )));
        }
        if let Some(p) = &f.removing {
            return Err(ImageFail::Busy(format!(
                "project {p} is being removed: {} gets no new image",
                f.sandbox
            )));
        }
        if self.imaging(&f.sandbox) {
            return Err(ImageFail::Busy(format!(
                "the image of {} is being made now",
                f.sandbox
            )));
        }
        let exists = self
            .sandbox_exists(&f.sandbox)
            .await
            .map_err(ImageFail::Osh)?;
        if shown != f.shown(exists, &self.kept_sessions(&f)) {
            return Err(ImageFail::Invalid(CHANGED.into()));
        }
        if let Some(m) = &f.marker {
            if answer != ImageAnswer::BuildAndMove {
                return Err(ImageFail::Busy(format!(
                    "a move of {} stopped and is kept: only build and move goes on with it",
                    f.sandbox
                )));
            }
            if !self.retry_move(m) {
                return Err(ImageFail::Busy(format!(
                    "the image of {} is being made now",
                    f.sandbox
                )));
            }
            return Ok(json!({"project": f.project, "sandbox": f.sandbox,
                             "answer": answer.text(), "image": f.tag, "started": true,
                             "resumed": true}));
        }
        if answer == ImageAnswer::BuildAndMove {
            if !exists {
                return Err(ImageFail::Invalid(format!(
                    "{} is not an answer for {} now: preview again",
                    answer.text(),
                    f.project
                )));
            }
            return self.begin_move(&f).await;
        }
        match (answer, exists) {
            (ImageAnswer::RunWithoutIt, _) => return self.run_without(&f).await,
            (ImageAnswer::Build, true) | (ImageAnswer::DeleteAndRecreate, false) => {
                return Err(ImageFail::Invalid(format!(
                    "{} is not an answer for {} now: preview again",
                    answer.text(),
                    f.project
                )));
            }
            (ImageAnswer::DeleteAndRecreate, true) => {
                let users = self.sandbox_users(&f);
                if !users.is_empty() {
                    return Err(ImageFail::Busy(Self::users_refusal(&f.sandbox, &users)));
                }
            }
            (ImageAnswer::Build, false) => {}
            (ImageAnswer::BuildAndMove, _) => unreachable!("handled above"),
        }
        let built = self.image_is_built(&f.tag).await.map_err(ImageFail::Osh)?;
        if !lock(&self.inner.imaging).insert(f.sandbox.clone()) {
            return Err(ImageFail::Busy(format!(
                "the image of {} is being made now",
                f.sandbox
            )));
        }
        let start = if built {
            ImageStep::Write
        } else {
            ImageStep::Build
        };
        self.publish_work(&f, answer, start, true, None);
        let reply = json!({"project": f.project, "sandbox": f.sandbox, "answer": answer.text(),
                           "image": f.tag, "started": true});
        let me = self.clone();
        tokio::spawn(async move {
            let r = me.image_steps(&f, answer, built).await;
            lock(&me.inner.imaging).remove(&f.sandbox);
            match r {
                Ok(()) => me.publish_work(&f, answer, ImageStep::Done, false, None),
                Err((step, why)) => {
                    eprintln!(
                        "millhouse: runner: image of {} stopped while {}: {why}",
                        f.sandbox,
                        step.label()
                    );
                    me.publish_work(&f, answer, step, false, Some(why));
                }
            }
        });
        Ok(reply)
    }

    /// `build and move`: the marker, then the move on a task of its own (see
    /// [`super::migration`]); returns at once.
    async fn begin_move(&self, f: &Facts) -> Result<Value, ImageFail> {
        let file = self.project_file(&f.project).map_err(ImageFail::Invalid)?.1;
        let m = MoveMarker {
            sandbox: f.sandbox.clone(),
            project: f.project.clone(),
            projects: f.projects.clone(),
            context: file.context,
            image: f.name.clone(),
            tag: f.tag.clone(),
            dockerfile: f.dockerfile.clone(),
            verify: img::verify(&f.set),
            ids: f.set.iter().map(|e| e.id.to_string()).collect(),
            step: MoveStep::Begun,
            parked: vec![],
            archive: None,
            manifest: None,
            files: None,
            bytes: None,
            create_sent: false,
            error: None,
            started_at: time::OffsetDateTime::now_utc(),
        };
        self.start_move(m).await.map_err(ImageFail::Busy)?;
        Ok(
            json!({"project": f.project, "sandbox": f.sandbox, "answer": ImageAnswer::BuildAndMove.text(),
                   "image": f.tag, "started": true}),
        )
    }

    fn publish_work(
        &self,
        f: &Facts,
        answer: ImageAnswer,
        step: ImageStep,
        running: bool,
        error: Option<String>,
    ) {
        self.inner.status.set_image_work(
            &f.sandbox,
            Some(ImageWork {
                sandbox: f.sandbox.clone(),
                answer: answer.text().into(),
                image: f.tag.clone(),
                step,
                running,
                error,
            }),
        );
    }

    /// `run without it`: the toolchains go to the ignored list of every project of the
    /// sandbox that has them, and the waiting tickets are queued again.
    async fn run_without(&self, f: &Facts) -> Result<Value, ImageFail> {
        let dir = self
            .inner
            .projects_dir
            .clone()
            .ok_or_else(|| ImageFail::NotFound(format!("no project {}", f.project)))?;
        let ids = f.left_out();
        let mut ignored = vec![];
        for p in &f.projects {
            let (d, p2, ids2) = (dir.clone(), p.clone(), ids.clone());
            let r = tokio::task::spawn_blocking(move || ignore_toolchains(&d, &p2, &ids2))
                .await
                .unwrap_or_else(|e| Err(format!("internal error: {e}")));
            match r {
                Ok(gone) if !gone.is_empty() => ignored.push(json!({"project": p, "ids": gone})),
                Ok(_) => {}
                Err(e) => {
                    return Err(ImageFail::Invalid(
                        self.scrub_paths(&format!("could not change project {p}: {e}")),
                    ));
                }
            }
        }
        let queued = self.requeue_waiting(f).await;
        Ok(
            json!({"project": f.project, "sandbox": f.sandbox, "answer": "run without it",
                  "done": true, "ignored": ignored, "queued": queued}),
        )
    }

    /// The image work of `answer`: build (unless `built`), then under the sandbox's apply
    /// lock check it, delete it for `delete and recreate`, write the image; then queue the
    /// waiting tickets. A failure names its step; nothing after it was done.
    async fn image_steps(
        &self,
        f: &Facts,
        answer: ImageAnswer,
        built: bool,
    ) -> Result<(), (ImageStep, String)> {
        if !built {
            self.build_image(f)
                .await
                .map_err(|e| (ImageStep::Build, e))?;
        }
        let applying = lock(&self.inner.applying)
            .entry(f.sandbox.clone())
            .or_default()
            .clone();
        let guard = applying.lock().await;
        let r = self.swap_under_lock(f, answer).await;
        drop(guard);
        self.drop_apply_lock(&f.sandbox, applying);
        r?;
        self.publish_work(f, answer, ImageStep::Requeue, true, None);
        let queued = self.requeue_waiting(f).await;
        if !queued.is_empty() {
            eprintln!(
                "millhouse: runner: {} has the image {}; queued again: {}",
                f.sandbox,
                f.tag,
                queued.join(", ")
            );
        }
        Ok(())
    }

    async fn build_image(&self, f: &Facts) -> Result<(), String> {
        let verify = img::verify(&f.set);
        match self
            .inner
            .osh
            .image_build(&f.name, &f.dockerfile, &verify, false)
            .await
        {
            Ok(v) if v["built"].as_bool() == Some(true) => Ok(()),
            Ok(_) => Err(format!("osh's answer does not say {} was built", f.tag)),
            Err(OshError::TimedOut(_)) => Err(format!(
                "osh may still be working: it did not answer in time while building {}; \
                 confirm again later",
                f.tag
            )),
            Err(OshError::Refused(m)) if m.contains("is running") => Err(format!(
                "osh may still be working: a build of {} is running; confirm again once it \
                 ends",
                f.name
            )),
            Err(e) => Err(self.scrub_paths(&e.to_string())),
        }
    }

    /// The part of the work that touches the sandbox and the project files, run under the
    /// sandbox's apply lock: no run creates the sandbox meanwhile.
    async fn swap_under_lock(
        &self,
        f: &Facts,
        answer: ImageAnswer,
    ) -> Result<(), (ImageStep, String)> {
        let exists = self
            .sandbox_exists(&f.sandbox)
            .await
            .map_err(|e| (ImageStep::Write, e))?;
        match answer {
            ImageAnswer::Build if exists => {
                return Err((
                    ImageStep::Write,
                    format!(
                        "{} was created meanwhile (a run began before the build ended), from \
                         the old image; nothing was written: preview again",
                        f.sandbox
                    ),
                ));
            }
            ImageAnswer::DeleteAndRecreate => {
                self.publish_work(f, answer, ImageStep::Delete, true, None);
                let users = self.sandbox_users(f);
                if !users.is_empty() {
                    return Err((ImageStep::Delete, Self::users_refusal(&f.sandbox, &users)));
                }
                // The owner confirmed losing them. Dropped before the delete call, so a
                // restart or a call that times out while osh still deletes never leaves a
                // kept session whose conversation is gone: the next run starts anew.
                tcs::ready::forget(&f.sandbox);
                for id in self.kept_sessions(f) {
                    if let Err(e) = self.keep(&id, |t| t.session = None).await {
                        eprintln!("millhouse: runner: {id}: cannot drop the kept session: {e}");
                    }
                }
                if exists {
                    match self.inner.osh.sandbox_delete(&f.sandbox).await {
                        Ok(SandboxDeleted::Deleted | SandboxDeleted::AlreadyGone) => {}
                        Err(e) => {
                            return Err((
                                ImageStep::Delete,
                                self.scrub_paths(&format!(
                                    "osh could not delete the sandbox {}: {e}",
                                    f.sandbox
                                )),
                            ));
                        }
                    }
                }
            }
            _ => {}
        }
        self.publish_work(f, answer, ImageStep::Write, true, None);
        let dir = self.inner.projects_dir.clone().ok_or((
            ImageStep::Write,
            "the runner has no projects folder".to_string(),
        ))?;
        let mut failed = vec![];
        for p in &f.projects {
            let (d, p2, tag) = (dir.clone(), p.clone(), f.tag.clone());
            let r = tokio::task::spawn_blocking(move || set_image(&d, &p2, &tag))
                .await
                .unwrap_or_else(|e| Err(format!("internal error: {e}")));
            if let Err(e) = r {
                eprintln!("millhouse: runner: cannot write the image of {p}: {e}");
                failed.push(p.clone());
            }
        }
        if failed.is_empty() {
            Ok(())
        } else {
            Err((
                ImageStep::Write,
                format!(
                    "could not write the image into the project file of {}; confirm again",
                    failed.join(", ")
                ),
            ))
        }
    }
}

impl Facts {
    fn current_or_base(&self) -> &str {
        self.needs.image.as_deref().unwrap_or(&self.base)
    }
}

/// A new random confirm code (8 lowercase hex characters).
fn new_code() -> Result<String, ImageFail> {
    let mut b = [0u8; 4];
    getrandom::fill(&mut b).map_err(|e| ImageFail::Invalid(format!("random: {e}")))?;
    Ok(b.iter().map(|x| format!("{x:02x}")).collect())
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_plain_summary_covers_every_toolchain_that_needs_an_image() {
        use crate::toolchains::{CATALOG, Install};
        // every catalog entry that can need an image has plain words
        for e in CATALOG.iter().filter(|e| e.needs_root()) {
            assert!(plain_lack(e.id).is_some(), "{}", e.id);
            let s = plain_summary("bob", &[e]);
            assert!(s.starts_with("bob's agents need "), "{s}");
            assert!(s.ends_with("the standard sandbox does not have."), "{s}");
        }
        let rust = crate::toolchains::entry("rust").unwrap();
        let c = crate::toolchains::entry("c").unwrap();
        assert_eq!(
            plain_summary("bob", &[rust, c]),
            "bob's agents need Rust and C / C++. Rust needs a C compiler, which the standard \
             sandbox does not have. C / C++ needs a C compiler and cmake, which the standard \
             sandbox does not have."
        );
        // none, or one without plain words: empty, the client shows the server's reasons
        assert_eq!(plain_summary("bob", &[]), "");
        let go = crate::toolchains::entry("go").unwrap();
        assert_eq!(go.install, Install::Home);
        assert_eq!(plain_summary("bob", &[rust, go]), "");
    }

    use super::*;

    #[test]
    fn answers_parse_with_their_keys() {
        for a in [
            ImageAnswer::Build,
            ImageAnswer::BuildAndMove,
            ImageAnswer::DeleteAndRecreate,
            ImageAnswer::RunWithoutIt,
        ] {
            assert_eq!(ImageAnswer::parse(a.text()), Ok(a));
        }
        assert_eq!(ImageAnswer::BuildAndMove.key(), "y");
        assert!(
            ImageAnswer::parse("rm -rf")
                .unwrap_err()
                .contains("unknown")
        );
        assert_eq!(
            [
                ImageAnswer::Build.key(),
                ImageAnswer::DeleteAndRecreate.key(),
                ImageAnswer::RunWithoutIt.key()
            ],
            ["y", "d", "n"]
        );
    }
}
