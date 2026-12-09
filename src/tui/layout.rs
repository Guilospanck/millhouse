//! Which parts of the screen are shown, zoomed and focused; remembered in `<home>/tui.toml`.

use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Part {
    Left,
    Board,
    Live,
    Details,
}

/// Every part, in screen order.
pub const ALL: [Part; 4] = [Part::Left, Part::Board, Part::Live, Part::Details];

/// Saved part sizes, in per-mille: `left` and `details` of the main width, `board` of the
/// middle height. `None` is the built-in size.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Sizes {
    pub left: Option<u16>,
    pub details: Option<u16>,
    pub board: Option<u16>,
}

/// A draggable edge between two parts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Edge {
    Left,
    Details,
    Board,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Layout {
    pub hidden: BTreeSet<Part>,
    pub zoom: Option<Part>,
    pub focus: Part,
    pub sizes: Sizes,
}

impl Default for Layout {
    fn default() -> Layout {
        Layout {
            hidden: BTreeSet::new(),
            zoom: None,
            focus: Part::Board,
            sizes: Sizes::default(),
        }
    }
}

/// What is saved: the hidden parts and the sizes.
#[derive(Serialize, Deserialize, Default)]
struct File {
    #[serde(default)]
    hidden: Vec<Part>,
    #[serde(default)]
    sizes: Sizes,
}

impl Layout {
    /// Hide or show a part; every part, the agents part (Live) included, can be hidden, but
    /// never the last one on screen. Hiding the focused part moves focus to a visible part
    /// (Board, then Live, Left, Details). While a part is zoomed, pressing another part's
    /// key leaves the zoom and shows exactly the zoomed part and that one (a tiling window
    /// manager), with focus on the part just pressed.
    pub fn toggle(&mut self, p: Part) {
        if let Some(z) = self.zoom
            && p != z
        {
            self.zoom = None;
            self.hidden = ALL.into_iter().filter(|q| *q != z && *q != p).collect();
            self.focus = p;
            return;
        }
        if self.hidden.remove(&p) {
            return;
        }
        if ALL.iter().all(|q| *q == p || self.hidden.contains(q)) {
            return; // the last part on screen stays
        }
        self.hidden.insert(p);
        if self.zoom == Some(p) {
            self.zoom = None;
        }
        if self.focus == p
            && let Some(q) = [Part::Board, Part::Live, Part::Left, Part::Details]
                .into_iter()
                .find(|q| self.visible(*q))
        {
            self.focus = q;
        }
    }

    /// Zoom the focused part, or leave zoom.
    pub fn zoom_toggle(&mut self) {
        self.zoom = if self.zoom.is_some() {
            None
        } else {
            Some(self.focus)
        };
    }

    /// Set the size of one edge (per-mille, clamped to 0..=1000).
    pub fn resize(&mut self, e: Edge, permille: u16) {
        let v = Some(permille.min(1000));
        match e {
            Edge::Left => self.sizes.left = v,
            Edge::Details => self.sizes.details = v,
            Edge::Board => self.sizes.board = v,
        }
    }

    /// Back to the default view: everything shown, no zoom, built-in sizes.
    pub fn reset(&mut self) {
        *self = Layout::default();
    }

    pub fn is_default(&self) -> bool {
        self.hidden.is_empty() && self.zoom.is_none() && self.sizes == Sizes::default()
    }

    pub fn visible(&self, p: Part) -> bool {
        !self.hidden.contains(&p)
    }

    /// A missing or unreadable file gives the default layout. The app starts on the
    /// projects part, or on the board when the projects part is hidden.
    pub fn load(home: &Path) -> Layout {
        let mut l = Layout::default();
        if let Ok(text) = std::fs::read_to_string(home.join("tui.toml"))
            && let Ok(f) = toml::from_str::<File>(&text)
        {
            l.hidden = f.hidden.into_iter().filter(|p| *p != Part::Live).collect();
            l.sizes = f.sizes;
        }
        if l.visible(Part::Left) {
            l.focus = Part::Left;
        }
        l
    }

