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
    /// Hide or show a part. The Live part cannot be hidden. Hiding the focused part
    /// moves focus to the Board (or Live when the Board is the one hidden).
    pub fn toggle(&mut self, p: Part) {
        if p == Part::Live {
            return;
        }
        if !self.hidden.remove(&p) {
            self.hidden.insert(p);
            if self.zoom == Some(p) {
                self.zoom = None;
            }
            if self.focus == p {
                self.focus = if p == Part::Board {
                    Part::Live
                } else {
                    Part::Board
                };
            }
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
    fn live_part_cannot_be_hidden() {
        let mut l = Layout::default();
        l.toggle(Part::Live);
        assert!(l.visible(Part::Live));
        l.toggle(Part::Left);
        assert!(!l.visible(Part::Left));
        l.toggle(Part::Left);
        assert!(l.visible(Part::Left));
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
}
