//! The bar under the listing, as File Pilot's: one field that filters the
//! folder on screen as you type, or — in its subfolder mode (Ctrl+F) —
//! searches the folder and everything under it by name, with results arriving
//! while the walk is still going. No index: it reads the disk, so it finds
//! what is there now, wherever "here" is.

use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{Context, Task, WeakEntity};
use prime_files_core::telemetry::LogErr;
use prime_files_services::fs::listing::FileEntryDto;

use super::ExplorerPane;
use super::types::SearchFileResult;

// Enough for any name search a person reads through; a pattern that matches
// more ("*") stops here instead of filling memory.
const MAX_RESULTS: usize = 20_000;
// Results are handed to the UI in batches, so a fast walk does not re-render
// for every hit and a slow one still shows its first hits at once.
const BATCH: usize = 256;
const FLUSH_EVERY: Duration = Duration::from_millis(80);

/// A running subfolder search.
pub struct DeepSearch {
    pub query: String,
    pub found: usize,
    pub running: bool,
    /// After the count: what the whole-computer search understood and how
    /// old its index is. Empty for other searches.
    pub detail: String,
    run: SearchRun,
    receiver: async_channel::Receiver<Vec<FileEntryDto>>,
    // Dropping the run stops the worker at its next cancellation check.
    _task: Task<()>,
}

impl DeepSearch {
    /// A search for `query` whose hits `task` is delivering.
    pub(crate) fn new(query: String, run: SearchRun, receiver: async_channel::Receiver<Vec<FileEntryDto>>, task: Task<()>) -> Self {
        Self { query, found: 0, running: true, detail: String::new(), run, receiver, _task: task }
    }

    pub(crate) fn same_run(&self, run: &SearchRun, root: &str) -> bool {
        self.run.same_run(run, root)
    }
}

impl Drop for DeepSearch {
    fn drop(&mut self) {
        self.receiver.close();
    }
}

/// Each worker owns a distinct token, even for the same query on the same
/// folder. A queued batch or completion from a retired run can never update
/// the replacement run.
#[derive(Clone)]
pub(crate) struct SearchRun {
    identity: Arc<()>,
    root: String,
}

impl SearchRun {
    pub(crate) fn new(root: String) -> Self {
        Self { identity: Arc::new(()), root }
    }

    fn same_run(&self, run: &Self, root: &str) -> bool {
        Arc::ptr_eq(&self.identity, &run.identity) && self.root == root
    }
}

impl ExplorerPane {
    /// What names are highlighted by: the subfolder search's query or the
    /// filter's, reduced to its literal part when it is a wildcard (`*.png`
    /// highlights `.png`). Empty when nothing is being looked for.
    pub(crate) fn highlight_query(&self) -> String {
        let query = match &self.deep_search {
            Some(search) if self.everything_on() => return super::everything::highlight_term(&search.query),
            Some(search) => search.query.as_str(),
            None if !self.name_filter.trim().is_empty() => self.name_filter.as_str(),
            None => self.search_query.as_str(),
        };
        query
            .split(['*', '?', ' ', '\\'])
            .max_by_key(|part| part.len())
            .unwrap_or("")
            .trim()
            .to_string()
    }

    /// Whether the content search found lines inside `path`. Asked per row
    /// per frame.
    pub(crate) fn has_content_matches(&self, path: &str) -> bool {
        content_matches_in(self.search_results.as_deref(), self.deep_search.is_some(), path)
    }

    /// The folder a search hit is in, relative to where the search started.
    pub(crate) fn hit_folder(&self, path: &str) -> Option<&str> {
        self.hit_folders.get(path).map(String::as_str)
    }

