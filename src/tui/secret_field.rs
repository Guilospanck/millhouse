//! The masked field of the token boxes (GitHub and Claude) and the guided setup: a pasted
//! token that is never shown, zeroed when cancelled, sent or dropped. Nothing here prints
//! it: `Debug` of the field and of [`Secret`] show no text.

use super::forms::FormOut;
use super::input::typable;
use crossterm::event::{KeyCode, KeyEvent};

/// Overwrite the bytes of `s` with zeros, then empty it.
fn zero(s: &mut String) {
    let mut bytes = std::mem::take(s).into_bytes();
    bytes.fill(0);
    std::hint::black_box(&bytes);
    // keep the buffer: the field never reallocates
    bytes.clear();
    *s = String::from_utf8(bytes).unwrap_or_default();
}

/// The most bytes a token field holds; its buffer is made at this size, so it never grows
/// (a growth would leave a copy of the token behind).
pub const MAX_TOKEN: usize = 512;

/// A token on its way to the server: it shows nothing in `Debug` and is zeroed when dropped.
#[derive(Clone, PartialEq)]
pub struct Secret(String);

impl Secret {
    /// The text, for the one request that sends it.
    pub fn expose(&self) -> &str {
        &self.0
    }
    /// A second copy (zeroed on its own drop), kept while the first is sent.
    pub fn copy(&self) -> Secret {
        Secret(self.0.clone())
    }
}

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Secret(..)")
    }
}

impl Drop for Secret {
    fn drop(&mut self) {
        zero(&mut self.0);
    }
}

/// The text field of the dialog: typed characters and a bracketed paste go in, a `•` is
/// drawn for each, `esc` zeroes it and cancels, `enter` submits.
pub struct Masked {
    text: String,
    /// Input was turned down for length since the last [`Masked::take_refused`].
    refused: bool,
}

impl Default for Masked {
    fn default() -> Masked {
        Masked {
            text: String::with_capacity(MAX_TOKEN),
            refused: false,
        }
    }
}

impl Masked {
    pub fn capacity(&self) -> usize {
        self.text.capacity()
    }
    /// True once after input was refused for being too long.
    pub fn take_refused(&mut self) -> bool {
        std::mem::take(&mut self.refused)
    }
    pub fn len(&self) -> usize {
        self.text.chars().count()
    }
    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }
    /// What the field shows: one `•` per character, at most `max`.
    pub fn dots(&self, max: usize) -> String {
        "•".repeat(self.len().min(max))
    }
    /// Pasted text replaces what the field holds (a paste is the whole token); its control
    /// characters (the line break a copy often ends with) are left out. Text that would pass
    /// [`MAX_TOKEN`] bytes is refused and the field is left empty.
    pub fn paste(&mut self, text: &str) {
        let keep = |c: &char| !c.is_control() && typable(*c);
        let add: usize = text.chars().filter(keep).map(char::len_utf8).sum();
        self.clear();
        if add > MAX_TOKEN {
            self.refused = true;
            return;
        }
        self.text.extend(text.chars().filter(keep));
    }
    /// [`Masked::paste`] for a text copied off the screen: whitespace (a token copied
    /// across two rows brings their line break and padding) and box-drawing characters
    /// (U+2500 to U+257F, a frame's `│`) are left out too. A token has neither.
    pub fn paste_copied(&mut self, text: &str) {
        let keep = |c: &char| !c.is_whitespace() && !('\u{2500}'..='\u{257F}').contains(c);
        let add: usize = text.chars().filter(keep).map(char::len_utf8).sum();
        if add > MAX_TOKEN {
            self.clear();
            self.refused = true;
            return;
        }
        // No String in between: the token is only ever in the field.
        self.clear();
        let keep_all = |c: &char| keep(c) && !c.is_control() && typable(*c);
        self.text.extend(text.chars().filter(keep_all));
    }
    /// A key. The field takes no typing (only a paste fills it, so a stray key can never end up
    /// in the token): `esc` zeroes it and cancels, `enter` submits, `backspace` clears it.
    pub fn key(&mut self, k: KeyEvent) -> FormOut {
        match k.code {
            KeyCode::Esc => {
                self.clear();
                FormOut::Cancel
            }
            KeyCode::Enter => FormOut::Submit,
            KeyCode::Backspace => {
                self.clear();
                FormOut::None
            }
            _ => FormOut::None,
        }
    }
    /// Take the text out as a [`Secret`], leaving the field empty.
    pub fn take(&mut self) -> Secret {
        Secret(std::mem::replace(
            &mut self.text,
            String::with_capacity(MAX_TOKEN),
        ))
    }
    pub fn clear(&mut self) {
        zero(&mut self.text);
    }
}

impl Drop for Masked {
    fn drop(&mut self) {
        self.clear();
    }
}

impl std::fmt::Debug for Masked {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Masked({} chars)", self.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::{KeyEventKind, KeyEventState, KeyModifiers};

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent {
            code,
            modifiers: KeyModifiers::NONE,
            kind: KeyEventKind::Press,
            state: KeyEventState::NONE,
        }
    }

    #[test]
    fn typing_is_ignored_only_a_paste_fills_the_field() {
        let mut f = Masked::default();
        for c in ['o', 'x', '1'] {
            assert_eq!(f.key(key(KeyCode::Char(c))), FormOut::None);
        }
        assert!(f.is_empty());
        f.paste("tok-test\n");
        f.key(key(KeyCode::Char('o')));
        assert_eq!(f.len(), 8);
    }

    #[test]
    fn a_paste_replaces_what_is_there() {
        let mut f = Masked::default();
        f.paste("tok-old");
        f.paste("tok-new");
        assert_eq!(f.take().expose(), "tok-new");
    }

    #[test]
    fn backspace_clears_the_whole_field() {
        let mut f = Masked::default();
        f.paste("tok-test");
        assert_eq!(f.key(key(KeyCode::Backspace)), FormOut::None);
        assert!(f.is_empty());
    }

    #[test]
    fn esc_zeroes_and_closes() {
        let mut f = Masked::default();
        f.paste("tok-test\n");
        assert_eq!(f.len(), 8);
        assert_eq!(f.key(key(KeyCode::Esc)), FormOut::Cancel);
        assert!(f.is_empty());
        assert!(!format!("{f:?}").contains("tok"));
    }

    #[test]
    fn the_field_never_reallocates_and_refuses_too_much() {
        let mut f = Masked::default();
        let cap = f.capacity();
        assert!(cap >= MAX_TOKEN);
        f.paste(&"a".repeat(400));
        assert_eq!((f.len(), f.capacity()), (400, cap));
        f.paste(&"b".repeat(600));
        assert!(f.take_refused());
        assert!(f.is_empty(), "a refused paste leaves the field empty");
        f.paste(&"d".repeat(512));
        assert_eq!((f.len(), f.capacity()), (512, cap));
        f.clear();
        assert_eq!(f.capacity(), cap);
    }

    #[test]
    fn enter_submits_and_take_empties() {
        let mut f = Masked::default();
        f.paste("tok-test");
        assert_eq!(f.key(key(KeyCode::Enter)), FormOut::Submit);
        let s = f.take();
        assert_eq!(s.expose(), "tok-test");
        assert_eq!(format!("{s:?}"), "Secret(..)");
        assert!(f.is_empty());
    }
}
