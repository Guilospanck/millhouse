use super::*;
use crate::live::Event;
use crate::ticket::{HistoryEntry, Priority, Question, Status, Ticket};
use crate::transcripts::{RunInfo, StepMeta};
use crate::tui::actions::Overlay;
use crate::tui::agents::AgentKey;
use crate::tui::state::{LiveFocus, LiveTab};
use crate::tui::theme::{self, paint};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::buffer::Buffer;
use serde_json::json;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

fn ticket(id: &str, status: Status) -> Ticket {
    let when = OffsetDateTime::from_unix_timestamp(1_700_000_000).unwrap();
    Ticket {
        id: id.into(),
        title: Some(format!("title of {id}")),
        project: Some("proj".into()),
        context: None,
        tags: vec![],
        priority: Priority::default(),
        status,
        created_at: when,
        attachments: vec![],
        history: vec![],
        description: "Fix the thing that is broken in the parser.".into(),
        pr_url: None,
        question: (status == Status::NeedsYou).then(|| Question {
            text: "which branch should I use".into(),
            choices: vec![],
            step: "agent".into(),
            asked_at: when,
        }),
        blocked_kind: None,
        extra: toml::Table::new(),
    }
}

fn app(tickets: Vec<Ticket>) -> App {
    let mut a = App::new();
    a.set_projects(vec![json!({"name": "proj"})]);
    a.set_computers(json!([{"name": "this Mac", "local": true, "max_concurrent": 2, "in_use": 1}]));
    a.set_tickets(tickets);
    a.loaded();
    a.project = Some("proj".into());
    // the feed tests read the step output; the `claude` tab has its own tests
    a.live_tab = LiveTab::Steps;
    a
}

fn render(a: &App, l: &Layout, w: u16, h: u16) -> (Buffer, HitMap) {
    let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
    let mut hits = HitMap::default();
    term.draw(|f| hits = draw(f, a, l)).unwrap();
    (term.backend().buffer().clone(), hits)
}

fn row(b: &Buffer, y: u16) -> String {
    (0..b.area.width)
        .map(|x| b[(x, y)].symbol().to_string())
        .collect()
}

/// All rows but the bottom line.
fn body(b: &Buffer) -> String {
    (0..b.area.height.saturating_sub(1))
        .map(|y| row(b, y))
        .collect::<Vec<_>>()
        .join("\n")
}

