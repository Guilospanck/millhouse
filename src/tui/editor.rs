//! The answer box: a small hand-written vim-style text editor.
//!
//! Only the keys listed in the spec exist: no counts, visual mode or registers.
//! Cursor columns are counted in chars, never bytes, so multi-byte text is safe.

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};

const UNDO_LIMIT: usize = 100;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Insert,
    Normal,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EditorOut {
    None,
    Send(String),
    Choice(usize),
    Cancel,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Class {
    Space,
    Word,
    Punct,
}

fn class(c: char) -> Class {
    if c.is_whitespace() {
        Class::Space
    } else if c.is_alphanumeric() || c == '_' {
        Class::Word
    } else {
        Class::Punct
    }
}

#[derive(Debug, Clone)]
pub struct Editor {
    lines: Vec<String>,
    row: usize,
    col: usize,
    mode: Mode,
    pending_d: bool,
    undo: Vec<(Vec<String>, usize, usize)>,
    /// Whether the current insert session has already saved an undo snapshot.
    insert_snap: bool,
}

impl Default for Editor {
    fn default() -> Self {
        Self::new()
    }
}

fn byte_at(line: &str, col: usize) -> usize {
    line.char_indices().nth(col).map_or(line.len(), |(i, _)| i)
}

impl Editor {
    pub fn new() -> Editor {
        Editor {
            lines: vec![String::new()],
            row: 0,
            col: 0,
            mode: Mode::Insert,
            pending_d: false,
            undo: Vec::new(),
            insert_snap: false,
        }
    }

    /// An editor holding `text`, in insert mode with the cursor at its end.
    pub fn with_text(text: &str) -> Editor {
        let mut e = Editor::new();
        e.lines = text.split('\n').map(String::from).collect();
        e.row = e.lines.len() - 1;
        e.col = e.len(e.row);
        e
    }

    pub fn mode(&self) -> Mode {
        self.mode
    }

    pub fn lines(&self) -> &[String] {
        &self.lines
    }

    /// Cursor as (row, column) in chars.
    pub fn cursor(&self) -> (usize, usize) {
        (self.row, self.col)
    }

    fn len(&self, row: usize) -> usize {
        self.lines[row].chars().count()
    }

    fn snapshot(&mut self) {
        if self.undo.len() >= UNDO_LIMIT {
            self.undo.remove(0);
        }
        self.undo.push((self.lines.clone(), self.row, self.col));
    }

    fn insert_snapshot(&mut self) {
        if !self.insert_snap {
            self.snapshot();
            self.insert_snap = true;
        }
    }

    fn clamp_normal(&mut self) {
        self.row = self.row.min(self.lines.len() - 1);
        self.col = self.col.min(self.len(self.row).saturating_sub(1));
    }

    fn enter_insert(&mut self) {
        self.mode = Mode::Insert;
        self.insert_snap = false;
    }

    fn text(&self) -> Option<String> {
        let t = self.lines.join("\n");
        if t.trim().is_empty() { None } else { Some(t) }
    }

    /// Split the line at the cursor and move to the new line, in insert mode.
    pub fn newline(&mut self) {
        self.enter_insert();
        self.insert_snapshot();
        let b = byte_at(&self.lines[self.row], self.col);
        let rest = self.lines[self.row].split_off(b);
        self.row += 1;
        self.lines.insert(self.row, rest);
        self.col = 0;
    }

    pub fn key(&mut self, k: KeyEvent) -> EditorOut {
        if k.kind == KeyEventKind::Release
            || k.modifiers
                .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
        {
            return EditorOut::None;
        }
        match self.mode {
            Mode::Insert => self.key_insert(k.code),
            Mode::Normal => self.key_normal(k.code),
        }
    }

    fn key_insert(&mut self, code: KeyCode) -> EditorOut {
        match code {
            KeyCode::Enter => {
                if let Some(t) = self.text() {
                    return EditorOut::Send(t);
                }
            }
            KeyCode::Esc => {
                self.mode = Mode::Normal;
                self.col = self.col.saturating_sub(1);
                self.clamp_normal();
            }
            KeyCode::Char(c) if super::input::typable(c) => {
                self.insert_snapshot();
                let b = byte_at(&self.lines[self.row], self.col);
                self.lines[self.row].insert(b, c);
                self.col += 1;
            }
            KeyCode::Backspace => {
                if self.col > 0 {
                    self.insert_snapshot();
                    let b = byte_at(&self.lines[self.row], self.col - 1);
                    self.lines[self.row].remove(b);
                    self.col -= 1;
                } else if self.row > 0 {
                    self.insert_snapshot();
                    let cur = self.lines.remove(self.row);
                    self.row -= 1;
                    self.col = self.len(self.row);
                    self.lines[self.row].push_str(&cur);
                }
            }
            _ => {}
        }
        EditorOut::None
    }

    fn key_normal(&mut self, code: KeyCode) -> EditorOut {
        let was_pending = std::mem::take(&mut self.pending_d);
        match code {
            KeyCode::Esc => {
                return if was_pending {
                    EditorOut::None
                } else {
                    EditorOut::Cancel
                };
            }
            KeyCode::Enter => {
                if !was_pending && let Some(t) = self.text() {
                    return EditorOut::Send(t);
                }
            }
            KeyCode::Char(c) if was_pending => {
                if c == 'd' {
                    self.delete_line();
                }
            }
            KeyCode::Char(c @ '1'..='9') => return EditorOut::Choice(c as usize - '0' as usize),
            KeyCode::Char('i') => self.enter_insert(),
            KeyCode::Char('a') => {
                self.enter_insert();
                self.col = (self.col + 1).min(self.len(self.row));
            }
            KeyCode::Char('o') => {
                self.snapshot();
                self.lines.insert(self.row + 1, String::new());
                self.row += 1;
                self.col = 0;
                self.enter_insert();
                self.insert_snap = true;
            }
            KeyCode::Char('h') => self.col = self.col.saturating_sub(1),
            KeyCode::Char('l') => {
                self.col = (self.col + 1).min(self.len(self.row).saturating_sub(1));
            }
            KeyCode::Char('j') => {
                if self.row + 1 < self.lines.len() {
                    self.row += 1;
                    self.clamp_normal();
                }
            }
            KeyCode::Char('k') => {
                if self.row > 0 {
                    self.row -= 1;
                    self.clamp_normal();
                }
            }
            KeyCode::Char('w') => self.word_forward(),
            KeyCode::Char('b') => self.word_back(),
            KeyCode::Char('x') => {
                if self.len(self.row) > 0 {
                    self.snapshot();
                    let b = byte_at(&self.lines[self.row], self.col);
                    self.lines[self.row].remove(b);
                    self.clamp_normal();
                }
            }
            KeyCode::Char('d') => self.pending_d = true,
            KeyCode::Char('u') => {
                if let Some((lines, row, col)) = self.undo.pop() {
                    self.lines = lines;
                    self.row = row;
                    self.col = col;
                    self.clamp_normal();
                }
            }
            _ => {}
        }
        EditorOut::None
    }

    fn delete_line(&mut self) {
        self.snapshot();
        if self.lines.len() == 1 {
            self.lines[0].clear();
        } else {
            self.lines.remove(self.row);
        }
        self.clamp_normal();
    }

    /// Every char position, with a virtual space standing in for each line break.
    fn positions(&self) -> Vec<(usize, usize, Class)> {
        let mut v = Vec::new();
        for (r, l) in self.lines.iter().enumerate() {
            let n = l.chars().count();
            for (c, ch) in l.chars().enumerate() {
                v.push((r, c, class(ch)));
            }
            if r + 1 < self.lines.len() || n == 0 {
                // Line break, or a sentinel so an empty last row is addressable.
                v.push((r, n, Class::Space));
            }
        }
        v
    }

    fn word_forward(&mut self) {
        let p = self.positions();
        let Some(mut i) = p
            .iter()
            .position(|&(r, c, _)| r == self.row && c == self.col)
        else {
            return;
        };
        let start = p[i].2;
        if start != Class::Space {
            while i < p.len() && p[i].2 == start {
                i += 1;
            }
        }
        while i < p.len() && p[i].2 == Class::Space {
            i += 1;
        }
        if i < p.len() {
            self.row = p[i].0;
            self.col = p[i].1;
        } else {
            self.row = self.lines.len() - 1;
            self.col = self.len(self.row).saturating_sub(1);
        }
    }

    fn word_back(&mut self) {
        let p = self.positions();
        let Some(i) = p
            .iter()
            .position(|&(r, c, _)| r == self.row && c == self.col)
        else {
            return;
        };
        let mut i = i as isize - 1;
        while i >= 0 && p[i as usize].2 == Class::Space {
            i -= 1;
        }
        if i < 0 {
            self.row = 0;
            self.col = 0;
            return;
        }
        let cl = p[i as usize].2;
        while i > 0 && p[i as usize - 1].2 == cl && p[i as usize - 1].0 == p[i as usize].0 {
            i -= 1;
        }
        self.row = p[i as usize].0;
        self.col = p[i as usize].1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn newline_splits_the_line_at_the_cursor() {
        let mut e2 = Editor::new();
        type_str(&mut e2, "he");
        e2.newline();
        type_str(&mut e2, "llo");
        assert_eq!(e2.lines(), ["he", "llo"]);
        assert_eq!(e2.cursor(), (1, 3));
        assert_eq!(e2.mode(), Mode::Insert);
        let mut e3 = Editor::with_text("abcd");
        e3.col = 2;
        e3.newline();
        assert_eq!(e3.lines(), ["ab", "cd"]);
        assert_eq!(e3.cursor(), (1, 0));
    }

    fn k(c: char) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE)
    }
    fn code(c: KeyCode) -> KeyEvent {
        KeyEvent::new(c, KeyModifiers::NONE)
    }
    fn type_str(e: &mut Editor, s: &str) {
        for c in s.chars() {
            e.key(k(c));
        }
    }

    #[test]
    fn with_text_keeps_lines_and_ends_the_cursor_after_them() {
        let mut e = Editor::with_text("one\ntwo");
        assert_eq!(e.lines(), ["one", "two"]);
        assert_eq!(e.cursor(), (1, 3));
        e.key(KeyEvent::new(KeyCode::Char('!'), KeyModifiers::NONE));
        assert_eq!(e.lines()[1], "two!");
        assert_eq!(Editor::with_text("").lines(), [""]);
    }

    #[test]
    fn enter_in_insert_sends() {
        let mut e = Editor::new();
        type_str(&mut e, "hi");
        assert_eq!(e.key(code(KeyCode::Enter)), EditorOut::Send("hi".into()));
    }

    #[test]
    fn esc_then_o_adds_line() {
        let mut e = Editor::new();
        type_str(&mut e, "one");
        e.key(code(KeyCode::Esc));
        assert_eq!(e.mode(), Mode::Normal);
        e.key(k('o'));
        assert_eq!(e.mode(), Mode::Insert);
        type_str(&mut e, "two");
        assert_eq!(e.lines(), ["one", "two"]);
        assert_eq!(
            e.key(code(KeyCode::Enter)),
            EditorOut::Send("one\ntwo".into())
        );
    }

    #[test]
    fn dd_deletes_line_and_u_restores() {
        let mut e = Editor::new();
        type_str(&mut e, "one");
        e.key(code(KeyCode::Esc));
        e.key(k('o'));
        type_str(&mut e, "two");
        e.key(code(KeyCode::Esc));
        e.key(k('d'));
        e.key(k('d'));
        assert_eq!(e.lines(), ["one"]);
        e.key(k('u'));
        assert_eq!(e.lines(), ["one", "two"]);
    }

    #[test]
    fn dd_needs_two_d_and_other_key_cancels() {
        let mut e = Editor::new();
        type_str(&mut e, "one");
        e.key(code(KeyCode::Esc));
        e.key(k('d'));
        e.key(k('x'));
        e.key(k('d'));
        assert_eq!(e.lines(), ["one"]);
        e.key(k('d'));
        assert!(e.lines()[0].is_empty());
    }

    #[test]
    fn dd_on_only_line_leaves_one_empty_line() {
        let mut e = Editor::new();
        type_str(&mut e, "abc");
        e.key(code(KeyCode::Esc));
        e.key(k('d'));
        e.key(k('d'));
        assert_eq!(e.lines(), [""]);
        assert_eq!(e.cursor(), (0, 0));
        e.key(k('u'));
        assert_eq!(e.lines(), ["abc"]);
    }

    #[test]
    fn dd_on_last_line_moves_cursor_up() {
        let mut e = Editor::new();
        type_str(&mut e, "one");
        e.key(code(KeyCode::Esc));
        e.key(k('o'));
        type_str(&mut e, "two");
        e.key(code(KeyCode::Esc));
        e.key(k('d'));
        e.key(k('d'));
        assert_eq!(e.cursor(), (0, 2));
        assert_eq!(e.lines(), ["one"]);
    }

    #[test]
    fn w_b_move_by_word() {
        let mut e = Editor::new();
        type_str(&mut e, "foo bar.baz");
        e.key(code(KeyCode::Esc));
        e.key(k('b'));
        assert_eq!(e.cursor(), (0, 8));
        e.key(k('b'));
        assert_eq!(e.cursor(), (0, 7));
        e.key(k('b'));
        assert_eq!(e.cursor(), (0, 4));
        e.key(k('b'));
        assert_eq!(e.cursor(), (0, 0));
        e.key(k('w'));
        assert_eq!(e.cursor(), (0, 4));
        e.key(k('w'));
        assert_eq!(e.cursor(), (0, 7));
        e.key(k('w'));
        assert_eq!(e.cursor(), (0, 8));
        e.key(k('w'));
        assert_eq!(e.cursor(), (0, 10));
    }

    #[test]
    fn w_crosses_lines() {
        let mut e = Editor::new();
        type_str(&mut e, "ab");
        e.key(code(KeyCode::Esc));
        e.key(k('o'));
        type_str(&mut e, "cd");
        e.key(code(KeyCode::Esc));
        e.key(k('k'));
        e.key(k('w'));
        assert_eq!(e.cursor(), (1, 0));
        e.key(k('b'));
        assert_eq!(e.cursor(), (0, 0));
    }

    #[test]
    fn digit_in_normal_is_choice() {
        let mut e = Editor::new();
        e.key(code(KeyCode::Esc));
        assert_eq!(e.key(k('3')), EditorOut::Choice(3));
        assert_eq!(e.key(k('0')), EditorOut::None);
        // digits in insert mode are text
        e.key(k('i'));
        e.key(k('3'));
        assert_eq!(e.lines(), ["3"]);
    }

    #[test]
    fn esc_in_normal_cancels() {
        let mut e = Editor::new();
        e.key(code(KeyCode::Esc));
        assert_eq!(e.key(code(KeyCode::Esc)), EditorOut::Cancel);
    }

    #[test]
    fn enter_in_normal_sends() {
        let mut e = Editor::new();
        type_str(&mut e, "go");
        e.key(code(KeyCode::Esc));
        assert_eq!(e.key(code(KeyCode::Enter)), EditorOut::Send("go".into()));
    }

    #[test]
    fn empty_text_does_not_send() {
        let mut e = Editor::new();
        assert_eq!(e.key(code(KeyCode::Enter)), EditorOut::None);
        type_str(&mut e, "  ");
        assert_eq!(e.key(code(KeyCode::Enter)), EditorOut::None);
        e.key(code(KeyCode::Esc));
        assert_eq!(e.key(code(KeyCode::Enter)), EditorOut::None);
    }

    #[test]
    fn multibyte_text_is_safe() {
        let mut e = Editor::new();
        type_str(&mut e, "héé日本");
        assert_eq!(e.cursor(), (0, 5));
        e.key(code(KeyCode::Backspace));
        assert_eq!(e.lines(), ["héé日"]);
        e.key(code(KeyCode::Esc));
        assert_eq!(e.cursor(), (0, 3));
        e.key(k('h'));
        e.key(k('x'));
        assert_eq!(e.lines(), ["hé日"]);
        e.key(k('0'));
        e.key(k('a'));
        e.key(k('é'));
        assert_eq!(e.lines(), ["hé日é"]);
        e.key(code(KeyCode::Esc));
        e.key(k('w'));
        e.key(k('b'));
        e.key(k('u'));
        assert_eq!(e.lines(), ["hé日"]);
    }

    #[test]
    fn b_and_w_work_on_empty_last_line() {
        let mut e = Editor::new();
        type_str(&mut e, "foo bar");
        e.key(code(KeyCode::Esc));
        e.key(k('o'));
        e.key(code(KeyCode::Esc));
        assert_eq!(e.cursor(), (1, 0));
        e.key(k('b'));
        assert_eq!(e.cursor(), (0, 4));
        e.key(k('w'));
        assert_eq!(e.cursor(), (1, 0));
    }

    #[test]
    fn movement_past_ends_and_empty_lines() {
        let mut e = Editor::new();
        e.key(code(KeyCode::Esc));
        for c in ['h', 'l', 'j', 'k', 'w', 'b', 'x'] {
            e.key(k(c));
        }
        assert_eq!(e.cursor(), (0, 0));
        e.key(k('o'));
        type_str(&mut e, "abcdef");
        e.key(code(KeyCode::Esc));
        e.key(k('k'));
        assert_eq!(e.cursor(), (0, 0));
        e.key(k('j'));
        assert_eq!(e.cursor(), (1, 0));
        for _ in 0..20 {
            e.key(k('l'));
        }
        assert_eq!(e.cursor(), (1, 5));
        e.key(k('k'));
        assert_eq!(e.cursor(), (0, 0));
    }

    #[test]
    fn letters_in_insert_are_text() {
        let mut e = Editor::new();
        type_str(&mut e, "ab");
        e.key(code(KeyCode::Esc));
        e.key(k('o'));
        type_str(&mut e, "cd");
        e.key(k('h')); // text in insert mode
        e.key(code(KeyCode::Esc));
        e.key(k('0'));
        assert_eq!(e.lines(), ["ab", "cdh"]);
    }

    #[test]
    fn backspace_at_line_start_joins() {
        let mut e = Editor::new();
        type_str(&mut e, "ab");
        e.key(code(KeyCode::Esc));
        e.key(k('o'));
        e.key(code(KeyCode::Backspace));
        assert_eq!(e.lines(), ["ab"]);
        assert_eq!(e.cursor(), (0, 2));
    }

    #[test]
    fn undo_x_and_insert_edits() {
        let mut e = Editor::new();
        type_str(&mut e, "abc");
        e.key(code(KeyCode::Esc));
        e.key(k('x'));
        assert_eq!(e.lines(), ["ab"]);
        e.key(k('u'));
        assert_eq!(e.lines(), ["abc"]);
        e.key(k('a'));
        type_str(&mut e, "XYZ");
        e.key(code(KeyCode::Esc));
        e.key(k('u'));
        assert_eq!(e.lines(), ["abc"]);
        e.key(k('u'));
        assert_eq!(e.lines(), [""]);
        e.key(k('u')); // nothing left; must not panic
    }

    #[test]
    fn undo_stack_is_bounded() {
        let mut e = Editor::new();
        type_str(&mut e, &"a".repeat(300));
        e.key(code(KeyCode::Esc));
        for _ in 0..300 {
            e.key(k('x'));
        }
        assert!(e.undo.len() <= UNDO_LIMIT);
    }

    #[test]
    fn control_and_alt_chords_are_ignored() {
        let mut e = Editor::new();
        let ctrl = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);
        let alt = KeyEvent::new(KeyCode::Char('f'), KeyModifiers::ALT);
        assert_eq!(e.key(ctrl), EditorOut::None);
        assert_eq!(e.key(alt), EditorOut::None);
        assert_eq!(e.lines(), [""]);
        let shift = KeyEvent::new(KeyCode::Char('A'), KeyModifiers::SHIFT);
        e.key(shift);
        assert_eq!(e.lines(), ["A"]);
    }

    #[test]
    fn a_appends_after_cursor() {
        let mut e = Editor::new();
        type_str(&mut e, "ab");
        e.key(code(KeyCode::Esc));
        e.key(k('a'));
        assert_eq!(e.cursor(), (0, 2));
        e.key(k('c'));
        assert_eq!(e.lines(), ["abc"]);
    }
}
