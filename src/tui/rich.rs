//! Text that carries a hint as lines: backticks mark a command (shown bright), a line in
//! parentheses after one says what it is for (faint), and a `start it:` line is a label
//! (faint). The web page shows the same text the same way (`web/src/lib/rich.ts`).

use crate::tui::theme;
use ratatui::style::Style;
use ratatui::text::{Line, Span};

/// Every line of `lines` fitted to `w` columns (see `reflow`).
pub fn reflow_all(lines: Vec<Line<'static>>, w: usize) -> Vec<Line<'static>> {
    lines.into_iter().flat_map(|l| reflow(l, w)).collect()
}

/// `line` broken into rows of at most `w` columns at spaces, keeping each piece's style; a
/// word wider than a row is cut into pieces, so no character is lost. Later rows start with
/// the indent the line begins with. A line that fits is returned as it is.
pub fn reflow(line: Line<'static>, w: usize) -> Vec<Line<'static>> {
    let w = w.max(1);
    let width: usize = line.spans.iter().map(|s| s.content.chars().count()).sum();
    if width <= w {
        return vec![line];
    }
    let first: String = line
        .spans
        .iter()
        .flat_map(|s| s.content.chars())
        .take_while(|c| *c == ' ')
        .collect();
    let indent = first.chars().count().min(w / 2);
    // pieces of one style: a run of spaces or a run of other characters
    let mut toks: Vec<(String, ratatui::style::Style)> = vec![];
    for sp in &line.spans {
        let mut cur = String::new();
        let mut ws = None;
        for c in sp.content.chars() {
            let is = c == ' ';
            if ws.is_some_and(|x| x != is) {
                toks.push((std::mem::take(&mut cur), sp.style));
            }
            ws = Some(is);
            cur.push(c);
        }
        if !cur.is_empty() {
            toks.push((cur, sp.style));
        }
    }
    let mut rows: Vec<Vec<Span<'static>>> = vec![vec![]];
    let mut used = 0usize;
    let pad = " ".repeat(indent);
    for (text, style) in toks {
        let mut text = text;
        let n = text.chars().count();
        let space = text.starts_with(' ');
        if used + n <= w {
            used += n;
            rows.last_mut().unwrap().push(Span::styled(text, style));
            continue;
        }
        if space {
            // spaces at the end of a row are dropped
            continue;
        }
        if used > indent && n <= w - indent.min(w - 1) {
            rows.push(if pad.is_empty() {
                vec![]
            } else {
                vec![Span::raw(pad.clone())]
            });
            used = indent;
        }
        // a word wider than the room is cut into pieces
        loop {
            let room = w.saturating_sub(used).max(1);
            if text.chars().count() <= room {
                used += text.chars().count();
                rows.last_mut().unwrap().push(Span::styled(text, style));
                break;
            }
            let head: String = text.chars().take(room).collect();
            text = text.chars().skip(room).collect();
            rows.last_mut().unwrap().push(Span::styled(head, style));
            rows.push(if pad.is_empty() {
                vec![]
            } else {
                vec![Span::raw(pad.clone())]
            });
            used = indent;
        }
    }
    rows.into_iter().map(Line::from).collect()
}

/// `text` as one line, for a row that must stay one line: a runtime hint becomes
/// `Docker is not running · start: colima start` (the first way; the whole hint shows in the
/// box), any other line break becomes a space and backticks go.
pub fn one_line(text: &str) -> String {
    if let Some((head, hint)) = text.split_once("\nstart it:\n") {
        let cmd = hint.split('`').nth(1).unwrap_or("");
        let rt = if head.to_lowercase().contains("podman") {
            "Podman"
        } else {
            "Docker"
        };
        if !cmd.is_empty() {
            return format!("{rt} is not running · start: {cmd}");
        }
    }
    text.lines()
        .map(str::trim)
        .collect::<Vec<_>>()
        .join(" ")
        .replace('`', "")
}

/// The spans of one line of text: `base` for the words, bright for what is between backticks
/// (the backticks themselves are not shown), faint for a `(label)` after a command and for
/// a `start it:` line.
pub fn spans(line: &str, base: Style) -> Vec<Span<'static>> {
    if line.trim_end() == "start it:" {
        return vec![Span::styled(line.to_string(), theme::faint())];
    }
    let mut out = vec![];
    let mut after_code = false;
    for (i, part) in line.split('`').enumerate() {
        if part.is_empty() {
            continue;
        }
        if i % 2 == 1 {
            out.push(Span::styled(part.to_string(), theme::bold(theme::BRIGHT)));
            after_code = true;
        } else {
            let style = if after_code && part.trim_start().starts_with('(') {
                theme::faint()
            } else {
                base
            };
            out.push(Span::styled(part.to_string(), style));
        }
    }
    out
}

/// `text` as rows of at most `w` columns: its own line breaks kept, commands highlighted,
/// long lines broken at spaces (a command is never cut unless wider than a row).
pub fn lines(text: &str, w: usize, base: Style) -> Vec<Line<'static>> {
    text.lines()
        .flat_map(|l| reflow(Line::from(spans(l, base)), w))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const HINT: &str = "Cannot connect to the Docker daemon. Is the docker daemon running?\nstart it:\n`colima start` (Colima)\n`open -a Docker` (Docker Desktop)";

    #[test]
    fn a_hint_shows_commands_bright_and_labels_faint() {
        let rows = lines(HINT, 80, Style::default());
        assert_eq!(rows.len(), 4, "{rows:?}");
        let text = |l: &Line| {
            l.spans
                .iter()
                .map(|s| s.content.to_string())
                .collect::<String>()
        };
        assert_eq!(text(&rows[2]), "colima start (Colima)");
        assert_eq!(rows[2].spans[0].style, theme::bold(theme::BRIGHT));
        assert_eq!(rows[2].spans[1].style, theme::faint());
        assert_eq!(rows[1].spans[0].style, theme::faint());
    }

    #[test]
    fn a_hint_wraps_at_narrow_widths_and_loses_nothing() {
        let rows = lines(HINT, 20, Style::default());
        let all: String = rows
            .iter()
            .flat_map(|l| l.spans.iter().map(|s| s.content.to_string()))
            .collect();
        assert!(
            all.contains("Desktop)") && all.contains("running?"),
            "{all}"
        );
        assert!(rows.iter().all(|l| {
            l.spans
                .iter()
                .map(|s| s.content.chars().count())
                .sum::<usize>()
                <= 20
        }));
    }

    #[test]
    fn one_line_is_short_for_a_row() {
        assert_eq!(
            one_line(HINT),
            "Docker is not running · start: colima start"
        );
        assert_eq!(one_line("a\nb `c`"), "a b c");
    }
}