fn all(b: &Buffer) -> String {
    (0..b.area.height)
        .map(|y| row(b, y))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Cells inside `r` whose symbol is `sym`, as their colours.
fn fgs(b: &Buffer, r: Rect, sym: &str) -> Vec<ratatui::style::Color> {
    let mut v = vec![];
    for y in r.y..r.bottom() {
        for x in r.x..r.right() {
            if b[(x, y)].symbol() == sym {
                v.push(b[(x, y)].fg);
            }
        }
    }
    v
}

fn usage_json(util: f64, resets_in: i64, age_min: i64) -> serde_json::Value {
    let now = OffsetDateTime::now_utc();
    json!({"personal": {
        "windows": {"seven_day": {"utilization": util,
            "resets_at": now.unix_timestamp() + resets_in, "status": "allowed"}},
        "read_at": (now - time::Duration::minutes(age_min)).format(&Rfc3339).unwrap()
    }})
}

fn zoom(p: Part) -> Layout {
    let mut l = Layout {
        focus: p,
        ..Layout::default()
    };
    l.zoom_toggle();
    l
}

#[test]
fn default_layout_shows_four_parts() {
    let a = app(vec![]);
    let (b, hits) = render(&a, &Layout::default(), 100, 30);
    let text = body(&b);
    for t in ["projects", "board", "live", "details"] {
        assert!(text.contains(t), "missing {t}\n{text}");
    }
    for p in [Part::Left, Part::Board, Part::Live, Part::Details] {
        assert!(hits.area_of(&Hit::Part(p)).is_some());
    }
    // rounded frames
    assert!(text.contains('╭') && text.contains('╯'));
}

#[test]
fn hidden_left_puts_project_in_board_title() {
    let a = app(vec![]);
    let mut l = Layout::default();
    l.toggle(Part::Left);
    let (b, _) = render(&a, &l, 100, 30);
    let top = row(&b, 0);
    assert!(top.contains("board") && top.contains("proj"), "{top}");
    assert!(!body(&b).contains("projects"));
}

#[test]
fn zoom_live_fills_and_keeps_needs_you_count() {
    let a = app(vec![
        ticket("A-1", Status::NeedsYou),
        ticket("A-2", Status::NeedsYou),
        ticket("A-3", Status::Working),
    ]);
    let (b, hits) = render(&a, &zoom(Part::Live), 100, 30);
    let text = body(&b);
    assert!(text.contains("live"));
    for t in ["board", "projects", "details"] {
        assert!(!text.contains(t), "{t} shown while live is zoomed");
    }
    assert!(row(&b, 29).contains("2 need you"), "{}", row(&b, 29));
    let r = hits.area_of(&Hit::Part(Part::Live)).unwrap();
    assert_eq!((r.x, r.y, r.width, r.height), (0, 0, 100, 29));
}

#[test]
fn card_shows_dot_per_agent_and_count() {
    let mut a = app(vec![ticket("W-1", Status::Working)]);
    for id in ["h1", "h2"] {
        a.apply_live(
            "W-1",
            &Event::Tool {
                seq: 1,
                id: id.into(),
                parent: None,
                tool: "Task".into(),
                summary: "x".into(),
                diff: None,
                todos: None,
                to: None,
                description: None,
            },
        );
    }
    a.runner = Some(json!({"tickets": [{"id": "W-1", "step": "work", "index": 1, "total": 3}]}));
    let (b, hits) = render(&a, &zoom(Part::Board), 180, 30);
    let r = hits.area_of(&Hit::Ticket("W-1".into())).unwrap();
    let dots = fgs(&b, r, "●");
    assert_eq!(dots.len(), 3);
    assert!(dots.iter().all(|c| *c == paint(theme::WORKING)));
    let card: String = (r.y..r.bottom())
        .map(|y| {
            (r.x..r.right())
                .map(|x| b[(x, y)].symbol().to_string())
                .collect::<String>()
        })
        .collect();
    assert!(card.contains("3 agents"), "{card}");
}

#[test]
fn blocked_card_in_needs_you_lane_with_red_x() {
    let a = app(vec![ticket("B-1", Status::Blocked)]);
    let (b, hits) = render(&a, &Layout::default(), 120, 30);
    let lane = hits.area_of(&Hit::Lane(0)).unwrap();
    let card = hits.area_of(&Hit::Ticket("B-1".into())).unwrap();
    assert!(card.x >= lane.x && card.right() <= lane.right() && card.y >= lane.y);
    assert!(fgs(&b, card, "✕").contains(&paint(theme::FAILED)));
}

#[test]
fn needs_you_card_shows_question_start() {
    let a = app(vec![ticket("N-1", Status::NeedsYou)]);
    let (b, _) = render(&a, &Layout::default(), 140, 30);
    assert!(body(&b).contains("which branch"));
}

#[test]
fn sub_agent_tab_done_has_green_check() {
    let mut a = app(vec![ticket("T-1", Status::Working)]);
    a.followed = Some("T-1".into());
    a.apply_live(
        "T-1",
        &Event::Tool {
            seq: 1,
            id: "h1".into(),
            parent: None,
            tool: "Task".into(),
            summary: "review".into(),
            diff: None,
            todos: None,
            to: None,
            description: None,
        },
    );
    a.apply_live(
        "T-1",
        &Event::ToolResult {
            seq: 2,
            r#for: "h1".into(),
            parent: None,
            ok: true,
            head: "ok".into(),
            lines: 0,
            agent_id: None,
        },
    );
    let (b, hits) = render(&a, &Layout::default(), 120, 30);
    let tab = hits
        .area_of(&Hit::Tab(AgentKey::SubAgent("h1".into())))
        .unwrap();
    assert_eq!(fgs(&b, tab, "✓"), vec![paint(theme::DONE)]);
    assert!(hits.area_of(&Hit::Tab(AgentKey::Main)).is_some());
}

#[test]
fn usage_meter_amber_at_80_red_at_95() {
    let mut a = app(vec![]);
    let l = zoom(Part::Left);
    for (util, want) in [
        (0.5, paint(theme::WORKING)),
        (0.8, paint(theme::AMBER)),
        (0.96, paint(theme::FAILED)),
    ] {
        a.set_usage(usage_json(util, 3600, 12));
        let (b, _) = render(&a, &l, 100, 30);
        let y = (0..30)
            .find(|y| row(&b, *y).contains("personal week"))
            .expect("usage row");
        let line = row(&b, y);
        assert!(
            line.contains(&format!("{}%", (util * 100.0_f64).round())),
            "{line}"
        );
        let filled: Vec<_> = (0..100).filter(|x| b[(*x, y)].symbol() == "▰").collect();
        assert!(!filled.is_empty());
        assert!(filled.iter().all(|x| b[(*x, y)].fg == want), "{util}");
        assert!(line.contains("12m ago"), "{line}");
    }
}

#[test]
fn expired_window_shows_dash() {
    let mut a = app(vec![]);
    a.set_usage(usage_json(0.9, -10, 5));
    let (b, _) = render(&a, &zoom(Part::Left), 100, 30);
    let y = (0..30)
        .find(|y| row(&b, *y).contains("personal week"))
        .unwrap();
    let line = row(&b, y);
    assert!(line.contains('–') && !line.contains('%'), "{line}");
}

#[test]
fn context_without_reading_says_so() {
    let mut a = app(vec![]);
    a.set_projects(vec![json!({"name": "proj", "context": "work"})]);
    let (b, _) = render(&a, &zoom(Part::Left), 100, 30);
    assert!(all(&b).contains("no reading yet"));
}

#[test]
fn unreachable_shows_message_not_empty_board() {
    let mut a = app(vec![ticket("A-1", Status::Working)]);
    a.reachable = false;
    let (b, hits) = render(&a, &Layout::default(), 100, 30);
    assert!(body(&b).contains("server not reachable"));
    assert!(hits.area_of(&Hit::Ticket("A-1".into())).is_none());

    let mut fresh = App::new();
    fresh.project = Some("proj".into());
    let (b, _) = render(&fresh, &Layout::default(), 100, 30);
    assert!(body(&b).contains("loading..."));
    assert!(!body(&b).contains("server not reachable"));
}

#[test]
fn server_down_says_not_running_on_the_computer_and_s() {
    let mut a = app(vec![ticket("A-1", Status::Working)]);
    a.reachable = false;
    a.computer = "mini".into();
    let (b, _) = render(&a, &Layout::default(), 100, 30);
    assert!(
        body(&b).contains("server not running on mini  S start it"),
        "{}",
        body(&b)
    );
    assert!(!body(&b).contains("retrying..."));
}

#[test]
fn server_down_name_is_clean_of_control_characters() {
    let mut a = app(vec![]);
    a.reachable = false;
    a.computer = "m\u{1b}i".into();
    let (b, _) = render(&a, &Layout::default(), 100, 30);
    assert!(body(&b).contains("server not running on mi  S start it"));
    assert!(!all(&b).contains('\u{1b}'));
}

#[test]
fn while_starting_it_says_starting_server() {
    let mut a = app(vec![ticket("A-1", Status::Working)]);
    a.reachable = false;
    a.starting = true;
    let (b, _) = render(&a, &Layout::default(), 100, 30);
    assert!(body(&b).contains("starting server..."), "{}", body(&b));
    assert!(!body(&b).contains("S start it"));
}

#[test]
fn renders_at_80x24_without_panic() {
    let mut a = app(vec![
        ticket("A-1", Status::NeedsYou),
        ticket("A-2", Status::Working),
        ticket("A-3", Status::Done),
    ]);
    a.followed = Some("A-2".into());
    a.set_usage(usage_json(0.4, 100, 1));
    let (b, _) = render(&a, &Layout::default(), 80, 24);
    assert!(all(&b).contains("need you"));
    // every size and layout, down to nothing
    let mut hidden = Layout::default();
    hidden.toggle(Part::Left);
    hidden.toggle(Part::Details);
    let layouts = [
        Layout::default(),
        hidden,
        zoom(Part::Left),
        zoom(Part::Board),
        zoom(Part::Live),
        zoom(Part::Details),
    ];
    for l in &layouts {
        for w in [0u16, 1, 2, 3, 5, 10, 17, 30, 45, 80, 200] {
            for h in [0u16, 1, 2, 3, 4, 7, 12, 24, 60] {
                render(&a, l, w, h);
                render(&App::new(), l, w, h);
            }
        }
    }
    render(&a, &Layout::default(), 10, 3);
    render(&a, &Layout::default(), 0, 0);
}

#[test]
fn hitmap_has_cards_tabs_and_hide_keys() {
    let mut a = app(vec![
        ticket("W-1", Status::Working),
        ticket("N-1", Status::NeedsYou),
    ]);
    a.followed = Some("W-1".into());
    a.ticket = Some("W-1".into());
    let (_, hits) = render(&a, &Layout::default(), 120, 30);
    for h in [
        Hit::Ticket("W-1".into()),
        Hit::Ticket("N-1".into()),
        Hit::Tab(AgentKey::Main),
        Hit::HideKey(Part::Left),
        Hit::HideKey(Part::Board),
        Hit::HideKey(Part::Details),
        Hit::HideKey(Part::Live),
        Hit::PartTitle(Part::Left),
        Hit::PartTitle(Part::Board),
        Hit::PartTitle(Part::Live),
        Hit::PartTitle(Part::Details),
        Hit::Project("proj".into()),
        Hit::Agent("W-1".into(), AgentKey::Main),
        Hit::Lane(0),
        Hit::Lane(1),
    ] {
        assert!(hits.area_of(&h).is_some(), "no hit for {h:?}");
    }
    let c = hits.area_of(&Hit::Ticket("W-1".into())).unwrap();
    assert_eq!(hits.at(c.x + 1, c.y + 1), Some(&Hit::Ticket("W-1".into())));
}

fn plan(budget: serde_json::Value) -> serde_json::Value {
    json!({"files": ["default"], "attempts": 3, "run_max_usd": budget,
        "steps": [{"name": "prepare"}, {"name": "agent"}, {"name": "check-result"}]})
}

#[test]
fn details_budget_bar_absent_without_budget() {
    let mut a = app(vec![ticket("W-1", Status::Working)]);
    a.ticket = Some("W-1".into());
    a.runner = Some(json!({"tickets": [
        {"id": "W-1", "step": "agent", "index": 2, "total": 3, "attempt": 1, "spent_usd": 1.31}
    ]}));
    a.set_plan("W-1", plan(json!(null)));
    let (b, _) = render(&a, &zoom(Part::Details), 100, 30);
    let t = all(&b);
    assert!(!t.contains('▰') && !t.contains("$1.31 /"), "{t}");
    for want in [
        "proj",
        "this Mac",
        "millhouse/W-1",
        "1 of 3",
        "prepare",
        "agent",
        "check-result",
    ] {
        assert!(t.contains(want), "missing {want}\n{t}");
    }
    a.set_plan("W-1", plan(json!(5)));
    let (b, _) = render(&a, &zoom(Part::Details), 100, 30);
    assert!(all(&b).contains("$1.31 / $5") && all(&b).contains('▰'));
}

#[test]
fn details_shows_pr_number() {
    let mut t = ticket("R-1", Status::InReview);
    t.pr_url = Some("https://github.com/o/r/pull/42".into());
    let mut a = app(vec![t]);
    a.ticket = Some("R-1".into());
    let (b, _) = render(&a, &zoom(Part::Details), 100, 30);
    assert!(all(&b).contains("#42"));
}

#[test]
fn details_zoom_lists_runs_and_history() {
    let mut t = ticket("W-1", Status::Working);
    t.history = vec![HistoryEntry {
        at: OffsetDateTime::from_unix_timestamp(1_700_000_000).unwrap(),
        actor: "owner".into(),
        text: "queued it".into(),
    }];
    let mut a = app(vec![t]);
    a.ticket = Some("W-1".into());
    a.set_runs(
        "W-1",
        vec![RunInfo {
            started: "20261121T101010".into(),
            steps: vec![StepMeta {
                index: 1,
                name: "prepare".into(),
                attempt: 1,
                job: "j".into(),
                file: "0-prepare.jsonl".into(),
                bytes: 10,
                turns: None,
                cost_usd: Some(0.5),
                outcome: Some("ok".into()),
                marks: vec![],
                format: "stream".into(),
            }],
        }],
    );
    let (b, hits) = render(&a, &zoom(Part::Details), 100, 40);
    let t = all(&b);
    assert!(
        t.contains("runs") && t.contains("20261121T101010") && t.contains("history"),
        "{t}"
    );
    assert!(t.contains("queued it") && t.contains("owner"));
    assert!(hits.area_of(&Hit::RunStep("W-1".into(), 0, 0)).is_some());
    // unzoomed details do not list them
    let (b, _) = render(&a, &Layout::default(), 140, 40);
    assert!(!all(&b).contains("20261121T101010"));
}

#[test]
fn bottom_line_counts_and_hints() {
    let mut a = app(vec![
        ticket("A", Status::NeedsYou),
        ticket("B", Status::Working),
    ]);
    a.set_cost(json!({"total_usd": 1.94, "hours": vec![0.0; 24]}));
    let (b, _) = render(&a, &Layout::default(), 140, 30);
    let last = row(&b, 29);
    for w in [
        "1 need you",
        "1 working",
        "$1.94 today",
        "⌘K jump",
        "? keys",
        "z zoom",
    ] {
        assert!(last.contains(w), "{w} not in {last}");
    }
}

// ---- final review fixes

#[test]
fn a_failed_first_load_says_not_reachable_instead_of_loading() {
    let mut fresh = App::new();
    fresh.project = Some("proj".into());
    fresh.reachable = false;
    assert!(!fresh.loaded_once);
    let (b, _) = render(&fresh, &Layout::default(), 100, 30);
    assert!(body(&b).contains("server not reachable"));
    assert!(!body(&b).contains("loading..."));
}

#[test]
fn the_keys_hint_stays_at_80_columns_and_drops_pairs_from_the_front() {
    let mut a = app(vec![ticket("A", Status::NeedsYou)]);
    let (b, _) = render(&a, &Layout::default(), 80, 24);
    let last = row(&b, 23);
    assert!(last.contains("? keys"), "{last}");
    assert!(!last.contains("[ projects"), "{last}");
    // with a flash on the left it still keeps `? keys`
    a.set_flash("opening shell...", std::time::Instant::now());
    let (b, _) = render(&a, &Layout::default(), 80, 24);
    let last = row(&b, 23);
    assert!(
        last.contains("opening shell...") && last.contains("? keys"),
        "{last}"
    );
    // wide enough for everything (the part keys and the board's): nothing is dropped
    let (b, _) = render(&a, &Layout::default(), 220, 24);
    assert!(row(&b, 23).contains("[ projects"));
}

fn draw_overlay(a: &App, o: &Overlay, w: u16, h: u16) -> Buffer {
    let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
    term.draw(|f| {
        overlay::draw(f, a, o);
    })
    .unwrap();
    term.backend().buffer().clone()
}

#[test]
fn the_answer_box_wraps_a_long_multiline_question_and_its_choices() {
    let a = app(vec![]);
    let o = Overlay::Answer(crate::tui::actions::AnswerBox {
        ticket: "T-1".into(),
        question: "Which of the two long branches should the agent rebase onto before it starts the work\nsecond paragraph with the words zulu yankee".into(),
        choices: vec!["use the release branch that was cut last week for the audit".into()],
        editor: crate::tui::editor::Editor::new(),
        error: None,
    });
    let b = draw_overlay(&a, &o, 80, 30);
    let t = all(&b);
    // every word survives: nothing is cut at the right edge
    for w in [
        "rebase", "onto", "starts", "zulu", "yankee", "audit", "release",
    ] {
        assert!(t.contains(w), "{w} missing in\n{t}");
    }
    assert!(t.contains("1 use the release"));
    // a tiny terminal still draws and keeps the box inside it
    let _ = draw_overlay(&a, &o, 30, 8);
}

fn notes(a: &mut App, n: u64) {
    for i in 1..=n {
        a.apply_live(
            "T-1",
            &Event::Note {
                seq: i,
                text: format!("line {i:02}"),
            },
        );
    }
}

#[test]
fn the_live_feed_honours_the_search_and_the_scroll() {
    let mut a = app(vec![ticket("T-1", Status::Working)]);
    a.followed = Some("T-1".into());
    notes(&mut a, 40);
    let (b, _) = render(&a, &Layout::default(), 120, 30);
    assert!(all(&b).contains("line 40") && !all(&b).contains("line 01"));
    // scrolled up: the end is out of sight, and the title says so
    a.live_scroll = 30;
    let (b, _) = render(&a, &Layout::default(), 120, 30);
    assert!(!all(&b).contains("line 40") && all(&b).contains("line 10"));
    assert!(all(&b).contains("scrolled"));
    // a search shows only the lines that contain it, in any case
    a.live_scroll = 0;
    a.search = Some("LINE 0".into());
    let (b, _) = render(&a, &Layout::default(), 120, 30);
    assert!(all(&b).contains("line 05") && !all(&b).contains("line 15"));
    assert!(row(&b, 29).contains("/ LINE 0"), "the filter is shown");
}

#[test]
fn the_board_cards_follow_the_search() {
    let mut a = app(vec![
        ticket("A-1", Status::Working),
        ticket("B-2", Status::Working),
    ]);
    a.search = Some("b-2".into());
    let (_, hits) = render(&a, &Layout::default(), 120, 30);
    assert!(hits.area_of(&Hit::Ticket("A-1".into())).is_none());
    assert!(hits.area_of(&Hit::Ticket("B-2".into())).is_some());
}

#[test]
fn a_failed_end_event_is_red_and_a_successful_one_green() {
    for (outcome, colour) in [("exit code 2", theme::FAILED), ("success", theme::DONE)] {
        let mut a = app(vec![ticket("T-1", Status::Working)]);
        a.followed = Some("T-1".into());
        a.apply_live(
            "T-1",
            &Event::End {
                seq: 1,
                turns: None,
                cost_usd: None,
                outcome: outcome.into(),
                duration_ms: None,
            },
        );
        let (b, _) = render(&a, &Layout::default(), 120, 30);
        let word = if outcome == "success" {
            "step passed"
        } else {
            outcome
        };
        let y = (0..30).find(|y| row(&b, *y).contains(word)).unwrap();
        let x = row(&b, y).find('✓').or(row(&b, y).find('✕')).unwrap() as u16;
        let x = row(&b, y)[..x as usize].chars().count() as u16;
        assert_eq!(b[(x, y)].fg, paint(colour), "{outcome}");
    }
}

#[test]
fn the_zoomed_details_show_the_saved_transcript_and_ask_for_more_at_the_end() {
    let mut a = app(vec![ticket("W-1", Status::Working)]);
    a.ticket = Some("W-1".into());
    a.set_runs(
        "W-1",
        vec![RunInfo {
            started: "20261121T101010".into(),
            steps: vec![StepMeta {
                index: 1,
                name: "prepare".into(),
                attempt: 1,
                job: "j".into(),
                file: "0-prepare.jsonl".into(),
                bytes: 10,
                turns: None,
                cost_usd: None,
                outcome: None,
                marks: vec![],
                format: "stream".into(),
            }],
        }],
    );
    let mut s = crate::tui::state::Saved::new("W-1", 0, 0);
    s.events.push(Event::Note {
        seq: 1,
        text: "saved line one".into(),
    });
    s.next = Some(1);
    a.saved = Some(s);
    let (b, _) = render(&a, &zoom(Part::Details), 100, 60);
    let t = all(&b);
    assert!(
        t.contains("transcript · prepare") && t.contains("saved line one"),
        "{t}"
    );
    assert!(
        a.saved_at_end.get(),
        "everything fits: the end is on screen"
    );
    assert!(t.contains("scroll for more"));
    // scrolled past nothing yet on a short terminal: the end is not shown
    a.saved_at_end.set(false);
    let _ = render(&a, &zoom(Part::Details), 100, 12);
    assert!(!a.saved_at_end.get());
}

#[test]
fn bottom_line_hint_has_colon_q_quit() {
    let a = app(vec![ticket("A", Status::NeedsYou)]);
    let (b, _) = render(&a, &Layout::default(), 120, 30);
    assert!(row(&b, 29).contains(":q quit"), "{}", row(&b, 29));
}

#[test]
fn jump_box_shows_a_quit_row_for_q() {
    let a = app(vec![]);
    let j = crate::tui::forms::JumpBox {
        query: "q".into(),
        ..Default::default()
    };
    let b = draw_overlay(&a, &Overlay::Jump(j), 80, 24);
    assert!(all(&b).contains("quit"));
}

// ---- the MCP panel

use crate::tui::computers::Computer;
use crate::tui::mcp_panel::{BlockState, McpPanel};
use std::time::Instant;

fn status(running: bool, registered: bool, points_here: bool, on: bool) -> serde_json::Value {
    json!({
        "server": {"running": running, "port": 7878, "url": "http://127.0.0.1:7878/mcp"},
        "claude": {"registered": registered, "scope": if registered {json!("user")} else {json!(null)},
                   "points_here": points_here, "helper_ok": true, "error": null},
        "osh": {"on": on, "listen": if on {json!("127.0.0.1:17800")} else {json!(null)},
                "clients": if on {json!(0)} else {json!(null)}, "error": null}
    })
}

fn named(n: &str) -> Computer {
    Computer {
        name: n.into(),
        ssh: Some(format!("me@{n}")),
        millhouse: "millhouse".into(),
        osh: "osh".into(),
        claude: "claude".into(),
    }
}

fn panel_screen(p: &McpPanel, w: u16, h: u16) -> (Buffer, HitMap) {
    let a = app(vec![]);
    let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
    let mut hits = HitMap::default();
    let o = Overlay::Mcp(p.clone());
    term.draw(|f| hits = overlay::draw(f, &a, &o)).unwrap();
    (term.backend().buffer().clone(), hits)
}

fn set(p: &mut McpPanel, name: &str, s: BlockState) {
    p.status_in(name, s, None, Instant::now());
}

fn full(b: &Buffer) -> Rect {
    b.area
}

#[test]
fn panel_shows_the_three_states_with_the_spec_colours() {
    let mut p = McpPanel::new(
        &[Computer::this_mac(), named("mini"), named("nuc")],
        "this Mac",
    );
    set(
        &mut p,
        "this Mac",
        BlockState::Status(status(true, true, true, true)),
    );
    let (b, _) = panel_screen(&p, 90, 40);
    let t = all(&b);
    for w in [
        "mcp",
        "esc",
        "this Mac",
        "serving",
        "registered",
        "on · 0 clients",
    ] {
        assert!(t.contains(w), "{w} missing in\n{t}");
    }
    let dots = fgs(&b, full(&b), "●");
    assert_eq!(dots, vec![paint(theme::DONE); 3], "serving, registered, on");

    // not running, not registered, off: red
    set(
        &mut p,
        "this Mac",
        BlockState::Status(status(false, false, false, false)),
    );
    let (b, _) = panel_screen(&p, 90, 40);
    assert_eq!(fgs(&b, full(&b), "●"), vec![paint(theme::FAILED); 3]);
    let t = all(&b);
    assert!(
        t.contains("not running") && t.contains("not registered"),
        "{t}"
    );

    // registered but elsewhere: amber; an error text: amber
    set(
        &mut p,
        "this Mac",
        BlockState::Status(status(true, true, false, true)),
    );
    set(&mut p, "mini", BlockState::Error("ssh needs a key".into()));
    let (b, _) = panel_screen(&p, 90, 40);
    let dots = fgs(&b, full(&b), "●");
    assert_eq!(
        dots,
        vec![
            paint(theme::DONE),
            paint(theme::AMBER),
            paint(theme::DONE),
            paint(theme::AMBER)
        ]
    );
    assert!(all(&b).contains("ssh needs a key"));
}

#[test]
fn panel_shows_recent_calls_for_the_board_computer_only() {
    let mut p = McpPanel::new(&[Computer::this_mac(), named("mini")], "this Mac");
    let call = json!({"at": "2026-11-23T08:35:02Z", "tool": "create_ticket",
        "ticket": "T-0003", "ok": true, "error": null});
    let bad = json!({"at": "2026-11-23T08:36:10Z", "tool": "get_ticket",
        "ticket": null, "ok": false, "error": "no such ticket"});
    p.status_in(
        "this Mac",
        BlockState::Status(status(true, true, true, false)),
        Some(vec![call.clone(), bad]),
        Instant::now(),
    );
    // another computer's calls are never drawn, even if they were set
    p.status_in(
        "mini",
        BlockState::Status(status(true, true, true, false)),
        Some(vec![
            json!({"at": "2026-11-23T09:00:00Z", "tool": "mini_only_tool",
            "ticket": null, "ok": true, "error": null}),
        ]),
        Instant::now(),
    );
    let (b, _) = panel_screen(&p, 90, 40);
    let t = all(&b);
    let want = crate::tui::mcp_panel::local_hms("2026-11-23T08:35:02Z");
    assert!(t.contains("recent calls"), "{t}");
    assert!(t.contains(&want), "{want} missing in\n{t}");
    assert!(t.contains("create_ticket") && t.contains("T-0003"), "{t}");
    assert!(t.contains("no such ticket"), "{t}");
    assert!(!t.contains("mini_only_tool"), "{t}");
    assert_eq!(t.matches("recent calls").count(), 1);
}

#[test]
fn panel_shows_helper_not_found_with_r_re_register() {
    let mut p = McpPanel::new(&[Computer::this_mac()], "this Mac");
    let mut s = status(true, true, true, true);
    s["claude"]["helper_ok"] = json!(false);
    set(&mut p, "this Mac", BlockState::Status(s));
    let (b, hits) = panel_screen(&p, 90, 30);
    let t = all(&b);
    assert!(
        t.contains("helper not found") && t.contains("r re-register"),
        "{t}"
    );
    let r = hits.area_of(&Hit::McpKey(0, 'r')).unwrap();
    assert_eq!(fgs(&b, Rect::new(r.x, r.y, 1, 1), "r").len(), 1);
    // the amber dot of the claude line
    assert!(fgs(&b, full(&b), "●").contains(&paint(theme::AMBER)));
}

#[test]
fn panel_shows_the_claude_error_text() {
    let mut p = McpPanel::new(&[Computer::this_mac()], "this Mac");
    let mut s = status(true, false, false, true);
    s["claude"]["error"] = json!("claude exited with 2\u{1b}[31m");
    set(&mut p, "this Mac", BlockState::Status(s));
    let (b, _) = panel_screen(&p, 90, 30);
    let t = all(&b);
    assert!(t.contains("claude exited with 2[31m"), "{t}");
    assert!(!t.contains('\u{1b}'));
}

#[test]
fn no_millhouse_server_is_neutral_not_red() {
    let mut p = McpPanel::new(&[Computer::this_mac(), named("vm")], "this Mac");
    set(&mut p, "vm", BlockState::NoServer);
    let (b, _) = panel_screen(&p, 90, 30);
    let t = all(&b);
    assert!(t.contains("no millhouse server"), "{t}");
    let phrase: Vec<&str> = "no millhouse server"
        .split("")
        .filter(|c| !c.is_empty())
        .collect();
    let (cx, y) = (0..b.area.height)
        .flat_map(|y| (0..b.area.width).map(move |x| (x, y)))
        .find(|(x, y)| {
            phrase
                .iter()
                .enumerate()
                .all(|(i, c)| b.area.width > x + i as u16 && b[(x + i as u16, *y)].symbol() == *c)
        })
        .expect("the phrase is drawn");
    assert_eq!(b[(cx, y)].fg, paint(theme::FAINT));
    // and no red dot belongs to it
    assert!(!fgs(&b, Rect::new(0, y, b.area.width, 1), "●").contains(&paint(theme::FAILED)));
}

#[test]
fn panel_fits_80x24_and_keeps_the_selected_block_visible() {
    let names = ["this Mac", "a", "b", "c", "d", "e"];
    let list: Vec<Computer> = names
        .iter()
        .map(|n| {
            if *n == "this Mac" {
                Computer::this_mac()
            } else {
                named(n)
            }
        })
        .collect();
    let mut p = McpPanel::new(&list, "this Mac");
    for n in names {
        set(
            &mut p,
            n,
            BlockState::Status(status(true, true, true, true)),
        );
    }
    for (sel, name) in names.iter().enumerate() {
        p.sel = sel;
        let (b, hits) = panel_screen(&p, 80, 24);
        let r = hits.area_of(&Hit::McpBlock(sel));
        assert!(r.is_some(), "block {sel} not on screen:\n{}", all(&b));
        let r = r.unwrap();
        assert!(r.bottom() <= 24 && r.x + r.width <= 80);
        // the selected block's header is on the first row of its hit
        assert!(row(&b, r.y).contains(name), "{}", row(&b, r.y));
    }
}

#[test]
fn panel_hit_map_has_block_and_key_label_hits() {
    let mut p = McpPanel::new(&[Computer::this_mac(), named("mini")], "this Mac");
    set(
        &mut p,
        "this Mac",
        BlockState::Status(status(true, true, true, true)),
    );
    set(
        &mut p,
        "mini",
        BlockState::Status(status(false, false, false, false)),
    );
    let (b, hits) = panel_screen(&p, 90, 40);
    for h in [
        Hit::McpBlock(0),
        Hit::McpBlock(1),
        Hit::McpKey(0, 'r'),
        Hit::McpKey(0, 'x'),
        Hit::McpKey(0, 's'),
        Hit::McpKey(0, 'o'),
        Hit::McpKey(1, 'S'),
    ] {
        assert!(hits.area_of(&h).is_some(), "{h:?}\n{}", all(&b));
    }
    // a key label is on top of its block, and its text is under it
    let r = hits.area_of(&Hit::McpKey(0, 'x')).unwrap();
    assert_eq!(hits.at(r.x, r.y), Some(&Hit::McpKey(0, 'x')));
    let text: String = (r.x..r.right())
        .map(|x| b[(x, r.y)].symbol().to_string())
        .collect();
    assert_eq!(text, "x remove");
    // the server is up on block 0: no S start there
    assert!(hits.area_of(&Hit::McpKey(0, 'S')).is_none());
}

#[test]
fn panel_asks_before_remove() {
    let mut p = McpPanel::new(&[Computer::this_mac()], "this Mac");
    set(
        &mut p,
        "this Mac",
        BlockState::Status(status(true, true, true, true)),
    );
    p.confirm = Some(crate::tui::mcp_panel::Confirm::Remove(0));
    let (b, _) = panel_screen(&p, 90, 30);
    assert!(all(&b).contains("y yes  n no"));
}

#[test]
fn panel_tiny_screens_do_not_panic() {
    let mut p = McpPanel::new(&[Computer::this_mac(), named("mini")], "this Mac");
    set(
        &mut p,
        "this Mac",
        BlockState::Status(status(true, true, true, true)),
    );
    for (w, h) in [(1, 1), (5, 3), (20, 4), (40, 10)] {
        panel_screen(&p, w, h);
    }
}

#[test]
fn panel_calls_belong_to_the_board_computer_even_when_it_is_not_first_in_the_file() {
    let mut p = McpPanel::new(&[Computer::this_mac(), named("mini")], "mini");
    let call = json!({"at": "2026-11-23T08:35:02Z", "tool": "board_tool",
        "ticket": null, "ok": true, "error": null});
    p.status_in(
        "mini",
        BlockState::Status(status(true, true, true, false)),
        Some(vec![call]),
        Instant::now(),
    );
    set(
        &mut p,
        "this Mac",
        BlockState::Status(status(true, true, true, false)),
    );
    assert_eq!(p.blocks[0].name, "mini");
    let t = all(&panel_screen(&p, 90, 40).0);
    assert_eq!(t.matches("recent calls").count(), 1);
    assert!(t.contains("board_tool"));
}

#[test]
fn a_missing_port_is_a_question_mark_not_null() {
    let mut p = McpPanel::new(&[Computer::this_mac()], "this Mac");
    let mut s = status(true, true, true, false);
    s["server"]["url"] = json!(null);
    s["server"]["port"] = json!(null);
    set(&mut p, "this Mac", BlockState::Status(s));
    let t = all(&panel_screen(&p, 90, 30).0);
    assert!(t.contains("port ?") && !t.contains("null"), "{t}");
}

#[test]
fn panel_takes_over_the_screen_above_the_bottom_line() {
    let p = McpPanel::new(&[Computer::this_mac()], "this Mac");
    let (b, _) = panel_screen(&p, 140, 30);
    // The frame starts in the top-left corner and ends in the right column, one row above
    // the bottom line.
    assert_eq!(b[(0, 0)].symbol(), "╭");
    assert_eq!(b[(139, 0)].symbol(), "╮");
    assert_eq!(b[(0, 28)].symbol(), "╰");
    assert_eq!(b[(139, 28)].symbol(), "╯");
    let t = all(&b);
    for w in ["projects", "board", "details", "live"] {
        assert!(!t.contains(&format!("╭ {w} ")), "{w} drawn under the panel");
    }
    assert!(t.contains("need you"), "the bottom line stays");
}

#[test]
fn bottom_hint_follows_what_is_on_screen() {
    let a = app(vec![]);
    let last = |b: &Buffer| row(b, b.area.height - 1);

    let (b, _) = render(&a, &Layout::default(), 200, 24);
    assert!(last(&b).contains("n next needs you"), "{}", last(&b));

    let (b, _) = render(&a, &zoom(Part::Live), 200, 24);
    let l = last(&b);
    assert!(
        l.contains("G follow end") && l.contains("z/esc unzoom"),
        "{l}"
    );
    assert!(!l.contains("next needs you"), "{l}");

    let (b, _) = render(&a, &zoom(Part::Board), 200, 24);
    let l = last(&b);
    assert!(l.contains("h/l lane") && l.contains("H/L move card"), "{l}");

    let mut p = McpPanel::new(&[Computer::this_mac()], "this Mac");
    let (b, _) = panel_screen(&p, 200, 24);
    let l = last(&b);
    assert!(l.contains("r register") && l.contains("esc close"), "{l}");
    assert!(!l.contains(":q quit") && !l.contains("z zoom"), "{l}");

    p.confirm = Some(crate::tui::mcp_panel::Confirm::Remove(0));
    let (b, _) = panel_screen(&p, 200, 24);
    let l = last(&b);
    assert!(l.contains("y yes") && l.contains("n/esc cancel"), "{l}");
    assert!(!l.contains("r register"), "{l}");
}

#[test]
fn the_summary_row_takes_drops_for_backlog_and_done() {
    let a = app(vec![ticket("R-1", Status::InReview)]);
    let (b, hits) = render(&a, &Layout::default(), 120, 30);
    let board = hits.area_of(&Hit::Part(Part::Board)).unwrap();
    let y = board.bottom() - 2; // the summary line, inside the frame
    assert!(row(&b, y).contains("backlog"), "{}", row(&b, y));
    for lane in [4, 5] {
        let r = hits
            .area_of(&Hit::Lane(lane))
            .unwrap_or_else(|| panic!("no drop region for lane {lane}"));
        assert_eq!(r.y, y, "lane {lane} region not on the summary line");
    }
}

#[test]
fn the_live_title_spins_only_while_the_ticket_works() {
    for (s, spins) in [(Status::Working, true), (Status::InReview, false)] {
        let mut a = app(vec![ticket("T-1", s)]);
        a.followed = Some("T-1".into());
        a.runner =
            Some(json!({"tickets": [{"id": "T-1", "step": "work", "index": 1, "total": 3}]}));
        notes(&mut a, 1);
        let (b, hits) = render(&a, &Layout::default(), 120, 30);
        let live = hits.area_of(&Hit::Part(Part::Live)).unwrap();
        let top = row(&b, live.y);
        let spinning = theme::SPINNER.iter().any(|c| top.contains(*c));
        assert_eq!(spinning, spins, "{s:?}: {top}");
    }
}

fn blocked(id: &str, note: &str) -> Ticket {
    let mut t = ticket(id, Status::Blocked);
    t.history = vec![HistoryEntry {
        at: OffsetDateTime::UNIX_EPOCH,
        actor: "runner".into(),
        text: format!("set status working → blocked: {note}"),
    }];
    t
}

#[test]
fn blocked_card_shows_the_start_of_its_reason() {
    let a = app(vec![blocked(
        "B-1",
        "sandbox create failed: provider already exists",
    )]);
    let (b, _) = render(&a, &Layout::default(), 140, 30);
    let t = body(&b);
    assert!(t.contains("✕ sandbox crea"), "{t}");
    assert!(!t.contains("set status"), "{t}");
}

#[test]
fn details_show_the_full_blocked_reason_wrapped_in_a_box_with_a_hint() {
    let long = "sandbox create failed: Some entity that we attempted to create already exists: \
                provider already exists (github-mh-p-t-0001-millhouse)";
    let mut a = app(vec![blocked("B-1", long)]);
    a.ticket = Some("B-1".into());
    let (b, _) = render(&a, &zoom(Part::Details), 60, 40);
    let t = all(&b);
    assert!(t.contains("╭─ blocked"), "{t}");
    // every word of the reason is on screen, none cut at the edge
    for word in long.split_whitespace() {
        assert!(t.contains(word), "missing {word}\n{t}");
    }
    assert!(t.contains("openshell provider delete"), "{t}");
}

#[test]
fn blocked_hint_falls_back_to_queue_again() {
    assert_eq!(
        blocked_hint(None, "disk full"),
        "fix the cause, then q to queue it again"
    );
    assert!(blocked_hint(None, crate::runner::LOST_RUN).contains("server restarted"));
    assert_eq!(
        blocked_hint(Some("github_token"), "GitHub refused the token"),
        "t: set the GitHub token"
    );
}

#[test]
fn a_run_waiting_for_its_sandbox_says_why_on_card_and_details() {
    let why = "waiting for sandbox mh-p-proj to finish being created";
    let mut a = app(vec![ticket("W-1", Status::Working)]);
    a.ticket = Some("W-1".into());
    a.runner = Some(json!({"tickets": [{"id": "W-1", "waiting": why}]}));
    let (b, _) = render(&a, &Layout::default(), 200, 30);
    let t = body(&b);
    assert!(t.contains("◌ waiting for sandbox"), "{t}");
    let (b, _) = render(&a, &zoom(Part::Details), 100, 30);
    let t = all(&b);
    assert!(t.contains("waiting  waiting for sandbox mh-p-proj"), "{t}");
}

#[test]
fn a_run_between_steps_keeps_its_step_on_the_card() {
    let mut a = app(vec![ticket("W-1", Status::Working)]);
    a.runner = Some(json!({"tickets": [
        {"id": "W-1", "step": "agent", "index": 2, "total": 3, "waiting": "slot"}
    ]}));
    let (b, _) = render(&a, &Layout::default(), 200, 30);
    assert!(body(&b).contains("agent 2/3"), "{}", body(&b));
}

fn text_of(l: &ratatui::text::Line) -> String {
    l.spans.iter().map(|s| s.content.as_ref()).collect()
}

fn fg_of(l: &ratatui::text::Line) -> Option<ratatui::style::Color> {
    l.spans.last().and_then(|s| s.style.fg).or(l.style.fg)
}

fn feed(events: &[Event], open: &[u64]) -> Vec<ratatui::text::Line<'static>> {
    Feed::new().open(open).lines(events)
}

