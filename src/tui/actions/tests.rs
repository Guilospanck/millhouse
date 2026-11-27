use super::*;
use crate::live::Event;
use crate::tui::agents::AgentKey;
use crate::tui::forms::tests::ticket;
use crate::tui::pane::{Pane, PaneState};
use crate::tui::state::{LiveFocus, LiveTab};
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

#[derive(Default)]
struct Fake {
    calls: RefCell<Vec<String>>,
    fail: RefCell<Option<ApiErr>>,
    reply: RefCell<Option<Sent>>,
    rows: RefCell<Vec<Value>>,
    /// What a hand-back answers (default `typed`).
    handed: RefCell<Option<String>>,
    /// What storing a token answers.
    stored: RefCell<Value>,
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
    async fn message(
        &self,
        id: &str,
        text: &str,
        mode: Mode,
        agent: Option<&str>,
        images: &[crate::images::ImageIn],
    ) -> Result<Sent, ApiErr> {
        let mode = match mode {
            Mode::FollowUp => "follow_up",
            Mode::Quick => "quick",
        };
        let images: String = images
            .iter()
            .map(|i| {
                format!(
                    " [{} {} {}]",
                    i.name.as_deref().unwrap_or("-"),
                    i.media_type.as_deref().unwrap_or("-"),
                    i.data
                )
            })
            .collect();
        self.log(format!(
            "message {id} {text} {mode} {}{images}",
            agent.unwrap_or("-")
        ))?;
        Ok(self.reply.borrow().unwrap_or(Sent::Sent))
    }
    async fn set_status(&self, id: &str, s: Status) -> Result<Ticket, ApiErr> {
        self.log(format!("set_status {id} {s:?}"))?;
        Ok(ticket(id, "moved", s))
    }
    async fn queue(&self, id: &str) -> Result<Ticket, ApiErr> {
        self.log(format!("queue {id}"))?;
        Ok(ticket(id, "queued", Status::Queued))
    }
    async fn unqueue(&self, id: &str) -> Result<Ticket, ApiErr> {
        self.log(format!("unqueue {id}"))?;
        Ok(ticket(id, "unqueued", Status::Backlog))
    }
    async fn patch(&self, id: &str, p: &TicketPatch) -> Result<Ticket, ApiErr> {
        self.log(format!("patch {id} {}", serde_json::to_string(p).unwrap()))?;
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
    async fn hand_back(&self, id: &str) -> Result<String, ApiErr> {
        self.log(format!("hand_back {id}"))?;
        Ok(self
            .handed
            .borrow()
            .clone()
            .unwrap_or_else(|| "typed".into()))
    }
    async fn ask_before(&self, id: &str, on: bool) -> Result<(), ApiErr> {
        self.log(format!("ask_before {id} {on}"))
    }
    async fn open_terminal(&self, id: &str, size: (u16, u16)) -> Result<String, ApiErr> {
        self.log(format!("open_terminal {id} {size:?}"))?;
        Ok(format!("/ws/terminal/{id}"))
    }
    async fn pane_image(&self, id: &str, image: &[u8]) -> Result<String, ApiErr> {
        self.log(format!("pane_image {id} {}", image.len()))?;
        Ok(format!("/sandbox/attachments/{id}/pane/x.png"))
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
    app.set_projects(vec![json!({"name": "proj"}), json!({"name": "other"})]);
    let t = |id: &str, s: Status| ticket(id, &format!("title {id}"), s);
    let mut other = t("T-9", Status::Backlog);
    other.project = Some("other".into());
    let mut nocontext = t("T-7", Status::Backlog);
    nocontext.context = None;
    app.set_tickets(vec![
        t("T-1", Status::Working),
        t("T-2", Status::NeedsYou),
        t("T-3", Status::Blocked),
        t("T-4", Status::Queued),
        t("T-5", Status::InReview),
        t("T-6", Status::Backlog),
        nocontext,
        t("T-8", Status::Done),
        other,
    ]);
    app.loaded();
    app.project = Some("proj".into());
    // the live-part tests below are about the step output; the session has its own
    app.live_tab = LiveTab::Steps;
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
        let actor = Actor {
            api: &self.fake,
            tmux: &self.tmux,
        };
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
        let actor = Actor {
            api: &self.fake,
            tmux: &self.tmux,
        };
        actor
            .key(&mut self.app, &mut self.layout, &mut self.ui, k, self.now)
            .await;
    }
    /// Run the queued background jobs against the fakes and apply their results.
    async fn run_jobs(&mut self) {
        for job in std::mem::take(&mut self.ui.jobs) {
            let m = match job {
                Job::Project { .. } | Job::RefreshAgents { .. } | Job::StoreToken { .. } => {
                    run_api_job(&&self.fake, &job).await
                }
                _ => run_tmux_job(&&self.tmux, &job),
            };
            if let Msg::Done { kind, result } = m {
                finish(&mut self.app, &mut self.ui, kind, result, self.now);
            }
        }
    }
    async fn paste(&mut self, s: &str) {
        let actor = Actor {
            api: &self.fake,
            tmux: &self.tmux,
        };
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
        let actor = Actor {
            api: &self.fake,
            tmux: &self.tmux,
        };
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
    assert!(f.fake.calls().is_empty());
    assert_eq!(f.status("T-1"), Status::Working);
    assert!(f.flash().unwrap().contains("runner"));
}

#[tokio::test]
async fn needs_you_card_does_not_move_but_says_why() {
    let mut f = fix();
    f.select("T-2");
    f.act(Action::MoveCard(Dir::Right)).await;
    assert!(f.fake.calls().is_empty());
    assert!(f.flash().unwrap().contains("answer"));
    f.act(Action::Drag("T-2".into(), 5)).await;
    assert!(f.fake.calls().is_empty());
}

#[tokio::test]
async fn blocked_moves_to_queued_with_queue_call() {
    let mut f = fix();
    f.select("T-3");
    f.act(Action::MoveCard(Dir::Right)).await;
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
    assert!(f.fake.calls().is_empty());
    assert!(f.flash().is_some());
}

#[tokio::test]
async fn blocked_dragged_to_backlog_sets_status() {
    let mut f = fix();
    f.select("T-3");
    f.act(Action::Drag("T-3".into(), 4)).await;
    assert_eq!(f.fake.calls(), ["set_status T-3 Backlog"]);
    f.reset("T-3", Status::Blocked);
    f.act(Action::Drag("T-3".into(), 5)).await; // blocked cannot go to done
    assert_eq!(f.fake.calls().len(), 1);
}

#[tokio::test]
async fn in_review_goes_to_backlog_or_done_only() {
    let mut f = fix();
    f.select("T-5");
    f.act(Action::MoveCard(Dir::Right)).await;
    f.reset("T-5", Status::InReview);
    f.act(Action::Drag("T-5".into(), 5)).await;
    f.reset("T-5", Status::InReview);
    f.act(Action::Drag("T-5".into(), 2)).await;
    f.act(Action::MoveCard(Dir::Left)).await;
    assert_eq!(
        f.fake.calls(),
        ["set_status T-5 Backlog", "set_status T-5 Done"]
    );
}

#[tokio::test]
async fn backlog_queued_and_done_move_among_themselves() {
    let mut f = fix();
    f.select("T-6");
    f.act(Action::MoveCard(Dir::Left)).await; // backlog -> queued
    f.select("T-4");
    f.act(Action::MoveCard(Dir::Right)).await; // queued -> backlog (skips in review)
    f.select("T-8");
    f.act(Action::MoveCard(Dir::Left)).await; // done -> backlog
    f.reset("T-6", Status::Backlog);
    f.select("T-6");
    f.act(Action::MoveCard(Dir::Right)).await; // backlog -> done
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
    assert_eq!(f.fake.calls(), ["unqueue T-4", "set_status T-4 Done"]);
    f.act(Action::Drag("T-4".into(), 2)).await; // same lane as its old status? now done -> queued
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
    assert!(f.fake.calls().is_empty());
}

#[tokio::test]
async fn queue_and_unqueue_keys() {
    let mut f = fix();
    f.select("T-6");
    f.key(KeyCode::Char('q')).await;
    f.select("T-4");
    f.key(KeyCode::Char('u')).await;
    f.reset("T-6", Status::Backlog);
    f.select("T-6");
    f.key(KeyCode::Char('u')).await; // not queued: no call
    assert_eq!(f.fake.calls(), ["queue T-6", "unqueue T-4"]);
    assert!(f.flash().unwrap().contains("not queued"));
}

#[tokio::test]
async fn refused_queue_opens_edit_form_with_reason() {
    let mut f = fix();
    f.select("T-7");
    f.fake.fail_with(Some(422), "ticket has no context");
    f.act(Action::Queue).await;
    match &f.ui.overlay {
        Some(Overlay::Ticket(form)) => {
            assert_eq!(form.id.as_deref(), Some("T-7"));
            assert_eq!(form.top.as_deref(), Some("ticket has no context"));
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
    assert_eq!(f.flash().as_deref(), Some("someone else moved it"));
    assert_eq!(f.status("T-6"), Status::Backlog);
    assert!(f.ui.overlay.is_none());
    // a transport error while queueing also flashes and opens no form
    f.fake.fail_with(None, "server not reachable");
    f.act(Action::Queue).await;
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
        assert!(f.fake.calls().is_empty(), "{m:?} sent");
        f.key(KeyCode::Enter).await;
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
    f.type_str("layout reset").await;
    f.key(KeyCode::Enter).await;
    assert!(f.layout.hidden.is_empty() && f.layout.zoom.is_none());

    f.key(KeyCode::Char(':')).await;
    f.type_str("zoom live").await;
    f.key(KeyCode::Enter).await;
    assert_eq!(f.layout.zoom, Some(Part::Live));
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
    f.key(KeyCode::Char('c')).await;
    f.type_str("New thing").await;
    f.key(KeyCode::Tab).await;
    f.key(KeyCode::Tab).await;
    f.key(KeyCode::Right).await; // context personal
    f.key(KeyCode::Enter).await;
    let calls = f.fake.calls();
    assert_eq!(calls.len(), 1);
    assert!(calls[0].starts_with("create ") && calls[0].contains("\"title\":\"New thing\""));
    assert!(calls[0].contains("\"project\":\"proj\""));
    assert!(f.ui.overlay.is_none());
    assert_eq!(f.app.ticket.as_deref(), Some("T-99"));
}

#[tokio::test]
async fn invalid_form_makes_no_call_and_server_error_keeps_it_open() {
    let mut f = fix();
    f.key(KeyCode::Char('c')).await;
    f.key(KeyCode::Enter).await;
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
    assert_eq!(f.fake.calls().len(), 1);
    assert!(f.fake.calls()[0].starts_with("patch T-6 {\"title\":\"title T-6!\"}"));
    assert!(f.ui.overlay.is_none());
}

#[tokio::test]
async fn new_project_form_creates_or_adds() {
    let mut f = fix();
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
    f.key(KeyCode::Char('Q')).await;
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
    // a ticket without a context cannot have a shell (the board's selection: board focused)
    f.layout.focus = Part::Board;
    f.select("T-7");
    f.key(KeyCode::Char('t')).await;
    f.run_jobs().await;
    assert_eq!(f.tmux.calls.borrow().len(), 1);
    assert!(f.flash().unwrap().contains("context"));
}

/// The runner's chat for `id` with a kept session `session`.
fn kept(f: &mut Fix, id: &str, session: Option<&str>) {
    f.app.followed = Some(id.into());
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
    let mut p = Pane::new((80, 24), f.now);
    p.set_input(tx);
    p.apply_at(PaneEv::Connected, f.now);
    p.apply_at(PaneEv::Output(feed.to_vec()), f.now);
    f.app.panes.insert(id.into(), p);
    f.app.followed = Some(id.into());
    f.app.live_tab = LiveTab::Claude;
    f.layout.focus = Part::Live;
    rx
}

fn bytes(rx: &mut tokio::sync::mpsc::Receiver<crate::tui::pane::Frame>) -> Vec<Vec<u8>> {
    let mut v = vec![];
    while let Ok(crate::tui::pane::Frame::Bytes(b)) = rx.try_recv() {
        v.push(b);
    }
    v
}

#[tokio::test]
async fn enter_session_needs_a_live_pane() {
    use crate::tui::pane::PaneEv;
    let mut f = fix();
    f.app.followed = Some("T-1".into());
    f.app.live_tab = LiveTab::Claude;
    f.layout.focus = Part::Live;
    f.key(KeyCode::Enter).await;
    assert_eq!(
        f.flash().as_deref(),
        Some("the agent's session is not connected yet")
    );
    assert!(!f.app.in_session);
    let now = f.now;
    f.app.panes.insert("T-1".into(), Pane::new((80, 24), now));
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
    f.app.live_tab = LiveTab::Claude;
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
async fn tab_cycles_session_tickets() {
    let mut f = fix();
    // T-1 working, T-2 needs you, T-3 blocked, T-5 in review, T-9 is another project
    with_sessions(&mut f, &["T-1", "T-3", "T-5", "T-8", "T-9"]);
    f.app.followed = Some("T-1".into());
    f.key(KeyCode::Tab).await;
    assert_eq!(
        f.app.followed.as_deref(),
        Some("T-5"),
        "blocked and done are skipped"
    );
    f.key(KeyCode::Tab).await;
    assert_eq!(f.app.followed.as_deref(), Some("T-1"), "wraps");
    assert_eq!(f.app.live_tab, LiveTab::Claude);
    // no kept session: stays
    with_sessions(&mut f, &[]);
    f.key(KeyCode::Tab).await;
    assert_eq!(f.app.followed.as_deref(), Some("T-1"));
}

#[tokio::test]
async fn following_picks_the_default_tab_and_leaves_the_session() {
    let mut f = fix();
    with_sessions(&mut f, &["T-1", "T-5"]);
    f.app.followed = Some("T-1".into());
    f.app.in_session = true;
    f.app.live_tab = LiveTab::Steps;
    f.act(Action::NextTab).await;
    assert_eq!(f.app.followed.as_deref(), Some("T-5"));
    assert_eq!(f.app.live_tab, LiveTab::Claude);
    assert!(!f.app.in_session);
    with_sessions(&mut f, &["T-1"]);
    f.act(Action::Click(Hit::Agent("T-2".into(), AgentKey::Main)))
        .await;
    assert_eq!(f.app.live_tab, LiveTab::Steps, "no kept session");
}

#[tokio::test]
async fn focus_change_leaves_the_session() {
    let mut f = fix();
    f.app.in_session = true;
    f.layout.focus = Part::Live;
    f.act(Action::FocusPart(Dir::Up)).await;
    assert!(!f.app.in_session);
    f.app.in_session = true;
    f.app.live_tab = LiveTab::Claude;
    f.act(Action::ToggleLiveTab).await;
    assert_eq!(f.app.live_tab, LiveTab::Steps);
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
    notes(&mut f, 20);
    f.mouse(MouseEventKind::ScrollUp, 12, 14, &pane_hits())
        .await;
    assert_eq!(bytes(&mut rx), [b"\x1b[<64;3;3M".to_vec()]);
    f.mouse(MouseEventKind::ScrollDown, 12, 14, &pane_hits())
        .await;
    assert_eq!(bytes(&mut rx), [b"\x1b[<65;3;3M".to_vec()]);
    assert_eq!(f.app.live_scroll, 0, "the feed did not scroll");
    // over the board it is the old behaviour
    f.mouse(MouseEventKind::ScrollUp, 5, 3, &pane_hits()).await;
    assert!(bytes(&mut rx).is_empty());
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
    f.app.followed = Some("T-1".into());
    f.key(KeyCode::Char('p')).await;
    assert_eq!(f.fake.calls(), ["hand_back T-1"]);
    assert_eq!(f.flash().as_deref(), Some("handed back: /next typed"));
    *f.fake.handed.borrow_mut() = Some("cleared".into());
    f.key(KeyCode::Char('p')).await;
    assert_eq!(
        f.flash().as_deref(),
        Some("handed back: the next step starts when the agent stops")
    );
    f.fake
        .fail_with(Some(409), "no run follows a session of this ticket");
    f.key(KeyCode::Char('p')).await;
    assert_eq!(
        f.flash().as_deref(),
        Some("no run follows a session of this ticket")
    );
}

#[tokio::test]
async fn a_toggles_ask_before_each_step_from_what_the_runner_shows() {
    let mut f = fix();
    f.layout.focus = Part::Live;
    f.app.followed = Some("T-1".into());
    f.app.runner = Some(json!({"tickets": [{"id": "T-1", "held": false}], "chat": {}}));
    f.key(KeyCode::Char('a')).await;
    assert_eq!(f.fake.calls(), ["ask_before T-1 true"]);
    assert_eq!(f.flash().as_deref(), Some("ask before each step: on"));
    f.app.runner = Some(json!({"tickets": [{"id": "T-1", "held": true}], "chat": {}}));
    f.key(KeyCode::Char('a')).await;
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
    h.push(Rect::new(0, 60, 10, 1), Hit::Project("other".into()));
    h.push(
        Rect::new(0, 61, 10, 1),
        Hit::Agent("T-1".into(), AgentKey::Main),
    );
    h.push(
        Rect::new(0, 62, 10, 1),
        Hit::Tab(AgentKey::SubAgent("h".into())),
    );
    h.push(Rect::new(0, 63, 10, 1), Hit::RunStep("T-8".into(), 1, 2));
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
async fn click_on_live_hide_key_zooms_it() {
    let mut f = fix();
    f.act(Action::Hide(Part::Live)).await;
    assert_eq!(f.layout.zoom, Some(Part::Live));
    assert!(f.layout.visible(Part::Live));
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
    assert_eq!(f.fake.calls(), ["set_status T-6 Done"]);
}

#[tokio::test]
async fn other_clicks_select_and_focus() {
    let mut f = fix();
    f.act(Action::Click(Hit::Project("other".into()))).await;
    assert_eq!(f.app.project.as_deref(), Some("other"));
    assert_eq!(f.layout.focus, Part::Left);
    f.act(Action::Click(Hit::Agent("T-1".into(), AgentKey::Main)))
        .await;
    assert_eq!(
        (f.app.ticket.as_deref(), f.app.followed.as_deref()),
        (Some("T-1"), Some("T-1"))
    );
    f.act(Action::Click(Hit::Tab(AgentKey::SubAgent("h".into()))))
        .await;
    assert_eq!(f.app.agent, AgentKey::SubAgent("h".into()));
    assert_eq!(f.layout.focus, Part::Live);
    f.act(Action::Click(Hit::RunStep("T-8".into(), 1, 2))).await;
    assert_eq!(f.app.run_sel, Some((1, 2)));
    assert_eq!(f.layout.focus, Part::Details);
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
        assert!(f.ui.overlay.is_none(), "status {status}");
        assert_eq!(f.flash().as_deref(), Some("nope"));
    }
    for status in [400, 409, 422] {
        let mut f = fix();
        f.select("T-6");
        f.fake.fail_with(Some(status), "fix the ticket");
        f.act(Action::Queue).await;
        assert!(
            matches!(f.ui.overlay, Some(Overlay::Ticket(_))),
            "status {status}"
        );
    }
}

#[tokio::test]
async fn project_form_submit_does_not_wait_for_the_server() {
    let mut f = fix();
    f.key(KeyCode::Char('N')).await;
    f.type_str("app").await;
    f.key(KeyCode::Tab).await;
    f.key(KeyCode::Right).await;
    f.key(KeyCode::Enter).await;
    // closed at once, flash shown, nothing sent yet: the loop starts the job
    assert!(f.ui.overlay.is_none());
    assert_eq!(f.flash().as_deref(), Some("creating project..."));
    assert!(f.fake.calls().is_empty());
    assert_eq!(f.ui.jobs.len(), 1);
    f.run_jobs().await;
    assert_eq!(f.flash().as_deref(), Some("project app added"));
}

#[tokio::test]
async fn a_failed_project_job_reopens_the_form_with_the_reason() {
    let mut f = fix();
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
    // q and Q keep working while a job runs
    f.key(KeyCode::Char('Q')).await;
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

fn notes(f: &mut Fix, n: u64) {
    for i in 1..=n {
        f.app.apply_live(
            "T-1",
            &Event::Note {
                seq: i,
                text: format!("line {i}"),
            },
        );
    }
}

#[tokio::test]
async fn wheel_up_on_live_leaves_the_end_and_g_follows_again() {
    let mut f = fix();
    f.app.followed = Some("T-1".into());
    notes(&mut f, 20);
    f.act(Action::Scroll(Part::Live, -1)).await;
    assert_eq!(f.app.live_scroll, 3);
    f.act(Action::Scroll(Part::Live, 1)).await;
    assert_eq!(f.app.live_scroll, 0);
    f.act(Action::Scroll(Part::Live, -100)).await;
    assert_eq!(f.app.live_scroll, 19, "bounded by the feed");
    f.act(Action::FollowEnd).await;
    assert_eq!(f.app.live_scroll, 0);
    // j and k scroll one line when the live part has the focus
    f.layout.focus = Part::Live;
    f.key(KeyCode::Char('k')).await;
    assert_eq!(f.app.live_scroll, 1);
    f.key(KeyCode::Char('j')).await;
    assert_eq!(f.app.live_scroll, 0);
}

#[tokio::test]
async fn clicking_a_saved_step_starts_its_transcript_and_a_new_ticket_drops_it() {
    let mut f = fix();
    f.select("T-1");
    f.act(Action::Click(Hit::RunStep("T-1".into(), 0, 2))).await;
    let s = f.app.saved.clone().unwrap();
    assert_eq!(
        (s.ticket.as_str(), s.run, s.step, s.next),
        ("T-1", 0, 2, Some(0))
    );
    crate::tui::actions::select_ticket(&mut f.app, "T-6");
    assert!(f.app.saved.is_none());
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
    f.app.live_scroll = 7;
    crate::tui::actions::follow_working(&mut f.app);
    assert_eq!(f.app.followed.as_deref(), Some("T-1"));
    assert_eq!(f.app.live_scroll, 0);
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
async fn colon_in_the_search_overlay_is_text() {
    let mut f = fix();
    f.ui.overlay = Some(Overlay::Search(String::new()));
    f.type_str(":q").await;
    assert!(matches!(&f.ui.overlay, Some(Overlay::Search(s)) if s == ":q"));
}

#[tokio::test]
async fn q_alone_still_queues() {
    let mut f = fix();
    f.select("T-6");
    f.key(KeyCode::Char('q')).await;
    assert_eq!(f.fake.calls(), ["queue T-6"]);
    assert!(!f.ui.quit);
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

use crate::tui::computers::Computer;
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
    for n in ["this Mac", "mini"] {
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
    assert_eq!(panel(&f).blocks[0].name, "this Mac");
    // opening reads every status at once
    assert_eq!(
        f.ui.jobs,
        [
            mcp_job("this Mac", McpWhat::Status),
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
    f.key(KeyCode::Char('c')).await;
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
    assert_eq!(f.ui.jobs, [mcp_job("this Mac", McpWhat::Register)]);
    f.ui.jobs.clear();
    finish(
        &mut f.app,
        &mut f.ui,
        DoneKind::Mcp,
        crate::tui::mcp_panel::done_text("this Mac", Err("bad\u{1b}[31m news\n".into())),
        f.now,
    );
    assert_eq!(f.flash().as_deref(), Some("this Mac: bad[31m news"));
    assert_eq!(f.ui.jobs, [mcp_job("this Mac", McpWhat::Status)]);
}

#[tokio::test]
async fn status_arrives_in_the_panel_and_the_tick_refreshes_every_5_seconds() {
    let mut f = mcp_fix();
    f.key(KeyCode::Char('M')).await;
    f.ui.jobs.clear();
    for n in ["this Mac", "mini"] {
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
    assert_eq!(f.ui.jobs, [mcp_job("this Mac", McpWhat::Register)]);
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
    assert!(f.ui.mcp_running.contains("this Mac"));
    finish(
        &mut f.app,
        &mut f.ui,
        DoneKind::Mcp,
        crate::tui::mcp_panel::done_text("this Mac", Ok("registered".into())),
        f.now,
    );
    assert!(f.ui.mcp_running.is_empty());
    assert!(
        f.ui.jobs
            .iter()
            .all(|j| *j == mcp_job("this Mac", McpWhat::Register))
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
    assert_eq!(f.ui.jobs, [mcp_job("this Mac", McpWhat::Remove)]);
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

// ---- message box

fn running(f: &mut Fix, claude: bool, job: Value) {
    f.app.followed = Some("T-1".into());
    f.app.runner = Some(json!({"tickets": [{"id": "T-1", "claude": claude, "job": job}]}));
}

fn chat(f: &mut Fix, id: &str, session: bool, start: Value) {
    f.app.followed = Some(id.into());
    f.app.runner = Some(json!({"tickets": [], "chat": {
        id: {"session": session, "queued": [], "start": start}}}));
}

fn sub_with_id(f: &mut Fix, call: &str, agent_id: &str) {
    f.app.apply_live(
        "T-1",
        &Event::Tool {
            seq: 1,
            id: call.into(),
            parent: None,
            tool: "Agent".into(),
            summary: String::new(),
            diff: None,
            todos: None,
            to: None,
            description: Some("find auth code".into()),
        },
    );
    f.app.apply_live(
        "T-1",
        &Event::ToolResult {
            seq: 2,
            r#for: call.into(),
            parent: None,
            ok: true,
            head: String::new(),
            lines: 0,
            agent_id: Some(agent_id.into()),
        },
    );
}

#[tokio::test]
async fn i_focuses_the_input_and_enter_sends() {
    let mut f = fix();
    running(&mut f, true, json!("j"));
    f.key(KeyCode::Char('i')).await;
    match &f.ui.overlay {
        Some(Overlay::Message(b)) => {
            assert_eq!(
                (b.ticket.as_str(), b.mode, b.target.as_deref()),
                ("T-1", Mode::FollowUp, None)
            )
        }
        _ => panic!("no message box"),
    }
    f.type_str("hi").await;
    f.key(KeyCode::Enter).await;
    assert_eq!(f.fake.calls(), ["message T-1 hi follow_up -"]);
    assert!(f.ui.overlay.is_none());
    assert_eq!(f.app.flash_text(f.now), Some("message sent"));
    let sent = &f.app.sent["T-1"];
    assert_eq!((sent.len(), sent[0].text.as_str()), (1, "hi"));
    let age = (time::OffsetDateTime::now_utc() - sent[0].at).whole_seconds();
    assert!((0..60).contains(&age), "a real timestamp: {age}");
}

#[tokio::test]
async fn i_works_for_a_queued_message_and_a_pending_follow_up() {
    for (id, session, start) in [
        ("T-4", false, json!(null)),
        ("T-5", true, json!("follow_up")),
    ] {
        let mut f = fix();
        chat(&mut f, id, session, start);
        f.key(KeyCode::Char('i')).await;
        assert!(matches!(f.ui.overlay, Some(Overlay::Message(_))), "{id}");
    }
}

#[tokio::test]
async fn tab_switches_to_typing_into_the_session() {
    let mut f = fix();
    chat(&mut f, "T-5", true, json!(null));
    f.key(KeyCode::Char('i')).await;
    f.key(KeyCode::Tab).await;
    f.type_str("why").await;
    *f.fake.reply.borrow_mut() = Some(Sent::Started);
    f.key(KeyCode::Enter).await;
    assert_eq!(f.fake.calls(), ["message T-5 why quick -"]);
    assert_eq!(
        f.app.flash_text(f.now),
        Some("message typed into the session")
    );
}

#[tokio::test]
async fn tab_in_the_input_switches_back_and_never_changes_the_agent() {
    let mut f = fix();
    chat(&mut f, "T-5", true, json!(null));
    f.key(KeyCode::Char('i')).await;
    f.key(KeyCode::Tab).await;
    f.key(KeyCode::Tab).await;
    f.type_str("go").await;
    *f.fake.reply.borrow_mut() = Some(Sent::Started);
    f.key(KeyCode::Enter).await;
    assert_eq!(f.fake.calls(), ["message T-5 go follow_up -"]);
    assert_eq!(f.app.flash_text(f.now), Some("follow-up run started"));
    // a running agent has no choice: tab does nothing, and the agent stays put
    let mut g = fix();
    running(&mut g, true, json!("j"));
    sub_with_id(&mut g, "h1", "a6f2");
    g.key(KeyCode::Char('i')).await;
    g.key(KeyCode::Tab).await;
    g.type_str("x").await;
    g.key(KeyCode::Enter).await;
    assert_eq!(g.fake.calls(), ["message T-1 x follow_up -"]);
    assert_eq!(g.app.agent, AgentKey::Main);
    // the agent tabs are picked by a click now; tab walks the tickets
    g.act(Action::Click(Hit::Tab(AgentKey::SubAgent("h1".into()))))
        .await;
    assert_eq!(g.app.agent, AgentKey::SubAgent("h1".into()));
}

#[tokio::test]
async fn tab_reaches_the_box_zoomed_and_not_zoomed() {
    for zoomed in [false, true] {
        let mut f = fix();
        chat(&mut f, "T-5", true, json!(null));
        f.layout.focus = Part::Live;
        if zoomed {
            f.key(KeyCode::Char('z')).await;
            assert_eq!(f.layout.zoom, Some(Part::Live));
        }
        f.key(KeyCode::Char('i')).await;
        f.key(KeyCode::Tab).await;
        match &f.ui.overlay {
            Some(Overlay::Message(b)) => assert_eq!(b.mode, Mode::Quick, "zoomed {zoomed}"),
            _ => panic!("no message box, zoomed {zoomed}"),
        }
    }
}

#[tokio::test]
async fn a_queued_reply_flashes_queued_and_leaves_no_sent_row() {
    let mut f = fix();
    chat(&mut f, "T-4", false, json!(null));
    *f.fake.reply.borrow_mut() = Some(Sent::Queued);
    f.key(KeyCode::Char('i')).await;
    f.type_str("later").await;
    f.key(KeyCode::Enter).await;
    assert_eq!(f.app.flash_text(f.now), Some("message queued"));
    assert!(f.app.sent.get("T-4").is_none_or(Vec::is_empty));
}

#[tokio::test]
async fn every_successful_send_asks_for_a_reload() {
    for reply in [Sent::Sent, Sent::Queued, Sent::Started] {
        let mut f = fix();
        chat(&mut f, "T-4", false, json!(null));
        *f.fake.reply.borrow_mut() = Some(reply);
        f.app.needs_reload = false;
        f.key(KeyCode::Char('i')).await;
        f.type_str("x").await;
        f.key(KeyCode::Enter).await;
        assert!(f.app.needs_reload, "{reply:?}");
    }
    // a refused send changes nothing on the server
    let mut g = fix();
    running(&mut g, true, json!("j"));
    g.app.needs_reload = false;
    g.key(KeyCode::Char('i')).await;
    g.type_str("x").await;
    g.fake.fail_with(Some(409), "no");
    g.key(KeyCode::Enter).await;
    assert!(!g.app.needs_reload);
}

#[tokio::test]
async fn a_refusal_shows_the_servers_reason_in_the_box() {
    let mut f = fix();
    running(&mut f, true, json!("j"));
    f.key(KeyCode::Char('i')).await;
    f.type_str("hi").await;
    f.fake
        .fail_with(Some(409), "the ticket is done; its worktree is gone");
    f.key(KeyCode::Enter).await;
    match &f.ui.overlay {
        Some(Overlay::Message(b)) => assert_eq!(
            b.error.as_deref(),
            Some("the ticket is done; its worktree is gone")
        ),
        _ => panic!("the box closed"),
    }
    assert!(f.app.sent.get("T-1").is_none_or(Vec::is_empty));
}

#[tokio::test]
async fn i_while_needs_you_opens_the_answer_box() {
    let mut f = fix();
    chat(&mut f, "T-2", true, json!(null));
    f.key(KeyCode::Char('i')).await;
    assert!(matches!(f.ui.overlay, Some(Overlay::Answer(ref b)) if b.ticket == "T-2"));
}

#[tokio::test]
async fn i_on_a_done_ticket_flashes_the_reason() {
    let mut f = fix();
    chat(&mut f, "T-8", true, json!(null));
    f.key(KeyCode::Char('i')).await;
    assert!(f.ui.overlay.is_none());
    assert_eq!(
        f.app.flash_text(f.now),
        Some("the ticket is done; its worktree is gone")
    );
    let mut g = fix();
    chat(&mut g, "T-6", false, json!(null));
    g.key(KeyCode::Char('i')).await;
    assert_eq!(
        g.app.flash_text(g.now),
        Some("no agent has worked on this ticket yet; queue it")
    );
}

#[tokio::test]
async fn i_needs_the_live_part_to_be_visible() {
    let mut f = fix();
    running(&mut f, true, json!("j"));
    f.layout.zoom = Some(Part::Board);
    f.key(KeyCode::Char('i')).await;
    assert!(f.ui.overlay.is_none());
    assert_eq!(
        f.app.flash_text(f.now),
        Some("no agent running in the live part")
    );
    let mut g = fix();
    g.key(KeyCode::Char('i')).await;
    assert!(g.ui.overlay.is_none());
}

#[tokio::test]
async fn h_l_and_j_k_pick_a_sub_agent_in_the_zoomed_live_part() {
    let mut f = fix();
    running(&mut f, true, json!("j"));
    sub_with_id(&mut f, "h1", "a6f2fde616f365df0");
    f.layout.focus = Part::Live;
    f.layout.zoom = Some(Part::Live);
    assert_eq!(f.app.live_focus, LiveFocus::Transcript);
    f.key(KeyCode::Char('h')).await;
    assert_eq!(f.app.live_focus, LiveFocus::List);
    f.key(KeyCode::Char('j')).await;
    assert_eq!(f.app.agent_cursor, 1);
    f.key(KeyCode::Char('j')).await;
    assert_eq!(f.app.agent_cursor, 1, "the last row stops it");
    assert_eq!(
        f.app.agent,
        AgentKey::Main,
        "moving the cursor selects nothing"
    );
    f.key(KeyCode::Enter).await;
    assert_eq!(f.app.agent, AgentKey::SubAgent("h1".into()));
    f.key(KeyCode::Char('k')).await;
    assert_eq!(f.app.agent_cursor, 0);
    f.key(KeyCode::Char('j')).await;
    f.key(KeyCode::Char('l')).await;
    assert_eq!(f.app.live_focus, LiveFocus::Transcript);
    f.key(KeyCode::Char('i')).await;
    f.type_str("psst").await;
    f.key(KeyCode::Enter).await;
    assert_eq!(
        f.fake.calls(),
        ["message T-1 psst follow_up a6f2fde616f365df0"]
    );
    assert_eq!(f.app.sent["T-1"][0].text, "psst");
}

#[tokio::test]
async fn the_transcript_keys_are_unchanged_when_the_transcript_is_focused() {
    let mut f = fix();
    running(&mut f, true, json!("j"));
    sub_with_id(&mut f, "h1", "a6f2");
    f.layout.focus = Part::Live;
    f.layout.zoom = Some(Part::Live);
    f.key(KeyCode::Char('j')).await;
    f.key(KeyCode::Char('k')).await;
    assert_eq!(f.app.agent_cursor, 0);
    assert_eq!(f.app.agent, AgentKey::Main);
}

#[tokio::test]
async fn a_sub_agent_without_an_id_is_sent_to_main() {
    let mut f = fix();
    running(&mut f, true, json!("j"));
    sub_with_id(&mut f, "h1", "a6f2");
    // a second sub-agent whose result has not come yet
    f.app.apply_live(
        "T-1",
        &Event::Tool {
            seq: 5,
            id: "h2".into(),
            parent: None,
            tool: "Agent".into(),
            summary: String::new(),
            diff: None,
            todos: None,
            to: None,
            description: None,
        },
    );
    f.app.agent = AgentKey::SubAgent("h2".into());
    f.key(KeyCode::Char('i')).await;
    f.type_str("hey").await;
    f.key(KeyCode::Enter).await;
    assert_eq!(f.fake.calls(), ["message T-1 hey follow_up -"]);
}

async fn open_box(f: &mut Fix) {
    running(f, true, json!("j"));
    f.key(KeyCode::Char('i')).await;
}

#[tokio::test]
async fn shift_enter_adds_a_line() {
    let mut f = fix();
    open_box(&mut f).await;
    f.type_str("hi").await;
    f.key_mod(KeyCode::Enter, KeyModifiers::SHIFT).await;
    f.type_str("there").await;
    f.key(KeyCode::Enter).await;
    assert_eq!(f.fake.calls(), ["message T-1 hi\nthere follow_up -"]);
}

#[tokio::test]
async fn alt_enter_adds_a_line() {
    let mut f = fix();
    open_box(&mut f).await;
    f.type_str("hi").await;
    f.key_mod(KeyCode::Enter, KeyModifiers::ALT).await;
    f.type_str("there").await;
    f.key(KeyCode::Enter).await;
    assert_eq!(f.fake.calls(), ["message T-1 hi\nthere follow_up -"]);
}

#[tokio::test]
async fn a_message_of_control_characters_only_is_not_sent() {
    let mut f = fix();
    open_box(&mut f).await;
    f.type_str("\u{1b} \u{7}").await;
    f.key(KeyCode::Enter).await;
    assert!(f.fake.calls().is_empty());
    assert!(matches!(f.ui.overlay, Some(Overlay::Message(_))));
}

/// A PNG file in a fresh folder: the folder (kept alive) and the path.
fn png_file(name: &str) -> (tempfile::TempDir, String) {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join(name);
    std::fs::write(&p, b"\x89PNG\r\n\x1a\nxy").unwrap();
    let s = p.display().to_string();
    (d, s)
}

fn box_images(f: &Fix) -> Vec<String> {
    match &f.ui.overlay {
        Some(Overlay::Message(b)) => b.images.iter().map(|c| c.label()).collect(),
        _ => panic!("box closed"),
    }
}

#[tokio::test]
async fn a_pasted_image_path_becomes_an_image_and_is_sent() {
    let mut f = fix();
    open_box(&mut f).await;
    let (_d, p) = png_file("shot one.png");
    f.type_str("look").await;
    // a drag pastes the path, its blank escaped
    f.paste(&p.replace(' ', "\\ ")).await;
    assert_eq!(box_images(&f), ["[image: shot one.png]"]);
    f.key(KeyCode::Enter).await;
    // "\x89PNG\r\n\x1a\nxy" as base64
    assert_eq!(
        f.fake.calls(),
        ["message T-1 look follow_up - [shot one.png image/png iVBORw0KGgp4eQ==]"]
    );
    let sent = &f.app.sent["T-1"][0];
    assert_eq!(
        (sent.images[0].name.as_str(), sent.images[0].bytes),
        ("shot one.png", 10)
    );
}

#[tokio::test]
async fn a_typed_image_path_becomes_an_image_and_backspace_removes_it() {
    let mut f = fix();
    open_box(&mut f).await;
    let (_d, p) = png_file("a.png");
    f.type_str(&p).await;
    // typed, it is text until enter, which makes it an image and sends nothing
    assert!(box_images(&f).is_empty());
    f.key(KeyCode::Enter).await;
    assert!(f.fake.calls().is_empty());
    assert_eq!(box_images(&f), ["[image: a.png]"]);
    match &f.ui.overlay {
        Some(Overlay::Message(b)) => assert_eq!(b.editor.lines(), [""]),
        _ => panic!("box closed"),
    }
    // an image alone is a message; backspace in the empty box removes it first
    f.key(KeyCode::Backspace).await;
    assert!(box_images(&f).is_empty());
    f.key(KeyCode::Enter).await;
    assert!(f.fake.calls().is_empty());
    f.paste(&p).await;
    f.key(KeyCode::Enter).await;
    assert_eq!(f.fake.calls().len(), 1);
    assert!(f.fake.calls()[0].starts_with("message T-1  follow_up - [a.png image/png "));
}

#[tokio::test]
async fn a_typed_path_that_only_starts_with_an_image_path_stays_text() {
    let mut f = fix();
    open_box(&mut f).await;
    let (_d, p) = png_file("a.png");
    // `a.png` exists; `a.png.png` does not: no image on the way
    f.type_str(&format!("{p}.png")).await;
    assert!(box_images(&f).is_empty());
    f.key(KeyCode::Enter).await;
    assert_eq!(f.fake.calls(), [format!("message T-1 {p}.png follow_up -")]);
}

#[tokio::test]
async fn pasted_line_breaks_of_any_kind_are_kept() {
    let mut f = fix();
    open_box(&mut f).await;
    f.paste("one\r\ntwo\rthree\nfour").await;
    match &f.ui.overlay {
        Some(Overlay::Message(b)) => {
            assert_eq!(b.editor.lines(), ["one", "two", "three", "four"])
        }
        _ => panic!("box closed"),
    }
}

#[tokio::test]
async fn pasted_text_goes_in_whole_and_a_bad_image_says_why() {
    let mut f = fix();
    open_box(&mut f).await;
    f.paste("two\nlines").await;
    assert!(f.fake.calls().is_empty());
    match &f.ui.overlay {
        Some(Overlay::Message(b)) => assert_eq!(b.editor.lines(), ["two", "lines"]),
        _ => panic!("box closed"),
    }
    let d = tempfile::tempdir().unwrap();
    let fake = d.path().join("fake.png");
    std::fs::write(&fake, "text").unwrap();
    f.paste(&fake.display().to_string()).await;
    match &f.ui.overlay {
        Some(Overlay::Message(b)) => {
            assert!(b.images.is_empty());
            assert_eq!(
                b.error.as_deref(),
                Some("fake.png is not a PNG, JPEG, GIF or WebP image")
            );
        }
        _ => panic!("box closed"),
    }
}

#[tokio::test]
async fn a_paste_outside_the_message_box_is_keys() {
    let mut f = fix();
    running(&mut f, true, json!("j"));
    // `i` opens the box, then the rest is typed into it
    f.paste("ihello").await;
    match &f.ui.overlay {
        Some(Overlay::Message(b)) => assert_eq!(b.editor.lines(), ["hello"]),
        _ => panic!("no box"),
    }
}

#[tokio::test]
async fn esc_closes_the_message_box() {
    let mut f = fix();
    open_box(&mut f).await;
    f.type_str("hi").await;
    f.key(KeyCode::Esc).await;
    assert!(f.ui.overlay.is_none());
    assert!(f.fake.calls().is_empty());
}

#[tokio::test]
async fn a_refused_message_stays_open_with_the_reason() {
    let mut f = fix();
    open_box(&mut f).await;
    f.type_str("hi").await;
    let why = "the agent just finished; your message is kept as a comment";
    f.fake.fail_with(Some(409), why);
    f.key(KeyCode::Enter).await;
    match &f.ui.overlay {
        Some(Overlay::Message(b)) => assert_eq!(b.error.as_deref(), Some(why)),
        _ => panic!("box closed"),
    }
}

fn boxes(f: &mut Fix, n: u64) {
    for i in 1..=n {
        f.app.apply_live(
            "T-1",
            &Event::Tool {
                seq: i,
                id: format!("t{i}"),
                parent: None,
                tool: "Bash".into(),
                summary: "ls".into(),
                diff: None,
                todos: None,
                to: None,
                description: None,
            },
        );
    }
}

#[tokio::test]
async fn the_focused_live_part_takes_its_keys_without_a_zoom() {
    let mut f = fix();
    running(&mut f, true, json!("j"));
    sub_with_id(&mut f, "h1", "a6f2fde616f365df0");
    f.select("T-5");
    f.layout.focus = Part::Live;
    assert_eq!(f.layout.zoom, None);
    // h / l: the sides of the live part, not the board's lanes
    f.key(KeyCode::Char('h')).await;
    assert_eq!(f.app.live_focus, LiveFocus::List);
    assert_eq!(
        f.app.ticket.as_deref(),
        Some("T-5"),
        "the board did not move"
    );
    // j / open: the agents list (`enter` in the unzoomed live part attaches instead)
    f.key(KeyCode::Char('j')).await;
    assert_eq!(f.app.agent_cursor, 1);
    f.act(Action::Open).await;
    assert_eq!(f.app.agent, AgentKey::SubAgent("h1".into()));
    assert_eq!(
        f.layout.focus,
        Part::Live,
        "enter did not open the board's ticket"
    );
    f.key(KeyCode::Char('l')).await;
    assert_eq!(f.app.live_focus, LiveFocus::Transcript);
    // { } enter G: the boxes of the transcript
    f.app.agent = AgentKey::Main;
    boxes(&mut f, 3);
    f.app.live_height.set(10);
    f.key(KeyCode::Char('{')).await;
    assert_eq!(f.app.live_cursor, Some(3));
    f.act(Action::Open).await;
    assert!(f.app.live_open.contains(&3));
    f.key(KeyCode::Char('G')).await;
    assert_eq!(f.app.live_cursor, None);
    assert_eq!(f.app.ticket.as_deref(), Some("T-5"));
    // t: a shell for the ticket the live part shows, not the board's
    f.key(KeyCode::Char('t')).await;
    f.run_jobs().await;
    assert_eq!(f.tmux.calls.borrow().clone(), ["shell T-1 proj Work"]);
    // the part keys still work from here
    f.key(KeyCode::Char('-')).await;
    assert!(!f.layout.visible(Part::Board));
    f.key(KeyCode::Char('-')).await;
    f.key(KeyCode::Char('z')).await;
    assert_eq!(f.layout.zoom, Some(Part::Live));
}

#[tokio::test]
async fn braces_in_the_zoomed_live_part_pick_boxes_from_the_screen() {
    let mut f = fix();
    f.app.followed = Some("T-1".into());
    boxes(&mut f, 30);
    f.layout.focus = Part::Live;
    f.layout.zoom = Some(Part::Live);
    f.app.live_height.set(10);
    // the screen shows the last 10 lines: boxes 21..30
    f.key(KeyCode::Char('{')).await;
    assert_eq!(f.app.live_cursor, Some(30), "newest above the view bottom");
    f.key(KeyCode::Char('{')).await;
    assert_eq!(f.app.live_cursor, Some(29));
    f.key(KeyCode::Char('}')).await;
    f.key(KeyCode::Char('}')).await;
    assert_eq!(f.app.live_cursor, Some(30), "stays on the newest");
    f.key(KeyCode::Char('G')).await;
    assert_eq!(f.app.live_cursor, None);
    f.key(KeyCode::Char('}')).await;
    assert_eq!(f.app.live_cursor, Some(21), "oldest on screen");
}

#[tokio::test]
async fn j_k_in_the_zoomed_live_part_still_scroll_lines() {
    let mut f = fix();
    f.app.followed = Some("T-1".into());
    notes(&mut f, 20);
    f.layout.focus = Part::Live;
    f.layout.zoom = Some(Part::Live);
    f.key(KeyCode::Char('k')).await;
    assert_eq!(f.app.live_scroll, 1);
    f.key(KeyCode::Char('j')).await;
    assert_eq!(f.app.live_scroll, 0);
    boxes(&mut f, 3);
    f.key(KeyCode::Char('k')).await;
    assert_eq!(f.app.live_scroll, 1);
    assert_eq!(f.app.live_cursor, None);
}

#[tokio::test]
async fn enter_in_the_zoomed_live_part_opens_the_picked_box() {
    let mut f = fix();
    f.app.followed = Some("T-1".into());
    boxes(&mut f, 2);
    f.layout.focus = Part::Live;
    f.layout.zoom = Some(Part::Live);
    f.key(KeyCode::Char('{')).await;
    f.key(KeyCode::Enter).await;
    assert!(f.app.live_open.contains(&2));
    f.key(KeyCode::Enter).await;
    assert!(f.app.live_open.is_empty());
    // a new step keeps the boxes: the feed keeps every step's events
    f.key(KeyCode::Enter).await;
    f.app.apply(crate::tui::client::Msg::Live {
        ticket: "T-1".into(),
        event: Event::Step {
            index: 2,
            total: 2,
            name: "s".into(),
            attempt: 1,
            job: None,
            claude: true,
            first_line: Default::default(),
            steering: false,
            held: false,
            ready: None,
        },
        job: None,
    });
    assert!(f.app.live_open.contains(&2) && f.app.live_cursor == Some(2));
}

#[tokio::test]
async fn enter_outside_the_zoom_still_opens_the_ticket() {
    let mut f = fix();
    f.app.followed = Some("T-1".into());
    boxes(&mut f, 2);
    f.app.live_cursor = Some(2);
    f.select("T-1");
    f.layout.focus = Part::Board;
    f.key(KeyCode::Enter).await;
    assert!(f.app.live_open.is_empty());
    assert_eq!(f.layout.focus, Part::Live, "followed the working ticket");
}

#[tokio::test]
async fn k_and_the_wheel_stop_once_the_first_line_is_at_the_top() {
    let mut f = fix();
    f.app.followed = Some("T-1".into());
    notes(&mut f, 40);
    f.layout.focus = Part::Live;
    f.layout.zoom = Some(Part::Live);
    f.app.live_height.set(10);
    for _ in 0..100 {
        f.key(KeyCode::Char('k')).await;
    }
    assert_eq!(f.app.live_scroll, 30, "40 lines in a view of 10");
    // one `j` moves the view at once: no presses are lost past the top
    f.key(KeyCode::Char('j')).await;
    assert_eq!(f.app.live_scroll, 29);
    f.act(Action::Scroll(Part::Live, -50)).await;
    assert_eq!(f.app.live_scroll, 30);
}

// ---- session panes

fn with_sessions(f: &mut Fix, ids: &[&str]) {
    let chat: serde_json::Map<String, serde_json::Value> = ids
        .iter()
        .map(|id| (id.to_string(), json!({"session_id": format!("s-{id}")})))
        .collect();
    f.app.runner = Some(json!({"tickets": [], "chat": chat}));
    f.app.live_tab = LiveTab::Claude;
}

#[test]
fn followed_session_ticket_gets_one_pane() {
    let mut f = fix();
    with_sessions(&mut f, &["T-1"]);
    f.app.followed = Some("T-1".into());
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
    // the steps tab does not connect
    let mut g = fix();
    with_sessions(&mut g, &["T-1"]);
    g.app.followed = Some("T-1".into());
    g.app.live_tab = LiveTab::Steps;
    assert!(sync_panes(&mut g.app, now).is_empty());
    assert!(g.app.panes.is_empty());
}

#[test]
fn lost_pane_is_connected_again_after_its_wait() {
    let mut f = fix();
    with_sessions(&mut f, &["T-1"]);
    f.app.followed = Some("T-1".into());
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
        f.app.followed = Some((*id).into());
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
    f.app.followed = Some("T-1".into());
    sync_panes(&mut f.app, now);
    f.app.followed = Some("T-2".into());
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
    f.app.followed = Some("T-1".into());
    let now = f.now;
    sync_panes(&mut f.app, now);
    f.app.panes.insert("T-8".into(), Pane::new((80, 24), now));
    f.app.followed = Some("T-8".into());
    assert!(sync_panes(&mut f.app, now).is_empty());
    assert!(!f.app.panes.contains_key("T-8"));
    assert!(f.app.panes.contains_key("T-1"));
}

#[test]
fn no_pane_without_a_kept_session() {
    let mut f = fix();
    with_sessions(&mut f, &["T-2"]);
    f.app.followed = Some("T-1".into());
    let now = f.now;
    assert!(sync_panes(&mut f.app, now).is_empty());
    assert!(f.app.panes.is_empty());
}

#[test]
fn a_huge_pane_connects_at_the_server_bounds() {
    let mut f = fix();
    with_sessions(&mut f, &["T-1"]);
    f.app.followed = Some("T-1".into());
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
    f.app.followed = Some("T-1".into());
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
fn a_selected_ticket_nobody_follows_gets_no_pane() {
    let mut f = fix();
    f.app.runner = Some(json!({"tickets": [], "chat": {"T-1": {"session_id": "s-1"}}}));
    f.app.live_tab = LiveTab::Claude;
    f.app.followed = None;
    f.select("T-1");
    let now = f.now;
    assert!(sync_panes(&mut f.app, now).is_empty() && f.app.panes.is_empty());
    f.app.followed = Some("T-1".into());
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
    for c in ['p', 'H', 'L', 'q', 'a', 'c', 'e', 'Q'] {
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
async fn paste_on_the_claude_tab_is_one_paste_never_keys() {
    let mut f = fix();
    let mut rx = live_pane(&mut f, "T-1", b"\x1b[?2004h");
    f.paste("ix\n").await;
    assert_eq!(bytes(&mut rx), [b"\x1b[200~ix\n\x1b[201~".to_vec()]);
    assert!(f.app.in_session);
    // no live pane: dropped, nothing acts as a key
    let mut g = fix();
    g.app.followed = Some("T-1".into());
    g.app.live_tab = LiveTab::Claude;
    g.layout.focus = Part::Live;
    g.paste("ix\n").await;
    assert!(!g.app.in_session && g.flash().is_none());
}

// ---- the GitHub token dialog

/// `fix()` with T-3 blocked on the GitHub token and the project known to GitHub.
fn token_fix() -> Fix {
    let mut f = fix();
    f.app.set_projects(vec![
        json!({"name": "proj", "repo_url": "https://github.com/acme/widgets.git",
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
async fn o_opens_the_link_and_never_types_into_the_field() {
    let mut f = token_fix();
    f.key(KeyCode::Char('t')).await;
    f.key(KeyCode::Char('o')).await;
    if cfg!(target_os = "macos") {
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
async fn t_on_an_expiring_project_row_opens_the_box_and_a_plain_row_does_not() {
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
    // a GitHub project with a fresh token too
    f.app.project = Some("proj".into());
    f.app.set_projects(vec![
        json!({"name": "proj", "repo_url": "https://github.com/acme/widgets.git",
               "github_token": {"link": "l", "days_left": 20}}),
    ]);
    f.key(KeyCode::Char('t')).await;
    assert!(f.ui.overlay.is_none());
    // no token recorded: it is the missing case
    f.app.set_projects(vec![
        json!({"name": "proj", "repo_url": "https://github.com/acme/widgets.git",
               "github_token": {"link": "l", "days_left": null}}),
    ]);
    f.key(KeyCode::Char('t')).await;
    assert_eq!(token_box(&f).why, TokenWhy::Missing);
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