    /// Starts (or restarts) the subfolder search for `query` from the folder
    /// on screen. An empty query ends it and brings the folder back.
    pub(crate) fn search_subfolders(&mut self, query: String, cx: &mut Context<Self>) {
        if self.deep_search.as_ref().is_some_and(|search| search.query == query && search.run.root == self.cwd) {
            return;
        }
        if query.trim().is_empty() {
            if self.deep_search.is_some() {
                self.end_subfolder_search_with_preview(cx);
                cx.notify();
            }
            return;
        }
        // Cancel before starting its replacement. Do not rebuild the normal
        // folder listing between keystrokes: new results replace it below.
        self.deep_search = None;
        let (sender, receiver) = async_channel::unbounded::<Vec<FileEntryDto>>();
        let root = self.cwd.clone();
        let run = SearchRun::new(root.clone());
        let active_run = run.clone();
        let pattern = query.clone();
        let spawned = std::thread::Builder::new()
            .name("prime-files-subfolder-search".into())
            .spawn(move || { walk(&root, &pattern, &sender); });
        if let Err(error) = spawned {
            tracing::error!("could not start the subfolder search: {error}");
            self.search_results = None;
            self.hit_folders.clear();
            self.apply_filter();
            cx.notify();
            return;
        }
        self.clear_selection();
        self.hit_folders.clear();
        self.filtered_entries.clear();
        self.search_results = Some(Vec::new());
        self.update_item_sizes();
        let run_receiver = receiver.clone();
        let task = cx.spawn(async move |this: WeakEntity<Self>, cx| {
            while let Ok(batch) = receiver.recv().await {
                let applied = this.update(cx, |pane, cx| {
                    if !pane.deep_search.as_ref().is_some_and(|search| search.same_run(&active_run, &pane.cwd)) {
                        return false;
                    }
                    pane.add_search_hits(batch);
                    cx.notify();
                    true
                });
                if !matches!(applied, Ok(true)) {
                    return;
                }
            }
            this.update(cx, |pane, cx| {
                if !pane.deep_search.as_ref().is_some_and(|search| search.same_run(&active_run, &pane.cwd)) {
                    return;
                }
                if let Some(search) = pane.deep_search.as_mut() {
                    search.running = false;
                    cx.notify();
                }
            })
            .log_err();
        });
        self.deep_search = Some(DeepSearch::new(query, run, run_receiver, task));
        cx.notify();
    }

    /// Empties the hits for a search whose first ones are arriving.
    pub(crate) fn begin_search_hits(&mut self) {
        self.clear_selection();
        self.hit_folders.clear();
        self.filtered_entries.clear();
        self.search_results = Some(Vec::new());
        if let Some(search) = self.deep_search.as_mut() {
            search.found = 0;
        }
        self.update_item_sizes();
    }

    pub(crate) fn add_search_hits(&mut self, batch: Vec<FileEntryDto>) {
        let results = self.search_results.get_or_insert_with(Vec::new);
        results.extend(batch.iter().map(|entry| SearchFileResult {
            path: entry.path.clone(),
            folder: String::new(),
            filename: entry.name.clone(),
            matches: Vec::new(),
        }));
        // Shown beside each hit as "name › folder", as File Pilot does: from
        // where the search started, or the whole folder for a search of the
        // whole computer.
        let root = (!self.everything_on()).then(|| std::path::Path::new(&self.cwd));
        for entry in &batch {
            let folder = std::path::Path::new(&entry.path)
                .parent()
                .and_then(|parent| match root {
                    Some(root) => parent.strip_prefix(root).ok(),
                    None => Some(parent),
                })
                .map(|relative| relative.to_string_lossy().into_owned())
                .unwrap_or_default();
            if !folder.is_empty() {
                self.hit_folders.insert(entry.path.clone(), folder);
            }
        }
        if let Some(search) = self.deep_search.as_mut() {
            search.found += batch.len();
        }
        self.filtered_entries.extend(batch.into_iter().map(std::sync::Arc::new));
        self.update_item_sizes();
    }

    /// Ends search in the current folder, releasing a clean preview that
    /// belonged to a search hit no longer on screen. A preview entered from
    /// a folder still visible here retains its independent Back history.
    pub(crate) fn end_subfolder_search_with_preview(&mut self, cx: &mut Context<Self>) {
        let owner = self.preview_back.first().or(self.preview_path.as_ref()).cloned();
        let matches = |entry: &FileEntryDto, owner: &str| {
            if cfg!(windows) {
                super::same_path(&entry.path, owner)
            } else {
                entry.path == owner
            }
        };
        let was_hit = self.deep_search.is_some() && owner.as_ref().is_some_and(|owner| {
            self.filtered_entries.iter().any(|entry| matches(entry, owner))
        });
        self.end_subfolder_search();
        if was_hit && !self.preview_dirty && !self.preview_saving
            && owner.as_ref().is_some_and(|owner| {
                !self.filtered_entries.iter().any(|entry| matches(entry, owner))
            })
        {
            self.preview_follow = None;
            self.clear_preview(cx);
            self.preview_back.clear();
            self.preview_listing_focused = false;
            self.quick_look = false;
        }
    }

    /// Stops the subfolder search, if any, and shows the folder again.
    /// Navigation uses this before its own listing/preview lifecycle.
    pub(crate) fn end_subfolder_search(&mut self) {
        self.hit_folders.clear();
        if self.deep_search.take().is_some() {
            self.search_results = None;
            self.apply_filter();
        }
    }
}