/// The inputs of one drawing of a feed, with defaults a test overrides.
struct Feed {
    width: usize,
    open: std::collections::BTreeSet<u64>,
    sent: Vec<crate::tui::state::SentMsg>,
    queued: Vec<serde_json::Value>,
    notice: Option<String>,
    key: AgentKey,
    /// Seconds after the first event that "now" is, and when each event came.
    now: u64,
    times: Vec<u64>,
    offset: i32,
}

impl Feed {
    fn new() -> Feed {
        Feed {
            width: 100,
            open: Default::default(),
            sent: vec![],
            queued: vec![],
            notice: None,
            key: AgentKey::Main,
            now: 0,
            times: vec![],
            offset: 0,
        }
    }
    fn open(mut self, o: &[u64]) -> Feed {
        self.open = o.iter().copied().collect();
        self
    }
    fn width(mut self, w: usize) -> Feed {
        self.width = w;
        self
    }
    fn key(mut self, k: AgentKey) -> Feed {
        self.key = k;
        self
    }
    fn now(mut self, s: u64) -> Feed {
        self.now = s;
        self
    }
    fn offset(mut self, secs: i32) -> Feed {
        self.offset = secs;
        self
    }
    fn times(mut self, t: &[u64]) -> Feed {
        self.times = t.to_vec();
        self
    }
    fn lines(&self, events: &[Event]) -> Vec<ratatui::text::Line<'static>> {
        let t0 = std::time::Instant::now();
        let mut ag = crate::tui::agents::Agents::new();
        for (i, e) in events.iter().enumerate() {
            let at = self.times.get(i).copied().unwrap_or(0);
            ag.apply_at(e, t0 + std::time::Duration::from_secs(at));
        }
        crate::tui::view::feed_lines(
            &ag,
            &self.key,
            &crate::tui::view::FeedView {
                width: self.width,
                open: &self.open,
                cursor: None,
                now: t0 + std::time::Duration::from_secs(self.now),
                sent: &self.sent,
                queued: &self.queued,
                notice: self.notice.as_deref(),
                offset_secs: Some(self.offset),
            },
        )
    }
    fn text(&self, events: &[Event]) -> Vec<String> {
        self.lines(events).iter().map(text_of).collect()
    }
}

