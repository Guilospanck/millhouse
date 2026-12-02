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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Layout {
    pub hidden: BTreeSet<Part>,
    pub zoom: Option<Part>,
    pub focus: Part,
}

impl Default for Layout {
    fn default() -> Layout {
        Layout {
            hidden: BTreeSet::new(),
            zoom: None,
            focus: Part::Board,
        }
    }
}

/// What is saved: only the hidden parts.
#[derive(Serialize, Deserialize, Default)]
struct File {
    #[serde(default)]
    hidden: Vec<Part>,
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

    pub fn visible(&self, p: Part) -> bool {
        !self.hidden.contains(&p)
    }

    /// A missing or unreadable file gives the default layout.
    pub fn load(home: &Path) -> Layout {
        let mut l = Layout::default();
        let Ok(text) = std::fs::read_to_string(home.join("tui.toml")) else {
            return l;
        };
        if let Ok(f) = toml::from_str::<File>(&text) {
            l.hidden = f.hidden.into_iter().filter(|p| *p != Part::Live).collect();
        }
        l
    }

    /// Temp file (mode 0600) then rename.
    pub fn save(&self, home: &Path) -> io::Result<()> {
        let f = File {
            hidden: self.hidden.iter().copied().collect(),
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
        // saving again over the existing file works and leaves no temp file
        l.save(d.path()).unwrap();
        assert_eq!(std::fs::read_dir(d.path()).unwrap().count(), 1);
        assert_eq!(
            Layout::load(tempfile::tempdir().unwrap().path()),
            Layout::default()
        );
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
