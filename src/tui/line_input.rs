//! The one-line text input every text field of the terminal app shares: the text and a
//! cursor inside it, with the usual editing keys. No drawing beyond the text a field shows.
//!
//! The cursor is a character index (never a byte), so multi-byte text is safe; the columns
//! the text takes on screen are counted with `unicode-width`.

use super::input::typable;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use std::ops::Deref;
use unicode_width::UnicodeWidthChar;

/// The glyph a focused field shows at the cursor.
pub const CURSOR: &str = "▏";

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LineInput {
    text: String,
    /// Where the cursor is, in characters from the start (never past the end).
    cur: usize,
}

impl Deref for LineInput {
    type Target = str;
    fn deref(&self) -> &str {
        &self.text
    }
}

impl From<&str> for LineInput {
    fn from(s: &str) -> LineInput {
        LineInput::from(s.to_string())
    }
}

impl From<String> for LineInput {
    fn from(text: String) -> LineInput {
        let cur = text.chars().count();
        LineInput { text, cur }
    }
}

impl PartialEq<str> for LineInput {
    fn eq(&self, o: &str) -> bool {
        self.text == o
    }
}

impl PartialEq<&str> for LineInput {
    fn eq(&self, o: &&str) -> bool {
        self.text == *o
    }
}

impl PartialEq<String> for LineInput {
    fn eq(&self, o: &String) -> bool {
        &self.text == o
    }
}

impl std::fmt::Display for LineInput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.text)
    }
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// The columns `c` takes on screen.
fn cols(c: char) -> usize {
    c.width().unwrap_or(0)
}

impl LineInput {
    pub fn new() -> LineInput {
        LineInput::default()
    }

    pub fn as_str(&self) -> &str {
        &self.text
    }

    /// The cursor, in characters from the start.
    pub fn cursor(&self) -> usize {
        self.cur
    }

    /// The text replaced by `s`, the cursor at its end.
    pub fn set(&mut self, s: &str) {
        *self = LineInput::from(s);
    }

    pub fn clear(&mut self) {
        self.text.clear();
        self.cur = 0;
    }

    /// The text, taken out: the input is left empty.
    pub fn take(&mut self) -> String {
        self.cur = 0;
        std::mem::take(&mut self.text)
    }

    fn len(&self) -> usize {
        self.text.chars().count()
    }

    fn byte(&self, at: usize) -> usize {
        self.text
            .char_indices()
            .nth(at)
            .map_or(self.text.len(), |(i, _)| i)
    }

    /// `c` typed at the cursor (an untypable character is ignored).
    pub fn insert(&mut self, c: char) {
        if c.is_control() || !typable(c) {
            return;
        }
        let b = self.byte(self.cur);
        self.text.insert(b, c);
        self.cur += 1;
    }

    /// Pasted text goes in at the cursor, as keys would: a newline or a tab is a space,
    /// other control characters and the untypable ones are dropped.
    pub fn insert_str(&mut self, s: &str) {
        for c in s.chars() {
            self.insert(if matches!(c, '\n' | '\r' | '\t') {
                ' '
            } else {
                c
            });
        }
    }

    /// The characters from `from` to `to` removed; the cursor lands at `from`.
    fn cut(&mut self, from: usize, to: usize) {
        let (a, b) = (self.byte(from), self.byte(to));
        self.text.replace_range(a..b, "");
        self.cur = from;
    }

    fn word_back(&self) -> usize {
        let cs: Vec<char> = self.text.chars().collect();
        let mut i = self.cur;
        while i > 0 && !is_word(cs[i - 1]) {
            i -= 1;
        }
        while i > 0 && is_word(cs[i - 1]) {
            i -= 1;
        }
        i
    }

    fn word_forward(&self) -> usize {
        let cs: Vec<char> = self.text.chars().collect();
        let mut i = self.cur;
        while i < cs.len() && !is_word(cs[i]) {
            i += 1;
        }
        while i < cs.len() && is_word(cs[i]) {
            i += 1;
        }
        i
    }

