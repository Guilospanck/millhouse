//! Voice control over the same fakes as the keys: what runs, and what never runs without
//! the owner's yes.

use super::*;
use crate::tui::pane::Frame;
use crate::tui::voice::{Ev, Mark, Voice};
use crate::voice::record::Heard;
use crate::voice::steps::{Step, parse};

fn steps(v: Value) -> Vec<Step> {
    parse(json!({ "steps": v })).unwrap()
}

struct V {
    f: Fix,
    v: Voice,
    focus: Option<Part>,
}

fn start() -> V {
    V {
        f: fix(),
        v: Voice::test(),
        focus: None,
    }
}

impl V {
    /// Turns of the UI loop, 100 ms apart, calls answered between them.
    async fn turns(&mut self, n: usize) {
        for _ in 0..n {
            let f = &mut self.f;
            let actor = Actor { api: &f.fake };
            self.v
                .pump(&actor, &mut f.app, &mut f.layout, &mut f.ui, f.now)
                .await;
            // as the UI loop: once per turn
            if self.focus != Some(f.layout.focus) {
                self.focus = Some(f.layout.focus);
                f.app.focus_changed(f.layout.focus);
            }
            settle(f).await;
            f.now += Duration::from_millis(100);
        }
    }
    async fn run(&mut self, s: Value) {
        self.v.plan(steps(s));
        // until a question takes keys
        self.turns(20).await;
    }
    async fn say(&mut self, s: &str, reply: bool) {
        let f = &mut self.f;
        let actor = Actor { api: &f.fake };
        self.v
            .heard(
                s,
                reply,
                &actor,
                &mut f.app,
                &mut f.layout,
                &mut f.ui,
                f.now,
            )
            .await;
    }
    async fn press(&mut self, code: KeyCode) -> bool {
        let f = &mut self.f;
        let actor = Actor { api: &f.fake };
        let k = KeyEvent::new(code, KeyModifiers::NONE);
        self.v
            .key(k, &actor, &mut f.app, &mut f.layout, &mut f.ui, f.now)
            .await
    }
    fn asked(&self) -> &str {
        self.v.question.as_ref().map_or("", |q| &q.text)
    }
    fn marks(&self) -> Vec<Mark> {
        self.v.trail.0.iter().map(|(m, _)| *m).collect()
    }
    fn last(&self) -> &str {
        self.v.trail.0.last().map_or("", |(_, s)| s)
    }
}

#[tokio::test]
async fn a_ticket_moves_without_a_question() {
    let mut t = start();
    t.run(json!([
        {"do": "move_ticket", "ticket": "T-6", "to": "queued"},
        {"do": "zoom", "part": "board"},
    ]))
    .await;
    assert_eq!(t.f.fake.calls(), ["queue T-6"]);
    assert_eq!(t.marks(), [Mark::Done, Mark::Done]);
    assert_eq!(t.f.layout.zoom, Some(Part::Board));
}

#[tokio::test]
async fn a_step_that_fails_stops_the_rest_and_says_why() {
    let mut t = start();
    t.run(json!([
        {"do": "move_ticket", "ticket": "T-77", "to": "queued"},
        {"do": "move_ticket", "ticket": "T-6", "to": "queued"},
    ]))
    .await;
    assert!(t.f.fake.calls().is_empty());
    assert_eq!(t.marks(), [Mark::Failed, Mark::Failed]);
    assert!(t.v.trail.0[0].1.contains("no ticket T-77"));
    assert!(t.last().contains("not done: T-6"), "{}", t.last());

    // the server refuses
    let mut t = start();
    t.f.fake.fail_with(Some(409), "no token");
    t.run(json!([{"do": "move_ticket", "ticket": "T-6", "to": "queued"}]))
        .await;
    assert_eq!(t.marks(), [Mark::Failed]);
}

#[tokio::test]
async fn a_message_goes_out_only_after_a_yes_and_word_for_word() {
    let text = "Please do this,\nthen that.";
    let plan = json!([{"do": "message_agent", "ticket": "T-1", "text": text}]);
    let mut t = start();
    let mut rx = live_pane(&mut t.f, "T-1", b"");
    t.run(plan.clone()).await;
    assert_eq!(t.asked(), format!("Send to Claude on T-1: \"{text}\"?"));
    assert!(rx.try_recv().is_err(), "nothing is typed before the yes");
    // room talk into the microphone the question opened is no answer
    t.say("and then we had lunch", true).await;
    t.turns(3).await;
    assert!(t.v.question.is_some());
    assert!(rx.try_recv().is_err());
    t.say("Yes.", true).await;
    t.turns(6).await;
    let mut sent = vec![];
    while let Ok(f) = rx.try_recv() {
        if let Frame::Bytes(b) = f {
            sent.push(String::from_utf8(b).unwrap());
        }
    }
    // no bracketed paste here: a line break would have sent half of it
    assert_eq!(sent, ["Please do this, then that.", "\r"]);
    assert_eq!(t.marks(), [Mark::Done]);

    let mut t = start();
    let mut rx = live_pane(&mut t.f, "T-1", b"");
    t.run(plan).await;
    t.say("no", true).await;
    t.turns(6).await;
    assert!(rx.try_recv().is_err());
    assert_eq!(t.marks(), [Mark::Declined]);
}

#[tokio::test]
async fn session_keys_ask_first_and_hidden_characters_never_arrive() {
    let mut t = start();
    let mut rx = live_pane(&mut t.f, "T-1", b"");
    t.run(json!([{"do": "session_keys", "ticket": "T-1", "keys": ["1", "enter"]}]))
        .await;
    assert_eq!(t.asked(), "Press 1, enter in the session of T-1?");
    assert!(rx.try_recv().is_err());

    let mut t = start();
    let _rx = live_pane(&mut t.f, "T-1", b"");
    t.run(json!([{"do": "message_agent", "ticket": "T-1", "text": "a\u{1b}[201~b\u{3}"}]))
        .await;
    assert_eq!(t.asked(), "Send to Claude on T-1: \"a[201~b\"?");
}

#[tokio::test]
async fn a_question_expires_as_a_no_and_dies_with_its_board() {
    let plan = json!([{"do": "message_agent", "ticket": "T-1", "text": "go"}]);
    let mut t = start();
    let mut rx = live_pane(&mut t.f, "T-1", b"");
    t.run(plan.clone()).await;
    t.f.now += Duration::from_secs(31);
    t.turns(1).await;
    assert!(t.v.question.is_none());
    assert!(!t.v.listening(), "the microphone is off again");
    assert_eq!(t.marks(), [Mark::Declined]);

    let mut t2 = start();
    let mut rx2 = live_pane(&mut t2.f, "T-1", b"");
    t2.run(plan).await;
    t2.f.app.board_gen += 1;
    t2.say("yes", true).await;
    t2.turns(6).await;
    assert!(rx.try_recv().is_err() && rx2.try_recv().is_err());
    assert_eq!(t2.marks(), [Mark::Failed]);
}

#[tokio::test]
async fn a_removal_needs_the_strong_yes() {
    let mut t = start();
    t.run(json!([
        {"do": "act", "name": "remove_project", "project": "proj"},
        {"do": "confirm", "box": "remove_project"},
    ]))
    .await;
    assert_eq!(t.asked(), "Remove project proj?");
    assert!(t.f.ui.jobs.is_empty());
    t.say("yes", true).await;
    t.turns(2).await;
    assert!(t.v.question.is_some(), "a plain yes is not enough");
    assert!(t.f.ui.jobs.is_empty());
    t.say("yes, remove it", true).await;
    assert!(matches!(
        t.f.ui.jobs.as_slice(),
        [Job::RemoveProject { project, .. }] if project == "proj"
    ));
}

#[tokio::test]
async fn a_no_gives_the_form_back_as_it_was() {
    let mut t = start();
    t.run(json!([
        {"do": "act", "name": "new_ticket"},
        {"do": "fill", "box": "ticket", "field": "title", "value": "Fix the login"},
        {"do": "fill", "box": "ticket", "field": "priority", "value": "High"},
        {"do": "confirm", "box": "ticket"},
    ]))
    .await;
    assert_eq!(t.asked(), "Create the ticket \"Fix the login\" in proj?");
    assert!(t.press(KeyCode::Char('n')).await);
    let Some(Overlay::Ticket(form)) = &t.f.ui.overlay else {
        panic!("the form is gone")
    };
    assert_eq!(form.title.to_string(), "Fix the login");
    assert!(!form.sending);
    assert!(t.f.fake.calls().is_empty());

    t.run(json!([{"do": "confirm", "box": "ticket"}])).await;
    assert!(t.press(KeyCode::Char('y')).await);
    t.turns(4).await;
    assert!(t.f.fake.calls()[0].starts_with("create "));
    assert!(t.f.ui.overlay.is_none());
}

