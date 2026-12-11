//! Waits between reconnect attempts, shared by the terminal app's streams and the ssh
//! tunnels.

use std::time::Duration;

/// Waits between reconnect attempts: `delays[n]` before the (n+1)th, the last one for
/// every later attempt. Reset by a successful connection.
#[derive(Debug, Clone)]
pub struct Backoff {
    delays: Vec<Duration>,
    /// A stream that sends nothing (not even the server's keep-alive comment) for this
    /// long is dropped and reopened.
    pub idle: Duration,
}

impl Backoff {
    pub fn new(delays: Vec<Duration>) -> Backoff {
        let delays = if delays.is_empty() {
            vec![Duration::from_secs(1)]
        } else {
            delays
        };
        Backoff {
            delays,
            idle: Duration::from_secs(60),
        }
    }

    pub fn delay(&self, attempt: usize) -> Duration {
        self.delays[attempt.min(self.delays.len() - 1)]
    }
}

impl Default for Backoff {
    /// 1, 2, 4, 8, then 10 seconds.
    fn default() -> Self {
        Backoff::new([1, 2, 4, 8, 10].map(Duration::from_secs).to_vec())
    }
}