    /// An editing key. False (and nothing changed) when `k` is not one, so the caller can
    /// give it another meaning (`ctrl-d` on an empty field is such a key).
    pub fn key(&mut self, k: KeyEvent) -> bool {
        let m = k.modifiers;
        let ctrl = m.contains(KeyModifiers::CONTROL);
        let alt = m.contains(KeyModifiers::ALT);
        if m.contains(KeyModifiers::SUPER) {
            return false;
        }
        match k.code {
            KeyCode::Char(c) if !ctrl && !alt => self.insert(c),
            KeyCode::Char('a') if ctrl && !alt => self.cur = 0,
            KeyCode::Char('e') if ctrl && !alt => self.cur = self.len(),
            KeyCode::Char('b') if alt && !ctrl => self.cur = self.word_back(),
            KeyCode::Char('f') if alt && !ctrl => self.cur = self.word_forward(),
            KeyCode::Char('w') if ctrl && !alt => self.cut(self.word_back(), self.cur),
            KeyCode::Char('u') if ctrl && !alt => self.cut(0, self.cur),
            KeyCode::Char('d') if ctrl && !alt && !self.text.is_empty() => {
                if self.cur < self.len() {
                    self.cut(self.cur, self.cur + 1);
                }
            }
            KeyCode::Left if alt || ctrl => self.cur = self.word_back(),
            KeyCode::Right if alt || ctrl => self.cur = self.word_forward(),
            KeyCode::Left => self.cur = self.cur.saturating_sub(1),
            KeyCode::Right => self.cur = (self.cur + 1).min(self.len()),
            KeyCode::Home => self.cur = 0,
            KeyCode::End => self.cur = self.len(),
            KeyCode::Backspace if alt || ctrl => self.cut(self.word_back(), self.cur),
            KeyCode::Backspace => {
                if self.cur > 0 {
                    self.cut(self.cur - 1, self.cur);
                }
            }
            KeyCode::Delete => {
                if self.cur < self.len() {
                    self.cut(self.cur, self.cur + 1);
                }
            }
            _ => return false,
        }
        true
    }

    /// The text with the cursor glyph at the cursor, as a focused field draws it.
    pub fn with_cursor(&self) -> String {
        let b = self.byte(self.cur);
        format!("{}{CURSOR}{}", &self.text[..b], &self.text[b..])
    }

    /// What a focused field `room` columns wide shows: the text with the cursor, cut to
    /// fit with a `…` where text is hidden; the cursor always stays in sight. Text that
    /// fits is shown whole.
    pub fn window(&self, room: usize) -> String {
        let cursor = CURSOR.chars().next().unwrap_or('|');
        let mut items: Vec<char> = self.text.chars().collect();
        items.insert(self.cur, cursor);
        window_of(&items, self.cur, room)
    }
}

/// `items` (the cursor glyph at `cur`) cut to `room` columns around the cursor.
fn window_of(items: &[char], cur: usize, room: usize) -> String {
    let total: usize = items.iter().map(|c| cols(*c)).sum();
    if total <= room || room == 0 {
        return items.iter().collect();
    }
    // a little text before the cursor, then as much after it as fits
    let ctx = (room / 3).max(1).min(cur);
    let mut s = cur - ctx;
    let mut e = s;
    let mut used = 0;
    while e < items.len() && used + cols(items[e]) <= room {
        used += cols(items[e]);
        e += 1;
    }
    // at the end of the text, use the room left to show more of what is before
    while e == items.len() && s > 0 && used + cols(items[s - 1]) <= room {
        s -= 1;
        used += cols(items[s]);
    }
    let mut out: Vec<char> = items[s..e].to_vec();
    if room >= 4 {
        if s > 0 && s != cur {
            out[0] = '…';
        }
        if e < items.len() && e - 1 != cur {
            let last = out.len() - 1;
            out[last] = '…';
        }
    }
    out.into_iter().collect()
}