fn step_ev(first_line: crate::live::FirstLine) -> Event {
    Event::Step {
        index: 2,
        total: 5,
        name: "agent".into(),
        attempt: 1,
        job: None,
        claude: true,
        first_line,
        steering: false,
        held: false,
        ready: None,
    }
}

fn user_ev(seq: u64, text: &str) -> Event {
    Event::User {
        seq,
        text: text.into(),
        at: Some("2026-11-25T14:06:12.000Z".into()),
        images: vec![],
    }
}

fn tool_ev(seq: u64, id: &str, tool: &str) -> Event {
    Event::Tool {
        seq,
        id: id.into(),
        parent: None,
        tool: tool.into(),
        summary: "src/a.rs".into(),
        diff: None,
        todos: None,
        to: None,
        description: None,
    }
}

fn result_ev(seq: u64, id: &str, head: String, lines: u32) -> Event {
    Event::ToolResult {
        seq,
        r#for: id.into(),
        parent: None,
        ok: true,
        head,
        lines,
        agent_id: None,
    }
}

use crate::live::FirstLine;

#[test]
fn the_prompt_folds_and_is_never_drawn_as_yours() {
    let prompt = (1..=23)
        .map(|i| format!("prompt line {i}"))
        .collect::<Vec<_>>()
        .join("\n");
    let ev = [step_ev(FirstLine::Prompt), user_ev(7, &prompt)];
    let t = Feed::new().text(&ev);
    assert!(t.contains(&"▸ step prompt (23 lines)".to_string()), "{t:?}");
    assert!(t.iter().all(|l| !l.starts_with('>')), "{t:?}");
    assert!(!t.iter().any(|l| l.contains("prompt line 5")), "{t:?}");
    // opened by its seq: every line, faint
    let l = Feed::new().open(&[7]).lines(&ev);
    let t: Vec<String> = l.iter().map(text_of).collect();
    assert!(t.iter().any(|x| x.contains("prompt line 23")), "{t:?}");
    let i = t.iter().position(|x| x.contains("prompt line 5")).unwrap();
    assert_eq!(fg_of(&l[i]), Some(paint(theme::FAINT)));
    assert!(t.iter().all(|l| !l.starts_with('>')), "{t:?}");
}

#[test]
fn an_owner_first_line_is_drawn_as_yours() {
    let ev = [step_ev(FirstLine::Owner), user_ev(7, "fix the typo")];
    let l = Feed::new().lines(&ev);
    let t: Vec<String> = l.iter().map(text_of).collect();
    assert!(!t.iter().any(|x| x.contains("step prompt")), "{t:?}");
    let i = t
        .iter()
        .position(|x| x == "> fix the typo")
        .unwrap_or_else(|| panic!("{t:?}"));
    assert_eq!(l[i].style.bg, Some(paint(theme::SHADE)));
    assert_eq!(t[i + 1], "  you · 14:06 · read");
    assert_eq!(fg_of(&l[i + 1]), Some(paint(theme::FAINT)));
}

#[test]
fn a_long_command_wraps_and_is_not_cut() {
    let words: Vec<String> = (0..180).map(|i| format!("w{i:03}")).collect();
    let mut e = tool_ev(1, "t1", "Bash");
    if let Event::Tool { summary, .. } = &mut e {
        *summary = words.join(" ");
    }
    let t = Feed::new().width(40).text(&[e]);
    assert!(
        t.len() > 5 && t.iter().all(|l| l.chars().count() <= 40),
        "{t:?}"
    );
    assert!(t[0].starts_with("⏺ Bash(w000"), "{}", t[0]);
    let all = t.join(" ");
    for w in &words {
        assert!(all.contains(w.as_str()), "{w} missing");
    }
    // one word longer than the line is broken, never dropped
    let mut e = tool_ev(1, "t1", "Bash");
    if let Event::Tool { summary, .. } = &mut e {
        *summary = "x".repeat(900);
    }
    let t = Feed::new().width(40).text(&[e]);
    let xs: usize = t.iter().map(|l| l.matches('x').count()).sum();
    assert_eq!(xs, 900);
}