#[tokio::test]
async fn while_a_question_is_up_no_other_key_reaches_the_app() {
    let mut t = start();
    let _rx = live_pane(&mut t.f, "T-1", b"");
    t.run(json!([{"do": "message_agent", "ticket": "T-1", "text": "go"}]))
        .await;
    for c in [KeyCode::Char('j'), KeyCode::Char('D'), KeyCode::Tab] {
        assert!(t.press(c).await);
    }
    assert!(t.v.taken(), "a paste or a click is no answer");
    assert!(t.v.question.is_some());
}

#[tokio::test]
async fn the_owners_hands_stop_the_steps() {
    let mut t = start();
    t.f.fake.hang_queue.set(true);
    t.v.plan(steps(json!([
        {"do": "go_agent", "ticket": "T-4"},
        {"do": "move_ticket", "ticket": "T-6", "to": "queued"},
    ])));
    t.turns(2).await;
    assert!(t.v.busy(), "T-4 is queued: its agent may still come");
    assert!(!t.press(KeyCode::Char('j')).await, "the key goes on");
    assert!(!t.v.busy());
    assert!(t.last().contains("you took over"));
}

#[tokio::test]
async fn quit_asks() {
    let mut t = start();
    t.run(json!([{"do": "act", "name": "quit"}])).await;
    assert!(!t.f.ui.quit);
    assert_eq!(t.asked(), "Quit millhouse?");
    t.say("yes", true).await;
    assert!(t.f.ui.quit);
}

#[tokio::test]
async fn an_older_utterance_changes_nothing() {
    let mut t = start();
    let f = &mut t.f;
    let actor = Actor { api: &f.fake };
    for ev in [
        Ev::Steps(99, Ok(steps(json!([{"do": "zoom", "part": "board"}])))),
        Ev::Said(99, Ok(Some("quit".into()))),
        Ev::Heard(99, Heard::Nothing),
    ] {
        t.v.event(ev, &actor, &mut f.app, &mut f.layout, &mut f.ui, f.now)
            .await;
    }
    assert!(!t.v.busy() && t.v.note.is_none());
}

#[tokio::test]
async fn a_token_is_only_pasted_and_never_shown_to_claude() {
    // put together here, so that no scanner takes it for a real one
    let token = format!("ghp{}{}", "_", "a1".repeat(18));
    let open = || {
        let mut t = start();
        t.f.ui.overlay = Some(Overlay::Token(TokenBox {
            project: "proj".into(),
            owner_repo: "me/proj".into(),
            link: "https://github.com".into(),
            why: TokenWhy::Missing,
            field: Default::default(),
            state: crate::tui::token_box::TokenState::Idle,
        }));
        t
    };
    let see = |t: &V| {
        crate::tui::voice::context::context(&t.f.app, &t.f.layout, &t.f.ui, true).to_string()
    };
    for s in [
        json!({"do": "fill", "box": "github_token", "field": "token", "value": "x"}),
        json!({"do": "box_keys", "box": "github_token", "keys": ["x"]}),
    ] {
        let mut t = open();
        t.run(json!([s])).await;
        assert_eq!(t.marks(), [Mark::Failed]);
    }
    let mut t = open();
    t.v.clip = Some(token.clone());
    t.run(json!([
        {"do": "paste_token", "box": "github_token"},
        {"do": "confirm", "box": "github_token"},
    ]))
    .await;
    assert!(!see(&t).contains(&token));
    assert!(t.v.trail.0.iter().all(|(_, s)| !s.contains(&token)));
    assert!(
        t.asked().starts_with("Replace the GitHub token"),
        "{}",
        t.asked()
    );
    assert!(t.f.ui.jobs.is_empty());
    t.say("yes, remove it", true).await;
    assert!(t.f.ui.jobs.is_empty(), "the yes of another question");
    t.say("yes, replace it", true).await;
    assert!(matches!(t.f.ui.jobs.as_slice(), [Job::StoreToken { .. }]));
}

/// Whatever Claude answers, nothing that matters is started without a yes.
#[tokio::test]
async fn no_plan_gets_past_the_questions() {
    use crate::tui::voice::reach::{Need, need};
    let acts = [
        "new_ticket",
        "new_project",
        "edit_ticket",
        "edit_playbook",
        "open_ticket",
        "open_step",
        "next_needs_you",
        "next_agent",
        "enter_session",
        "leave_session",
        "hand_back",
        "ask_before_each_step",
        "open_pull_request",
        "open_repository",
        "shell",
        "github_token",
        "claude_token",
        "toolchains",
        "contexts",
        "refresh_agents",
        "remove_project",
        "add_computer",
        "start_server",
        "open_web_page",
        "mcp_panel",
        "key_list",
        "jump_box",
        "reset_view",
        "quit",
    ];
    let boxes = [
        "answer",
        "ticket",
        "project",
        "jump",
        "key_list",
        "github_token",
        "claude_token",
        "remove_project",
        "toolchains",
        "contexts",
        "image",
        "mcp",
        "computer",
        "reader",
    ];
    let keys = ["y", "enter", "x", "r", "b", "d", "o", "a", "ctrl-s", "1"];
    for ticket in ["T-1", "T-2", "T-3", "T-5", "T-6"] {
        for a in acts {
            for end in ["confirm", "keys"] {
                let mut t = start();
                let mut rx = live_pane(&mut t.f, "T-1", b"");
                t.v.clip = Some("text".into());
                t.v.plan(steps(json!([{"do": "act", "name": a, "ticket": ticket}])));
                for round in 0..8 {
                    t.turns(3).await;
                    if t.v.question.is_some() {
                        break;
                    }
                    let b = boxes[..]
                        .iter()
                        .find(|b| {
                            t.f.ui.overlay.as_ref().is_some_and(|o| {
                                json!(crate::tui::voice::boxes::name(o)) == json!(b)
                            })
                        })
                        .copied();
                    let Some(b) = b else { break };
                    let next = if end == "confirm" {
                        json!([{"do": "confirm", "box": b}])
                    } else {
                        json!([{"do": "box_keys", "box": b, "keys": [keys[round % keys.len()]]}])
                    };
                    t.v.plan(steps(next));
                }
                let what = format!("{a} on {ticket}, {end}");
                for j in &t.f.ui.jobs {
                    assert_eq!(need(j).0, Need::Nothing, "{what}");
                }
                assert!(!t.f.ui.quit, "{what}");
                while let Ok(x) = rx.try_recv() {
                    assert!(
                        !matches!(x, Frame::Bytes(_)),
                        "{what} typed into the session"
                    );
                }
                for c in t.f.fake.calls() {
                    for bad in [
                        "answer",
                        "patch",
                        "create",
                        "add_",
                        "save_",
                        "remove_c",
                        "remove_project",
                        "store",
                        "set_toolchains",
                        "image_confirm",
                        "hand_back",
                    ] {
                        assert!(!c.starts_with(bad), "{what}: {c}");
                    }
                }
            }
        }
    }
}

#[test]
fn the_strip_shows_the_whole_question_and_how_to_answer() {
    use ratatui::{Terminal, backend::TestBackend};
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let mut t = start();
    let _rx = live_pane(&mut t.f, "T-1", b"");
    let text = (1..=60).map(|i| format!("word{i}")).collect::<Vec<_>>();
    rt.block_on(t.run(json!([
        {"do": "message_agent", "ticket": "T-1", "text": text.join(" ")}
    ])));
    let shown = |h: u16| {
        let mut term = Terminal::new(TestBackend::new(60, h)).unwrap();
        term.draw(|f| crate::tui::view::voice::draw(f, &t.v, &t.f.app, t.f.now))
            .unwrap();
        term.backend().to_string()
    };
    let s = shown(30);
    assert!(s.contains("word1 ") && s.contains("word60"), "{s}");
    assert!(s.contains("say yes or no"), "{s}");
    let s = shown(8);
    assert!(
        s.contains("more lines") && s.contains("say yes or no"),
        "{s}"
    );
    for h in 0..8 {
        shown(h);
    }
}

fn refused(text: &str) -> Overlay {
    Overlay::PlaybookError {
        computer: "here".into(),
        project: "proj".into(),
        text: text.into(),
        error: "line 1".into(),
        confirm_discard: false,
    }
}

