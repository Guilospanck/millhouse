//! Make sure this Mac's server is running and recent enough to serve `GET /api/overview`.
//! A server without that route is an older build: it is stopped and started again.
use crate::mcp_admin::{Detached, api_request, detach};
use crate::stop;
use crate::tui::client::{server_port, server_token};
use std::path::Path;
use std::time::Duration;

/// What `ensure_current` needs from the server of this Mac (a fake in tests).
pub trait ServerOps {
    fn running(&self) -> bool;
    /// `Some(true)` on 200, `Some(false)` on 404; `None` for any other status, an error or
    /// no answer in 2 seconds (that server is left alone).
    fn has_overview(&self) -> Option<bool>;
    fn stop(&self) -> Result<(), String>;
    /// Start it in the background; gives the port.
    fn start(&self) -> Result<u16, String>;
}

pub struct RealServerOps<'a> {
    pub home: &'a Path,
}

impl ServerOps for RealServerOps<'_> {
    fn running(&self) -> bool {
        crate::config::server_running(self.home)
    }

    fn has_overview(&self) -> Option<bool> {
        let (port, token) = (server_port(self.home).ok()?, server_token(self.home).ok()?);
        std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .ok()?;
            let reply = rt.block_on(api_request(
                port,
                &token,
                "GET",
                "/api/overview",
                None,
                Duration::from_secs(2),
                4 << 20,
            ));
            match reply {
                Ok((200, _)) => Some(true),
                Ok((404, _)) => Some(false),
                _ => None,
            }
        })
        .join()
        .ok()
        .flatten()
    }

    fn stop(&self) -> Result<(), String> {
        stop::stop(self.home, Duration::from_secs(10), Duration::from_secs(5))
            .map(|_| ())
            .map_err(|e| e.to_string())
    }

    fn start(&self) -> Result<u16, String> {
        match detach(self.home, None, Duration::from_secs(10)).map_err(|e| e.to_string())? {
            Detached::Started { port, .. } | Detached::AlreadyRunning { port } => Ok(port),
            Detached::Failed(r) => Err(r),
        }
    }
}

/// Start the server when it is not running, restart it when it is an older build. Returns
/// the line to print, if any. A server that does not answer is left alone.
pub fn ensure_current(ops: &dyn ServerOps) -> Result<Option<String>, String> {
    if !ops.running() {
        let port = ops.start()?;
        return Ok(Some(format!(
            "started the millhouse server in the background (port {port})"
        )));
    }
    if ops.has_overview() != Some(false) {
        return Ok(None);
    }
    ops.stop()?;
    let port = ops.start()?;
    Ok(Some(format!(
        "restarted the millhouse server in the background (port {port}): the one running was an older version"
    )))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    struct FakeOps {
        running: bool,
        overview: Option<bool>,
        stop: Result<(), String>,
        calls: RefCell<Vec<&'static str>>,
    }

    impl FakeOps {
        fn new(running: bool, overview: Option<bool>) -> Self {
            Self {
                running,
                overview,
                stop: Ok(()),
                calls: RefCell::new(vec![]),
            }
        }
    }

    impl ServerOps for FakeOps {
        fn running(&self) -> bool {
            self.running
        }
        fn has_overview(&self) -> Option<bool> {
            self.overview
        }
        fn stop(&self) -> Result<(), String> {
            self.calls.borrow_mut().push("stop");
            self.stop.clone()
        }
        fn start(&self) -> Result<u16, String> {
            self.calls.borrow_mut().push("start");
            Ok(7001)
        }
    }

    #[test]
    fn a_stopped_server_is_started() {
        let ops = FakeOps::new(false, None);
        assert_eq!(
            ensure_current(&ops),
            Ok(Some(
                "started the millhouse server in the background (port 7001)".into()
            ))
        );
        assert_eq!(*ops.calls.borrow(), ["start"]);
    }

    #[test]
    fn a_current_server_is_left_alone() {
        let ops = FakeOps::new(true, Some(true));
        assert_eq!(ensure_current(&ops), Ok(None));
        assert!(ops.calls.borrow().is_empty());
    }

    #[test]
    fn a_running_older_server_is_stopped_then_started() {
        let ops = FakeOps::new(true, Some(false));
        assert_eq!(
            ensure_current(&ops),
            Ok(Some(
                "restarted the millhouse server in the background (port 7001): the one running was an older version".into()
            ))
        );
        assert_eq!(*ops.calls.borrow(), ["stop", "start"]);
    }

    #[test]
    fn a_server_that_does_not_answer_is_left_alone() {
        let ops = FakeOps::new(true, None);
        assert_eq!(ensure_current(&ops), Ok(None));
        assert!(ops.calls.borrow().is_empty());
    }

    #[test]
    fn a_stop_that_fails_is_reported_and_nothing_is_started() {
        let mut ops = FakeOps::new(true, Some(false));
        ops.stop = Err("x".into());
        assert_eq!(ensure_current(&ops), Err("x".into()));
        assert_eq!(*ops.calls.borrow(), ["stop"]);
    }
}