#[test]
fn tool_output_shows_3_lines_then_more_in_the_block() {
    let head = (1..=20)
        .map(|i| format!("l{i}"))
        .collect::<Vec<_>>()
        .join("\n");
    let ev = [tool_ev(1, "t1", "Bash"), result_ev(2, "t1", head, 25)];
    let t = Feed::new().text(&ev);
    assert_eq!(t[0], "⏺ Bash(src/a.rs)");
    assert_eq!(t[1], "  ⎿ l1");
    assert_eq!(t[3], "    l3");
    assert_eq!(t[4], "    … +22 lines");
    assert_eq!(t.len(), 5);
}

#[test]
fn markdown_is_drawn() {
    let text = "# Plan\n**bold** and `x`\n- item\n1. first\n```\ncode line\n```";
    let ev = [Event::Text {
        seq: 1,
        parent: None,
        text: text.into(),
    }];
    let l = Feed::new().lines(&ev);
    let t: Vec<String> = l.iter().map(text_of).collect();
    assert_eq!(
        t,
        [
            "⏺ Plan",
            "  bold and x",
            "  • item",
            "  1. first",
            "    code line"
        ]
    );
    let span = |line: usize, s: &str| {
        l[line]
            .spans
            .iter()
            .find(|x| x.content == s)
            .unwrap_or_else(|| panic!("no span {s:?}"))
            .style
    };
    assert!(
        span(1, "bold")
            .add_modifier
            .contains(ratatui::style::Modifier::BOLD)
    );
    assert_eq!(span(1, "x").fg, Some(paint(theme::CODE)));
    assert_eq!(span(0, "Plan").fg, Some(paint(theme::BRIGHT)));
    assert!(
        span(0, "Plan")
            .add_modifier
            .contains(ratatui::style::Modifier::BOLD)
    );
    assert_eq!(fg_of(&l[4]), Some(paint(theme::CODE)));
}

fn sub_call(seq: u64, id: &str, name: &str) -> Event {
    let mut e = tool_ev(seq, id, "Agent");
    if let Event::Tool {
        summary,
        description,
        ..
    } = &mut e
    {
        *summary = "the prompt".into();
        *description = Some(name.into());
    }
    e
}

fn inner_call(seq: u64, parent: &str, id: &str, tool: &str, summary: &str) -> Event {
    let mut e = tool_ev(seq, id, tool);
    if let Event::Tool {
        parent: p,
        summary: s,
        ..
    } = &mut e
    {
        *p = Some(parent.into());
        *s = summary.into();
    }
    e
}

#[test]
fn a_running_sub_agent_shows_its_calls_under_a_rule() {
    let ev = [
        sub_call(1, "h1", "find auth"),
        inner_call(2, "h1", "g1", "Grep", "fn login"),
        inner_call(3, "h1", "g2", "Bash", "cargo test"),
    ];
    let t = Feed::new().times(&[0, 1, 2]).now(62).text(&ev);
    assert_eq!(t[0], "◐ Agent(find auth) · running 1m2s");
    assert_eq!(t[1], "  │ ⏺ Grep(fn login)");
    assert_eq!(t[2], "  │ ◐ Bash(cargo test)");
    assert_eq!(t.len(), 3, "{t:?}");
}

#[test]
fn a_done_sub_agent_folds_to_one_line() {
    let ev = [
        sub_call(1, "h1", "read tests"),
        inner_call(2, "h1", "g1", "Grep", "fn login"),
        inner_call(3, "h1", "g2", "Read", "src/a.rs"),
        result_ev(4, "h1", "Login is tested in tests/auth.rs\nmore".into(), 2),
    ];
    let t = Feed::new().times(&[0, 5, 6, 38]).now(60).text(&ev);
    assert_eq!(
        t,
        [
            "⏺ Agent(read tests)",
            "  ⎿ Login is tested in tests/auth.rs · 2 tool calls · 38s"
        ]
    );
    // its own transcript still shows its calls
    let t = Feed::new()
        .key(AgentKey::SubAgent("h1".into()))
        .times(&[0, 5, 6, 38])
        .text(&ev);
    assert_eq!(t[0], "⏺ Grep(fn login)");
}

#[test]
fn a_message_with_images_shows_each_by_name_and_size() {
    let has = |t: &[String], s: &str| t.iter().any(|l| l == s);
    let img = |name: &str, bytes| crate::live::ImageNote {
        name: name.into(),
        bytes,
    };
    let with_images = Event::User {
        seq: 2,
        text: "what is this?".into(),
        at: Some("2026-11-25T14:06:12.000Z".into()),
        images: vec![img("shot.png", 120 * 1024), img("b.gif", 2_516_582)],
    };
    let t = Feed::new().text(&[step_ev(FirstLine::Prompt), user_ev(1, "p"), with_images]);
    assert!(has(&t, "> what is this?"), "{t:?}");
    assert!(has(&t, "  [image: shot.png 120 KB]"), "{t:?}");
    assert!(has(&t, "  [image: b.gif 2.4 MB]"), "{t:?}");
    // images only: the first row is the first image
    let only = Event::User {
        seq: 2,
        text: String::new(),
        at: None,
        images: vec![img("a.png", 1000)],
    };
    let t = Feed::new().text(&[step_ev(FirstLine::Prompt), user_ev(1, "p"), only]);
    assert!(has(&t, "> [image: a.png 1 KB]"), "{t:?}");
    // sent and queued ones too
    let mut f = Feed::new();
    f.sent = vec![crate::tui::state::SentMsg {
        text: "sent".into(),
        at: OffsetDateTime::from_unix_timestamp(1_700_000_000).unwrap(),
        images: vec![img("s.png", 2048)],
    }];
    f.queued = vec![json!({"text": "later", "target": null,
        "queued_at": "2026-11-25T14:10:00Z",
        "images": [{"file": "1-1.png", "name": "q.png", "media_type": "image/png", "bytes": 4096}]})];
    let t = f.text(&[]);
    assert!(has(&t, "  [image: s.png 2 KB]"), "{t:?}");
    assert!(has(&t, "  [image: q.png 4 KB]"), "{t:?}");
}

#[test]
fn message_statuses_follow_the_events() {
    let step = || step_ev(FirstLine::Prompt);
    let has = |t: &[String], s: &str| t.iter().any(|l| l == s);
    // a plain message: read (the first user event is the prompt)
    let t = Feed::new().text(&[step(), user_ev(1, "hi"), user_ev(2, "again")]);
    assert!(
        has(&t, "> again") && has(&t, "  you · 14:06 · read"),
        "{t:?}"
    );
    // sent (not read yet), queued, and the notice last
    let mut f = Feed::new();
    f.sent = vec![crate::tui::state::SentMsg {
        text: "just sent".into(),
        at: OffsetDateTime::from_unix_timestamp(1_700_000_000).unwrap(),
        images: vec![],
    }];
    f.queued = vec![json!({"text": "later", "target": null,
        "queued_at": "2026-11-25T14:10:00Z"})];
    f.notice = Some("files changed; a follow-up run would check and push them".into());
    let t = f.text(&[step(), user_ev(1, "p")]);
    assert!(
        has(&t, "> just sent") && has(&t, "  you · 22:13 · sent"),
        "{t:?}"
    );
    assert!(
        has(&t, "> later") && has(&t, "  you · 14:10 · queued"),
        "{t:?}"
    );
    assert_eq!(
        t.last().unwrap(),
        "files changed; a follow-up run would check and push them"
    );
}

fn live_app(ids: &[&str]) -> App {
    let mut a = app(vec![ticket("T-1", Status::Working)]);
    a.followed = Some("T-1".into());
    for (i, id) in ids.iter().enumerate() {
        a.apply_live("T-1", &sub_call(i as u64 + 1, id, &format!("sub {id}")));
    }
    a
}

#[test]
fn the_agents_list_is_on_the_left_when_wide_and_hidden_when_narrow() {
    let mut a = live_app(&["h1"]);
    a.runner = Some(json!({"tickets": [
        {"id": "T-1", "step": "agent", "index": 2, "total": 5, "attempt": 1, "spent_usd": 0.41}
    ]}));
    let (b, hits) = render(&a, &zoom(Part::Live), 100, 30);
    let t = all(&b);
    let y = hits.area_of(&Hit::Tab(AgentKey::Main)).unwrap().y;
    let r = row(&b, y);
    let x = r.chars().position(|c| c == 'm').unwrap();
    assert!((1..=20).contains(&x), "{r}");
    assert!(r.contains("◐ main"), "{r}");
    let m = hits.area_of(&Hit::Tab(AgentKey::Main)).unwrap();
    assert!(m.x == 1 && m.right() <= 21, "{m:?}");
    // main is the one shown: bold; the row is highlighted only while the list has the keys
    assert!(
        b[(3, m.y)]
            .modifier
            .contains(ratatui::style::Modifier::BOLD),
        "{r}"
    );
    assert_ne!(b[(1, m.y)].bg, paint(theme::SELECTION));
    let sub = hits
        .area_of(&Hit::Tab(AgentKey::SubAgent("h1".into())))
        .unwrap();
    assert!(row(&b, sub.y).contains("  ◐ sub h1"), "{}", row(&b, sub.y));
    assert!(
        t.contains("sub-agents run") && t.contains("inside main"),
        "{t}"
    );
    assert!(t.contains("j/k agent · enter"), "{t}");
    // the header: left title, right step progress
    let top = row(&b, 0);
    assert!(
        top.contains("T-1") && top.contains("agent 2/5 · try 1 · $0.41"),
        "{top}"
    );
    // narrow: tabs on the first row below the `claude │ steps` row, no list
    let (b, hits) = render(&a, &zoom(Part::Live), 59, 30);
    let t = all(&b);
    assert!(
        !t.contains("sub-agents run") && !t.contains("j/k agent"),
        "{t}"
    );
    let m = hits.area_of(&Hit::Tab(AgentKey::Main)).unwrap();
    let s = hits
        .area_of(&Hit::Tab(AgentKey::SubAgent("h1".into())))
        .unwrap();
    assert_eq!(
        (m.y, s.y),
        (2, 2),
        "tabs share the row below the live tabs row"
    );
}

#[test]
fn a_running_agent_shows_its_elapsed_time_in_the_list() {
    let a = live_app(&["h1"]);
    let (b, hits) = render(&a, &zoom(Part::Live), 100, 30);
    let m = hits.area_of(&Hit::Tab(AgentKey::Main)).unwrap();
    assert!(row(&b, m.y).contains("main"), "{}", row(&b, m.y));
    assert!(row(&b, m.y).contains("0s"), "{}", row(&b, m.y));
}

#[test]
fn the_end_of_a_step_says_passed_with_turns_time_and_cost() {
    let end = |outcome: &str| Event::End {
        seq: 9,
        turns: Some(3),
        cost_usd: Some(0.08),
        outcome: outcome.into(),
        duration_ms: Some(41_000),
    };
    let l = Feed::new().lines(&[end("success")]);
    assert_eq!(text_of(&l[0]), "✓ step passed · 3 turns · 41s · $0.08");
    assert_eq!(fg_of(&l[0]), Some(paint(theme::DONE)));
    let l = Feed::new().lines(&[end("exit code 2")]);
    assert_eq!(text_of(&l[0]), "✕ exit code 2 · 3 turns · 41s · $0.08");
    assert_eq!(fg_of(&l[0]), Some(paint(theme::FAILED)));
}

#[test]
fn message_times_show_in_the_viewers_offset() {
    let ev = [step_ev(FirstLine::Owner), user_ev(1, "hi")];
    // 14:06 UTC is 16:06 two hours east and 09:06 five hours west
    assert!(
        Feed::new()
            .offset(7200)
            .text(&ev)
            .contains(&"  you · 16:06 · read".to_string())
    );
    assert!(
        Feed::new()
            .offset(-5 * 3600)
            .text(&ev)
            .contains(&"  you · 09:06 · read".to_string())
    );
    let mut f = Feed::new().offset(7200);
    f.sent = vec![crate::tui::state::SentMsg {
        text: "s".into(),
        at: OffsetDateTime::from_unix_timestamp(1_700_000_000).unwrap(),
        images: vec![],
    }];
    f.queued = vec![json!({"text": "q", "target": null, "queued_at": "2026-11-25T23:30:00Z"})];
    let t = f.text(&[]);
    assert!(t.contains(&"  you · 00:13 · sent".to_string()), "{t:?}");
    assert!(t.contains(&"  you · 01:30 · queued".to_string()), "{t:?}");
}