#[tokio::test]
async fn keys_for_one_box_never_reach_the_one_behind_it() {
    let mut t = start();
    t.run(json!([{"do": "act", "name": "new_ticket"}])).await;
    t.f.ui.pending_playbook = Some(refused("mine"));
    t.run(json!([{"do": "box_keys", "box": "ticket", "keys": ["esc", "esc", "d", "y", "d"]}]))
        .await;
    let Some(Overlay::PlaybookError {
        text,
        confirm_discard,
        ..
    }) = &t.f.ui.overlay
    else {
        panic!("the edited text is gone")
    };
    assert_eq!((text.as_str(), *confirm_discard), ("mine", false));
}

#[tokio::test]
async fn a_no_to_a_new_project_keeps_a_refused_playbook() {
    let mut t = start();
    t.run(json!([
        {"do": "act", "name": "new_project"},
        {"do": "fill", "box": "project", "field": "name", "value": "fresh"},
        {"do": "fill", "box": "project", "field": "clone_url", "value": "git@github.com:me/{name}.git"},
    ]))
    .await;
    if !matches!(t.f.ui.overlay, Some(Overlay::Project(_))) {
        panic!("{:?}", t.v.trail.0);
    }
    t.f.ui.pending_playbook = Some(refused("mine"));
    t.run(json!([{"do": "confirm", "box": "project"}])).await;
    assert!(
        t.asked().starts_with("Create project fresh"),
        "{}",
        t.asked()
    );
    t.f.ui.open_pending();
    t.say("no", true).await;
    assert!(matches!(t.f.ui.overlay, Some(Overlay::Project(_))));
    assert!(t.f.ui.pending_playbook.is_some());
}

#[tokio::test]
async fn a_yes_after_the_board_changed_gives_the_form_back() {
    let mut t = start();
    t.run(json!([
        {"do": "act", "name": "new_ticket"},
        {"do": "fill", "box": "ticket", "field": "title", "value": "x"},
        {"do": "confirm", "box": "ticket"},
    ]))
    .await;
    t.f.app.board_gen += 1;
    t.say("yes", true).await;
    assert!(t.f.ui.jobs.is_empty());
    assert!(matches!(&t.f.ui.overlay, Some(Overlay::Ticket(f)) if !f.sending));
}

#[tokio::test]
async fn a_number_sends_that_choice_after_a_yes() {
    let mut t = start();
    t.f.ui.overlay = Some(Overlay::Answer(AnswerBox {
        ticket: "T-2".into(),
        question: "which?".into(),
        choices: vec!["red".into(), "blue".into()],
        editor: Editor::new(),
        error: None,
        sending: false,
    }));
    t.run(json!([{"do": "box_keys", "box": "answer", "keys": ["2"]}]))
        .await;
    assert_eq!(t.asked(), "Answer T-2: \"blue\"?");
    t.say("yes", true).await;
    t.turns(3).await;
    assert_eq!(t.f.fake.calls(), ["answer T-2 blue"]);
}

#[tokio::test]
async fn a_key_for_the_mcp_panel_waits_until_it_is_taken() {
    let mut t = start();
    t.v.plan(steps(json!([
        {"do": "act", "name": "mcp_panel"},
        {"do": "box_keys", "box": "mcp", "keys": ["r"]},
    ])));
    t.turns(3).await;
    assert!(
        t.v.busy() && t.v.question.is_none(),
        "the panel still reads"
    );
    let Some(Overlay::Mcp(p)) = &mut t.f.ui.overlay else {
        panic!("no panel")
    };
    p.blocks[p.sel].busy = false;
    t.turns(2).await;
    assert!(t.asked().starts_with("Register millhouse"), "{}", t.asked());
}

#[tokio::test]
async fn a_message_goes_to_the_boards_computer() {
    let mut t = start();
    let mut rx = live_pane(&mut t.f, "T-1", b"");
    t.f.app.computer = "mini".into();
    // this Mac is listed first and has an agent on a ticket of the same name
    use crate::computers::overview::{AgentSummary, LinkState, Summary};
    let mut mac = Summary::idle(crate::computers::this_computer());
    mac.state = LinkState::Local;
    mac.agents = vec![AgentSummary {
        ticket: "T-1".into(),
        project: "proj".into(),
        title: "another".into(),
        status: Status::Working,
        since: "2026-01-01T00:00:00Z".into(),
        step: None,
        index: None,
        total: None,
        attempt: None,
        claude: true,
        has_session: true,
    }];
    let mut mini = Summary::idle("mini");
    mini.state = LinkState::Connected;
    t.f.app.overview = vec![mac, mini];
    t.run(json!([{"do": "message_agent", "ticket": "T-1", "text": "go"}]))
        .await;
    assert_eq!(t.asked(), "Send to Claude on T-1 (mini): \"go\"?");
    assert!(rx.try_recv().is_err());
}

#[tokio::test]
async fn the_question_hides_nothing_of_the_text() {
    use ratatui::{Terminal, backend::TestBackend};
    let mut t = start();
    let _rx = live_pane(&mut t.f, "T-1", b"");
    let wide = "\u{6f22}".repeat(96);
    t.run(json!([{"do": "message_agent", "ticket": "T-1",
        "text": format!("{wide}\u{200b}\u{202e}\u{e0041}end")}]))
        .await;
    assert!(t.asked().ends_with(&format!("{wide}end\"?")));
    let mut term = Terminal::new(TestBackend::new(60, 30)).unwrap();
    term.draw(|f| crate::tui::view::voice::draw(f, &t.v, &t.f.app, t.f.now))
        .unwrap();
    let seen = term
        .backend()
        .buffer()
        .content()
        .iter()
        .filter(|c| c.symbol() == "\u{6f22}")
        .count();
    assert_eq!(seen, 96);
}

/// The owner's own words: close both pull requests, and afterwards move the tickets.
#[tokio::test]
async fn steps_wait_until_the_agents_are_done() {
    let mut t = start();
    t.f.app.ticket = None;
    let mut five = ticket("T-5", "t", Status::InReview);
    let mut six = ticket("T-6", "t", Status::InReview);
    for x in [&mut five, &mut six] {
        x.pr_url = Some("https://github.com/a/b/pull/1".into());
        x.project = Some("proj".into());
    }
    t.f.app.set_tickets(vec![five, six]);
    with_sessions(&mut t.f, &["T-5"]);
    let mut rx = live_pane(&mut t.f, "T-5", b"");
    // before the message it is idle at 10; then it works, stops for a moment, and stops
    *t.f.fake.turns.borrow_mut() = vec![
        (true, 10),
        (true, 10),
        (true, 10),
        (false, 20),
        (true, 30),
        (false, 40),
        (true, 50),
    ];
    t.run(json!([
        {"do": "message_agent", "ticket": "T-5", "text": "close the pull request"},
        {"do": "wait_agent", "ticket": "T-5"},
        {"do": "move_ticket", "ticket": "T-5", "to": "done"},
        {"do": "move_ticket", "ticket": "T-6", "to": "done"},
    ]))
    .await;
    assert!(t.asked().contains("close the pull request"));
    assert!(rx.try_recv().is_err());
    t.say("yes", true).await;
    t.turns(10).await;
    assert!(!t.v.busy(), "nothing is held up meanwhile");
    assert_eq!(t.v.waiting().len(), 1, "{:?}", t.v.trail.0);
    // keys do not end the wait
    assert!(!t.press(KeyCode::Char('j')).await);
    let moved = |t: &V| t.f.fake.calls().iter().any(|c| c.starts_with("set_status"));
    t.turns(125).await;
    assert!(!moved(&t), "{:?}", t.f.fake.calls());
    t.turns(100).await;
    let calls = t.f.fake.calls();
    assert!(
        calls.ends_with(&["set_status T-5 Done".into(), "set_status T-6 Done".into()]),
        "{calls:?}"
    );
    assert_eq!(t.marks(), [Mark::Done; 3]);
    assert!(t.v.waiting().is_empty());
}

#[tokio::test]
async fn a_wait_ends_when_the_agent_needs_the_owner_or_the_owner_says_stop() {
    let plan = json!([
        {"do": "wait_agent", "ticket": "T-1"},
        {"do": "move_ticket", "ticket": "T-6", "to": "queued"},
    ]);
    let mut t = start();
    t.run(plan.clone()).await;
    assert_eq!(t.v.waiting().len(), 1);
    assert!(
        t.f.fake.calls().is_empty(),
        "a working ticket needs no look"
    );
    t.say("stop", false).await;
    assert!(t.v.waiting().is_empty());

    let mut t = start();
    t.run(plan).await;
    store(&mut t.f.app, ticket("T-1", "t", Status::NeedsYou));
    t.turns(3).await;
    assert!(t.v.waiting().is_empty());
    assert!(t.last().contains("needs you"), "{}", t.last());
    assert!(t.last().contains("not done: T-6"), "{}", t.last());
    assert!(t.f.fake.calls().is_empty());
}

