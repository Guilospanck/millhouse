//! The MCP panel: a box over the screen with one block per computer.

use super::{Hit, HitMap};
use crate::tui::actions::clean;
use crate::tui::mcp_panel::{
    Block as PanelBlock, BlockState, Confirm, McpPanel, key_applies, local_hms,
};
use crate::tui::theme;
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Clear, Paragraph};
use serde_json::Value;

/// Calls listed under "recent calls".
const CALLS_SHOWN: usize = 5;
const DOT: &str = "●";

/// A piece of a line: text, its style, and the key a click on it presses.
struct Seg {
    text: String,
    style: Style,
    key: Option<char>,
}

fn seg(text: impl Into<String>, style: Style) -> Seg {
    Seg {
        text: text.into(),
        style,
        key: None,
    }
}

fn key(label: &str, c: char) -> Seg {
    Seg {
        text: label.to_string(),
        style: theme::bold(theme::BRIGHT),
        key: Some(c),
    }
}

fn dot(color: u32) -> Seg {
    seg(DOT, theme::fg(color))
}

/// One line of the box: what is at the left, what is at the right (the state and the keys).
struct PLine {
    left: Vec<Seg>,
    right: Vec<Seg>,
    block: usize,
}

fn width(v: &[Seg]) -> usize {
    v.iter().map(|s| s.text.chars().count()).sum()
}

fn pl(block: usize, left: Vec<Seg>, right: Vec<Seg>) -> PLine {
    PLine { left, right, block }
}

/// A text from a computer: no control characters, and short enough to be a line.
fn shown(v: &Value) -> String {
    v.as_str().map(clean).unwrap_or_default()
}

fn keys_right(labels: &[(&str, char)]) -> Vec<Seg> {
    let mut v = vec![];
    for (i, (l, c)) in labels.iter().enumerate() {
        if i > 0 {
            v.push(seg("  ", theme::text()));
        }
        v.push(key(l, *c));
    }
    v
}

fn lines_of(i: usize, b: &PanelBlock, board: bool, confirm: Option<Confirm>) -> Vec<PLine> {
    let mut out = vec![];
    let mut head = vec![seg(clean(&b.name), theme::bold(theme::BRIGHT))];
    if b.busy {
        head.push(seg("  ...", theme::faint()));
    }
    let ssh = b
        .ssh
        .as_ref()
        .map(|s| vec![seg(format!("ssh {}", clean(s)), theme::faint())])
        .unwrap_or_default();
    out.push(pl(i, head, ssh));
    let label = |s: &str| seg(format!("  {s:<10} "), theme::faint());
    match &b.state {
        BlockState::Loading => out.push(pl(i, vec![seg("  loading...", theme::faint())], vec![])),
        BlockState::NoServer => out.push(pl(
            i,
            vec![seg("  no millhouse server", theme::faint())],
            vec![],
        )),
        BlockState::Error(e) => out.push(pl(
            i,
            vec![
                seg("  ", theme::text()),
                dot(theme::AMBER),
                seg(format!(" {}", clean(e)), theme::fg(theme::AMBER)),
            ],
            vec![],
        )),
        BlockState::Status(v) => status_lines(i, v, &label, board, &b.calls, &mut out),
    }
    if let Some(c) = confirm {
        let q = match c {
            Confirm::Remove(_) => "remove the claude registration?",
            Confirm::OshStop(_) => "stop osh's MCP server? running sandboxes need it.",
        };
        out.push(pl(
            i,
            vec![seg(format!("  {q}"), theme::fg(theme::AMBER))],
            // at the right: a narrow panel cuts the question, never the answers' keys
            vec![seg("y yes  n no", theme::bold(theme::BRIGHT))],
        ));
    }
    out
}