#[test]
fn a_long_call_under_a_running_sub_agent_neither_overflows_nor_loses_text() {
    let words: Vec<String> = (0..60).map(|i| format!("w{i:03}")).collect();
    let ev = [
        sub_call(1, "h1", "find"),
        inner_call(2, "h1", "g1", "Bash", &words.join(" ")),
    ];
    let t = Feed::new().width(40).times(&[0, 1]).now(5).text(&ev);
    assert!(
        t.len() > 4 && t.iter().all(|l| l.chars().count() <= 40),
        "{t:?}"
    );
    let all = t.join(" ");
    for w in &words {
        assert!(all.contains(w.as_str()), "{w} missing");
    }
}

#[test]
fn saved_transcripts_show_no_made_up_times() {
    let t0 = std::time::Instant::now();
    let mut ag = crate::tui::agents::Agents::untimed();
    for e in [
        sub_call(1, "h1", "read tests"),
        result_ev(2, "h1", "answer".into(), 1),
    ] {
        ag.apply_at(&e, t0);
    }
    let v = crate::tui::view::FeedView {
        width: 100,
        open: &Default::default(),
        cursor: None,
        now: t0,
        sent: &[],
        queued: &[],
        notice: None,
        offset_secs: Some(0),
    };
    let t: Vec<String> = crate::tui::view::feed_lines(&ag, &AgentKey::Main, &v)
        .iter()
        .map(text_of)
        .collect();
    assert_eq!(t[1], "  ⎿ answer · 0 tool calls");
}

#[test]
fn without_a_step_before_it_a_user_event_is_the_owners() {
    // the step line was evicted, or a saved transcript has none
    let t = Feed::new().text(&[user_ev(1, "do it")]);
    assert_eq!(t[0], "> do it");
    assert!(!t.iter().any(|l| l.contains("step prompt")));
    // only the first user line after a prompt step folds
    let t = Feed::new().text(&[
        step_ev(FirstLine::Prompt),
        user_ev(1, "p"),
        user_ev(2, "mine"),
    ]);
    assert!(t.contains(&"▸ step prompt (1 line)".to_string()));
    assert!(t.contains(&"> mine".to_string()));
}

#[test]
fn the_prompt_row_is_a_block_next_to_the_tools() {
    let mut a = app(vec![ticket("T-1", Status::Working)]);
    a.followed = Some("T-1".into());
    for e in [
        step_ev(FirstLine::Prompt),
        user_ev(5, "a\nb"),
        tool_ev(6, "t1", "Bash"),
    ] {
        a.apply_live("T-1", &e);
    }
    assert_eq!(crate::tui::view::box_seqs(&a), [5, 6]);
}

#[test]
fn an_edit_box_shows_red_and_green_lines_then_more() {
    let mut t = tool_ev(1, "t1", "Edit");
    if let Event::Tool { diff, .. } = &mut t {
        *diff = Some(crate::live::Diff {
            lines: vec![
                crate::live::DiffLine {
                    added: false,
                    text: "old".into(),
                },
                crate::live::DiffLine {
                    added: true,
                    text: "new".into(),
                },
            ],
            more: 7,
        });
    }
    let l = feed(&[t], &[]);
    let t: Vec<String> = l.iter().map(text_of).collect();
    assert_eq!(t[0], "⏺ Edit(src/a.rs)");
    assert_eq!(t[1], "  ⎿ - old");
    assert_eq!(t[2], "    + new");
    assert_eq!(t[3], "    +7 more");
    assert_eq!(fg_of(&l[1]), Some(paint(theme::FAILED)));
    assert_eq!(fg_of(&l[2]), Some(paint(theme::DONE)));
    // an empty diff draws no body
    let mut e = tool_ev(2, "t2", "Write");
    if let Event::Tool { diff, .. } = &mut e {
        *diff = Some(crate::live::Diff {
            lines: vec![],
            more: 0,
        });
    }
    assert_eq!(feed(&[e], &[]).len(), 1);
}

#[test]
fn a_todowrite_box_shows_the_list_with_glyphs() {
    let mut t = tool_ev(1, "t1", "TodoWrite");
    if let Event::Tool { todos, .. } = &mut t {
        *todos = Some(
            [("a", "pending"), ("b", "in_progress"), ("c", "completed")]
                .iter()
                .map(|(x, s)| crate::live::Todo {
                    text: x.to_string(),
                    status: s.to_string(),
                })
                .collect(),
        );
    }
    let t: Vec<String> = feed(&[t], &[]).iter().map(text_of).collect();
    assert_eq!(t[1..], ["  ⎿ ☐ a", "    ◐ b", "    ☑ c"]);
}

#[test]
fn tool_output_is_collapsed_to_3_lines_until_opened() {
    let head = (1..=20)
        .map(|i| format!("l{i}"))
        .collect::<Vec<_>>()
        .join("\n");
    let ev = [tool_ev(1, "t1", "Bash"), result_ev(2, "t1", head, 25)];
    let t: Vec<String> = feed(&ev, &[]).iter().map(text_of).collect();
    assert_eq!(t.len(), 1 + 3 + 1, "{t:?}");
    assert_eq!(t[4], "    … +22 lines");
    let t: Vec<String> = feed(&ev, &[1]).iter().map(text_of).collect();
    assert_eq!(t.len(), 1 + 20 + 1);
    assert_eq!(t[21], "    … +5 lines");
    // a head longer than `lines` says nothing negative
    let ev = [
        tool_ev(1, "t1", "Bash"),
        result_ev(2, "t1", "a\nb\nc\nd".into(), 2),
    ];
    let t: Vec<String> = feed(&ev, &[]).iter().map(text_of).collect();
    assert_eq!(t.len(), 4);
}

#[test]
fn the_feed_at_100x30_draws_boxes() {
    let mut a = app(vec![ticket("T-1", Status::Working)]);
    a.followed = Some("T-1".into());
    let mut edit = tool_ev(2, "t1", "Edit");
    if let Event::Tool { diff, .. } = &mut edit {
        *diff = Some(crate::live::Diff {
            lines: vec![
                crate::live::DiffLine {
                    added: false,
                    text: "let a = 1;".into(),
                },
                crate::live::DiffLine {
                    added: true,
                    text: "let a = 2;".into(),
                },
            ],
            more: 3,
        });
    }
    let head = (1..=20)
        .map(|i| format!("out {i}"))
        .collect::<Vec<_>>()
        .join("\n");
    for e in [
        Event::User {
            seq: 1,
            text: "fix the thing\nsecond line".into(),
            at: None,
            images: vec![],
        },
        edit,
        Event::Text {
            seq: 3,
            parent: None,
            text: "Done with the edit, now running the tests.".into(),
        },
        tool_ev(4, "t2", "Bash"),
        result_ev(5, "t2", head, 25),
    ] {
        a.apply_live("T-1", &e);
    }
    let (b, _) = render(&a, &zoom(Part::Live), 100, 30);
    println!("{}", body(&b));
    assert!(all(&b).contains("+22 lines"));
}

#[test]
fn an_opened_box_taller_than_the_window_keeps_its_header_in_view() {
    let mut a = app(vec![ticket("T-1", Status::Working)]);
    a.followed = Some("T-1".into());
    let head = (1..=20)
        .map(|i| format!("o{i}"))
        .collect::<Vec<_>>()
        .join("\n");
    a.apply_live("T-1", &tool_ev(1, "t1", "Bash"));
    a.apply_live("T-1", &result_ev(2, "t1", head, 20));
    a.live_height.set(8);
    a.live_open.insert(1);
    a.live_cursor = Some(1);
    crate::tui::view::keep_box_in_view(&mut a, 1);
    // 21 box lines, window 8: the header is the first line shown
    assert_eq!(a.live_scroll, 21 - 8);
}

#[test]
fn one_hidden_line_is_singular() {
    let ev = [
        tool_ev(1, "t1", "Bash"),
        result_ev(2, "t1", "a\nb\nc".into(), 4),
    ];
    let t: Vec<String> = feed(&ev, &[]).iter().map(text_of).collect();
    assert_eq!(t[4], "    … +1 line");
}

// ---- the input line (spec §2)

fn hint_app(case: &serde_json::Value) -> App {
    let status: Status = serde_json::from_value(case["status"].clone()).unwrap();
    let mut a = app(vec![ticket("T-1", status)]);
    let mut tickets = vec![];
    if let Some(entry) = case["entry"].as_object() {
        let mut e = entry.clone();
        e.insert("id".into(), json!("T-1"));
        tickets.push(json!(e));
    }
    a.runner = Some(json!({"tickets": tickets, "chat": {"T-1": case["chat"].clone()}}));
    a
}

fn hint_target(case: &serde_json::Value) -> Option<crate::tui::agents::AgentView> {
    let t = case["target"].as_object()?;
    Some(crate::tui::agents::AgentView {
        key: AgentKey::SubAgent("c1".into()),
        label: t["label"].as_str().unwrap().into(),
        state: crate::tui::agents::AgentState::Working,
        agent_id: t["id"].as_str().map(str::to_string),
        tool_calls: 0,
        took: None,
    })
}

#[test]
fn a_running_claude_step_is_its_own_hint() {
    let a = working_app(None);
    assert_eq!(
        input_hint(&a, "T-1", crate::runner_state::Mode::FollowUp, None),
        Hint::Running("> type to the agent".into())
    );
}

#[test]
fn input_hint_follows_the_ticket_state() {
    let cases: Vec<serde_json::Value> =
        serde_json::from_str(include_str!("../../../tests/fixtures/input-line.json")).unwrap();
    assert!(cases.len() >= 20);
    for case in &cases {
        let a = hint_app(case);
        let mode: crate::runner_state::Mode = serde_json::from_value(case["mode"].clone()).unwrap();
        let target = hint_target(case);
        let hint = input_hint(&a, "T-1", mode, target.as_ref());
        let want = &case["expect"];
        let kind = match &hint {
            Hint::Send(_) | Hint::Running(_) => "send",
            Hint::Choose(_) => "choose",
            Hint::Answer => "answer",
            Hint::Refused(_) => "refused",
        };
        assert_eq!(kind, want["kind"], "{}", case["name"]);
        assert_eq!(
            hint.line(),
            want["text"].as_str().unwrap(),
            "{}",
            case["name"]
        );
    }
}

fn working_app(id: Option<&str>) -> App {
    let mut a = live_app(&["h1"]);
    a.runner = Some(
        json!({"tickets": [{"id": "T-1", "step": "agent", "index": 1, "total": 2,
        "attempt": 1, "claude": true, "job": "j1"}], "chat": {}}),
    );
    if let Some(id) = id {
        a.apply_live(
            "T-1",
            &Event::ToolResult {
                seq: 50,
                r#for: "h1".into(),
                parent: None,
                ok: true,
                head: "done".into(),
                lines: 1,
                agent_id: Some(id.into()),
            },
        );
    }
    a.agent = AgentKey::SubAgent("h1".into());
    a
}

#[test]
fn the_input_line_is_always_drawn_at_the_bottom_of_the_live_part() {
    let a = working_app(None);
    let (b, hits) = render(&a, &zoom(Part::Live), 100, 30);
    let live = hits.area_of(&Hit::Part(Part::Live)).unwrap();
    let last_inner = live.bottom() - 2;
    assert!(
        row(&b, last_inner).contains("> i to type to the agent"),
        "{}",
        row(&b, last_inner)
    );
    assert!(row(&b, live.bottom() - 1).contains('╰'));
    // unzoomed too, and in a ticket that is not running
    let (b, hits) = render(&a, &Layout::default(), 100, 30);
    let live = hits.area_of(&Hit::Part(Part::Live)).unwrap();
    assert!(row(&b, live.bottom() - 2).contains("> i to type to the agent"));
    let mut done = app(vec![ticket("T-1", Status::Working)]);
    done.followed = Some("T-1".into());
    done.runner = Some(json!({"tickets": [], "chat": {"T-1": {"session": false, "queued": []}}}));
    done.set_tickets(vec![ticket("T-1", Status::Working)]);
    let (b, hits) = render(&done, &zoom(Part::Live), 100, 30);
    let live = hits.area_of(&Hit::Part(Part::Live)).unwrap();
    assert!(
        row(&b, live.bottom() - 2).contains("> i to type · queued: goes in when the run starts"),
        "{}",
        row(&b, live.bottom() - 2)
    );
}