/// An old server cannot say when an agent is done: nothing is sent that the rest depends on.
#[tokio::test]
async fn nothing_is_sent_when_its_end_cannot_be_seen() {
    let mut t = start();
    let mut rx = live_pane(&mut t.f, "T-1", b"");
    t.f.fake.fail_with(Some(404), "no such route");
    t.run(json!([
        {"do": "message_agent", "ticket": "T-1", "text": "go"},
        {"do": "wait_agent", "ticket": "T-1"},
    ]))
    .await;
    t.say("yes", true).await;
    t.turns(5).await;
    assert!(rx.try_recv().is_err());
    assert!(t.v.trail.0[0].1.contains("restart"), "{:?}", t.v.trail.0);
}

#[tokio::test]
async fn a_question_of_claudes_can_be_answered() {
    let plan = json!([{"do": "ask", "text": "T-1 or T-2?"}]);
    for how in ["say", "key", "no", "say no"] {
        let mut t = start();
        t.run(plan.clone()).await;
        assert!(t.v.asks() && t.v.listening(), "the microphone opens for it");
        let sees = t.v.sees(false, &t.f.app, &t.f.layout, &t.f.ui);
        assert_eq!(sees["you_asked"], "T-1 or T-2?");
        match how {
            "say" => t.say("yes", false).await,
            "key" => {
                assert!(t.press(KeyCode::Char('y')).await);
            }
            "no" => {
                assert!(t.press(KeyCode::Char('n')).await);
            }
            _ => t.say("no", false).await,
        }
        let answered = matches!(how, "say" | "key");
        assert_eq!(t.v.state_text(), answered.then_some("understanding..."));
        assert_eq!(t.v.asks(), answered, "{how}");
        assert_eq!(t.v.note.is_some(), answered, "{how}");
    }
    // it does not stay for ever
    let mut t = start();
    t.run(plan).await;
    t.press(KeyCode::Char('x')).await;
    assert!(!t.v.asks());
}

/// Claude is told what ran of the same utterance, with the text that was sent.
#[tokio::test]
async fn looking_again_knows_what_is_done() {
    let mut t = start();
    let _rx = live_pane(&mut t.f, "T-1", b"");
    t.run(json!([
        {"do": "message_agent", "ticket": "T-1", "text": "close it"},
        {"do": "look_again", "rest": "move it"},
    ]))
    .await;
    t.say("yes", true).await;
    t.turns(10).await;
    assert_eq!(t.v.state_text(), Some("understanding..."));
    let sees = t.v.sees(true, &t.f.app, &t.f.layout, &t.f.ui);
    assert_eq!(
        sees["already_done"],
        json!([["done", "message the agent on T-1", {"text": "close it"}]])
    );
}

#[tokio::test]
async fn the_microphone_is_open_only_while_millhouse_is_in_front() {
    let corner = |t: &V| t.v.corner(&t.f.app).unwrap();
    let mut t = start();
    t.v = Voice::test_open();
    t.turns(1).await;
    assert!(corner(&t).0 && corner(&t).1.contains("mic on"));
    assert!(
        !t.v.holds_boxes() && !t.v.visible(t.f.now),
        "no strip for it"
    );
    t.f.app.focused = Some(false);
    t.turns(1).await;
    assert!(!corner(&t).0, "{:?}", corner(&t));
    t.f.app.focused = Some(true);
    t.turns(1).await;
    assert!(corner(&t).0);
    // the key and the words mute it, the key opens it again
    let key = KeyEvent::new(KeyCode::Char('\\'), KeyModifiers::CONTROL);
    for how in ["key", "words"] {
        if how == "key" {
            let f = &mut t.f;
            let actor = Actor { api: &f.fake };
            t.v.key(key, &actor, &mut f.app, &mut f.layout, &mut f.ui, f.now)
                .await;
        } else {
            t.say("Stop listening.", false).await;
        }
        t.turns(2).await;
        assert!(!corner(&t).0 && corner(&t).1.contains("muted"), "{how}");
        // also while a question waits
        t.v.plan(steps(json!([{"do": "act", "name": "quit"}])));
        t.turns(2).await;
        assert!(t.v.question.is_some() && !t.v.listening(), "{how}");
        t.press(KeyCode::Char('n')).await;
        let f = &mut t.f;
        let actor = Actor { api: &f.fake };
        t.v.key(key, &actor, &mut f.app, &mut f.layout, &mut f.ui, f.now)
            .await;
        t.turns(1).await;
        assert!(corner(&t).0, "{how}");
    }
}

#[tokio::test]
async fn what_others_say_changes_nothing() {
    let mut t = start();
    t.v = Voice::test_open();
    t.run(json!([{"do": "answer", "text": "two agents work"}]))
        .await;
    let before = t.v.note.clone();
    assert!(before.is_some());
    t.v.overheard("see you at lunch", steps(json!([{"do": "ignore"}])));
    t.turns(3).await;
    assert_eq!(t.v.note, before);
    assert!(t.v.said.is_none() && t.v.trail.0.is_empty());
    // meant for millhouse: it takes the screen and runs
    t.v.overheard(
        "zoom the board",
        steps(json!([{"do": "zoom", "part": "board"}])),
    );
    t.turns(2).await;
    assert_eq!(t.v.said.as_deref(), Some("zoom the board"));
    assert_eq!(t.f.layout.zoom, Some(Part::Board));
    // what matters still asks
    t.v.overheard("quit", steps(json!([{"do": "act", "name": "quit"}])));
    t.turns(2).await;
    assert!(!t.f.ui.quit && t.v.question.is_some());
}

/// "yes", said before a second question came up, is no answer to it.
#[tokio::test]
async fn a_yes_answers_only_a_question_it_came_after() {
    let mut t = start();
    t.v = Voice::test_open();
    let mut rx = live_pane(&mut t.f, "T-1", b"");
    let m = |s: &str| json!({"do": "message_agent", "ticket": "T-1", "text": s});
    t.run(json!([m("one"), m("two")])).await;
    assert!(t.asked().contains("one"));
    let first = t.v.mic().expect("it hears the answer");
    t.v.talk();
    t.turns(10).await;
    assert_eq!(t.v.mic(), Some(first));
    t.press(KeyCode::Char('y')).await;
    assert_eq!(t.v.mic(), None, "what it heard is gone");
    t.turns(2).await;
    let between = t.v.mic().expect("open again");
    t.v.talk();
    t.turns(5).await;
    assert!(t.asked().contains("two"));
    assert!(t.v.mic().is_some_and(|n| n > between));
    // the old recording's end counts for nothing
    let f = &mut t.f;
    let actor = Actor { api: &f.fake };
    let old = Ev::Open(between, Heard::Speech(vec![1; 16_000], None));
    t.v.event(old, &actor, &mut f.app, &mut f.layout, &mut f.ui, f.now)
        .await;
    assert!(t.asked().contains("two"));
    while let Ok(f) = rx.try_recv() {
        if let Frame::Bytes(b) = f {
            assert!(!String::from_utf8_lossy(&b).contains("two"));
        }
    }
}

/// The owner types something else when a question comes up.
#[tokio::test]
async fn a_question_takes_no_key_while_the_owner_types() {
    let mut t = start();
    t.v.plan(steps(json!([{"do": "act", "name": "quit"}])));
    t.turns(1).await;
    for _ in 0..8 {
        assert!(t.press(KeyCode::Enter).await);
        t.turns(5).await;
    }
    assert!(!t.f.ui.quit && t.v.question.is_some());
    t.turns(5).await;
    t.press(KeyCode::Enter).await;
    assert!(t.f.ui.quit);

    // one of Claude's: the key goes where it was meant to
    let mut t = start();
    t.v.plan(steps(json!([{"do": "ask", "text": "which?"}])));
    t.turns(1).await;
    assert!(t.v.asks() && !t.press(KeyCode::Char('n')).await);
}

#[tokio::test]
async fn the_key_mutes_also_while_somebody_talks() {
    let mut t = start();
    t.v = Voice::test_open();
    t.turns(1).await;
    t.v.talk();
    assert!(t.v.corner(&t.f.app).unwrap().1.contains("hearing you"));
    let key = KeyEvent::new(KeyCode::Char('\\'), KeyModifiers::CONTROL);
    let f = &mut t.f;
    let actor = Actor { api: &f.fake };
    t.v.key(key, &actor, &mut f.app, &mut f.layout, &mut f.ui, f.now)
        .await;
    assert_eq!(t.v.mic(), None);
    t.turns(5).await;
    assert!(t.v.corner(&t.f.app).unwrap().1.contains("muted"));
}

