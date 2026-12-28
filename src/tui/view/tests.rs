use super::*;
use crate::live::Event;
use crate::ticket::{HistoryEntry, Priority, Question, Status, Ticket};
use crate::transcripts::{RunInfo, StepMeta};
use crate::tui::actions::Overlay;
use crate::tui::agents::AgentKey;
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
    a.set_computers(json!([{"name": crate::computers::this_computer(), "local": true, "max_concurrent": 2, "in_use": 1}]));
    a.set_tickets(tickets);
    a.loaded();
    a.project = Some("proj".into());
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

fn usage_json(util: f64, age_min: i64) -> serde_json::Value {
    let now = OffsetDateTime::now_utc();
    json!({
        "windows": [{"name": "week", "utilization": util, "resets": "Dec 11 at 11pm"}],
        "read_at": (now - time::Duration::minutes(age_min)).format(&Rfc3339).unwrap()
    })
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
    for t in ["projects", "board", "agents", "details"] {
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
    assert!(text.contains("agents"));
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
    let (b, hits) = render(&a, &Layout::default(), 240, 30);
    let lane = hits.area_of(&Hit::Lane(0)).unwrap();
    let card = hits.area_of(&Hit::Ticket("B-1".into())).unwrap();
    assert!(card.x >= lane.x && card.right() <= lane.right() && card.y >= lane.y);
    assert!(fgs(&b, card, "✕").contains(&paint(theme::FAILED)));
}

#[test]
fn needs_you_card_shows_question_start() {
    let a = app(vec![ticket("N-1", Status::NeedsYou)]);
    let (b, _) = render(&a, &Layout::default(), 240, 30);
    assert!(body(&b).contains("which branch"));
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
        a.set_usage(usage_json(util, 12));
        let (b, _) = render(&a, &l, 100, 30);
        let y = (0..30)
            .find(|y| row(&b, *y).contains("week"))
            .expect("usage row");
        let line = row(&b, y);
        assert!(
            line.contains(&format!("{}%", (util * 100.0_f64).round())),
            "{line}"
        );
        let filled: Vec<_> = (0..100).filter(|x| b[(*x, y)].symbol() == "█").collect();
        assert!(!filled.is_empty());
        assert!(filled.iter().all(|x| b[(*x, y)].fg == want), "{util}");
        assert!(line.contains("12m ago"), "{line}");
    }
}

#[test]
fn stale_reading_shows_dash() {
    let mut a = app(vec![]);
    a.set_usage(usage_json(0.9, 31));
    let (b, _) = render(&a, &zoom(Part::Left), 100, 30);
    let y = (0..30).find(|y| row(&b, *y).contains("week")).unwrap();
    let line = row(&b, y);
    assert!(line.contains('–') && !line.contains('%'), "{line}");
}

#[test]
fn no_reading_says_so() {
    let a = app(vec![]);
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
fn an_off_board_says_so() {
    use crate::computers::overview::{LinkState, Summary};
    let mut a = app(vec![ticket("A-1", Status::Working)]);
    a.computer = "mini".into();
    a.off = true;
    a.overview = vec![Summary {
        state: LinkState::Off,
        ..Summary::idle("mini")
    }];
    let (b, hits) = render(&a, &Layout::default(), 100, 30);
    assert!(body(&b).contains("mini is off"), "{}", body(&b));
    assert!(!body(&b).contains("needs you") && !body(&b).contains("in review"));
    assert!(hits.area_of(&Hit::Ticket("A-1".into())).is_none());
    // before the first load too
    a.loaded_once = false;
    let (b, _) = render(&a, &Layout::default(), 100, 30);
    assert!(body(&b).contains("mini is off") && !body(&b).contains("loading..."));
    // off, and connecting again: still nothing of before, and it says so
    for state in [LinkState::Connecting, LinkState::Idle] {
        a.overview[0].state = state;
        let (b, hits) = render(&a, &Layout::default(), 100, 30);
        assert!(body(&b).contains("mini is connecting…"), "{}", body(&b));
        assert!(!body(&b).contains("needs you") && !body(&b).contains("loading..."));
        assert!(hits.area_of(&Hit::Ticket("A-1".into())).is_none());
    }
    // not running: today's two lines
    a.overview[0].state = LinkState::NotRunning;
    let (b, _) = render(&a, &Layout::default(), 100, 30);
    assert!(body(&b).contains("server not reachable"));
    assert!(body(&b).contains("server not running on mini  S start it"));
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
    a.set_usage(usage_json(0.4, 1));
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
fn hitmap_has_cards_agent_rows_and_hide_keys() {
    let mut a = app(vec![
        ticket("W-1", Status::Working),
        ticket("N-1", Status::NeedsYou),
    ]);
    a.followed = Some("W-1".into());
    a.ticket = Some("W-1".into());
    let (_, hits) = render(&a, &Layout::default(), 240, 30);
    for h in [
        Hit::Ticket("W-1".into()),
        Hit::Ticket("N-1".into()),
        Hit::AgentRow("W-1".into()),
        Hit::HideKey(Part::Left),
        Hit::HideKey(Part::Board),
        Hit::HideKey(Part::Details),
        Hit::HideKey(Part::Live),
        Hit::PartTitle(Part::Left),
        Hit::PartTitle(Part::Board),
        Hit::PartTitle(Part::Live),
        Hit::PartTitle(Part::Details),
        Hit::Project(crate::computers::this_computer().into(), "proj".into()),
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
    assert!(!t.contains('█') && !t.contains("$1.31 /"), "{t}");
    for want in [
        "proj",
        crate::computers::this_computer(),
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
    assert!(all(&b).contains("$1.31 / $5") && all(&b).contains('█'));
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
fn details_show_the_branch_of_the_full_name() {
    let mut a = app(vec![ticket("p/T-0001", Status::Backlog)]);
    a.ticket = Some("p/T-0001".into());
    let (b, _) = render(&a, &zoom(Part::Details), 100, 30);
    assert!(all(&b).contains("millhouse/p/T-0001"), "{}", all(&b));
}

#[test]
fn details_zoom_history_shows_every_line_of_an_entry_indented() {
    let mut t = ticket("W-1", Status::Working);
    t.history = vec![HistoryEntry {
        at: OffsetDateTime::from_unix_timestamp(1_700_000_000).unwrap(),
        actor: "runner".into(),
        text: "Docker is not running\nstart it:\n`colima start` (macOS)".into(),
    }];
    let mut a = app(vec![t]);
    a.ticket = Some("W-1".into());
    let (b, _) = render(&a, &zoom(Part::Details), 100, 40);
    let t = all(&b);
    assert!(t.contains("Docker is not running"), "{t}");
    assert!(t.contains("start it:"), "{t}");
    assert!(t.contains("colima start"), "{t}");
    // the later lines sit under the text of the first, not under the date
    let row = t.lines().find(|l| l.contains("colima start")).unwrap();
    let first = t.lines().find(|l| l.contains("Docker is not")).unwrap();
    assert_eq!(row.find("colima"), first.find("Docker"), "{t}");
}

#[test]
fn details_zoom_lists_the_history() {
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
                secs: None,
            }],
        }],
    );
    let (b, _) = render(&a, &zoom(Part::Details), 100, 40);
    let t = all(&b);
    assert!(t.contains("history"), "{t}");
    assert!(t.contains("queued it") && t.contains("owner"));
    assert!(
        !t.contains("none saved") && !t.contains("transcript"),
        "{t}"
    );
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
    assert!(!last.contains("⌘K jump"), "{last}");
    // with a flash on the left it still keeps `? keys`
    a.set_flash("opening shell...", std::time::Instant::now());
    // (the bottom line also names `this - user/os`, as long as the user's name)
    let (b, _) = render(&a, &Layout::default(), 110, 24);
    let last = row(&b, 23);
    assert!(
        last.contains("opening shell...") && last.contains("? keys"),
        "{last}"
    );
    // wide enough for everything (the part keys and the board's): nothing is dropped
    let (b, _) = render(&a, &Layout::default(), 220, 24);
    assert!(row(&b, 23).contains("⌘K jump"));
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
        sending: false,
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
        let end = Event::End {
            seq: 1,
            turns: None,
            cost_usd: None,
            outcome: outcome.into(),
            duration_ms: None,
        };
        let lines = Feed::new().lines(&[end]);
        let line = lines
            .iter()
            .find(|l| text_of(l).contains('✓') || text_of(l).contains('✕'))
            .unwrap_or_else(|| panic!("no end row: {lines:?}"));
        let fg = fg_of(line);
        assert_eq!(fg, Some(paint(colour)), "{outcome}");
    }
}

#[test]
fn zoomed_details_no_longer_has_its_own_reader() {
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
                secs: None,
            }],
        }],
    );
    let (b, _) = render(&a, &zoom(Part::Details), 100, 60);
    let t = all(&b);
    // no list of saved steps to click, no transcript below it: the reader is the one way
    assert!(
        !t.contains("transcript ·") && !t.contains("scroll for more"),
        "{t}"
    );
    assert!(!t.contains("0-prepare.jsonl"), "{t}");
}