#[test]
fn a_sub_agent_without_an_id_is_not_offered_as_a_target() {
    let a = working_app(None);
    let (b, hits) = render(&a, &zoom(Part::Live), 100, 30);
    let live = hits.area_of(&Hit::Part(Part::Live)).unwrap();
    let line = row(&b, live.bottom() - 2);
    assert!(line.contains("> i to type to the agent"), "{line}");
    let a = working_app(Some("a6f2fde616f365df0"));
    let (b, hits) = render(&a, &zoom(Part::Live), 100, 30);
    let live = hits.area_of(&Hit::Part(Part::Live)).unwrap();
    let line = row(&b, live.bottom() - 2);
    assert!(
        line.contains("> i to type · to sub h1 (via main)"),
        "{line}"
    );
}

fn plain_step(name: &str, claude: bool) -> Event {
    Event::Step {
        index: 1,
        total: 3,
        name: name.into(),
        attempt: 1,
        job: None,
        claude,
        first_line: Default::default(),
        steering: false,
        held: false,
        ready: None,
    }
}

#[test]
fn a_blocked_ticket_that_only_prepared_shows_no_agents_and_no_spinner() {
    let mut a = app(vec![ticket("B-1", Status::Blocked)]);
    a.ticket = Some("B-1".into());
    a.apply_live("B-1", &plain_step("prepare", false));
    let (b, _) = render(&a, &Layout::default(), 120, 30);
    let t = all(&b);
    assert!(!t.contains("agents"), "{t}");
    for s in theme::SPINNER {
        assert!(!t.contains(s), "spinner {s} in {t}");
    }
    let (b, _) = render(&a, &zoom(Part::Details), 100, 30);
    assert!(!all(&b).contains("agents"));
}

#[test]
fn main_does_not_spin_while_a_running_ticket_is_still_preparing() {
    let mut a = app(vec![ticket("W-2", Status::Working)]);
    a.ticket = Some("W-2".into());
    a.followed = Some("W-2".into());
    a.runner = Some(json!({"tickets": [{"id": "W-2", "step": "prepare", "index": 1, "total": 3}]}));
    a.apply_live("W-2", &plain_step("prepare", false));
    // wide (agents list) and narrow (tabs): the placeholder `main` is idle
    for w in [140, 50] {
        let (b, _) = render(&a, &zoom(Part::Live), w, 30);
        let t = all(&b);
        // The frame's title spins for a working ticket; the `main` row must not.
        let row = t
            .lines()
            .find(|l| l.contains("main"))
            .unwrap_or_else(|| panic!("{t}"));
        assert!(!row.contains('◐'), "{row}");
        for s in theme::SPINNER {
            assert!(!row.contains(s), "spinner {s} in {row}");
        }
    }
    // the Claude step starts: now it works
    a.apply_live("W-2", &plain_step("agent", true));
    let (b, _) = render(&a, &zoom(Part::Live), 140, 30);
    assert!(all(&b).contains('◐'));
}

#[test]
fn a_working_agent_of_a_ticket_the_runner_does_not_run_does_not_spin() {
    let mut a = app(vec![ticket("W-1", Status::Working)]);
    a.ticket = Some("W-1".into());
    a.followed = Some("W-1".into());
    a.apply_live("W-1", &plain_step("work", true));
    // no runner entry: the agent is drawn stopped, in every part
    let (b, _) = render(&a, &Layout::default(), 140, 30);
    let t = all(&b);
    for s in theme::SPINNER {
        assert!(!t.contains(s), "spinner {s} in {t}");
    }
    assert!(!t.contains('◐'), "{t}");
    // the runner runs it: it spins again
    a.runner = Some(json!({"tickets": [{"id": "W-1", "step": "work", "index": 1, "total": 3}]}));
    let (b, _) = render(&a, &Layout::default(), 140, 30);
    let t = all(&b);
    assert!(theme::SPINNER.iter().any(|s| t.contains(*s)), "{t}");
}

// ---- the zoomed live part: focus, scroll, input line, separators (owner's review 2026-11-25)

/// The zoomed live part of a working `T-1` with `n` note lines, the list wide enough to show.
fn zoomed_feed(n: u64) -> App {
    let mut a = app(vec![ticket("T-1", Status::Working)]);
    a.followed = Some("T-1".into());
    notes(&mut a, n);
    a
}

/// The row whose text contains `s`.
fn row_with(b: &Buffer, s: &str) -> u16 {
    (0..b.area.height)
        .find(|y| row(b, *y).contains(s))
        .unwrap_or_else(|| panic!("no row with {s:?} in\n{}", all(b)))
}

/// The column (in cells) where `s` starts on row `y`.
fn col_of(b: &Buffer, y: u16, s: &str) -> u16 {
    let r = row(b, y);
    let i = r.find(s).unwrap_or_else(|| panic!("no {s:?} in {r}"));
    r[..i].chars().count() as u16
}

#[test]
fn the_focused_side_of_the_zoomed_live_part_is_marked_and_the_other_faint() {
    let mut a = live_app(&["h1"]);
    a.live_focus = LiveFocus::Transcript;
    let (b, hits) = render(&a, &zoom(Part::Live), 100, 30);
    // the transcript has a heading too, naming the agent it shows
    let y = row_with(&b, "agents");
    assert!(row(&b, y).contains("transcript · main"), "{}", row(&b, y));
    let agents = col_of(&b, y, "agents");
    let feed = col_of(&b, y, "transcript");
    assert_eq!(b[(agents, y)].fg, paint(theme::FAINT), "list not focused");
    assert_eq!(b[(feed, y)].fg, paint(theme::YOU), "transcript focused");
    // the list's row of the shown agent is not highlighted while the list has no focus
    let m = hits.area_of(&Hit::Tab(AgentKey::Main)).unwrap().y;
    assert_ne!(b[(1, m)].bg, paint(theme::SELECTION));
    // the list focused: the other way round, and its cursor row highlighted
    a.live_focus = LiveFocus::List;
    let (b, _) = render(&a, &zoom(Part::Live), 100, 30);
    assert_eq!(b[(agents, y)].fg, paint(theme::YOU), "list focused");
    assert_eq!(b[(feed, y)].fg, paint(theme::FAINT));
    assert_eq!(b[(1, m)].bg, paint(theme::SELECTION));
}

fn focused(p: Part) -> Layout {
    Layout {
        focus: p,
        ..Layout::default()
    }
}

#[test]
fn the_live_part_focused_but_not_zoomed_marks_its_side_and_the_footer_lists_its_keys() {
    let mut a = live_app(&["h1"]);
    a.live_focus = LiveFocus::List;
    let (b, _) = render(&a, &focused(Part::Live), 200, 40);
    let y = row_with(&b, "transcript · main");
    let agents = col_of(&b, y, "agents");
    let feed = col_of(&b, y, "transcript");
    assert_eq!(b[(agents, y)].fg, paint(theme::YOU), "list focused");
    assert_eq!(b[(feed, y)].fg, paint(theme::FAINT));
    let foot = row(&b, 39);
    assert!(
        foot.contains("j/k agent") && foot.contains("l transcript") && foot.contains("z zoom"),
        "{foot}"
    );
    assert!(
        !foot.contains("h/l lane") && !foot.contains("unzoom"),
        "{foot}"
    );
    a.live_focus = LiveFocus::Transcript;
    let (b, _) = render(&a, &focused(Part::Live), 200, 40);
    assert_eq!(b[(feed, y)].fg, paint(theme::YOU), "transcript focused");
    let foot = row(&b, 39);
    assert!(
        foot.contains("j/k scroll") && foot.contains("{/} block") && foot.contains("h agents"),
        "{foot}"
    );
    assert!(
        foot.contains("v claude") && !foot.contains("feed split"),
        "{foot}"
    );
}

#[test]
fn the_footer_lists_the_keys_of_the_focused_part_and_the_part_keys() {
    let a = app(vec![ticket("T-1", Status::Working)]);
    for (p, want) in [
        (Part::Board, &["h/l lane", "j/k card", "H/L move card"][..]),
        (Part::Left, &["J/K project", "j/k move"][..]),
        (Part::Details, &["j/k scroll", "e edit"][..]),
    ] {
        let (b, _) = render(&a, &focused(p), 220, 30);
        let foot = row(&b, 29);
        for w in want
            .iter()
            .chain(&["[ projects", "- board", "] details", "z zoom", "? keys"])
        {
            assert!(foot.contains(w), "{p:?}: {w} not in {foot}");
        }
        assert!(!foot.contains("unzoom"), "{p:?}: {foot}");
    }
}

#[test]
fn the_keys_of_the_zoomed_live_part_follow_its_focus() {
    let mut a = live_app(&["h1"]);
    a.live_focus = LiveFocus::Transcript;
    let (b, _) = render(&a, &zoom(Part::Live), 160, 30);
    let foot = row(&b, 29);
    assert!(
        foot.contains("j/k scroll") && foot.contains("{/} block") && foot.contains("h agents"),
        "{foot}"
    );
    assert!(!foot.contains("tab agent"), "{foot}");
    a.live_focus = LiveFocus::List;
    let (b, _) = render(&a, &zoom(Part::Live), 160, 30);
    let foot = row(&b, 29);
    assert!(
        foot.contains("j/k agent") && foot.contains("enter open") && foot.contains("l transcript"),
        "{foot}"
    );
    assert!(!foot.contains("j/k scroll"), "{foot}");
    // the list's own hint says how to move between the sides
    assert!(all(&b).contains("h/l"), "{}", all(&b));
}

#[test]
fn the_feed_scrolled_to_its_top_still_fills_the_view() {
    let mut a = zoomed_feed(40);
    // as far up as `k` could take it: one line short of the whole feed
    a.live_scroll = 39;
    let (b, _) = render(&a, &zoom(Part::Live), 100, 20);
    let t = all(&b);
    assert!(t.contains("line 01"), "{t}");
    assert!(t.contains("line 10"), "the view stays full: {t}");
}

#[test]
fn the_transcript_has_a_scrollbar_when_it_overflows() {
    let mut a = zoomed_feed(40);
    let (b, _) = render(&a, &zoom(Part::Live), 100, 20);
    // the bar sits in the column left of the frame; its thumb at the bottom at the end
    let x = 98;
    let thumb: Vec<u16> = (1..18).filter(|y| b[(x, *y)].symbol() == "┃").collect();
    assert!(!thumb.is_empty(), "no thumb in\n{}", all(&b));
    assert!(*thumb.last().unwrap() >= 16, "{thumb:?}");
    a.live_scroll = 39;
    let (b, _) = render(&a, &zoom(Part::Live), 100, 20);
    let thumb: Vec<u16> = (1..18).filter(|y| b[(x, *y)].symbol() == "┃").collect();
    assert!(*thumb.first().unwrap() <= 3, "at the top: {thumb:?}");
    // a feed that fits has none
    let a = zoomed_feed(3);
    let (b, _) = render(&a, &zoom(Part::Live), 100, 20);
    assert!((1..18).all(|y| b[(x, y)].symbol() != "┃"), "{}", all(&b));
}

#[test]
fn the_input_line_says_how_to_start_typing() {
    let mut a = app(vec![ticket("T-1", Status::InReview)]);
    a.followed = Some("T-1".into());
    a.runner = Some(json!({"tickets": [], "chat": {
        "T-1": {"session": true, "queued": [], "start": null}}}));
    a.apply_live("T-1", &step_ev(FirstLine::Prompt));
    let (b, _) = render(&a, &zoom(Part::Live), 100, 20);
    let line = row(&b, 17);
    assert!(line.contains("i to type"), "{line}");
    // `tab` does not switch the mode until the box is open: the line does not offer it
    assert!(!line.contains("tab"), "{line}");
    assert!(
        line.contains("follow-up run") && line.contains("the session"),
        "{line}"
    );
}

#[test]
fn a_step_announced_again_with_its_job_draws_one_separator() {
    let step = |attempt, job: Option<&str>| Event::Step {
        index: 2,
        total: 5,
        name: "agent".into(),
        attempt,
        job: job.map(String::from),
        claude: true,
        first_line: FirstLine::Prompt,
        steering: false,
        held: false,
        ready: None,
    };
    // the server announces a step before its job is known, then again with the job
    let ev = [
        step(1, None),
        step(1, Some("j1")),
        user_ev(1, "the prompt"),
        step(2, None),
        Event::Waiting { why: "slot".into() },
        step(2, Some("j2")),
        user_ev(1, "the prompt again"),
    ];
    let t = Feed::new().text(&ev);
    let n = |s: &str| t.iter().filter(|l| *l == s).count();
    assert_eq!(n("── agent · try 1 ──"), 1, "{t:?}");
    assert_eq!(n("── agent · try 2 ──"), 1, "{t:?}");
    assert_eq!(
        t.iter().filter(|l| l.starts_with("▸ step prompt")).count(),
        2,
        "{t:?}"
    );
}

