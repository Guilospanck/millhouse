//! Drawing. Pure: reads the app, writes the frame.

use crate::app::{App, Mode};
use crate::status::Mcp;
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph, Wrap};

const SPINNER: [&str; 4] = ["|", "/", "-", "\\"];

/// Cut a line to `width` characters, ending in an ellipsis when it was longer.
pub fn ellipsize(s: &str, width: usize) -> String {
    if s.chars().count() <= width {
        return s.to_string();
    }
    let keep = width.saturating_sub(1);
    let mut out: String = s.chars().take(keep).collect();
    if width > 0 {
        out.push('…');
    }
    out
}

pub fn draw(f: &mut Frame, app: &App) {
    let [main, footer] =
        Layout::vertical([Constraint::Min(0), Constraint::Length(1)]).areas(f.area());
    let [top, log] = Layout::vertical([Constraint::Percentage(55), Constraint::Min(5)]).areas(main);
    let [list, right] =
        Layout::horizontal([Constraint::Length(36), Constraint::Min(20)]).areas(top);
    let [desc, status] = Layout::vertical([Constraint::Length(6), Constraint::Min(0)]).areas(right);
    draw_list(f, app, list);
    draw_desc(f, app, desc);
    draw_status(f, app, status);
    draw_log(f, app, log);
    f.render_widget(
        Paragraph::new(" Up/Down j/k move   Enter run   r refresh   PgUp/PgDn scroll log   c clear log   x cancel   q quit")
            .style(Style::default().fg(Color::DarkGray)),
        footer,
    );
    match &app.mode {
        Mode::Normal => {}
        Mode::Confirm(idx) => {
            let q = app.actions[*idx].confirm.unwrap_or("Sure? y/n");
            popup(f, q, vec![Line::from(q)]);
        }
        Mode::Input(buf) => popup(
            f,
            "First run: tickets folder",
            vec![
                Line::from("Folder for the ticket files (saved to the config):"),
                Line::from(format!("> {buf}_")),
                Line::from("Enter accepts, Esc cancels"),
            ],
        ),
    }
}

fn popup(f: &mut Frame, title: &str, lines: Vec<Line>) {
    let area = f.area();
    let w = area.width.min(64);
    let h = (lines.len() as u16 + 2).min(area.height);
    let rect = Rect::new(
        area.x + (area.width - w) / 2,
        area.y + (area.height - h) / 2,
        w,
        h,
    );
    f.render_widget(Clear, rect);
    f.render_widget(
        Paragraph::new(lines).wrap(Wrap { trim: false }).block(
            Block::default()
                .borders(Borders::ALL)
                .title(format!(" {title} ")),
        ),
        rect,
    );
}

fn draw_list(f: &mut Frame, app: &App, area: Rect) {
    let mut rows: Vec<Line> = vec![];
    let mut selected_row = 0;
    let mut group = "";
    for (i, a) in app.actions.iter().enumerate() {
        if a.group != group {
            group = a.group;
            rows.push(Line::styled(
                group.to_string(),
                Style::default()
                    .add_modifier(Modifier::BOLD)
                    .fg(Color::Cyan),
            ));
        }
        let running = match a.what {
            crate::actions::Do::StartServer => app.server.pid().is_some(),
            crate::actions::Do::StartWeb => app.web.pid().is_some(),
            _ => false,
        };
        let text = format!("  {}{}", a.label, if running { "  (running)" } else { "" });
        let style = if i == app.selected {
            selected_row = rows.len();
            Style::default().add_modifier(Modifier::REVERSED)
        } else {
            Style::default()
        };
        rows.push(Line::styled(text, style));
    }
    // Keep the selected row visible in a short terminal.
    let inner_h = area.height.saturating_sub(2) as usize;
    let skip = if selected_row >= inner_h {
        selected_row + 1 - inner_h
    } else {
        0
    };
    let rows: Vec<Line> = rows.into_iter().skip(skip).collect();
    f.render_widget(
        Paragraph::new(rows).block(Block::default().borders(Borders::ALL).title(" millhouse ")),
        area,
    );
}

