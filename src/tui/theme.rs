//! Look 5: the colours and glyphs of the terminal app, and the stable project tile colour.
//!
//! Colours are 24-bit hex values. [`paint`] turns one into a terminal colour: true colour
//! when `COLORTERM` says `truecolor` or `24bit`, else the nearest of the 256-colour palette.

use ratatui::style::{Color, Modifier, Style};
use std::sync::OnceLock;

pub const BG: u32 = 0x161616;
pub const FRAME: u32 = 0x393939;
pub const FRAME_FOCUS: u32 = 0xc6c6c6;
pub const TEXT: u32 = 0xa8a8a8;
pub const BRIGHT: u32 = 0xf2f4f8;
pub const FAINT: u32 = 0x5c5c5c;
pub const SELECTION: u32 = 0x262626;

pub const NEEDS_YOU: u32 = 0xff9e64;
/// Your own messages to the agent.
pub const YOU: u32 = 0x7aa2f7;
/// The shaded row behind the owner's messages in the transcript.
pub const SHADE: u32 = 0x1d2433;
/// Inline code and fenced code in the transcript.
pub const CODE: u32 = 0xe0af68;
pub const WORKING: u32 = 0x7dcfff;
pub const IN_REVIEW: u32 = 0xbb9af7;
pub const DONE: u32 = 0x9ece6a;
pub const FAILED: u32 = 0xf7768e;
/// Meters from 80% used (the same orange as "needs you", which the spec calls amber).
pub const AMBER: u32 = NEEDS_YOU;

pub const TILES: [u32; 4] = [0x7aa2f7, 0xff9e64, 0x9ece6a, 0xbb9af7];

pub const SPINNER: [char; 10] = ['⠋', '⠙', '⠹', '⠸', '⠼', '⠴', '⠦', '⠧', '⠇', '⠏'];
pub const SPARK: [char; 8] = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];

pub fn spinner(tick: usize) -> char {
    SPINNER[tick % SPINNER.len()]
}

/// Whether `COLORTERM` names true colour.
pub fn detect_truecolor(colorterm: Option<&str>) -> bool {
    matches!(colorterm, Some("truecolor") | Some("24bit"))
}

fn truecolor() -> bool {
    static T: OnceLock<bool> = OnceLock::new();
    *T.get_or_init(|| detect_truecolor(std::env::var("COLORTERM").ok().as_deref()))
}

/// The colour for `hex` on this terminal.
pub fn paint(hex: u32) -> Color {
    to_color(hex, truecolor())
}

pub fn to_color(hex: u32, truecolor: bool) -> Color {
    let (r, g, b) = ((hex >> 16) as u8, (hex >> 8) as u8, hex as u8);
    if truecolor {
        Color::Rgb(r, g, b)
    } else {
        Color::Indexed(nearest_256(r, g, b))
    }
}

/// The nearest index of the 256-colour palette (colour cube 16..=231, grey ramp 232..=255).
pub fn nearest_256(r: u8, g: u8, b: u8) -> u8 {
    const LEVELS: [i32; 6] = [0, 95, 135, 175, 215, 255];
    let near = |v: u8| {
        (0..6)
            .min_by_key(|&i| (LEVELS[i] - v as i32).abs())
            .unwrap_or(0)
    };
    let (ri, gi, bi) = (near(r), near(g), near(b));
    let dist = |c: (i32, i32, i32)| {
        (c.0 - r as i32).pow(2) + (c.1 - g as i32).pow(2) + (c.2 - b as i32).pow(2)
    };
    let cube = dist((LEVELS[ri], LEVELS[gi], LEVELS[bi]));
    let avg = (r as i32 + g as i32 + b as i32) / 3;
    let gi2 = (0..24)
        .min_by_key(|&i| (8 + 10 * i - avg).abs())
        .unwrap_or(0);
    let gv = 8 + 10 * gi2;
    if dist((gv, gv, gv)) < cube {
        232 + gi2 as u8
    } else {
        16 + (36 * ri + 6 * gi + bi) as u8
    }
}

/// A tile colour fixed by the project's name (FNV-1a hash into the palette).
pub fn tile_color(project: &str) -> Color {
    let mut h: u32 = 0x811c9dc5;
    for b in project.bytes() {
        h ^= b as u32;
        h = h.wrapping_mul(0x01000193);
    }
    paint(TILES[(h as usize) % TILES.len()])
}

/// The colour of a context, fixed by its name (not `tile_color`: orange means "needs you"):
/// personal blue, work green; any other name is plain bright.
pub const CONTEXT_PERSONAL: u32 = 0x7aa2f7;
pub const CONTEXT_WORK: u32 = 0x9ece6a;

pub fn context_hex(name: &str) -> u32 {
    match name {
        "personal" => CONTEXT_PERSONAL,
        "work" => CONTEXT_WORK,
        _ => BRIGHT,
    }
}

pub fn context_color(name: &str) -> Color {
    paint(context_hex(name))
}

/// A context's name: bold, in its colour.
pub fn context_style(name: &str) -> Style {
    bold(context_hex(name))
}

/// Foreground `hex`; the background comes from what is drawn under it.
pub fn fg(hex: u32) -> Style {
    Style::default().fg(paint(hex))
}

pub fn bold(hex: u32) -> Style {
    fg(hex).add_modifier(Modifier::BOLD)
}

pub fn text() -> Style {
    fg(TEXT)
}
pub fn faint() -> Style {
    fg(FAINT)
}
pub fn bright() -> Style {
    fg(BRIGHT)
}

/// Selected row: the selection background.
pub fn selected(hex: u32) -> Style {
    Style::default().fg(paint(hex)).bg(paint(SELECTION))
}

/// "$1.31".
pub fn usd(v: f64) -> String {
    format!("${v:.2}")
}

