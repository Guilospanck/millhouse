//! The board page (the built web client): served from a folder on disk, or from the copy
//! compiled into the binary, so an installed `millhouse` needs no checkout.

use axum::Router;
use axum::http::{StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use rust_embed::RustEmbed;
use std::path::PathBuf;
use tower_http::services::{ServeDir, ServeFile};

/// `web/dist` as it was when the binary was built. A release build carries the files; a
/// debug build reads them from this checkout's `web/dist` at run time. Empty when the
/// board was not built (`allow_missing`), and then [`Board::embedded`] gives `None`.
#[derive(RustEmbed)]
#[folder = "web/dist/"]
#[allow_missing = true]
struct Embedded;

/// Where the board page comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Board {
    /// A folder holding `index.html` (absolute).
    Dir(PathBuf),
    /// The copy compiled into the binary.
    Embedded,
}

impl From<PathBuf> for Board {
    fn from(dir: PathBuf) -> Self {
        Board::Dir(dir)
    }
}

impl Board {
    /// The compiled-in board, when this binary was built with one.
    pub fn embedded() -> Option<Board> {
        Embedded::get("index.html").map(|_| Board::Embedded)
    }

    /// Serves the board for every path the router does not handle, with `index.html` for
    /// unknown paths (the client routes them).
    pub fn fallback(self, router: Router) -> Router {
        match self {
            Board::Dir(dir) => {
                let index = dir.join("index.html");
                router.fallback_service(ServeDir::new(dir).fallback(ServeFile::new(index)))
            }
            Board::Embedded => router.fallback(embedded_file),
        }
    }
}

async fn embedded_file(uri: Uri) -> Response {
    let path = uri.path().trim_start_matches('/');
    let (name, file) = match Embedded::get(path).filter(|_| !path.is_empty()) {
        Some(f) => (path, f),
        None => match Embedded::get("index.html") {
            Some(f) => ("index.html", f),
            None => return StatusCode::NOT_FOUND.into_response(),
        },
    };
    let mime = mime_guess::from_path(name).first_or_octet_stream();
    (
        [(header::CONTENT_TYPE, mime.as_ref().to_string())],
        file.data,
    )
        .into_response()
}