fn draw_desc(f: &mut Frame, app: &App, area: Rect) {
    let a = &app.actions[app.selected];
    let mut text = a.desc.to_string();
    if let Some(q) = a.confirm {
        text.push_str(&format!(" Asks first ({q})."));
    }
    f.render_widget(
        Paragraph::new(text).wrap(Wrap { trim: true }).block(
            Block::default()
                .borders(Borders::ALL)
                .title(format!(" {} ", a.label)),
        ),
        area,
    );
}

fn draw_status(f: &mut Frame, app: &App, area: Rect) {
    let s = &app.status;
    let ok = Style::default().fg(Color::Green);
    let bad = Style::default().fg(Color::Red);
    let dim = Style::default().fg(Color::DarkGray);
    let row = |k: &str, v: String, st: Style| {
        Line::from(vec![Span::raw(format!("{k}: ")), Span::styled(v, st)])
    };
    let yes = |b: bool, y: &str, n: &str| {
        if b {
            (y.to_string(), ok)
        } else {
            (n.to_string(), bad)
        }
    };
    let mut lines = vec![];
    lines.push(match s.server_up {
        None => row("server", "checking...".into(), dim),
        Some(true) => row("server", format!("up (port {})", s.port), ok),
        Some(false) => row("server", format!("down (port {})", s.port), bad),
    });
    let mut procs = vec![];
    if let Some(p) = app.server.pid() {
        procs.push(format!("server pid {p}"));
    }
    if let Some(p) = app.web.pid() {
        procs.push(format!("web dev pid {p}"));
    }
    lines.push(if procs.is_empty() {
        row("started here", "nothing".into(), dim)
    } else {
        row("started here", procs.join(", "), ok)
    });
    let (v, st) = yes(s.binary, "built", "missing");
    lines.push(row("release binary", v, st));
    let (v, st) = yes(s.web, "built", "missing");
    lines.push(row("web build", v, st));
    let (v, st) = yes(s.token, "present", "missing (made on the first server run)");
    lines.push(row("token file", v, st));
    lines.push(match s.mcp {
        Mcp::Unknown => row("MCP in Claude", "unknown".into(), dim),
        Mcp::Registered => row("MCP in Claude", "registered".into(), ok),
        Mcp::NotRegistered => row("MCP in Claude", "not registered".into(), bad),
        Mcp::NoClaude => row("MCP in Claude", "claude not found".into(), dim),
    });
    lines.push(match &s.tickets_dir {
        Some(d) => row("tickets folder", d.clone(), Style::default()),
        None => row("tickets folder", "no config yet".into(), dim),
    });
    f.render_widget(
        Paragraph::new(lines).block(Block::default().borders(Borders::ALL).title(" status ")),
        area,
    );
}

