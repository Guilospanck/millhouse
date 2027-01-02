//! Keys and mouse to actions. No I/O and no state of the app: only what a key or a click means.
//!
//! The app never binds Alt+hjkl, Alt+arrows, Alt+f or C-a: tmux owns them.

use super::layout::{Edge, Part};
use super::view::{Hit, HitMap};
use crossterm::event::{
    KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use std::time::{Duration, Instant};

/// The private-use character Cmd+K arrives as in the owner's terminal.
pub const CMD_K: char = '\u{e135}';

/// Whether a typed character belongs in a text field: the private-use block (where Cmd+K
/// arrives as U+E135) never does.
pub fn typable(c: char) -> bool {
    !('\u{e000}'..='\u{f8ff}').contains(&c)
}

const DOUBLE_CLICK: Duration = Duration::from_millis(400);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dir {
    Left,
    Right,
    Up,
    Down,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    Move(Dir),
    Lane(Dir),
    Project(Dir),
    NextTab,
    FocusPart(Dir),
    NextNeedsYou,
    Open,
    /// `enter` on the details part: act on the selected row of the steps summary.
    StepEnter,
    /// The reader of a step's transcript (Task 6 gives it a screen).
    OpenReader(crate::tui::steps::StepRow),
    NewTicket,
    NewProject,
    /// `R`: refresh the owner's Claude setup in the project's sandboxes.
    RefreshAgents,
    /// `D` on the projects part: remove the project (asks first).
    RemoveProject,
    MoveCard(Dir),
    Edit,
    /// `e` on the projects part: the selected project's playbook in the owner's editor.
    EditPlaybook,
    Queue,
    Unqueue,
    Hide(Part),
    Zoom,
    /// `enter` / `i` on the agents view: every key goes to the selected agent's session.
    EnterSession,
    /// `ctrl-]` in the session.
    LeaveSession,
    /// A key pressed in the session, for the pane.
    SessionKey(KeyEvent),
    /// `p`: hand the steered session back to the pipeline (`/next`).
    HandBack,
    /// `a`: toggle "ask before each step" for the ticket.
    ToggleAskBefore,
    /// `o`: open the ticket's pull request in the browser.
    OpenPr,
    /// `O`: open the page of the project's repository in the browser.
    OpenRepo,
    Shell,
    /// `t` on a ticket blocked on the GitHub token: the dialog that takes it.
    TokenDialog,
    /// The jump box's `github token for <project>`: the selected project's box.
    ProjectToken,
    /// `A` anywhere: the Claude token box (the agents' Claude login).
    ClaudeToken,
    /// `T` on the projects part (or the jump box's `toolchains for <project>`): the
    /// selected project's toolchains box.
    Toolchains,
    /// The jump box's `contexts`: this computer's contexts (view, edit, add, remove).
    Contexts,
    Search,
    Keys,
    Jump,
    Quit,
    /// Start the server of the board's computer.
    StartServer,
    /// Open the MCP panel.
    Mcp,
    /// `C` on the projects part, or the jump box's `add computer`: the form that checks
    /// and saves one.
    AddComputer,
    /// The jump box's `remove computer <name>`: asks, then takes it off the list.
    RemoveComputer(String),
    Click(Hit),
    DoubleClick(Hit),
    Scroll(Part, i32),
    /// A card dropped on a lane: ticket id, lane index.
    Drag(String, usize),
    /// An edge dragged to a new size, in per-mille of its span.
    Resize(Edge, u16),
    /// The button went up after a resize: save the sizes.
    ResizeEnd,
}

/// What a key needs to know about the screen.
#[derive(Debug, Clone, Copy)]
pub struct KeyCtx {
    pub focus: Part,
    pub zoomed: bool,
    /// Every key goes to the session pane.
    pub in_session: bool,
    /// `t` acts on a ticket that is blocked on the GitHub token.
    pub token_blocked: bool,
    /// The left part is on a project row whose token is expiring or not recorded.
    pub token_project: bool,
}

/// Every bound key and what it does, for the `?` overlay.
pub const KEYS: &[(&str, &str)] = &[
    (
        "j / k, ↓ / ↑",
        "move down / up in the focused part (the agents view: agent)",
    ),
    (
        "h / l, ← / →",
        "previous / next lane of the board (not in the agents view)",
    ),
    ("J / K", "next / previous project"),
    ("D", "on the projects part: remove the project (asks first)"),
    (
        "C",
        "on the projects part: add a computer (checks it over ssh, then saves it)",
    ),
    (
        "T",
        "on the projects part: the project's toolchains (space toggles, enter saves)",
    ),
    ("tab", "next agent"),
    (
        "ctrl-h/j/k/l",
        "focus the part to the left / below / above / right",
    ),
    ("n", "next ticket that needs you"),
    ("enter", "open the ticket, or answer its question"),
    (":q + enter", "quit"),
    (
        "N",
        "new ticket (on the board) / new project (on the projects part)",
    ),
    (
        "R",
        "refresh the Claude setup (skills, plugins, CLAUDE.md) in the project's sandboxes",
    ),
    (
        "H / L",
        "move the card to the previous / next lane (not in the agents view)",
    ),
    (
        "e",
        "edit the ticket; on a project, its playbook in your editor",
    ),
    ("o", "open the ticket's pull request in the browser"),
    ("O", "open the project's repository page in the browser"),
    ("Q", "queue the selected ticket (on the board)"),
    ("u", "unqueue the ticket"),
    (
        "[ / - / = / ]",
        "hide or show the left part / board / agents / details",
    ),
    ("z", "zoom the focused part (z or esc goes back)"),
    ("esc", "leave zoom"),
    (
        "enter/i",
        "agents view: go into the selected agent's session (ctrl-] leaves)",
    ),
    ("ctrl-]", "leave the agent's session"),
    ("p", "hand the session back to the pipeline (/next)"),
    ("a", "toggle ask before each step"),
    (
        "t",
        "shell in the ticket's worktree (tmux); on a token-blocked ticket, the token box",
    ),
    ("/", "search"),
    ("?", "this list"),
    (": or cmd-k", "jump box: a ticket, a project or a command"),
    (
        "ctrl-\\",
        "voice: mute or open the microphone, anywhere (set up with millhouse voice setup)",
    ),
    ("S", "start the board's server (when it is not running)"),
    (
        "A",
        "the agents' Claude token: check it again (r) or paste a new one",
    ),
    ("M", "the MCP panel: status, register, osh start and stop"),
    ("q", "quit"),
];

/// The key that adds a new line in the answer box in this terminal:
/// `shift-enter` where the terminal reports it (the keyboard enhancement or, in tmux,
/// modifyOtherKeys is on), else
/// `alt-enter` (which always works; most terminals send shift-enter as a plain enter).
pub fn newline_key(shift_enter: bool) -> &'static str {
    if shift_enter {
        "shift-enter"
    } else {
        "alt-enter"
    }
}

