//! Watch the ticket folder and announce changes on the live-events channel.

use crate::store::Store;
use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use std::sync::mpsc::{self, RecvTimeoutError};
use tokio::sync::broadcast;

/// Quiet period after the last event before the folder is synced.
pub const DEBOUNCE: std::time::Duration = std::time::Duration::from_millis(150);

/// Watch the store's folder (recursively). After [`DEBOUNCE`] of quiet following any
/// create, modify or remove event, run `store.sync_external()` and send `()` on `tx`.
/// The sync waits for the quiet period so a file an editor writes in place is not read
/// mid-write. The caller keeps the returned watcher alive; dropping it stops the
/// debounce thread.
pub fn watch(store: Store, tx: broadcast::Sender<()>) -> notify::Result<RecommendedWatcher> {
    let (events, quiet) = mpsc::channel::<()>();
    let mut watcher = notify::recommended_watcher(move |res: notify::Result<Event>| {
        if let Ok(ev) = res
            && matches!(
                ev.kind,
                EventKind::Create(_) | EventKind::Modify(_) | EventKind::Remove(_)
            )
        {
            let _ = events.send(());
        }
    })?;
    watcher.watch(store.dir(), RecursiveMode::Recursive)?;
    // A plain thread: `sync_external` takes a lock and does blocking file I/O.
    std::thread::spawn(move || {
        // Ends when the watcher (and with it the event sender) is dropped.
        while quiet.recv().is_ok() {
            loop {
                match quiet.recv_timeout(DEBOUNCE) {
                    Ok(()) => {}
                    Err(RecvTimeoutError::Timeout) => break,
                    Err(RecvTimeoutError::Disconnected) => return,
                }
            }
            store.sync_external();
            // No subscribers is fine.
            let _ = tx.send(());
        }
    });
    Ok(watcher)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::NewTicket;
    use std::time::Duration;
    use tokio::time::timeout;

    fn new(title: &str) -> NewTicket {
        NewTicket {
            title: title.into(),
            project: "p".into(),
            tags: vec![],
            description: "desc\n".into(),
            priority: None,
        }
    }

    fn setup() -> (
        tempfile::TempDir,
        Store,
        broadcast::Sender<()>,
        broadcast::Receiver<()>,
        RecommendedWatcher,
    ) {
        let d = tempfile::tempdir().unwrap();
        let s = Store::open(
            d.path().join("tickets"),
            d.path().join("ticket-numbers.toml"),
            1000,
        )
        .unwrap();
        let (tx, rx) = broadcast::channel(64);
        let w = watch(s.clone(), tx.clone()).unwrap();
        (d, s, tx, rx, w)
    }

    fn hand_logged(s: &Store, id: &str) -> usize {
        s.get(id)
            .unwrap()
            .history
            .iter()
            .filter(|h| h.text.starts_with("edited by hand"))
            .count()
    }

    #[tokio::test]
    async fn store_write_triggers_a_change_event() {
        let (_d, s, _tx, mut rx, _w) = setup();
        let t = s.create(new("a"), "me").unwrap();
        timeout(Duration::from_secs(3), rx.recv())
            .await
            .expect("no event within 3 s")
            .unwrap();
        assert_eq!(hand_logged(&s, &t.id), 0);
        assert_eq!(s.get(&t.id).unwrap().history.len(), 1);
    }

    #[tokio::test]
    async fn hand_edit_triggers_a_change_event_and_a_history_entry() {
        let (_d, s, _tx, mut rx, _w) = setup();
        let t = s.create(new("a"), "me").unwrap();
        timeout(Duration::from_secs(3), rx.recv())
            .await
            .unwrap()
            .unwrap();
        let mut edited = s.get(&t.id).unwrap();
        edited.tags = vec!["x".into()];
        std::fs::write(
            s.dir().join(format!("{}.md", t.id)),
            edited.render().unwrap(),
        )
        .unwrap();
        timeout(Duration::from_secs(5), async {
            while hand_logged(&s, &t.id) == 0 {
                rx.recv().await.unwrap();
            }
        })
        .await
        .expect("hand edit never logged");
        assert_eq!(hand_logged(&s, &t.id), 1);
    }

    #[tokio::test]
    async fn burst_of_writes_collapses_to_few_events() {
        let (_d, s, _tx, mut rx, _w) = setup();
        for i in 0..10 {
            s.create(new(&format!("t{i}")), "me").unwrap();
        }
        timeout(Duration::from_secs(3), rx.recv())
            .await
            .unwrap()
            .unwrap();
        let mut n = 1;
        while timeout(Duration::from_millis(800), rx.recv()).await.is_ok() {
            n += 1;
        }
        assert!(n <= 3, "{n} events for one burst");
    }

    #[tokio::test]
    async fn sync_does_not_loop() {
        let (_d, s, _tx, mut rx, _w) = setup();
        let t = s.create(new("a"), "me").unwrap();
        let mut edited = s.get(&t.id).unwrap();
        edited.tags = vec!["x".into()];
        std::fs::write(
            s.dir().join(format!("{}.md", t.id)),
            edited.render().unwrap(),
        )
        .unwrap();
        // Drain until the watcher has been quiet for 1 s; that must happen within 6 s.
        timeout(Duration::from_secs(6), async {
            loop {
                if timeout(Duration::from_secs(1), rx.recv()).await.is_err() {
                    break;
                }
            }
        })
        .await
        .expect("events kept coming: the sync feeds itself");
        assert_eq!(hand_logged(&s, &t.id), 1);
    }
}