#[test]
fn live_border_shows_the_steering_line() {
    let mut a = app(vec![ticket("T-1", Status::Working)]);
    a.followed = Some("T-1".into());
    let entry = |steering: bool, held: bool, ready: Value| {
        json!({"tickets": [{"id": "T-1", "step": "tests", "index": 3, "total": 5,
            "claude": true, "job": "j", "steering": steering, "held": held, "ready": ready}]})
    };
    // steering with a step ready: the line is on the border, the keys in the body
    a.runner = Some(entry(true, false, json!("tests")));
    let (b, _) = render(&a, &zoom(Part::Live), 120, 20);
    assert!(
        row(&b, 0).contains("◆ you're steering · step 3 ready: tests"),
        "{}",
        row(&b, 0)
    );
    let text = body(&b);
    assert!(
        text.contains("p: hand back (/next) · a: ask before each step [off]"),
        "{text}"
    );
    // held (ask before each step on): the other line, and the switch reads on
    a.runner = Some(entry(false, true, json!("tests")));
    let (b, _) = render(&a, &zoom(Part::Live), 140, 20);
    assert!(
        row(&b, 0).contains("◆ step 3 ready: tests · /next to start it"),
        "{}",
        row(&b, 0)
    );
    assert!(
        body(&b).contains("a: ask before each step [on]"),
        "{}",
        body(&b)
    );
    // neither: no line on the border
    a.runner = Some(entry(false, false, Value::Null));
    let (b, _) = render(&a, &zoom(Part::Live), 120, 20);
    assert!(!row(&b, 0).contains("◆ "), "{}", row(&b, 0));
    // a step that is not Claude's has no keys line
    a.runner = Some(
        json!({"tickets": [{"id": "T-1", "step": "cargo test", "index": 3,
        "total": 5, "claude": false, "job": "j"}]}),
    );
    let (b, _) = render(&a, &zoom(Part::Live), 120, 20);
    assert!(!body(&b).contains("hand back (/next)"), "{}", body(&b));
}

// ---- the live part's session tabs

/// An app following T-1 on the `claude` tab with a live pane that printed `screen`.
fn claude_app(screen: &[u8]) -> App {
    use crate::tui::pane::{Pane, PaneEv};
    let mut a = app(vec![ticket("T-1", Status::Working)]);
    a.followed = Some("T-1".into());
    a.live_tab = LiveTab::Claude;
    a.runner = Some(json!({"tickets": [], "chat": {"T-1": {"session_id": "s-1"}}}));
    let now = std::time::Instant::now();
    let mut p = Pane::new((60, 10), now);
    p.apply_at(PaneEv::Connected, now);
    p.apply_at(PaneEv::Output(screen.to_vec()), now);
    a.panes.insert("T-1".into(), p);
    a
}

#[test]
fn claude_tab_draws_the_pane_screen() {
    let a = claude_app(b"\x1b[1mREADY\x1b[0m");
    let (b, hits) = render(&a, &zoom(Part::Live), 100, 20);
    let text = body(&b);
    assert!(text.contains("READY"), "{text}");
    assert!(
        row(&b, 1).contains("claude") && row(&b, 1).contains("steps"),
        "{}",
        row(&b, 1)
    );
    assert!(hits.area_of(&Hit::LiveTab(LiveTab::Steps)).is_some());
    assert!(hits.area_of(&Hit::Pane).is_some());
    // the feed's input row is not there: the keys go to the session
    assert!(!text.contains("transcript"), "{text}");
}

#[test]
fn border_shows_in_session() {
    let mut a = claude_app(b"hi");
    let (b, _) = render(
        &a,
        &Layout {
            focus: Part::Live,
            ..Layout::default()
        },
        140,
        30,
    );
    let top = row(&b, 0) + &all(&b);
    assert!(
        top.contains("enter: go in") && top.contains("v: steps"),
        "{top}"
    );
    assert!(!top.contains("in session"));
    a.in_session = true;
    let (b, _) = render(
        &a,
        &Layout {
            focus: Part::Live,
            ..Layout::default()
        },
        140,
        30,
    );
    let text = all(&b);
    assert!(text.contains("● in session · ctrl-] leaves"), "{text}");
    assert!(!text.contains("enter: go in"), "{text}");
    // the pane drops: still in the session, the keys are paused
    a.panes
        .get_mut("T-1")
        .unwrap()
        .apply_at(crate::tui::pane::PaneEv::Lost("x".into()), Instant::now());
    let (b, _) = render(
        &a,
        &Layout {
            focus: Part::Live,
            ..Layout::default()
        },
        140,
        30,
    );
    let text = all(&b);
    assert!(
        text.contains("● in session · keys paused · ctrl-] leaves"),
        "{text}"
    );
}

#[test]
fn lost_pane_keeps_screen_and_says_retrying() {
    use crate::tui::pane::PaneEv;
    let mut a = claude_app(b"STILL HERE");
    a.panes.get_mut("T-1").unwrap().apply_at(
        PaneEv::Lost("tunnel down".into()),
        std::time::Instant::now(),
    );
    let (b, _) = render(&a, &zoom(Part::Live), 100, 20);
    let text = body(&b);
    assert!(text.contains("STILL HERE"), "{text}");
    assert!(
        text.contains("connection lost (tunnel down) · retrying"),
        "{text}"
    );
}

#[test]
fn pane_states_without_a_screen_say_why() {
    use crate::tui::pane::PaneEv;
    let mut a = claude_app(b"x");
    a.panes.get_mut("T-1").unwrap().state = crate::tui::pane::PaneState::Connecting;
    assert!(
        body(&render(&a, &zoom(Part::Live), 100, 20).0)
            .contains("connecting to the agent's session")
    );
    a.panes
        .get_mut("T-1")
        .unwrap()
        .apply_at(PaneEv::Exit(Some(0)), std::time::Instant::now());
    assert!(
        body(&render(&a, &zoom(Part::Live), 100, 20).0)
            .contains("the session's terminal closed · enter to reopen")
    );
    a.panes.clear();
    // done with a kept session id: no pane is ever opened for it, so it must not say connecting
    a.tickets[0].status = Status::Done;
    assert!(
        body(&render(&a, &zoom(Part::Live), 100, 20).0)
            .contains("the ticket is done: its worktree is gone")
    );
    a.tickets[0].status = Status::Working;
    a.runner = None;
    assert!(body(&render(&a, &zoom(Part::Live), 100, 20).0).contains("no agent session yet"));
}

#[test]
fn steps_tab_shows_the_feed() {
    let mut a = claude_app(b"SCREEN");
    a.live_tab = LiveTab::Steps;
    a.apply_live(
        "T-1",
        &Event::Note {
            seq: 1,
            text: "a note of the feed".into(),
        },
    );
    let (b, hits) = render(&a, &zoom(Part::Live), 100, 20);
    let text = body(&b);
    assert!(
        text.contains("a note of the feed") && text.contains("transcript"),
        "{text}"
    );
    assert!(!text.contains("SCREEN"), "{text}");
    assert!(hits.area_of(&Hit::LiveTab(LiveTab::Claude)).is_some());
    assert!(hits.area_of(&Hit::Pane).is_none());
}

#[test]
fn pane_size_is_the_inner_area() {
    let a = claude_app(b"x");
    let (_, hits) = render(&a, &Layout::default(), 100, 30);
    let live = hits.part(Part::Live).unwrap();
    // inside the border, below the tab row
    assert_eq!(
        (a.pane_origin.get(), a.pane_size.get()),
        ((live.x + 1, live.y + 2), (live.width - 2, live.height - 3))
    );
    assert_eq!(hits.area_of(&Hit::Pane).unwrap().width, live.width - 2);
}

#[test]
fn the_in_session_notice_survives_a_narrow_border() {
    let mut a = claude_app(b"hi");
    a.in_session = true;
    let (b, _) = render(&a, &zoom(Part::Live), 40, 20);
    assert!(all(&b).contains("ctrl-] leaves"), "{}", all(&b));
}

/// The hint line of `a` with `l`, wide enough to lose no pair.
fn hint_line(a: &App, l: &Layout) -> String {
    let (b, _) = render(a, l, 300, 30);
    row(&b, 29)
}

fn hint_states() -> Vec<(String, App, Layout)> {
    let mut out = vec![];
    for p in [Part::Left, Part::Board, Part::Details, Part::Live] {
        for tab in [LiveTab::Claude, LiveTab::Steps] {
            for lf in [LiveFocus::Transcript, LiveFocus::List] {
                for in_session in [false, true] {
                    for zoomed in [false, true] {
                        let mut a = app(vec![ticket("A", Status::Working)]);
                        a.live_tab = tab;
                        a.live_focus = lf;
                        a.in_session = in_session;
                        let l = if zoomed { zoom(p) } else { focused(p) };
                        out.push((format!("{p:?} {tab:?} {lf:?} {in_session} {zoomed}"), a, l));
                    }
                }
            }
        }
    }
    out
}

#[test]
fn hints_never_name_removed_keys() {
    for (name, a, l) in hint_states() {
        let line = hint_line(&a, &l);
        assert!(!line.contains("feed split"), "{name}: {line}");
        assert!(!line.contains("L claude"), "{name}: {line}");
        assert!(!line.contains("enter show"), "{name}: {line}");
    }
}

#[test]
fn live_hints_follow_tab_and_level() {
    let mut a = app(vec![ticket("A", Status::Working)]);
    a.live_tab = LiveTab::Claude;
    let l = hint_line(&a, &focused(Part::Live));
    for w in [
        "enter/i go in",
        "v steps",
        "tab next session",
        "t shell",
        "p hand back",
        "z zoom",
    ] {
        assert!(l.contains(w), "{w} not in {l}");
    }

    a.in_session = true;
    let l = hint_line(&a, &focused(Part::Live));
    assert!(l.contains("ctrl-] leave the session"), "{l}");
    for w in ["go in", "hand back", "shell", "z zoom", "next needs you"] {
        assert!(!l.contains(w), "{w} in {l}");
    }

    a.in_session = false;
    a.live_tab = LiveTab::Steps;
    a.live_focus = LiveFocus::List;
    let l = hint_line(&a, &focused(Part::Live));
    for w in [
        "v claude",
        "i type",
        "enter open",
        "j/k agent",
        "l transcript",
        "t shell",
        "z zoom",
    ] {
        assert!(l.contains(w), "{w} not in {l}");
    }
}

#[test]
fn board_marks_token_tickets_and_expiring_projects() {
    let mut t = ticket("T-1", Status::Blocked);
    t.blocked_kind = Some("github_token".into());
    let mut a = app(vec![t, ticket("T-2", Status::Blocked)]);
    a.set_projects(vec![
        json!({"name": "proj", "github_token": {"link": "l", "days_left": 3}}),
    ]);
    let (b, _) = render(&a, &Layout::default(), 140, 30);
    let text = body(&b);
    // the card and the project row (a wide glyph leaves a blank cell after it)
    assert_eq!(text.matches("🔑").count(), 2, "{text}");
    assert!(text.contains("🔑  token"), "{text}");
    assert!(text.contains("⚠ token expires in 3 days"), "{text}");
    // 8 days left: no warning
    a.set_projects(vec![
        json!({"name": "proj", "github_token": {"link": "l", "days_left": 8}}),
    ]);
    let (b, _) = render(&a, &Layout::default(), 140, 30);
    assert!(!body(&b).contains("expires"));
}

#[test]
fn a_blocked_token_ticket_shows_the_token_hint_in_the_details() {
    let mut t = ticket("T-1", Status::Blocked);
    t.blocked_kind = Some("github_token".into());
    let mut a = app(vec![t]);
    a.ticket = Some("T-1".into());
    let (b, _) = render(&a, &Layout::default(), 140, 40);
    assert!(body(&b).contains("t: set the GitHub token"), "{}", body(&b));
    // the project row hint
    let mut a = app(vec![]);
    a.set_projects(vec![
        json!({"name": "proj", "repo_url": "https://github.com/a/b.git",
        "github_token": {"link": "l", "days_left": 2}}),
    ]);
    let (b, _) = render(&a, &Layout::default(), 140, 30);
    assert!(
        body(&b).contains("t: renew the GitHub token"),
        "{}",
        body(&b)
    );
}