/// [`KEYS`] with the new-line key of this terminal after the `enter` row, for the `?`
/// overlay.
pub fn keys(shift_enter: bool) -> Vec<(&'static str, &'static str)> {
    let mut v = KEYS.to_vec();
    let at = v
        .iter()
        .position(|(k, _)| *k == "enter")
        .map_or(v.len(), |i| i + 1);
    v.insert(at, (newline_key(shift_enter), "new line in the answer box"));
    v
}

/// The action of a key press, if it is bound.
pub fn key_action(k: KeyEvent, ctx: KeyCtx) -> Option<Action> {
    use Action::*;
    if k.kind == KeyEventKind::Release {
        return None;
    }
    let m = k.modifiers;
    if ctx.in_session {
        // ctrl-] arrives as `]` with control, or as the legacy byte 0x1d (`5` with control)
        let leave = (m.contains(KeyModifiers::CONTROL)
            && matches!(k.code, KeyCode::Char(']' | '5')))
            || k.code == KeyCode::Char('\u{1d}');
        return Some(if leave { LeaveSession } else { SessionKey(k) });
    }
    if m.contains(KeyModifiers::CONTROL) {
        let only = m == KeyModifiers::CONTROL;
        return match k.code {
            KeyCode::Char('h') if only => Some(FocusPart(Dir::Left)),
            KeyCode::Char('j') if only => Some(FocusPart(Dir::Down)),
            KeyCode::Char('k') if only => Some(FocusPart(Dir::Up)),
            KeyCode::Char('l') if only => Some(FocusPart(Dir::Right)),
            KeyCode::Char('c') if only => Some(Quit),
            _ => None,
        };
    }
    if m.intersects(KeyModifiers::ALT | KeyModifiers::SUPER | KeyModifiers::META) {
        return None;
    }
    let on_live = ctx.focus == Part::Live;
    match k.code {
        // the agents view's: the next agent
        KeyCode::Tab if on_live => Some(NextTab),
        KeyCode::Tab => None,
        KeyCode::Enter if on_live => Some(EnterSession),
        KeyCode::Enter if ctx.focus == Part::Details => Some(StepEnter),
        KeyCode::Enter => Some(Open),
        KeyCode::Esc => ctx.zoomed.then_some(Zoom),
        // the arrows are `j/k/h/l`; with shift (or ctrl, above) they stay unbound
        KeyCode::Down if m.is_empty() => Some(Move(Dir::Down)),
        KeyCode::Up if m.is_empty() => Some(Move(Dir::Up)),
        // the agents view has no lanes
        KeyCode::Left | KeyCode::Right if on_live => None,
        KeyCode::Left if m.is_empty() => Some(Lane(Dir::Left)),
        KeyCode::Right if m.is_empty() => Some(Lane(Dir::Right)),
        KeyCode::Char(c) => Some(match c {
            'j' => Move(Dir::Down),
            'k' => Move(Dir::Up),
            // the agents view has no lanes
            'h' | 'l' if on_live => return None,
            'h' => Lane(Dir::Left),
            'l' => Lane(Dir::Right),
            'J' => Project(Dir::Down),
            'K' => Project(Dir::Up),
            'n' => NextNeedsYou,
            'i' if on_live => EnterSession,
            // `N` is "new" for the focused part: a ticket on the board, a project on the
            // projects part, nothing elsewhere
            'N' if ctx.focus == Part::Board => NewTicket,
            'N' if ctx.focus == Part::Left => NewProject,
            'R' => RefreshAgents,
            'D' if ctx.focus == Part::Left => RemoveProject,
            'C' if ctx.focus == Part::Left => AddComputer,
            'T' if ctx.focus == Part::Left => Toolchains,
            // the agents view's keys are its own: `H`/`L` move cards from the other parts only
            'H' | 'L' if on_live => return None,
            'H' => MoveCard(Dir::Left),
            'L' => MoveCard(Dir::Right),
            'p' => HandBack,
            'a' => ToggleAskBefore,
            'o' => OpenPr,
            'O' => OpenRepo,
            'e' if ctx.focus == Part::Left => EditPlaybook,
            'e' => Edit,
            // `Q` queues the board's selected ticket; `q` quits
            'Q' if ctx.focus == Part::Board => Queue,
            'u' => Unqueue,
            '[' => Hide(Part::Left),
            '-' => Hide(Part::Board),
            ']' => Hide(Part::Details),
            '=' => Hide(Part::Live),
            'z' => Zoom,
            't' if ctx.token_blocked || ctx.token_project => TokenDialog,
            't' => Shell,
            '/' => Search,
            '?' => Keys,
            ':' | CMD_K => Jump,
            'q' => Quit,
            'S' => StartServer,
            'A' => ClaudeToken,
            'M' => Mcp,
            _ => return None,
        }),
        _ => None,
    }
}

