//! Images added to the message box: a pasted or typed path to an image file (dragging a
//! file into the terminal pastes its path) becomes an image chip.

use crate::images::{ImageIn, MAX_IMAGE_BYTES, MAX_IMAGES, image_name, image_type, size_text};
use crate::live::ImageNote;
use std::path::{Path, PathBuf};

/// An image in the message box, read from a file on this computer.
#[derive(Debug, Clone, PartialEq)]
pub struct Chip {
    pub name: String,
    pub media_type: &'static str,
    pub data: Vec<u8>,
}

impl Chip {
    /// What the box shows for it: `[image: name]`.
    pub fn label(&self) -> String {
        format!("[image: {}]", self.name)
    }

    /// As the server takes it.
    pub fn to_api(&self) -> ImageIn {
        use base64::Engine;
        ImageIn {
            name: Some(self.name.clone()),
            media_type: Some(self.media_type.to_string()),
            data: base64::engine::general_purpose::STANDARD.encode(&self.data),
        }
    }

    /// As a sent message row shows it.
    pub fn note(&self) -> ImageNote {
        ImageNote {
            name: self.name.clone(),
            bytes: self.data.len() as u64,
        }
    }
}

const IMAGE_EXTS: [&str; 5] = ["png", "jpg", "jpeg", "gif", "webp"];

/// The words of `s` as a shell would split a dragged path: blanks separate, `\` escapes
/// the next character, and '…' or "…" quote. `None` for an unclosed quote.
fn words(s: &str) -> Option<Vec<String>> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut started = false;
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => {
                cur.push(chars.next()?);
                started = true;
            }
            '\'' | '"' => {
                started = true;
                loop {
                    match chars.next()? {
                        q if q == c => break,
                        '\\' if c == '"' => cur.push(chars.next()?),
                        x => cur.push(x),
                    }
                }
            }
            c if c.is_whitespace() => {
                if started {
                    out.push(std::mem::take(&mut cur));
                    started = false;
                }
            }
            c => {
                cur.push(c);
                started = true;
            }
        }
    }
    if started {
        out.push(cur);
    }
    Some(out)
}

/// `file:///a%20b.png` as a path; `%XX` escapes decoded.
fn from_file_url(w: &str) -> Option<String> {
    let rest = w.strip_prefix("file://")?;
    let bytes = rest.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).ok()?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// The image files `s` names, when it is nothing but one or more paths (absolute, `~/`
/// or a `file://` URL) to existing files with an image extension: what a paste or a drag
/// of image files gives. `None` for any other text.
pub fn image_paths(s: &str, home: Option<&Path>) -> Option<Vec<PathBuf>> {
    let ws = words(s.trim())?;
    if ws.is_empty() {
        return None;
    }
    ws.iter()
        .map(|w| {
            let w = from_file_url(w).unwrap_or_else(|| w.clone());
            let p = match w.strip_prefix("~/") {
                Some(rest) => home?.join(rest),
                None => PathBuf::from(&w),
            };
            let ext = p.extension()?.to_str()?.to_ascii_lowercase();
            (p.is_absolute() && IMAGE_EXTS.contains(&ext.as_str()) && p.is_file()).then_some(p)
        })
        .collect()
}

/// Read the image at `path` as a chip: at most [`MAX_IMAGE_BYTES`], a PNG, JPEG, GIF or
/// WebP file by its bytes.
pub fn read_chip(path: &Path) -> Result<Chip, String> {
    let name = image_name(path.file_name().and_then(|n| n.to_str()), 1);
    let len = std::fs::metadata(path)
        .map_err(|e| format!("{name}: {e}"))?
        .len();
    if len > MAX_IMAGE_BYTES as u64 {
        return Err(format!(
            "{name} is {}; an image is at most {} KB",
            size_text(len),
            MAX_IMAGE_BYTES / 1024
        ));
    }
    let data = std::fs::read(path).map_err(|e| format!("{name}: {e}"))?;
    let media_type =
        image_type(&data).ok_or_else(|| format!("{name} is not a PNG, JPEG, GIF or WebP image"))?;
    Ok(Chip {
        name,
        media_type,
        data,
    })
}

/// Add the images at `paths` to `chips`, at most [`MAX_IMAGES`] in all; the first
/// error stops it.
pub fn add_chips(chips: &mut Vec<Chip>, paths: &[PathBuf]) -> Result<(), String> {
    for p in paths {
        if chips.len() >= MAX_IMAGES {
            return Err(format!("a message carries at most {MAX_IMAGES} images"));
        }
        chips.push(read_chip(p)?);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(dir: &Path, name: &str) -> PathBuf {
        let p = dir.join(name);
        std::fs::write(&p, crate::images::sample_png(4, 3, false)).unwrap();
        p
    }

    #[test]
    fn a_pasted_or_dragged_path_names_image_files() {
        let d = tempfile::tempdir().unwrap();
        let a = png(d.path(), "a b.png");
        let c = png(d.path(), "c.JPG");
        let ds = d.path().display().to_string();
        // A drag escapes blanks, or quotes the path.
        for s in [
            format!("{}/a\\ b.png", ds),
            format!("'{}/a b.png'", ds),
            format!(" \"{}/a b.png\"\n", ds),
            format!("file://{}/a%20b.png", ds),
        ] {
            assert_eq!(image_paths(&s, None), Some(vec![a.clone()]), "{s}");
        }
        assert_eq!(
            image_paths(&format!("{ds}/a\\ b.png {ds}/c.JPG"), None),
            Some(vec![a.clone(), c])
        );
        let home = d.path();
        assert_eq!(image_paths("~/a\\ b.png", Some(home)), Some(vec![a]));
        // Anything else is text.
        for s in [
            "look at this".to_string(),
            format!("see {ds}/c.JPG"),
            format!("{ds}/missing.png"),
            "relative.png".to_string(),
            format!("'{ds}/a b.png"),
            String::new(),
        ] {
            assert_eq!(image_paths(&s, Some(home)), None, "{s}");
        }
        std::fs::write(d.path().join("notes.txt"), "x").unwrap();
        assert_eq!(image_paths(&format!("{ds}/notes.txt"), None), None);
    }

    #[test]
    fn a_chip_is_read_and_checked() {
        let d = tempfile::tempdir().unwrap();
        let p = png(d.path(), "shot.png");
        let c = read_chip(&p).unwrap();
        assert_eq!(c.label(), "[image: shot.png]");
        assert_eq!(c.media_type, "image/png");
        assert_eq!(c.note().bytes, c.data.len() as u64);
        let api = c.to_api();
        assert_eq!(api.media_type.as_deref(), Some("image/png"));
        assert_eq!(crate::images::check_images(&[api]).unwrap()[0].data, c.data);
        let fake = d.path().join("fake.png");
        std::fs::write(&fake, "not an image").unwrap();
        assert_eq!(
            read_chip(&fake).unwrap_err(),
            "fake.png is not a PNG, JPEG, GIF or WebP image"
        );
        let big = d.path().join("big.png");
        std::fs::write(&big, vec![0u8; MAX_IMAGE_BYTES + 1]).unwrap();
        assert_eq!(
            read_chip(&big).unwrap_err(),
            "big.png is 3.8 MB; an image is at most 3840 KB"
        );
        let mut chips = vec![];
        add_chips(&mut chips, &vec![p.clone(); 4]).unwrap();
        assert_eq!(
            add_chips(&mut chips, &[p]).unwrap_err(),
            "a message carries at most 4 images"
        );
    }
}