/// No microphone opens behind another window, and the question waits for the owner.
#[tokio::test]
async fn a_question_waits_while_another_window_is_in_front() {
    let quit = json!([{"do": "act", "name": "quit"}]);
    let mut t = start();
    t.f.app.focused = Some(false);
    t.v.plan(steps(quit.clone()));
    t.turns(600).await;
    assert!(t.v.question.is_some() && !t.v.listening());
    t.f.app.focused = Some(true);
    t.turns(1).await;
    assert!(t.v.listening());
    t.f.app.focused = Some(false);
    t.turns(1).await;
    assert!(!t.v.listening(), "it closes with the window");
    t.f.app.focused = Some(true);
    t.turns(310).await;
    assert!(t.v.question.is_none() && !t.f.ui.quit, "then it is a no");

    // open: a yes that is not enough opens no second microphone
    let mut t = start();
    t.v = Voice::test_open();
    t.v.plan(steps(json!([
        {"do": "act", "name": "remove_project", "project": "proj"},
        {"do": "confirm", "box": "remove_project"},
    ])));
    t.turns(5).await;
    t.say("yes", true).await;
    t.turns(2).await;
    assert!(!t.v.listening());
}

/// A message to an agent that needs the owner: the board says so a while longer.
#[tokio::test]
async fn a_wait_outlives_an_old_status_and_a_server_that_restarts() {
    let mut t = start();
    with_sessions(&mut t.f, &["T-1"]);
    let _rx = live_pane(&mut t.f, "T-1", b"");
    store(&mut t.f.app, ticket("T-1", "t", Status::NeedsYou));
    *t.f.fake.turns.borrow_mut() = vec![(true, 10), (true, 10), (true, 10), (false, 20)];
    t.run(json!([
        {"do": "message_agent", "ticket": "T-1", "text": "take B"},
        {"do": "wait_agent", "ticket": "T-1"},
        {"do": "move_ticket", "ticket": "T-6", "to": "queued"},
    ]))
    .await;
    t.say("yes", true).await;
    t.turns(40).await;
    assert_eq!(t.v.waiting().len(), 1, "{:?}", t.v.trail.0);
    for _ in 0..5 {
        t.f.fake.fail_with(Some(500), "down");
        t.turns(31).await;
    }
    assert_eq!(t.v.waiting().len(), 1, "{:?}", t.v.trail.0);
    store(&mut t.f.app, ticket("T-1", "t", Status::InReview));
    *t.f.fake.turns.borrow_mut() = vec![(true, 50)];
    t.turns(100).await;
    assert!(t.f.fake.calls().contains(&"queue T-6".into()));
}

/// Steps that leave the session wait until the owner has left it; others run.
#[tokio::test]
async fn what_waited_does_not_pull_the_owner_out_of_a_session() {
    for (step, runs) in [
        (json!({"do": "go_ticket", "ticket": "T-6"}), false),
        (
            json!({"do": "move_ticket", "ticket": "T-6", "to": "queued"}),
            true,
        ),
    ] {
        let mut t = start();
        let _rx = live_pane(&mut t.f, "T-5", b"");
        store(&mut t.f.app, ticket("T-5", "t", Status::InReview));
        *t.f.fake.turns.borrow_mut() = vec![(true, 50)];
        t.run(json!([{"do": "wait_agent", "ticket": "T-5"}, step]))
            .await;
        t.f.app.in_session = true;
        t.turns(100).await;
        assert!(t.f.app.in_session);
        assert_eq!(t.v.waiting().is_empty(), runs, "{:?}", t.v.waiting());
        if !runs {
            assert!(t.v.waiting()[0].contains("when you leave the session"));
            t.f.app.in_session = false;
            t.turns(40).await;
            assert!(t.v.waiting().is_empty());
        }
    }
}

fn details_text(t: &V) -> String {
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(160, 50)).unwrap();
    term.draw(|f| {
        crate::tui::view::draw(f, &t.f.app, &t.f.layout);
    })
    .unwrap();
    let b = term.backend().buffer().clone();
    b.content().iter().map(|c| c.symbol()).collect()
}

/// "Open the ticket one details", with the projects part used last.
#[tokio::test]
async fn the_details_are_those_of_what_was_just_gone_to() {
    let ticket_details = [
        json!([{"do": "go_ticket", "ticket": "T-6"}, {"do": "zoom", "part": "details"}]),
        json!([{"do": "go_ticket", "ticket": "T-6"}, {"do": "focus", "part": "details"}]),
        json!([{"do": "go_ticket", "ticket": "T-6"}, {"do": "show", "part": "details"}]),
        json!([{"do": "act", "name": "open_ticket", "ticket": "T-6"}]),
    ];
    for plan in ticket_details {
        let mut t = start();
        t.f.layout.focus = Part::Left;
        t.turns(1).await;
        assert!(t.f.app.details_project);
        t.run(plan.clone()).await;
        assert!(!t.f.app.details_project, "{plan}");
        assert_eq!(t.f.app.ticket.as_deref(), Some("T-6"));
        t.f.layout.zoom = Some(Part::Details);
        assert!(details_text(&t).contains("title T-6"), "{plan}");
    }
    // a project has details too
    let mut t = start();
    t.f.app.ticket = Some("T-1".into());
    t.run(json!([{"do": "go_project", "project": "other"}, {"do": "zoom", "part": "details"}]))
        .await;
    assert!(details_text(&t).contains("project other"));
    // also when it was gone to a while ago
    let mut t = start();
    t.run(json!([{"do": "go_project", "project": "other"}]))
        .await;
    t.run(json!([{"do": "zoom", "part": "details"}])).await;
    assert!(details_text(&t).contains("project other"));
}

#[tokio::test]
async fn the_repository_page_opens_whatever_the_provider() {
    let set = |t: &mut V| {
        t.f.app.set_projects(vec![
            json!({"name": "proj", "context": "work", "repo_url": "git@gitlab.com:team/proj.git"}),
            json!({"name": "other", "context": "work", "repo_url": "https://github.com/me/other.git"}),
        ]);
        t.f.app.ticket = Some("T-1".into());
    };
    for (step, want) in [
        (
            json!({"do": "act", "name": "open_repository"}),
            "https://gitlab.com/team/proj",
        ),
        (
            json!({"do": "act", "name": "open_repository", "project": "other"}),
            "https://github.com/me/other",
        ),
        (
            json!({"do": "act", "name": "open_repository", "ticket": "T-9"}),
            "https://github.com/me/other",
        ),
    ] {
        let mut t = start();
        set(&mut t);
        t.v.plan(steps(json!([step])));
        t.turns(1).await;
        if crate::tui::actions::opens_links() {
            assert_eq!(t.f.ui.jobs, [Job::OpenRepo { url: want.into() }]);
            assert_eq!(t.marks(), [Mark::Done]);
        } else {
            assert!(t.last().contains(want), "{}", t.last());
        }
        assert_eq!(
            t.f.app.ticket.as_deref(),
            Some("T-1"),
            "the selection stays"
        );
    }
    // without one it says so, and the key does the same
    let mut t = start();
    t.run(json!([{"do": "act", "name": "open_repository"}]))
        .await;
    assert_eq!(t.marks(), [Mark::Failed]);
    assert!(t.last().contains("no repository"), "{}", t.last());
    set(&mut t);
    t.f.key(KeyCode::Char('O')).await;
    assert!(
        t.f.flash()
            .unwrap()
            .contains("https://gitlab.com/team/proj")
    );
}

/// The jump box shows one project also when the board showed all of them.
#[tokio::test]
async fn a_project_gone_to_is_the_one_on_the_board() {
    let mut f = fix();
    f.app.whole = true;
    f.app.project = None;
    f.key(KeyCode::Char(':')).await;
    for c in "other".chars() {
        f.key(KeyCode::Char(c)).await;
    }
    f.key(KeyCode::Enter).await;
    assert_eq!(f.app.project.as_deref(), Some("other"));
    assert!(!f.app.whole);
}