fn draw_log(f: &mut Frame, app: &App, area: Rect) {
    let inner_h = area.height.saturating_sub(2) as usize;
    let inner_w = area.width.saturating_sub(2) as usize;
    app.log_h.set(inner_h);
    let lines: Vec<Line> = app
        .log
        .window(inner_h)
        .map(|l| Line::from(ellipsize(l, inner_w)))
        .collect();
    let mut title = String::from(" log ");
    if let Some(b) = &app.busy {
        title = format!(" running: {b} {} ", SPINNER[app.tick_n % SPINNER.len()]);
    }
    if app.log.scrolled() > 0 {
        title.push_str(&format!("(scrolled up {} lines) ", app.log.scrolled()));
    }
    f.render_widget(
        Paragraph::new(lines).block(Block::default().borders(Borders::ALL).title(title)),
        area,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::status::Status;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    fn app() -> App {
        let dir = std::env::temp_dir().join("millhouse-go-test-nonexistent");
        let mut a = App::new(dir.clone(), dir);
        a.status = Status {
            server_up: Some(false),
            ..Status::default()
        };
        a
    }

    fn render(a: &App, w: u16, h: u16) -> ratatui::buffer::Buffer {
        let mut t = Terminal::new(TestBackend::new(w, h)).unwrap();
        t.draw(|f| draw(f, a)).unwrap();
        t.backend().buffer().clone()
    }

    fn row_text(b: &ratatui::buffer::Buffer, y: u16) -> String {
        (0..b.area.width).map(|x| b[(x, y)].symbol()).collect()
    }

    /// Column (in characters, not bytes) where `needle` starts.
    fn col(row: &str, needle: &str) -> u16 {
        let byte = row.find(needle).unwrap();
        row[..byte].chars().count() as u16
    }

    /// The menu column only (the description title repeats the selected label).
    fn left(b: &ratatui::buffer::Buffer, y: u16) -> String {
        row_text(b, y).chars().take(36).collect()
    }

    fn all_text(b: &ratatui::buffer::Buffer) -> String {
        (0..b.area.height)
            .map(|y| row_text(b, y))
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn every_label_and_group_appears() {
        let a = app();
        let text = all_text(&render(&a, 110, 44));
        for x in &a.actions {
            assert!(text.contains(x.label), "missing {}", x.label);
            assert!(text.contains(x.group), "missing group {}", x.group);
        }
    }

    #[test]
    fn the_selected_item_is_highlighted_and_only_it() {
        let mut a = app();
        a.selected = 3;
        let b = render(&a, 110, 44);
        let label = a.actions[3].label;
        let y = (0..b.area.height)
            .find(|y| left(&b, *y).contains(label))
            .unwrap();
        let x = col(&left(&b, y), label);
        assert!(b[(x, y)].modifier.contains(Modifier::REVERSED));
        let other = a.actions[4].label;
        let y2 = (0..b.area.height)
            .find(|y| left(&b, *y).contains(other))
            .unwrap();
        let x2 = col(&left(&b, y2), other);
        assert!(!b[(x2, y2)].modifier.contains(Modifier::REVERSED));
    }

    #[test]
    fn status_block_shows_the_injected_status() {
        let mut a = app();
        let text = all_text(&render(&a, 110, 44));
        assert!(text.contains("server: down"), "{text}");
        assert!(text.contains("MCP in Claude: unknown"));
        a.status = Status {
            server_up: Some(true),
            port: 9000,
            token: true,
            mcp: Mcp::NoClaude,
            tickets_dir: Some("/tickets".into()),
            ..Status::default()
        };
        let text = all_text(&render(&a, 110, 44));
        assert!(text.contains("server: up (port 9000)"));
        assert!(text.contains("claude not found"));
        assert!(text.contains("/tickets"));
        // The only place the token could show up is a child's output: it is
        // hidden before it reaches the log.
        let tx = a.tx.clone();
        a.server
            .start(
                &tx,
                &[
                    "sh".to_string(),
                    "-c".into(),
                    "echo 'board: http://x/#token=SECRET123'".into(),
                ],
                std::path::Path::new("."),
            )
            .unwrap();
        let end = std::time::Instant::now() + std::time::Duration::from_secs(3);
        loop {
            a.pump();
            let text = all_text(&render(&a, 110, 44));
            if text.contains("board:") {
                assert!(text.contains("#token=<hidden>"), "{text}");
                assert!(!text.contains("SECRET123"), "{text}");
                break;
            }
            assert!(std::time::Instant::now() < end, "no board line");
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }

    #[test]
    fn log_lines_are_ellipsized_and_the_tail_is_shown() {
        let mut a = app();
        a.log.push("x".repeat(500));
        a.log.push("last line".into());
        let b = render(&a, 80, 30);
        let text = all_text(&b);
        assert!(text.contains('…'));
        assert!(text.contains("last line"));
        assert_eq!(ellipsize("abcdef", 4), "abc…");
        assert_eq!(ellipsize("abc", 4), "abc");
    }

    #[test]
    fn popups_draw() {
        let mut a = app();
        a.mode = Mode::Input("/x".into());
        assert!(all_text(&render(&a, 100, 40)).contains("> /x_"));
        a.mode = Mode::Confirm(a.actions.iter().position(|x| x.label == "Clean").unwrap());
        assert!(all_text(&render(&a, 100, 40)).contains("Remove build output? y/n"));
    }

    #[test]
    fn a_tiny_terminal_does_not_panic() {
        let a = app();
        render(&a, 20, 6);
        render(&a, 1, 1);
    }
}