/// Mouse state between events: the last click (for double clicks) and a press that may become a drag.
#[derive(Debug, Default)]
pub struct Mouse {
    last: Option<(Instant, u16, u16)>,
    /// The card pressed: its ticket, its lane, the cell pressed and the pointer's offset
    /// from the card's top-left.
    pressed: Option<Press>,
    /// The card being dragged, once the pointer is more than one cell from where it was pressed.
    dragging: Option<CardDrag>,
    /// The edge being dragged, with the span its fraction is measured over (start, len) and
    /// how far the drawn border was from the pointer at the press.
    resizing: Option<(Edge, u16, u16, i32)>,
}

#[derive(Debug, Clone)]
struct Press {
    id: String,
    lane: Option<usize>,
    at: (u16, u16),
    grab: (u16, u16),
}

/// A card being dragged on the board, for the view to draw.
#[derive(Debug, Clone, PartialEq)]
pub struct CardDrag {
    pub id: String,
    /// Lane the card was pressed in.
    pub from: Option<usize>,
    /// Pointer now.
    pub x: u16,
    pub y: u16,
    /// Pointer's offset from the card's top-left at the press.
    pub grab: (u16, u16),
    /// Lane under the pointer now.
    pub over: Option<usize>,
}

fn lane_at(h: &HitMap, x: u16, y: u16) -> Option<usize> {
    h.items.iter().rev().find_map(|(r, hit)| match hit {
        Hit::Lane(i) if x >= r.x && x < r.right() && y >= r.y && y < r.bottom() => Some(*i),
        _ => None,
    })
}