fn status_lines(
    i: usize,
    v: &Value,
    label: &dyn Fn(&str) -> Seg,
    board: bool,
    calls: &[Value],
    out: &mut Vec<PLine>,
) {
    let s = &v["server"];
    let running = s["running"].as_bool().unwrap_or(false);
    let url = match shown(&s["url"]) {
        u if u.is_empty() => match s["port"].as_u64() {
            Some(n) => format!("port {n}"),
            None => "port ?".to_string(),
        },
        u => u,
    };
    let (left, right) = if running {
        (
            vec![label("millhouse"), seg(url, theme::text())],
            vec![dot(theme::DONE), seg(" serving", theme::text())],
        )
    } else {
        (
            vec![
                label("millhouse"),
                dot(theme::FAILED),
                seg(" not running", theme::text()),
            ],
            keys_right(&[("S start", 'S')]),
        )
    };
    out.push(pl(i, left, right));

    // claude
    let c = &v["claude"];
    let registered = c["registered"].as_bool().unwrap_or(false);
    let points_here = c["points_here"].as_bool().unwrap_or(false);
    let helper_ok = c["helper_ok"].as_bool().unwrap_or(true);
    let err = shown(&c["error"]);
    let mut left = vec![label("claude")];
    let fix = !err.is_empty() || (registered && (!points_here || !helper_ok));
    if !err.is_empty() {
        left.push(dot(theme::AMBER));
        left.push(seg(format!(" {err}"), theme::fg(theme::AMBER)));
    } else if !registered {
        left.push(dot(theme::FAILED));
        left.push(seg(" not registered", theme::text()));
    } else if !points_here {
        left.push(dot(theme::AMBER));
        left.push(seg(
            " registered, points elsewhere",
            theme::fg(theme::AMBER),
        ));
    } else if !helper_ok {
        left.push(dot(theme::AMBER));
        left.push(seg(" helper not found", theme::fg(theme::AMBER)));
    } else {
        left.push(dot(theme::DONE));
        left.push(seg(" registered", theme::text()));
        if let Some(sc) = c["scope"].as_str().map(clean).filter(|s| !s.is_empty()) {
            left.push(seg(format!(" ({sc})"), theme::faint()));
        }
    }
    let r = if fix { "r re-register" } else { "r register" };
    let mut keys = vec![(r, 'r')];
    if key_applies(v, 'x') {
        keys.push(("x remove", 'x'));
    }
    out.push(pl(i, left, keys_right(&keys)));

    if board {
        out.push(pl(i, vec![seg("    recent calls", theme::faint())], vec![]));
        if calls.is_empty() {
            out.push(pl(i, vec![seg("      none yet", theme::faint())], vec![]));
        }
        for c in calls.iter().take(CALLS_SHOWN) {
            out.push(pl(i, call_line(c), vec![]));
        }
    }

    // osh
    let o = &v["osh"];
    let oerr = shown(&o["error"]);
    let on = o["on"].as_bool().unwrap_or(false);
    let mut left = vec![label("osh")];
    let mut right = vec![];
    if !oerr.is_empty() {
        left.push(dot(theme::AMBER));
        left.push(seg(format!(" {oerr}"), theme::fg(theme::AMBER)));
    } else if on {
        left.push(seg(shown(&o["listen"]), theme::text()));
        right.push(dot(theme::DONE));
        right.push(seg(
            match o["clients"].as_u64() {
                Some(1) => " on · 1 client".to_string(),
                Some(n) => format!(" on · {n} clients"),
                None => " on".to_string(),
            },
            theme::text(),
        ));
    } else {
        left.push(seg("off", theme::text()));
        right.push(dot(theme::FAILED));
        right.push(seg(" off", theme::text()));
    }
    out.push(pl(i, left, right));
    let key = if key_applies(v, 's') {
        ("s start", 's')
    } else {
        ("o stop (asks)", 'o')
    };
    out.push(pl(i, vec![], keys_right(&[key])));
}

fn call_line(c: &Value) -> Vec<Seg> {
    let at = c["at"].as_str().map(local_hms).unwrap_or_default();
    let tool = shown(&c["tool"]);
    let ticket = shown(&c["ticket"]);
    let ok = c["ok"].as_bool().unwrap_or(false);
    let mut v = vec![
        seg(format!("      {at}  "), theme::faint()),
        seg(format!("{tool:<16}"), theme::text()),
        seg(format!(" {ticket:<8} "), theme::text()),
    ];
    if ok {
        v.push(seg("ok", theme::fg(theme::DONE)));
    } else {
        let e = shown(&c["error"]);
        v.push(seg(
            if e.is_empty() { "failed".into() } else { e },
            theme::fg(theme::AMBER),
        ));
    }
    v
}

fn spans(v: &[Seg], max: usize) -> Vec<Span<'static>> {
    let mut left = max;
    let mut out = vec![];
    for s in v {
        if left == 0 {
            break;
        }
        let n = s.text.chars().count();
        if n <= left {
            out.push(Span::styled(s.text.clone(), s.style));
            left -= n;
        } else {
            let mut t: String = s.text.chars().take(left.saturating_sub(1)).collect();
            t.push('…');
            out.push(Span::styled(t, s.style));
            left = 0;
        }
    }
    out
}

