//! Images a message carries (checked and scaled down here), and the answers to a message
//! the owner sends to a ticket's agent.

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::runner::ANSWER_MAX_CHARS;

/// Most images one message carries.
pub const MAX_IMAGES: usize = 4;
/// The largest image, in bytes: its base64 is then at most 5 MiB, the Claude API's limit
/// for one image.
pub const MAX_IMAGE_BYTES: usize = 5 * 1024 * 1024 / 4 * 3;
/// The largest body of a message with images: the most images, each the largest as
/// base64, and room for the text.
pub const MESSAGE_BODY_BYTES: usize = MAX_IMAGES * (MAX_IMAGE_BYTES / 3 * 4) + 64 * 1024;
/// The longest image name kept.
const IMAGE_NAME_CHARS: usize = 100;

/// An image the owner sends with a message: its name and its bytes.
#[derive(Debug, Clone, PartialEq)]
pub struct NewImage {
    pub name: String,
    pub media_type: &'static str,
    pub data: Vec<u8>,
}

/// An image as a client sends it: base64 data, an optional name and media type.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct ImageIn {
    /// A name to show it by, such as its file name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// image/png, image/jpeg, image/gif or image/webp; when given it must match the data.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media_type: Option<String>,
    /// The image file, base64 encoded.
    pub data: String,
}

/// The media type of an image Claude accepts, told by its first bytes (never its name).
pub fn image_type(b: &[u8]) -> Option<&'static str> {
    if b.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if b.starts_with(b"\xff\xd8\xff") {
        Some("image/jpeg")
    } else if b.starts_with(b"GIF87a") || b.starts_with(b"GIF89a") {
        Some("image/gif")
    } else if b.len() >= 12 && &b[..4] == b"RIFF" && &b[8..12] == b"WEBP" {
        Some("image/webp")
    } else {
        None
    }
}

/// The file extension for an image's media type.
pub fn image_ext(media_type: &str) -> &'static str {
    match media_type {
        "image/jpeg" => "jpg",
        "image/gif" => "gif",
        "image/webp" => "webp",
        _ => "png",
    }
}

/// A name to show image `n` (from 1) by: the last part of `name` with control characters
/// removed, at most 100 characters; `image <n>` when nothing is left.
pub fn image_name(name: Option<&str>, n: usize) -> String {
    let base = name.unwrap_or("").rsplit(['/', '\\']).next().unwrap_or("");
    let clean: String = base
        .chars()
        .filter(|c| !c.is_control())
        .take(IMAGE_NAME_CHARS)
        .collect();
    let clean = clean.trim();
    if clean.is_empty() {
        format!("image {n}")
    } else {
        clean.to_string()
    }
}

/// The longest side an image may have: the Claude API refuses a longer one.
pub const MAX_IMAGE_SIDE: u32 = 8000;
/// The long edge a larger image is scaled down to, as Claude Code does: past it the API
/// scales it down anyway, and a session with many images stays small.
pub const IMAGE_LONG_EDGE: u32 = 1568;

/// Decodes and checks a message's images: at most [`MAX_IMAGES`], each valid base64 (ASCII
/// blanks and line breaks are ignored) of a PNG, JPEG, GIF or WebP file (told by its bytes)
/// of at most [`MAX_IMAGE_BYTES`] that decodes whole, no side over [`MAX_IMAGE_SIDE`]; a
/// given media type must match. One with a side over [`IMAGE_LONG_EDGE`] is scaled down
/// to it and encoded again in its own format. It decodes images: call it off the async
/// threads.
pub fn check_images(images: &[ImageIn]) -> Result<Vec<NewImage>, MessageError> {
    use base64::Engine;
    if images.len() > MAX_IMAGES {
        return Err(MessageError::Image(format!(
            "a message carries at most {MAX_IMAGES} images"
        )));
    }
    let mut out = Vec::new();
    for (i, im) in images.iter().enumerate() {
        let n = i + 1;
        let bad = |why: &str| MessageError::Image(format!("image {n}: {why}"));
        let b64: Vec<u8> = im
            .data
            .bytes()
            .filter(|b| !b.is_ascii_whitespace())
            .collect();
        // Its decoded size is at least this, so a huge one is refused before decoding.
        if b64.len() / 4 * 3 > MAX_IMAGE_BYTES + 3 {
            return Err(bad(&too_large()));
        }
        let data = base64::engine::general_purpose::STANDARD
            .decode(&b64)
            .map_err(|_| bad("not valid base64"))?;
        if data.len() > MAX_IMAGE_BYTES {
            return Err(bad(&too_large()));
        }
        let media_type =
            image_type(&data).ok_or_else(|| bad("not a PNG, JPEG, GIF or WebP image"))?;
        if let Some(t) = im.media_type.as_deref()
            && t != media_type
        {
            return Err(bad(&format!("the data is {media_type}, not {t}")));
        }
        let data = fit_image(data, media_type).map_err(|e| bad(&e))?;
        out.push(NewImage {
            name: image_name(im.name.as_deref(), n),
            media_type,
            data,
        });
    }
    Ok(out)
}