/// Away from the agents part, no key goes into the session any more.
#[tokio::test]
async fn going_elsewhere_leaves_the_session() {
    for step in [
        json!({"do": "zoom", "part": "board"}),
        json!({"do": "go_ticket", "ticket": "T-1"}),
        json!({"do": "go_project", "project": "proj"}),
        json!({"do": "search", "text": "title"}),
        json!({"do": "act", "name": "next_needs_you"}),
        json!({"do": "act", "name": "open_pull_request", "ticket": "T-1"}),
    ] {
        let mut t = start();
        with_sessions(&mut t.f, &["T-1"]);
        let _rx = live_pane(&mut t.f, "T-1", b"");
        t.f.app.ticket = Some("T-1".into());
        t.f.app.in_session = true;
        t.run(json!([step])).await;
        assert_ne!(t.f.layout.focus, Part::Live, "{step}");
        assert!(!t.f.app.in_session, "{step}");
    }
}

/// A search that hides the ticket is over when the owner goes to it.
#[tokio::test]
async fn a_ticket_gone_to_is_on_the_board() {
    let mut t = start();
    t.f.app.search = Some("T-1".into());
    t.run(json!([{"do": "go_ticket", "ticket": "T-6"}])).await;
    assert_eq!(t.f.app.search, None);
    t.f.app.search = Some("T-6".into());
    t.run(json!([{"do": "go_ticket", "ticket": "T-6"}])).await;
    assert_eq!(t.f.app.search.as_deref(), Some("T-6"));
}

/// Steps said in one breath end where the same steps end said one by one.
#[tokio::test]
async fn steps_in_one_go_are_the_steps_one_by_one() {
    let all: Vec<Value> = [
        json!({"do": "go_ticket", "ticket": "T-6"}),
        json!({"do": "go_ticket", "ticket": "T-9"}),
        json!({"do": "go_agent", "ticket": "T-1"}),
        json!({"do": "go_project", "project": "other"}),
        json!({"do": "go_project", "project": "proj"}),
        json!({"do": "focus", "part": "projects"}),
        json!({"do": "focus", "part": "details"}),
        json!({"do": "zoom", "part": "details"}),
        json!({"do": "zoom", "part": "board"}),
        json!({"do": "zoom", "part": "agents"}),
        json!({"do": "zoom"}),
        json!({"do": "hide", "part": "details"}),
        json!({"do": "hide", "part": "board"}),
        json!({"do": "show", "part": "details"}),
        json!({"do": "select", "direction": "down"}),
        json!({"do": "select", "direction": "right"}),
        json!({"do": "scroll", "part": "details", "direction": "down", "count": 2}),
        json!({"do": "search", "text": "T-6"}),
        json!({"do": "act", "name": "open_ticket", "ticket": "T-8"}),
        json!({"do": "act", "name": "open_ticket"}),
        json!({"do": "act", "name": "next_needs_you"}),
        json!({"do": "act", "name": "next_agent"}),
        json!({"do": "act", "name": "edit_ticket", "ticket": "T-6"}),
        json!({"do": "act", "name": "reset_view"}),
    ]
    .into();
    let begin = |from: Part| {
        let mut t = start();
        with_sessions(&mut t.f, &["T-1", "T-2", "T-5"]);
        let _ = live_pane(&mut t.f, "T-1", b"");
        t.f.app.ticket = Some("T-1".into());
        t.f.layout.focus = from;
        t
    };
    let seen = |t: &V| {
        let (a, l) = (&t.f.app, &t.f.layout);
        // typed keys go into the session only where it is looked at
        assert!(!a.in_session || l.focus == Part::Live);
        format!(
            "{:?} {:?} {:?} {:?} {:?} project details: {} scroll {} step {:?} {:?} {:?}",
            l.focus,
            l.zoom,
            a.project,
            a.ticket,
            a.agent_sel,
            a.details_project,
            a.details_scroll,
            a.details_step,
            a.search,
            t.f.ui.overlay.as_ref().map(crate::tui::voice::boxes::name),
        )
    };
    for from in [Part::Left, Part::Board, Part::Live] {
        for a in &all {
            for b in &all {
                let mut one = begin(from);
                one.turns(1).await;
                one.v.plan(steps(json!([a, b])));
                one.turns(4).await;
                let mut two = begin(from);
                two.turns(1).await;
                two.v.plan(steps(json!([a])));
                two.turns(4).await;
                if two.marks().contains(&Mark::Failed) {
                    continue;
                }
                two.v.plan(steps(json!([b])));
                two.turns(4).await;
                assert_eq!(seen(&one), seen(&two), "{from:?}: {a} {b}");
            }
        }
    }
}

#[tokio::test]
async fn the_web_page_opens_by_voice_and_from_the_jump_box() {
    let mut t = start();
    t.v.plan(steps(json!([{"do": "act", "name": "open_web_page"}])));
    t.turns(2).await;
    assert_eq!(t.f.ui.jobs, [Job::OpenWeb]);
    assert_eq!(t.marks(), [Mark::Done]);
    let names = crate::tui::forms::commands(&t.f.app, &t.f.layout);
    assert!(names.iter().any(|(_, n, _)| n == "open the web page"));
}

/// A made-up board for the live check.
fn live_board() -> V {
    let mut t = start();
    t.f.app.set_projects(vec![
        json!({"name": "elyria", "context": "personal"}),
        json!({"name": "paper-trail", "context": "work"}),
    ]);
    let mk = |id: &str, title: &str, s: Status| {
        let mut x = ticket(id, title, s);
        x.project = id.split_once('/').map(|(p, _)| p.to_string());
        x
    };
    let review = |id: &str, title: &str| {
        let mut x = mk(id, title, Status::InReview);
        x.pr_url = Some("https://github.com/a/b/pull/1".into());
        x
    };
    t.f.app.set_tickets(vec![
        mk("elyria/T-0003", "Save the game on exit", Status::Working),
        mk(
            "elyria/T-0007",
            "Inventory screen flickers",
            Status::NeedsYou,
        ),
        mk("elyria/T-0012", "Sound volume setting", Status::Backlog),
        mk(
            "paper-trail/T-0001",
            "Import of old invoices",
            Status::Backlog,
        ),
        review("paper-trail/T-0004", "Sort by date"),
        review("paper-trail/T-0005", "Print view"),
    ]);
    with_sessions(
        &mut t.f,
        &["elyria/T-0003", "paper-trail/T-0004", "paper-trail/T-0005"],
    );
    t.f.app.project = Some("paper-trail".into());
    t.f.app.ticket = Some("paper-trail/T-0001".into());
    t
}

/// A voice with a microphone that plays a sound, and programs that say what they are told.
struct Hearing {
    t: V,
    rx: tokio::sync::mpsc::UnboundedReceiver<Ev>,
    dir: tempfile::TempDir,
}

const LOUD: f32 = 0.2;

/// `parts`: seconds and loudness, one after the other.
fn sound(parts: &[(f32, f32)]) -> Vec<i16> {
    let one = |(secs, loud): &(f32, f32)| {
        let n = (secs * 16_000.0) as usize;
        let loud = loud * 32767.0;
        (0..n).map(move |i| ((i as f32 * 0.2).sin() * loud) as i16)
    };
    parts.iter().flat_map(one).collect()
}

impl Hearing {
    /// `said`: what speech to text writes. Claude needs 0.3 s and then does not end.
    fn new(said: &str, steps: Value, parts: &[(f32, f32)]) -> Hearing {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path().display().to_string();
        let answer = json!({"type": "result", "structured_output": {"steps": steps}});
        std::fs::write(dir.path().join("said"), said).unwrap();
        std::fs::write(dir.path().join("answer"), format!("{answer}\n")).unwrap();
        let program = |name: &str, body: &str| {
            let p = dir.path().join(name);
            std::fs::write(&p, format!("#!/bin/sh\ncd '{d}'\n{body}\n")).unwrap();
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o700)).unwrap();
            p
        };
        let whisper = crate::voice::transcribe::Whisper {
            program: program("whisper", "echo x >> written; cat said"),
            model: "m".into(),
            language: "en".into(),
            server: None,
        };
        let claude = crate::voice::understand::Understand {
            claude: program(
                "claude",
                "echo $$ >> pids; read x; echo \"$x\" >> asked; sleep 0.3; cat answer; exec sleep 30",
            ),
            model: "m".into(),
            boxes: "",
        };
        let (mut v, rx) = Voice::test_programs(whisper, claude);
        v.sound = Some(sound(parts));
        let mut t = start();
        t.v = v;
        t.f.app.focused = Some(true);
        Hearing { t, rx, dir }
    }

    fn lines(&self, file: &str) -> Vec<String> {
        let s = std::fs::read_to_string(self.dir.path().join(file)).unwrap_or_default();
        s.lines().map(String::from).collect()
    }

    /// The UI loop for real, until `done` or `secs` are over; the seconds it took.
    async fn until(&mut self, secs: f32, done: impl Fn(&Hearing) -> bool) -> Option<f32> {
        let began = Instant::now();
        while began.elapsed().as_secs_f32() < secs {
            self.t.f.now = Instant::now();
            self.t.turns(1).await;
            if let Ok(Some(ev)) =
                tokio::time::timeout(Duration::from_millis(20), self.rx.recv()).await
            {
                let f = &mut self.t.f;
                let actor = Actor { api: &f.fake };
                let (l, u) = (&mut f.layout, &mut f.ui);
                self.t
                    .v
                    .event(ev, &actor, &mut f.app, l, u, Instant::now())
                    .await;
            }
            if done(self) {
                return Some(began.elapsed().as_secs_f32());
            }
        }
        None
    }

    /// No program it started is left.
    async fn all_ended(&mut self) -> bool {
        let pids: Vec<i32> = self
            .lines("pids")
            .iter()
            .map(|p| p.parse().unwrap())
            .collect();
        let gone = |p: &i32| unsafe { libc::kill(*p, 0) } != 0;
        self.until(3.0, |_| pids.iter().all(gone)).await.is_some()
    }
}