/// The display columns of `s`.
pub fn width(s: &str) -> usize {
    s.chars().map(cols).sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn k(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }
    fn ctrl(c: char) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL)
    }
    fn alt(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::ALT)
    }
    fn typed(i: &mut LineInput, s: &str) {
        for c in s.chars() {
            assert!(i.key(k(KeyCode::Char(c))));
        }
    }
    fn at(i: &LineInput) -> (String, usize) {
        (i.to_string(), i.cursor())
    }

    #[test]
    fn typing_appends_and_the_cursor_follows() {
        let mut i = LineInput::new();
        typed(&mut i, "abc");
        assert_eq!(at(&i), ("abc".into(), 3));
    }

    #[test]
    fn left_right_move_one_char_and_typing_inserts_there() {
        let mut i = LineInput::from("helo");
        i.key(k(KeyCode::Left));
        i.key(k(KeyCode::Left));
        typed(&mut i, "l");
        assert_eq!(at(&i), ("hello".into(), 3));
        i.key(k(KeyCode::Right));
        i.key(k(KeyCode::Right));
        i.key(k(KeyCode::Right));
        assert_eq!(i.cursor(), 5);
        i.key(k(KeyCode::Left));
        i.key(k(KeyCode::Left));
        i.key(k(KeyCode::Left));
        i.key(k(KeyCode::Left));
        i.key(k(KeyCode::Left));
        i.key(k(KeyCode::Left));
        assert_eq!(i.cursor(), 0);
    }

    #[test]
    fn home_end_and_ctrl_a_ctrl_e() {
        let mut i = LineInput::from("abc");
        i.key(k(KeyCode::Home));
        assert_eq!(i.cursor(), 0);
        i.key(k(KeyCode::End));
        assert_eq!(i.cursor(), 3);
        i.key(ctrl('a'));
        assert_eq!(i.cursor(), 0);
        i.key(ctrl('e'));
        assert_eq!(i.cursor(), 3);
    }

    #[test]
    fn words_move_with_alt_arrows_and_alt_b_f() {
        let mut i = LineInput::from("one two  three");
        i.key(alt(KeyCode::Left));
        assert_eq!(i.cursor(), 9);
        i.key(alt(KeyCode::Left));
        assert_eq!(i.cursor(), 4);
        i.key(alt(KeyCode::Char('b')));
        assert_eq!(i.cursor(), 0);
        i.key(alt(KeyCode::Right));
        assert_eq!(i.cursor(), 3);
        i.key(alt(KeyCode::Char('f')));
        assert_eq!(i.cursor(), 7);
        i.key(alt(KeyCode::Right));
        i.key(alt(KeyCode::Right));
        assert_eq!(i.cursor(), 14);
    }

    #[test]
    fn backspace_deletes_before_and_delete_after() {
        let mut i = LineInput::from("abcd");
        i.key(k(KeyCode::Left));
        i.key(k(KeyCode::Backspace));
        assert_eq!(at(&i), ("abd".into(), 2));
        i.key(k(KeyCode::Delete));
        assert_eq!(at(&i), ("ab".into(), 2));
        i.key(k(KeyCode::Delete));
        assert_eq!(at(&i), ("ab".into(), 2));
        i.key(k(KeyCode::Home));
        i.key(k(KeyCode::Backspace));
        assert_eq!(at(&i), ("ab".into(), 0));
    }

    #[test]
    fn ctrl_d_deletes_after_the_cursor_only_when_not_empty() {
        let mut i = LineInput::from("abc");
        i.key(k(KeyCode::Home));
        assert!(i.key(ctrl('d')));
        assert_eq!(at(&i), ("bc".into(), 0));
        let mut e = LineInput::new();
        assert!(!e.key(ctrl('d')));
    }

    #[test]
    fn ctrl_w_deletes_the_word_before_and_ctrl_u_everything_before() {
        let mut i = LineInput::from("one two three");
        i.key(alt(KeyCode::Left));
        i.key(ctrl('w'));
        assert_eq!(at(&i), ("one three".into(), 4));
        i.key(ctrl('u'));
        assert_eq!(at(&i), ("three".into(), 0));
    }

    #[test]
    fn unicode_is_counted_in_characters() {
        let mut i = LineInput::from("añb日");
        assert_eq!(i.cursor(), 4);
        i.key(k(KeyCode::Left));
        i.key(k(KeyCode::Left));
        typed(&mut i, "é");
        assert_eq!(at(&i), ("añéb日".into(), 3));
        i.key(k(KeyCode::Backspace));
        i.key(k(KeyCode::Backspace));
        assert_eq!(at(&i), ("ab日".into(), 1));
        assert_eq!(width("a日"), 3);
    }

    #[test]
    fn a_paste_goes_in_at_the_cursor_without_newlines() {
        let mut i = LineInput::from("ad");
        i.key(k(KeyCode::Left));
        i.insert_str("b\nc\u{7}");
        assert_eq!(at(&i), ("ab cd".into(), 4));
    }

    #[test]
    fn other_keys_and_modified_chars_are_not_text() {
        let mut i = LineInput::from("ab");
        assert!(!i.key(k(KeyCode::Up)));
        assert!(!i.key(k(KeyCode::Tab)));
        assert!(!i.key(ctrl('x')));
        assert!(!i.key(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::SUPER)));
        assert!(!i.key(alt(KeyCode::Char('x'))));
        // an untypable character is taken and dropped
        i.key(k(KeyCode::Char('\u{e135}')));
        assert_eq!(at(&i), ("ab".into(), 2));
    }

    #[test]
    fn the_cursor_is_drawn_where_it_is() {
        let mut i = LineInput::from("abc");
        i.key(k(KeyCode::Left));
        assert_eq!(i.with_cursor(), format!("ab{CURSOR}c"));
        assert_eq!(i.window(20), format!("ab{CURSOR}c"));
    }

    #[test]
    fn a_wide_text_scrolls_and_keeps_the_cursor_in_sight() {
        let mut i = LineInput::from("0123456789abcdefghij");
        let w = i.window(8);
        assert_eq!(width(&w), 8);
        assert!(w.contains(CURSOR) && w.starts_with('…'), "{w}");
        i.key(k(KeyCode::Home));
        let w = i.window(8);
        assert!(w.starts_with(CURSOR) && w.ends_with('…'), "{w}");
        for _ in 0..12 {
            i.key(k(KeyCode::Right));
            let w = i.window(8);
            assert!(w.contains(CURSOR), "{w}");
            assert!(width(&w) <= 8, "{w}");
        }
    }
}
