use super::*;
use crate::tui::agents::AgentKey;
use crate::tui::forms::tests::ticket;
use crate::tui::layout::Edge;
use crate::tui::pane::{Pane, PaneState};
use crate::tui::token_box::{TokenBox, TokenWhy};
use crate::tui::view::Hit;
use crossterm::event::{
    KeyCode, KeyEvent, KeyEventKind, KeyEventState, KeyModifiers, MouseButton, MouseEvent,
    MouseEventKind,
};
use ratatui::layout::Rect;
use serde_json::json;
use std::cell::RefCell;
use std::time::Duration;

mod voice;

#[derive(Default)]
struct Fake {
    calls: RefCell<Vec<String>>,
    fail: RefCell<Option<ApiErr>>,
    rows: RefCell<Vec<Value>>,
    /// What a hand-back answers (default `typed`).
    handed: RefCell<Option<String>>,
    /// What storing a token answers.
    stored: RefCell<Value>,
    /// A queue that never answers.
    hang_queue: std::cell::Cell<bool>,
    /// What `GET /api/contexts` answers (null: nothing known).
    contexts: RefCell<Value>,
    /// What reading an agent's turn answers, in order; the last one stays.
    turns: RefCell<Vec<(bool, u64)>>,
}

impl Fake {
    fn log(&self, s: String) -> Result<(), ApiErr> {
        self.calls.borrow_mut().push(s);
        match self.fail.borrow_mut().take() {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }
    fn calls(&self) -> Vec<String> {
        self.calls.borrow().clone()
    }
    fn fail_with(&self, status: Option<u16>, m: &str) {
        *self.fail.borrow_mut() = Some(ApiErr {
            status,
            message: m.into(),
        });
    }
}

impl ApiLike for &Fake {
    async fn answer(&self, id: &str, text: &str) -> Result<Ticket, ApiErr> {
        self.log(format!("answer {id} {text}"))?;
        Ok(ticket(id, "answered", Status::Working))
    }
    async fn set_status(&self, id: &str, s: Status) -> Result<Ticket, ApiErr> {
        self.log(format!("set_status {id} {s:?}"))?;
        Ok(ticket(id, "moved", s))
    }
    async fn queue(&self, id: &str) -> Result<Ticket, ApiErr> {
        if self.hang_queue.get() {
            std::future::pending::<()>().await;
        }
        self.log(format!("queue {id}"))?;
        Ok(ticket(id, "queued", Status::Queued))
    }
    async fn unqueue(&self, id: &str) -> Result<Ticket, ApiErr> {
        self.log(format!("unqueue {id}"))?;
        Ok(ticket(id, "unqueued", Status::Backlog))
    }
    async fn patch(&self, id: &str, p: &TicketPatch) -> Result<Ticket, ApiErr> {
        self.log(format!("patch {id} {}", serde_json::to_string(p).unwrap()))?;
        // a title with "moved" in it stands for a save that moved the ticket
        let id = if p.title.as_deref().is_some_and(|t| t.contains("moved")) {
            "b/T-0001"
        } else {
            id
        };
        Ok(ticket(
            id,
            p.title.as_deref().unwrap_or("patched"),
            Status::Backlog,
        ))
    }
    async fn create(&self, n: &NewTicket) -> Result<Ticket, ApiErr> {
        self.log(format!("create {}", serde_json::to_string(n).unwrap()))?;
        Ok(ticket("T-99", &n.title, Status::Backlog))
    }
    async fn create_project(&self, p: &Value) -> Result<Value, ApiErr> {
        self.log(format!("create_project {p}"))?;
        Ok(json!({}))
    }
    async fn add_project(&self, p: &Value) -> Result<Value, ApiErr> {
        self.log(format!("add_project {p}"))?;
        Ok(json!({}))
    }
    async fn contexts(&self) -> Result<Value, ApiErr> {
        // a read: not logged, so the order of the calls a test counts stays
        Ok(self.contexts.borrow().clone())
    }
    async fn add_context(&self, name: &str, template: &str) -> Result<Value, ApiErr> {
        self.log(format!("add_context {name} {template}"))?;
        Ok(json!({}))
    }
    async fn context(&self, name: &str) -> Result<Value, ApiErr> {
        self.log(format!("context {name}"))?;
        Ok(json!({"name": name, "text": format!("[contexts.{name}]\n"), "editable": true}))
    }
    async fn save_context(&self, name: &str, text: &str) -> Result<Value, ApiErr> {
        self.log(format!("save_context {name} {text}"))?;
        Ok(json!({"name": name, "text": text, "editable": true}))
    }
    async fn save_context_field(
        &self,
        name: &str,
        field: &str,
        value: &Value,
    ) -> Result<Value, ApiErr> {
        self.log(format!("save_context_field {name} {field} {value}"))?;
        Ok(json!({"name": name}))
    }
    async fn remove_context(&self, name: &str) -> Result<Value, ApiErr> {
        self.log(format!("remove_context {name}"))?;
        Ok(json!({"removed": name}))
    }
    async fn refresh_agent_setup(&self, project: &str) -> Result<Vec<Value>, ApiErr> {
        self.log(format!("refresh_agent_setup {project}"))?;
        Ok(self.rows.borrow().clone())
    }
    async fn add_comment(&self, id: &str, text: &str) -> Result<(), ApiErr> {
        self.log(format!("add_comment {id} {text}"))
    }
    async fn store_github_token(&self, project: &str, token: &str) -> Result<Value, ApiErr> {
        self.log(format!("store_github_token {project} {token}"))?;
        Ok(self.stored.borrow().clone())
    }
    async fn store_claude_token(
        &self,
        provider: &str,
        token: &str,
        unchecked: bool,
    ) -> Result<Value, ApiErr> {
        let how = if unchecked { " unchecked" } else { "" };
        self.log(format!("store_claude_token {provider} {token}{how}"))?;
        Ok(json!({"state": "ok", "reason": "OK"}))
    }
    async fn check_claude_token(&self, provider: &str) -> Result<Value, ApiErr> {
        self.log(format!("check_claude_token {provider}"))?;
        Ok(json!({"state": "bad", "reason": "401"}))
    }
    async fn removal_preview(&self, project: &str) -> Result<Value, ApiErr> {
        self.log(format!("removal_preview {project}"))?;
        Ok(json!({
            "project": project,
            "confirm_code": "3f9c1a7e",
            "deletes": ["12 tickets and their attachments", "the sandbox"],
            "keeps": ["the GitHub repository"],
        }))
    }
    async fn remove_project(&self, project: &str, code: &str) -> Result<Value, ApiErr> {
        self.log(format!("remove_project {project} {code}"))?;
        Ok(json!({"project": project}))
    }
    async fn toolchains(&self, project: &str) -> Result<Value, ApiErr> {
        self.log(format!("toolchains {project}"))?;
        Ok(json!({
            "project": project,
            "toolchains": [{"id": "zig", "source": "detected", "found_in": ["build.zig"], "state": "home"}],
            "catalog": [
                {"id": "go", "label": "Go", "install": "home"},
                {"id": "zig", "label": "Zig", "install": "home"},
                {"id": "rust", "label": "Rust", "install": "image"},
            ],
            "context_image": "claude-code:latest",
        }))
    }
    async fn set_toolchains(&self, project: &str, ids: &[String]) -> Result<Value, ApiErr> {
        self.log(format!("set_toolchains {project} {}", ids.join(",")))?;
        Ok(json!({"next_run": ["go"], "needs_image": ["rust"], "removed": ["zig"]}))
    }
    async fn image_preview(&self, project: &str) -> Result<Value, ApiErr> {
        self.log(format!("image_preview {project}"))?;
        Ok(json!({
            "project": project, "sandbox": format!("mh-p-{project}"), "sandbox_exists": true,
            "needs": [{"id": "rust", "why": "cargo needs a C linker (cc), which needs root"}],
            "tag": "mh-tc-1:latest", "base": "claude-code:latest", "built": false,
            "dockerfile": "FROM claude-code:latest\nUSER node\n", "verify": [], "notes": [],
            "choices": [
                {"answer": "delete and recreate", "key": "d", "steps": ["delete it"], "keeps": [], "loses": ["everything"]},
                {"answer": "run without it", "key": "n", "steps": ["skip"], "keeps": [], "loses": []},
            ],
            "confirm_code": "c0de1234",
        }))
    }
    async fn image_confirm(
        &self,
        project: &str,
        code: &str,
        answer: &str,
    ) -> Result<Value, ApiErr> {
        self.log(format!("image_confirm {project} {code} {answer}"))?;
        Ok(json!({"started": true, "answer": answer, "image": "mh-tc-1:latest"}))
    }
    async fn hand_back(&self, id: &str) -> Result<String, ApiErr> {
        self.log(format!("hand_back {id}"))?;
        Ok(self
            .handed
            .borrow()
            .clone()
            .unwrap_or_else(|| "typed".into()))
    }
    async fn turn(&self, id: &str) -> Result<crate::runner_state::Turn, ApiErr> {
        self.log(format!("turn {id}"))?;
        let mut left = self.turns.borrow_mut();
        let (idle, events) = if left.len() > 1 {
            left.remove(0)
        } else {
            left.first().copied().unwrap_or((true, 0))
        };
        Ok(crate::runner_state::Turn { idle, events })
    }
    async fn ask_before(&self, id: &str, on: bool) -> Result<(), ApiErr> {
        self.log(format!("ask_before {id} {on}"))
    }
    async fn pane_image(&self, id: &str, image: &[u8]) -> Result<String, ApiErr> {
        self.log(format!("pane_image {id} {}", image.len()))?;
        Ok(format!("/sandbox/attachments/{id}/pane/x.png"))
    }
    async fn playbook(&self, project: &str) -> Result<PlaybookView, ApiErr> {
        self.log(format!("playbook {project}"))?;
        Ok(playbook_view(&format!("steps of {project}")))
    }
    async fn save_playbook(&self, project: &str, text: &str) -> Result<PlaybookView, ApiErr> {
        self.log(format!("save_playbook {project} {text}"))?;
        Ok(playbook_view(text))
    }
}

fn playbook_view(text: &str) -> PlaybookView {
    PlaybookView {
        exists: true,
        text: text.into(),
        steps: None,
        error: None,
    }
}

/// Take every queued [`Job::Call`] out of the jobs, run it against the fake server and
/// apply its result, as the UI loop does when the call's task ends.
async fn settle(f: &mut Fix) {
    let (calls, rest): (Vec<Job>, Vec<Job>) = std::mem::take(&mut f.ui.jobs)
        .into_iter()
        .partition(|j| matches!(j, Job::Call { .. }));
    f.ui.jobs = rest;
    for job in calls {
        if let Job::Call { r#gen, call } = job {
            let result = run_call(&&f.fake, &call).await;
            called(&mut f.app, &mut f.ui, call, result, r#gen, f.now);
        }
    }
}

#[derive(Clone)]
struct FakeClip(Option<Vec<u8>>);
impl crate::tui::clipboard::Clipboard for FakeClip {
    fn image(&self) -> Option<Vec<u8>> {
        self.0.clone()
    }
}

#[derive(Default)]
struct FakeTmux {
    calls: RefCell<Vec<String>>,
}
impl Tmux for &FakeTmux {
    fn shell(&self, t: &str, p: &str, c: Context) -> Result<(), String> {
        self.calls.borrow_mut().push(format!("shell {t} {p} {c:?}"));
        Err("needs tmux".into())
    }
}

struct Fix {
    fake: Fake,
    tmux: FakeTmux,
    app: App,
    layout: Layout,
    ui: Ui,
    now: Instant,
}

fn fix() -> Fix {
    let mut app = App::new();
    // `other` is listed without a context (a project file that cannot be read).
    app.set_projects(vec![
        json!({"name": "proj", "context": "work"}),
        json!({"name": "other", "context": null}),
    ]);
    let t = |id: &str, s: Status| ticket(id, &format!("title {id}"), s);
    let mut other = t("T-9", Status::Backlog);
    other.project = Some("other".into());
    let flagged = t("T-7", Status::Backlog);
    app.set_tickets(vec![
        t("T-1", Status::Working),
        t("T-2", Status::NeedsYou),
        t("T-3", Status::Blocked),
        t("T-4", Status::Queued),
        t("T-5", Status::InReview),
        t("T-6", Status::Backlog),
        flagged,
        t("T-8", Status::Done),
        other,
    ]);
    app.loaded();
    app.project = Some("proj".into());
    Fix {
        fake: Fake::default(),
        tmux: FakeTmux::default(),
        app,
        layout: Layout::default(),
        ui: Ui::default(),
        now: Instant::now(),
    }
}

impl Fix {
    fn select(&mut self, id: &str) {
        self.app.ticket = Some(id.into());
    }
    async fn act(&mut self, a: Action) {
        let actor = Actor { api: &self.fake };
        actor
            .perform(&mut self.app, &mut self.layout, &mut self.ui, a, self.now)
            .await;
    }
    async fn key(&mut self, code: KeyCode) {
        self.key_mod(code, KeyModifiers::NONE).await;
    }
    async fn key_mod(&mut self, code: KeyCode, m: KeyModifiers) {
        let k = KeyEvent {
            code,
            modifiers: m,
            kind: KeyEventKind::Press,
            state: KeyEventState::NONE,
        };
        let actor = Actor { api: &self.fake };
        actor
            .key(&mut self.app, &mut self.layout, &mut self.ui, k, self.now)
            .await;
    }
    /// Run the queued background jobs against the fakes and apply their results.
    async fn run_jobs(&mut self) {
        settle(self).await;
        for job in std::mem::take(&mut self.ui.jobs) {
            let m = match job {
                Job::Project { .. }
                | Job::RefreshAgents { .. }
                | Job::StoreToken { .. }
                | Job::StoreClaudeToken { .. }
                | Job::CheckClaudeToken { .. }
                | Job::RemoveProject { .. } => run_api_job(&&self.fake, &job).await,
                _ => run_tmux_job(&&self.tmux, &job),
            };
            if let Msg::Done { kind, result } = m {
                finish(&mut self.app, &mut self.ui, kind, result, self.now);
            }
        }
    }
    async fn paste(&mut self, s: &str) {
        let actor = Actor { api: &self.fake };
        actor
            .paste(&mut self.app, &mut self.layout, &mut self.ui, s, self.now)
            .await;
    }
    async fn type_str(&mut self, s: &str) {
        for c in s.chars() {
            self.key(KeyCode::Char(c)).await;
        }
    }
    async fn mouse(&mut self, kind: MouseEventKind, x: u16, y: u16, h: &HitMap) {
        let e = MouseEvent {
            kind,
            column: x,
            row: y,
            modifiers: KeyModifiers::NONE,
        };
        let actor = Actor { api: &self.fake };
        actor
            .mouse(
                &mut self.app,
                &mut self.layout,
                &mut self.ui,
                e,
                h,
                self.now,
            )
            .await;
    }
    fn reset(&mut self, id: &str, s: Status) {
        self.app
            .tickets
            .iter_mut()
            .find(|t| t.id == id)
            .unwrap()
            .status = s;
    }
    fn flash(&self) -> Option<String> {
        self.app.flash_text(self.now).map(String::from)
    }
    fn status(&self, id: &str) -> Status {
        self.app.find(id).unwrap().status
    }
}

// ---- moves

#[tokio::test]
async fn working_card_does_not_move() {
    let mut f = fix();
    f.select("T-1");
    f.act(Action::MoveCard(Dir::Right)).await;
    f.act(Action::MoveCard(Dir::Left)).await;
    f.act(Action::Drag("T-1".into(), 4)).await;
    f.act(Action::Queue).await;
    f.act(Action::Unqueue).await;
    settle(&mut f).await;
    assert!(f.fake.calls().is_empty());
    assert_eq!(f.status("T-1"), Status::Working);
    assert!(f.flash().unwrap().contains("runner"));
}

#[tokio::test]
async fn needs_you_card_does_not_move_but_says_why() {
    let mut f = fix();
    f.select("T-2");
    f.act(Action::MoveCard(Dir::Right)).await;
    settle(&mut f).await;
    assert!(f.fake.calls().is_empty());
    assert!(f.flash().unwrap().contains("answer"));
    f.act(Action::Drag("T-2".into(), 5)).await;
    settle(&mut f).await;
    assert!(f.fake.calls().is_empty());
}

#[tokio::test]
async fn blocked_moves_to_queued_with_queue_call() {
    let mut f = fix();
    f.select("T-3");
    f.act(Action::MoveCard(Dir::Right)).await;
    settle(&mut f).await;
    assert_eq!(f.fake.calls(), ["queue T-3"]);
    assert_eq!(f.status("T-3"), Status::Queued);
    assert!(f.app.needs_reload);
    assert_eq!(f.app.ticket.as_deref(), Some("T-3"));
}

#[tokio::test]
async fn blocked_has_nothing_to_its_left() {
    let mut f = fix();
    f.select("T-3");
    f.act(Action::MoveCard(Dir::Left)).await;
    settle(&mut f).await;
    assert!(f.fake.calls().is_empty());
    assert!(f.flash().is_some());
}

#[tokio::test]
async fn blocked_dragged_to_backlog_sets_status() {
    let mut f = fix();
    f.select("T-3");
    f.act(Action::Drag("T-3".into(), 4)).await;
    settle(&mut f).await;
    assert_eq!(f.fake.calls(), ["set_status T-3 Backlog"]);
    f.reset("T-3", Status::Blocked);
    f.act(Action::Drag("T-3".into(), 5)).await; // blocked cannot go to done
    settle(&mut f).await;
    assert_eq!(f.fake.calls().len(), 1);
}

#[tokio::test]
async fn in_review_goes_to_backlog_or_done_only() {
    let mut f = fix();
    f.select("T-5");
    f.act(Action::MoveCard(Dir::Right)).await;
    settle(&mut f).await;
    f.reset("T-5", Status::InReview);
    f.act(Action::Drag("T-5".into(), 5)).await;
    settle(&mut f).await;
    f.reset("T-5", Status::InReview);
    f.act(Action::Drag("T-5".into(), 2)).await;
    settle(&mut f).await;
    f.act(Action::MoveCard(Dir::Left)).await;
    settle(&mut f).await;
    assert_eq!(
        f.fake.calls(),
        ["set_status T-5 Backlog", "set_status T-5 Done"]
    );
}

#[tokio::test]
async fn backlog_queued_and_done_move_among_themselves() {
    let mut f = fix();
    f.select("T-6");
    f.act(Action::MoveCard(Dir::Left)).await;
    settle(&mut f).await; // backlog -> queued
    f.select("T-4");
    f.act(Action::MoveCard(Dir::Right)).await;
    settle(&mut f).await; // queued -> backlog (skips in review)
    f.select("T-8");
    f.act(Action::MoveCard(Dir::Left)).await;
    settle(&mut f).await; // done -> backlog
    f.reset("T-6", Status::Backlog);
    f.select("T-6");
    f.act(Action::MoveCard(Dir::Right)).await;
    settle(&mut f).await; // backlog -> done
    assert_eq!(
        f.fake.calls(),
        [
            "queue T-6",
            "unqueue T-4",
            "set_status T-8 Backlog",
            "set_status T-6 Done"
        ]
    );
}

#[tokio::test]
async fn queued_dragged_to_done_unqueues_then_sets_done() {
    let mut f = fix();
    f.select("T-4");
    f.act(Action::Drag("T-4".into(), 5)).await;
    settle(&mut f).await;
    assert_eq!(f.fake.calls(), ["unqueue T-4", "set_status T-4 Done"]);
    f.act(Action::Drag("T-4".into(), 2)).await;
    settle(&mut f).await; // same lane as its old status? now done -> queued
    assert_eq!(f.fake.calls()[2], "queue T-4");
}

#[tokio::test]
async fn drag_to_own_lane_or_runner_lane_does_nothing() {
    let mut f = fix();
    f.select("T-6");
    f.act(Action::Drag("T-6".into(), 4)).await;
    f.act(Action::Drag("T-6".into(), 1)).await;
    f.act(Action::Drag("T-6".into(), 0)).await;
    f.act(Action::Drag("T-6".into(), 3)).await;
    f.act(Action::Drag("T-6".into(), 77)).await;
    f.act(Action::Drag("nope".into(), 5)).await;
    settle(&mut f).await;
    assert!(f.fake.calls().is_empty());
}

#[tokio::test]
async fn queue_and_unqueue_keys() {
    let mut f = fix();
    f.select("T-6");
    f.key(KeyCode::Char('Q')).await;
    settle(&mut f).await;
    f.select("T-4");
    f.key(KeyCode::Char('u')).await;
    settle(&mut f).await;
    f.reset("T-6", Status::Backlog);
    f.select("T-6");
    f.key(KeyCode::Char('u')).await;
    settle(&mut f).await; // not queued: no call
    assert_eq!(f.fake.calls(), ["queue T-6", "unqueue T-4"]);
    assert!(f.flash().unwrap().contains("not queued"));
}

#[tokio::test]
async fn refused_queue_opens_edit_form_with_reason() {
    let mut f = fix();
    f.select("T-7");
    f.fake.fail_with(Some(422), "cannot queue: needs a project");
    f.act(Action::Queue).await;
    settle(&mut f).await;
    match &f.ui.overlay {
        Some(Overlay::Ticket(form)) => {
            assert_eq!(form.id.as_deref(), Some("T-7"));
            assert_eq!(form.top.as_deref(), Some("cannot queue: needs a project"));
        }
        _ => panic!("expected the edit form"),
    }
    assert_eq!(f.status("T-7"), Status::Backlog);
}

#[tokio::test]
async fn other_refusals_flash_and_change_nothing() {
    let mut f = fix();
    f.select("T-6");
    f.fake.fail_with(Some(409), "someone else moved it");
    f.act(Action::MoveCard(Dir::Right)).await;
    settle(&mut f).await;
    assert_eq!(f.flash().as_deref(), Some("someone else moved it"));
    assert_eq!(f.status("T-6"), Status::Backlog);
    assert!(f.ui.overlay.is_none());
    // a transport error while queueing also flashes and opens no form
    f.fake.fail_with(None, "server not reachable");
    f.act(Action::Queue).await;
    settle(&mut f).await;
    assert_eq!(f.flash().as_deref(), Some("server not reachable"));
    assert!(f.ui.overlay.is_none());
    // the flash ends after 5 seconds
    assert!(f.app.flash_text(f.now + Duration::from_secs(6)).is_none());
}

// ---- answer box

#[tokio::test]
async fn answer_send_posts_and_closes_box() {
    let mut f = fix();
    f.select("T-2");
    f.key(KeyCode::Enter).await;
    assert!(matches!(f.ui.overlay, Some(Overlay::Answer(_))));
    f.type_str("hi").await;
    f.key(KeyCode::Enter).await;
    settle(&mut f).await;
    assert_eq!(f.fake.calls(), ["answer T-2 hi"]);
    assert!(f.ui.overlay.is_none());
    assert_eq!(f.status("T-2"), Status::Working);
}

#[tokio::test]
async fn answer_error_stays_in_box() {
    let mut f = fix();
    f.select("T-2");
    f.key(KeyCode::Enter).await;
    f.type_str("hi").await;
    f.fake.fail_with(Some(409), "not waiting for an answer");
    f.key(KeyCode::Enter).await;
    settle(&mut f).await;
    match &f.ui.overlay {
        Some(Overlay::Answer(b)) => {
            assert_eq!(b.error.as_deref(), Some("not waiting for an answer"));
            assert_eq!(b.editor.lines(), ["hi"]);
        }
        _ => panic!("box closed"),
    }
    assert_eq!(f.status("T-2"), Status::NeedsYou);
}

#[tokio::test]
async fn alt_or_shift_enter_adds_a_line_in_the_answer_box() {
    for m in [KeyModifiers::ALT, KeyModifiers::SHIFT] {
        let mut f = fix();
        f.select("T-2");
        f.key(KeyCode::Enter).await;
        f.type_str("use").await;
        f.key_mod(KeyCode::Enter, m).await;
        f.type_str("main").await;
        settle(&mut f).await;
        assert!(f.fake.calls().is_empty(), "{m:?} sent");
        f.key(KeyCode::Enter).await;
        settle(&mut f).await;
        assert_eq!(f.fake.calls(), ["answer T-2 use\nmain"], "{m:?}");
    }
}

#[tokio::test]
async fn digit_in_normal_mode_sends_that_choice() {
    let mut f = fix();
    f.select("T-2");
    f.key(KeyCode::Enter).await;
    f.key(KeyCode::Esc).await;
    f.key(KeyCode::Char('2')).await;
    settle(&mut f).await;
    assert_eq!(f.fake.calls(), ["answer T-2 y"]);
    // a digit past the choices sends nothing
    f.select("T-2");
    f.ui.overlay = None;
    f.app
        .tickets
        .iter_mut()
        .find(|t| t.id == "T-2")
        .unwrap()
        .status = Status::NeedsYou;
    f.key(KeyCode::Enter).await;
    f.key(KeyCode::Esc).await;
    f.key(KeyCode::Char('5')).await;
    settle(&mut f).await;
    assert_eq!(f.fake.calls().len(), 1);
}

#[tokio::test]
async fn esc_twice_cancels_the_answer_box() {
    let mut f = fix();
    f.select("T-2");
    f.key(KeyCode::Enter).await;
    f.key(KeyCode::Esc).await;
    f.key(KeyCode::Esc).await;
    assert!(f.ui.overlay.is_none());
}

#[tokio::test]
async fn enter_on_other_cards_follows_them() {
    let mut f = fix();
    f.select("T-1");
    f.key(KeyCode::Enter).await;
    assert_eq!(f.app.followed.as_deref(), Some("T-1"));
    assert!(f.ui.overlay.is_none());
}

// ---- jump box, keys, search

#[tokio::test]
async fn jump_box_finds_ticket_and_runs_hide_details() {
    let mut f = fix();
    f.key(KeyCode::Char('\u{e135}')).await;
    assert!(matches!(f.ui.overlay, Some(Overlay::Jump(_))));
    f.type_str("t-9").await;
    f.key(KeyCode::Enter).await;
    assert!(f.ui.overlay.is_none());
    assert_eq!(f.app.ticket.as_deref(), Some("T-9"));
    assert_eq!(f.app.project.as_deref(), Some("other"));

    f.key(KeyCode::Char(':')).await;
    f.type_str("hide details").await;
    f.key(KeyCode::Enter).await;
    assert!(f.ui.overlay.is_none());
    assert!(!f.layout.visible(Part::Details));

    f.key(KeyCode::Char(':')).await;
    f.type_str("reset view to default").await;
    f.key(KeyCode::Enter).await;
    assert!(f.layout.hidden.is_empty() && f.layout.zoom.is_none());

    f.key(KeyCode::Char(':')).await;
    f.type_str("zoom agents").await;
    f.key(KeyCode::Enter).await;
    assert_eq!(f.layout.zoom, Some(Part::Live));
}

#[tokio::test]
async fn jump_box_runs_what_a_key_does() {
    let mut f = fix();
    f.key(KeyCode::Char(':')).await;
    f.type_str("new ticket").await;
    f.key(KeyCode::Enter).await;
    assert!(
        matches!(f.ui.overlay, Some(Overlay::Ticket(_))),
        "{:?}",
        f.ui.overlay.is_some()
    );
    // the queue command of the selected backlog ticket calls the server
    f.ui.overlay = None;
    f.select("T-6");
    f.key(KeyCode::Char(':')).await;
    f.type_str("queue T-6").await;
    f.key(KeyCode::Enter).await;
    settle(&mut f).await;
    assert!(
        f.fake.calls().iter().any(|c| c.contains("T-6")),
        "{:?}",
        f.fake.calls()
    );
}

#[tokio::test]
async fn jump_box_selects_a_project() {
    let mut f = fix();
    f.key(KeyCode::Char(':')).await;
    f.type_str("oth").await;
    f.key(KeyCode::Enter).await;
    assert_eq!(f.app.project.as_deref(), Some("other"));
    f.key(KeyCode::Char(':')).await;
    f.key(KeyCode::Esc).await;
    assert!(f.ui.overlay.is_none());
}

#[tokio::test]
async fn question_mark_opens_keys_and_any_key_closes_it() {
    let mut f = fix();
    f.key(KeyCode::Char('?')).await;
    assert!(matches!(f.ui.overlay, Some(Overlay::Keys)));
    f.select("T-6");
    f.key(KeyCode::Char('q')).await; // swallowed: only closes the list
    assert!(f.ui.overlay.is_none());
    settle(&mut f).await;
    assert!(f.fake.calls().is_empty());
}

#[tokio::test]
async fn search_keeps_the_text_on_enter() {
    let mut f = fix();
    f.key(KeyCode::Char('/')).await;
    f.type_str("abc").await;
    f.key(KeyCode::Backspace).await;
    f.key(KeyCode::Enter).await;
    assert_eq!(f.app.search.as_deref(), Some("ab"));
    assert!(f.ui.overlay.is_none());
    f.key(KeyCode::Char('/')).await;
    f.key(KeyCode::Esc).await;
    assert_eq!(f.app.search, None);
}

// ---- forms

#[tokio::test]
async fn new_ticket_form_posts_create_and_selects_it() {
    let mut f = fix();
    f.key(KeyCode::Char('N')).await;
    f.type_str("New thing").await;
    f.key(KeyCode::Tab).await;
    f.key(KeyCode::Enter).await;
    settle(&mut f).await;
    let calls = f.fake.calls();
    assert_eq!(calls.len(), 1);
    assert!(calls[0].starts_with("create ") && calls[0].contains("\"title\":\"New thing\""));
    assert!(calls[0].contains("\"project\":\"proj\""));
    assert!(!calls[0].contains("context"), "{}", calls[0]);
    assert!(f.ui.overlay.is_none());
    assert_eq!(f.app.ticket.as_deref(), Some("T-99"));
}

#[tokio::test]
async fn invalid_form_makes_no_call_and_server_error_keeps_it_open() {
    let mut f = fix();
    f.key(KeyCode::Char('N')).await;
    f.key(KeyCode::Enter).await;
    settle(&mut f).await;
    assert!(f.fake.calls().is_empty());
    match &f.ui.overlay {
        Some(Overlay::Ticket(form)) => {
            assert_eq!(form.error.as_deref(), Some("the title is empty"))
        }
        _ => panic!(),
    }
    f.type_str("x").await;
    f.key(KeyCode::Tab).await;
    f.key(KeyCode::Tab).await;
    f.key(KeyCode::Right).await;
    f.fake.fail_with(Some(400), "bad project");
    f.key(KeyCode::Enter).await;
    settle(&mut f).await;
    match &f.ui.overlay {
        Some(Overlay::Ticket(form)) => assert_eq!(form.error.as_deref(), Some("bad project")),
        _ => panic!(),
    }
}

#[tokio::test]
async fn edit_form_patches_only_changes() {
    let mut f = fix();
    f.select("T-6");
    f.key(KeyCode::Char('e')).await;
    f.type_str("!").await;
    f.key(KeyCode::Enter).await;
    settle(&mut f).await;
    assert_eq!(f.fake.calls().len(), 1);
    assert!(f.fake.calls()[0].starts_with("patch T-6 {\"title\":\"title T-6!\"}"));
    assert!(f.ui.overlay.is_none());
}

#[tokio::test]
async fn an_edit_that_moves_the_ticket_selects_its_new_name() {
    let mut f = fix();
    f.select("T-6");
    f.key(KeyCode::Char('e')).await;
    f.type_str(" moved").await;
    f.key(KeyCode::Enter).await;
    settle(&mut f).await;
    assert!(f.ui.overlay.is_none());
    assert_eq!(f.app.ticket.as_deref(), Some("b/T-0001"));
}

#[tokio::test]
async fn a_refused_move_keeps_the_form_open_with_the_reason() {
    let mut f = fix();
    f.select("T-6");
    f.key(KeyCode::Char('e')).await;
    f.type_str("!").await;
    f.fake.fail_with(
        Some(400),
        "only a ticket in backlog can move to another project",
    );
    f.key(KeyCode::Enter).await;
    settle(&mut f).await;
    match &f.ui.overlay {
        Some(Overlay::Ticket(form)) => assert_eq!(
            form.error.as_deref(),
            Some("only a ticket in backlog can move to another project")
        ),
        _ => panic!(),
    }
    assert_eq!(f.app.ticket.as_deref(), Some("T-6"));
}

/// Take the queued calls out of the jobs, without running them.
fn take_calls(f: &mut Fix) -> Vec<(u64, Call)> {
    let (calls, rest): (Vec<Job>, Vec<Job>) = std::mem::take(&mut f.ui.jobs)
        .into_iter()
        .partition(|j| matches!(j, Job::Call { .. }));
    f.ui.jobs = rest;
    calls
        .into_iter()
        .filter_map(|j| match j {
            Job::Call { r#gen, call } => Some((r#gen, call)),
            _ => None,
        })
        .collect()
}

async fn apply_calls(f: &mut Fix, calls: Vec<(u64, Call)>) {
    for (r#gen, call) in calls {
        let result = run_call(&&f.fake, &call).await;
        called(&mut f.app, &mut f.ui, call, result, r#gen, f.now);
    }
}

/// Send ticket A, close its form with `esc`, then open and send ticket B.
async fn two_forms_in_flight(f: &mut Fix) -> (Vec<(u64, Call)>, Vec<(u64, Call)>) {
    f.key(KeyCode::Char('N')).await;
    f.type_str("A").await;
    f.key(KeyCode::Enter).await;
    let a = take_calls(f);
    f.key(KeyCode::Esc).await;
    assert!(f.ui.overlay.is_none());
    f.key(KeyCode::Char('N')).await;
    f.type_str("B").await;
    f.key(KeyCode::Enter).await;
    let b = take_calls(f);
    assert_eq!((a.len(), b.len()), (1, 1));
    (a, b)
}

fn form_b(f: &Fix) -> &crate::tui::forms::TicketForm {
    match &f.ui.overlay {
        Some(Overlay::Ticket(form)) => form,
        _ => panic!("form B is gone"),
    }
}

#[tokio::test]
async fn a_refused_earlier_form_leaves_the_open_form_sending() {
    let mut f = fix();
    let (a, _b) = two_forms_in_flight(&mut f).await;
    f.fake.fail_with(Some(400), "A refused");
    apply_calls(&mut f, a).await;
    let form = form_b(&f);
    assert!(form.sending, "B's create is still out");
    assert_eq!(form.error, None);
    assert_eq!(form.title, "B");
    assert_eq!(f.flash().as_deref(), Some("A refused"));
}

#[tokio::test]
async fn an_earlier_form_that_succeeds_does_not_close_the_open_form() {
    let mut f = fix();
    let (a, b) = two_forms_in_flight(&mut f).await;
    apply_calls(&mut f, a).await;
    assert_eq!(form_b(&f).title, "B");
    assert!(form_b(&f).sending);
    apply_calls(&mut f, b).await;
    assert!(f.ui.overlay.is_none(), "B's own answer closes B");
}

#[tokio::test]
async fn new_project_form_creates_or_adds() {
    let mut f = fix();
    f.layout.focus = Part::Left;
    f.key(KeyCode::Char('N')).await;
    f.type_str("app").await;
    f.key(KeyCode::Tab).await;
    f.key(KeyCode::Right).await;
    f.key(KeyCode::Enter).await;
    f.run_jobs().await;
    assert!(f.fake.calls()[0].starts_with("create_project "));
    assert!(f.ui.overlay.is_none() && f.app.needs_reload);
    f.key(KeyCode::Char('N')).await;
    f.type_str("old").await;
    f.key(KeyCode::Tab).await;
    f.key(KeyCode::Right).await;
    f.key(KeyCode::Tab).await;
    f.key(KeyCode::Tab).await;
    f.type_str("git@x:y/z.git").await;
    f.key(KeyCode::Enter).await;
    f.run_jobs().await;
    assert!(f.fake.calls()[1].starts_with("add_project "));
}

// ---- R: refresh the agent setup

#[tokio::test]
async fn refresh_without_a_project_flashes() {
    let mut f = fix();
    f.app.project = None;
    f.app.ticket = None;
    f.key(KeyCode::Char('R')).await;
    assert_eq!(f.flash().as_deref(), Some("no project selected"));
    assert!(f.ui.jobs.is_empty() && f.fake.calls().is_empty());
}

#[tokio::test]
async fn refresh_calls_the_server_with_the_project() {
    let mut f = fix();
    f.select("T-9"); // a ticket of the project "other"
    *f.fake.rows.borrow_mut() =
        vec![json!({"sandbox": "s", "context": "local", "message": "synced 3 items"})];
    f.key(KeyCode::Char('R')).await;
    assert_eq!(
        f.flash().as_deref(),
        Some("Refreshing the Claude setup in other's sandboxes...")
    );
    assert!(f.fake.calls().is_empty(), "the call runs as a job");
    f.run_jobs().await;
    assert_eq!(f.fake.calls(), ["refresh_agent_setup other"]);
    assert_eq!(f.flash().as_deref(), Some("synced 3 items"));
    f.app.ticket = None;
    f.key(KeyCode::Char('R')).await; // no ticket: the current project
    f.run_jobs().await;
    assert_eq!(f.fake.calls()[1], "refresh_agent_setup proj");
}

#[tokio::test]
async fn refresh_failure_is_flashed_not_fatal() {
    let mut f = fix();
    f.fake.fail_with(
        Some(400),
        "agent setup sync is turned off ([osh] agent_sync)",
    );
    f.key(KeyCode::Char('R')).await;
    f.run_jobs().await;
    assert_eq!(
        f.flash().as_deref(),
        Some("agent setup sync is turned off ([osh] agent_sync)")
    );
}

#[tokio::test]
async fn refresh_failed_rows_become_a_comment_and_empty_counts_sandboxes() {
    let mut f = fix();
    f.select("T-6");
    *f.fake.rows.borrow_mut() = vec![
        json!({"sandbox": "a", "context": "local", "message": "runner: agent setup: sync failed"}),
        json!({"sandbox": "b", "context": "local", "message": "ok"}),
    ];
    f.key(KeyCode::Char('R')).await;
    f.run_jobs().await;
    assert_eq!(
        f.fake.calls(),
        [
            "refresh_agent_setup proj",
            "add_comment T-6 runner: agent setup: sync failed"
        ]
    );
    *f.fake.rows.borrow_mut() = vec![json!({"sandbox": "a", "context": "local"}); 2];
    f.key(KeyCode::Char('R')).await;
    f.run_jobs().await;
    assert_eq!(f.flash().as_deref(), Some("2 sandboxes refreshed"));
}

// ---- keys that move the selection

#[tokio::test]
async fn j_k_move_within_a_lane_and_h_l_across_lanes() {
    let mut f = fix();
    f.select("T-6");
    f.key(KeyCode::Char('j')).await;
    assert_eq!(f.app.ticket.as_deref(), Some("T-7"));
    f.key(KeyCode::Char('j')).await; // end of the lane: stays
    assert_eq!(f.app.ticket.as_deref(), Some("T-7"));
    f.key(KeyCode::Char('k')).await;
    assert_eq!(f.app.ticket.as_deref(), Some("T-6"));
    f.key(KeyCode::Char('l')).await;
    assert_eq!(f.app.ticket.as_deref(), Some("T-8"));
    f.key(KeyCode::Char('l')).await;
    assert_eq!(f.app.ticket.as_deref(), Some("T-8"));
    f.key(KeyCode::Char('h')).await;
    assert_eq!(f.app.ticket.as_deref(), Some("T-6"));
    f.key(KeyCode::Char('h')).await; // lane 3 holds T-5
    assert_eq!(f.app.ticket.as_deref(), Some("T-5"));
}

#[tokio::test]
async fn first_move_with_nothing_selected_picks_a_card() {
    let mut f = fix();
    f.key(KeyCode::Char('j')).await;
    assert_eq!(f.app.ticket.as_deref(), Some("T-2"));
}

#[tokio::test]
async fn big_j_k_switch_project() {
    let mut f = fix();
    f.key(KeyCode::Char('J')).await;
    assert_eq!(f.app.project.as_deref(), Some("other"));
    assert_eq!(f.app.ticket.as_deref(), Some("T-9"));
    f.key(KeyCode::Char('J')).await;
    assert_eq!(f.app.project.as_deref(), Some("proj"));
    f.key(KeyCode::Char('K')).await;
    assert_eq!(f.app.project.as_deref(), Some("other"));
}

#[tokio::test]
async fn n_jumps_to_the_ticket_that_needs_you() {
    let mut f = fix();
    f.app.project = Some("other".into());
    f.layout.focus = Part::Details;
    f.key(KeyCode::Char('n')).await;
    assert_eq!(f.app.ticket.as_deref(), Some("T-2"));
    assert_eq!(f.app.project.as_deref(), Some("proj"));
    assert_eq!(f.layout.focus, Part::Board);
    f.app.set_tickets(vec![]);
    f.key(KeyCode::Char('n')).await;
    assert!(f.flash().unwrap().contains("nothing"));
}

#[tokio::test]
async fn ctrl_hjkl_moves_focus_between_visible_parts() {
    let mut f = fix();
    let c = KeyModifiers::CONTROL;
    f.key_mod(KeyCode::Char('j'), c).await;
    assert_eq!(f.layout.focus, Part::Live);
    f.key_mod(KeyCode::Char('h'), c).await;
    assert_eq!(f.layout.focus, Part::Left);
    f.key_mod(KeyCode::Char('l'), c).await;
    assert_eq!(f.layout.focus, Part::Board);
    f.key_mod(KeyCode::Char('l'), c).await;
    assert_eq!(f.layout.focus, Part::Details);
    f.key_mod(KeyCode::Char('h'), c).await;
    assert_eq!(f.layout.focus, Part::Board);
    f.key_mod(KeyCode::Char('k'), c).await;
    assert_eq!(f.layout.focus, Part::Board);
    f.layout.toggle(Part::Details);
    f.key_mod(KeyCode::Char('l'), c).await;
    assert_eq!(f.layout.focus, Part::Board);
}

#[tokio::test]
async fn left_part_moves_over_projects_and_agents() {
    let mut f = fix();
    f.layout.focus = Part::Left;
    f.app.project = None;
    f.key(KeyCode::Char('j')).await;
    assert_eq!(f.app.project.as_deref(), Some("proj"));
    f.key(KeyCode::Char('j')).await; // T-2 asks (needs-you lane comes first)
    assert_eq!(f.app.ticket.as_deref(), Some("T-2"));
    f.key(KeyCode::Char('j')).await; // T-1 works
    assert_eq!(f.app.ticket.as_deref(), Some("T-1"));
    f.key(KeyCode::Char('j')).await;
    assert_eq!(f.app.project.as_deref(), Some("other"));
    assert_eq!(f.app.ticket, None);
    f.key(KeyCode::Char('j')).await; // the end: stays
    assert_eq!(f.app.project.as_deref(), Some("other"));
    f.key(KeyCode::Char('k')).await;
    f.key(KeyCode::Char('k')).await;
    assert_eq!(f.app.ticket.as_deref(), Some("T-2"));
    f.key(KeyCode::Enter).await; // enter on an agent that asks opens the answer box
    assert!(matches!(f.ui.overlay, Some(Overlay::Answer(_))));
}

#[tokio::test]
async fn details_scrolls_with_j_k_and_the_wheel() {
    let mut f = fix();
    f.layout.focus = Part::Details;
    f.key(KeyCode::Char('j')).await;
    f.key(KeyCode::Char('j')).await;
    f.key(KeyCode::Char('k')).await;
    assert_eq!(f.app.details_scroll, 1);
    f.act(Action::Scroll(Part::Details, -5)).await;
    assert_eq!(f.app.details_scroll, 0);
    f.act(Action::Scroll(Part::Details, 3)).await;
    assert_eq!(f.app.details_scroll, 3);
}

#[tokio::test]
async fn hide_zoom_and_esc_keys() {
    let mut f = fix();
    f.key(KeyCode::Char('[')).await;
    f.key(KeyCode::Char(']')).await;
    assert!(!f.layout.visible(Part::Left) && !f.layout.visible(Part::Details));
    f.key(KeyCode::Char('[')).await;
    assert!(f.layout.visible(Part::Left));
    f.key(KeyCode::Char('z')).await;
    assert_eq!(f.layout.zoom, Some(Part::Board));
    f.key(KeyCode::Esc).await;
    assert_eq!(f.layout.zoom, None);
    f.key(KeyCode::Char('q')).await;
    assert!(f.ui.quit);
}

#[tokio::test]
async fn alt_keys_change_nothing() {
    let mut f = fix();
    f.select("T-6");
    for c in ['h', 'j', 'k', 'l', 'f'] {
        f.key_mod(KeyCode::Char(c), KeyModifiers::ALT).await;
    }
    f.key_mod(KeyCode::Char('a'), KeyModifiers::CONTROL).await;
    assert_eq!(f.app.ticket.as_deref(), Some("T-6"));
    assert_eq!(f.layout, Layout::default());
    assert!(f.ui.overlay.is_none() && f.fake.calls().is_empty() && !f.ui.quit);
}

// ---- tmux

#[tokio::test]
async fn shell_goes_through_tmux() {
    let mut f = fix();
    f.select("T-1");
    f.key(KeyCode::Char('t')).await;
    f.run_jobs().await;
    assert_eq!(f.tmux.calls.borrow().clone(), ["shell T-1 proj Work"]);
    assert_eq!(f.flash().as_deref(), Some("needs tmux"));
    // a ticket whose project has no context cannot have a shell (the board's selection:
    // board focused)
    f.layout.focus = Part::Board;
    f.select("T-9");
    f.key(KeyCode::Char('t')).await;
    f.run_jobs().await;
    assert_eq!(f.tmux.calls.borrow().len(), 1);
    assert_eq!(
        f.flash().as_deref(),
        Some("no project named \"other\"; add it first")
    );
}

/// The runner's chat for `id` with a kept session `session`.
fn kept(f: &mut Fix, id: &str, session: Option<&str>) {
    f.app.followed = Some(id.into());
    f.app.agent_sel = Some(id.into());
    f.app.runner = Some(json!({"tickets": [], "chat": {
        id: {"session": session.is_some(), "session_id": session, "queued": [], "start": null}}}));
}

/// A live pane for `id` whose frames arrive on the returned receiver; the app follows `id`.
fn live_pane(
    f: &mut Fix,
    id: &str,
    feed: &[u8],
) -> tokio::sync::mpsc::Receiver<crate::tui::pane::Frame> {
    use crate::tui::pane::PaneEv;
    let (tx, rx) = tokio::sync::mpsc::channel(16);
    let mut p = Pane::new((80, 24));
    p.set_input(tx);
    p.apply_at(PaneEv::Connected, f.now);
    p.apply_at(PaneEv::Output(feed.to_vec()), f.now);
    f.app.panes.insert(id.into(), p);
    f.app.followed = Some(id.into());
    f.app.agent_sel = Some(id.into());
    f.layout.focus = Part::Live;
    rx
}

/// The typed bytes sent so far; focus and resize frames are skipped.
fn bytes(rx: &mut tokio::sync::mpsc::Receiver<crate::tui::pane::Frame>) -> Vec<Vec<u8>> {
    let mut v = vec![];
    while let Ok(f) = rx.try_recv() {
        if let crate::tui::pane::Frame::Bytes(b) = f {
            v.push(b);
        }
    }
    v
}

#[tokio::test]
async fn typing_claims_the_size_unless_the_window_lost_focus() {
    use crate::tui::pane::Frame;
    let mut f = fix();
    let mut rx = live_pane(&mut f, "T-1", b"");
    f.app.in_session = true;
    // no focus event yet: each key goes with focus on, so typing here takes the size back
    f.key(KeyCode::Char('a')).await;
    assert_eq!(rx.try_recv().unwrap(), Frame::Focus(true));
    assert_eq!(rx.try_recv().unwrap(), Frame::Bytes(b"a".to_vec()));
    // the terminal reports focus: typing still claims the size, since another viewer
    // (a web page, a second terminal app) may have taken it meanwhile
    f.app.focused = Some(true);
    f.key(KeyCode::Char('b')).await;
    assert_eq!(rx.try_recv().unwrap(), Frame::Focus(true));
    assert_eq!(rx.try_recv().unwrap(), Frame::Bytes(b"b".to_vec()));
    assert!(rx.try_recv().is_err());
}

#[tokio::test]
async fn enter_session_needs_a_live_pane() {
    use crate::tui::pane::PaneEv;
    let mut f = fix();
    f.app.agent_sel = Some("T-1".into());
    f.layout.focus = Part::Live;
    f.key(KeyCode::Enter).await;
    assert_eq!(
        f.flash().as_deref(),
        Some("the agent's session is not connected yet")
    );
    assert!(!f.app.in_session);
    let now = f.now;
    f.app.panes.insert("T-1".into(), Pane::new((80, 24)));
    f.key(KeyCode::Char('i')).await;
    assert!(!f.app.in_session);
    f.app
        .panes
        .get_mut("T-1")
        .unwrap()
        .apply_at(PaneEv::Lost("no route".into()), now);
    f.key(KeyCode::Enter).await;
    assert!(f.flash().unwrap().contains("no route"));
    assert!(!f.app.in_session);
    f.app
        .panes
        .get_mut("T-1")
        .unwrap()
        .apply_at(PaneEv::Connected, now);
    f.layout.focus = Part::Board;
    f.act(Action::EnterSession).await;
    assert!(f.app.in_session);
    assert_eq!(f.layout.focus, Part::Live);
    f.key_mod(KeyCode::Char(']'), KeyModifiers::CONTROL).await;
    assert!(!f.app.in_session);
}

#[tokio::test]
async fn ctrl_c_in_session_does_not_quit() {
    let mut f = fix();
    let mut rx = live_pane(&mut f, "T-1", b"");
    f.app.in_session = true;
    f.key_mod(KeyCode::Char('c'), KeyModifiers::CONTROL).await;
    assert!(!f.ui.quit);
    assert_eq!(bytes(&mut rx), [vec![0x03]]);
    f.key(KeyCode::Esc).await;
    f.key(KeyCode::Char('q')).await;
    assert_eq!(bytes(&mut rx), [vec![0x1b], vec![b'q']]);
    assert!(f.app.in_session && !f.ui.quit);
}

/// Press ctrl-v in the session, run the paste job against `clip`, and apply every step.
async fn ctrl_v(f: &mut Fix, clip: Option<Vec<u8>>) {
    f.key_mod(KeyCode::Char('v'), KeyModifiers::CONTROL).await;
    let jobs = std::mem::take(&mut f.ui.jobs);
    assert_eq!(jobs.len(), 1, "one paste job");
    let Job::PanePaste { ticket } = &jobs[0] else {
        panic!("not a paste job");
    };
    let (tx, mut rx) = tokio::sync::mpsc::channel(8);
    run_pane_paste(&&f.fake, &FakeClip(clip), ticket, &tx).await;
    drop(tx);
    while let Some(Msg::PanePaste { ticket, step }) = rx.recv().await {
        paste_step(&mut f.app, &ticket, step, f.now);
    }
}

#[tokio::test]
async fn ctrl_v_with_text_clipboard_goes_to_claude() {
    let mut f = fix();
    let mut rx = live_pane(&mut f, "T-1", b"");
    f.app.in_session = true;
    ctrl_v(&mut f, None).await;
    assert_eq!(bytes(&mut rx), [vec![0x16]]);
    assert!(f.fake.calls().is_empty(), "nothing uploaded");
}

#[tokio::test]
async fn ctrl_v_with_an_image_types_its_path() {
    let mut f = fix();
    let mut rx = live_pane(&mut f, "T-1", b"\x1b[?2004h");
    f.app.in_session = true;
    ctrl_v(&mut f, Some(vec![1, 2, 3])).await;
    assert_eq!(f.fake.calls(), ["pane_image T-1 3"]);
    assert_eq!(
        bytes(&mut rx),
        [b"\x1b[200~/sandbox/attachments/T-1/pane/x.png \x1b[201~".to_vec()]
    );
}

#[tokio::test]
async fn failed_upload_flashes_and_types_nothing() {
    let mut f = fix();
    let mut rx = live_pane(&mut f, "T-1", b"");
    f.app.in_session = true;
    f.fake.fail_with(Some(409), "the ticket is done");
    ctrl_v(&mut f, Some(vec![1])).await;
    assert_eq!(
        f.flash().as_deref(),
        Some("image paste failed: the ticket is done")
    );
    assert!(bytes(&mut rx).is_empty());
}

#[tokio::test]
async fn a_paste_for_a_pane_that_is_gone_is_dropped() {
    let mut f = fix();
    let mut rx = live_pane(&mut f, "T-1", b"");
    paste_step(&mut f.app, "T-1", PasteStep::Path("/p".into()), f.now);
    assert_eq!(bytes(&mut rx).len(), 1);
    f.app.panes.remove("T-1");
    paste_step(&mut f.app, "T-1", PasteStep::Path("/p".into()), f.now);
    assert!(f.flash().unwrap().contains("no longer connected"));
}

#[tokio::test]
async fn paste_in_session_is_one_bracketed_send() {
    let mut f = fix();
    let mut rx = live_pane(&mut f, "T-1", b"\x1b[?2004h");
    f.app.in_session = true;
    f.paste("line one\nline two").await;
    assert_eq!(
        bytes(&mut rx),
        [b"\x1b[200~line one\nline two\x1b[201~".to_vec()]
    );
}

#[tokio::test]
async fn tab_cycles_the_agents_and_wraps() {
    let mut f = fix();
    // T-1 working, T-2 needs you, T-3 blocked, T-5 in review, T-9 is another project
    with_sessions(&mut f, &["T-1", "T-2", "T-3", "T-5", "T-8", "T-9"]);
    let mut seen = vec![];
    f.layout.focus = Part::Live;
    for _ in 0..4 {
        f.key(KeyCode::Tab).await;
        seen.push(f.app.agent_sel.clone().unwrap());
    }
    assert_eq!(seen, ["T-2", "T-1", "T-5", "T-2"], "needs you first; wraps");
    assert_eq!(f.app.ticket.as_deref(), Some("T-2"), "the board follows");
    // no kept session and nothing working: nothing to pick
    let mut g = fix();
    g.app.tickets.retain(|t| t.id != "T-1");
    g.layout.focus = Part::Live;
    g.key(KeyCode::Tab).await;
    assert_eq!(g.app.agent_sel, None);
}

#[tokio::test]
async fn selecting_another_agent_leaves_the_session() {
    let mut f = fix();
    with_sessions(&mut f, &["T-1", "T-5"]);
    f.app.agent_sel = Some("T-1".into());
    f.app.in_session = true;
    f.act(Action::NextTab).await;
    assert_eq!(f.app.followed.as_deref(), Some("T-5"));
    assert!(!f.app.in_session);
}

#[tokio::test]
async fn focus_change_leaves_the_session() {
    let mut f = fix();
    f.app.in_session = true;
    f.layout.focus = Part::Live;
    f.act(Action::FocusPart(Dir::Up)).await;
    assert!(!f.app.in_session);
}

fn pane_hits() -> HitMap {
    let mut h = HitMap::default();
    h.push(Rect::new(0, 0, 60, 10), Hit::Part(Part::Board));
    h.push(Rect::new(0, 10, 60, 20), Hit::Part(Part::Live));
    h.push(Rect::new(10, 12, 40, 15), Hit::Pane);
    h
}

#[tokio::test]
async fn wheel_over_the_pane_goes_to_the_pane() {
    let mut f = fix();
    let mut rx = live_pane(&mut f, "T-1", b"\x1b[?1000h\x1b[?1006h");
    f.app.pane_origin.set((10, 12));
    f.app.pane_size.set((40, 15));
    f.mouse(MouseEventKind::ScrollUp, 12, 14, &pane_hits())
        .await;
    assert_eq!(bytes(&mut rx), [b"\x1b[<64;3;3M".to_vec()]);
    f.mouse(MouseEventKind::ScrollDown, 12, 14, &pane_hits())
        .await;
    assert_eq!(bytes(&mut rx), [b"\x1b[<65;3;3M".to_vec()]);
    assert_eq!(f.app.agents_scroll.get(), 0, "the list did not scroll");
    // over the board it is the old behaviour
    f.mouse(MouseEventKind::ScrollUp, 5, 3, &pane_hits()).await;
    assert!(bytes(&mut rx).is_empty());
}

#[tokio::test]
async fn an_edge_drag_across_the_pane_is_not_sent_to_tmux_and_is_saved() {
    let mut f = fix();
    let mut rx = live_pane(&mut f, "T-1", b"\x1b[?1000h\x1b[?1006h");
    f.layout.focus = Part::Live;
    f.app.in_session = true;
    f.app.pane_origin.set((10, 12));
    f.app.pane_size.set((40, 15));
    let home = tempfile::tempdir().unwrap();
    f.ui.home = Some(home.path().to_path_buf());
    let mut h = pane_hits();
    h.push(
        Rect::new(0, 9, 60, 1),
        Hit::Edge {
            edge: Edge::Board,
            start: 0,
            len: 30,
            at: 9,
        },
    );
    f.mouse(MouseEventKind::Down(MouseButton::Left), 20, 9, &h)
        .await;
    f.mouse(MouseEventKind::Drag(MouseButton::Left), 20, 15, &h)
        .await;
    f.mouse(MouseEventKind::Up(MouseButton::Left), 20, 15, &h)
        .await;
    assert!(bytes(&mut rx).is_empty(), "tmux got nothing");
    assert!(f.layout.sizes.board.is_some());
    assert_eq!(Layout::load(home.path()).sizes, f.layout.sizes);
}

#[tokio::test]
async fn click_on_the_pane_enters_and_forwards() {
    let mut f = fix();
    let mut rx = live_pane(&mut f, "T-1", b"\x1b[?1000h\x1b[?1006h");
    f.layout.focus = Part::Board;
    f.app.pane_origin.set((10, 12));
    f.app.pane_size.set((40, 15));
    f.mouse(
        MouseEventKind::Down(MouseButton::Left),
        10,
        12,
        &pane_hits(),
    )
    .await;
    assert!(f.app.in_session);
    assert_eq!(f.layout.focus, Part::Live);
    assert_eq!(bytes(&mut rx), [b"\x1b[<0;1;1M".to_vec()]);
    // a click outside the live part leaves it
    f.mouse(MouseEventKind::Down(MouseButton::Left), 5, 3, &pane_hits())
        .await;
    assert!(!f.app.in_session);
    assert!(bytes(&mut rx).is_empty());
}

#[tokio::test]
async fn p_hands_the_session_back_and_says_how() {
    let mut f = fix();
    f.layout.focus = Part::Live;
    f.app.agent_sel = Some("T-1".into());
    f.key(KeyCode::Char('p')).await;
    settle(&mut f).await;
    assert_eq!(f.fake.calls(), ["hand_back T-1"]);
    assert_eq!(f.flash().as_deref(), Some("handed back: /next typed"));
    *f.fake.handed.borrow_mut() = Some("cleared".into());
    f.key(KeyCode::Char('p')).await;
    settle(&mut f).await;
    assert_eq!(
        f.flash().as_deref(),
        Some("handed back: the next step starts when the agent stops")
    );
    f.fake
        .fail_with(Some(409), "no run follows a session of this ticket");
    f.key(KeyCode::Char('p')).await;
    settle(&mut f).await;
    assert_eq!(
        f.flash().as_deref(),
        Some("no run follows a session of this ticket")
    );
}

#[tokio::test]
async fn a_toggles_ask_before_each_step_from_what_the_runner_shows() {
    let mut f = fix();
    f.layout.focus = Part::Live;
    f.app.agent_sel = Some("T-1".into());
    f.app.runner = Some(json!({"tickets": [{"id": "T-1", "held": false}], "chat": {}}));
    f.key(KeyCode::Char('a')).await;
    settle(&mut f).await;
    assert_eq!(f.fake.calls(), ["ask_before T-1 true"]);
    assert_eq!(f.flash().as_deref(), Some("ask before each step: on"));
    f.app.runner = Some(json!({"tickets": [{"id": "T-1", "held": true}], "chat": {}}));
    f.key(KeyCode::Char('a')).await;
    settle(&mut f).await;
    assert_eq!(f.fake.calls()[1], "ask_before T-1 false");
    assert_eq!(f.flash().as_deref(), Some("ask before each step: off"));
}

#[tokio::test]
async fn capital_l_on_the_board_still_moves_the_card() {
    let mut f = fix();
    kept(&mut f, "T-5", Some("4f1c-sess"));
    f.app.followed = None;
    f.select("T-6");
    f.key(KeyCode::Char('L')).await;
    settle(&mut f).await;
    assert_eq!(f.fake.calls(), ["set_status T-6 Done"]);
    assert!(f.ui.jobs.is_empty());
}

// ---- mouse

fn hits() -> HitMap {
    let mut h = HitMap::default();
    h.push(Rect::new(0, 0, 60, 10), Hit::Part(Part::Board));
    h.push(Rect::new(1, 0, 8, 1), Hit::PartTitle(Part::Board));
    h.push(Rect::new(55, 0, 3, 1), Hit::HideKey(Part::Board));
    h.push(Rect::new(0, 1, 30, 9), Hit::Lane(4));
    h.push(Rect::new(30, 1, 30, 9), Hit::Lane(5));
    h.push(Rect::new(0, 2, 29, 4), Hit::Ticket("T-6".into()));
    h.push(Rect::new(0, 60, 10, 5), Hit::Part(Part::Left));
    h.push(
        Rect::new(0, 60, 10, 1),
        Hit::Project(crate::computers::this_computer().into(), "other".into()),
    );
    h.push(
        Rect::new(0, 61, 10, 1),
        Hit::Agent("T-1".into(), AgentKey::Main),
    );
    h.push(Rect::new(0, 62, 10, 1), Hit::AgentRow("T-5".into()));
    h
}

#[tokio::test]
async fn click_hide_key_hides_part() {
    let mut f = fix();
    let h = hits();
    f.mouse(MouseEventKind::Down(MouseButton::Left), 56, 0, &h)
        .await;
    assert!(!f.layout.visible(Part::Board));
}

#[tokio::test]
async fn the_agents_hide_key_hides_and_shows_it() {
    let mut f = fix();
    f.act(Action::Hide(Part::Live)).await;
    assert_eq!(f.layout.zoom, None);
    assert!(!f.layout.visible(Part::Live));
    f.act(Action::Hide(Part::Live)).await;
    assert!(f.layout.visible(Part::Live));
}

#[tokio::test]
async fn hiding_the_agents_part_leaves_the_session() {
    let mut f = fix();
    f.app.in_session = true;
    f.layout.focus = Part::Live;
    f.act(Action::Hide(Part::Live)).await;
    assert!(!f.app.in_session);
    assert_eq!(f.layout.focus, Part::Board);
}

#[tokio::test]
async fn zoomed_board_and_the_projects_key_keep_the_board_full_height() {
    let mut f = fix();
    f.layout.zoom = Some(Part::Board);
    f.act(Action::Hide(Part::Left)).await;
    assert!(f.layout.visible(Part::Board));
    assert!(f.layout.visible(Part::Left));
    assert!(!f.layout.visible(Part::Live));
    assert!(!f.layout.visible(Part::Details));
}

#[tokio::test]
async fn live_key_while_board_zoomed_tiles_live_beside_it() {
    let mut f = fix();
    f.layout.zoom = Some(Part::Board);
    f.act(Action::Hide(Part::Live)).await;
    assert_eq!(f.layout.zoom, None);
    assert!(f.layout.visible(Part::Board));
    assert!(f.layout.visible(Part::Live));
    assert!(!f.layout.visible(Part::Left));
    assert!(!f.layout.visible(Part::Details));
    assert_eq!(f.layout.focus, Part::Live);
}

#[tokio::test]
async fn click_live_hide_key_while_board_zoomed_tiles_live_beside_it() {
    let mut f = fix();
    f.layout.zoom = Some(Part::Board);
    let mut h = HitMap::default();
    h.push(Rect::new(10, 10, 3, 1), Hit::HideKey(Part::Live));
    f.mouse(MouseEventKind::Down(MouseButton::Left), 11, 10, &h)
        .await;
    assert_eq!(f.layout.zoom, None);
    assert!(f.layout.visible(Part::Board));
    assert!(f.layout.visible(Part::Live));
    assert!(!f.layout.visible(Part::Details));
    assert_eq!(f.layout.focus, Part::Live);
}

#[tokio::test]
async fn details_key_twice_while_live_zoomed_shows_then_hides_it() {
    let mut f = fix();
    f.layout.zoom = Some(Part::Live);
    f.act(Action::Hide(Part::Details)).await;
    assert_eq!(f.layout.zoom, None);
    assert!(f.layout.visible(Part::Details));
    assert!(f.layout.visible(Part::Live));
    assert_eq!(f.layout.focus, Part::Details);
    f.act(Action::Hide(Part::Details)).await;
    assert!(!f.layout.visible(Part::Details));
    assert!(f.layout.visible(Part::Live));
    assert_eq!(f.layout.focus, Part::Live);
}

#[tokio::test]
async fn double_click_title_zooms() {
    let mut f = fix();
    let h = hits();
    let d = MouseEventKind::Down(MouseButton::Left);
    f.mouse(d, 2, 0, &h).await;
    assert_eq!(f.layout.zoom, None);
    f.mouse(d, 2, 0, &h).await;
    assert_eq!(f.layout.zoom, Some(Part::Board));
    assert_eq!(f.layout.focus, Part::Board);
}

#[tokio::test]
async fn click_selects_and_double_click_opens_a_card() {
    let mut f = fix();
    let h = hits();
    let d = MouseEventKind::Down(MouseButton::Left);
    f.layout.focus = Part::Details;
    f.mouse(d, 3, 3, &h).await;
    assert_eq!(f.app.ticket.as_deref(), Some("T-6"));
    assert_eq!(f.layout.focus, Part::Board);
    f.select("T-2");
    f.act(Action::DoubleClick(Hit::Ticket("T-2".into()))).await;
    assert!(matches!(f.ui.overlay, Some(Overlay::Answer(_))));
}

#[tokio::test]
async fn drag_card_to_lane_moves() {
    let mut f = fix();
    let h = hits();
    f.mouse(MouseEventKind::Down(MouseButton::Left), 3, 3, &h)
        .await;
    f.mouse(MouseEventKind::Drag(MouseButton::Left), 40, 5, &h)
        .await;
    f.mouse(MouseEventKind::Up(MouseButton::Left), 40, 5, &h)
        .await;
    settle(&mut f).await;
    assert_eq!(f.fake.calls(), ["set_status T-6 Done"]);
}

#[tokio::test]
async fn card_drag_shows_in_app_while_dragging() {
    let mut f = fix();
    let h = hits();
    f.mouse(MouseEventKind::Down(MouseButton::Left), 3, 3, &h)
        .await;
    assert_eq!(f.app.drag, None);
    f.mouse(MouseEventKind::Drag(MouseButton::Left), 40, 5, &h)
        .await;
    let d = f.app.drag.clone().unwrap();
    assert_eq!((d.id.as_str(), d.over), ("T-6", Some(5)));
    f.mouse(MouseEventKind::Up(MouseButton::Left), 40, 5, &h)
        .await;
    assert_eq!(f.app.drag, None);
    settle(&mut f).await;
    assert_eq!(f.fake.calls(), ["set_status T-6 Done"]);
}

/// A release the board never sees (an overlay opened mid-drag takes it) still ends the drag,
/// and the old press cannot move the card later.
#[tokio::test]
async fn a_release_the_board_does_not_see_ends_the_drag() {
    let mut f = fix();
    let h = hits();
    f.mouse(MouseEventKind::Down(MouseButton::Left), 3, 3, &h)
        .await;
    f.mouse(MouseEventKind::Drag(MouseButton::Left), 40, 5, &h)
        .await;
    f.ui.overlay = Some(Overlay::Keys);
    f.mouse(MouseEventKind::Up(MouseButton::Left), 40, 5, &h)
        .await;
    assert_eq!(f.app.drag, None);
    f.ui.overlay = None;
    f.mouse(MouseEventKind::Drag(MouseButton::Left), 40, 6, &h)
        .await;
    f.mouse(MouseEventKind::Up(MouseButton::Left), 40, 6, &h)
        .await;
    assert_eq!(f.app.drag, None);
    settle(&mut f).await;
    assert!(f.fake.calls().is_empty(), "{:?}", f.fake.calls());
}

#[tokio::test]
async fn esc_cancels_a_card_drag() {
    let mut f = fix();
    let h = hits();
    f.mouse(MouseEventKind::Down(MouseButton::Left), 3, 3, &h)
        .await;
    f.mouse(MouseEventKind::Drag(MouseButton::Left), 40, 5, &h)
        .await;
    f.key(KeyCode::Esc).await;
    assert_eq!(f.app.drag, None);
    f.mouse(MouseEventKind::Up(MouseButton::Left), 40, 5, &h)
        .await;
    settle(&mut f).await;
    assert!(f.fake.calls().is_empty(), "{:?}", f.fake.calls());
    assert_eq!(f.status("T-6"), Status::Backlog);
}

#[tokio::test]
async fn other_clicks_select_and_focus() {
    let mut f = fix();
    f.act(Action::Click(Hit::Project(
        crate::computers::this_computer().into(),
        "other".into(),
    )))
    .await;
    assert_eq!(f.app.project.as_deref(), Some("other"));
    assert_eq!(f.layout.focus, Part::Left);
    f.act(Action::Click(Hit::Agent("T-1".into(), AgentKey::Main)))
        .await;
    assert_eq!(
        (f.app.ticket.as_deref(), f.app.followed.as_deref()),
        (Some("T-1"), Some("T-1"))
    );
    f.app.in_session = true;
    f.act(Action::Click(Hit::AgentRow("T-5".into()))).await;
    assert_eq!(f.app.agent_sel, None, "no kept session: not listed");
    assert_eq!(f.app.ticket.as_deref(), Some("T-5"));
    assert!(!f.app.in_session);
    assert_eq!(f.layout.focus, Part::Live);
    f.app.project = Some("proj".into());
    f.act(Action::Click(Hit::Lane(4))).await;
    assert_eq!(f.app.ticket.as_deref(), Some("T-6"));
    f.act(Action::Click(Hit::Part(Part::Left))).await;
    assert_eq!(f.layout.focus, Part::Left);
}

#[tokio::test]
async fn wheel_over_the_board_steps_the_selection() {
    let mut f = fix();
    f.select("T-6");
    f.act(Action::Scroll(Part::Board, 1)).await;
    assert_eq!(f.app.ticket.as_deref(), Some("T-7"));
    f.act(Action::Scroll(Part::Board, -1)).await;
    assert_eq!(f.app.ticket.as_deref(), Some("T-6"));
    f.act(Action::Scroll(Part::Live, 1)).await; // nothing to scroll there yet
}

#[tokio::test]
async fn mouse_is_ignored_while_an_overlay_is_open() {
    let mut f = fix();
    f.key(KeyCode::Char('?')).await;
    let h = hits();
    f.mouse(MouseEventKind::Down(MouseButton::Left), 56, 0, &h)
        .await;
    assert!(f.layout.visible(Part::Board));
}

// ---- final review fixes

#[tokio::test]
async fn queue_refused_with_a_login_or_missing_error_flashes_and_opens_no_form() {
    for status in [401, 404, 500] {
        let mut f = fix();
        f.select("T-6");
        f.fake.fail_with(Some(status), "nope");
        f.act(Action::Queue).await;
        settle(&mut f).await;
        assert!(f.ui.overlay.is_none(), "status {status}");
        assert_eq!(f.flash().as_deref(), Some("nope"));
    }
    for status in [400, 409, 422] {
        let mut f = fix();
        f.select("T-6");
        f.fake.fail_with(Some(status), "fix the ticket");
        f.act(Action::Queue).await;
        settle(&mut f).await;
        assert!(
            matches!(f.ui.overlay, Some(Overlay::Ticket(_))),
            "status {status}"
        );
    }
}

#[tokio::test]
async fn project_form_submit_does_not_wait_for_the_server() {
    let mut f = fix();
    f.layout.focus = Part::Left;
    f.key(KeyCode::Char('N')).await;
    f.type_str("app").await;
    f.key(KeyCode::Tab).await;
    f.key(KeyCode::Right).await;
    f.key(KeyCode::Enter).await;
    // closed at once, flash shown, nothing sent yet: the loop starts the job
    assert!(f.ui.overlay.is_none());
    assert_eq!(f.flash().as_deref(), Some("creating project..."));
    assert!(f.fake.calls().is_empty());
    // the contexts question of the form, and the project
    assert_eq!(f.ui.jobs.len(), 2);
    f.run_jobs().await;
    assert_eq!(f.flash().as_deref(), Some("project app added"));
}

fn one_context_server(f: &Fix) {
    *f.fake.contexts.borrow_mut() = json!({
        "contexts": ["personal"], "available": ["work"],
        "config_path": "/h/config.toml",
        "default_template": "https://github.com/me/{project}.git",
    });
}

#[tokio::test]
async fn the_form_asks_for_a_url_when_the_context_is_not_in_the_config_and_adds_it() {
    let mut f = fix();
    one_context_server(&f);
    f.layout.focus = Part::Left;
    f.key(KeyCode::Char('N')).await;
    f.run_jobs().await;
    f.type_str("app").await;
    f.key(KeyCode::Tab).await;
    f.key(KeyCode::Right).await; // personal: configured, nothing more is asked
    match &f.ui.overlay {
        Some(Overlay::Project(p)) => assert!(!p.needs_template()),
        _ => panic!("form"),
    }
    f.key(KeyCode::Right).await; // work: not configured
    match &f.ui.overlay {
        Some(Overlay::Project(p)) => {
            assert!(p.needs_template());
            assert_eq!(p.template, "https://github.com/me/{project}.git");
        }
        _ => panic!("form"),
    }
    f.key(KeyCode::Tab).await; // the clone url
    f.key(KeyCode::Enter).await;
    f.run_jobs().await;
    let calls = f.fake.calls();
    assert_eq!(
        calls[0],
        "add_context work https://github.com/me/{project}.git"
    );
    assert!(calls[1].starts_with("create_project "), "{calls:?}");
}

#[tokio::test]
async fn a_failed_context_write_reopens_the_form_and_creates_nothing() {
    let mut f = fix();
    one_context_server(&f);
    f.layout.focus = Part::Left;
    f.key(KeyCode::Char('N')).await;
    f.run_jobs().await;
    f.type_str("app").await;
    f.key(KeyCode::Tab).await;
    f.key(KeyCode::Right).await;
    f.key(KeyCode::Right).await;
    f.fake.fail_with(Some(400), "repo_url_template is empty");
    f.key(KeyCode::Enter).await;
    f.run_jobs().await;
    assert_eq!(f.fake.calls().len(), 1);
    match &f.ui.overlay {
        Some(Overlay::Project(p)) => {
            assert_eq!(p.error.as_deref(), Some("repo_url_template is empty"))
        }
        _ => panic!("form reopened"),
    }
}

#[tokio::test]
async fn a_url_with_the_owner_placeholder_is_refused_before_anything_is_sent() {
    let mut f = fix();
    *f.fake.contexts.borrow_mut() = json!({
        "contexts": ["personal"], "config_path": "/h/config.toml",
        "default_template": "https://github.com/<owner>/{project}.git",
    });
    f.layout.focus = Part::Left;
    f.key(KeyCode::Char('N')).await;
    f.run_jobs().await;
    f.type_str("app").await;
    f.key(KeyCode::Tab).await;
    f.key(KeyCode::Right).await;
    f.key(KeyCode::Right).await;
    f.key(KeyCode::Enter).await;
    assert!(f.fake.calls().is_empty() && f.ui.jobs.is_empty());
    match &f.ui.overlay {
        Some(Overlay::Project(p)) => assert!(p.error.as_deref().unwrap().contains("<owner>")),
        _ => panic!("form stays"),
    }
}

#[tokio::test]
async fn a_failed_project_job_reopens_the_form_with_the_reason() {
    let mut f = fix();
    f.layout.focus = Part::Left;
    f.key(KeyCode::Char('N')).await;
    f.type_str("app").await;
    f.key(KeyCode::Tab).await;
    f.key(KeyCode::Right).await;
    f.key(KeyCode::Enter).await;
    f.fake.fail_with(Some(500), "gh failed");
    f.run_jobs().await;
    match &f.ui.overlay {
        Some(Overlay::Project(p)) => {
            assert_eq!(p.error.as_deref(), Some("gh failed"));
            assert_eq!(p.name, "app");
        }
        _ => panic!("expected the project form"),
    }
}

#[tokio::test]
async fn tmux_actions_flash_at_once_and_queue_a_job() {
    let mut f = fix();
    f.select("T-1");
    f.key(KeyCode::Char('t')).await;
    assert_eq!(f.flash().as_deref(), Some("opening shell..."));
    assert!(f.tmux.calls.borrow().is_empty());
    assert!(matches!(f.ui.jobs[..], [Job::Shell { .. }]));
    f.ui.jobs.clear();
    f.app.followed = Some("T-1".into());
    f.app.runner = Some(json!({"tickets": [], "chat": {
        "T-1": {"session": true, "session_id": "s-1", "queued": [], "start": null}}}));
    // q keeps working while a job runs
    f.key(KeyCode::Char('q')).await;
    assert!(f.ui.quit);
}

#[tokio::test]
async fn search_filters_cards_by_title_or_id_and_esc_clears_it() {
    let mut f = fix();
    f.key(KeyCode::Char('/')).await;
    f.type_str("TITLE t-6").await;
    f.key(KeyCode::Enter).await;
    let ids: Vec<String> = f
        .app
        .lanes("proj")
        .iter()
        .flatten()
        .map(|t| t.id.clone())
        .collect();
    assert_eq!(ids, ["T-6"]);
    // by id too
    f.app.search = Some("t-8".into());
    assert_eq!(f.app.lanes("proj").iter().flatten().count(), 1);
    f.key(KeyCode::Char('/')).await;
    f.key(KeyCode::Esc).await;
    assert_eq!(f.app.search, None);
    assert!(f.app.lanes("proj").iter().flatten().count() > 3);
}

#[tokio::test]
async fn the_search_box_ignores_private_use_characters() {
    let mut f = fix();
    f.key(KeyCode::Char('/')).await;
    f.key(KeyCode::Char('\u{e135}')).await;
    f.type_str("a").await;
    f.key(KeyCode::Enter).await;
    assert_eq!(f.app.search.as_deref(), Some("a"));
}

#[test]
fn nothing_selected_at_start_picks_the_first_project_and_follows_its_working_ticket() {
    let mut f = fix();
    f.app.project = None;
    initial_selection(&mut f.app);
    assert_eq!(f.app.project.as_deref(), Some("proj"));
    assert_eq!(f.app.followed.as_deref(), Some("T-1"));
    // once something is chosen it is left alone
    f.app.project = Some("other".into());
    f.app.followed = None;
    initial_selection(&mut f.app);
    assert_eq!(f.app.followed, None);
}

#[test]
fn a_ticket_that_starts_working_later_is_followed() {
    let mut f = fix();
    // the app opened with nothing working: nothing followed
    f.app.project = Some("proj".into());
    f.app.followed = None;
    crate::tui::actions::follow_working(&mut f.app);
    assert_eq!(f.app.followed.as_deref(), Some("T-1"));
    // the followed ticket finished (in review): the working one takes its place
    f.app.followed = Some("T-5".into());
    crate::tui::actions::follow_working(&mut f.app);
    assert_eq!(f.app.followed.as_deref(), Some("T-1"));
    // an active followed ticket (one that asks) is kept
    f.app.followed = Some("T-2".into());
    crate::tui::actions::follow_working(&mut f.app);
    assert_eq!(f.app.followed.as_deref(), Some("T-2"));
    // nothing working: a finished followed ticket stays, to be read
    for t in &mut f.app.tickets {
        if t.id == "T-1" {
            t.status = Status::InReview;
        }
    }
    f.app.followed = Some("T-5".into());
    crate::tui::actions::follow_working(&mut f.app);
    assert_eq!(f.app.followed.as_deref(), Some("T-5"));
}

#[tokio::test]
async fn colon_q_enter_sets_quit() {
    let mut f = fix();
    f.type_str(":q").await;
    assert!(!f.ui.quit);
    f.key(KeyCode::Enter).await;
    assert!(f.ui.quit);
}

#[tokio::test]
async fn colon_x_enter_quits() {
    let mut f = fix();
    f.type_str(":x").await;
    f.key(KeyCode::Enter).await;
    assert!(f.ui.quit);
}

#[tokio::test]
async fn the_search_overlay_inserts_at_the_cursor() {
    let mut f = fix();
    f.ui.overlay = Some(Overlay::Search(Default::default()));
    f.type_str("ac").await;
    f.key(KeyCode::Left).await;
    f.type_str("b").await;
    assert!(matches!(&f.ui.overlay, Some(Overlay::Search(s)) if s == "abc"));
    f.key(KeyCode::Enter).await;
    assert_eq!(f.app.search.as_deref(), Some("abc"));
}

#[tokio::test]
async fn a_paste_in_a_one_line_field_goes_in_at_the_cursor_with_no_enter() {
    let mut f = fix();
    f.ui.overlay = Some(Overlay::Search(Default::default()));
    f.type_str("ad").await;
    f.key(KeyCode::Left).await;
    f.paste("b\nc").await;
    assert!(matches!(&f.ui.overlay, Some(Overlay::Search(s)) if s == "ab cd"));
}

#[tokio::test]
async fn colon_in_the_search_overlay_is_text() {
    let mut f = fix();
    f.ui.overlay = Some(Overlay::Search(Default::default()));
    f.type_str(":q").await;
    assert!(matches!(&f.ui.overlay, Some(Overlay::Search(s)) if s == ":q"));
}

#[tokio::test]
async fn capital_q_queues_only_on_the_board() {
    let mut f = fix();
    f.select("T-6");
    for part in [Part::Left, Part::Details, Part::Live] {
        f.layout.focus = part;
        f.key(KeyCode::Char('Q')).await;
    }
    settle(&mut f).await;
    assert!(f.fake.calls().is_empty(), "{:?}", f.fake.calls());
    f.layout.focus = Part::Board;
    f.key(KeyCode::Char('Q')).await;
    settle(&mut f).await;
    assert_eq!(f.fake.calls(), ["queue T-6"]);
    assert!(!f.ui.quit);
}

#[tokio::test]
async fn capital_q_without_a_selected_ticket_queues_nothing() {
    let mut f = fix();
    f.app.ticket = None;
    f.key(KeyCode::Char('Q')).await;
    settle(&mut f).await;
    assert!(f.fake.calls().is_empty(), "{:?}", f.fake.calls());
    assert!(!f.ui.quit);
}

#[tokio::test]
async fn q_quits() {
    let mut f = fix();
    f.select("T-6");
    f.key(KeyCode::Char('q')).await;
    assert!(f.ui.quit);
    settle(&mut f).await;
    assert!(f.fake.calls().is_empty());
}

// ---- start the server

#[tokio::test]
async fn capital_s_queues_a_start_server_job_for_the_board_computer() {
    let mut f = fix();
    f.app.computer = "mini".into();
    f.key(KeyCode::Char('S')).await;
    assert_eq!(
        f.ui.jobs,
        [Job::StartServer {
            computer: "mini".into()
        }]
    );
    assert!(f.app.starting);
    assert_eq!(f.app.flash_text(f.now), Some("starting server..."));
    // a second S while it starts does nothing
    f.key(KeyCode::Char('S')).await;
    assert_eq!(f.ui.jobs.len(), 1);
}

#[tokio::test]
async fn lowercase_s_does_nothing_outside_the_panel() {
    let mut f = fix();
    f.key(KeyCode::Char('s')).await;
    assert!(f.ui.jobs.is_empty());
    assert!(!f.app.starting);
    assert!(f.app.flash.is_none());
}

#[tokio::test]
async fn start_server_in_the_jump_box_does_the_same() {
    let mut f = fix();
    f.app.computer = "mini".into();
    // the command is listed while the board's server is off
    f.app.off = true;
    f.app.overview = vec![crate::computers::overview::Summary {
        state: crate::computers::overview::LinkState::NotRunning,
        ..crate::computers::overview::Summary::idle("mini")
    }];
    f.key(KeyCode::Char(':')).await;
    f.type_str("start server").await;
    f.key(KeyCode::Enter).await;
    assert_eq!(
        f.ui.jobs,
        [Job::StartServer {
            computer: "mini".into()
        }]
    );
    assert!(f.app.starting);
    assert_eq!(f.app.flash_text(f.now), Some("starting server..."));
}

#[test]
fn done_server_ok_triggers_a_reload_and_clears_starting() {
    let mut f = fix();
    f.app.starting = true;
    f.app.needs_reload = false;
    finish(
        &mut f.app,
        &mut f.ui,
        DoneKind::Server,
        Ok("started".into()),
        f.now,
    );
    assert!(f.app.needs_reload);
    assert!(!f.app.starting);
    assert_eq!(f.app.flash_text(f.now), Some("server started"));
}

#[test]
fn done_server_err_flashes_the_reason() {
    let mut f = fix();
    f.app.starting = true;
    finish(
        &mut f.app,
        &mut f.ui,
        DoneKind::Server,
        Err("port 7878 is in use".into()),
        f.now,
    );
    assert!(!f.app.starting);
    assert!(!f.app.needs_reload);
    assert_eq!(f.app.flash_text(f.now), Some("port 7878 is in use"));
}

#[test]
fn a_server_reason_is_stripped_of_control_characters() {
    let mut f = fix();
    finish(
        &mut f.app,
        &mut f.ui,
        DoneKind::Server,
        Err("bad\u{1b}[31m thing\n".into()),
        f.now,
    );
    assert_eq!(f.app.flash_text(f.now), Some("bad[31m thing"));
}

// ---- the MCP panel

use crate::computers::Computer;
use crate::tui::mcp_panel::{BlockState, McpWhat};

fn two_computers() -> Vec<Computer> {
    vec![
        Computer::this_mac(),
        Computer {
            name: "mini".into(),
            ssh: Some("me@mini".into()),
            millhouse: "millhouse".into(),
            osh: "osh".into(),
            claude: "claude".into(),
        },
    ]
}

fn mcp_fix() -> Fix {
    let mut f = fix();
    f.ui.computers = two_computers();
    f
}

/// Open the panel and let every first status read come back.
async fn open_idle(f: &mut Fix) {
    f.key(KeyCode::Char('M')).await;
    f.ui.jobs.clear();
    for n in [crate::computers::this_computer(), "mini"] {
        apply_mcp(
            &mut f.ui,
            Msg::McpStatus {
                computer: n.into(),
                state: BlockState::NoServer,
                calls: None,
            },
            f.now,
        );
    }
}

fn panel(f: &Fix) -> &McpPanel {
    match &f.ui.overlay {
        Some(Overlay::Mcp(p)) => p,
        _ => panic!("the panel is not open"),
    }
}

fn mcp_job(c: &str, what: McpWhat) -> Job {
    Job::Mcp {
        computer: c.into(),
        what,
    }
}

#[tokio::test]
async fn m_opens_the_panel_and_esc_closes_it() {
    let mut f = mcp_fix();
    f.key(KeyCode::Char('M')).await;
    assert_eq!(panel(&f).blocks.len(), 2);
    assert_eq!(panel(&f).blocks[0].name, crate::computers::this_computer());
    // opening reads every status at once
    assert_eq!(
        f.ui.jobs,
        [
            mcp_job(crate::computers::this_computer(), McpWhat::Status),
            mcp_job("mini", McpWhat::Status)
        ]
    );
    f.key(KeyCode::Esc).await;
    assert!(f.ui.overlay.is_none());
}

#[tokio::test]
async fn the_panel_lists_the_board_computer_first() {
    let mut f = mcp_fix();
    f.app.computer = "mini".into();
    f.key(KeyCode::Char('M')).await;
    assert_eq!(panel(&f).blocks[0].name, "mini");
}

#[tokio::test]
async fn keys_in_the_panel_do_not_reach_the_board_and_s_acts_on_the_block() {
    let mut f = mcp_fix();
    open_idle(&mut f).await;
    f.key(KeyCode::Char('j')).await;
    f.key(KeyCode::Char('S')).await;
    assert_eq!(f.ui.jobs, [mcp_job("mini", McpWhat::StartServer)]);
    assert!(!f.app.starting);
    f.key(KeyCode::Char('N')).await;
    assert!(matches!(f.ui.overlay, Some(Overlay::Mcp(_))));
}

#[tokio::test]
async fn mcp_in_the_jump_box_opens_it() {
    let mut f = mcp_fix();
    f.key(KeyCode::Char(':')).await;
    f.type_str("mcp").await;
    f.key(KeyCode::Enter).await;
    assert!(matches!(f.ui.overlay, Some(Overlay::Mcp(_))));
    assert_eq!(f.ui.jobs.len(), 2);
}

#[tokio::test]
async fn clicking_a_key_label_runs_that_key() {
    let mut f = mcp_fix();
    open_idle(&mut f).await;
    let mut h = HitMap::default();
    h.push(Rect::new(10, 5, 10, 1), Hit::McpKey(1, 'r'));
    f.mouse(MouseEventKind::Down(MouseButton::Left), 12, 5, &h)
        .await;
    assert_eq!(f.ui.jobs, [mcp_job("mini", McpWhat::Register)]);
    assert_eq!(panel(&f).sel, 1);
}

#[tokio::test]
async fn clicking_a_block_selects_it() {
    let mut f = mcp_fix();
    f.key(KeyCode::Char('M')).await;
    let mut h = HitMap::default();
    h.push(Rect::new(0, 8, 40, 3), Hit::McpBlock(1));
    f.mouse(MouseEventKind::Down(MouseButton::Left), 3, 9, &h)
        .await;
    assert_eq!(panel(&f).sel, 1);
}

#[tokio::test]
async fn a_mouse_click_outside_the_panel_hits_does_nothing_to_the_board() {
    let mut f = mcp_fix();
    f.key(KeyCode::Char('M')).await;
    let before = f.layout.focus;
    f.mouse(MouseEventKind::Down(MouseButton::Left), 3, 9, &hits())
        .await;
    assert_eq!(f.layout.focus, before);
}

#[tokio::test]
async fn a_finished_action_flashes_cleaned_text_and_asks_for_the_status() {
    let mut f = mcp_fix();
    open_idle(&mut f).await;
    f.key(KeyCode::Char('r')).await;
    assert_eq!(
        f.ui.jobs,
        [mcp_job(
            crate::computers::this_computer(),
            McpWhat::Register
        )]
    );
    f.ui.jobs.clear();
    finish(
        &mut f.app,
        &mut f.ui,
        DoneKind::Mcp,
        crate::tui::mcp_panel::done_text(
            crate::computers::this_computer(),
            Err("bad\u{1b}[31m news\n".into()),
        ),
        f.now,
    );
    assert_eq!(
        f.flash().as_deref(),
        Some(format!("{}: bad[31m news", crate::computers::this_computer()).as_str())
    );
    assert_eq!(
        f.ui.jobs,
        [mcp_job(crate::computers::this_computer(), McpWhat::Status)]
    );
}

#[tokio::test]
async fn status_arrives_in_the_panel_and_the_tick_refreshes_every_5_seconds() {
    let mut f = mcp_fix();
    f.key(KeyCode::Char('M')).await;
    f.ui.jobs.clear();
    for n in [crate::computers::this_computer(), "mini"] {
        apply_mcp(
            &mut f.ui,
            Msg::McpStatus {
                computer: n.into(),
                state: BlockState::NoServer,
                calls: None,
            },
            f.now,
        );
    }
    assert_eq!(panel(&f).blocks[1].state, BlockState::NoServer);
    mcp_tick(&mut f.ui, f.now + Duration::from_secs(4));
    assert!(f.ui.jobs.is_empty());
    mcp_tick(&mut f.ui, f.now + Duration::from_secs(5));
    assert_eq!(f.ui.jobs.len(), 2);
    // no panel, no jobs
    f.ui.overlay = None;
    f.ui.jobs.clear();
    mcp_tick(&mut f.ui, f.now + Duration::from_secs(60));
    assert!(f.ui.jobs.is_empty());
}

#[tokio::test]
async fn reopening_the_panel_while_a_command_runs_starts_nothing_on_that_computer() {
    let mut f = mcp_fix();
    open_idle(&mut f).await;
    f.key(KeyCode::Char('r')).await;
    assert_eq!(
        f.ui.jobs,
        [mcp_job(
            crate::computers::this_computer(),
            McpWhat::Register
        )]
    );
    f.ui.jobs.clear();
    f.key(KeyCode::Esc).await;
    f.key(KeyCode::Char('M')).await;
    // only the other computer is read; keys on the busy one do nothing
    assert_eq!(f.ui.jobs, [mcp_job("mini", McpWhat::Status)]);
    f.ui.jobs.clear();
    assert!(panel(&f).blocks[0].busy);
    f.key(KeyCode::Char('r')).await;
    f.key(KeyCode::Char('x')).await;
    assert!(f.ui.jobs.is_empty());
    assert_eq!(panel(&f).confirm, None);
}

#[tokio::test]
async fn a_result_after_the_panel_closed_clears_the_running_state() {
    let mut f = mcp_fix();
    open_idle(&mut f).await;
    f.key(KeyCode::Char('r')).await;
    f.key(KeyCode::Esc).await;
    assert!(f.ui.mcp_running.contains(crate::computers::this_computer()));
    finish(
        &mut f.app,
        &mut f.ui,
        DoneKind::Mcp,
        crate::tui::mcp_panel::done_text(
            crate::computers::this_computer(),
            Ok("registered".into()),
        ),
        f.now,
    );
    assert!(f.ui.mcp_running.is_empty());
    assert!(
        f.ui.jobs
            .iter()
            .all(|j| *j == mcp_job(crate::computers::this_computer(), McpWhat::Register))
    );
    f.ui.jobs.clear();
    f.key(KeyCode::Char('M')).await;
    assert_eq!(f.ui.jobs.len(), 2);
}

#[tokio::test]
async fn a_status_after_the_panel_closed_clears_the_running_state() {
    let mut f = mcp_fix();
    f.key(KeyCode::Char('M')).await;
    f.key(KeyCode::Esc).await;
    assert_eq!(f.ui.mcp_running.len(), 2);
    apply_mcp(
        &mut f.ui,
        Msg::McpStatus {
            computer: "mini".into(),
            state: BlockState::NoServer,
            calls: None,
        },
        f.now,
    );
    assert_eq!(f.ui.mcp_running.len(), 1);
}

#[tokio::test]
async fn the_tick_does_not_eat_a_pending_answer() {
    let mut f = mcp_fix();
    open_idle(&mut f).await;
    f.key(KeyCode::Char('x')).await;
    mcp_tick(&mut f.ui, f.now + Duration::from_secs(60));
    assert!(f.ui.jobs.is_empty());
    f.key(KeyCode::Char('y')).await;
    assert_eq!(
        f.ui.jobs,
        [mcp_job(crate::computers::this_computer(), McpWhat::Remove)]
    );
}

#[tokio::test]
async fn enter_on_a_zoomed_board_zooms_the_details() {
    let mut f = fix();
    f.layout.focus = Part::Board;
    f.layout.zoom_toggle();
    f.select("T-5");
    f.act(Action::Open).await;
    assert_eq!(f.layout.zoom, Some(Part::Details));
    assert_eq!(f.layout.focus, Part::Details);
}

#[tokio::test]
async fn enter_on_a_zoomed_board_with_a_working_card_zooms_the_live_part() {
    let mut f = fix();
    f.layout.focus = Part::Board;
    f.layout.zoom_toggle();
    f.select("T-1");
    f.act(Action::Open).await;
    assert_eq!(f.layout.zoom, Some(Part::Live));
    assert_eq!(f.layout.focus, Part::Live);
}

#[tokio::test]
async fn enter_with_the_details_hidden_shows_them() {
    let mut f = fix();
    f.layout.toggle(Part::Details);
    f.layout.focus = Part::Board;
    f.select("T-5");
    f.act(Action::Open).await;
    assert!(f.layout.visible(Part::Details));
    assert_eq!(f.layout.focus, Part::Details);
}

fn with_sessions(f: &mut Fix, ids: &[&str]) {
    let chat: serde_json::Map<String, serde_json::Value> = ids
        .iter()
        .map(|id| (id.to_string(), json!({"session_id": format!("s-{id}")})))
        .collect();
    f.app.runner = Some(json!({"tickets": [], "chat": chat}));
}

#[tokio::test]
async fn j_k_in_the_agents_view_move_the_agent_and_the_board_together() {
    let mut f = fix();
    with_sessions(&mut f, &["T-1", "T-2", "T-5"]);
    f.layout.focus = Part::Live;
    f.key(KeyCode::Char('j')).await;
    assert_eq!(f.app.agent_sel.as_deref(), Some("T-2"));
    f.key(KeyCode::Char('j')).await;
    assert_eq!(f.app.agent_sel.as_deref(), Some("T-1"));
    assert_eq!(f.app.ticket.as_deref(), Some("T-1"));
    f.key(KeyCode::Char('k')).await;
    assert_eq!(f.app.agent_sel.as_deref(), Some("T-2"));
}

#[tokio::test]
async fn clicking_a_row_selects_it_and_the_wheel_scrolls_the_list() {
    let mut f = fix();
    with_sessions(&mut f, &["T-1", "T-2", "T-5"]);
    f.act(Action::Click(Hit::AgentRow("T-5".into()))).await;
    assert_eq!(f.app.agent_sel.as_deref(), Some("T-5"));
    assert_eq!(f.layout.focus, Part::Live);
    f.app.agents_height.set(2);
    f.act(Action::Scroll(Part::Live, 1)).await;
    assert_eq!(
        f.app.agents_scroll.get(),
        3,
        "three lines, bounded by the list"
    );
    f.act(Action::Scroll(Part::Live, -1)).await;
    assert_eq!(f.app.agents_scroll.get(), 0);
}

#[test]
fn the_selected_agent_gets_one_pane() {
    let mut f = fix();
    with_sessions(&mut f, &["T-1"]);
    f.app.agent_sel = Some("T-1".into());
    f.app.pane_size.set((100, 30));
    let now = f.now;
    let got = sync_panes(&mut f.app, now);
    assert_eq!(got.len(), 1);
    assert_eq!((got[0].0.as_str(), got[0].2), ("T-1", (100, 30)));
    assert_eq!(got[0].1, f.app.panes["T-1"].conn());
    assert_eq!(f.app.panes.len(), 1);
    // already there: nothing to connect again, but it follows the size
    f.app.pane_size.set((90, 20));
    assert!(sync_panes(&mut f.app, now).is_empty());
    assert_eq!(f.app.panes["T-1"].parser.screen().size(), (20, 90));
    // nothing selected: nothing connects
    let mut g = fix();
    with_sessions(&mut g, &["T-1"]);
    assert!(sync_panes(&mut g.app, now).is_empty());
    assert!(g.app.panes.is_empty());
}

#[test]
fn lost_pane_is_connected_again_after_its_wait() {
    let mut f = fix();
    with_sessions(&mut f, &["T-1"]);
    f.app.agent_sel = Some("T-1".into());
    let now = f.now;
    sync_panes(&mut f.app, now);
    f.app
        .panes
        .get_mut("T-1")
        .unwrap()
        .apply_at(crate::tui::pane::PaneEv::Lost("x".into()), now);
    assert!(sync_panes(&mut f.app, now).is_empty());
    assert_eq!(
        sync_panes(&mut f.app, now + Duration::from_secs(1)).len(),
        1
    );
    assert_eq!(f.app.panes["T-1"].state, PaneState::Connecting);
}

#[test]
fn panes_are_never_evicted_while_listed() {
    let mut f = fix();
    let mut all = f.app.tickets.clone();
    for i in 11..14 {
        all.push(ticket(&format!("T-{i}"), "extra", Status::Working));
    }
    f.app.set_tickets(all);
    let ids = ["T-1", "T-2", "T-5", "T-11", "T-12", "T-13"];
    with_sessions(&mut f, &ids);
    for (i, id) in ids.iter().enumerate() {
        f.app.agent_sel = Some((*id).into());
        let now = f.now + Duration::from_secs(i as u64);
        assert_eq!(sync_panes(&mut f.app, now).len(), 1);
    }
    assert_eq!(f.app.panes.len(), 6);
}

#[test]
fn pane_closes_when_its_ticket_leaves_the_list() {
    let mut f = fix();
    with_sessions(&mut f, &["T-1", "T-2"]);
    let now = f.now;
    f.app.agent_sel = Some("T-1".into());
    sync_panes(&mut f.app, now);
    f.app.agent_sel = Some("T-2".into());
    sync_panes(&mut f.app, now);
    assert_eq!(f.app.panes.len(), 2);
    // T-1 is blocked now: no longer listed
    f.app
        .tickets
        .iter_mut()
        .find(|t| t.id == "T-1")
        .unwrap()
        .status = Status::Blocked;
    sync_panes(&mut f.app, now);
    assert!(!f.app.panes.contains_key("T-1"));
    assert!(f.app.panes.contains_key("T-2"));
}

#[test]
fn done_ticket_pane_is_closed() {
    let mut f = fix();
    with_sessions(&mut f, &["T-1", "T-8"]);
    f.app.agent_sel = Some("T-1".into());
    let now = f.now;
    sync_panes(&mut f.app, now);
    f.app.panes.insert("T-8".into(), Pane::new((80, 24)));
    f.app.agent_sel = Some("T-8".into());
    assert!(sync_panes(&mut f.app, now).is_empty());
    assert!(!f.app.panes.contains_key("T-8"));
    assert!(f.app.panes.contains_key("T-1"));
}

#[test]
fn no_pane_without_a_kept_session() {
    let mut f = fix();
    with_sessions(&mut f, &["T-2"]);
    f.app.agent_sel = Some("T-1".into());
    let now = f.now;
    assert!(sync_panes(&mut f.app, now).is_empty());
    assert!(f.app.panes.is_empty());
}

#[test]
fn a_huge_pane_connects_at_the_server_bounds() {
    let mut f = fix();
    with_sessions(&mut f, &["T-1"]);
    f.app.agent_sel = Some("T-1".into());
    f.app.pane_size.set((600, 250));
    let now = f.now;
    let got = sync_panes(&mut f.app, now);
    assert_eq!(got[0].2, (500, 200));
    assert_eq!(f.app.panes["T-1"].parser.screen().size(), (200, 500));
}

#[test]
fn stale_connection_events_are_ignored() {
    use crate::tui::pane::PaneEv;
    let mut f = fix();
    with_sessions(&mut f, &["T-1"]);
    f.app.agent_sel = Some("T-1".into());
    let now = f.now;
    let old = sync_panes(&mut f.app, now)[0].1;
    f.app
        .panes
        .get_mut("T-1")
        .unwrap()
        .apply_at(PaneEv::Lost("x".into()), now);
    let new = sync_panes(&mut f.app, now + Duration::from_secs(1))[0].1;
    assert_ne!(old, new);
    for ev in [
        PaneEv::Connected,
        PaneEv::Output(b"stale".to_vec()),
        PaneEv::Exit(None),
        PaneEv::Lost("old".into()),
    ] {
        f.app.apply(Msg::Pane {
            ticket: "T-1".into(),
            conn: old,
            ev,
        });
    }
    let p = &f.app.panes["T-1"];
    assert_eq!(p.state, PaneState::Connecting);
    assert!(!p.parser.screen().contents().contains("stale"));
    f.app.apply(Msg::Pane {
        ticket: "T-1".into(),
        conn: new,
        ev: PaneEv::Output(b"fresh".to_vec()),
    });
    assert!(
        f.app.panes["T-1"]
            .parser
            .screen()
            .contents()
            .contains("fresh")
    );
}

#[tokio::test]
async fn a_dead_pane_keeps_the_session_and_enter_reopens() {
    use crate::tui::pane::PaneEv;
    let mut f = fix();
    let _rx = live_pane(&mut f, "T-1", b"");
    f.app.runner = Some(json!({"tickets": [], "chat": {"T-1": {"session_id": "s-1"}}}));
    f.app.in_session = true;
    let now = f.now;
    f.app
        .panes
        .get_mut("T-1")
        .unwrap()
        .apply_at(PaneEv::Exit(Some(0)), now);
    sync_panes(&mut f.app, now);
    assert!(f.app.in_session, "an ended pane does not leave the session");
    f.key(KeyCode::Char('p')).await;
    settle(&mut f).await;
    assert!(f.fake.calls().is_empty(), "{:?}", f.fake.calls());
    f.key(KeyCode::Enter).await;
    assert!(f.app.in_session);
    assert!(
        f.app.panes.is_empty(),
        "enter reopened: the pane is gone for a fresh one"
    );
    // the fresh pane is connecting: keys stay paused, ctrl-] leaves
    assert_eq!(sync_panes(&mut f.app, now).len(), 1);
    f.key(KeyCode::Char('q')).await;
    settle(&mut f).await;
    assert!(f.fake.calls().is_empty() && f.app.in_session);
    f.key_mod(KeyCode::Char(']'), KeyModifiers::CONTROL).await;
    assert!(!f.app.in_session);
    // followed ticket without a pane: still in the session, keys paused
    f.app.in_session = true;
    f.app.followed = Some("T-2".into());
    sync_panes(&mut f.app, now);
    assert!(f.app.in_session && f.app.session_paused());
}

#[test]
fn a_followed_ticket_that_is_not_selected_gets_no_pane() {
    let mut f = fix();
    f.app.runner = Some(json!({"tickets": [], "chat": {"T-1": {"session_id": "s-1"}}}));
    f.app.agent_sel = None;
    f.app.followed = Some("T-1".into());
    let now = f.now;
    assert!(sync_panes(&mut f.app, now).is_empty() && f.app.panes.is_empty());
    f.app.agent_sel = Some("T-1".into());
    assert_eq!(sync_panes(&mut f.app, now).len(), 1);
}

/// In the session with T-1's pane lost (the websocket dropped).
fn lost_in_session() -> (Fix, tokio::sync::mpsc::Receiver<crate::tui::pane::Frame>) {
    use crate::tui::pane::PaneEv;
    let mut f = fix();
    with_sessions(&mut f, &["T-1"]);
    let rx = live_pane(&mut f, "T-1", b"\x1b[?2004h\x1b[?1000h");
    f.app.in_session = true;
    let now = f.now;
    f.app
        .panes
        .get_mut("T-1")
        .unwrap()
        .apply_at(PaneEv::Lost("x".into()), now);
    sync_panes(&mut f.app, now);
    (f, rx)
}

#[tokio::test]
async fn ctrl_c_after_the_pane_is_lost_does_not_quit() {
    let (mut f, mut rx) = lost_in_session();
    assert!(f.app.in_session);
    f.key_mod(KeyCode::Char('c'), KeyModifiers::CONTROL).await;
    assert!(!f.ui.quit && f.app.in_session);
    assert!(bytes(&mut rx).is_empty());
    f.key_mod(KeyCode::Char(']'), KeyModifiers::CONTROL).await;
    assert!(!f.app.in_session, "ctrl-] leaves");
}

#[tokio::test]
async fn p_after_the_pane_is_lost_does_not_hand_back() {
    let (mut f, mut rx) = lost_in_session();
    f.select("T-1");
    f.layout.focus = Part::Board;
    let before = f.app.find("T-1").unwrap().status;
    for c in ['p', 'H', 'L', 'q', 'a', 'N', 'e', 'Q'] {
        f.key(KeyCode::Char(c)).await;
    }
    f.key(KeyCode::Enter).await;
    assert!(f.fake.calls().is_empty(), "{:?}", f.fake.calls());
    assert!(f.ui.overlay.is_none() && !f.ui.quit && f.ui.jobs.is_empty());
    assert_eq!(f.app.find("T-1").unwrap().status, before);
    assert!(
        f.app.in_session && !f.app.panes.is_empty(),
        "enter only reopens an ended pane"
    );
    assert!(bytes(&mut rx).is_empty());
    // pastes and mouse events over the pane are dropped too
    f.paste("hi\n").await;
    f.app.pane_origin.set((10, 12));
    f.app.pane_size.set((40, 15));
    f.mouse(
        MouseEventKind::Down(MouseButton::Left),
        12,
        14,
        &pane_hits(),
    )
    .await;
    f.mouse(MouseEventKind::ScrollUp, 12, 14, &pane_hits())
        .await;
    assert!(bytes(&mut rx).is_empty());
    assert!(f.fake.calls().is_empty() && f.app.in_session);
}

#[tokio::test]
async fn paste_on_the_agents_view_is_one_paste_never_keys() {
    let mut f = fix();
    let mut rx = live_pane(&mut f, "T-1", b"\x1b[?2004h");
    f.paste("ix\n").await;
    assert_eq!(bytes(&mut rx), [b"\x1b[200~ix\n\x1b[201~".to_vec()]);
    assert!(f.app.in_session);
    // no live pane: dropped, nothing acts as a key
    let mut g = fix();
    g.app.agent_sel = Some("T-1".into());
    g.layout.focus = Part::Live;
    g.paste("ix\n").await;
    assert!(!g.app.in_session && g.flash().is_none());
}

// ---- the GitHub token dialog

/// `fix()` with T-3 blocked on the GitHub token and the project known to GitHub.
fn token_fix() -> Fix {
    let mut f = fix();
    f.app.set_projects(vec![
        json!({"name": "proj", "context": "work", "repo_url": "https://github.com/acme/widgets.git",
               "github_token": {"link": "https://github.com/settings/personal-access-tokens/new?x=1", "days_left": null}}),
        json!({"name": "other"}),
    ]);
    let mut tickets = f.app.tickets.clone();
    for t in &mut tickets {
        if t.id == "T-3" {
            t.blocked_kind = Some("github_token".into());
        }
    }
    f.app.set_tickets(tickets);
    f.select("T-3");
    f.app.followed = None;
    f.fake
        .stored
        .replace(json!({"queued": ["T-3"], "not_queued": []}));
    f
}

fn token_box(f: &Fix) -> &TokenBox {
    match &f.ui.overlay {
        Some(Overlay::Token(b)) => b,
        _ => panic!("no token box"),
    }
}

#[tokio::test]
async fn enter_posts_and_shows_success() {
    let mut f = token_fix();
    f.key(KeyCode::Char('t')).await;
    assert_eq!(token_box(&f).owner_repo, "acme/widgets");
    f.paste("tok-test\n").await;
    f.key(KeyCode::Enter).await;
    assert_eq!(token_box(&f).state, TokenState::Checking);
    assert!(token_box(&f).field.is_empty());
    assert!(format!("{:?}", f.ui.jobs).find("tok-test").is_none());
    f.run_jobs().await;
    assert_eq!(f.fake.calls(), vec!["store_github_token proj tok-test"]);
    assert!(f.ui.overlay.is_none());
    assert_eq!(
        f.app.flash.as_ref().map(|x| x.0.as_str()),
        Some("token stored · ticket queued")
    );
    assert!(f.app.needs_reload);
}

#[tokio::test]
async fn failure_keeps_the_box_with_the_reason_and_an_empty_field() {
    let mut f = token_fix();
    f.key(KeyCode::Char('t')).await;
    f.paste("tok-test").await;
    f.fake.fail_with(
        Some(400),
        "check: GitHub says the token is wrong or expired",
    );
    f.key(KeyCode::Enter).await;
    f.run_jobs().await;
    let b = token_box(&f);
    assert_eq!(
        b.state,
        TokenState::Failed("check: GitHub says the token is wrong or expired".into())
    );
    assert!(b.field.is_empty());
    // typing again clears the reason
    f.key(KeyCode::Char('g')).await;
    assert_eq!(token_box(&f).state, TokenState::Idle);
    // esc closes and drops the field
    f.key(KeyCode::Esc).await;
    assert!(f.ui.overlay.is_none());
}

#[tokio::test]
async fn c_copies_the_link_and_never_types_into_the_field() {
    let mut f = token_fix();
    f.key(KeyCode::Char('t')).await;
    let link = token_box(&f).link.clone();
    f.key(KeyCode::Char('c')).await;
    assert!(matches!(&f.ui.jobs[..], [Job::Copy { text }] if *text == link));
    assert!(f.app.flash.as_ref().unwrap().0.starts_with("copied"));
    assert!(token_box(&f).field.is_empty());
}

#[tokio::test]
async fn o_opens_the_link_and_never_types_into_the_field() {
    let mut f = token_fix();
    f.key(KeyCode::Char('t')).await;
    f.key(KeyCode::Char('o')).await;
    if opens_links() {
        assert!(
            matches!(&f.ui.jobs[..], [Job::OpenLink { url }] if url.starts_with("https://github.com/settings"))
        );
    } else {
        assert!(f.ui.jobs.is_empty());
        assert!(
            f.app
                .flash
                .as_ref()
                .unwrap()
                .0
                .starts_with("https://github.com/")
        );
    }
    assert!(
        token_box(&f).field.is_empty(),
        "o is not typed into the field"
    );
    f.ui.jobs.clear();
    f.key(KeyCode::Char('g')).await;
    assert!(token_box(&f).field.is_empty(), "typing is ignored");
    f.paste("tok-test").await;
    f.key(KeyCode::Char('o')).await;
    assert_eq!(
        token_box(&f).field.len(),
        8,
        "o after a paste opens the page, keeps the token"
    );
}

#[test]
fn auto_opens_once_and_not_in_session() {
    let mut f = token_fix();
    f.app.in_session = true;
    auto_open_token(&f.app, &mut f.ui);
    assert!(f.ui.overlay.is_none());
    f.app.in_session = false;
    auto_open_token(&f.app, &mut f.ui);
    assert_eq!(token_box(&f).project, "proj");
    // closed: it does not come back for the same ticket
    f.ui.overlay = None;
    auto_open_token(&f.app, &mut f.ui);
    assert!(f.ui.overlay.is_none());
    // a followed ticket counts too, but waits while a box is open
    f.ui.overlay = Some(Overlay::Keys);
    f.ui.token_seen.clear();
    auto_open_token(&f.app, &mut f.ui);
    assert!(matches!(f.ui.overlay, Some(Overlay::Keys)));
}

#[tokio::test]
async fn t_opens_the_box_on_a_token_ticket_and_the_shell_elsewhere() {
    let mut f = token_fix();
    f.key(KeyCode::Char('t')).await;
    assert!(matches!(f.ui.overlay, Some(Overlay::Token(_))));
    assert!(f.ui.jobs.is_empty());
    f.ui.overlay = None;
    f.select("T-1");
    f.key(KeyCode::Char('t')).await;
    assert!(f.ui.overlay.is_none());
    assert!(matches!(&f.ui.jobs[..], [Job::Shell { ticket, .. }] if ticket == "T-1"));
}

#[tokio::test]
async fn t_on_a_github_project_row_opens_the_box_and_a_plain_row_does_not() {
    let mut f = token_fix();
    f.app.set_projects(vec![
        json!({"name": "proj", "repo_url": "https://github.com/acme/widgets.git",
               "github_token": {"link": "https://github.com/settings/x", "days_left": 3}}),
        json!({"name": "other"}),
    ]);
    f.app.ticket = None;
    f.layout.focus = Part::Left;
    f.key(KeyCode::Char('t')).await;
    let b = token_box(&f);
    assert_eq!((b.project.as_str(), b.why), ("proj", TokenWhy::Expiring(3)));
    // a project that is not on GitHub keeps `t` as the shell (no ticket: a flash)
    f.ui.overlay = None;
    f.app.project = Some("other".into());
    f.key(KeyCode::Char('t')).await;
    assert!(f.ui.overlay.is_none() && f.ui.jobs.is_empty());
    assert_eq!(f.app.flash.as_ref().unwrap().0, "no ticket selected");
    // a GitHub project with a fresh token opens it too
    f.app.project = Some("proj".into());
    f.app.set_projects(vec![
        json!({"name": "proj", "repo_url": "https://github.com/acme/widgets.git",
               "github_token": {"link": "l", "days_left": 20}}),
    ]);
    f.key(KeyCode::Char('t')).await;
    assert_eq!(token_box(&f).why, TokenWhy::Fine { days_left: 20 });
    f.ui.overlay = None;
    // no token recorded: it is the missing case
    f.app.set_projects(vec![
        json!({"name": "proj", "repo_url": "https://github.com/acme/widgets.git",
               "github_token": {"link": "l", "days_left": null}}),
    ]);
    f.key(KeyCode::Char('t')).await;
    assert_eq!(token_box(&f).why, TokenWhy::Missing);
}

#[tokio::test]
async fn the_jump_command_opens_the_project_box_whatever_is_selected() {
    let mut f = token_fix();
    f.app.set_projects(vec![
        json!({"name": "proj", "repo_url": "https://github.com/acme/widgets.git",
               "github_token": {"link": "l", "days_left": 20}}),
    ]);
    f.app.project = Some("proj".into());
    // focus on the board, no ticket
    f.app.ticket = None;
    f.layout.focus = Part::Board;
    f.act(Action::ProjectToken).await;
    let b = token_box(&f);
    assert_eq!(
        (b.project.as_str(), b.why),
        ("proj", TokenWhy::Fine { days_left: 20 })
    );
    // a plain ticket selected
    f.ui.overlay = None;
    f.select("T-1");
    f.act(Action::ProjectToken).await;
    let b = token_box(&f);
    assert_eq!(
        (b.project.as_str(), b.why),
        ("proj", TokenWhy::Fine { days_left: 20 })
    );
    // a token-blocked ticket selected: still the project's box, not the ticket's
    f.ui.overlay = None;
    f.select("T-3");
    f.act(Action::ProjectToken).await;
    let b = token_box(&f);
    assert_eq!(
        (b.project.as_str(), b.why),
        ("proj", TokenWhy::Fine { days_left: 20 })
    );
}

#[test]
fn token_seen_is_forgotten_when_the_ticket_leaves_the_token_block() {
    let mut f = token_fix();
    auto_open_token(&f.app, &mut f.ui);
    assert!(f.ui.token_seen.contains("T-3"));
    f.ui.overlay = None;
    let mut tickets = f.app.tickets.clone();
    for t in &mut tickets {
        if t.id == "T-3" {
            t.status = Status::Queued;
            t.blocked_kind = None;
        }
    }
    f.app.set_tickets(tickets.clone());
    auto_open_token(&f.app, &mut f.ui);
    assert!(f.ui.token_seen.is_empty());
    for t in &mut tickets {
        if t.id == "T-3" {
            t.status = Status::Blocked;
            t.blocked_kind = Some("github_token".into());
        }
    }
    f.app.set_tickets(tickets);
    auto_open_token(&f.app, &mut f.ui);
    assert!(matches!(f.ui.overlay, Some(Overlay::Token(_))));
}

fn steps_fix() -> Fix {
    let mut f = fix();
    f.select("T-1");
    f.layout.focus = Part::Details;
    f.app.set_plan(
        "T-1",
        json!({"steps": [{"name": "prepare"}, {"name": "agent"}, {"name": "after"}]}),
    );
    f.app.set_runner(json!({"tickets": [
        {"id": "T-1", "step": "agent", "index": 2, "total": 3, "attempt": 1, "claude": true, "run_start": "20261127T100000"}
    ]}));
    f
}

#[tokio::test]
async fn running_claude_step_points_to_the_session() {
    let mut f = steps_fix();
    f.key(KeyCode::Char('j')).await;
    assert_eq!(f.app.details_step, Some(0));
    f.key(KeyCode::Char('j')).await;
    assert_eq!(f.app.details_step, Some(1));
    f.key(KeyCode::Enter).await;
    assert_eq!(
        f.flash().as_deref(),
        Some("this step is running: go into its session (enter on the agents view)")
    );
    assert_eq!(f.app.agent_sel.as_deref(), Some("T-1"));
}

#[tokio::test]
async fn enter_on_a_finished_step_asks_for_the_reader_and_on_a_run_expands_it() {
    let mut f = steps_fix();
    let step = crate::tui::steps::step_rows(&f.app, "T-1")[0].clone();
    assert_eq!(step.name, "prepare");
    f.app.details_step = Some(0);
    assert_eq!(
        step_enter(&mut f.app, f.now),
        Some(Action::OpenReader(step))
    );
    f.app.set_runs(
        "T-1",
        vec![crate::transcripts::RunInfo {
            started: "20250101T000000".into(),
            steps: vec![],
        }],
    );
    // an earlier run with no steps saved is not listed; one with a step is
    f.app.runs.get_mut("T-1").unwrap()[0]
        .steps
        .push(crate::transcripts::StepMeta {
            index: 1,
            name: "prepare".into(),
            attempt: 1,
            job: "j".into(),
            file: "01-j.jsonl".into(),
            bytes: 1,
            turns: None,
            cost_usd: None,
            outcome: Some("blocked".into()),
            marks: vec![],
            format: "stream".into(),
            secs: None,
        });
    f.app.details_step = Some(3);
    assert_eq!(step_enter(&mut f.app, f.now), None);
    assert!(f.app.runs_open.contains("20250101T000000"));
    assert_eq!(crate::tui::steps::step_rows(&f.app, "T-1").len(), 5);
}

#[tokio::test]
async fn enter_in_the_details_without_a_selected_row_is_still_open() {
    let mut f = fix();
    f.select("T-2");
    f.layout.focus = Part::Details;
    assert_eq!(f.app.details_step, None);
    f.key(KeyCode::Enter).await;
    assert!(
        matches!(f.ui.overlay, Some(Overlay::Answer(_))),
        "needs you: the answer box"
    );
    f.ui.overlay = None;
    f.select("T-1");
    f.layout.focus = Part::Details;
    f.app.followed = None;
    f.key(KeyCode::Enter).await;
    assert_eq!(
        f.app.followed.as_deref(),
        Some("T-1"),
        "working: follow it live"
    );
}

#[tokio::test]
async fn enter_on_a_selected_row_is_the_steps_action_and_not_open() {
    let mut f = steps_fix();
    f.app.followed = None;
    f.key(KeyCode::Char('j')).await;
    f.key(KeyCode::Enter).await;
    assert_eq!(f.app.followed, None, "not the ticket's open");
    assert!(
        matches!(f.ui.overlay, Some(Overlay::Reader(_))),
        "it opens the step's reader"
    );
}

#[tokio::test]
async fn in_a_project_view_j_k_only_scroll_and_enter_does_nothing() {
    let mut f = steps_fix();
    f.app.project = Some("p".into());
    f.app.details_project = true;
    f.app.followed = None;
    f.app.details_scroll = 0;
    f.key(KeyCode::Char('j')).await;
    f.key(KeyCode::Char('j')).await;
    assert_eq!(f.app.details_step, None, "no hidden step is selected");
    assert_eq!(f.app.details_scroll, 2);
    f.key(KeyCode::Char('k')).await;
    assert_eq!(f.app.details_scroll, 1);
    f.key(KeyCode::Enter).await;
    assert!(f.ui.overlay.is_none(), "no reader");
    assert_eq!(f.app.followed, None, "no open");
}

#[tokio::test]
async fn esc_returns_focus_and_not_into_the_session() {
    use crate::tui::steps::{RunRef, StepRow, StepState};
    let mut f = fix();
    f.select("T-1");
    f.layout.focus = Part::Details;
    f.app.in_session = true;
    let row = StepRow {
        run: RunRef::Current,
        index: 1,
        name: "prepare".into(),
        attempt: 1,
        state: StepState::Done,
        secs: None,
        cost_usd: None,
        saved: Some(("20261121T101010".into(), "00-j.jsonl".into())),
        claude: false,
    };
    f.act(Action::OpenReader(row)).await;
    assert!(matches!(f.ui.overlay, Some(Overlay::Reader(_))));
    assert!(!f.app.in_session, "opening leaves the session");
    // keys go to the reader, not to the board, the details or the pane
    f.key(KeyCode::Char('j')).await;
    f.key(KeyCode::Char('i')).await;
    f.key(KeyCode::Enter).await;
    assert!(matches!(f.ui.overlay, Some(Overlay::Reader(_))));
    assert!(!f.app.in_session);
    assert_eq!(f.layout.focus, Part::Details);
    f.layout.focus = Part::Board;
    f.key(KeyCode::Esc).await;
    assert!(f.ui.overlay.is_none());
    assert_eq!(f.layout.focus, Part::Details, "the focus it had before");
    assert!(!f.app.in_session, "not back into the session");
    // `q` closes it too
    f.app.in_session = true;
    f.act(Action::OpenReader(StepRow {
        run: RunRef::Current,
        index: 1,
        name: "prepare".into(),
        attempt: 1,
        state: StepState::Done,
        secs: None,
        cost_usd: None,
        saved: None,
        claude: false,
    }))
    .await;
    f.key(KeyCode::Char('q')).await;
    assert!(f.ui.overlay.is_none() && !f.app.in_session);
}

#[tokio::test]
async fn a_reload_keeps_the_session_of_an_in_review_agent() {
    let mut f = fix();
    // T-5 is in review (the session), T-1 works
    with_sessions(&mut f, &["T-1", "T-5"]);
    let mut rx = live_pane(&mut f, "T-5", b"");
    f.app.ticket = Some("T-5".into());
    f.app.in_session = true;
    for _ in 0..2 {
        crate::tui::actions::after_reload(&mut f.app);
        assert!(f.app.in_session, "a reload does not leave the session");
        assert_eq!(f.app.agent_sel.as_deref(), Some("T-5"));
        assert_eq!(f.app.followed.as_deref(), Some("T-5"));
    }
    for c in ['q', 'Q', 'p'] {
        f.key(KeyCode::Char(c)).await;
    }
    assert_eq!(bytes(&mut rx).concat(), b"qQp");
    assert!(f.fake.calls().is_empty(), "{:?}", f.fake.calls());
    assert!(!f.ui.quit && f.ui.overlay.is_none() && f.app.in_session);
    // the agent leaves the list: the session is left
    f.app
        .tickets
        .iter_mut()
        .find(|t| t.id == "T-5")
        .unwrap()
        .status = Status::Done;
    crate::tui::actions::after_reload(&mut f.app);
    assert!(!f.app.in_session);
}

#[tokio::test]
async fn a_pane_connects_only_once_the_selection_rests() {
    let mut f = fix();
    with_sessions(&mut f, &["T-1", "T-2", "T-5"]);
    f.layout.focus = Part::Live;
    let t0 = f.now;
    let ms = Duration::from_millis;
    // moving across the list quickly connects nothing
    for k in 0..3u64 {
        f.key(KeyCode::Char('j')).await;
        assert!(sync_panes(&mut f.app, t0 + ms(100 * k)).is_empty());
    }
    assert!(
        sync_panes(&mut f.app, t0 + ms(500)).is_empty(),
        "rested 300 ms"
    );
    let got = sync_panes(&mut f.app, t0 + ms(600));
    assert_eq!(got.len(), 1, "rested 400 ms");
    assert_eq!(Some(got[0].0.as_str()), f.app.agent_sel.as_deref());
    assert_eq!(f.app.panes.len(), 1);
}

#[tokio::test]
async fn a_closed_in_review_session_is_resumed_only_by_enter() {
    use crate::tui::pane::PaneEv;
    let mut f = fix();
    with_sessions(&mut f, &["T-1", "T-5"]);
    f.layout.focus = Part::Live;
    let now = f.now;
    // a working agent's pane may start its session
    f.app.agent_sel = Some("T-1".into());
    assert!(sync_panes(&mut f.app, now)[0].3);
    // an in-review agent's pane does not
    f.app.agent_sel = Some("T-5".into());
    let got = sync_panes(&mut f.app, now);
    assert_eq!((got[0].0.as_str(), got[0].3), ("T-5", false));
    f.app
        .panes
        .get_mut("T-5")
        .unwrap()
        .apply_at(PaneEv::Closed, now);
    // closed: it stays so, nothing retries it
    for s in [1, 5, 30] {
        assert!(sync_panes(&mut f.app, now + Duration::from_secs(s)).is_empty());
    }
    assert_eq!(f.app.panes["T-5"].state, PaneState::Closed);
    // enter resumes it
    f.key(KeyCode::Enter).await;
    let got = sync_panes(&mut f.app, now + Duration::from_secs(31));
    assert_eq!((got[0].0.as_str(), got[0].3), ("T-5", true));
    assert!(f.app.resume.is_empty());
}

#[tokio::test]
async fn o_opens_the_selected_tickets_pull_request() {
    let mut f = fix();
    f.layout.focus = Part::Board;
    f.select("T-5");
    if let Some(t) = f.app.tickets.iter_mut().find(|t| t.id == "T-5") {
        t.pr_url = Some("https://github.com/acme/app/pull/12".into());
    }
    f.key(KeyCode::Char('o')).await;
    if opens_links() {
        assert!(
            f.ui.jobs.iter().any(|j| matches!(j,
                Job::OpenLink { url } if url == "https://github.com/acme/app/pull/12")),
            "{:?}",
            f.ui.jobs
        );
        assert!(f.flash().unwrap_or_default().contains("opening PR #12"));
    }
    // a ticket without a pull request says so and opens nothing
    f.ui.jobs.clear();
    f.select("T-6");
    f.key(KeyCode::Char('o')).await;
    assert!(f.ui.jobs.is_empty());
    assert!(
        f.flash()
            .unwrap_or_default()
            .contains("T-6 has no pull request")
    );
}

#[tokio::test]
async fn e_on_a_project_edits_its_playbook() {
    let mut f = fix();
    f.layout.focus = Part::Left;
    f.app.project = Some("x".into());
    f.key(KeyCode::Char('e')).await;
    settle(&mut f).await;
    assert_eq!(
        f.ui.jobs,
        vec![Job::EditPlaybook {
            computer: f.app.computer.clone(),
            project: "x".into(),
            text: "steps of x".into()
        }]
    );
    assert!(f.ui.overlay.is_none());
}

#[tokio::test]
async fn e_on_the_projects_part_with_no_project_flashes() {
    let mut f = fix();
    f.layout.focus = Part::Left;
    f.app.project = None;
    f.key(KeyCode::Char('e')).await;
    assert!(f.ui.jobs.is_empty());
    assert_eq!(f.flash().as_deref(), Some("no project selected"));
}

#[tokio::test]
async fn e_on_the_board_still_opens_the_ticket_form() {
    let mut f = fix();
    f.layout.focus = Part::Board;
    f.select("T-6");
    f.key(KeyCode::Char('e')).await;
    assert!(matches!(f.ui.overlay, Some(Overlay::Ticket(_))));
    assert!(f.ui.jobs.is_empty());
}

fn playbook_error(text: &str) -> Overlay {
    Overlay::PlaybookError {
        computer: "mini".into(),
        project: "x".into(),
        text: text.into(),
        error: "line 3: bad".into(),
        confirm_discard: false,
    }
}

#[tokio::test]
async fn failed_save_reopens_with_the_edited_text() {
    for key in [KeyCode::Enter, KeyCode::Char('r')] {
        let mut f = fix();
        f.ui.overlay = Some(playbook_error("T2"));
        f.key(key).await;
        assert!(f.ui.overlay.is_none());
        assert_eq!(
            f.ui.jobs,
            vec![Job::EditPlaybook {
                computer: "mini".into(),
                project: "x".into(),
                text: "T2".into()
            }]
        );
    }
    let mut f = fix();
    f.ui.overlay = Some(playbook_error("T2"));
    f.key(KeyCode::Char('d')).await;
    assert!(f.ui.overlay.is_none() && f.ui.jobs.is_empty());

    f.ui.overlay = Some(playbook_error("T2"));
    f.key(KeyCode::Esc).await;
    assert!(matches!(
        f.ui.overlay,
        Some(Overlay::PlaybookError {
            confirm_discard: true,
            ..
        })
    ));
    f.key(KeyCode::Char('n')).await;
    assert!(matches!(
        f.ui.overlay,
        Some(Overlay::PlaybookError {
            confirm_discard: false,
            ..
        })
    ));
    f.key(KeyCode::Esc).await;
    f.key(KeyCode::Char('y')).await;
    assert!(f.ui.overlay.is_none() && f.ui.jobs.is_empty());
}

#[tokio::test]
async fn wheel_scrolls_the_jump_box() {
    let mut f = fix();
    f.key(KeyCode::Char(':')).await;
    f.mouse(MouseEventKind::ScrollDown, 5, 3, &pane_hits())
        .await;
    let Some(Overlay::Jump(j)) = &f.ui.overlay else {
        panic!("jump box closed")
    };
    assert_eq!(j.sel, 3);
    f.mouse(MouseEventKind::ScrollUp, 5, 3, &pane_hits()).await;
    let Some(Overlay::Jump(j)) = &f.ui.overlay else {
        panic!("jump box closed")
    };
    assert_eq!(j.sel, 0);
}

#[tokio::test]
async fn arrows_move_like_j_k_h_l_on_the_board() {
    let mut f = fix();
    f.select("T-6");
    f.key(KeyCode::Down).await;
    assert_eq!(f.app.ticket.as_deref(), Some("T-7"));
    f.key(KeyCode::Down).await; // end of the lane: stays
    assert_eq!(f.app.ticket.as_deref(), Some("T-7"));
    f.key(KeyCode::Up).await;
    assert_eq!(f.app.ticket.as_deref(), Some("T-6"));
    f.key(KeyCode::Right).await;
    assert_eq!(f.app.ticket.as_deref(), Some("T-8"));
    f.key(KeyCode::Left).await;
    assert_eq!(f.app.ticket.as_deref(), Some("T-6"));
}

#[tokio::test]
async fn arrows_in_the_jump_box_do_not_move_the_board() {
    let mut f = fix();
    f.select("T-6");
    f.key(KeyCode::Char(':')).await;
    f.key(KeyCode::Down).await;
    let Some(Overlay::Jump(j)) = &f.ui.overlay else {
        panic!("jump box closed")
    };
    assert_eq!(j.sel, 1);
    assert_eq!(f.app.ticket.as_deref(), Some("T-6"));
}

// ---- toasts

fn a_toast(id: &str) -> crate::tui::toasts::Toast {
    crate::tui::toasts::Toast {
        kind: crate::tui::toasts::Kind::Done,
        text: format!("{id} done: x"),
        target: crate::tui::toasts::Target::Ticket(id.into()),
    }
}

#[tokio::test]
async fn clicking_a_ticket_toast_selects_the_ticket_and_removes_it() {
    let mut f = fix();
    f.app.toasts.push(a_toast("T-6"), f.now);
    f.app.toasts.push(a_toast("T-5"), f.now);
    let mut h = HitMap::default();
    h.push(Rect::new(80, 0, 20, 3), Hit::Toast(0));
    h.push(Rect::new(80, 3, 20, 3), Hit::Toast(1));
    f.mouse(MouseEventKind::Down(MouseButton::Left), 85, 4, &h)
        .await;
    assert_eq!(f.app.ticket.as_deref(), Some("T-6"));
    let left: Vec<_> = f
        .app
        .toasts
        .shown(f.now)
        .iter()
        .map(|t| t.text.clone())
        .collect();
    assert_eq!(left, ["T-5 done: x"]);
}

#[tokio::test]
async fn clicking_a_project_toast_selects_the_project() {
    let mut f = fix();
    f.app.toasts.push(
        crate::tui::toasts::Toast {
            kind: crate::tui::toasts::Kind::TokenExpiring,
            text: "GitHub token for other expires in 2 days".into(),
            target: crate::tui::toasts::Target::Project("other".into()),
        },
        f.now,
    );
    f.act(Action::Click(Hit::Toast(0))).await;
    assert_eq!(f.app.project.as_deref(), Some("other"));
    assert!(f.app.toasts.is_empty());
}

#[tokio::test]
async fn a_toast_click_with_the_board_hidden_leaves_the_focus_alone() {
    let mut f = fix();
    f.layout.hidden.insert(Part::Board);
    f.layout.focus = Part::Left;
    f.app.toasts.push(a_toast("T-6"), f.now);
    f.act(Action::Click(Hit::Toast(0))).await;
    assert_eq!(f.app.ticket.as_deref(), Some("T-6"));
    assert_eq!(f.layout.focus, Part::Left);
}

#[tokio::test]
async fn a_toast_click_with_the_agents_view_zoomed_keeps_the_focus_there() {
    let mut f = fix();
    f.layout.zoom = Some(Part::Live);
    f.layout.focus = Part::Live;
    f.app.toasts.push(a_toast("T-6"), f.now);
    f.act(Action::Click(Hit::Toast(0))).await;
    assert_eq!(f.app.ticket.as_deref(), Some("T-6"));
    assert_eq!(f.layout.focus, Part::Live);
    assert_eq!(f.layout.zoom, Some(Part::Live));
}

#[tokio::test]
async fn a_double_click_on_the_top_toast_leaves_the_second_toast() {
    let mut f = fix();
    f.app.toasts.push(a_toast("T-5"), f.now);
    f.app.toasts.push(a_toast("T-6"), f.now); // newest, on top
    f.act(Action::Click(Hit::Toast(0))).await;
    // the map is redrawn: the second toast is now on top
    f.act(Action::DoubleClick(Hit::Toast(0))).await;
    assert_eq!(f.app.ticket.as_deref(), Some("T-6"));
    let left: Vec<_> = f
        .app
        .toasts
        .shown(f.now)
        .iter()
        .map(|t| t.text.clone())
        .collect();
    assert_eq!(left, ["T-5 done: x"]);
}

#[tokio::test]
async fn esc_clears_toasts_first_and_then_leaves_zoom() {
    let mut f = fix();
    f.key(KeyCode::Char('z')).await;
    assert!(f.layout.zoom.is_some());
    f.app.toasts.push(a_toast("T-6"), f.now);
    f.key(KeyCode::Esc).await;
    assert!(f.app.toasts.is_empty());
    assert!(f.layout.zoom.is_some());
    f.key(KeyCode::Esc).await;
    assert!(f.layout.zoom.is_none());
}

#[tokio::test]
async fn the_owners_own_keys_mark_the_ticket_touched() {
    let mut f = fix();
    f.select("T-6");
    f.key(KeyCode::Char('Q')).await;
    settle(&mut f).await;
    assert!(f.app.touched.contains_key("T-6"));
    f.select("T-2");
    f.key(KeyCode::Enter).await;
    f.type_str("hi").await;
    f.key(KeyCode::Enter).await;
    settle(&mut f).await;
    assert!(f.app.touched.contains_key("T-2"));
}

// ---- remove a project

fn remove_fix() -> Fix {
    let mut f = fix();
    f.app.set_projects(vec![
        json!({"name": "ann"}),
        json!({"name": "bob"}),
        json!({"name": "cid"}),
    ]);
    f.app.project = Some("bob".into());
    f.layout.focus = Part::Left;
    f
}

#[tokio::test]
async fn d_on_a_project_opens_the_remove_box_with_the_preview_lines() {
    let mut f = remove_fix();
    f.key(KeyCode::Char('D')).await;
    settle(&mut f).await;
    assert!(f.fake.calls().contains(&"removal_preview bob".to_string()));
    let Some(Overlay::Remove(b)) = &f.ui.overlay else {
        panic!("no remove box")
    };
    assert_eq!(b.project, "bob");
    assert_eq!(b.deletes[0], "12 tickets and their attachments");
    assert_eq!(b.keeps, vec!["the GitHub repository".to_string()]);
}

#[tokio::test]
async fn remove_box_needs_the_exact_name() {
    let mut f = remove_fix();
    f.key(KeyCode::Char('D')).await;
    settle(&mut f).await;
    f.type_str("Bob").await;
    f.key(KeyCode::Enter).await;
    let Some(Overlay::Remove(b)) = &f.ui.overlay else {
        panic!("closed")
    };
    assert!(b.wrong);
    assert_eq!(b.state, crate::tui::remove_box::RemoveState::Asking);
    assert!(f.ui.jobs.is_empty());
    for _ in 0..3 {
        f.key(KeyCode::Backspace).await;
    }
    f.type_str("bob").await;
    f.key(KeyCode::Enter).await;
    assert_eq!(
        f.ui.jobs,
        vec![Job::RemoveProject {
            project: "bob".into(),
            code: "3f9c1a7e".into()
        }]
    );
    let Some(Overlay::Remove(b)) = &f.ui.overlay else {
        panic!("closed")
    };
    assert_eq!(b.state, crate::tui::remove_box::RemoveState::Removing);
}

#[tokio::test]
async fn esc_cancels_and_removes_nothing() {
    let mut f = remove_fix();
    f.key(KeyCode::Char('D')).await;
    settle(&mut f).await;
    f.type_str("bob").await;
    f.key(KeyCode::Esc).await;
    assert!(f.ui.overlay.is_none());
    assert!(f.ui.jobs.is_empty());
    assert!(
        !f.fake
            .calls()
            .iter()
            .any(|c| c.starts_with("remove_project"))
    );
}

fn removing_box(f: &mut Fix) {
    let mut b = crate::tui::remove_box::RemoveBox::from_preview(&json!({
        "project": "bob", "confirm_code": "3f9c1a7e", "deletes": [], "keeps": []
    }))
    .unwrap();
    b.state = crate::tui::remove_box::RemoveState::Removing;
    f.ui.overlay = Some(Overlay::Remove(b));
}

#[test]
fn a_finished_removal_closes_with_a_toast_and_moves_the_board() {
    let mut f = remove_fix();
    removing_box(&mut f);
    finish(
        &mut f.app,
        &mut f.ui,
        DoneKind::Remove,
        Ok("bob".into()),
        f.now,
    );
    assert!(f.ui.overlay.is_none());
    let shown = f.app.toasts.shown(f.now);
    assert_eq!(shown[0].text, "removed bob");
    assert_eq!(f.app.project.as_deref(), Some("cid"));
    assert!(f.app.needs_reload);
}

#[test]
fn a_failed_removal_stays_open_on_the_error() {
    let mut f = remove_fix();
    removing_box(&mut f);
    let m = "deleting the sandbox failed: busy";
    finish(
        &mut f.app,
        &mut f.ui,
        DoneKind::Remove,
        Err(m.into()),
        f.now,
    );
    let Some(Overlay::Remove(b)) = &f.ui.overlay else {
        panic!("closed")
    };
    assert_eq!(
        b.state,
        crate::tui::remove_box::RemoveState::Failed(m.into())
    );
    let mut b = b.clone();
    assert_eq!(
        b.key(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE)),
        crate::tui::remove_box::RemoveOut::Cancel
    );
}

#[tokio::test]
async fn run_api_job_removes_the_project() {
    let f = remove_fix();
    let job = Job::RemoveProject {
        project: "bob".into(),
        code: "3f9c1a7e".into(),
    };
    let m = run_api_job(&&f.fake, &job).await;
    assert!(
        f.fake
            .calls()
            .contains(&"remove_project bob 3f9c1a7e".to_string())
    );
    let Msg::Done { kind, result } = m else {
        panic!("not done")
    };
    assert_eq!(kind, DoneKind::Remove);
    assert_eq!(result, Ok("bob".to_string()));
}

/// The focus frames `rx` got since the last look.
fn focus_frames(rx: &mut tokio::sync::mpsc::Receiver<crate::tui::pane::Frame>) -> Vec<bool> {
    let mut v = vec![];
    while let Ok(fr) = rx.try_recv() {
        if let crate::tui::pane::Frame::Focus(on) = fr {
            v.push(on);
        }
    }
    v
}

#[test]
fn the_pane_has_focus_only_in_the_session_with_the_window_in_front() {
    use crate::tui::run::note_focus;
    use crossterm::event::Event;
    let mut f = fix();
    with_sessions(&mut f, &["T-1"]);
    let mut rx = live_pane(&mut f, "T-1", b"");
    let now = f.now;
    f.app.in_session = true;
    sync_panes(&mut f.app, now);
    assert_eq!(
        focus_frames(&mut rx),
        [true],
        "no focus event yet: in front"
    );
    // the owner switched to another app (the web page): the size goes back
    note_focus(&mut f.app, &Event::FocusLost);
    sync_panes(&mut f.app, now);
    assert_eq!(focus_frames(&mut rx), [false]);
    note_focus(&mut f.app, &Event::FocusGained);
    sync_panes(&mut f.app, now);
    assert_eq!(focus_frames(&mut rx), [true]);
    // in front but out of the session: no focus
    f.app.in_session = false;
    sync_panes(&mut f.app, now);
    assert_eq!(focus_frames(&mut rx), [false]);
    // back in the session while the window is behind: still none
    note_focus(&mut f.app, &Event::FocusLost);
    f.app.in_session = true;
    sync_panes(&mut f.app, now);
    assert!(focus_frames(&mut rx).is_empty());
}

// ---- computers

fn check(ok: bool) -> crate::computers::check::Check {
    crate::computers::check::Check {
        ok,
        steps: vec![],
        advice: None,
    }
}

#[test]
fn a_check_lands_in_the_open_form_and_a_save_reloads_the_list() {
    use crate::tui::computer_box::{CompState, ComputerForm};
    let (mut app, mut ui) = (App::new(), Ui::default());
    let now = Instant::now();
    let mut f = ComputerForm::new();
    f.state = CompState::Checking;
    ui.overlay = Some(Overlay::Computer(Box::new(f)));
    computer_checked(&mut app, &mut ui, "mini", Ok((check(false), false)), now);
    assert!(matches!(
        &ui.overlay,
        Some(Overlay::Computer(f)) if f.state == CompState::Checked { check: check(false), saved: false }
    ));
    assert!(!ui.reload_computers);
    // closed meanwhile: flashed, and a saved one reloads the list
    ui.overlay = None;
    computer_checked(&mut app, &mut ui, "mini", Ok((check(true), true)), now);
    assert!(ui.reload_computers);
    assert_eq!(app.flash.as_ref().unwrap().0, "added computer mini");
    // a bad field goes back to editing with the reason
    let mut f = ComputerForm::new();
    f.state = CompState::Checking;
    ui.overlay = Some(Overlay::Computer(Box::new(f)));
    computer_checked(&mut app, &mut ui, "x", Err("bad name".into()), now);
    assert!(matches!(
        &ui.overlay,
        Some(Overlay::Computer(f)) if f.state == CompState::Editing && f.error.as_deref() == Some("bad name")
    ));
}

#[test]
fn removing_the_board_computer_goes_to_this_mac() {
    use crate::tui::computer_box::RemoveComputerBox;
    let (mut app, mut ui) = (App::new(), Ui::default());
    let now = Instant::now();
    app.computer = "mini".into();
    app.overview = vec![crate::computers::overview::Summary {
        projects: vec![
            serde_json::from_value(
                serde_json::json!({"name": "web", "needs_you": 0, "working": 0, "blocked": 0}),
            )
            .unwrap(),
        ],
        ..crate::computers::overview::Summary::idle(crate::computers::this_computer())
    }];
    ui.overlay = Some(Overlay::RemoveComputer(RemoveComputerBox::new("mini")));
    finish(
        &mut app,
        &mut ui,
        DoneKind::ComputerRemoved,
        Ok("mini".into()),
        now,
    );
    assert!(ui.overlay.is_none());
    assert!(ui.reload_computers);
    assert_eq!(
        app.board_request.take(),
        Some(crate::tui::state::BoardChoice {
            computer: crate::computers::this_computer().into(),
            project: Some("web".into()),
            ticket: None,
        })
    );
    // another one: the board stays
    let mut ui = Ui::default();
    finish(
        &mut app,
        &mut ui,
        DoneKind::ComputerRemoved,
        Ok("box".into()),
        now,
    );
    assert_eq!(app.board_request, None);
}

// ---- selection across computers

fn pj(name: &str) -> crate::computers::overview::ProjectSummary {
    serde_json::from_value(json!({"name": name, "needs_you": 0, "working": 0, "blocked": 0}))
        .unwrap()
}

fn asking(ticket: &str, project: &str, since: &str) -> crate::computers::overview::AgentSummary {
    crate::computers::overview::AgentSummary {
        ticket: ticket.into(),
        project: project.into(),
        title: "t".into(),
        status: Status::NeedsYou,
        since: since.into(),
        step: None,
        index: None,
        total: None,
        attempt: None,
        claude: false,
        has_session: true,
    }
}

/// `fix()` (this Mac's board with `proj` and `other`) beside a connected `mini` with `api`.
fn on_two() -> Fix {
    use crate::computers::overview::{LinkState, Summary};
    let mut f = fix();
    f.app.overview = vec![
        Summary {
            state: LinkState::Local,
            projects: vec![pj("proj"), pj("other")],
            ..Summary::idle(crate::computers::this_computer())
        },
        Summary {
            state: LinkState::Connected,
            projects: vec![pj("api"), pj("ops")],
            ..Summary::idle("mini")
        },
    ];
    f.app.computer_names = vec![crate::computers::this_computer().into(), "mini".into()];
    f.layout.focus = Part::Left;
    f
}

fn choice(computer: &str, project: &str, ticket: Option<&str>) -> crate::tui::state::BoardChoice {
    crate::tui::state::BoardChoice {
        computer: computer.into(),
        project: Some(project.into()),
        ticket: ticket.map(String::from),
    }
}

#[tokio::test]
async fn j_walks_from_this_mac_into_the_next_computer() {
    let mut f = on_two();
    f.app.project = Some("other".into());
    f.app.ticket = None;
    f.key(KeyCode::Char('j')).await;
    assert_eq!(f.app.board_request, Some(choice("mini", "api", None)));
    // and k from a project of the other computer walks back into this Mac
    let mut f = on_two();
    f.app.computer = "mini".into();
    f.app.project = Some("api".into());
    f.app.ticket = None;
    f.app.projects = vec![];
    f.key(KeyCode::Char('k')).await;
    assert_eq!(
        f.app.board_request,
        Some(choice(crate::computers::this_computer(), "other", None))
    );
}

#[tokio::test]
async fn a_quick_j_then_k_stays_on_this_board() {
    let mut f = on_two();
    f.app.project = Some("other".into());
    f.app.ticket = None;
    f.key(KeyCode::Char('j')).await;
    assert_eq!(f.app.board_request, Some(choice("mini", "api", None)));
    // before the UI loop takes the request: back on this Mac's row, so no switch
    f.key(KeyCode::Char('k')).await;
    assert_eq!(f.app.board_request, None);
    assert_eq!(f.app.project.as_deref(), Some("other"));
    // two quick j: the second goes on from the row asked for
    f.key(KeyCode::Char('j')).await;
    f.key(KeyCode::Char('j')).await;
    assert_eq!(f.app.board_request, Some(choice("mini", "ops", None)));
}

#[tokio::test]
async fn capital_j_walks_projects_across_computers() {
    let mut f = on_two();
    f.app.project = Some("other".into());
    f.app.ticket = None;
    f.key(KeyCode::Char('J')).await;
    assert_eq!(f.app.board_request, Some(choice("mini", "api", None)));
    // inside this Mac it still selects the next project's first card
    let mut f = on_two();
    f.key(KeyCode::Char('J')).await;
    assert_eq!(f.app.board_request, None);
    assert_eq!(f.app.project.as_deref(), Some("other"));
}

#[tokio::test]
async fn clicking_a_computer_header_shows_all_its_projects() {
    let mut f = on_two();
    let mut ui = Ui::default();
    click(
        &mut f.app,
        &mut f.layout,
        &mut ui,
        Hit::Computer("mini".into()),
        f.now,
    );
    assert_eq!(f.app.board_request.take(), Some(whole_of("mini")));
    // the computer already shown: its whole board, no card selected
    f.app.project = Some("other".into());
    f.app.ticket = Some("T-9".into());
    let this = crate::computers::this_computer();
    click(
        &mut f.app,
        &mut f.layout,
        &mut ui,
        Hit::Computer(this.into()),
        f.now,
    );
    assert_eq!(f.app.board_request, None);
    assert!(f.app.whole);
    assert_eq!(
        (f.app.project.as_deref(), f.app.ticket.as_deref()),
        (None, None)
    );
    // a card chosen on it keeps the whole board; a second click on the header too
    f.app.ticket = Some("T-9".into());
    click(
        &mut f.app,
        &mut f.layout,
        &mut ui,
        Hit::Computer(this.into()),
        f.now,
    );
    assert!(f.app.whole);
    assert_eq!(f.app.ticket.as_deref(), Some("T-9"));
    // a project (the whole board ends) and another computer's agent
    click(
        &mut f.app,
        &mut f.layout,
        &mut ui,
        Hit::Project("mini".into(), "ops".into()),
        f.now,
    );
    assert_eq!(
        f.app.board_request.take(),
        Some(choice("mini", "ops", None))
    );
    click(
        &mut f.app,
        &mut f.layout,
        &mut ui,
        Hit::Project(this.into(), "proj".into()),
        f.now,
    );
    assert!(!f.app.whole);
    f.app.overview[1].agents = vec![asking("api/T-1", "api", "2026-01-01T10:00:00Z")];
    click(
        &mut f.app,
        &mut f.layout,
        &mut ui,
        Hit::OtherAgent("mini".into(), "api/T-1".into()),
        f.now,
    );
    assert_eq!(
        f.app.board_request.take(),
        Some(choice("mini", "api", Some("api/T-1")))
    );
}

#[tokio::test]
async fn the_jump_box_computer_shows_all_its_projects() {
    let mut f = on_two();
    f.key(KeyCode::Char(':')).await;
    f.type_str("computer mini").await;
    f.key(KeyCode::Enter).await;
    assert_eq!(f.app.board_request.take(), Some(whole_of("mini")));
    // the shown computer: its whole board
    f.key(KeyCode::Char(':')).await;
    f.type_str(&format!("computer {}", crate::computers::this_computer()))
        .await;
    f.key(KeyCode::Enter).await;
    assert_eq!(f.app.board_request, None);
    assert!(f.app.whole);
}

/// The choice of computer `c` whole: every project, nothing selected.
fn whole_of(c: &str) -> crate::tui::state::BoardChoice {
    crate::tui::state::BoardChoice {
        computer: c.into(),
        project: None,
        ticket: None,
    }
}

#[tokio::test]
async fn n_goes_to_the_oldest_question_on_any_computer() {
    let mut f = on_two();
    // the board has no ticket asking: this Mac's question comes from the overview
    f.app.set_tickets(vec![]);
    f.app.overview[0].agents = vec![asking("web/T-2", "web", "2026-01-01T10:05:00Z")];
    f.app.overview[1].agents = vec![asking("api/T-1", "api", "2026-01-01T10:00:00Z")];
    f.app.ticket = None;
    f.key(KeyCode::Char('n')).await;
    assert_eq!(
        f.app.board_request.take(),
        Some(choice("mini", "api", Some("api/T-1")))
    );
    // on mini with api/T-1 selected, the next is this Mac's
    f.app.computer = "mini".into();
    f.app.ticket = Some("api/T-1".into());
    f.key(KeyCode::Char('n')).await;
    assert_eq!(
        f.app.board_request.take(),
        Some(choice(
            crate::computers::this_computer(),
            "web",
            Some("web/T-2")
        ))
    );
}

#[tokio::test]
async fn board_keys_say_an_off_computer_is_connecting() {
    use crate::computers::overview::LinkState;
    let mut f = on_two();
    f.app.computer = "mini".into();
    f.app.overview[1].state = LinkState::Off;
    f.app.go_off();
    f.app.overview[1].state = LinkState::Connecting;
    f.app.project = Some("api".into());
    f.layout.focus = Part::Left;
    f.key(KeyCode::Char('N')).await;
    assert_eq!(f.flash().as_deref(), Some("mini is connecting…"));
    assert!(f.ui.jobs.is_empty() && f.ui.overlay.is_none());
}

#[tokio::test]
async fn board_keys_say_the_computer_is_off() {
    use crate::computers::overview::LinkState;
    let mut f = on_two();
    f.app.computer = "mini".into();
    f.app.overview[1].state = LinkState::Off;
    f.app.go_off();
    f.app.project = Some("api".into());
    for (focus, code) in [
        (Part::Board, 'Q'),
        (Part::Left, 'N'),
        (Part::Left, 'e'),
        (Part::Board, 'e'),
    ] {
        f.layout.focus = focus;
        f.app.flash = None;
        f.key(KeyCode::Char(code)).await;
        assert_eq!(f.flash().as_deref(), Some("mini is off"), "key {code}");
        assert!(f.ui.jobs.is_empty());
        assert!(f.ui.overlay.is_none());
    }
    f.app.flash = None;
    f.key(KeyCode::Enter).await;
    assert_eq!(f.flash().as_deref(), Some("mini is off"));
    // S starts the server; j/k and n still move
    f.app.flash = None;
    f.key(KeyCode::Char('S')).await;
    assert_eq!(
        f.ui.jobs,
        [Job::StartServer {
            computer: "mini".into()
        }]
    );
    f.app.overview[0].agents = vec![asking("web/T-2", "web", "2026-01-01T10:05:00Z")];
    f.key(KeyCode::Char('n')).await;
    assert_eq!(
        f.app.board_request.take(),
        Some(choice(
            crate::computers::this_computer(),
            "web",
            Some("web/T-2")
        ))
    );
    f.layout.focus = Part::Left;
    f.key(KeyCode::Char('k')).await;
    assert_eq!(
        f.app.board_request.take(),
        Some(choice(crate::computers::this_computer(), "other", None))
    );
}

#[tokio::test]
async fn a_remote_toast_click_chooses_its_ticket() {
    use crate::tui::toasts::{Kind, Target, Toast};
    let mut f = on_two();
    f.app.overview[1].agents = vec![asking("api/T-1", "api", "2026-01-01T10:00:00Z")];
    f.app.toasts.push(
        Toast {
            kind: Kind::NeedsYou,
            text: "mini › api/T-1 needs you: t".into(),
            target: Target::Remote {
                computer: "mini".into(),
                ticket: "api/T-1".into(),
            },
        },
        f.now,
    );
    click(&mut f.app, &mut f.layout, &mut f.ui, Hit::Toast(0), f.now);
    assert_eq!(
        f.app.board_request.take(),
        Some(choice("mini", "api", Some("api/T-1")))
    );
}

// ---- calls to the server run in tasks

#[tokio::test]
async fn a_key_never_waits_on_a_call() {
    let mut f = fix();
    f.fake.hang_queue.set(true);
    f.select("T-6");
    let ticket = f.app.find("T-6").unwrap().clone();
    let k = KeyEvent::new(KeyCode::Char('Q'), KeyModifiers::NONE);
    let actor = Actor { api: &f.fake };
    let key = actor.key(&mut f.app, &mut f.layout, &mut f.ui, k, f.now);
    assert!(
        tokio::time::timeout(Duration::from_secs(1), key)
            .await
            .is_ok(),
        "the key waited on the server"
    );
    assert_eq!(
        f.ui.jobs,
        [Job::Call {
            r#gen: 0,
            call: Call::Move {
                ticket,
                to: Status::Queued
            }
        }]
    );
}

#[tokio::test]
async fn a_refused_queue_still_opens_the_form() {
    let mut f = fix();
    f.select("T-6");
    f.act(Action::Queue).await;
    assert!(f.ui.overlay.is_none(), "nothing opens before the answer");
    f.fake.fail_with(Some(422), "no plan");
    settle(&mut f).await;
    match &f.ui.overlay {
        Some(Overlay::Ticket(form)) => {
            assert_eq!(form.id.as_deref(), Some("T-6"));
            assert_eq!(form.top.as_deref(), Some("no plan"));
        }
        _ => panic!("expected the edit form"),
    }
    assert_eq!(f.status("T-6"), Status::Backlog);
}

#[tokio::test]
async fn a_late_call_result_for_an_old_board_is_not_stored() {
    let mut f = fix();
    let before = f.app.tickets.clone();
    let t = f.app.find("T-6").unwrap().clone();
    let call = Call::Move {
        ticket: t.clone(),
        to: Status::Queued,
    };
    f.app.board_gen = 1;
    let mut queued = t;
    queued.status = Status::Queued;
    let (app, ui, now) = (&mut f.app, &mut f.ui, f.now);
    called(app, ui, call.clone(), Ok(CallOk::Ticket(queued)), 0, now);
    assert_eq!(f.app.tickets, before);
    assert!(!f.app.needs_reload && f.flash().is_none());
    let refused = ApiErr {
        status: Some(422),
        message: "no plan".into(),
    };
    called(&mut f.app, &mut f.ui, call, Err(refused), 0, f.now);
    assert_eq!(f.app.tickets, before);
    assert!(f.ui.overlay.is_none(), "no form for another board's ticket");
    assert_eq!(f.flash().as_deref(), Some("no plan"));
}

#[tokio::test]
async fn the_answer_box_says_sending_until_called() {
    let mut f = fix();
    f.select("T-2");
    f.key(KeyCode::Enter).await;
    f.type_str("hi").await;
    f.key(KeyCode::Enter).await;
    let Some(Overlay::Answer(b)) = &f.ui.overlay else {
        panic!("the box closed before the answer")
    };
    assert!(b.sending);
    assert_eq!(f.ui.jobs.len(), 1);
    f.key(KeyCode::Enter).await;
    assert_eq!(f.ui.jobs.len(), 1, "a second enter sends nothing");
    assert!(matches!(&f.ui.overlay, Some(Overlay::Answer(b)) if b.sending));
    settle(&mut f).await;
    assert_eq!(f.fake.calls(), ["answer T-2 hi"]);
    assert!(f.ui.overlay.is_none());
    assert_eq!(f.status("T-2"), Status::Working);
}

#[tokio::test]
async fn the_ticket_form_says_sending_until_called() {
    let mut f = fix();
    f.select("T-6");
    f.key(KeyCode::Char('e')).await;
    f.type_str("!").await;
    f.key(KeyCode::Enter).await;
    assert!(matches!(&f.ui.overlay, Some(Overlay::Ticket(t)) if t.sending));
    f.key(KeyCode::Enter).await;
    assert_eq!(f.ui.jobs.len(), 1, "a second enter sends nothing");
    f.fake.fail_with(Some(400), "bad project");
    settle(&mut f).await;
    match &f.ui.overlay {
        Some(Overlay::Ticket(t)) => {
            assert!(!t.sending);
            assert_eq!(t.error.as_deref(), Some("bad project"));
        }
        _ => panic!("the form closed on a refusal"),
    }
}

#[tokio::test]
async fn playbook_edit_fetches_the_text_in_a_task() {
    let mut f = fix();
    f.layout.focus = Part::Left;
    f.app.project = Some("x".into());
    f.key(KeyCode::Char('e')).await;
    assert_eq!(
        f.ui.jobs,
        [Job::Call {
            r#gen: 0,
            call: Call::PlaybookText {
                project: "x".into()
            }
        }]
    );
    let Some(Job::Call { r#gen, call }) = f.ui.jobs.pop() else {
        unreachable!()
    };
    let text = Ok(CallOk::Value(json!({"exists": true, "text": "steps"})));
    called(&mut f.app, &mut f.ui, call, text, r#gen, f.now);
    assert_eq!(
        f.ui.jobs,
        [Job::EditPlaybook {
            computer: f.app.computer.clone(),
            project: "x".into(),
            text: "steps".into()
        }]
    );
}

fn save_of(computer: &str) -> Call {
    Call::SavePlaybook {
        computer: computer.into(),
        project: "x".into(),
        text: "T2".into(),
    }
}

#[tokio::test]
async fn a_refused_playbook_save_waits_for_the_open_box_to_close() {
    let mut f = fix();
    f.select("T-2");
    f.key(KeyCode::Enter).await;
    f.type_str("half").await;
    f.fake.fail_with(Some(422), "line 3: bad");
    let save = save_of(&f.app.computer.clone());
    let refused = run_call(&&f.fake, &save).await;
    let r#gen = f.app.board_gen;
    called(&mut f.app, &mut f.ui, save, refused, r#gen, f.now);
    match &f.ui.overlay {
        Some(Overlay::Answer(b)) => assert_eq!(b.editor.lines(), ["half"]),
        _ => panic!("the answer box was replaced"),
    }
    assert!(f.flash().is_some_and(|m| m.contains("playbook not saved")));
    // `esc` twice closes the answer box; the refused playbook then opens
    f.key(KeyCode::Esc).await;
    f.key(KeyCode::Esc).await;
    assert!(matches!(
        &f.ui.overlay,
        Some(Overlay::PlaybookError { text, error, .. }) if text == "T2" && error == "line 3: bad"
    ));
    assert!(f.ui.pending_playbook.is_none());
}

#[tokio::test]
async fn a_playbook_save_that_returns_after_the_board_changed_keeps_the_text() {
    let mut f = fix();
    f.app.computer = "mini".into();
    let old = f.app.board_gen;
    f.app.go_off();
    f.fake.fail_with(None, "mini: no answer in time");
    let save = save_of("mini");
    let failed = run_call(&&f.fake, &save).await;
    called(&mut f.app, &mut f.ui, save, failed, old, f.now);
    assert!(matches!(
        &f.ui.overlay,
        Some(Overlay::PlaybookError { computer, text, error, .. })
            if computer == "mini" && text == "T2" && error == "mini: no answer in time"
    ));
    assert_eq!(
        f.flash().as_deref(),
        Some("playbook not saved: mini changed while it was saving")
    );
    // a save that did go through on its computer says so, and stores nothing on this board
    let mut f = fix();
    let old = f.app.board_gen;
    f.app.go_off();
    let save = save_of(&f.app.computer.clone());
    let saved = run_call(&&f.fake, &save).await;
    called(&mut f.app, &mut f.ui, save, saved, old, f.now);
    assert_eq!(f.flash().as_deref(), Some("playbook saved"));
    assert!(f.app.playbooks.is_empty() && f.ui.overlay.is_none());
}

#[tokio::test]
async fn a_playbook_save_is_stored_or_reopened_from_called() {
    let mut f = fix();
    let save = Call::SavePlaybook {
        computer: f.app.computer.clone(),
        project: "x".into(),
        text: "T2".into(),
    };
    let saved = run_call(&&f.fake, &save).await;
    called(&mut f.app, &mut f.ui, save.clone(), saved, 0, f.now);
    assert_eq!(f.app.playbooks["x"].text, "T2");
    assert_eq!(f.flash().as_deref(), Some("playbook saved"));
    f.fake.fail_with(Some(422), "line 3: bad");
    let refused = run_call(&&f.fake, &save).await;
    called(&mut f.app, &mut f.ui, save, refused, 0, f.now);
    assert!(matches!(
        &f.ui.overlay,
        Some(Overlay::PlaybookError { project, text, error, confirm_discard: false, .. })
            if project == "x" && text == "T2" && error == "line 3: bad"
    ));
}

#[tokio::test]
async fn capital_t_on_a_project_opens_the_toolchains_box_and_a_save_says_what_happens() {
    use crate::tui::toolchains_box::Phase;
    let mut f = remove_fix();
    f.key(KeyCode::Char('T')).await;
    settle(&mut f).await;
    assert!(f.fake.calls().contains(&"toolchains bob".to_string()));
    let Some(Overlay::Toolchains(b)) = &f.ui.overlay else {
        panic!("no toolchains box")
    };
    assert_eq!(b.project, "bob");
    assert_eq!(b.selected(), ["zig"]);
    // go (row 0) on, zig (row 1) off, then save
    f.key(KeyCode::Char(' ')).await;
    f.key(KeyCode::Char('j')).await;
    f.key(KeyCode::Char(' ')).await;
    f.key(KeyCode::Enter).await;
    let Some(Overlay::Toolchains(b)) = &f.ui.overlay else {
        panic!("closed")
    };
    assert_eq!(b.phase, Phase::Saving);
    settle(&mut f).await;
    assert!(
        f.fake
            .calls()
            .contains(&"set_toolchains bob go".to_string()),
        "{:?}",
        f.fake.calls()
    );
    let Some(Overlay::Toolchains(b)) = &f.ui.overlay else {
        panic!("closed")
    };
    let Phase::Saved(lines) = &b.phase else {
        panic!("{:?}", b.phase)
    };
    assert_eq!(lines[0], "installs go at the next run");
    assert!(lines.contains(&"rust needs a new image: b to build it".to_string()));
    f.key(KeyCode::Char('x')).await;
    assert!(f.ui.overlay.is_none());
}

#[tokio::test]
async fn b_in_the_toolchains_box_opens_the_image_box_and_an_answer_is_confirmed_with_its_code() {
    use crate::tui::image_box::Phase;
    let mut f = remove_fix();
    f.key(KeyCode::Char('T')).await;
    settle(&mut f).await;
    f.key(KeyCode::Char('b')).await;
    settle(&mut f).await;
    assert!(f.fake.calls().contains(&"image_preview bob".to_string()));
    let Some(Overlay::Image(b)) = &f.ui.overlay else {
        panic!("no image box")
    };
    assert_eq!(b.project, "bob");
    f.key(KeyCode::Char('d')).await;
    settle(&mut f).await;
    assert!(
        !f.fake
            .calls()
            .iter()
            .any(|c| c.starts_with("image_confirm")),
        "d alone sends nothing"
    );
    for c in "mh-p-bob".chars() {
        f.key(KeyCode::Char(c)).await;
    }
    f.key(KeyCode::Enter).await;
    let Some(Overlay::Image(b)) = &f.ui.overlay else {
        panic!("closed")
    };
    assert_eq!(b.phase, Phase::Sending("delete and recreate".into()));
    settle(&mut f).await;
    assert!(
        f.fake
            .calls()
            .contains(&"image_confirm bob c0de1234 delete and recreate".to_string()),
        "{:?}",
        f.fake.calls()
    );
    let Some(Overlay::Image(b)) = &f.ui.overlay else {
        panic!("closed")
    };
    assert!(matches!(&b.phase, Phase::Sent(l) if l[0] == "started: delete and recreate"));
    f.key(KeyCode::Char('x')).await;
    assert!(f.ui.overlay.is_none());
}

#[test]
fn the_image_box_opens_once_by_itself_for_a_ticket_waiting_for_an_image() {
    let mut f = remove_fix();
    let mut t = ticket("bob/T-0003", "build", Status::Blocked);
    t.project = Some("bob".into());
    t.blocked_kind = Some("toolchain_image".into());
    f.app.set_tickets(vec![t]);
    f.select("bob/T-0003");
    f.app.in_session = true;
    auto_open_image(&f.app, &mut f.ui);
    assert!(f.ui.jobs.is_empty(), "not while in a session");
    f.app.in_session = false;
    auto_open_image(&f.app, &mut f.ui);
    assert!(matches!(
        &f.ui.jobs[..],
        [Job::Call { call: Call::ImagePreview { project }, .. }] if project == "bob"
    ));
    f.ui.jobs.clear();
    auto_open_image(&f.app, &mut f.ui);
    assert!(f.ui.jobs.is_empty(), "once");
}

#[tokio::test]
async fn esc_closes_the_toolchains_box_and_saves_nothing() {
    let mut f = remove_fix();
    f.key(KeyCode::Char('T')).await;
    settle(&mut f).await;
    f.key(KeyCode::Char(' ')).await;
    f.key(KeyCode::Esc).await;
    assert!(f.ui.overlay.is_none());
    assert!(
        !f.fake
            .calls()
            .iter()
            .any(|c| c.starts_with("set_toolchains"))
    );
}

#[tokio::test]
async fn capital_t_off_the_projects_part_does_nothing() {
    let mut f = remove_fix();
    f.layout.focus = Part::Board;
    f.key(KeyCode::Char('T')).await;
    settle(&mut f).await;
    assert!(f.ui.overlay.is_none());
    assert!(!f.fake.calls().iter().any(|c| c.starts_with("toolchains")));
}

#[test]
fn a_refused_save_keeps_the_edits_and_shows_the_reason() {
    use crate::tui::toolchains_box::{Phase, ToolchainsBox};
    let mut f = remove_fix();
    let mut b = ToolchainsBox::from_info(&json!({
        "project": "bob", "toolchains": [],
        "catalog": [{"id": "go", "label": "Go", "install": "home"}],
    }))
    .unwrap();
    b.rows[0].selected = true;
    b.phase = Phase::Saving;
    f.ui.overlay = Some(Overlay::Toolchains(b));
    let g = f.app.board_gen;
    called(
        &mut f.app,
        &mut f.ui,
        Call::SetToolchains {
            project: "bob".into(),
            ids: vec!["go".into()],
        },
        Err(ApiErr {
            status: Some(409),
            message: "project bob is being removed".into(),
        }),
        g,
        f.now,
    );
    let Some(Overlay::Toolchains(b)) = &f.ui.overlay else {
        panic!("closed")
    };
    assert_eq!(b.phase, Phase::Editing);
    assert!(b.rows[0].selected);
    assert_eq!(b.error.as_deref(), Some("project bob is being removed"));
}

// The Claude token box (`A`).

use crate::tui::claude_token_box::{CHECKING, ClaudeTokenBox, ClaudeTokenState, STORED};

fn claude_box(f: &Fix) -> &ClaudeTokenBox {
    match &f.ui.overlay {
        Some(Overlay::ClaudeToken(b)) => b,
        _ => panic!("no Claude token box"),
    }
}

#[tokio::test]
async fn a_opens_the_claude_token_box_anywhere_and_enter_stores_the_paste() {
    let mut f = fix();
    f.key(KeyCode::Char('A')).await;
    assert_eq!(claude_box(&f).provider, "claude-code");
    f.paste("tok-test\n").await;
    f.key(KeyCode::Enter).await;
    assert_eq!(claude_box(&f).state, ClaudeTokenState::Checking);
    assert!(claude_box(&f).field.is_empty());
    assert!(!format!("{:?}", f.ui.jobs).contains("tok-test"));
    f.run_jobs().await;
    assert_eq!(
        f.fake.calls(),
        vec!["store_claude_token claude-code tok-test"]
    );
    assert_eq!(claude_box(&f).state, ClaudeTokenState::Done(STORED.into()));
    assert!(f.app.needs_reload);
    // `r` checks again; `c` copies the setup command.
    f.key(KeyCode::Char('r')).await;
    assert_eq!(claude_box(&f).state, ClaudeTokenState::Checking);
    f.run_jobs().await;
    assert_eq!(
        claude_box(&f).state,
        ClaudeTokenState::Done("bad: 401".into())
    );
    f.key(KeyCode::Char('c')).await;
    assert!(matches!(f.ui.jobs.last(), Some(Job::Copy { text }) if text == "claude setup-token"));
    f.key(KeyCode::Esc).await;
    assert!(f.ui.overlay.is_none());
    let _ = CHECKING;
}

#[tokio::test]
async fn a_failed_store_keeps_the_box_with_the_error_and_an_empty_field() {
    let mut f = fix();
    f.key(KeyCode::Char('A')).await;
    f.paste("tok-test").await;
    f.fake
        .fail_with(Some(502), "osh mcp provider update exited with 1: refused");
    f.key(KeyCode::Enter).await;
    f.run_jobs().await;
    let b = claude_box(&f);
    assert_eq!(
        b.state,
        ClaudeTokenState::Failed("osh mcp provider update exited with 1: refused".into())
    );
    assert!(b.field.is_empty());
}

#[tokio::test]
async fn a_refused_token_is_said_and_a_check_that_could_not_tell_offers_y() {
    let mut f = fix();
    f.key(KeyCode::Char('A')).await;
    // Refused by the pre-check: the box says why, the field is empty for another paste.
    f.paste("tok-test").await;
    f.fake
        .fail_with(Some(422), "this token was refused by Claude: 401 invalid");
    f.key(KeyCode::Enter).await;
    assert_eq!(claude_box(&f).hint(), "esc closes (the check goes on)");
    f.run_jobs().await;
    let b = claude_box(&f);
    assert_eq!(
        b.state,
        ClaudeTokenState::Failed("this token was refused by Claude: 401 invalid".into())
    );
    assert!(b.field.is_empty());
    assert!(!b.hint().contains("y stores"), "{}", b.hint());
    f.key(KeyCode::Char('y')).await;
    assert!(f.ui.jobs.is_empty(), "y stored a refused token");
    // Could not tell: nothing stored, `y` stores the same token unchecked.
    f.paste("tok-test").await;
    f.fake
        .fail_with(Some(424), "could not check the token: offline");
    f.key(KeyCode::Enter).await;
    f.run_jobs().await;
    let b = claude_box(&f);
    assert_eq!(
        b.state,
        ClaudeTokenState::Unchecked("could not check the token: offline · nothing stored".into())
    );
    assert!(
        b.hint().starts_with("y stores it anyway · "),
        "{}",
        b.hint()
    );
    f.key(KeyCode::Char('y')).await;
    assert_eq!(claude_box(&f).state, ClaudeTokenState::Checking);
    assert!(!format!("{:?}", f.ui.jobs).contains("tok-test"));
    f.run_jobs().await;
    assert_eq!(
        f.fake.calls(),
        vec![
            "store_claude_token claude-code tok-test",
            "store_claude_token claude-code tok-test",
            "store_claude_token claude-code tok-test unchecked",
        ]
    );
    assert_eq!(claude_box(&f).state, ClaudeTokenState::Done(STORED.into()));
    assert!(!claude_box(&f).hint().contains("y stores"));
}

#[tokio::test]
async fn another_key_after_a_check_that_could_not_tell_drops_the_offer() {
    let mut f = fix();
    f.key(KeyCode::Char('A')).await;
    f.paste("tok-test").await;
    f.fake
        .fail_with(Some(424), "could not check the token: offline");
    f.key(KeyCode::Enter).await;
    f.run_jobs().await;
    f.key(KeyCode::Char('x')).await;
    assert_eq!(claude_box(&f).state, ClaudeTokenState::Idle);
    f.key(KeyCode::Char('y')).await;
    assert!(f.ui.jobs.is_empty(), "the offer outlived another key");
}

#[tokio::test]
async fn a_bad_claude_token_opens_the_box_once() {
    let mut f = fix();
    f.app.set_runner(json!({"claude_tokens": {"claude-code":
        {"state": "bad", "checked_at": null, "reason": "401", "warn": true}}}));
    auto_open_claude_token(&f.app, &mut f.ui);
    assert!(matches!(f.ui.overlay, Some(Overlay::ClaudeToken(_))));
    f.ui.overlay = None;
    auto_open_claude_token(&f.app, &mut f.ui);
    assert!(f.ui.overlay.is_none(), "once per warning");
    // Over another box, or in the agent's session, it waits.
    f.app.set_runner(json!({"claude_tokens": {}}));
    auto_open_claude_token(&f.app, &mut f.ui);
    f.app.set_runner(json!({"claude_tokens": {"claude-code":
        {"state": "bad", "checked_at": null, "reason": "401", "warn": true}}}));
    f.app.in_session = true;
    auto_open_claude_token(&f.app, &mut f.ui);
    assert!(f.ui.overlay.is_none());
    f.app.in_session = false;
    auto_open_claude_token(&f.app, &mut f.ui);
    assert!(matches!(f.ui.overlay, Some(Overlay::ClaudeToken(_))));
}

fn two_contexts(f: &Fix) {
    *f.fake.contexts.borrow_mut() = json!({
        "contexts": ["personal", "work"], "available": [],
        "config_path": "/h/config.toml",
        "default_template": "https://github.com/me/{project}.git",
        "applies": "applies at the next run",
        "details": [
            {"name": "personal", "repo_url_template": "https://github.com/me/{project}.git",
             "image": "claude-code:latest", "providers": ["claude-code"], "toolchains": [],
             "stage_max_secs": null, "projects": ["app"]},
            {"name": "work", "repo_url_template": "git@x:o/{project}.git",
             "image": "claude-code:latest", "providers": ["claude-code"], "toolchains": [],
             "stage_max_secs": null, "projects": []},
        ],
    });
}

#[tokio::test]
async fn the_jump_boxs_contexts_opens_the_contexts_view() {
    let mut f = fix();
    two_contexts(&f);
    f.act(Action::Contexts).await;
    settle(&mut f).await;
    let Some(Overlay::Contexts(b)) = &f.ui.overlay else {
        panic!("no contexts view")
    };
    assert_eq!(b.rows.len(), 2);
    assert_eq!(b.applies, "applies at the next run");
}

#[tokio::test]
async fn e_in_the_contexts_view_fetches_the_table_and_hands_it_to_the_editor() {
    let mut f = fix();
    two_contexts(&f);
    f.act(Action::Contexts).await;
    settle(&mut f).await;
    f.key(KeyCode::Char('j')).await;
    f.key(KeyCode::Char('e')).await;
    settle(&mut f).await;
    assert_eq!(
        f.ui.jobs,
        vec![Job::EditContext {
            computer: f.app.computer.clone(),
            name: "work".into(),
            text: "[contexts.work]\n".into()
        }]
    );
    // the view stays under the editor
    assert!(matches!(f.ui.overlay, Some(Overlay::Contexts(_))));
}

#[tokio::test]
async fn a_saved_context_flashes_and_refreshes_the_view_and_a_refused_one_keeps_the_text() {
    let mut f = fix();
    two_contexts(&f);
    f.act(Action::Contexts).await;
    settle(&mut f).await;
    let save = Call::SaveContext {
        computer: f.app.computer.clone(),
        name: "work".into(),
        text: "T2".into(),
    };
    let saved = run_call(&&f.fake, &save).await;
    called(&mut f.app, &mut f.ui, save.clone(), saved, 0, f.now);
    assert!(f.flash().is_some_and(|m| m.contains("context work saved")));
    assert!(f.fake.calls().contains(&"save_context work T2".to_string()));
    assert_eq!(
        f.ui.jobs,
        [Job::Call {
            r#gen: 0,
            call: Call::ContextsBox
        }]
    );
    // a refused text waits for the open view to close, then opens with the text
    f.fake.fail_with(Some(422), "line 2: bad");
    let refused = run_call(&&f.fake, &save).await;
    called(&mut f.app, &mut f.ui, save, refused, 0, f.now);
    assert!(matches!(f.ui.overlay, Some(Overlay::Contexts(_))));
    f.key(KeyCode::Esc).await;
    f.ui.open_pending();
    assert!(matches!(
        &f.ui.overlay,
        Some(Overlay::ContextError { name, text, error, confirm_discard: false, .. })
            if name == "work" && text == "T2" && error == "line 2: bad"
    ));
    // `enter` reopens the editor with the same text; `esc` then `y` discards
    f.key(KeyCode::Enter).await;
    assert_eq!(
        f.ui.jobs.last(),
        Some(&Job::EditContext {
            computer: f.app.computer.clone(),
            name: "work".into(),
            text: "T2".into()
        })
    );
    f.ui.jobs.clear();
    f.ui.overlay = Some(Overlay::ContextError {
        computer: "x".into(),
        name: "work".into(),
        text: "T2".into(),
        error: "e".into(),
        confirm_discard: false,
    });
    f.key(KeyCode::Esc).await;
    f.key(KeyCode::Char('y')).await;
    assert!(f.ui.overlay.is_none() && f.ui.jobs.is_empty());
}

#[tokio::test]
async fn a_context_is_removed_after_a_confirm_and_never_while_a_project_uses_it() {
    let mut f = fix();
    two_contexts(&f);
    f.act(Action::Contexts).await;
    settle(&mut f).await;
    // personal is used by app: x does nothing
    f.key(KeyCode::Char('x')).await;
    assert!(f.fake.calls().is_empty());
    let Some(Overlay::Contexts(b)) = &f.ui.overlay else {
        panic!()
    };
    assert_eq!(b.phase, ContextsPhase::Viewing);
    f.key(KeyCode::Char('j')).await;
    f.key(KeyCode::Char('x')).await;
    f.key(KeyCode::Char('y')).await;
    settle(&mut f).await;
    assert_eq!(f.fake.calls(), ["remove_context work"]);
    assert_eq!(f.flash().as_deref(), Some("context work removed"));
}

#[tokio::test]
async fn a_context_is_added_from_the_view_with_the_url_prefilled() {
    let mut f = fix();
    one_context_server(&f);
    // one_context_server has no details: give it
    let mut v = f.fake.contexts.borrow().clone();
    v["details"] = json!([{"name": "personal", "repo_url_template": "u/{project}", "image": "i",
        "providers": [], "toolchains": [], "stage_max_secs": null, "projects": []}]);
    *f.fake.contexts.borrow_mut() = v;
    f.act(Action::Contexts).await;
    settle(&mut f).await;
    f.key(KeyCode::Char('a')).await;
    f.key(KeyCode::Enter).await;
    settle(&mut f).await;
    assert_eq!(
        f.fake.calls(),
        ["add_context work https://github.com/me/{project}.git"]
    );
    assert!(f.flash().is_some_and(|m| m.contains("context work added")));
}

#[tokio::test]
async fn a_field_typed_in_place_is_saved_and_a_refusal_keeps_the_text_under_the_field() {
    let mut f = fix();
    two_contexts(&f);
    f.act(Action::Contexts).await;
    settle(&mut f).await;
    f.key(KeyCode::Char('j')).await;
    f.key(KeyCode::Enter).await;
    f.key(KeyCode::Char('j')).await;
    f.key(KeyCode::Enter).await;
    for c in "-x".chars() {
        f.key(KeyCode::Char(c)).await;
    }
    f.key(KeyCode::Enter).await;
    settle(&mut f).await;
    settle(&mut f).await;
    assert_eq!(
        f.fake.calls(),
        ["save_context_field work image \"claude-code:latest-x\""]
    );
    assert!(f.flash().is_some_and(|m| m.contains("context work saved")));
    let Some(Overlay::Contexts(b)) = &f.ui.overlay else {
        panic!()
    };
    assert!(b.details && b.phase == ContextsPhase::Viewing);
    // a refusal: the typed text and the reason stay in the field
    f.fake.fail_with(Some(422), "image is empty");
    f.key(KeyCode::Enter).await;
    f.key(KeyCode::Char('!')).await;
    f.key(KeyCode::Enter).await;
    settle(&mut f).await;
    let Some(Overlay::Contexts(b)) = &f.ui.overlay else {
        panic!()
    };
    assert!(
        matches!(&b.phase, ContextsPhase::Editing { input, error: Some(e) }
        if input == "claude-code:latest!" && e == "image is empty")
    );
}

// ---- the new project form's computer

#[tokio::test]
async fn the_project_form_starts_on_the_computer_of_the_selection() {
    let mut f = on_two();
    f.app.computer = "mini".into();
    f.key(KeyCode::Char('N')).await;
    match &f.ui.overlay {
        Some(Overlay::Project(p)) => {
            assert_eq!(p.computer, "mini");
            assert_eq!(p.computers, vec![crate::computers::this_computer(), "mini"]);
        }
        _ => panic!("form"),
    }
    // contexts are asked of that computer
    assert!(matches!(
        &f.ui.jobs[..],
        [Job::Call { call: Call::Contexts { computer }, .. }] if computer == "mini"
    ));
    // nothing selected here: this computer
    let mut f = on_two();
    f.key(KeyCode::Char('N')).await;
    match &f.ui.overlay {
        Some(Overlay::Project(p)) => assert_eq!(p.computer, crate::computers::this_computer()),
        _ => panic!("form"),
    }
}

#[tokio::test]
async fn an_unreachable_computer_is_not_offered() {
    use crate::computers::overview::{LinkState, Summary};
    let mut f = on_two();
    for (n, s) in [
        ("off", LinkState::Off),
        ("down", LinkState::NotRunning),
        ("slow", LinkState::Connecting),
        ("idle", LinkState::Idle),
    ] {
        f.app.overview.push(Summary {
            state: s,
            ..Summary::idle(n)
        });
    }
    // the board's own computer is off: the form starts on this one
    f.app.computer = "off".into();
    f.key(KeyCode::Char('N')).await;
    match &f.ui.overlay {
        Some(Overlay::Project(p)) => {
            assert_eq!(
                p.computers,
                vec![crate::computers::this_computer(), "mini", "idle"]
            );
            assert_eq!(p.computer, crate::computers::this_computer());
            // the computer comes first: it decides the contexts offered below it
            assert_eq!(p.focus, crate::tui::forms::ProjectField::Computer);
        }
        _ => panic!("form"),
    }
}

#[tokio::test]
async fn the_computer_cycles_and_its_contexts_are_asked_again() {
    let mut f = on_two();
    f.key(KeyCode::Char('N')).await;
    f.run_jobs().await;
    one_context_server(&f);
    match &mut f.ui.overlay {
        Some(Overlay::Project(p)) => p.focus = crate::tui::forms::ProjectField::Computer,
        _ => panic!("form"),
    }
    f.key(KeyCode::Right).await;
    match &f.ui.overlay {
        Some(Overlay::Project(p)) => {
            assert_eq!(p.computer, "mini");
            assert!(p.known.is_none(), "the old computer's contexts are dropped");
        }
        _ => panic!("form"),
    }
    assert!(matches!(
        &f.ui.jobs[..],
        [Job::Call { call: Call::Contexts { computer }, .. }] if computer == "mini"
    ));
    f.run_jobs().await;
    match &f.ui.overlay {
        Some(Overlay::Project(p)) => assert!(p.known.is_some()),
        _ => panic!("form"),
    }
    // a reply for a computer the form left is ignored
    let stale = Call::Contexts {
        computer: crate::computers::this_computer().into(),
    };
    let r = run_call(&&f.fake, &stale).await;
    let gen_now = f.app.board_gen;
    called(&mut f.app, &mut f.ui, stale, r, gen_now, f.now);
    f.key(KeyCode::Left).await;
    match &f.ui.overlay {
        Some(Overlay::Project(p)) => assert_eq!(p.computer, crate::computers::this_computer()),
        _ => panic!("form"),
    }
}

#[tokio::test]
async fn with_one_computer_the_field_is_text_and_not_a_stop() {
    let mut f = fix();
    f.layout.focus = Part::Left;
    f.key(KeyCode::Char('N')).await;
    match &mut f.ui.overlay {
        Some(Overlay::Project(p)) => {
            assert_eq!(p.computers.len(), 1);
            // nothing to choose: the form starts on the name
            assert_eq!(p.focus, crate::tui::forms::ProjectField::Name);
            p.key(crossterm::event::KeyEvent::from(KeyCode::Tab));
            assert_eq!(
                p.focus,
                crate::tui::forms::ProjectField::Context,
                "tab skips the computer"
            );
            p.key(crossterm::event::KeyEvent::from(KeyCode::BackTab));
            p.key(crossterm::event::KeyEvent::from(KeyCode::BackTab));
            assert_ne!(p.focus, crate::tui::forms::ProjectField::Computer);
        }
        _ => panic!("form"),
    }
}

#[tokio::test]
async fn a_saved_project_is_selected_under_its_computer() {
    let mut f = on_two();
    f.key(KeyCode::Char('N')).await;
    match &mut f.ui.overlay {
        Some(Overlay::Project(p)) => {
            p.computer = "mini".into();
            p.name = "app".into();
            p.description = "d".into();
        }
        _ => panic!("form"),
    }
    f.key(KeyCode::Enter).await;
    assert!(matches!(
        &f.ui.jobs.last(),
        Some(Job::Project { computer, .. }) if computer == "mini"
    ));
    f.run_jobs().await;
    assert_eq!(f.app.board_request, Some(choice("mini", "app", None)));
}

#[test]
fn j_k_stops_on_a_computer_with_no_projects_and_on_the_first_project_of_one_with() {
    use crate::computers::overview::{LinkState, ProjectSummary, Summary};
    let here = crate::computers::this_computer().to_string();
    let mut a = App::new();
    a.computer = here.clone();
    let on = |name: &str| Summary {
        state: LinkState::Connected,
        ..Summary::idle(name)
    };
    let mut busy = on("air");
    busy.projects = vec![ProjectSummary {
        name: "web".into(),
        ..Default::default()
    }];
    let off = Summary {
        state: LinkState::Off,
        ..Summary::idle("box")
    };
    a.overview = vec![
        Summary {
            state: LinkState::Local,
            ..Summary::idle(&here)
        },
        on("lenovo"),
        off,
        busy,
    ];
    // the board's computer, with no project, is the row selected: j goes to the next
    // computer with no projects (asked for, as it is not the board's)
    super::select::step_left(&mut a, true, 1);
    let r = a.board_request.clone().expect("lenovo asked for");
    assert_eq!((r.computer.as_str(), r.project), ("lenovo", None));
    // an off computer is skipped; one with projects gives its first project
    super::select::step_left(&mut a, true, 1);
    let r = a.board_request.clone().expect("air asked for");
    assert_eq!(
        (r.computer.as_str(), r.project.as_deref()),
        ("air", Some("web"))
    );
    // and k goes back
    super::select::step_left(&mut a, false, 1);
    assert_eq!(a.board_request.clone().unwrap().computer, "lenovo");
    // back to this computer: no request, nothing of it selected
    super::select::step_left(&mut a, false, 1);
    assert!(a.board_request.is_none());
    assert_eq!(a.project, None);
}

#[test]
fn from_the_whole_computer_board_j_goes_to_its_first_project_and_cards_span_projects() {
    let here = crate::computers::this_computer().to_string();
    let mut a = App::new();
    a.computer = here.clone();
    a.set_projects(vec![json!({"name": "proj"}), json!({"name": "web"})]);
    let mut t1 = ticket("A-1", "a", Status::Queued);
    let mut t2 = ticket("B-1", "b", Status::Queued);
    t1.project = Some("proj".into());
    t2.project = Some("web".into());
    a.set_tickets(vec![t1, t2]);
    a.loaded();
    a.whole = true;
    // the board's j/k walk the cards of both projects; the whole board stays
    super::select::step_card(&mut a, true, 1);
    assert_eq!(a.ticket.as_deref(), Some("A-1"));
    super::select::step_card(&mut a, true, 1);
    assert_eq!(a.ticket.as_deref(), Some("B-1"));
    assert_eq!(a.project.as_deref(), Some("web"));
    assert!(a.whole);
    // the projects part's j: the first project, one project shown again
    a.ticket = None;
    super::select::step_left(&mut a, true, 1);
    assert!(!a.whole);
    assert_eq!(a.project.as_deref(), Some("proj"));
}
