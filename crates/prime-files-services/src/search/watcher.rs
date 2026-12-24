use anyhow::Result;
use notify::{EventKind, RecursiveMode, Watcher};
use notify::event::{AccessKind, AccessMode};
use notify_debouncer_mini::{Config, DebounceEventResult, Debouncer, new_debouncer_opt};
use std::path::{Path, PathBuf};
use std::time::Duration;
// `notify` / `notify-debouncer-mini` are runtime-agnostic (they drive their own
// std::thread). The debounce callback runs on that thread, so it forwards
// batches over an `async-channel` sender with the blocking `send_blocking`
// (async-runtime.md §2/§4).
use async_channel::Sender;

// The mini debouncer discards the raw event kind. Filter non-mutating access
// before that step: opening a document to index it must not cause another
// indexing pass. Keep write-close, unknown kinds, rescan requests and errors.
struct ChangeWatcher(notify::RecommendedWatcher);

impl Watcher for ChangeWatcher {
    fn new<F: notify::EventHandler>(mut handler: F, config: notify::Config) -> notify::Result<Self> {
        let watcher = notify::RecommendedWatcher::new(
            move |result: notify::Result<notify::Event>| {
                if let Ok(event) = &result
                    && !event.need_rescan()
                    && matches!(
                        event.kind,
                        EventKind::Access(
                            AccessKind::Read | AccessKind::Open(_) |
                            AccessKind::Close(AccessMode::Read | AccessMode::Execute)
                        )
                    )
                {
                    return;
                }
                handler.handle_event(result);
            },
            config,
        )?;
        Ok(Self(watcher))
    }

    fn watch(&mut self, path: &Path, mode: RecursiveMode) -> notify::Result<()> {
        self.0.watch(path, mode)
    }
    fn unwatch(&mut self, path: &Path) -> notify::Result<()> {
        self.0.unwatch(path)
    }
    fn configure(&mut self, config: notify::Config) -> notify::Result<bool> {
        self.0.configure(config)
    }
    fn kind() -> notify::WatcherKind {
        notify::RecommendedWatcher::kind()
    }
}

/// Watches a directory tree and forwards debounced batches of changed paths.
pub struct FileWatcher {
    // Keep debouncer alive
    _debouncer: Debouncer<ChangeWatcher>,
}

impl FileWatcher {
    /// Starts watching `root` recursively, sending debounced change batches on `tx`
    /// with the given debounce `timeout`.
    pub fn new(root: PathBuf, tx: Sender<Vec<PathBuf>>, timeout: Duration) -> Result<Self> {
        // Create debouncer with specified timeout
        let mut debouncer = new_debouncer_opt::<_, ChangeWatcher>(Config::default().with_timeout(timeout), move |res: DebounceEventResult| {
            match res {
                Ok(events) => {
                    let paths: Vec<PathBuf> = events.into_iter().map(|e| e.path).collect();
                    // We run on notify's own thread, so a blocking send is correct here.
                    if let Err(e) = tx.send_blocking(paths) {
                        tracing::warn!("Failed to send watcher events: {}", e);
                        // Receiver dropped, we can't do much.
                    }
                }
                Err(e) => {
                    tracing::warn!("Watcher error: {:?}", e);
                }
            }
        })?;

        debouncer.watcher().watch(&root, RecursiveMode::Recursive)?;

        Ok(Self {
            _debouncer: debouncer,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, thread, time::Instant};

    #[cfg(target_os = "linux")]
    #[test]
    fn reading_an_existing_file_does_not_trigger_reindexing() {
        let dir = tempfile::tempdir().unwrap();
        let note = dir.path().join("note.txt");
        fs::write(&note, "unchanged").unwrap();
        let (tx, rx) = async_channel::bounded(32);
        let _watcher = FileWatcher::new(dir.path().to_path_buf(), tx, Duration::from_millis(100)).unwrap();
        assert_eq!(fs::read_to_string(&note).unwrap(), "unchanged");
        thread::sleep(Duration::from_millis(700));
        let mut observed = Vec::new();
        while let Ok(paths) = rx.try_recv() { observed.extend(paths); }
        assert!(observed.is_empty(), "read-only open produced reindex paths: {observed:?}");
    }

    #[test]
    fn actual_content_write_still_triggers_reindexing() {
        let dir = tempfile::tempdir().unwrap();
        let note = dir.path().join("note.txt");
        fs::write(&note, "before").unwrap();
        let (tx, rx) = async_channel::bounded(32);
        let _watcher = FileWatcher::new(dir.path().to_path_buf(), tx, Duration::from_millis(100)).unwrap();
        fs::write(&note, "after").unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if let Ok(paths) = rx.try_recv() {
                if paths.iter().any(|p| p == &note) { return; }
            }
            thread::sleep(Duration::from_millis(20));
        }
        panic!("content write was not reported");
    }
}
