//! The server side of a websocket, on tokio-tungstenite directly: the handshake answer
//! and a close that the peer is sure to read.
//!
//! axum's own `WebSocket` hides the connection under it, and a close needs that
//! connection. A socket dropped while bytes from the peer are still unread makes the
//! kernel answer with a TCP reset, and a reset throws away what the peer has not read
//! yet: the close frame and its code. So [`close`] sends the frame, ends the write side
//! and reads off what the peer still sends until the peer closes too.

use axum::body::Body;
use axum::extract::FromRequestParts;
use axum::http::request::Parts;
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode, Version, header};
use axum::response::Response;
use futures_util::SinkExt;
use hyper::upgrade::{OnUpgrade, Upgraded};
use hyper_util::rt::TokioIo;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::handshake::derive_accept_key;
use tokio_tungstenite::tungstenite::protocol::{CloseFrame, Role, WebSocketConfig};
pub use tokio_tungstenite::tungstenite::{Error, Message};

/// A websocket to one client.
pub type Socket = WebSocketStream<TokioIo<Upgraded>>;

/// How long [`close`] waits for the peer to close its side.
const CLOSE_WAIT: Duration = Duration::from_secs(5);
/// How many bytes [`close`] reads off before it gives up on the peer.
const CLOSE_DRAIN: usize = 32 * 1024 * 1024;

/// A websocket handshake (HTTP/1.1, version 13) waiting for its answer.
pub struct Upgrade {
    key: HeaderValue,
    on_upgrade: OnUpgrade,
}

impl<S: Send + Sync> FromRequestParts<S> for Upgrade {
    type Rejection = (StatusCode, &'static str);

    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, Self::Rejection> {
        let bad = |why| (StatusCode::BAD_REQUEST, why);
        if parts.version != Version::HTTP_11 {
            return Err(bad("websocket needs HTTP/1.1"));
        }
        if !header_has(&parts.headers, header::CONNECTION, "upgrade") {
            return Err(bad("`Connection` header has no `upgrade`"));
        }
        if !header_has(&parts.headers, header::UPGRADE, "websocket") {
            return Err(bad("`Upgrade` header is not `websocket`"));
        }
        if !header_has(&parts.headers, header::SEC_WEBSOCKET_VERSION, "13") {
            return Err(bad("`Sec-WebSocket-Version` header is not `13`"));
        }
        let key = parts
            .headers
            .get(header::SEC_WEBSOCKET_KEY)
            .cloned()
            .ok_or(bad("`Sec-WebSocket-Key` header missing"))?;
        let on_upgrade = parts.extensions.remove::<OnUpgrade>().ok_or((
            StatusCode::UPGRADE_REQUIRED,
            "the connection cannot be upgraded",
        ))?;
        Ok(Upgrade { key, on_upgrade })
    }
}

/// Whether one of the header's comma-separated values is `value`, in any case.
fn header_has(headers: &HeaderMap, name: HeaderName, value: &str) -> bool {
    headers.get_all(name).iter().any(|h| {
        h.as_bytes()
            .split(|&b| b == b',')
            .any(|v| v.trim_ascii().eq_ignore_ascii_case(value.as_bytes()))
    })
}

impl Upgrade {
    /// The `101` answer; `serve` gets the socket once the connection is handed over.
    pub fn on_upgrade<F, Fut>(self, config: WebSocketConfig, serve: F) -> Response
    where
        F: FnOnce(Socket) -> Fut + Send + 'static,
        Fut: Future<Output = ()> + Send + 'static,
    {
        let Upgrade { key, on_upgrade } = self;
        tokio::spawn(async move {
            let Ok(upgraded) = on_upgrade.await else {
                return;
            };
            let io = TokioIo::new(upgraded);
            serve(WebSocketStream::from_raw_socket(io, Role::Server, Some(config)).await).await;
        });
        Response::builder()
            .status(StatusCode::SWITCHING_PROTOCOLS)
            .header(header::CONNECTION, "upgrade")
            .header(header::UPGRADE, "websocket")
            .header(
                header::SEC_WEBSOCKET_ACCEPT,
                derive_accept_key(key.as_bytes()),
            )
            .body(Body::empty())
            .expect("static headers and a base64 value")
    }
}

/// Closes with `code` so that the peer reads the close frame: sends it, ends the write
/// side, then reads off whatever the peer still sends (the rest of a refused frame, its
/// own close frame) until the peer closes. Bounded by [`CLOSE_WAIT`] and [`CLOSE_DRAIN`];
/// a peer past either may see a reset instead.
pub async fn close(mut ws: Socket, code: u16) {
    let frame = CloseFrame {
        code: code.into(),
        reason: "".into(),
    };
    let _ = tokio::time::timeout(CLOSE_WAIT, async {
        if ws.send(Message::Close(Some(frame))).await.is_err() {
            return;
        }
        // Under the websocket layer: after a refused frame it reads no further.
        let io = ws.get_mut();
        if io.shutdown().await.is_err() {
            return;
        }
        let mut buf = vec![0; 16 * 1024];
        let mut left = CLOSE_DRAIN;
        while left > 0 {
            match io.read(&mut buf).await {
                Ok(0) | Err(_) => return,
                Ok(n) => left = left.saturating_sub(n),
            }
        }
    })
    .await;
}