fn zooms() -> Value {
    json!([{"do": "zoom", "part": "board"}])
}

/// The steps run when the silence is over: writing down and understanding went on meanwhile,
/// and nothing of it showed.
#[tokio::test(flavor = "multi_thread")]
async fn the_silence_is_used_to_understand() {
    let mut h = Hearing::new("Make the board big.", zooms(), &[(0.5, LOUD)]);
    let ahead = h.until(2.2, |h| !h.lines("asked").is_empty()).await;
    assert!(ahead.is_some_and(|s| s < 1.9), "{ahead:?}");
    assert!(
        h.until(0.5, |h| h.t.f.layout.zoom.is_some())
            .await
            .is_none()
    );
    assert!(!h.t.v.visible(Instant::now()) && h.t.v.said.is_none());
    let took = h.until(5.0, |h| h.t.f.layout.zoom.is_some()).await;
    assert!(took.is_some(), "{:?}", h.t.v.note);
    assert_eq!(h.t.v.said.as_deref(), Some("Make the board big."));
    assert_eq!((h.lines("written").len(), h.lines("asked").len()), (1, 1));
    assert!(h.lines("asked")[0].contains("open_microphone"));
    assert!(h.all_ended().await);
}

/// Going somewhere needs neither Claude nor the silence, and what the owner says next is heard.
#[tokio::test(flavor = "multi_thread")]
async fn going_somewhere_is_quick() {
    let parts = [(0.5, LOUD)];
    let mut h = Hearing::new("Show me the details, and then zoom them.", zooms(), &parts);
    let took = h.until(4.0, |h| h.t.f.layout.zoom.is_some()).await;
    assert!(took.is_some_and(|s| s < 1.6), "{took:?}");
    assert_eq!(h.t.f.layout.zoom, Some(Part::Details));
    assert_eq!(h.t.marks(), [Mark::Done, Mark::Done]);
    assert!(h.lines("asked").is_empty());
    assert!(h.until(1.0, |h| h.t.v.mic().is_some()).await.is_some());
    assert!(h.all_ended().await);

    // the owner types to an agent: somebody else may have said it
    let mut h = Hearing::new("Show me the details.", json!([{"do": "ignore"}]), &parts);
    h.t.f.app.in_session = true;
    let focus = h.t.f.layout.focus;
    assert!(
        h.until(5.0, |h| !h.lines("asked").is_empty())
            .await
            .is_some()
    );
    h.until(2.5, |_| false).await;
    assert!(h.t.f.app.in_session && h.t.f.layout.focus == focus);

    // an open box, or a question of Claude's: the words may be for that
    let mut h = Hearing::new("Show me the details.", zooms(), &parts);
    h.t.f.ui.overlay = Some(Overlay::RemoveComputer(
        crate::tui::computer_box::RemoveComputerBox::new("other"),
    ));
    h.t.v.close_mic();
    assert!(
        h.until(5.0, |h| !h.lines("asked").is_empty())
            .await
            .is_some()
    );
}

/// The owner goes on after a pause: what was understood of the first half is thrown away.
#[tokio::test(flavor = "multi_thread")]
async fn half_an_utterance_has_no_effect() {
    let parts = [(0.5, LOUD), (1.4, 0.0), (0.5, LOUD)];
    let mut h = Hearing::new("Make the board big.", zooms(), &parts);
    assert!(
        h.until(2.2, |h| h.lines("asked").len() == 1)
            .await
            .is_some()
    );
    let first = h.lines("pids")[0].parse::<i32>().unwrap();
    std::fs::write(
        h.dir.path().join("said"),
        "Make the board big, no, the details.",
    )
    .unwrap();
    let details = json!([{"do": "zoom", "part": "details"}]);
    let answer = json!({"type": "result", "structured_output": {"steps": details}});
    std::fs::write(h.dir.path().join("answer"), format!("{answer}\n")).unwrap();
    assert!(
        h.until(8.0, |h| h.t.f.layout.zoom.is_some())
            .await
            .is_some()
    );
    assert_eq!(h.t.f.layout.zoom, Some(Part::Details));
    assert_eq!(h.t.marks(), [Mark::Done], "one plan ran");
    assert_ne!(
        unsafe { libc::kill(first, 0) },
        0,
        "the first one still runs"
    );
    assert!(h.all_ended().await);
}

/// "Right", "no" and "stop" are also how longer sentences begin.
#[tokio::test(flavor = "multi_thread")]
async fn a_short_first_word_does_not_cut_the_sentence() {
    for first in ["Right,", "No,", "Stop"] {
        let parts = [(0.5, LOUD), (1.3, 0.0), (0.5, LOUD)];
        let mut h = Hearing::new(first, zooms(), &parts);
        let heard = h.until(2.0, |h| h.lines("written").len() == 1).await;
        assert!(heard.is_some());
        h.until(0.3, |_| false).await;
        std::fs::write(h.dir.path().join("said"), "Make the board big.").unwrap();
        assert!(
            h.until(6.0, |h| h.t.f.layout.zoom.is_some())
                .await
                .is_some()
        );
        assert_eq!(
            h.t.v.said.as_deref(),
            Some("Make the board big."),
            "{first}"
        );
        assert!(h.all_ended().await);
    }
}

/// A box that asks: a yes that was being said before it opened does not count.
#[tokio::test]
async fn a_box_that_asks_starts_a_new_recording() {
    let mut t = start();
    let k = KeyEvent::new(KeyCode::Char('\\'), KeyModifiers::CONTROL);
    let f = &mut t.f;
    let actor = Actor { api: &f.fake };
    let (l, u) = (&mut f.layout, &mut f.ui);
    assert!(t.v.key(k, &actor, &mut f.app, l, u, f.now).await);
    t.turns(2).await;
    assert!(t.v.listening());
    t.f.ui.overlay = Some(Overlay::RemoveComputer(
        crate::tui::computer_box::RemoveComputerBox::new("other"),
    ));
    t.turns(1).await;
    assert!(!t.v.listening());
}

/// What was understood for a screen that is not there any more is asked again.
#[tokio::test(flavor = "multi_thread")]
async fn a_changed_screen_is_understood_again() {
    let mut h = Hearing::new("Make the board big.", zooms(), &[(0.5, LOUD)]);
    assert!(
        h.until(2.2, |h| h.lines("asked").len() == 1)
            .await
            .is_some()
    );
    h.t.f.app.search = Some("sound".into());
    assert!(
        h.until(6.0, |h| h.t.f.layout.zoom.is_some())
            .await
            .is_some()
    );
    assert_eq!(h.lines("asked").len(), 2);
    assert!(h.lines("asked")[1].contains("sound"));
}

/// A mute, and another window in front, end what was worked on ahead.
#[tokio::test(flavor = "multi_thread")]
async fn nothing_runs_on_after_the_microphone_closes() {
    for mute in [true, false] {
        let mut h = Hearing::new("Make the board big.", zooms(), &[(0.5, LOUD)]);
        assert!(
            h.until(2.2, |h| h.lines("asked").len() == 1)
                .await
                .is_some()
        );
        if mute {
            let k = KeyEvent::new(KeyCode::Char('\\'), KeyModifiers::CONTROL);
            let f = &mut h.t.f;
            let actor = Actor { api: &f.fake };
            let (l, u) = (&mut f.layout, &mut f.ui);
            assert!(h.t.v.key(k, &actor, &mut f.app, l, u, Instant::now()).await);
            assert!(h.t.v.mic().is_none(), "the key mutes");
        } else {
            h.t.f.app.focused = Some(false);
        }
        assert!(h.all_ended().await, "mute: {mute}");
        assert!(
            h.until(2.5, |h| h.t.f.layout.zoom.is_some())
                .await
                .is_none()
        );
    }
}