// Walks `root` depth-first, sending every entry whose name matches `pattern`
// (as the filter reads it: part of the name, or a wildcard).
fn walk(root: &str, pattern: &str, sender: &async_channel::Sender<Vec<FileEntryDto>>) -> bool {
    let root_path = std::path::Path::new(root);
    let matcher = super::filter::NameMatcher::new(pattern);
    let mut pending = vec![root_path.to_path_buf()];
    let mut batch = Vec::new();
    let mut sent = 0usize;
    let mut last_flush = Instant::now();
    while let Some(folder) = pending.pop() {
        if sender.is_closed() {
            return false;
        }
        let Ok(read) = std::fs::read_dir(&folder) else {
            continue;
        };
        for entry in read.filter_map(Result::ok) {
            if sender.is_closed() {
                return false;
            }
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            let name = entry.file_name().to_string_lossy().into_owned();
            // Links and junctions are listed but not followed: a junction to
            // a parent folder would otherwise walk forever.
            if kind.is_dir() && !kind.is_symlink() {
                pending.push(entry.path());
            }
            if !matcher.matches(&name) {
                continue;
            }
            let path = entry.path();
            let metadata = entry.metadata().ok();
            batch.push(FileEntryDto {
                name,
                path: path.to_string_lossy().into_owned(),
                kind: if kind.is_dir() { "dir" } else { "file" }.to_string(),
                size: metadata.as_ref().map_or(0, |metadata| metadata.len()),
                modified: metadata
                    .and_then(|metadata| metadata.modified().ok())
                    .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
                    .map_or(0, |duration| duration.as_secs()),
                created: 0,
                attributes: 0,
            });
            if batch.len() >= BATCH || last_flush.elapsed() >= FLUSH_EVERY {
                sent += batch.len();
                if sender.send_blocking(std::mem::take(&mut batch)).is_err() {
                    return false;
                }
                last_flush = Instant::now();
                if sent >= MAX_RESULTS {
                    return true;
                }
            }
        }
        // A folder with no hits still lets a pending batch out on time.
        if !batch.is_empty() && last_flush.elapsed() >= FLUSH_EVERY {
            sent += batch.len();
            if sender.send_blocking(std::mem::take(&mut batch)).is_err() {
                return false;
            }
            last_flush = Instant::now();
        }
    }
    if !batch.is_empty() && sender.send_blocking(batch).is_err() {
        return false;
    }
    !sender.is_closed()
}

// A search by name has no lines inside its hits, so it is answered without
// looking: the scan below never stops early on such a list, and with 20,000
// hits it cost 2.5 ms of every frame for the 40 rows on screen.
fn content_matches_in(results: Option<&[SearchFileResult]>, by_name: bool, path: &str) -> bool {
    !by_name
        && results.is_some_and(|results| {
            results.iter().any(|result| result.path == path && !result.matches.is_empty())
        })
}

#[cfg(test)]
#[allow(clippy::disallowed_methods)]
mod tests {
    use super::*;
    use crate::explorer::types::SearchMatch;

    #[test]
    fn only_a_content_search_has_lines_inside_a_hit() {
        let found = SearchFileResult {
            path: "C:\\a.txt".into(),
            folder: String::new(),
            filename: "a.txt".into(),
            matches: vec![SearchMatch { line_number: 1, line_content: "x".into(), match_start: 0, match_end: 1 }],
        };
        let results = [found];
        assert!(content_matches_in(Some(&results), false, "C:\\a.txt"));
        assert!(!content_matches_in(Some(&results), false, "C:\\b.txt"));
        assert!(!content_matches_in(None, false, "C:\\a.txt"));
        // During a search by name the list is not walked at all.
        assert!(!content_matches_in(Some(&results), true, "C:\\a.txt"));
    }

    #[test]
    fn stale_batch_or_completion_cannot_match_replacement_run_or_root() {
        let old = SearchRun::new("one".into());
        let current = SearchRun::new("one".into());
        assert!(!current.same_run(&old, "one"));
        assert!(current.same_run(&current.clone(), "one"));
        assert!(!current.same_run(&current.clone(), "two"));
    }

    #[test]
    fn closed_receiver_cancels_even_a_zero_hit_walk() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("notes.txt"), "x").unwrap();
        let (sender, receiver) = async_channel::unbounded();
        drop(receiver);
        assert!(!walk(&dir.path().to_string_lossy(), "not-a-match", &sender));
    }

    #[test]
    fn the_walk_finds_names_in_subfolders() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("a").join("b")).unwrap();
        std::fs::write(dir.path().join("a").join("b").join("photo.png"), "x").unwrap();
        std::fs::write(dir.path().join("a").join("notes.txt"), "x").unwrap();
        let (sender, receiver) = async_channel::unbounded();
        walk(&dir.path().to_string_lossy(), "*.png", &sender);
        drop(sender);
        let mut hits: Vec<FileEntryDto> = Vec::new();
        while let Ok(batch) = receiver.try_recv() {
            hits.extend(batch);
        }
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].name, "photo.png");
        assert!(hits[0].path.ends_with("photo.png"));
    }
}