#[test]
fn bottom_line_hint_has_q_quit_and_capital_q_queue_on_the_board() {
    let a = app(vec![ticket("A", Status::NeedsYou)]);
    let (b, _) = render(&a, &Layout::default(), 160, 30);
    let l = row(&b, 29);
    assert!(l.contains(" q quit") && !l.contains(":q"), "{l}");
    assert!(l.contains("Q queue"), "{l}");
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

use crate::computers::Computer;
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
        crate::computers::this_computer(),
    );
    set(
        &mut p,
        crate::computers::this_computer(),
        BlockState::Status(status(true, true, true, true)),
    );
    let (b, _) = panel_screen(&p, 90, 40);
    let t = all(&b);
    for w in [
        "mcp",
        "esc",
        crate::computers::this_computer(),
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
        crate::computers::this_computer(),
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
        crate::computers::this_computer(),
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
    let mut p = McpPanel::new(
        &[Computer::this_mac(), named("mini")],
        crate::computers::this_computer(),
    );
    let call = json!({"at": "2026-11-23T08:35:02Z", "tool": "create_ticket",
        "ticket": "T-0003", "ok": true, "error": null});
    let bad = json!({"at": "2026-11-23T08:36:10Z", "tool": "get_ticket",
        "ticket": null, "ok": false, "error": "no such ticket"});
    p.status_in(
        crate::computers::this_computer(),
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
    let mut p = McpPanel::new(&[Computer::this_mac()], crate::computers::this_computer());
    let mut s = status(true, true, true, true);
    s["claude"]["helper_ok"] = json!(false);
    set(
        &mut p,
        crate::computers::this_computer(),
        BlockState::Status(s),
    );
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
    let mut p = McpPanel::new(&[Computer::this_mac()], crate::computers::this_computer());
    let mut s = status(true, false, false, true);
    s["claude"]["error"] = json!("claude exited with 2\u{1b}[31m");
    set(
        &mut p,
        crate::computers::this_computer(),
        BlockState::Status(s),
    );
    let (b, _) = panel_screen(&p, 90, 30);
    let t = all(&b);
    assert!(t.contains("claude exited with 2[31m"), "{t}");
    assert!(!t.contains('\u{1b}'));
}

#[test]
fn no_millhouse_server_is_neutral_not_red() {
    let mut p = McpPanel::new(
        &[Computer::this_mac(), named("vm")],
        crate::computers::this_computer(),
    );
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
    let names = [crate::computers::this_computer(), "a", "b", "c", "d", "e"];
    let list: Vec<Computer> = names
        .iter()
        .map(|n| {
            if *n == crate::computers::this_computer() {
                Computer::this_mac()
            } else {
                named(n)
            }
        })
        .collect();
    let mut p = McpPanel::new(&list, crate::computers::this_computer());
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
    let mut p = McpPanel::new(
        &[Computer::this_mac(), named("mini")],
        crate::computers::this_computer(),
    );
    set(
        &mut p,
        crate::computers::this_computer(),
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
        Hit::McpKey(0, 'o'),
        Hit::McpKey(1, 's'),
        Hit::McpKey(1, 'S'),
    ] {
        assert!(hits.area_of(&h).is_some(), "{h:?}\n{}", all(&b));
    }
    // osh is on at block 0 (no s start), off at block 1 (no o stop, nothing to remove)
    assert!(hits.area_of(&Hit::McpKey(0, 's')).is_none());
    assert!(hits.area_of(&Hit::McpKey(1, 'o')).is_none());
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
    let mut p = McpPanel::new(&[Computer::this_mac()], crate::computers::this_computer());
    set(
        &mut p,
        crate::computers::this_computer(),
        BlockState::Status(status(true, true, true, true)),
    );
    p.confirm = Some(crate::tui::mcp_panel::Confirm::Remove(0));
    let (b, _) = panel_screen(&p, 90, 30);
    assert!(all(&b).contains("y yes  n no"));
}

#[test]
fn panel_tiny_screens_do_not_panic() {
    let mut p = McpPanel::new(
        &[Computer::this_mac(), named("mini")],
        crate::computers::this_computer(),
    );
    set(
        &mut p,
        crate::computers::this_computer(),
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
        crate::computers::this_computer(),
        BlockState::Status(status(true, true, true, false)),
    );
    assert_eq!(p.blocks[0].name, "mini");
    let t = all(&panel_screen(&p, 90, 40).0);
    assert_eq!(t.matches("recent calls").count(), 1);
    assert!(t.contains("board_tool"));
}

#[test]
fn a_missing_port_is_a_question_mark_not_null() {
    let mut p = McpPanel::new(&[Computer::this_mac()], crate::computers::this_computer());
    let mut s = status(true, true, true, false);
    s["server"]["url"] = json!(null);
    s["server"]["port"] = json!(null);
    set(
        &mut p,
        crate::computers::this_computer(),
        BlockState::Status(s),
    );
    let t = all(&panel_screen(&p, 90, 30).0);
    assert!(t.contains("port ?") && !t.contains("null"), "{t}");
}

#[test]
fn panel_takes_over_the_screen_above_the_bottom_line() {
    let p = McpPanel::new(&[Computer::this_mac()], crate::computers::this_computer());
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
fn open_pr_is_hinted_only_for_a_ticket_with_a_pull_request() {
    let mut t = ticket("A-1", Status::InReview);
    let mut a = app(vec![t.clone()]);
    a.ticket = Some("A-1".into());
    let last = |a: &App| {
        let (b, _) = render(a, &zoom(Part::Details), 200, 24);
        row(&b, b.area.height - 1)
    };
    assert!(!last(&a).contains("open PR"), "{}", last(&a));
    t.pr_url = Some("https://github.com/a/b/pull/1".into());
    let mut a = app(vec![t]);
    a.ticket = Some("A-1".into());
    assert!(last(&a).contains("o open PR"), "{}", last(&a));
}

#[test]
fn bottom_hint_follows_what_is_on_screen() {
    let a = app(vec![]);
    let last = |b: &Buffer| row(b, b.area.height - 1);

    // `n` is offered only while a ticket needs you
    let (b, _) = render(&a, &Layout::default(), 200, 24);
    assert!(!last(&b).contains("next needs you"), "{}", last(&b));
    let asking = app(vec![ticket("A-1", Status::NeedsYou)]);
    let (b, _) = render(&asking, &Layout::default(), 200, 24);
    assert!(last(&b).contains("n next needs you"), "{}", last(&b));

    let (b, _) = render(&a, &zoom(Part::Live), 200, 24);
    let l = last(&b);
    assert!(
        l.contains("enter/i go in") && l.contains("z/esc unzoom"),
        "{l}"
    );
    assert!(!l.contains("next needs you"), "{l}");

    let (b, _) = render(&a, &zoom(Part::Board), 200, 24);
    let l = last(&b);
    assert!(
        l.contains("enter open") && l.contains("H/L move card"),
        "{l}"
    );

    let mut p = McpPanel::new(&[Computer::this_mac()], crate::computers::this_computer());
    let (b, _) = panel_screen(&p, 200, 24);
    let l = last(&b);
    assert!(l.contains("r register") && l.contains("esc close"), "{l}");
    assert!(!l.contains("q quit") && !l.contains("z zoom"), "{l}");

    p.confirm = Some(crate::tui::mcp_panel::Confirm::Remove(0));
    let (b, _) = panel_screen(&p, 200, 24);
    let l = last(&b);
    assert!(l.contains("y yes") && l.contains("n/esc cancel"), "{l}");
    assert!(!l.contains("r register"), "{l}");
}

#[test]
fn the_summary_row_takes_drops_for_backlog_and_done() {
    let hits = zoomed_board(40);
    let board = hits.area_of(&Hit::Part(Part::Board)).unwrap();
    let y = board.bottom() - 2; // the summary line, inside the frame
    let r = hits
        .area_of(&Hit::Lane(4))
        .expect("no drop region for backlog");
    assert_eq!(r.y, y, "backlog region not on the summary line");
}

/// Lane regions of a zoomed board whose inner width is `inner`.
fn zoomed_board(inner: u16) -> HitMap {
    let l = zoom(Part::Board);
    render(&app(vec![ticket("D-1", Status::Done)]), &l, inner + 2, 30).1
}

#[test]
fn the_board_shows_all_six_lanes_from_48_wide() {
    for inner in [48, 80, 120] {
        let hits = zoomed_board(inner);
        for i in 0..6 {
            let r = hits.area_of(&Hit::Lane(i)).unwrap();
            assert!(r.height > 1, "lane {i} at {inner} has no column");
        }
    }
}

#[test]
fn the_unzoomed_board_shows_all_six_lanes_too() {
    let a = app(vec![ticket("D-1", Status::Done)]);
    let (b, hits) = render(&a, &Layout::default(), 120, 30);
    let board = hits.area_of(&Hit::Part(Part::Board)).unwrap();
    assert!(board.width >= 50, "board is {} wide", board.width);
    for i in 0..6 {
        assert!(hits.area_of(&Hit::Lane(i)).unwrap().height > 1, "lane {i}");
    }
    assert!(!row(&b, board.bottom() - 2).contains("backlog 0"));
}

#[test]
fn below_48_the_backlog_goes_to_the_summary_line() {
    let hits = zoomed_board(47);
    assert_eq!(hits.area_of(&Hit::Lane(4)).unwrap().height, 1);
    assert!(hits.area_of(&Hit::Lane(5)).unwrap().height > 1);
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
    let (b, _) = render(&a, &Layout::default(), 240, 30);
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
    assert_eq!(
        blocked_hint(Some("toolchain_image"), "needs a new image for rust"),
        "the image box opens by itself; or T on the project, then b"
    );
}

#[test]
fn board_marks_tickets_and_projects_that_need_an_image() {
    let mut t = ticket("T-1", Status::Blocked);
    t.blocked_kind = Some("toolchain_image".into());
    let mut a = app(vec![t]);
    a.set_projects(vec![json!({"name": "proj",
        "toolchains": [{"id": "rust", "source": "owner", "state": "needs_image"}]})]);
    let (b, _) = render(&a, &Layout::default(), 240, 30);
    let text = body(&b);
    // the card (a wide glyph leaves a blank cell after it) and the project's line
    assert!(text.contains("🧰  image"), "{text}");
    assert!(text.contains("⚠ needs an image"), "{text}");
    // While the image is made the project says what is going on.
    a.set_projects(vec![json!({"name": "proj",
        "toolchains": [{"id": "rust", "source": "owner", "state": "needs_image"}],
        "image_work": {"step": "build", "running": true, "image": "mh-tc-1:latest"}})]);
    let (b, _) = render(&a, &Layout::default(), 240, 30);
    let text = body(&b);
    assert!(text.contains("🧰  building the image"), "{text}");
    assert!(!text.contains("⚠ needs an image"), "{text}");
}

/// The left column's rows as text, at `w` columns, for a project that needs an image.
fn needs_image_rows(w: usize) -> Vec<(String, Vec<(String, bool)>)> {
    let mut a = app(vec![]);
    a.set_projects(vec![json!({"name": "proj",
        "toolchains": [{"id": "rust", "source": "owner", "state": "needs_image"}]})]);
    let rows = super::left::tree_rows(&a, w);
    let at = rows
        .iter()
        .position(|r| r.line.to_string().contains("needs an image"))
        .unwrap();
    rows[at..]
        .iter()
        .map(|r| {
            (
                r.line.to_string(),
                r.line
                    .spans
                    .iter()
                    .map(|s| {
                        (
                            s.content.to_string(),
                            s.style
                                .add_modifier
                                .contains(ratatui::style::Modifier::BOLD),
                        )
                    })
                    .collect(),
            )
        })
        .collect()
}

#[test]
fn the_needs_an_image_hint_is_its_own_row_under_the_warning_text() {
    let rows = needs_image_rows(100);
    assert_eq!(rows[0].0, "    ⚠ needs an image");
    // indented under the text after `⚠ `, normal colour, the keys bold
    assert_eq!(rows[1].0, "      T then b builds it");
    let spans = &rows[1].1;
    for (t, bold) in spans {
        match t.as_str() {
            "T" | "b" => assert!(*bold, "{t}"),
            _ => assert!(!*bold, "{t:?}"),
        }
    }
    let mut a = app(vec![]);
    a.set_projects(vec![json!({"name": "proj",
        "toolchains": [{"id": "rust", "source": "owner", "state": "needs_image"}]})]);
    let (b, _) = render(&a, &Layout::default(), 240, 30);
    let t = body(&b);
    assert!(t.contains("⚠ needs an image"), "{t}");
    assert!(t.contains("T then b builds it"), "{t}");
    // not faint: the hint's words are the normal text colour
    let hint = super::left::tree_rows(&a, 100)
        .into_iter()
        .find(|r| r.line.to_string().contains("then"))
        .unwrap();
    assert!(
        hint.line
            .spans
            .iter()
            .skip(1)
            .all(|s| s.style.fg == Some(theme::paint(theme::TEXT))
                || s.style.fg == Some(theme::paint(theme::BRIGHT))),
        "{:?}",
        hint.line
    );
}

#[test]
fn a_narrow_left_column_wraps_the_hint_and_never_cuts_a_key() {
    for w in [30, 40] {
        let rows = needs_image_rows(w);
        assert_eq!(rows.len(), 2, "{w}: {rows:?}");
        assert!(rows[1].0.chars().count() <= w, "{w}: {rows:?}");
        assert!(rows[1].0.contains("T then b builds it"), "{w}: {rows:?}");
    }
    // 20 columns: the hint wraps between words, every row keeps its keys whole
    let rows = needs_image_rows(20);
    let text: Vec<&str> = rows[1..].iter().map(|r| r.0.trim()).collect();
    assert!(rows.len() > 2, "{rows:?}");
    assert_eq!(text.join(" "), "T then b builds it", "{rows:?}");
    assert!(
        rows[1..].iter().all(|r| r.0.chars().count() <= 20),
        "{rows:?}"
    );
}

#[test]
fn a_run_waiting_for_its_sandbox_says_why_on_card_and_details() {
    let why = "waiting for sandbox mh-p-proj to finish being created";
    let mut a = app(vec![ticket("W-1", Status::Working)]);
    a.ticket = Some("W-1".into());
    a.runner = Some(json!({"tickets": [{"id": "W-1", "waiting": why}]}));
    let (b, _) = render(&a, &Layout::default(), 300, 30);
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
    // queued ones too
    let mut f = Feed::new();
    f.queued = vec![json!({"text": "later", "target": null,
        "queued_at": "2026-11-25T14:10:00Z",
        "images": [{"file": "1-1.png", "name": "q.png", "media_type": "image/png", "bytes": 4096}]})];
    let t = f.text(&[]);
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
    // queued, and the notice last
    let mut f = Feed::new();
    f.queued = vec![json!({"text": "later", "target": null,
        "queued_at": "2026-11-25T14:10:00Z"})];
    f.notice = Some("files changed; a follow-up run would check and push them".into());
    let t = f.text(&[step(), user_ev(1, "p")]);
    assert!(
        has(&t, "> later") && has(&t, "  you · 14:10 · queued"),
        "{t:?}"
    );
    assert_eq!(
        t.last().unwrap(),
        "files changed; a follow-up run would check and push them"
    );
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
    f.queued = vec![json!({"text": "q", "target": null, "queued_at": "2026-11-25T23:30:00Z"})];
    let t = f.text(&[]);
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
fn the_feed_draws_boxes() {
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
    let events = [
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
    ];
    let t = Feed::new().text(&events);
    assert!(t.iter().any(|l| l.contains("+22 lines")), "{t:?}");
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
    for s in theme::SPINNER {
        assert!(!t.contains(s), "spinner {s} in {t}");
    }
    let (b, _) = render(&a, &zoom(Part::Details), 100, 30);
    assert!(!all(&b).contains("agents"));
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

fn focused(p: Part) -> Layout {
    Layout {
        focus: p,
        ..Layout::default()
    }
}

#[test]
fn the_footer_lists_the_keys_of_the_focused_part_and_the_part_keys() {
    let mut with_pr = ticket("T-1", Status::NeedsYou);
    with_pr.pr_url = Some("https://github.com/a/b/pull/1".into());
    let mut a = app(vec![with_pr]);
    a.ticket = Some("T-1".into());
    for (p, want) in [
        (Part::Board, &["enter open", "H/L move card"][..]),
        (Part::Left, &["J/K project", "N new project"][..]),
        (Part::Details, &["o open PR", "e edit"][..]),
    ] {
        let (b, _) = render(&a, &focused(p), 220, 30);
        let foot = row(&b, 29);
        for w in want
            .iter()
            .chain(&["n next needs you", "⌘K jump", "z zoom", "? keys"])
        {
            assert!(foot.contains(w), "{p:?}: {w} not in {foot}");
        }
        assert!(!foot.contains("unzoom"), "{p:?}: {foot}");
    }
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

// ---- the live part's session tabs

/// An app with T-1 selected in the agents view and a live pane that printed `screen`.
fn claude_app(screen: &[u8]) -> App {
    use crate::tui::pane::{Pane, PaneEv};
    let mut a = app(vec![ticket("T-1", Status::Working)]);
    a.followed = Some("T-1".into());
    a.agent_sel = Some("T-1".into());
    a.runner = Some(json!({"tickets": [], "chat": {"T-1": {"session_id": "s-1"}}}));
    let now = std::time::Instant::now();
    let mut p = Pane::new((60, 10));
    p.apply_at(PaneEv::Connected, now);
    p.apply_at(PaneEv::Output(screen.to_vec()), now);
    a.panes.insert("T-1".into(), p);
    a
}

#[test]
fn the_agents_view_draws_the_pane_screen() {
    let a = claude_app(b"\x1b[1mREADY\x1b[0m");
    let (b, hits) = render(&a, &zoom(Part::Live), 100, 20);
    let text = body(&b);
    assert!(text.contains("READY"), "{text}");
    assert!(text.contains("T-1 · claude"), "{text}");
    assert!(hits.area_of(&Hit::Pane).is_some());
    assert!(hits.area_of(&Hit::AgentRow("T-1".into())).is_some());
}

#[test]
fn old_tabs_and_message_box_are_gone() {
    let a = claude_app(b"hi");
    for l in [zoom(Part::Live), Layout::default()] {
        let (b, _) = render(&a, &l, 140, 30);
        let text = all(&b);
        assert!(!text.contains("claude │ steps"), "{text}");
        assert!(!text.contains("i to type"), "{text}");
        assert!(!text.contains("transcript"), "{text}");
        assert!(!text.contains("v: steps"), "{text}");
    }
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
    assert!(top.contains("enter: go in"), "{top}");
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
    assert!(text.contains("● keys paused · ctrl-] leaves"), "{text}");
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
fn a_pane_message_wraps_in_a_narrow_pane() {
    use crate::tui::pane::PaneEv;
    let mut a = claude_app(b"x");
    a.panes
        .get_mut("T-1")
        .unwrap()
        .apply_at(PaneEv::Exit(Some(0)), std::time::Instant::now());
    let text = body(&render(&a, &zoom(Part::Live), 36, 20).0);
    assert!(text.contains("reopen"), "{text}");
    assert!(text.contains("terminal closed"), "{text}");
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
    a.panes
        .get_mut("T-1")
        .unwrap()
        .apply_at(PaneEv::Closed, std::time::Instant::now());
    assert!(
        body(&render(&a, &zoom(Part::Live), 100, 20).0)
            .contains("session closed · enter to resume")
    );
    a.panes.clear();
    assert!(
        body(&render(&a, &zoom(Part::Live), 100, 20).0)
            .contains("connecting to the agent's session")
    );
}

#[test]
fn pane_size_is_the_inner_area() {
    let a = claude_app(b"x");
    let (_, hits) = render(&a, &zoom(Part::Live), 100, 30);
    let live = hits.part(Part::Live).unwrap();
    // inside the border, right of the 30-column list and its rule, below the header line
    assert_eq!(
        (a.pane_origin.get(), a.pane_size.get()),
        (
            (live.x + 1 + 31, live.y + 2),
            (live.width - 2 - 31, live.height - 3)
        )
    );
    assert_eq!(hits.area_of(&Hit::Pane).unwrap().width, live.width - 2 - 31);
}

#[test]
fn the_in_session_notice_survives_a_narrow_border() {
    let mut a = claude_app(b"hi");
    a.in_session = true;
    let (b, _) = render(&a, &zoom(Part::Live), 60, 20);
    assert!(all(&b).contains("ctrl-] leaves"), "{}", all(&b));
    // narrower still: the short form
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
        for in_session in [false, true] {
            for zoomed in [false, true] {
                let mut a = app(vec![ticket("A", Status::Working)]);
                a.in_session = in_session;
                let l = if zoomed { zoom(p) } else { focused(p) };
                out.push((format!("{p:?} {in_session} {zoomed}"), a, l));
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
        for gone in [
            "v steps",
            "v claude",
            "i type",
            "{/}",
            "G follow",
            "l transcript",
        ] {
            assert!(!line.contains(gone), "{name}: {line}");
        }
    }
}

#[test]
fn hints_name_only_working_keys() {
    let a = app(vec![ticket("A", Status::Working)]);
    let l = hint_line(&a, &focused(Part::Live));
    for w in [
        "enter/i go in",
        "t shell",
        "p hand back",
        "a ask before each step",
        "z zoom",
    ] {
        assert!(l.contains(w), "{w} not in {l}");
    }

    let mut a = a;
    a.in_session = true;
    let l = hint_line(&a, &focused(Part::Live));
    assert!(l.contains("ctrl-] leave the session"), "{l}");
    for w in ["go in", "hand back", "shell", "z zoom", "next needs you"] {
        assert!(!l.contains(w), "{w} in {l}");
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
    let (b, _) = render(&a, &Layout::default(), 240, 30);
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

// ---- the agents view (spec §1)

/// An app with the given (id, status, has a kept session) tickets in project `proj`.
fn agents_app(rows: &[(&str, Status, bool)]) -> App {
    let mut a = app(rows.iter().map(|(id, s, _)| ticket(id, *s)).collect());
    let chat: serde_json::Map<String, serde_json::Value> = rows
        .iter()
        .filter(|(_, _, kept)| *kept)
        .map(|(id, _, _)| (id.to_string(), json!({"session_id": format!("s-{id}")})))
        .collect();
    let entries: Vec<serde_json::Value> = rows
        .iter()
        .map(|(id, _, kept)| {
            json!({"id": id, "step": if *kept { "agent" } else { "prepare" },
            "index": 2, "total": 5, "claude": kept, "attempt": 1})
        })
        .collect();
    a.runner = Some(json!({"tickets": entries, "chat": chat}));
    a
}

#[test]
fn draws_rows_with_marks_and_step_lines() {
    let mut a = agents_app(&[
        ("T-1", Status::Working, true),
        ("T-2", Status::NeedsYou, true),
        ("T-3", Status::Working, false),
        ("T-4", Status::InReview, true),
    ]);
    a.agent_sel = Some("T-1".into());
    let (b, hits) = render(&a, &zoom(Part::Live), 120, 30);
    let t = body(&b);
    for want in [
        "agents",
        // the narrow left column cuts a long `this - user/os`
        "this - ",
        "◆ T-2 title of T-2",
        "● T-1 title of T-1",
        "◌ T-3 title of T-3",
        "○ T-4 title of T-4",
        "agent 2/5 · try 1",
    ] {
        assert!(t.contains(want), "missing {want}\n{t}");
    }
    // needs you first, then working, preparing, in review
    let at = |s: &str| t.find(s).unwrap();
    assert!(
        at("◆ T-2") < at("● T-1") && at("● T-1") < at("◌ T-3") && at("◌ T-3") < at("○ T-4"),
        "{t}"
    );
    // colours: marks follow the theme, the selected row sits on the selection background
    let live = hits.area_of(&Hit::Part(Part::Live)).unwrap();
    let all_fgs = |sym| fgs(&b, live, sym);
    assert_eq!(all_fgs("◆"), vec![paint(theme::NEEDS_YOU)]);
    assert_eq!(all_fgs("●"), vec![paint(theme::WORKING)]);
    assert_eq!(all_fgs("◌"), vec![paint(theme::IN_REVIEW)]);
    assert_eq!(all_fgs("○"), vec![paint(theme::FAINT)]);
    let r = hits.area_of(&Hit::AgentRow("T-1".into())).unwrap();
    assert_eq!(b[(r.x + 1, r.y)].bg, paint(theme::SELECTION));
    let other = hits.area_of(&Hit::AgentRow("T-2".into())).unwrap();
    assert_ne!(b[(other.x + 1, other.y)].bg, paint(theme::SELECTION));
}

#[test]
fn thirty_agents_scroll_and_keep_the_selection_visible() {
    let ids: Vec<String> = (1..=30).map(|i| format!("T-{i}")).collect();
    let rows: Vec<(&str, Status, bool)> = ids
        .iter()
        .map(|s| (s.as_str(), Status::Working, true))
        .collect();
    let mut a = agents_app(&rows);
    // a 46-row screen: 46 - bottom line - frame = 43 rows for 61 list lines
    let l = zoom(Part::Live);
    let (_, _) = render(&a, &l, 150, 46);
    assert_eq!(a.agents_height.get(), 43);
    for step in 0..30 {
        crate::tui::agents_view::select_agent(&mut a, 1);
        let want = format!("T-{}", step + 1);
        assert_eq!(a.agent_sel.as_deref(), Some(want.as_str()));
        let (b, hits) = render(&a, &l, 150, 46);
        let r = hits
            .area_of(&Hit::AgentRow(want.clone()))
            .unwrap_or_else(|| panic!("{want} not drawn at scroll {}", a.agents_scroll.get()));
        assert!(r.height >= 1, "{want}");
        let t = body(&b);
        assert!(
            t.contains(&format!("{want} title of {want}")),
            "{want}\n{t}"
        );
        // both of its lines are on screen
        assert!(t.contains("agent 2/5"), "{want}");
    }
    // back up to the first one: scrolled to the top again
    for _ in 0..30 {
        crate::tui::agents_view::select_agent(&mut a, -1);
    }
    let (b, _) = render(&a, &l, 150, 46);
    assert_eq!(a.agents_scroll.get(), 0);
    assert!(body(&b).contains("this - "));
    // a scrollbar shows while the list overflows
    assert!(body(&b).contains('┃'), "{}", body(&b));
}

#[test]
fn no_session_says_when_the_agent_starts() {
    let mut a = agents_app(&[("T-3", Status::Working, false)]);
    a.agent_sel = Some("T-3".into());
    let (b, hits) = render(&a, &zoom(Part::Live), 120, 20);
    let t = body(&b);
    assert!(t.contains("T-3 · no session yet"), "{t}");
    assert!(t.contains("the agent starts when prepare is done"), "{t}");
    assert!(hits.area_of(&Hit::Pane).is_none());
    // on the Claude step itself, before its session is known: it is starting
    a.runner = Some(
        json!({"tickets": [{"id": "T-3", "step": "agent", "index": 2,
        "total": 5, "claude": true, "attempt": 1}], "chat": {}}),
    );
    let (b, _) = render(&a, &zoom(Part::Live), 120, 20);
    let t = body(&b);
    assert!(t.contains("the agent's session is starting…"), "{t}");
    assert!(!t.contains("starts when agent is done"), "{t}");
    // nothing selected
    a.agent_sel = None;
    let (b, _) = render(&a, &zoom(Part::Live), 120, 20);
    assert!(body(&b).contains("no agent selected"), "{}", body(&b));
}

#[test]
fn a_board_ticket_that_is_not_an_agent_says_no_agent() {
    let mut a = agents_app(&[("T-1", Status::Working, true)]);
    let mut t = a.tickets.clone();
    t.push(ticket("T-6", Status::Backlog));
    a.set_tickets(t);
    a.ticket = Some("T-6".into());
    a.agent_sel = None;
    let (b, _) = render(&a, &zoom(Part::Live), 120, 20);
    let t = body(&b);
    assert!(t.contains("T-6 · no agent"), "{t}");
    assert!(!t.contains("no agent selected"), "{t}");
    // with a prepare line in its feed, that line shows
    let mut ag = crate::tui::agents::Agents::new();
    ag.apply(&Event::Output {
        seq: 1,
        stream: "stdout".into(),
        text: "cloning repo".into(),
    });
    a.agents.insert("T-6".into(), ag);
    let (b, _) = render(&a, &zoom(Part::Live), 120, 20);
    assert!(body(&b).contains("prepare · cloning repo"), "{}", body(&b));
    // nothing selected at all
    a.ticket = None;
    let (b, _) = render(&a, &zoom(Part::Live), 120, 20);
    assert!(body(&b).contains("no agent selected"), "{}", body(&b));
}

#[test]
fn the_selection_is_on_screen_on_the_first_draw_and_after_a_resize() {
    let ids: Vec<String> = (1..=30).map(|i| format!("T-{i}")).collect();
    let rows: Vec<(&str, Status, bool)> = ids
        .iter()
        .map(|s| (s.as_str(), Status::Working, true))
        .collect();
    let mut a = agents_app(&rows);
    a.agent_sel = Some("T-25".into());
    let l = zoom(Part::Live);
    for (w, h) in [(150, 46), (150, 20), (150, 12)] {
        let (b, hits) = render(&a, &l, w, h);
        let r = hits
            .area_of(&Hit::AgentRow("T-25".into()))
            .unwrap_or_else(|| panic!("T-25 off screen at {h} rows\n{}", body(&b)));
        assert!(r.height >= 1);
        assert!(body(&b).contains("◌") || body(&b).contains("T-25 title of T-25"));
    }
}

#[test]
fn a_held_or_ready_step_shows_its_banner_in_the_header() {
    let mut a = claude_app(b"hi");
    a.runner = Some(
        json!({"tickets": [{"id": "T-1", "index": 2, "total": 5, "claude": true,
        "held": true, "ready": "agent", "steering": true}],
        "chat": {"T-1": {"session_id": "s-1"}}}),
    );
    let (b, _) = render(&a, &zoom(Part::Live), 140, 20);
    let head = row(&b, 1);
    let want = crate::runner_state::steering_line(&crate::runner_state::StepProgress {
        index: 2,
        steering: true,
        held: true,
        ready: Some("agent".into()),
        ..Default::default()
    })
    .expect("a banner");
    assert!(
        head.contains("T-1 · claude · ") && head.contains(&want),
        "{head}"
    );
    // short: the banner wins over the hint
    let (b, _) = render(&a, &zoom(Part::Live), 90, 20);
    let head = row(&b, 1);
    assert!(!head.contains("enter: go in"), "{head}");
    assert!(head.contains("T-1 · claude"), "{head}");
}

#[test]
fn a_step_move_scrolls_a_short_details_part_to_the_selected_step() {
    let mut a = app(vec![ticket("W-1", Status::Working)]);
    a.ticket = Some("W-1".into());
    a.runner = Some(json!({"tickets": [
        {"id": "W-1", "step": "agent", "index": 2, "total": 3, "attempt": 1, "claude": true, "run_start": "20261127T100000"}
    ]}));
    a.set_plan("W-1", plan(json!(null)));
    let n = crate::tui::steps::step_rows(&a, "W-1").len();
    assert!(n >= 3, "{n}");
    a.details_step = Some(n - 1);
    a.details_follow.set(true);
    let (b, _) = render(&a, &zoom(Part::Details), 100, 10);
    let t = all(&b);
    assert!(
        t.contains("· check-result"),
        "the last step is on screen\n{t}"
    );
}

#[test]
fn details_steps_summary_draws_current_and_earlier_runs() {
    let mut a = app(vec![ticket("W-1", Status::Working)]);
    a.ticket = Some("W-1".into());
    a.runner = Some(json!({"tickets": [
        {"id": "W-1", "step": "agent", "index": 2, "total": 3, "attempt": 2, "claude": true, "run_start": "20261127T100000"}
    ]}));
    a.set_plan("W-1", plan(json!(null)));
    a.set_runs(
        "W-1",
        vec![RunInfo {
            started: "20261120T090000".into(),
            steps: vec![StepMeta {
                index: 1,
                name: "prepare".into(),
                attempt: 1,
                job: "j".into(),
                file: "f".into(),
                bytes: 1,
                turns: None,
                cost_usd: None,
                outcome: Some("blocked".into()),
                marks: vec![],
                format: "stream".into(),
                secs: None,
            }],
        }],
    );
    let (b, _) = render(&a, &zoom(Part::Details), 100, 40);
    let t = all(&b);
    for want in [
        "steps · run 2 (now)",
        "✓ prepare",
        "● agent",
        "↻ t2",
        "· check-result",
        "earlier runs",
        "✗ run 1 · 2026-11-20 09:00 · failed at prepare",
    ] {
        assert!(t.contains(want), "missing {want}\n{t}");
    }
}

#[test]
fn with_the_agents_part_hidden_the_board_takes_the_full_height() {
    let a = app(vec![]);
    let l = Layout {
        hidden: std::collections::BTreeSet::from([Part::Live, Part::Details]),
        ..Layout::default()
    };
    let (b, hits) = render(&a, &l, 120, 40);
    let board = hits.part(Part::Board).expect("board drawn");
    assert_eq!(board.height, 39, "the whole screen but the status row");
    assert!(hits.part(Part::Live).is_none());
    assert!(!all(&b).contains("agents"));
}

#[test]
fn the_agents_title_shows_its_hide_key() {
    let a = app(vec![]);
    let (b, _) = render(&a, &Layout::default(), 120, 40);
    let t = all(&b);
    assert!(t.contains("agents"), "{t}");
    let row = (0..40)
        .map(|y| row(&b, y))
        .find(|r| r.contains("╭ agents"))
        .unwrap();
    assert!(row.contains(" = ╮"), "{row}");
    assert!(!row.contains(" z ╮"), "{row}");
}

fn playbook_app(v: Option<crate::playbooks::PlaybookView>) -> App {
    let mut a = app(vec![]);
    a.details_project = true;
    a.project = Some("x".into());
    if let Some(v) = v {
        a.set_playbook("x", v);
    }
    a
}

fn pb(exists: bool, error: Option<&str>) -> crate::playbooks::PlaybookView {
    crate::playbooks::PlaybookView {
        exists,
        text: String::new(),
        steps: Some("1. prepare …\n2. after  t  (run)".into()),
        error: error.map(str::to_string),
    }
}

#[test]
fn details_show_the_project_playbook() {
    let a = playbook_app(Some(pb(true, None)));
    let (b, _) = render(&a, &zoom(Part::Details), 100, 30);
    let s = all(&b);
    assert!(s.contains("playbook: x.toml"), "{s}");
    assert!(
        s.contains("1. prepare") && s.contains("e edit playbook"),
        "{s}"
    );
}

#[test]
fn details_show_no_playbook() {
    let a = playbook_app(Some(pb(false, None)));
    let (b, _) = render(&a, &zoom(Part::Details), 100, 30);
    let s = all(&b);
    assert!(s.contains("no playbook: built-in steps only"), "{s}");
    assert!(
        s.contains("e create one") && s.contains("1. prepare"),
        "{s}"
    );
}

#[test]
fn details_show_a_broken_playbook() {
    let a = playbook_app(Some(pb(true, Some("playbook x.toml: bad"))));
    let (b, _) = render(&a, &zoom(Part::Details), 100, 30);
    let s = all(&b);
    let y = (0..b.area.height)
        .find(|y| row(&b, *y).contains("playbook x.toml: bad"))
        .unwrap_or_else(|| panic!("{s}"));
    let x = (0..b.area.width)
        .find(|x| b[(*x, y)].symbol() == "b")
        .unwrap();
    assert_eq!(
        b[(x, y)].fg,
        ratatui::style::Color::Rgb(0xf7, 0x76, 0x8e),
        "the blocked colour"
    );
}

#[test]
fn details_wait_for_the_playbook() {
    let a = playbook_app(None);
    let (b, _) = render(&a, &zoom(Part::Details), 100, 30);
    assert!(all(&b).contains("loading playbook…"));
}

#[test]
fn the_projects_hint_names_the_playbook_key() {
    let a = app(vec![]);
    let l = Layout {
        focus: Part::Left,
        ..Layout::default()
    };
    let (b, _) = render(&a, &l, 200, 30);
    assert!(all(&b).contains("e playbook"));
}

#[test]
fn details_show_why_the_playbook_could_not_load() {
    let mut a = playbook_app(None);
    a.playbook_errors.insert("x".into(), "boom".into());
    let (b, _) = render(&a, &zoom(Part::Details), 100, 30);
    let s = all(&b);
    assert!(s.contains("cannot load playbook: boom"), "{s}");
    assert!(!s.contains("loading playbook"), "{s}");
}

fn main_rect(w: u16, h: u16) -> Rect {
    Rect::new(0, 0, w, h - 1)
}

#[test]
fn default_sizes_match_todays_rects() {
    let ar = areas(&Layout::default(), main_rect(120, 40));
    assert_eq!(ar.left.unwrap().width, 34);
    assert_eq!(ar.details.unwrap().width, 36);
    assert_eq!(ar.board.unwrap().height, 39 * 9 / 20);
}

#[test]
fn saved_sizes_apply_and_clamp() {
    let mut l = Layout::default();
    l.sizes.left = Some(500);
    l.sizes.details = Some(500);
    let ar = areas(&l, main_rect(120, 40));
    let (lw, dw) = (ar.left.unwrap().width, ar.details.unwrap().width);
    let mw = ar.board.unwrap().width;
    assert!(mw >= 20 && lw >= 12 && dw >= 12);
    assert_eq!(lw + mw + dw, 120);

    let mut l = Layout::default();
    l.sizes.board = Some(990);
    let ar = areas(&l, main_rect(120, 40));
    assert_eq!(ar.live.unwrap().height, 4);

    let mut l = Layout::default();
    l.sizes.left = Some(400);
    l.sizes.details = Some(400);
    let ar = areas(&l, main_rect(60, 30));
    let (lw, dw) = (ar.left.unwrap().width, ar.details.unwrap().width);
    let mw = ar.board.unwrap().width;
    assert!(mw >= 20);
    assert_eq!(lw + mw + dw, 60);
}

#[test]
fn hand_edited_sizes_above_a_thousand_do_not_underflow() {
    let l = Layout {
        sizes: crate::tui::layout::Sizes {
            left: Some(60000),
            details: Some(60000),
            board: Some(60000),
        },
        ..Layout::default()
    };
    let ar = areas(&l, main_rect(120, 40));
    let (lw, dw) = (ar.left.unwrap().width, ar.details.unwrap().width);
    assert_eq!(lw + ar.board.unwrap().width + dw, 120);
    assert!(ar.board.unwrap().width >= 20);
}

#[test]
fn edges_are_hit_only_between_shown_parts() {
    let a = app(vec![]);
    let (_, hits) = render(&a, &Layout::default(), 120, 40);
    let left = hits.part(Part::Left).unwrap();
    let edge = |h: Option<&Hit>| {
        matches!(
            h,
            Some(Hit::Edge {
                edge: Edge::Left,
                ..
            })
        )
    };
    assert!(edge(hits.at(left.right() - 1, 5)));
    assert!(edge(hits.at(left.right(), 5)));
    assert!(!edge(hits.at(left.right() - 1, 0)));
    let board = hits.part(Part::Board).unwrap();
    assert!(matches!(
        hits.at(board.x + 5, board.bottom() - 1),
        Some(Hit::Edge {
            edge: Edge::Board,
            ..
        })
    ));
    // the agents part's top border is the same edge, except its title and hide key
    let live = hits.part(Part::Live).unwrap();
    assert!(matches!(
        hits.at(live.x + live.width / 2, live.y),
        Some(Hit::Edge {
            edge: Edge::Board,
            ..
        })
    ));
    assert!(matches!(
        hits.at(live.x + 2, live.y),
        Some(Hit::PartTitle(Part::Live))
    ));
    assert!(matches!(
        hits.at(live.right() - 3, live.y),
        Some(Hit::HideKey(Part::Live))
    ));

    let mut l = Layout::default();
    l.toggle(Part::Left);
    let (_, hits) = render(&a, &l, 120, 40);
    assert!(!hits.items.iter().any(|(_, h)| matches!(
        h,
        Hit::Edge {
            edge: Edge::Left,
            ..
        }
    )));
}

#[test]
fn a_side_saved_as_zero_is_still_shown_with_its_edge() {
    for (p, edge) in [(Part::Left, Edge::Left), (Part::Details, Edge::Details)] {
        let mut l = Layout::default();
        match p {
            Part::Left => l.sizes.left = Some(0),
            _ => l.sizes.details = Some(0),
        }
        let ar = areas(&l, main_rect(120, 40));
        let side = if p == Part::Left { ar.left } else { ar.details };
        assert!(side.unwrap().width >= 12, "{p:?}");
        let (_, hits) = render(&app(vec![]), &l, 120, 40);
        assert!(
            hits.items
                .iter()
                .any(|(_, h)| matches!(h, Hit::Edge { edge: e, .. } if *e == edge)),
            "{p:?}"
        );
    }
}

#[test]
fn a_side_saved_as_zero_is_shown_when_only_side_parts_are() {
    let mut l = Layout::default();
    l.toggle(Part::Board);
    l.toggle(Part::Live);
    l.sizes.left = Some(0);
    let ar = areas(&l, main_rect(120, 40));
    assert_eq!(ar.left.unwrap().width, 60);
    assert_eq!(ar.details.unwrap().width, 60);
    l.toggle(Part::Details);
    let ar = areas(&l, main_rect(120, 40));
    assert_eq!(ar.left.unwrap().width, 120);
    assert!(ar.details.is_none());
}

#[test]
fn jump_box_shows_twelve_rows_and_more_markers() {
    let mut a = app(vec![ticket("T-1", Status::Working)]);
    a.ticket = Some("T-1".into());
    let mut j = crate::tui::forms::JumpBox::default();
    assert!(j.results(&a).len() > 12);
    let b = draw_overlay(&a, &Overlay::Jump(j.clone()), 80, 30);
    let lines: Vec<String> = (0..30).map(|y| row(&b, y)).collect();
    let q = lines.iter().position(|l| l.contains(": ")).unwrap();
    let bottom = lines.iter().position(|l| l.contains('╰')).unwrap();
    assert_eq!(bottom - q - 1, 12, "{lines:#?}");
    assert!(lines[bottom].contains("↓ more") && !all(&b).contains("↑ more"));
    j.key(
        crossterm::event::KeyEvent::new(
            crossterm::event::KeyCode::End,
            crossterm::event::KeyModifiers::NONE,
        ),
        &a,
    );
    let b = draw_overlay(&a, &Overlay::Jump(j), 80, 30);
    let t = all(&b);
    assert!(t.contains("↑ more") && !t.contains("↓ more"), "{t}");
    let lines: Vec<String> = (0..30).map(|y| row(&b, y)).collect();
    let q = lines.iter().position(|l| l.contains(": ")).unwrap();
    let bottom = lines.iter().position(|l| l.contains('╰')).unwrap();
    assert_eq!(bottom - q - 1, 12);
}

/// Press on the drawn border of `edge`, then drag; the size each drag column gives.
fn drag_sizes(l: &Layout, edge: Edge, cols: &[(u16, u16)]) -> Vec<u16> {
    use crate::tui::input::{Action, Mouse};
    use crossterm::event::{KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
    let a = app(vec![]);
    let (_, hits) = render(&a, l, 120, 40);
    let ar = areas(l, main_rect(120, 40));
    let (px, py) = match edge {
        Edge::Left => (ar.left.unwrap().right() - 1, 5),
        Edge::Details => (ar.details.unwrap().x, 5),
        Edge::Board => (ar.board.unwrap().x + 5, ar.board.unwrap().bottom() - 1),
    };
    let ev = |kind, column, row| MouseEvent {
        kind,
        column,
        row,
        modifiers: KeyModifiers::NONE,
    };
    let mut m = Mouse::default();
    let t0 = std::time::Instant::now();
    m.event(
        ev(MouseEventKind::Down(MouseButton::Left), px, py),
        &hits,
        t0,
    );
    let mut l = l.clone();
    cols.iter()
        .map(|&(x, y)| {
            let e = ev(MouseEventKind::Drag(MouseButton::Left), x, y);
            if let Some(Action::Resize(e, p)) = m.event(e, &hits, t0) {
                l.resize(e, p);
            }
            let ar = areas(&l, main_rect(120, 40));
            match edge {
                Edge::Left => ar.left.unwrap().width,
                Edge::Details => ar.details.unwrap().width,
                Edge::Board => ar.board.unwrap().height,
            }
        })
        .collect()
}

#[test]
fn dragging_an_edge_gives_every_width_once_in_order() {
    let cols: Vec<_> = (33..=39).map(|c| (c, 5)).collect();
    // the projects border is column 33 (width 34): the first event does not move it
    assert_eq!(
        drag_sizes(&Layout::default(), Edge::Left, &cols),
        (34..=40).collect::<Vec<u16>>()
    );
    // the details border is the part's first column (84 at width 36)
    let cols: Vec<_> = (78..=84).rev().map(|c| (c, 5)).collect();
    assert_eq!(
        drag_sizes(&Layout::default(), Edge::Details, &cols),
        (36..=42).collect::<Vec<u16>>()
    );
}

#[test]
fn a_press_then_a_drag_at_the_same_cell_changes_nothing() {
    let mut sized = Layout::default();
    sized.sizes.left = Some(251);
    sized.sizes.details = Some(333);
    sized.sizes.board = Some(517);
    for l in [Layout::default(), sized] {
        let ar = areas(&l, main_rect(120, 40));
        for (edge, x, y, want) in [
            (
                Edge::Left,
                ar.left.unwrap().right() - 1,
                5,
                ar.left.unwrap().width,
            ),
            (
                Edge::Details,
                ar.details.unwrap().x,
                5,
                ar.details.unwrap().width,
            ),
            (
                Edge::Board,
                ar.board.unwrap().x + 5,
                ar.board.unwrap().bottom() - 1,
                ar.board.unwrap().height,
            ),
        ] {
            assert_eq!(drag_sizes(&l, edge, &[(x, y)]), [want], "{edge:?}");
        }
    }
}

// ---- toasts

fn toast(kind: crate::tui::toasts::Kind, text: &str, id: &str) -> crate::tui::toasts::Toast {
    crate::tui::toasts::Toast {
        kind,
        text: text.into(),
        target: crate::tui::toasts::Target::Ticket(id.into()),
    }
}

#[test]
fn toasts_sit_top_right_and_hit_as_toasts() {
    use crate::tui::toasts::Kind;
    let mut a = app(vec![ticket("T-1", Status::Working)]);
    let now = std::time::Instant::now();
    a.toasts
        .push(toast(Kind::Done, "T-1 done: first", "T-1"), now);
    a.toasts
        .push(toast(Kind::NeedsYou, "T-2 needs you: second", "T-2"), now);
    let l = Layout::default();
    let (b, hits) = render(&a, &l, 120, 40);
    // newest on top: the second one first, 3 rows each
    assert!(
        row(&b, 1).contains("T-2 needs you: second"),
        "{}",
        row(&b, 1)
    );
    assert!(row(&b, 4).contains("T-1 done: first"), "{}", row(&b, 4));
    assert!(row(&b, 0).trim_end().ends_with('╮') || row(&b, 0).contains('╮'));
    let x = row(&b, 1).chars().position(|c| c == 'T').unwrap() as u16;
    assert_eq!(hits.at(x, 1), Some(&Hit::Toast(0)));
    let x2 = row(&b, 4).chars().position(|c| c == 'T').unwrap() as u16;
    assert_eq!(hits.at(x2, 4), Some(&Hit::Toast(1)));
    // far left of the toasts it hits what it did
    assert!(!matches!(hits.at(2, 2), Some(Hit::Toast(_))));
    // the box takes the kind's color
    assert_eq!(b[(x - 2, 1)].fg, paint(theme::NEEDS_YOU));
}

#[test]
fn toasts_win_over_an_edge_and_show_when_zoomed() {
    use crate::tui::toasts::Kind;
    let mut a = app(vec![ticket("T-1", Status::Working)]);
    let now = std::time::Instant::now();
    a.toasts
        .push(toast(Kind::Done, "T-1 done: first", "T-1"), now);
    let mut l = Layout::default();
    let (b, hits) = render(&a, &l, 120, 40);
    let x = row(&b, 1).chars().position(|c| c == 'T').unwrap() as u16;
    // the details edge is pushed before the toasts, so a toast over it wins
    assert_eq!(hits.at(x, 1), Some(&Hit::Toast(0)));
    l.zoom = Some(Part::Board);
    let (b, hits) = render(&a, &l, 120, 40);
    assert!(row(&b, 1).contains("T-1 done: first"));
    assert_eq!(hits.at(x, 1), Some(&Hit::Toast(0)));
}

#[test]
fn a_long_or_multiline_toast_wraps_to_two_lines() {
    use crate::tui::toasts::Kind;
    let mut a = app(vec![ticket("T-1", Status::Working)]);
    let now = std::time::Instant::now();
    let text = format!(
        "T-1 blocked: {}\nline \"two\" \\ end\nthree\nfour",
        "word ".repeat(30)
    );
    a.toasts.push(toast(Kind::Blocked, &text, "T-1"), now);
    let (b, hits) = render(&a, &Layout::default(), 120, 40);
    let x = row(&b, 1).chars().position(|c| c == 'T').unwrap() as u16;
    // two text lines: rows 1 and 2, bottom border on row 3
    assert!(row(&b, 3).contains('╰'), "{}", row(&b, 3));
    assert!(row(&b, 2).contains('…'));
    assert_eq!(hits.at(x, 2), Some(&Hit::Toast(0)));
    assert_ne!(hits.at(x, 4), Some(&Hit::Toast(0)));
}

#[test]
fn toasts_fit_a_narrow_screen() {
    use crate::tui::toasts::Kind;
    let mut a = app(vec![]);
    a.toasts.push(
        toast(Kind::Done, &"x".repeat(100), "T-1"),
        std::time::Instant::now(),
    );
    let (_, hits) = render(&a, &Layout::default(), 30, 10);
    assert!(
        hits.items
            .iter()
            .any(|(r, h)| matches!(h, Hit::Toast(_)) && r.right() <= 30 && r.width <= 28)
    );
}

// ---- card drag

/// A blocked ticket (lane 0) being dragged with the pointer at `(x, y)` over `over`.
fn dragging(over: Option<usize>, x: u16, y: u16) -> App {
    let mut a = app(vec![ticket("B-1", Status::Blocked)]);
    a.drag = Some(crate::tui::input::CardDrag {
        id: "B-1".into(),
        from: Some(0),
        x,
        y,
        grab: (2, 1),
        over,
    });
    a
}

/// A point in the cards area of lane `i`, from a render without a drag.
fn in_lane(i: usize) -> (u16, u16) {
    let (_, hits) = render(
        &app(vec![ticket("B-1", Status::Blocked)]),
        &Layout::default(),
        240,
        30,
    );
    let r = hits.area_of(&Hit::Lane(i)).unwrap();
    (r.x + 3, r.y + 8)
}

#[test]
fn dragged_card_is_dimmed() {
    let (x, y) = in_lane(2);
    let (b, hits) = render(&dragging(Some(2), x, y), &Layout::default(), 240, 30);
    let card = hits.area_of(&Hit::Ticket("B-1".into())).unwrap();
    let faint = theme::faint().fg.unwrap();
    let title = fgs(&b, Rect::new(card.x, card.y + 1, card.width, 1), "t");
    assert!(!title.is_empty());
    assert!(title.iter().all(|c| *c == faint), "{title:?}");
}

#[test]
fn target_lane_is_green_when_drop_moves_it() {
    let (x, y) = in_lane(2);
    let (b, hits) = render(&dragging(Some(2), x, y), &Layout::default(), 240, 30);
    let lane = hits.area_of(&Hit::Lane(2)).unwrap();
    assert!(fgs(&b, lane, "╭").contains(&paint(theme::DONE)));
    assert!(!fgs(&b, lane, "╭").contains(&paint(theme::FAILED)));
}

#[test]
fn target_lane_is_red_when_drop_is_refused() {
    let (x, y) = in_lane(1);
    let (b, hits) = render(&dragging(Some(1), x, y), &Layout::default(), 240, 30);
    let lane = hits.area_of(&Hit::Lane(1)).unwrap();
    assert!(fgs(&b, lane, "╭").contains(&paint(theme::FAILED)));
}

#[test]
fn footer_target_is_coloured() {
    let l = zoom(Part::Board);
    let a = app(vec![ticket("B-1", Status::Blocked)]);
    let (_, hits) = render(&a, &l, 42, 30);
    let r = hits.area_of(&Hit::Lane(4)).unwrap();
    assert_eq!(r.height, 1, "backlog is on the summary line at this size");
    let (b, _) = render(&dragging(Some(4), r.x, r.y), &l, 42, 30);
    assert!(fgs(&b, r, "b").contains(&paint(theme::DONE)));
}

#[test]
fn own_lane_gets_no_colour() {
    let (x, y) = in_lane(0);
    let (b, hits) = render(&dragging(Some(0), x, y), &Layout::default(), 120, 30);
    let lane = hits.area_of(&Hit::Lane(0)).unwrap();
    let c = fgs(&b, lane, "╭");
    assert!(
        !c.contains(&paint(theme::DONE)) && !c.contains(&paint(theme::FAILED)),
        "{c:?}"
    );
}

#[test]
fn drag_copy_follows_the_pointer() {
    let (x, y) = in_lane(2);
    let (b, _) = render(&dragging(Some(2), x, y), &Layout::default(), 240, 30);
    // grab (2, 1): the copy's top border is on row y - 1, its title on row y
    let line = row(&b, y);
    let at = line.find("title of").expect(&line);
    let col = line[..at].chars().count() as u16;
    assert!(col >= x - 2 && col <= x + 1, "{col} vs {x}: {line}");
    assert_eq!(b[(x - 2, y - 1)].symbol(), "╭");
    assert_eq!(b[(x - 2, y - 1)].fg, paint(theme::WORKING));
}

#[test]
fn drag_copy_is_clamped_inside_the_board() {
    let (_, hits) = render(
        &app(vec![ticket("B-1", Status::Blocked)]),
        &Layout::default(),
        240,
        30,
    );
    let board = hits.area_of(&Hit::Part(Part::Board)).unwrap();
    let (x, y) = (board.right() - 1, board.bottom() - 1);
    let (b, _) = render(&dragging(None, x, y), &Layout::default(), 240, 30);
    let mut corners = vec![];
    for yy in 0..b.area.height {
        for xx in 0..b.area.width {
            if b[(xx, yy)].symbol() == "╭" && b[(xx, yy)].fg == paint(theme::WORKING) {
                corners.push((xx, yy));
            }
        }
    }
    assert!(!corners.is_empty());
    for (xx, yy) in corners {
        assert!(
            xx >= board.x && yy >= board.y && yy + 3 <= board.bottom(),
            "{xx},{yy} {board:?}"
        );
    }
    let line = (board.y..board.bottom())
        .map(|r| row(&b, r))
        .find(|l| l.contains("title of"))
        .unwrap();
    let at = line.find("title of").unwrap();
    assert!((line[..at].chars().count() as u16) < board.right());
}

#[test]
fn drag_of_a_vanished_ticket_draws_nothing() {
    let (x, y) = in_lane(2);
    let plain = app(vec![ticket("B-1", Status::Blocked)]);
    let mut gone = dragging(Some(2), x, y);
    gone.drag.as_mut().unwrap().id = "X-9".into();
    let (a, _) = render(&plain, &Layout::default(), 120, 30);
    let (b, _) = render(&gone, &Layout::default(), 120, 30);
    assert_eq!(a, b);
}

#[test]
fn target_outline_leaves_the_cards_in_it_whole() {
    let (x, y) = in_lane(2);
    let mut a = app(vec![
        ticket("B-1", Status::Blocked),
        ticket("Q-1", Status::Queued),
    ]);
    a.drag = dragging(Some(2), x, y).drag;
    let (b, hits) = render(&a, &Layout::default(), 240, 30);
    let card = hits.area_of(&Hit::Ticket("Q-1".into())).unwrap();
    // the card keeps its state bar, the full height of the card, and its own border
    let last = card.bottom() - 1;
    assert_eq!(b[(card.x, card.y)].symbol(), "┎");
    for y in card.y + 1..last {
        assert_eq!(b[(card.x, y)].symbol(), "┃", "row {y}");
    }
    assert_eq!(b[(card.x, last)].symbol(), "┖");
    assert_eq!(b[(card.x, last)].fg, b[(card.x, card.y)].fg);
    let right = card.right() - 1;
    assert_eq!(b[(right, card.y)].symbol(), "╮");
    assert_eq!(b[(right, card.y)].fg, paint(theme::FRAME));
    // the lane's name shows the colour even when its cards fill it
    let lane = hits.area_of(&Hit::Lane(2)).unwrap();
    assert_eq!(b[(lane.x, lane.y)].fg, paint(theme::DONE));
}

#[test]
fn lane_the_ticket_moved_to_mid_drag_gets_no_colour() {
    // picked up in queued (2); the runner then started it, so it is in working (1) now
    let (x, y) = in_lane(1);
    let mut a = app(vec![ticket("W-1", Status::Working)]);
    a.drag = Some(crate::tui::input::CardDrag {
        id: "W-1".into(),
        from: Some(2),
        x,
        y,
        grab: (2, 1),
        over: Some(1),
    });
    let (b, hits) = render(&a, &Layout::default(), 120, 30);
    let lane = hits.area_of(&Hit::Lane(1)).unwrap();
    let c = fgs(&b, lane, "╭");
    assert!(
        !c.contains(&paint(theme::DONE)) && !c.contains(&paint(theme::FAILED)),
        "{c:?}"
    );
}

/// Draws only the drag copy of `a` on a `w`x`h` screen.
fn copy_only(a: &App, w: u16, h: u16, board: Rect, keep: Option<u16>) -> Buffer {
    let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
    term.draw(|f| board::draw_drag_copy(f, a, board, 20, keep))
        .unwrap();
    term.backend().buffer().clone()
}

#[test]
fn drag_copy_never_covers_a_kept_row_it_cannot_clear() {
    let b = copy_only(
        &dragging(Some(4), 5, 2),
        40,
        3,
        Rect::new(0, 0, 40, 3),
        Some(2),
    );
    assert_eq!(row(&b, 2).trim(), "", "{}", row(&b, 2));
}

#[test]
fn drag_copy_on_a_board_too_short_for_it_draws_nothing() {
    let b = copy_only(&dragging(None, 5, 1), 40, 2, Rect::new(0, 0, 40, 2), None);
    assert_eq!(b, Buffer::empty(Rect::new(0, 0, 40, 2)));
}

#[test]
fn drag_copy_stays_left_of_the_board_right_edge() {
    let (_, hits) = render(
        &app(vec![ticket("B-1", Status::Blocked)]),
        &Layout::default(),
        120,
        30,
    );
    let board = hits.area_of(&Hit::Part(Part::Board)).unwrap();
    let (b, _) = render(
        &dragging(None, board.right() - 1, board.y + 5),
        &Layout::default(),
        120,
        30,
    );
    let corners: Vec<_> = (0..b.area.height)
        .flat_map(|yy| (0..b.area.width).map(move |xx| (xx, yy)))
        .filter(|&p| b[p].symbol() == "╮" && b[p].fg == paint(theme::WORKING))
        .collect();
    assert!(!corners.is_empty());
    assert!(
        corners.iter().all(|&(xx, _)| xx < board.right()),
        "{corners:?} {board:?}"
    );
}

#[test]
fn drag_copy_shows_on_the_zoomed_board() {
    let (_, hits) = render(
        &app(vec![ticket("B-1", Status::Blocked)]),
        &zoom(Part::Board),
        120,
        30,
    );
    let lane = hits.area_of(&Hit::Lane(2)).unwrap();
    let (x, y) = (lane.x + 3, lane.y + 8);
    let (b, _) = render(&dragging(Some(2), x, y), &zoom(Part::Board), 120, 30);
    assert_eq!(b[(x - 2, y - 1)].symbol(), "╭");
    assert_eq!(b[(x - 2, y - 1)].fg, paint(theme::WORKING));
    assert!(row(&b, y).contains("title of"), "{}", row(&b, y));
}

fn first_card(a: &App, w: u16, h: u16, id: &str) -> (Buffer, Rect) {
    let (b, hits) = render(a, &zoom(Part::Board), w, h);
    let r = hits.area_of(&Hit::Ticket(id.into())).unwrap();
    (b, r)
}

fn card_text(b: &Buffer, r: Rect) -> Vec<String> {
    (r.y..r.bottom())
        .map(|y| {
            (r.x..r.right())
                .map(|x| b[(x, y)].symbol().to_string())
                .collect()
        })
        .collect()
}

#[test]
fn a_narrow_column_shows_a_one_row_card() {
    let a = app(vec![ticket("T-1", Status::Working)]);
    let (b, r) = first_card(&a, 92, 30, "T-1");
    assert_eq!(r.width - 2, 12);
    assert_eq!(r.height, 1);
    let t = card_text(&b, r);
    assert!(t[0].starts_with("▌title of"), "{t:?}");
    assert!(!t[0].contains('│') && !t[0].contains('╭'));
}

#[test]
fn a_medium_column_shows_the_four_row_card() {
    let a = app(vec![ticket("T-1", Status::Working)]);
    let (_, r) = first_card(&a, 140, 30, "T-1");
    assert_eq!(r.width - 2, 20);
    assert_eq!(r.height, 4);
}

#[test]
fn a_wide_column_wraps_the_title_and_adds_a_meta_line() {
    let mut t = ticket("T-0003", Status::Working);
    t.title = Some("a rather long title that needs two lines here".into());
    t.tags = vec!["tagA".into(), "tagB".into()];
    t.pr_url = Some("https://github.com/o/r/pull/17".into());
    let a = app(vec![t]);
    let (b, r) = first_card(&a, 224, 30, "T-0003");
    assert_eq!(r.width - 2, 34);
    assert_eq!(r.height, 6);
    let t = card_text(&b, r);
    assert!(t[1].contains("a rather long title"), "{t:?}");
    assert!(t[2].contains("lines here"), "{t:?}");
    assert!(t[4].contains("T-0003 · tagA tagB · PR #17"), "{t:?}");
}

#[test]
fn a_wide_card_without_a_title_shows_the_id_once() {
    let mut t = ticket("T-0003", Status::Working);
    t.title = None;
    t.tags = vec!["tagA".into()];
    let a = app(vec![t]);
    let (b, r) = first_card(&a, 224, 30, "T-0003");
    let t = card_text(&b, r);
    assert!(t[1].contains("T-0003"), "{t:?}");
    assert_eq!(t[2].trim_matches(['┃', '│', ' ']), "", "{t:?}");
    assert!(t[4].contains("tagA"), "{t:?}");
    assert_eq!(t.concat().matches("T-0003").count(), 1, "{t:?}");
    // nothing else to say: the meta line stays empty
    let mut t = ticket("T-0004", Status::Working);
    t.title = None;
    let a = app(vec![t]);
    let (b, r) = first_card(&a, 224, 30, "T-0004");
    let t = card_text(&b, r);
    assert_eq!(t[4].trim_matches(['┃', '│', ' ']), "", "{t:?}");
}

#[test]
fn a_wide_card_without_tags_shows_the_id_alone() {
    let a = app(vec![ticket("T-0003", Status::Working)]);
    let (b, r) = first_card(&a, 224, 30, "T-0003");
    let t = card_text(&b, r);
    assert_eq!(t[4].trim_matches(['┃', '│', ' ']), "T-0003", "{t:?}");
}

#[test]
fn a_wide_card_cuts_a_word_longer_than_the_line() {
    let word: String = ('a'..='z').cycle().take(80).collect();
    let mut t = ticket("T-0003", Status::Working);
    t.title = Some(word.clone());
    let a = app(vec![t]);
    let (b, r) = first_card(&a, 224, 30, "T-0003");
    assert_eq!(r.width - 2, 34);
    let t = card_text(&b, r);
    let chars: Vec<char> = word.chars().collect();
    let first: String = chars[..34].iter().collect();
    let second: String = chars[34..67].iter().collect();
    assert_eq!(t[1], format!("┃{first}│"), "{t:?}");
    // the cut shows as a `…`
    assert_eq!(t[2], format!("┃{second}…│"), "{t:?}");
    assert!(t[4].contains("T-0003"), "{t:?}");
}

#[test]
fn an_in_review_meta_line_leaves_the_pr_out() {
    let mut t = ticket("T-0003", Status::InReview);
    t.tags = vec!["tagA".into()];
    t.pr_url = Some("https://github.com/o/r/pull/17".into());
    let a = app(vec![t]);
    let (b, r) = first_card(&a, 224, 30, "T-0003");
    let t = card_text(&b, r);
    assert!(t[3].contains("PR #17"), "{t:?}");
    assert!(t[4].contains("T-0003 · tagA"), "{t:?}");
    assert!(!t[4].contains("PR"), "{t:?}");
}

#[test]
fn a_lane_that_does_not_fit_wide_steps_down_to_normal() {
    // 5 cards: 30 rows at wide, 20 at normal; the lane has 21 rows
    let ts: Vec<Ticket> = (0..5)
        .map(|i| ticket(&format!("T-{i}"), Status::Working))
        .collect();
    let a = app(ts);
    let (_, r) = first_card(&a, 224, 24, "T-0");
    assert_eq!(r.height, 4);
}

#[test]
fn a_compact_lane_scrolls_to_the_selection_and_a_click_hits_a_card() {
    let ts: Vec<Ticket> = (0..40)
        .map(|i| ticket(&format!("T-{i:02}"), Status::Working))
        .collect();
    let mut a = app(ts);
    a.ticket = Some("T-35".into());
    let (b, hits) = render(&a, &zoom(Part::Board), 92, 14);
    let r = hits.area_of(&Hit::Ticket("T-35".into())).unwrap();
    assert_eq!(r.height, 1);
    assert!(row(&b, r.y).contains("title of T-35"));
    assert_eq!(hits.at(r.x + 3, r.y), Some(&Hit::Ticket("T-35".into())));
}

fn group_app() -> App {
    use crate::computers::overview::{AgentSummary, LinkState, ProjectSummary, Summary};
    let project = |name: &str, needs_you, working| ProjectSummary {
        name: name.into(),
        needs_you,
        working,
        blocked: 0,
        token_blocked: false,
        removing: false,
        ..Default::default()
    };
    let mut mac = Summary::idle(crate::computers::this_computer());
    mac.state = LinkState::Local;
    mac.projects = vec![project("web", 0, 1)];
    let mut mini = Summary::idle("mini");
    mini.state = LinkState::Connected;
    mini.projects = vec![project("api", 1, 0)];
    mini.agents = vec![AgentSummary {
        ticket: "api/T-1".into(),
        project: "api".into(),
        title: "t".into(),
        status: Status::NeedsYou,
        since: "2026-01-01T00:00:00Z".into(),
        step: None,
        index: None,
        total: None,
        attempt: None,
        claude: false,
        has_session: true,
    }];
    let mut boxed = Summary::idle("box");
    boxed.state = LinkState::Off;
    boxed.why = Some("ssh needs a key".into());
    let mut a = App::new();
    a.overview = vec![mac, mini, boxed];
    a
}

fn left_texts(a: &App) -> Vec<String> {
    super::left::tree_rows(a, 100)
        .iter()
        .map(|r| {
            r.line
                .spans
                .iter()
                .map(|s| s.content.as_ref())
                .collect::<String>()
                .trim_end()
                .to_string()
        })
        .collect()
}

#[test]
fn the_left_part_draws_a_group_per_computer() {
    let a = group_app();
    assert_eq!(
        left_texts(&a),
        [
            // the board's computer is marked, with no project selected too
            &format!("▸ ● {}  local", crate::computers::this_computer()),
            "  W  web ●1",
            "  ● mini  ssh",
            "  A  api ◉1",
            "    ◉ api/T-1  agent asks",
            "  ● box  ssh needs a key",
        ]
    );
    let rows = super::left::tree_rows(&a, 100);
    assert_eq!(rows[2].hit, Some(Hit::Computer("mini".into())));
    assert_eq!(rows[3].hit, Some(Hit::Project("mini".into(), "api".into())));
    assert_eq!(
        rows[4].hit,
        Some(Hit::OtherAgent("mini".into(), "api/T-1".into()))
    );
    // and it is drawn
    let (b, _) = render(&a, &Layout::default(), 120, 34);
    assert!(all(&b).contains("● mini  ssh") && all(&b).contains("◉ api/T-1  agent asks"));
}

#[test]
fn an_off_computer_shows_no_projects() {
    let mut a = group_app();
    a.overview[2].why = None;
    a.overview[2].seen = Some(
        (OffsetDateTime::now_utc() - time::Duration::hours(3))
            .format(&Rfc3339)
            .unwrap(),
    );
    a.overview.push(a.overview[0].clone());
    a.overview[3].name = "last".into();
    let t = left_texts(&a);
    assert_eq!(t[5], "  ● box  off · seen 3h ago");
    assert_eq!(t[6], "  ● last  local");
    assert!(!t.iter().any(|l| l.contains("no projects")));
}

#[test]
fn the_board_computer_keeps_its_sub_agents() {
    let mut a = app(vec![ticket("T-1", Status::Working)]);
    a.runner = Some(json!({"tickets": [{"id": "T-1"}]}));
    a.agents
        .entry("T-1".into())
        .or_default()
        .apply(&Event::Tool {
            seq: 1,
            id: "toolu_1".into(),
            parent: None,
            tool: "Agent".into(),
            summary: String::new(),
            diff: None,
            todos: None,
            to: None,
            description: Some("explore the parser".into()),
        });
    let mut s = crate::computers::overview::Summary::idle(crate::computers::this_computer());
    s.state = crate::computers::overview::LinkState::Local;
    a.overview = vec![s];
    let t = left_texts(&a);
    assert_eq!(
        t[0],
        format!("▸ ● {}  local", crate::computers::this_computer())
    );
    assert!(t.iter().any(|l| l.contains("proj")), "{t:?}");
    assert!(t.iter().any(|l| l.contains("T-1  main")), "{t:?}");
    assert!(t.iter().any(|l| l.contains("explore the parser")), "{t:?}");
    assert!(super::left::tree_rows(&a, 100).iter().any(|r| r.hit
        == Some(Hit::Project(
            crate::computers::this_computer().into(),
            "proj".into()
        ))));
}

#[test]
fn before_the_first_overview_it_is_one_group_connecting() {
    let a = app(vec![]);
    assert_eq!(
        left_texts(&a)[0],
        format!("▸ ● {}  connecting…", crate::computers::this_computer())
    );
}

#[test]
fn usage_title_names_another_computer() {
    let mut a = app(vec![]);
    let first = |a: &App| usage::lines(a, 40, 0)[0].to_string();
    assert_eq!(first(&a), "claude usage");
    a.computer = "mini".into();
    assert_eq!(first(&a), "claude usage · mini");
}

#[test]
fn no_projects_shows_only_for_a_computer_that_is_on() {
    use crate::computers::overview::LinkState;
    let mut a = App::new();
    let mut s = crate::computers::overview::Summary::idle("mini");
    for (state, shown) in [
        (LinkState::Idle, false),
        (LinkState::Connecting, false),
        (LinkState::Connected, true),
        (LinkState::Local, true),
    ] {
        s.state = state;
        a.overview = vec![s.clone()];
        let has = left_texts(&a).iter().any(|l| l.contains("no projects"));
        assert_eq!(has, shown, "{state:?}");
    }
    a.overview.clear();
    assert!(!left_texts(&a).iter().any(|l| l.contains("no projects")));
}

#[test]
fn with_no_project_selected_the_board_title_names_its_computer() {
    let mut a = app(vec![]);
    a.project = None;
    a.computer = "lenovo".into();
    let (b, _) = render(&a, &Layout::default(), 100, 30);
    assert!(all(&b).contains("board · lenovo "), "{}", all(&b));
    let mut s = crate::computers::overview::Summary::idle("lenovo");
    s.state = crate::computers::overview::LinkState::Connected;
    a.overview = vec![s];
    assert!(left_texts(&a)[0].starts_with("▸ ● lenovo"));
}

#[test]
fn no_projects_sits_under_the_computer_name() {
    let mut a = App::new();
    let mut s = crate::computers::overview::Summary::idle("mini");
    s.state = crate::computers::overview::LinkState::Connected;
    a.overview = vec![s];
    let t = left_texts(&a);
    let col = |l: &str, s: &str| l[..l.find(s).unwrap()].chars().count();
    let note = t.iter().find(|l| l.contains("no projects")).unwrap();
    assert_eq!(col(note, "no projects"), col(&t[0], "mini"), "{t:?}");
}

#[test]
fn a_cut_row_shows_its_whole_text_under_the_pointer() {
    use crate::computers::overview::{LinkState, Summary};
    let mut a = app(vec![]);
    a.overview = vec![Summary {
        state: LinkState::NotRunning,
        ..Summary::idle("a-long-computer-name")
    }];
    let (_, hits) = render(&a, &Layout::default(), 100, 30);
    let (r, text) = hits.clipped.first().expect("the header is cut").clone();
    assert!(text.ends_with("server not running"), "{text}");
    // no tip until the pointer rests on the row
    let (b, _) = render(&a, &Layout::default(), 100, 30);
    assert_eq!(
        all(&b).matches("server not running").count(),
        0,
        "{}",
        all(&b)
    );
    a.hover = Some((r.x + 2, r.y));
    let (b, _) = render(&a, &Layout::default(), 100, 30);
    assert!(
        all(&b).contains("a-long-computer-name server not running"),
        "{}",
        all(&b)
    );
}

#[test]
fn a_long_board_message_wraps() {
    let mut a = app(vec![]);
    a.reachable = false;
    a.computer = "lenovo".into();
    let (b, _) = render(&a, &Layout::default(), 70, 30);
    let body = body(&b);
    assert!(body.contains("server not running on"), "{body}");
    assert!(body.contains("S start it"), "{body}");
}

#[test]
fn a_run_waiting_for_a_new_claude_token_says_so() {
    let mut a = App::new();
    a.set_runner(json!({"tickets": [{"id": "T-1", "waiting": "claude_token"}]}));
    assert_eq!(
        wait_text(&a, "T-1").as_deref(),
        Some("waiting for a new Claude token")
    );
}

#[test]
fn a_long_flash_and_a_long_project_name_end_in_an_ellipsis_at_60_columns() {
    let mut a = app(vec![ticket("A", Status::NeedsYou)]);
    a.set_flash(
        "this flash is much too long to fit the bottom line of a narrow terminal ENDWORD",
        std::time::Instant::now(),
    );
    let (b, _) = render(&a, &Layout::default(), 60, 24);
    let last = row(&b, 23);
    assert!(last.contains('…') && !last.contains("ENDWORD"), "{last}");
    // a row cut by its column's edge shows the cut
    let line = crate::tui::theme::fit_line(
        ratatui::text::Line::from("a-very-long-project-name-in-a-narrow-column"),
        20,
    );
    assert_eq!(text_of(&line), "a-very-long-project…");
    let fits = crate::tui::theme::fit_line(ratatui::text::Line::from("short"), 20);
    assert_eq!(text_of(&fits), "short");
}

fn two_needy_projects() -> App {
    let mut a = app(vec![]);
    let entry = |n: &str| {
        json!({"name": n, "repo_url": "https://github.com/o/r", "github_token": {"link": "https://x"},
        "toolchains": [{"id": "rust", "source": "owner", "state": "needs_image"}]})
    };
    a.set_projects(vec![entry("alpha"), entry("beta")]);
    a
}

fn left_text(a: &App, w: usize) -> Vec<String> {
    super::left::tree_rows(a, w)
        .iter()
        .map(|r| r.line.to_string())
        .collect()
}

#[test]
fn every_project_shows_its_status_but_only_the_selected_one_its_hints() {
    let mut a = two_needy_projects();
    a.project = Some("alpha".into());
    let rows = left_text(&a, 60);
    let count = |s: &str| rows.iter().filter(|r| r.contains(s)).count();
    assert_eq!(count("⚠ needs an image"), 2, "{rows:?}");
    assert_eq!(count("T then b builds it"), 1, "{rows:?}");
    assert_eq!(count("t: set the GitHub token"), 1, "{rows:?}");
    assert_eq!(count("GitHub token needed"), 1, "{rows:?}");
    let at = |s: &str| rows.iter().position(|r| r.contains(s)).unwrap();
    assert!(at("t: set the GitHub token") < at("beta"), "{rows:?}");
    assert!(at("GitHub token needed") > at("beta"), "{rows:?}");
    // the selection moves: the rows stay, the hints follow it
    a.project = Some("beta".into());
    let rows = left_text(&a, 60);
    let count = |s: &str| rows.iter().filter(|r| r.contains(s)).count();
    assert_eq!(count("⚠ needs an image"), 2, "{rows:?}");
    assert_eq!(count("T then b builds it"), 1, "{rows:?}");
    assert_eq!(count("GitHub token needed"), 1, "{rows:?}");
    assert!(
        rows.iter()
            .position(|r| r.contains("GitHub token needed"))
            .unwrap()
            < rows.iter().position(|r| r.contains("beta")).unwrap(),
        "{rows:?}"
    );
    // a narrow column ellipsizes the status rows
    let narrow = left_text(&a, 12);
    assert!(narrow.iter().any(|r| r.contains('…')), "{narrow:?}");
}

#[test]
fn the_selected_project_stays_visible_with_the_extra_status_rows() {
    let mut a = two_needy_projects();
    a.project = Some("beta".into());
    let (b, _) = render(&a, &Layout::default(), 100, 12);
    assert!(body(&b).contains("beta"), "{}", body(&b));
}

#[test]
fn another_computers_projects_show_their_status() {
    use crate::computers::overview::{LinkState, Summary};
    let mut a = app(vec![]);
    let mut s = Summary::idle("other");
    s.state = LinkState::Connected;
    s.projects = vec![
        serde_json::from_value(
            json!({"name": "far", "needs_you": 0, "working": 0, "blocked": 0,
            "image": {"warn": true, "text": "⚠ needs an image"}, "token_missing": true}),
        )
        .unwrap(),
    ];
    a.overview = vec![s];
    let rows = left_text(&a, 60);
    assert!(
        rows.iter().any(|r| r.contains("⚠ needs an image")),
        "{rows:?}"
    );
    assert!(
        rows.iter().any(|r| r.contains("GitHub token needed")),
        "{rows:?}"
    );
    assert!(!rows.iter().any(|r| r.contains("builds it")), "{rows:?}");
}

#[test]
fn the_header_of_the_computer_with_the_selected_project_is_marked() {
    let mut a = group_app();
    let names: Vec<String> = a.overview.iter().map(|s| s.name.clone()).collect();
    let head = |a: &App, i: usize| left_texts(a).into_iter().find(|l| l.contains(&names[i]));
    a.computer = names[1].clone();
    a.project = Some("api".into());
    let marked = |l: Option<String>| l.unwrap().starts_with("▸ ");
    assert!(!marked(head(&a, 0)) && marked(head(&a, 1)));
    a.computer = names[0].clone();
    a.project = Some("web".into());
    assert!(marked(head(&a, 0)) && !marked(head(&a, 1)));
    // the name of the marked one is bold bright, the others' normal
    let rows = super::left::tree_rows(&a, 100);
    let name_style = |r: &Row| r.line.spans[2].style;
    assert_eq!(name_style(&rows[0]), theme::bold(theme::BRIGHT));
    assert_ne!(name_style(&rows[2]), theme::bold(theme::BRIGHT));
}

#[test]
fn the_board_title_names_the_computer_and_project_at_each_width() {
    let mut a = app(vec![]);
    for (w, want) in [
        (60, "board · this / proj"),
        (80, "board · this / proj"),
        (100, "board · this / proj"),
    ] {
        let (b, _) = render(&a, &zoom(Part::Board), w, 30);
        assert!(row(&b, 0).contains(want), "{w}: {}", row(&b, 0));
    }
    a.computer = "lenovo-with-a-very-long-name".into();
    a.project = Some("mill".into());
    for w in [60u16, 80, 100] {
        let (b, _) = render(&a, &zoom(Part::Board), w, 30);
        let top = row(&b, 0);
        assert!(
            top.contains("board · lenovo") && top.contains("/ mill"),
            "{w}: {top}"
        );
    }
    let (b, _) = render(&a, &zoom(Part::Board), 36, 30);
    assert!(
        row(&b, 0).contains('…') && row(&b, 0).contains("/ mill"),
        "{}",
        row(&b, 0)
    );
}

#[test]
fn a_project_row_shows_its_context_in_its_colour_and_drops_it_when_narrow() {
    let mut a = app(vec![]);
    a.set_projects(vec![json!({"name": "proj", "context": "work"})]);
    let rows = super::left::tree_rows(&a, 40);
    let row = rows
        .iter()
        .find(|r| r.line.to_string().contains("proj"))
        .unwrap();
    assert_eq!(row.line.to_string(), "  P  proj work");
    let tag = row
        .line
        .spans
        .iter()
        .find(|s| s.content == " work")
        .unwrap();
    assert_eq!(tag.style, theme::fg(theme::context_hex("work")));
    let narrow = |w: usize| {
        super::left::tree_rows(&a, w)
            .iter()
            .map(|r| r.line.to_string())
            .find(|l| l.contains("proj"))
            .unwrap()
    };
    assert_eq!(narrow(13), "  P  proj w");
    assert_eq!(narrow(10), "  P  proj");
    // another computer's summary carries it too
    let mut b = group_app();
    b.overview[1].projects[0].context = Some("personal".into());
    assert!(left_texts(&b).iter().any(|l| l.contains("api personal")));
}

#[test]
fn the_whole_computer_board_shows_every_project_with_its_tile() {
    let mut a = app(vec![
        ticket("A-1", Status::Working),
        ticket("B-1", Status::Queued),
    ]);
    a.set_projects(vec![json!({"name": "proj"}), json!({"name": "web"})]);
    a.tickets[1].project = Some("web".into());
    a.tickets[1].title = Some("web card".into());
    a.tickets[0].title = Some("proj card".into());
    let (b, _) = render(&a, &Layout::default(), 160, 30);
    assert!(!body(&b).contains("web card"), "one project: {}", body(&b));
    a.whole = true;
    a.project = None;
    let (b, hits) = render(&a, &Layout::default(), 160, 30);
    let text = body(&b);
    assert!(text.contains("board · this · all projects"), "{text}");
    assert!(
        text.contains("P proj card") && text.contains("W web card"),
        "{text}"
    );
    assert!(hits.area_of(&Hit::Ticket("B-1".into())).is_some());
    // the computer's header is the selected row, no project row is
    let rows = super::left::tree_rows(&a, 40);
    assert!(rows[0].style.is_some());
    assert!(rows.iter().skip(1).all(|r| r.style.is_none()));
}