/// `data`, an image of `media_type`, decoded whole to tell it is sound; scaled down to a
/// long edge of [`IMAGE_LONG_EDGE`] and encoded again in its format when it is larger
/// (a GIF keeps its first frame), else returned as it is.
fn fit_image(data: Vec<u8>, media_type: &str) -> Result<Vec<u8>, String> {
    use image::{ImageFormat, ImageReader};
    use std::io::Cursor;
    const UNREADABLE: &str = "cannot be read (corrupt or cut short)";
    let format = match media_type {
        "image/jpeg" => ImageFormat::Jpeg,
        "image/gif" => ImageFormat::Gif,
        "image/webp" => ImageFormat::WebP,
        _ => ImageFormat::Png,
    };
    let (w, h) = ImageReader::with_format(Cursor::new(&data), format)
        .into_dimensions()
        .map_err(|_| UNREADABLE.to_string())?;
    if w > MAX_IMAGE_SIDE || h > MAX_IMAGE_SIDE {
        return Err(format!(
            "{w}x{h} px; an image is at most {MAX_IMAGE_SIDE} px a side"
        ));
    }
    let mut reader = ImageReader::with_format(Cursor::new(&data), format);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_IMAGE_SIDE);
    limits.max_image_height = Some(MAX_IMAGE_SIDE);
    limits.max_alloc = Some(512 * 1024 * 1024);
    reader.limits(limits);
    let img = reader.decode().map_err(|_| UNREADABLE.to_string())?;
    if w.max(h) <= IMAGE_LONG_EDGE {
        return Ok(data);
    }
    let img = img.resize(
        IMAGE_LONG_EDGE,
        IMAGE_LONG_EDGE,
        image::imageops::FilterType::Triangle,
    );
    let mut out = Cursor::new(Vec::new());
    let written = match format {
        ImageFormat::Jpeg => image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 85)
            .encode_image(&image::DynamicImage::ImageRgb8(img.to_rgb8())),
        ImageFormat::Png => img.write_to(&mut out, format),
        _ => image::DynamicImage::ImageRgba8(img.to_rgba8()).write_to(&mut out, format),
    };
    written.map_err(|e| format!("cannot be scaled down: {e}"))?;
    let out = out.into_inner();
    if out.len() > MAX_IMAGE_BYTES {
        return Err(format!("{} once scaled down", too_large()));
    }
    Ok(out)
}

/// A PNG of `w` by `h` pixels, plain or of noise (which does not compress); for tests.
#[doc(hidden)]
pub fn sample_png(w: u32, h: u32, noise: bool) -> Vec<u8> {
    let mut seed = 0x2545_f491_u32;
    let img = image::RgbImage::from_fn(w, h, |x, y| {
        if noise {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            let b = seed.to_le_bytes();
            image::Rgb([b[0], b[1], b[2]])
        } else {
            image::Rgb([(x % 256) as u8, (y % 256) as u8, 90])
        }
    });
    let mut out = std::io::Cursor::new(Vec::new());
    img.write_to(&mut out, image::ImageFormat::Png)
        .expect("a PNG encodes");
    out.into_inner()
}

fn too_large() -> String {
    format!("larger than {} KB", MAX_IMAGE_BYTES / 1024)
}

/// `bytes` as a client shows it: `120 KB`, `2.4 MB`.
pub fn size_text(bytes: u64) -> String {
    if bytes < 1024 * 1024 {
        format!("{} KB", bytes.div_ceil(1024))
    } else {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    }
}

/// The name in the `[image: NAME]` text block that came before an image in a message
/// line older versions sent.
pub fn label_name(text: &str) -> Option<&str> {
    text.strip_prefix("[image: ")?.strip_suffix(']')
}

/// An image a message line carries: the file in the sandbox, its media type and name.
#[derive(Debug, Clone, PartialEq)]
pub struct LineImage {
    pub path: String,
    pub media_type: String,
    pub name: String,
}