/// A budget as typed: "$5" for whole dollars, else two decimals.
pub fn usd_short(v: f64) -> String {
    if v.fract() == 0.0 {
        format!("${v:.0}")
    } else {
        usd(v)
    }
}

/// `s` cut to at most `n` characters.
pub fn truncate(s: &str, n: usize) -> String {
    ellipsize(s, n)
}

/// `line` as it is when it fits `w` columns; else its end is replaced by a `…`, so the cut
/// shows (the pieces keep their styles).
pub fn fit_line(line: ratatui::text::Line<'static>, w: usize) -> ratatui::text::Line<'static> {
    use ratatui::text::{Line, Span};
    let total: usize = line.spans.iter().map(|s| s.content.chars().count()).sum();
    if total <= w || w == 0 {
        return line;
    }
    let mut left = w - 1;
    let mut spans: Vec<Span<'static>> = vec![];
    let mut last = ratatui::style::Style::default();
    for sp in line.spans {
        if left == 0 {
            break;
        }
        let n = sp.content.chars().count();
        last = sp.style;
        if n <= left {
            left -= n;
            spans.push(sp);
        } else {
            let t: String = sp.content.chars().take(left).collect();
            spans.push(Span::styled(t, sp.style));
            left = 0;
        }
    }
    spans.push(Span::styled("…", last));
    Line { spans, ..line }
}

/// `s` as it is when it fits `n` characters; else cut to `n - 1` characters and a `…`, so
/// the cut shows.
pub fn ellipsize(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        return s.to_string();
    }
    let keep = n.saturating_sub(1);
    let mut t: String = s.chars().take(keep).collect();
    if n > 0 {
        t.push('…');
    }
    t
}

/// `s` broken at spaces into lines of at most `width` characters; a word longer than
/// `width` is broken into pieces, so no character is ever dropped.
pub fn wrap(s: &str, width: usize) -> Vec<String> {
    let width = width.max(1);
    let mut out = vec![];
    for para in s.lines() {
        let mut cur = String::new();
        for word in para.split_whitespace() {
            let mut rest: Vec<char> = word.chars().collect();
            while rest.len() > width {
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
                out.push(rest.drain(..width).collect());
            }
            let word: String = rest.into_iter().collect();
            if !cur.is_empty() && cur.chars().count() + 1 + word.chars().count() > width {
                out.push(std::mem::take(&mut cur));
            }
            if !cur.is_empty() {
                cur.push(' ');
            }
            cur.push_str(&word);
        }
        if !cur.is_empty() {
            out.push(cur);
        }
    }
    out
}

/// "now", "12m ago", "3h ago", "2d ago".
pub fn age(secs: i64) -> String {
    match secs.max(0) {
        0..=59 => "now".into(),
        s @ 60..=3599 => format!("{}m ago", s / 60),
        s @ 3600..=86399 => format!("{}h ago", s / 3600),
        s => format!("{}d ago", s / 86400),
    }
}

/// The colour of a used share (0 to 1): amber from 80%, red from 95%.
pub fn meter_color(used: f64) -> u32 {
    if used >= 0.95 {
        FAILED
    } else if used >= 0.8 {
        AMBER
    } else {
        WORKING
    }
}

/// `width` meter cells for a used share: (filled, empty) counts.
pub fn meter_cells(used: f64, width: usize) -> (usize, usize) {
    let filled = ((used.clamp(0.0, 1.0) * width as f64).round() as usize).min(width);
    (filled, width - filled)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colorterm_decides_true_colour() {
        assert!(detect_truecolor(Some("truecolor")));
        assert!(detect_truecolor(Some("24bit")));
        assert!(!detect_truecolor(Some("yes")));
        assert!(!detect_truecolor(None));
    }

    #[test]
    fn nearest_256_maps_known_colours() {
        assert_eq!(to_color(0x7dcfff, true), Color::Rgb(0x7d, 0xcf, 0xff));
        // pure black/white and greys use the grey ramp or cube ends
        assert_eq!(nearest_256(255, 255, 255), 231);
        assert_eq!(nearest_256(0, 0, 0), 16);
        let g = nearest_256(0x5c, 0x5c, 0x5c);
        assert!((232..=255).contains(&g) || g == 59);
        // a blue tile maps into the cube
        let b = nearest_256(0x7a, 0xa2, 0xf7);
        assert!((16..=231).contains(&b));
    }

    #[test]
    fn text_helpers() {
        assert_eq!(wrap("aa bb cc", 5), ["aa bb", "cc"]);
        assert_eq!(wrap("ab cdefgh i", 3), ["ab", "cde", "fgh", "i"]);
        assert_eq!(age(700), "11m ago");
        assert_eq!(usd_short(5.0), "$5");
        assert_eq!(meter_cells(0.8, 5), (4, 1));
        assert_eq!(meter_color(0.8), AMBER);
        assert_eq!(meter_color(0.95), FAILED);
        assert_eq!(meter_color(0.79), WORKING);
    }

    #[test]
    fn contexts_have_their_own_fixed_colours() {
        assert_eq!(context_hex("personal"), 0x7aa2f7);
        assert_eq!(context_hex("work"), 0x9ece6a);
        assert_eq!(context_color("work"), paint(0x9ece6a));
        assert_ne!(context_hex("personal"), NEEDS_YOU);
        assert_ne!(context_hex("work"), NEEDS_YOU);
    }

    #[test]
    fn tile_color_is_stable_and_from_the_palette() {
        assert_eq!(tile_color("millhouse"), tile_color("millhouse"));
        let allowed: Vec<Color> = TILES.iter().map(|h| paint(*h)).collect();
        for n in ["a", "b", "millhouse", "web"] {
            assert!(allowed.contains(&tile_color(n)));
        }
    }
}
