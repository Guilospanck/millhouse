//! Key, paste and mouse encoding for the session pane: bytes as a real xterm
//! would send them. Pure functions, no I/O.

use crossterm::event::{
    KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use vt100::{MouseProtocolEncoding, MouseProtocolMode};

/// Terminal modes the inner application switched on, read from the vt100 screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Modes {
    pub app_cursor: bool,
    pub bracketed_paste: bool,
    pub mouse: MouseProtocolMode,
    pub mouse_enc: MouseProtocolEncoding,
}

const ESC: u8 = 0x1b;

/// xterm modifier parameter: 1 + shift(1) + alt(2) + ctrl(4).
fn mod_param(m: KeyModifiers) -> u8 {
    1 + u8::from(m.contains(KeyModifiers::SHIFT))
        + 2 * u8::from(m.contains(KeyModifiers::ALT))
        + 4 * u8::from(m.contains(KeyModifiers::CONTROL))
}

/// Encode a mouse event for the pane whose top-left cell is `origin` and whose
/// size is `size` (columns, rows). `None` when the inner app did not ask for
/// this kind of event, the event is outside the pane, or the encoding cannot
/// hold the coordinates.
pub fn encode_mouse(
    ev: &MouseEvent,
    origin: (u16, u16),
    size: (u16, u16),
    m: Modes,
) -> Option<Vec<u8>> {
    use MouseProtocolMode as Mode;
    let (reported, release) = match ev.kind {
        MouseEventKind::Down(_)
        | MouseEventKind::ScrollUp
        | MouseEventKind::ScrollDown
        | MouseEventKind::ScrollLeft
        | MouseEventKind::ScrollRight => (m.mouse != Mode::None, false),
        MouseEventKind::Up(_) => (!matches!(m.mouse, Mode::None | Mode::Press), true),
        MouseEventKind::Drag(_) => (
            matches!(m.mouse, Mode::ButtonMotion | Mode::AnyMotion),
            false,
        ),
        MouseEventKind::Moved => (m.mouse == Mode::AnyMotion, false),
    };
    if !reported {
        return None;
    }
    let col = ev.column.checked_sub(origin.0)?;
    let row = ev.row.checked_sub(origin.1)?;
    if col >= size.0 || row >= size.1 {
        return None;
    }
    let (x, y) = (u32::from(col) + 1, u32::from(row) + 1);
    let sgr = m.mouse_enc == MouseProtocolEncoding::Sgr;
    let button = |b: MouseButton| match b {
        MouseButton::Left => 0u32,
        MouseButton::Middle => 1,
        MouseButton::Right => 2,
    };
    let mut code = match ev.kind {
        MouseEventKind::Down(b) => button(b),
        MouseEventKind::Up(b) => {
            if sgr {
                button(b)
            } else {
                3
            }
        }
        MouseEventKind::Drag(b) => button(b) + 32,
        MouseEventKind::Moved => 35,
        MouseEventKind::ScrollUp => 64,
        MouseEventKind::ScrollDown => 65,
        MouseEventKind::ScrollLeft => 66,
        MouseEventKind::ScrollRight => 67,
    };
    if ev.modifiers.contains(KeyModifiers::SHIFT) {
        code += 4;
    }
    if ev.modifiers.contains(KeyModifiers::ALT) {
        code += 8;
    }
    if ev.modifiers.contains(KeyModifiers::CONTROL) {
        code += 16;
    }
    match m.mouse_enc {
        MouseProtocolEncoding::Sgr => {
            let end = if release { 'm' } else { 'M' };
            Some(format!("\x1b[<{code};{x};{y}{end}").into_bytes())
        }
        MouseProtocolEncoding::Utf8 => {
            let mut out = vec![ESC, b'['];
            out.push(b'M');
            for v in [32 + code, 32 + x, 32 + y] {
                let c = char::from_u32(v).filter(|_| v <= 2047)?;
                let mut buf = [0u8; 4];
                out.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
            }
            Some(out)
        }
        MouseProtocolEncoding::Default => {
            let mut out = vec![ESC, b'[', b'M'];
            for v in [32 + code, 32 + x, 32 + y] {
                out.push(u8::try_from(v).ok()?);
            }
            Some(out)
        }
    }
}