/// Where a message the owner sent went.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Sent {
    /// Into the running Claude step.
    Sent,
    /// Queued for the next Claude step, or the follow-up that comes next.
    Queued,
    /// It started a follow-up run, or was typed into the session at once (mode `quick`).
    Started,
    /// Queued while the session is busy: typed at its next idle stop.
    Held,
}

#[derive(Debug, Clone, PartialEq)]
pub enum MessageError {
    Empty,
    TooLong,
    /// A message for a sub-agent: they are reached through the session.
    BadAgent,
    /// An image is not one that can be sent, or there are too many.
    Image(String),
    /// The text starts with `<task-notification>`: the session would take it as Claude's
    /// own sub-agent turn, neither steering nor an answer.
    Reserved,
    NeedsYou,
    NoSession,
    Done,
    Unsent(String),
    Store(String),
    /// The ticket's project (named) is being removed.
    Removing(String),
}

impl fmt::Display for MessageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => write!(f, "the message is empty"),
            Self::TooLong => write!(f, "a message is at most {ANSWER_MAX_CHARS} characters"),
            Self::BadAgent => write!(f, "sub-agents are reached through the session"),
            Self::Image(why) => write!(f, "{why}"),
            Self::Reserved => write!(
                f,
                "a message cannot start with <task-notification>: the session takes it as Claude's own"
            ),
            Self::NeedsYou => write!(f, "the agent waits for your answer; use the answer box"),
            Self::NoSession => write!(f, "no agent has worked on this ticket yet; queue it"),
            Self::Done => write!(f, "the ticket is done; its worktree is gone"),
            Self::Unsent(e) => write!(f, "the message was not sent: {e}"),
            Self::Store(e) => write!(f, "{e}"),
            Self::Removing(p) => write!(f, "{}", crate::projects::being_removed(p)),
        }
    }
}

impl std::error::Error for MessageError {}

#[cfg(test)]
mod tests {
    use super::*;

    /// A small PNG: the signature, then filler.
    fn png(len: usize) -> Vec<u8> {
        let mut b = b"\x89PNG\r\n\x1a\n".to_vec();
        b.resize(len, 7);
        b
    }

    #[test]
    fn images_are_told_by_their_bytes() {
        assert_eq!(image_type(&png(20)), Some("image/png"));
        assert_eq!(image_type(b"\xff\xd8\xff\xe0rest"), Some("image/jpeg"));
        assert_eq!(image_type(b"GIF87a.."), Some("image/gif"));
        assert_eq!(image_type(b"RIFF\0\0\0\0WEBPVP8 "), Some("image/webp"));
        assert_eq!(image_type(b"RIFF\0\0\0\0WAVE"), None);
        assert_eq!(image_type(b"%PDF-1.7"), None);
        assert_eq!(image_type(b""), None);
    }

    #[test]
    fn check_images_refuses_what_cannot_be_sent() {
        use base64::Engine;
        let b64 = |b: &[u8]| base64::engine::general_purpose::STANDARD.encode(b);
        let img = |data: String| ImageIn {
            name: Some("/Users/me/Desktop/shot.png".into()),
            media_type: None,
            data,
        };
        let small = sample_png(40, 30, false);
        let ok = check_images(&[img(b64(&small))]).unwrap();
        assert_eq!(ok[0].name, "shot.png");
        assert_eq!(ok[0].media_type, "image/png");
        // Small enough: kept byte for byte.
        assert_eq!(ok[0].data, small);
        let why = |r: Result<Vec<NewImage>, MessageError>| r.unwrap_err().to_string();
        assert_eq!(
            why(check_images(&vec![img(b64(&small)); 5])),
            "a message carries at most 4 images"
        );
        assert_eq!(
            why(check_images(&[img("not base64!".into())])),
            "image 1: not valid base64"
        );
        assert_eq!(
            why(check_images(&[img(b64(&small)), img(b64(b"%PDF-1.7"))])),
            "image 2: not a PNG, JPEG, GIF or WebP image"
        );
        assert_eq!(
            why(check_images(&[img(b64(&png(MAX_IMAGE_BYTES + 1)))])),
            "image 1: larger than 3840 KB"
        );
        let mut wrong = img(b64(&small));
        wrong.media_type = Some("image/jpeg".into());
        assert_eq!(
            why(check_images(&[wrong])),
            "image 1: the data is image/png, not image/jpeg"
        );
        // The base64 of the largest image is 5 MiB, the API's limit.
        assert_eq!(b64(&png(MAX_IMAGE_BYTES)).len(), 5 * 1024 * 1024);
    }