fn part_at(h: &HitMap, x: u16, y: u16) -> Option<Part> {
    h.items.iter().rev().find_map(|(r, hit)| match hit {
        Hit::Part(p) if x >= r.x && x < r.right() && y >= r.y && y < r.bottom() => Some(*p),
        _ => None,
    })
}

impl Mouse {
    /// Whether an edge is being dragged: the pointer then belongs to the drag, wherever it is.
    pub fn resizing(&self) -> bool {
        self.resizing.is_some()
    }

    /// Whether a card is pressed (and maybe dragged): the pointer then belongs to the board.
    pub fn holding_card(&self) -> bool {
        self.pressed.is_some()
    }

    /// The card being dragged, if any.
    pub fn card_drag(&self) -> Option<&CardDrag> {
        self.dragging.as_ref()
    }

    /// Drops the drag and the press: the next release moves nothing.
    pub fn cancel_drag(&mut self) {
        self.dragging = None;
        self.pressed = None;
    }

    pub fn event(&mut self, e: MouseEvent, hits: &HitMap, now: Instant) -> Option<Action> {
        let (x, y) = (e.column, e.row);
        match e.kind {
            // a motion with no button down: the button went up where we did not see it
            MouseEventKind::Moved => {
                self.cancel_drag();
                None
            }
            MouseEventKind::ScrollDown => part_at(hits, x, y).map(|p| Action::Scroll(p, 1)),
            MouseEventKind::ScrollUp => part_at(hits, x, y).map(|p| Action::Scroll(p, -1)),
            MouseEventKind::Down(MouseButton::Left) => {
                self.pressed = None;
                self.dragging = None;
                self.resizing = None;
                let hit = hits.at(x, y)?.clone();
                if let Hit::Edge {
                    edge,
                    start,
                    len,
                    at,
                } = hit
                {
                    let pos = if edge == Edge::Board { y } else { x };
                    self.resizing = Some((edge, start, len, i32::from(at) - i32::from(pos)));
                    return None;
                }
                let double = self.last.is_some_and(|(t, lx, ly)| {
                    (lx, ly) == (x, y) && now.duration_since(t) < DOUBLE_CLICK
                });
                self.last = if double { None } else { Some((now, x, y)) };
                if let Hit::Ticket(id) = &hit {
                    let card = hits.area_of(&hit).unwrap_or_default();
                    self.pressed = Some(Press {
                        id: id.clone(),
                        lane: lane_at(hits, x, y),
                        at: (x, y),
                        grab: (x.saturating_sub(card.x), y.saturating_sub(card.y)),
                    });
                }
                Some(match hit {
                    Hit::HideKey(p) => Action::Hide(p),
                    h if double => Action::DoubleClick(h),
                    h => Action::Click(h),
                })
            }
            MouseEventKind::Drag(MouseButton::Left) => {
                let Some((edge, start, len, offset)) = self.resizing else {
                    let p = self.pressed.as_ref()?;
                    // a one-cell wobble during a click is not a drag
                    let far = x.abs_diff(p.at.0) > 1 || y.abs_diff(p.at.1) > 1;
                    if self.dragging.is_some() || far {
                        self.dragging = Some(CardDrag {
                            id: p.id.clone(),
                            from: p.lane,
                            x,
                            y,
                            grab: p.grab,
                            over: lane_at(hits, x, y),
                        });
                    }
                    return None;
                };
                let pos = if edge == Edge::Board { y } else { x };
                // where the border goes, so it stays under the pointer as it was grabbed
                let border = i32::from(pos) + offset;
                let along = match edge {
                    Edge::Details => i32::from(start) + i32::from(len) - border,
                    _ => border + 1 - i32::from(start),
                }
                .clamp(0, i32::from(len)) as u32;
                let len = u32::from(len.max(1));
                let permille = (along * 1000 + len / 2) / len;
                Some(Action::Resize(edge, permille as u16))
            }
            MouseEventKind::Up(MouseButton::Left) => {
                if self.resizing.take().is_some() {
                    return Some(Action::ResizeEnd);
                }
                self.dragging = None;
                let p = self.pressed.take()?;
                let to = lane_at(hits, x, y)?;
                (Some(to) != p.lane).then_some(Action::Drag(p.id, to))
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests;