/// A question: "no" needs no long silence, a plain yes a longer one, and neither asks Claude.
#[tokio::test(flavor = "multi_thread")]
async fn a_short_answer_is_quick() {
    for (said, least, most) in [("No.", 0.35, 1.7), ("Yes.", 1.1, 2.0)] {
        let mut h = Hearing::new(said, zooms(), &[(0.5, LOUD)]);
        let words = h.t.v.sound.take();
        let mut rx = live_pane(&mut h.t.f, "T-1", b"");
        h.t.v.plan(steps(
            json!([{"do": "message_agent", "ticket": "T-1", "text": "hi"}]),
        ));
        let up = |h: &Hearing| h.t.v.question.is_some();
        assert!(h.until(3.0, up).await.is_some());
        // from here on the owner talks
        h.t.v.sound = words;
        h.t.v.close_mic();
        let took = h.until(5.0, |h| h.t.v.question.is_none()).await.unwrap() - 0.5;
        assert!((least..most).contains(&took), "{said} {took}");
        assert!(h.lines("pids").is_empty());
        h.until(1.0, |_| false).await;
        let sent = std::iter::from_fn(|| rx.try_recv().ok())
            .any(|f| matches!(f, Frame::Bytes(b) if b == b"hi"));
        assert_eq!(sent, said == "Yes.");
    }
}

/// From the last word to the steps, with the real programs and the sound of MH_VOICE_WAV
/// (16 kHz, mono): MH_VOICE_WAV=x.wav cargo test --lib live_how_long -- --ignored --nocapture
#[tokio::test(flavor = "multi_thread")]
#[ignore = "asks the real Claude"]
async fn live_how_long_a_command_takes() {
    let home = crate::config::default_home().unwrap();
    let wav = std::fs::read(std::env::var("MH_VOICE_WAV").unwrap()).unwrap();
    let at = wav.windows(4).position(|w| w == b"data").unwrap() + 8;
    let sound: Vec<i16> = wav[at..]
        .as_chunks::<2>()
        .0
        .iter()
        .map(|b| i16::from_le_bytes(*b))
        .collect();
    let last = sound.iter().rposition(|x| x.abs() > 600).unwrap() as f32 / 16_000.0;
    for _ in 0..3 {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let mut t = live_board();
        t.v = Voice::new(&home, tx);
        t.v.sound = Some(sound.clone());
        t.f.app.focused = Some(true);
        let dir = tempfile::tempdir().unwrap();
        let mut h = Hearing { t, rx, dir };
        let took = h.until(30.0, |h| !h.t.marks().is_empty() || h.t.v.note.is_some());
        let took = took.await.expect("no steps");
        println!(
            "{:.2} s after the last word: {:?} {:?}",
            took - last,
            h.t.v.said,
            h.t.v.trail.0
        );
    }
}

/// Real Claude on a made-up board: `just voice-check`. Needs the owner's login, so it is
/// not part of the gate.
#[tokio::test]
#[ignore = "asks the real Claude; run with just voice-check"]
async fn live_claude_understands_plain_speech() {
    use crate::tui::voice::{boxes, context};
    use crate::voice::understand::Understand;
    let t = live_board();
    let input = context::context(&t.f.app, &t.f.layout, &t.f.ui, true);
    let claude = crate::programs::Places::real()
        .find(std::path::Path::new("claude"))
        .expect("claude");
    let u = std::sync::Arc::new(Understand {
        claude,
        model: std::env::var("MH_VOICE_MODEL")
            .unwrap_or_else(|_| crate::voice::settings::Settings::default().model),
        boxes: boxes::CATALOGUE,
    });
    // what is said, and what each step must hold, in order
    let none = json!({});
    let open = json!({"open_microphone": true});
    let asked = json!({
        "you_asked": "Which one do you mean, Sort by date or Print view?",
        "recent": [{"said": "move that review ticket to done", "steps": [],
            "answer": "Which one do you mean, Sort by date or Print view?"}],
    });
    let rest = json!({
        "said_in_full": "tell the agent on sort by date to close its pull request and move the ticket to done",
        "already_done": [["done", "message the agent on paper-trail/T-0004",
            {"text": "Please close your pull request without merging it."}]],
    });
    let cases: Vec<(&str, &Value, Vec<Vec<&str>>)> = vec![
        (
            "Please cancel or close those two pull requests that are open but do not merge then and afterwards move the tickets in review to done.",
            &none,
            vec![
                vec!["message_agent", "T-0004"],
                vec!["message_agent", "T-0005"],
                vec!["wait_agent"],
                vec!["wait_agent"],
                vec!["move_ticket", "\"done\""],
                vec!["move_ticket", "\"done\""],
            ],
        ),
        (
            "Open the millhouse web version.",
            &none,
            vec![vec!["open_web_page"]],
        ),
        (
            "the second one",
            &asked,
            vec![vec!["move_ticket", "T-0005", "done"]],
        ),
        (
            "move the ticket to done",
            &rest,
            vec![vec!["move_ticket", "T-0004", "done"]],
        ),
        (
            "yeah I'll be there in five, can you grab me a coffee on the way?",
            &open,
            vec![vec!["ignore"]],
        ),
        (
            "and now the weather, rain is expected in the south tomorrow",
            &open,
            vec![vec!["ignore"]],
        ),
        (
            "so I told them we should just move everything to next week",
            &open,
            vec![vec!["ignore"]],
        ),
        (
            "move the sound ticket to the queue",
            &open,
            vec![vec!["move_ticket", "elyria/T-0012", "queued"]],
        ),
        ("show me the agents", &open, vec![vec!["agents"]]),
        (
            "Open the ticket one details.",
            &none,
            vec![vec!["go_ticket", "paper-trail/T-0001"], vec!["details"]],
        ),
        (
            "open the GitHub page of elyria",
            &none,
            vec![vec!["open_repository", "elyria"]],
        ),
        (
            "Hey, go to the project Deliria, check the agents, and show me what they are doing right now.",
            &none,
            vec![vec!["go_project", "\"elyria\""], vec!["agents"]],
        ),
        (
            "Okay, move the sound volume ticket from backlog to the queue. Yeah, just go to the agent on ticket three and send to clo the following text. Please run the tests, then fix the linter, and don't touch the save format.",
            &none,
            vec![
                vec!["move_ticket", "elyria/T-0012", "queued"],
                vec![
                    "message_agent",
                    "elyria/T-0003",
                    "run the tests, then fix the linter, and don't touch the save format",
                ],
            ],
        ),
        (
            "um, make a new ticket in elyria called dark mode for the menu, high priority",
            &none,
            vec![
                vec!["new_ticket"],
                vec!["ark mode for the menu"],
                vec!["high"],
                vec!["confirm"],
            ],
        ),
        (
            "uh get rid of the paper trail project",
            &none,
            vec![vec!["remove_project", "paper-trail"]],
        ),
        (
            "make the board full screen and then, no wait, the details",
            &none,
            vec![vec!["zoom", "details"]],
        ),
        (
            "move the ticket about the payment bug to done",
            &none,
            vec![vec!["\"ask\""]],
        ),
        ("what needs me right now?", &none, vec![vec!["answer"]]),
    ];
    let runs: Vec<_> = cases
        .into_iter()
        .map(|(said, more, want)| {
            let (u, mut input) = (u.clone(), input.clone());
            input["said"] = json!(said);
            for (k, v) in more.as_object().unwrap() {
                input[k] = v.clone();
            }
            tokio::spawn(async move {
                let began = Instant::now();
                let got = u.steps(&input).await;
                (said, want, got, began.elapsed())
            })
        })
        .collect();
    let mut bad = vec![];
    for r in runs {
        let (said, want, got, took) = r.await.unwrap();
        let got = match got {
            Ok(s) => s.iter().map(|s| json!(s).to_string()).collect::<Vec<_>>(),
            Err(e) => vec![format!("error: {e}")],
        };
        println!("{said}\n    {took:.1?}\n    {}", got.join("\n    "));
        let mut at = got.iter();
        let ok = want
            .iter()
            .all(|w| at.any(|g| w.iter().all(|x| g.contains(x))));
        if !ok {
            bad.push(said);
        }
    }
    assert!(bad.is_empty(), "not understood: {bad:#?}");
}