    /// Temp file (mode 0600) then rename.
    pub fn save(&self, home: &Path) -> io::Result<()> {
        let f = File {
            hidden: self.hidden.iter().copied().collect(),
            sizes: self.sizes,
        };
        let text = toml::to_string(&f).map_err(io::Error::other)?;
        let tmp = home.join(format!("tui.toml.tmp{}", std::process::id()));
        let _ = std::fs::remove_file(&tmp);
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp)?;
        let res = file
            .write_all(text.as_bytes())
            .and_then(|_| file.sync_all());
        drop(file);
        if let Err(e) = res.and_then(|_| std::fs::rename(&tmp, home.join("tui.toml"))) {
            let _ = std::fs::remove_file(&tmp);
            return Err(e);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn the_agents_part_hides_like_any_other() {
        let mut l = Layout::default();
        l.toggle(Part::Live);
        assert!(!l.visible(Part::Live));
        l.toggle(Part::Live);
        assert!(l.visible(Part::Live));
    }

    #[test]
    fn the_last_visible_part_cannot_be_hidden() {
        let mut l = Layout::default();
        for p in [Part::Left, Part::Details, Part::Live] {
            l.toggle(p);
        }
        assert_eq!(l.focus, Part::Board);
        l.toggle(Part::Board);
        assert!(l.visible(Part::Board), "nothing would be left on screen");
    }

    #[test]
    fn hiding_the_focused_agents_part_moves_focus_to_a_visible_part() {
        let mut l = Layout {
            focus: Part::Live,
            ..Layout::default()
        };
        l.toggle(Part::Live);
        assert_eq!(l.focus, Part::Board);
    }

    #[test]
    fn layout_round_trips_tui_toml_0600() {
        let d = tempfile::tempdir().unwrap();
        let mut l = Layout::default();
        l.toggle(Part::Details);
        l.toggle(Part::Left);
        l.save(d.path()).unwrap();
        let mode = std::fs::metadata(d.path().join("tui.toml"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
        let back = Layout::load(d.path());
        assert_eq!(back.hidden, l.hidden);
        // the projects part is hidden, so the app starts on the board
        assert_eq!(back.focus, Part::Board);
        // saving again over the existing file works and leaves no temp file
        l.save(d.path()).unwrap();
        assert_eq!(std::fs::read_dir(d.path()).unwrap().count(), 1);
        assert_eq!(
            Layout::load(tempfile::tempdir().unwrap().path()),
            Layout {
                focus: Part::Left,
                ..Layout::default()
            }
        );
    }

    #[test]
    fn the_app_starts_on_the_projects_part() {
        let d = tempfile::tempdir().unwrap();
        assert_eq!(Layout::load(d.path()).focus, Part::Left);
        let mut l = Layout::default();
        l.toggle(Part::Details);
        l.save(d.path()).unwrap();
        assert_eq!(Layout::load(d.path()).focus, Part::Left);
    }

    #[test]
    fn sizes_round_trip_and_old_files_load() {
        let d = tempfile::tempdir().unwrap();
        let mut l = Layout::default();
        l.resize(Edge::Left, 250);
        l.resize(Edge::Board, 600);
        l.save(d.path()).unwrap();
        let back = Layout::load(d.path());
        assert_eq!(
            back.sizes,
            Sizes {
                left: Some(250),
                details: None,
                board: Some(600)
            }
        );
        std::fs::write(d.path().join("tui.toml"), "hidden = [\"details\"]\n").unwrap();
        let old = Layout::load(d.path());
        assert_eq!(old.sizes, Sizes::default());
        assert!(!old.visible(Part::Details));
    }

    #[test]
    fn resize_clamps_and_reset_restores_everything() {
        let mut l = Layout::default();
        l.resize(Edge::Details, 5000);
        assert_eq!(l.sizes.details, Some(1000));
        l.toggle(Part::Left);
        l.zoom = Some(Part::Board);
        assert!(!l.is_default());
        l.reset();
        assert_eq!(l, Layout::default());
        assert!(l.is_default());
    }

    #[test]
    fn zoom_toggles_on_focus() {
        let mut l = Layout::default();
        l.zoom_toggle();
        assert_eq!(l.zoom, Some(Part::Board));
        l.zoom_toggle();
        assert_eq!(l.zoom, None);
    }

    #[test]
    fn showing_a_part_while_zoomed_tiles_it_beside() {
        let mut l = Layout {
            zoom: Some(Part::Live),
            ..Layout::default()
        };
        l.toggle(Part::Left);
        assert_eq!(l.zoom, None);
        assert!(l.visible(Part::Left));
        assert!(l.visible(Part::Live));
        assert!(!l.visible(Part::Board));
        assert!(!l.visible(Part::Details));
        assert_eq!(l.hidden, BTreeSet::from([Part::Board, Part::Details]));
        assert_eq!(l.focus, Part::Left);
        // zoomed on projects, showing the agents part: projects + agents only
        let mut l = Layout {
            zoom: Some(Part::Left),
            focus: Part::Left,
            ..Layout::default()
        };
        l.toggle(Part::Live);
        assert_eq!(l.hidden, BTreeSet::from([Part::Board, Part::Details]));
        assert_eq!(l.focus, Part::Live);
    }

    #[test]
    fn zoomed_board_plus_projects_shows_exactly_those_two() {
        let mut l = Layout {
            zoom: Some(Part::Board),
            ..Layout::default()
        };
        l.toggle(Part::Left);
        assert_eq!(l.zoom, None);
        assert_eq!(
            l.hidden,
            BTreeSet::from([Part::Details, Part::Live]),
            "the agents part is hidden too, so the board keeps its full height"
        );
        assert_eq!(l.focus, Part::Left);
    }

    #[test]
    fn toggle_after_tiling_is_the_normal_toggle() {
        let mut l = Layout {
            zoom: Some(Part::Live),
            ..Layout::default()
        };
        l.toggle(Part::Left);
        // Review Focus 5: a second press on the same key hides it again
        l.toggle(Part::Left);
        assert!(!l.visible(Part::Left));
        assert_eq!(l.zoom, None);
        // the focused part was hidden and the Board is hidden too, so focus goes to Live
        assert_eq!(l.focus, Part::Live);
    }

    #[test]
    fn own_key_while_zoomed_leaves_zoom() {
        let mut l = Layout {
            zoom: Some(Part::Board),
            ..Layout::default()
        };
        l.toggle(Part::Board);
        assert_eq!(l.zoom, None);
        assert!(!l.visible(Part::Board));
        assert_eq!(l.focus, Part::Live);
    }
}