fn csi_mod(final_byte: char, mods: KeyModifiers) -> Vec<u8> {
    format!("\x1b[1;{}{}", mod_param(mods), final_byte).into_bytes()
}

fn tilde(n: u8, mods: KeyModifiers) -> Vec<u8> {
    if mods.intersects(KeyModifiers::SHIFT | KeyModifiers::ALT | KeyModifiers::CONTROL) {
        format!("\x1b[{n};{}~", mod_param(mods)).into_bytes()
    } else {
        format!("\x1b[{n}~").into_bytes()
    }
}

/// Encode a key the way xterm would. `None` for releases and keys with no
/// xterm encoding.
pub fn encode_key(k: &KeyEvent, m: Modes) -> Option<Vec<u8>> {
    if k.kind == KeyEventKind::Release {
        return None;
    }
    let mods = k.modifiers;
    let ctrl = mods.contains(KeyModifiers::CONTROL);
    let alt = mods.contains(KeyModifiers::ALT);
    let shift = mods.contains(KeyModifiers::SHIFT);
    let any = mods.intersects(KeyModifiers::SHIFT | KeyModifiers::ALT | KeyModifiers::CONTROL);
    let alt_prefixed = |mut bytes: Vec<u8>| {
        if alt {
            bytes.insert(0, ESC);
        }
        bytes
    };
    let arrow = |letter: char| {
        if any {
            csi_mod(letter, mods)
        } else if m.app_cursor {
            vec![ESC, b'O', letter as u8]
        } else {
            vec![ESC, b'[', letter as u8]
        }
    };
    let fkey_low = |letter: char| {
        if any {
            csi_mod(letter, mods)
        } else {
            vec![ESC, b'O', letter as u8]
        }
    };
    Some(match k.code {
        KeyCode::Char(c) => {
            let base = if ctrl {
                match c {
                    'a'..='z' => vec![c as u8 - b'a' + 1],
                    'A'..='Z' => vec![c as u8 - b'A' + 1],
                    ' ' | '@' => vec![0],
                    '[' => vec![0x1b],
                    '\\' => vec![0x1c],
                    ']' => vec![0x1d],
                    '^' => vec![0x1e],
                    '_' => vec![0x1f],
                    // the legacy forms crossterm parses without the kitty protocol (ctrl-5 is
                    // 0x1d, the leave key, which never reaches here in the session)
                    '2' => vec![0x00],
                    '3' => vec![0x1b],
                    '4' => vec![0x1c],
                    '5' => vec![0x1d],
                    '6' => vec![0x1e],
                    '7' => vec![0x1f],
                    '8' => vec![0x7f],
                    _ => c.to_string().into_bytes(),
                }
            } else {
                c.to_string().into_bytes()
            };
            alt_prefixed(base)
        }
        KeyCode::Enter if shift || alt => vec![ESC, b'\r'],
        KeyCode::Enter => vec![b'\r'],
        KeyCode::Tab => alt_prefixed(vec![b'\t']),
        KeyCode::BackTab => alt_prefixed(b"\x1b[Z".to_vec()),
        KeyCode::Backspace => alt_prefixed(vec![0x7f]),
        KeyCode::Esc => alt_prefixed(vec![ESC]),
        KeyCode::Up => arrow('A'),
        KeyCode::Down => arrow('B'),
        KeyCode::Right => arrow('C'),
        KeyCode::Left => arrow('D'),
        KeyCode::Home => {
            if any {
                csi_mod('H', mods)
            } else {
                b"\x1b[H".to_vec()
            }
        }
        KeyCode::End => {
            if any {
                csi_mod('F', mods)
            } else {
                b"\x1b[F".to_vec()
            }
        }
        KeyCode::Insert => tilde(2, mods),
        KeyCode::Delete => tilde(3, mods),
        KeyCode::PageUp => tilde(5, mods),
        KeyCode::PageDown => tilde(6, mods),
        KeyCode::F(n @ 1..=4) => fkey_low(['P', 'Q', 'R', 'S'][usize::from(n) - 1]),
        KeyCode::F(n @ 5..=12) => tilde([15, 17, 18, 19, 20, 21, 23, 24][usize::from(n) - 5], mods),
        _ => return None,
    })
}