    #[test]
    fn an_image_that_does_not_decode_whole_or_is_too_wide_is_refused() {
        use base64::Engine;
        let b64 = |b: &[u8]| base64::engine::general_purpose::STANDARD.encode(b);
        let why = |b: &[u8]| {
            check_images(&[ImageIn {
                data: b64(b),
                ..Default::default()
            }])
            .unwrap_err()
            .to_string()
        };
        // Only the signature, then filler; and a real one cut short.
        assert_eq!(
            why(&png(100)),
            "image 1: cannot be read (corrupt or cut short)"
        );
        let whole = sample_png(300, 200, true);
        assert_eq!(
            why(&whole[..whole.len() / 2]),
            "image 1: cannot be read (corrupt or cut short)"
        );
        assert_eq!(
            why(&sample_png(8001, 2, false)),
            "image 1: 8001x2 px; an image is at most 8000 px a side"
        );
    }

    #[test]
    fn a_large_image_is_scaled_down_in_its_own_format() {
        use base64::Engine;
        let b64 = |b: &[u8]| base64::engine::general_purpose::STANDARD.encode(b);
        let dims = |b: &[u8]| {
            image::ImageReader::new(std::io::Cursor::new(b))
                .with_guessed_format()
                .unwrap()
                .into_dimensions()
                .unwrap()
        };
        let one = |data: Vec<u8>| {
            check_images(&[ImageIn {
                data: b64(&data),
                ..Default::default()
            }])
            .unwrap()
            .remove(0)
        };
        let big = one(sample_png(3000, 1000, false));
        assert_eq!(big.media_type, "image/png");
        assert_eq!(image_type(&big.data), Some("image/png"));
        assert_eq!(dims(&big.data), (1568, 523));
        // A JPEG stays a JPEG.
        let rgb = image::RgbImage::from_pixel(1000, 2000, image::Rgb([200, 30, 30]));
        let mut jpg = std::io::Cursor::new(Vec::new());
        rgb.write_to(&mut jpg, image::ImageFormat::Jpeg).unwrap();
        let j = one(jpg.into_inner());
        assert_eq!(j.media_type, "image/jpeg");
        assert_eq!(image_type(&j.data), Some("image/jpeg"));
        assert_eq!(dims(&j.data), (784, 1568));
        // At the long edge exactly: untouched.
        let edge = sample_png(1568, 10, false);
        assert_eq!(one(edge.clone()).data, edge);
    }

    #[test]
    fn base64_with_line_breaks_is_taken() {
        use base64::Engine;
        let small = sample_png(20, 20, false);
        let b = base64::engine::general_purpose::STANDARD.encode(&small);
        // As `base64` on Linux wraps it: every 76 characters, and a trailing newline.
        let wrapped: String = b
            .as_bytes()
            .chunks(76)
            .map(|c| format!("{}\r\n", std::str::from_utf8(c).unwrap()))
            .collect();
        let got = check_images(&[ImageIn {
            data: format!(" {wrapped}\t"),
            ..Default::default()
        }])
        .unwrap();
        assert_eq!(got[0].data, small);
    }

    #[test]
    fn image_names_are_short_and_plain() {
        assert_eq!(image_name(Some("C:\\x\\a.png"), 1), "a.png");
        assert_eq!(image_name(Some("a\u{1b}[31m.png"), 1), "a[31m.png");
        assert_eq!(image_name(Some("  "), 2), "image 2");
        assert_eq!(image_name(None, 3), "image 3");
        assert_eq!(image_name(Some(&"x".repeat(300)), 1).len(), 100);
        assert_eq!(size_text(120 * 1024), "120 KB");
        assert_eq!(size_text(1), "1 KB");
        assert_eq!(size_text(2_516_582), "2.4 MB");
        assert_eq!(label_name("[image: a].png]"), Some("a].png"));
    }

    #[test]
    fn errors_read_as_specified() {
        assert_eq!(
            MessageError::TooLong.to_string(),
            "a message is at most 4000 characters"
        );
        assert_eq!(
            MessageError::NoSession.to_string(),
            "no agent has worked on this ticket yet; queue it"
        );
        assert_eq!(
            MessageError::Done.to_string(),
            "the ticket is done; its worktree is gone"
        );
        assert_eq!(
            MessageError::BadAgent.to_string(),
            "sub-agents are reached through the session"
        );
        assert_eq!(
            MessageError::Unsent("x".into()).to_string(),
            "the message was not sent: x"
        );
    }
}