/// Draw the panel filling `area` and return what can be clicked.
pub fn draw(f: &mut Frame, area: Rect, p: &McpPanel) -> HitMap {
    let mut hits = HitMap::default();
    let r = area;
    f.render_widget(Clear, r);
    let mut block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(theme::fg(theme::FRAME_FOCUS))
        .style(theme::text().bg(theme::paint(theme::BG)))
        .title_top(Line::styled(" mcp ", theme::bold(theme::BRIGHT)));
    if r.width >= 12 {
        block = block.title_top(Line::styled(" esc ", theme::bold(theme::BRIGHT)).right_aligned());
    }
    let inner = block.inner(r);
    f.render_widget(block, r);
    if inner.width == 0 || inner.height == 0 {
        return hits;
    }

    let mut lines: Vec<PLine> = vec![];
    for (i, b) in p.blocks.iter().enumerate() {
        let confirm = p.confirm.filter(|c| match c {
            Confirm::Remove(n) | Confirm::OshStop(n) => *n == i,
        });
        lines.extend(lines_of(i, b, b.name == p.board, confirm));
    }
    // Scroll so that the selected block is on screen (its top when it is taller).
    let first = lines.iter().position(|l| l.block == p.sel).unwrap_or(0);
    let last = lines
        .iter()
        .rposition(|l| l.block == p.sel)
        .map_or(0, |n| n + 1);
    let room = inner.height as usize;
    let skip = last.saturating_sub(room).min(first);

    for (n, l) in lines.iter().skip(skip).take(room).enumerate() {
        let row = Rect::new(inner.x, inner.y + n as u16, inner.width, 1);
        let rw = width(&l.right);
        let w = inner.width as usize;
        let lmax = if rw > 0 { w.saturating_sub(rw + 1) } else { w };
        let mut sp = spans(&l.left, lmax);
        let used: usize = sp.iter().map(|s| s.content.chars().count()).sum();
        let pad = w.saturating_sub(used + rw.min(w));
        sp.push(Span::raw(" ".repeat(pad)));
        let rstart = used + pad;
        sp.extend(spans(&l.right, w));
        let style = if l.block == p.sel {
            Style::default().bg(theme::paint(theme::SELECTION))
        } else {
            Style::default()
        };
        f.render_widget(Paragraph::new(Line::from(sp)).style(style), row);
        hits.push(row, Hit::McpBlock(l.block));
        let mut x = rstart;
        for s in &l.right {
            let n = s.text.chars().count();
            if let Some(c) = s.key
                && x < w
            {
                let cw = n.min(w - x) as u16;
                hits.push(
                    Rect::new(inner.x + x as u16, row.y, cw, 1),
                    Hit::McpKey(l.block, c),
                );
            }
            x += n;
        }
    }
    hits
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_call_is_amber_not_red() {
        let v = call_line(&serde_json::json!({"tool":"t","ok":false,"error":"boom"}));
        let last = v.last().unwrap();
        assert_eq!(last.text, "boom");
        assert_eq!(last.style, theme::fg(theme::AMBER));
        assert_ne!(theme::AMBER, theme::FAILED);
    }

    #[test]
    fn a_narrow_panel_keeps_the_answers_of_a_question() {
        use crate::computers::Computer;
        use ratatui::{Terminal, backend::TestBackend};
        let mut p = McpPanel::new(&[Computer::this_mac()], crate::computers::this_computer());
        p.confirm = Some(Confirm::OshStop(0));
        let mut term = Terminal::new(TestBackend::new(44, 12)).unwrap();
        term.draw(|f| {
            draw(f, f.area(), &p);
        })
        .unwrap();
        let b = term.backend().buffer().clone();
        let text: String = (0..12)
            .flat_map(|y| (0..44).map(move |x| (x, y)))
            .map(|(x, y)| b[(x, y)].symbol().to_string())
            .collect();
        assert!(text.contains("y yes  n no"), "{text}");
    }

    #[test]
    fn only_the_keys_that_can_act_are_offered() {
        let status = |registered: bool, osh_on: bool, running: bool| {
            serde_json::json!({"server": {"running": running, "port": 1},
                "claude": {"registered": registered, "points_here": true},
                "osh": {"on": osh_on, "listen": "x"}})
        };
        let keys = |v: &Value| {
            let mut out = vec![];
            status_lines(
                0,
                v,
                &|s| seg(s.to_string(), theme::faint()),
                false,
                &[],
                &mut out,
            );
            out.iter()
                .flat_map(|l| l.right.iter().filter_map(|s| s.key))
                .collect::<String>()
        };
        assert_eq!(keys(&status(false, false, false)), "Srs");
        assert_eq!(keys(&status(true, true, true)), "rxo");
    }
}