const PASTE_START: &str = "\x1b[200~";
const PASTE_END: &str = "\x1b[201~";

/// Encode pasted text as one buffer. Bracketed when the inner app asked for
/// it, otherwise newlines become carriage returns. Any end-of-paste marker
/// inside the text is removed so a paste cannot close its own bracket.
pub fn encode_paste(text: &str, m: Modes) -> Vec<u8> {
    // Repeat: removing one marker can join the bytes around it into a new one.
    let mut clean = text.to_string();
    while clean.contains(PASTE_END) {
        clean = clean.replace(PASTE_END, "");
    }
    if m.bracketed_paste {
        let mut out = Vec::with_capacity(clean.len() + 12);
        out.extend_from_slice(PASTE_START.as_bytes());
        out.extend_from_slice(clean.as_bytes());
        out.extend_from_slice(PASTE_END.as_bytes());
        out
    } else {
        clean.replace('\n', "\r").into_bytes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn modes() -> Modes {
        Modes {
            app_cursor: false,
            bracketed_paste: false,
            mouse: MouseProtocolMode::None,
            mouse_enc: MouseProtocolEncoding::Default,
        }
    }

    fn key(code: KeyCode, mods: KeyModifiers) -> KeyEvent {
        KeyEvent::new(code, mods)
    }

    #[test]
    fn encodes_the_xterm_table() {
        use KeyCode::*;
        let n = KeyModifiers::NONE;
        let ctrl = KeyModifiers::CONTROL;
        let alt = KeyModifiers::ALT;
        let app = Modes {
            app_cursor: true,
            ..modes()
        };
        let rows: Vec<(KeyEvent, Modes, Vec<u8>)> = vec![
            (key(Char('a'), n), modes(), b"a".to_vec()),
            (key(Char('é'), n), modes(), "é".as_bytes().to_vec()),
            (key(Char('c'), ctrl), modes(), vec![0x03]),
            (key(Char('a'), ctrl), modes(), vec![0x01]),
            (key(Char('z'), ctrl), modes(), vec![0x1a]),
            (key(Char('['), ctrl), modes(), vec![0x1b]),
            (key(Char('\\'), ctrl), modes(), vec![0x1c]),
            (key(Char(']'), ctrl), modes(), vec![0x1d]),
            (key(Char('^'), ctrl), modes(), vec![0x1e]),
            (key(Char('_'), ctrl), modes(), vec![0x1f]),
            (key(Char(' '), ctrl), modes(), vec![0x00]),
            // legacy terminals (no kitty protocol): crossterm reports 0x00, 0x1b..0x1f, 0x7f
            // as ctrl with a digit (xterm's ctrl-2..ctrl-8)
            (key(Char('2'), ctrl), modes(), vec![0x00]),
            (key(Char('3'), ctrl), modes(), vec![0x1b]),
            (key(Char('4'), ctrl), modes(), vec![0x1c]),
            (key(Char('5'), ctrl), modes(), vec![0x1d]),
            (key(Char('6'), ctrl), modes(), vec![0x1e]),
            (key(Char('7'), ctrl), modes(), vec![0x1f]),
            (key(Char('8'), ctrl), modes(), vec![0x7f]),
            (key(Char('x'), alt), modes(), vec![0x1b, b'x']),
            (key(Char('c'), ctrl | alt), modes(), vec![0x1b, 0x03]),
            (key(Enter, n), modes(), b"\r".to_vec()),
            (key(Enter, KeyModifiers::SHIFT), modes(), b"\x1b\r".to_vec()),
            (key(Tab, n), modes(), b"\t".to_vec()),
            (
                key(BackTab, KeyModifiers::SHIFT),
                modes(),
                b"\x1b[Z".to_vec(),
            ),
            (key(Backspace, n), modes(), vec![0x7f]),
            (key(Esc, n), modes(), vec![0x1b]),
            (key(Up, n), modes(), b"\x1b[A".to_vec()),
            (key(Down, n), modes(), b"\x1b[B".to_vec()),
            (key(Right, n), modes(), b"\x1b[C".to_vec()),
            (key(Left, n), modes(), b"\x1b[D".to_vec()),
            (key(Up, n), app, b"\x1bOA".to_vec()),
            (key(Left, n), app, b"\x1bOD".to_vec()),
            (key(Up, ctrl), modes(), b"\x1b[1;5A".to_vec()),
            (key(Right, alt), modes(), b"\x1b[1;3C".to_vec()),
            (
                key(Left, KeyModifiers::SHIFT),
                modes(),
                b"\x1b[1;2D".to_vec(),
            ),
            (key(Home, n), modes(), b"\x1b[H".to_vec()),
            (key(End, n), modes(), b"\x1b[F".to_vec()),
            (key(End, ctrl | alt), modes(), b"\x1b[1;7F".to_vec()),
            (key(Insert, n), modes(), b"\x1b[2~".to_vec()),
            (key(Delete, n), modes(), b"\x1b[3~".to_vec()),
            (key(PageUp, n), modes(), b"\x1b[5~".to_vec()),
            (key(PageDown, n), modes(), b"\x1b[6~".to_vec()),
            (key(F(1), n), modes(), b"\x1bOP".to_vec()),
            (key(F(4), n), modes(), b"\x1bOS".to_vec()),
            (key(F(5), n), modes(), b"\x1b[15~".to_vec()),
            (key(F(6), n), modes(), b"\x1b[17~".to_vec()),
            (key(F(7), n), modes(), b"\x1b[18~".to_vec()),
            (key(F(8), n), modes(), b"\x1b[19~".to_vec()),
            (key(F(9), n), modes(), b"\x1b[20~".to_vec()),
            (key(F(10), n), modes(), b"\x1b[21~".to_vec()),
            (key(F(11), n), modes(), b"\x1b[23~".to_vec()),
            (key(F(12), n), modes(), b"\x1b[24~".to_vec()),
        ];
        for (ev, m, want) in rows {
            assert_eq!(encode_key(&ev, m), Some(want.clone()), "{ev:?}");
        }
        assert_eq!(encode_key(&key(F(13), n), modes()), None);
        assert_eq!(encode_key(&key(CapsLock, n), modes()), None);
    }

    #[test]
    fn release_is_none() {
        let mut ev = key(KeyCode::Char('a'), KeyModifiers::NONE);
        ev.kind = KeyEventKind::Release;
        assert_eq!(encode_key(&ev, modes()), None);
        ev.kind = KeyEventKind::Repeat;
        assert_eq!(encode_key(&ev, modes()), Some(b"a".to_vec()));
    }

    fn bracketed() -> Modes {
        Modes {
            bracketed_paste: true,
            ..modes()
        }
    }

    #[test]
    fn paste_brackets_when_asked() {
        assert_eq!(
            encode_paste("a\nb", bracketed()),
            b"\x1b[200~a\nb\x1b[201~".to_vec()
        );
    }

    #[test]
    fn paste_strips_a_nested_end_bracket() {
        assert_eq!(
            encode_paste("a\x1b[201~b", bracketed()),
            b"\x1b[200~ab\x1b[201~".to_vec()
        );
    }

    #[test]
    fn paste_strips_a_marker_that_reforms_after_removal() {
        let out = encode_paste("\x1b[2\x1b[201~01~x", bracketed());
        assert_eq!(out, b"\x1b[200~x\x1b[201~".to_vec());
        let n = out.windows(6).filter(|w| *w == b"\x1b[201~").count();
        assert_eq!(n, 1);
    }

    #[test]
    fn unbracketed_paste_sends_cr() {
        assert_eq!(encode_paste("a\nb\n", modes()), b"a\rb\r".to_vec());
    }

    #[test]
    fn big_paste_stays_one_buffer() {
        let text: String = (0..8192).map(|i| (b'a' + (i % 26) as u8) as char).collect();
        let out = encode_paste(&text, bracketed());
        assert_eq!(out.len(), 8192 + 12);
        assert!(out.starts_with(b"\x1b[200~"));
        assert!(out.ends_with(b"\x1b[201~"));
        assert_eq!(&out[6..out.len() - 6], text.as_bytes());
    }

    fn mouse(kind: MouseEventKind, column: u16, row: u16, modifiers: KeyModifiers) -> MouseEvent {
        MouseEvent {
            kind,
            column,
            row,
            modifiers,
        }
    }

    #[test]
    fn encodes_mouse() {
        use MouseEventKind::*;
        let n = KeyModifiers::NONE;
        let sgr = |mode| Modes {
            mouse: mode,
            mouse_enc: MouseProtocolEncoding::Sgr,
            ..modes()
        };
        let any = sgr(MouseProtocolMode::AnyMotion);
        let pr = Modes {
            mouse: MouseProtocolMode::PressRelease,
            ..modes()
        };
        let size = (80, 24);
        let at = |ev: MouseEvent, origin, m| encode_mouse(&ev, origin, size, m);
        let l = MouseButton::Left;

        assert_eq!(
            at(mouse(Down(l), 0, 0, n), (0, 0), any),
            Some(b"\x1b[<0;1;1M".to_vec())
        );
        assert_eq!(
            at(mouse(Up(l), 0, 0, n), (0, 0), any),
            Some(b"\x1b[<0;1;1m".to_vec())
        );
        assert_eq!(
            at(mouse(ScrollDown, 3, 2, KeyModifiers::CONTROL), (0, 0), any),
            Some(b"\x1b[<81;4;3M".to_vec())
        );
        // Origin shifts coordinates.
        assert_eq!(
            at(mouse(Down(l), 12, 7, n), (10, 5), any),
            Some(b"\x1b[<0;3;3M".to_vec())
        );
        // Default encoding: right down at (9,4) -> ESC [ M 34 42 37.
        assert_eq!(
            at(mouse(Down(MouseButton::Right), 9, 4, n), (0, 0), pr),
            Some(vec![0x1b, b'[', b'M', 34, 42, 37])
        );
        // Default release is button 3.
        assert_eq!(
            at(mouse(Up(l), 0, 0, n), (0, 0), pr),
            Some(vec![0x1b, b'[', b'M', 35, 33, 33])
        );
        // Drag and motion in SGR.
        assert_eq!(
            at(mouse(Drag(l), 0, 0, n), (0, 0), any),
            Some(b"\x1b[<32;1;1M".to_vec())
        );
        assert_eq!(
            at(mouse(Moved, 0, 0, n), (0, 0), any),
            Some(b"\x1b[<35;1;1M".to_vec())
        );
        // Mode filtering.
        assert_eq!(at(mouse(Drag(l), 0, 0, n), (0, 0), pr), None);
        assert_eq!(
            at(
                mouse(Moved, 0, 0, n),
                (0, 0),
                sgr(MouseProtocolMode::ButtonMotion)
            ),
            None
        );
        assert!(
            at(
                mouse(Drag(l), 0, 0, n),
                (0, 0),
                sgr(MouseProtocolMode::ButtonMotion)
            )
            .is_some()
        );
        let press = sgr(MouseProtocolMode::Press);
        assert!(at(mouse(Down(l), 0, 0, n), (0, 0), press).is_some());
        assert!(at(mouse(ScrollUp, 0, 0, n), (0, 0), press).is_some());
        assert_eq!(at(mouse(Up(l), 0, 0, n), (0, 0), press), None);
        assert_eq!(at(mouse(Down(l), 0, 0, n), (0, 0), modes()), None);
        // Outside the pane.
        assert_eq!(at(mouse(Down(l), 4, 5, n), (5, 5), any), None);
        assert_eq!(at(mouse(Down(l), 5, 4, n), (5, 5), any), None);
        assert_eq!(at(mouse(Down(l), 80, 0, n), (0, 0), any), None);
        assert_eq!(at(mouse(Down(l), 0, 24, n), (0, 0), any), None);
        // Default encoding cannot hold x > 223; UTF-8 can.
        let wide = (400, 24);
        assert_eq!(
            encode_mouse(&mouse(Down(l), 300, 0, n), (0, 0), wide, pr),
            None
        );
        let utf8 = Modes {
            mouse: MouseProtocolMode::PressRelease,
            mouse_enc: MouseProtocolEncoding::Utf8,
            ..modes()
        };
        let mut want = vec![0x1b, b'[', b'M', 32];
        want.extend("\u{14d}".as_bytes()); // 32 + 301 = 333
        want.push(33);
        assert_eq!(
            encode_mouse(&mouse(Down(l), 300, 0, n), (0, 0), wide, utf8),
            Some(want)
        );
    }
}
