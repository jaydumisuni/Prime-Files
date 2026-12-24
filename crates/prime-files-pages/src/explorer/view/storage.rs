//! The storage analysis in place of the listing: a folder tree by size with
//! a bar of each folder's share of its parent, the largest files, and the
//! space by file type (`explorer::storage` reads the disk).
//!
//! A view of its own, so the counts it repaints while the walk runs, and
//! the thumbnails as they arrive, redraw it alone, not the pane around it.
//!
//! Everything is ranked and drawn by the room it takes on the disk, which
//! is what deleting it gives back; the size a file names can be far more.
//!
//! The folders show three ways: the tree as a list, blocks (a treemap, as
//! WizTree draws a drive) and rings (a sunburst); `view::storage_map` holds
//! their geometry. Filters (a name, a kind of file, a least size) narrow
//! the lists; zoom (Ctrl+wheel, Ctrl+= / Ctrl+-, the − / +) grows the rows,
//! and with them each file's picture; a click on a file shows it whole in
//! the pane's preview. The columns are dragged wider or narrower at their
//! left edge, as in the Details view. Delete, or the bin on a row, sends it
//! to the Recycle Bin through the pane (so Ctrl+Z brings it back), and it
//! leaves the analysis once it is gone from the disk.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::f32::consts::TAU;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use gpui::prelude::*;
use gpui::*;
use gpui_component::input::{Input, InputEvent, InputState};
use prime_files_core::telemetry::LogErr;
use prime_files_core::{i18n, k, t, tf};
use prime_files_ui::components::file_list::human_bytes;
use prime_files_ui::theme::theme;

use super::storage_map::{self, Item, Rect, Segment};
use crate::explorer::ExplorerPane;
use crate::explorer::storage::{self, CLOUD, Category, DENIED, FileRow, LINK, PARTIAL, Progress, REMOVED, Scan};
use crate::explorer::thumbnails::Thumbnails;

// Sizes at zoom 1; `z` and `s` scale them.
const ROW_HEIGHT: f32 = 28.0;
const INDENT: f32 = 18.0;
// The side margin of the header and of every row.
const PAD: f32 = 16.0;
// Between columns.
const GAP: f32 = 16.0;
// The percentage beside a share's bar.
const PERCENT_WIDTH: f32 = 46.0;
const TEXT: f32 = 12.0;
// How often the counts repaint while the walk runs.
const TICK: Duration = Duration::from_millis(120);

const ZOOM_MIN: f32 = 0.8;
// Rows four times as tall: a preview of ~100 px beside each file.
const ZOOM_MAX: f32 = 4.0;
const ZOOM_STEP: f32 = 1.2;
// Text and columns stop growing here; the rows and pictures go on.
const TEXT_ZOOM_MAX: f32 = 1.4;

const MB: u64 = 1024 * 1024;
const GB: u64 = 1024 * MB;
const LEAST_SIZES: [u64; 4] = [0, 100 * MB, GB, 10 * GB];

// The rings: the middle's share of the radius, and how many rings around it.
const HUB: f32 = 0.27;
const RINGS: u8 = 4;
// How long the analysis waits for a deleted item to leave the disk.
const DELETE_WAIT: Duration = Duration::from_secs(30);

/// A column that can be dragged wider, by its index in [`WIDTHS`].
#[derive(Clone, Copy, PartialEq, Eq)]
enum Column {
    Share,
    Size,
    Disk,
    Files,
    Folders,
}

const DEFAULT_WIDTHS: [f32; 5] = [150.0, 76.0, 76.0, 72.0, 72.0];
const NARROWEST: f32 = 44.0;
const WIDEST: f32 = 420.0;

thread_local! {
    // The zoom of the view being drawn, for the helpers below; set at the
    // start of each render and of each list's rows.
    static ZOOM: Cell<f32> = const { Cell::new(1.0) };
}

// The last zoom and column widths chosen, for the next analysis opened this
// session.
static LAST_ZOOM: AtomicU32 = AtomicU32::new(0x3F80_0000);
static WIDTHS: Mutex<[f32; 5]> = Mutex::new(DEFAULT_WIDTHS);

fn zoom() -> f32 {
    ZOOM.get()
}

// A length that grows with the rows.
fn z(value: f32) -> Pixels {
    px(value * zoom())
}

// The text's share of the zoom, which stops at `TEXT_ZOOM_MAX`.
fn text_zoom() -> f32 {
    zoom().min(TEXT_ZOOM_MAX)
}

// A length that grows with the text.
fn s(value: f32) -> Pixels {
    px(value * text_zoom())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Folders,
    Files,
    Kinds,
}

/// How the folders show.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Look {
    List,
    Blocks,
    Rings,
}

enum State {
    Scanning { progress: Arc<Progress>, cancel: Arc<AtomicBool>, started: Instant },
    Done(Arc<Scan>),
    Failed,
}

enum FilesOf {
    Loading,
    Loaded(Rc<Vec<FileRow>>),
    Failed,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Row {
    Folder { id: u32, depth: u16 },
    // The `index`th file directly in `folder`.
    File { folder: u32, index: u32, depth: u16 },
    Loading { depth: u16 },
    // A folder anywhere whose name holds the filter's text.
    Match { id: u32 },
    // The `index`th of `Scan::largest`.
    Top { index: u32 },
}

// What a delete takes away from the scan once the disk agrees.
#[derive(Clone)]
enum Gone {
    Folder(u32),
    File { folder: u32, name: String, size: u64, allocated: u64 },
}

#[derive(Clone, Default, PartialEq)]
struct Filter {
    // Lowercase.
    text: String,
    category: Option<Category>,
    least: u64,
}

impl Filter {
    fn active(&self) -> bool {
        !self.text.is_empty() || self.category.is_some() || self.least > 0
    }

    fn file(&self, name: &str, on_disk: u64) -> bool {
        on_disk >= self.least && (self.category.is_none() || category_of(name) == self.category)
    }
}

fn category_of(name: &str) -> Option<Category> {
    let (stem, extension) = name.rsplit_once('.')?;
    if stem.is_empty() {
        return None;
    }
    Category::of(&extension.to_lowercase())
}

/// The analysis of one drive or folder, shown in a pane.
pub(crate) struct StorageView {
    pane: WeakEntity<ExplorerPane>,
    /// The folder the pane showed when this opened; going anywhere else
    /// closes it.
    pub(crate) opened_at: String,
    root: String,
    state: State,
    tab: Tab,
    look: Look,
    // The folder the blocks and rings show.
    focus: u32,
    hovered: Option<Item>,
    filter: Filter,
    filter_input: Option<Entity<InputState>>,
    zoom: f32,
    widths: [f32; 5],
    // A column being dragged: which, where the drag began, its width then.
    resizing: Option<(Column, Pixels, f32)>,
    expanded: HashSet<u32>,
    files: HashMap<u32, FilesOf>,
    rows: Rc<Vec<Row>>,
    // What the other two tabs list after the filter: indices into
    // `Scan::largest(filter.category)` and `Scan::kinds`.
    top_rows: Rc<Vec<usize>>,
    kind_rows: Rc<Vec<usize>>,
    // The folders a name filter found, kept while the text stays.
    matches: Option<(String, Rc<Vec<u32>>)>,
    selected: Option<Row>,
    // Paths sent to the Recycle Bin and not gone from the disk yet.
    deleting: HashSet<String>,
    // Gone from the disk, waiting for the scan to be free to change.
    removals: Vec<Gone>,
    thumbnails: Thumbnails,
    scroll: UniformListScrollHandle,
    // Where the blocks or the rings were last drawn, in the window.
    map_bounds: Rc<Cell<Bounds<Pixels>>>,
    segments: Rc<RefCell<Vec<Segment>>>,
    _scan: Option<Task<()>>,
    _file_reads: Vec<Task<()>>,
    _deletes: Vec<Task<()>>,
    _input_events: Option<Subscription>,
}

impl Drop for StorageView {
    fn drop(&mut self) {
        // Closed while reading: the readers stop at their next folder.
        if let State::Scanning { cancel, .. } = &self.state {
            cancel.store(true, Ordering::Relaxed);
        }
    }
}

impl StorageView {
    pub(crate) fn new(root: String, opened_at: String, pane: WeakEntity<ExplorerPane>, cx: &mut Context<Self>) -> Self {
        let mut view = Self {
            pane,
            opened_at,
            root,
            state: State::Failed,
            tab: Tab::Folders,
            look: Look::List,
            focus: 0,
            hovered: None,
            filter: Filter::default(),
            filter_input: None,
            zoom: f32::from_bits(LAST_ZOOM.load(Ordering::Relaxed)).clamp(ZOOM_MIN, ZOOM_MAX),
            widths: *WIDTHS.lock().unwrap_or_else(std::sync::PoisonError::into_inner),
            resizing: None,
            expanded: HashSet::new(),
            files: HashMap::new(),
            rows: Rc::default(),
            top_rows: Rc::default(),
            kind_rows: Rc::default(),
            matches: None,
            selected: None,
            deleting: HashSet::new(),
            removals: Vec::new(),
            thumbnails: Thumbnails::default(),
            scroll: UniformListScrollHandle::new(),
            map_bounds: Rc::default(),
            segments: Rc::default(),
            _scan: None,
            _file_reads: Vec::new(),
            _deletes: Vec::new(),
            _input_events: None,
        };
        view.start(cx);
        view
    }

    fn start(&mut self, cx: &mut Context<Self>) {
        if let State::Scanning { cancel, .. } = &self.state {
            cancel.store(true, Ordering::Relaxed);
        }
        let progress = Arc::new(Progress::default());
        let cancel = Arc::new(AtomicBool::new(false));
        self.state = State::Scanning { progress: progress.clone(), cancel: cancel.clone(), started: Instant::now() };
        self.expanded.clear();
        self.files.clear();
        self.matches = None;
        self.selected = None;
        self.focus = 0;
        self.hovered = None;
        self.removals.clear();
        self.rows = Rc::default();
        self._file_reads.clear();

        let (sender, receiver) = async_channel::bounded(1);
        let root = self.root.clone();
        // A thread of its own rather than the background executor: the walk
        // runs for seconds and starts its own readers.
        let spawned = std::thread::Builder::new().name("prime-files-storage".into()).spawn(move || {
            let scan = storage::scan_fastest(&root, storage::readers(), progress, cancel);
            // Closed when the view went away first: nobody to tell.
            if let Err(error) = sender.try_send(scan) {
                tracing::debug!("storage scan ended with nobody waiting: {error}");
            }
        });
        if spawned.log_err().is_none() {
            self.state = State::Failed;
            return;
        }
        self._scan = Some(cx.spawn(async move |this, cx| {
            loop {
                if let Ok(scan) = receiver.try_recv() {
                    this.update(cx, |view, cx| view.finish(scan, cx)).log_err();
                    return;
                }
                if receiver.is_closed() && receiver.is_empty() {
                    this.update(cx, |view, cx| view.finish(None, cx)).log_err();
                    return;
                }
                cx.background_executor().timer(TICK).await;
                if this.update(cx, |_, cx| cx.notify()).is_err() {
                    return;
                }
            }
        }));
    }

    fn finish(&mut self, scan: Option<Scan>, cx: &mut Context<Self>) {
        if let State::Scanning { cancel, .. } = &self.state
            && cancel.load(Ordering::Relaxed)
        {
            return;
        }
        match scan {
            Some(scan) => {
                tracing::info!(
                    "storage scan of {}: {} folders, {} files in {:?}",
                    scan.root,
                    scan.folders.len(),
                    scan.folders.first().map_or(0, |root| root.files),
                    scan.took
                );
                self.state = State::Done(Arc::new(scan));
                self.toggle(0, cx);
            }
            None => self.state = State::Failed,
        }
        cx.notify();
    }

    fn scan(&self) -> Option<&Arc<Scan>> {
        match &self.state {
            State::Done(scan) => Some(scan),
            _ => None,
        }
    }

    fn toggle(&mut self, id: u32, cx: &mut Context<Self>) {
        let Some(scan) = self.scan().cloned() else {
            return;
        };
        if !self.expanded.insert(id) {
            self.expanded.remove(&id);
        } else if !self.files.contains_key(&id) && scan.folder(id).is_some_and(|folder| folder.own_files > 0) {
            self.files.insert(id, FilesOf::Loading);
            let path = scan.path(id);
            let read = cx.background_spawn(async move { storage::list_files(&path) });
            self._file_reads.push(cx.spawn(async move |this, cx| {
                let files = read.await;
                this.update(cx, |view, cx| {
                    view.files.insert(
                        id,
                        match files {
                            Ok(files) => FilesOf::Loaded(Rc::new(files)),
                            Err(_) => FilesOf::Failed,
                        },
                    );
                    view.refilter();
                    cx.notify();
                })
                .log_err();
            }));
        }
        self.refilter();
        cx.notify();
    }

    // Lists again what each tab shows, after a change of the tree, the scan
    // or the filter.
    fn refilter(&mut self) {
        let Some(scan) = self.scan().cloned() else {
            self.rows = Rc::default();
            self.top_rows = Rc::default();
            self.kind_rows = Rc::default();
            return;
        };
        let filter = self.filter.clone();
        self.rows = Rc::new(if filter.text.is_empty() {
            let mut rows = vec![Row::Folder { id: 0, depth: 0 }];
            if self.expanded.contains(&0) {
                self.push_inside(&scan, 0, 1, &mut rows);
            }
            rows
        } else {
            let matches = match &self.matches {
                Some((text, found)) if *text == filter.text => found.clone(),
                _ => {
                    let found = Rc::new(scan.matching_folders(&filter.text));
                    self.matches = Some((filter.text.clone(), found.clone()));
                    found
                }
            };
            matches
                .iter()
                .filter(|&&id| {
                    scan.folder(id).is_some_and(|folder| folder.flags & REMOVED == 0 && folder.allocated >= filter.least)
                })
                .map(|&id| Row::Match { id })
                .collect()
        });
        self.top_rows = Rc::new(
            scan.largest(filter.category)
                .iter()
                .enumerate()
                .filter(|(_, file)| {
                    file.allocated >= filter.least
                        && (filter.text.is_empty()
                            || file.name.to_lowercase().contains(&filter.text)
                            || scan.path(file.folder).to_lowercase().contains(&filter.text))
                })
                .map(|(index, _)| index)
                .collect(),
        );
        self.kind_rows = Rc::new(
            scan.kinds
                .iter()
                .enumerate()
                .filter(|(_, kind)| {
                    kind.allocated >= filter.least
                        && (filter.category.is_none() || kind.category == filter.category)
                        && (filter.text.is_empty() || kind.extension.contains(filter.text.trim_start_matches('.')))
                })
                .map(|(index, _)| index)
                .collect(),
        );
    }

    fn push_inside(&self, scan: &Scan, id: u32, depth: u16, rows: &mut Vec<Row>) {
        let filter = &self.filter;
        let folders = scan.children(id);
        let files: &[FileRow] = match self.files.get(&id) {
            Some(FilesOf::Loaded(files)) => files,
            _ => &[],
        };
        // Folders and files in one list by size, as both are largest first.
        // A folder sent away has size 0 where it was: skipped, not ended on.
        let (mut next_folder, mut next_file) = (0, 0);
        while next_folder < folders.len() || next_file < files.len() {
            let folder = folders.get(next_folder).and_then(|&child| scan.folder(child));
            if folder.is_some_and(|folder| folder.flags & REMOVED != 0) {
                next_folder += 1;
                continue;
            }
            let folder_size = folder.map(|folder| (folder.allocated, folder.size));
            let file_size = files.get(next_file).map(|file| (file.allocated, file.size));
            let folder_first = match (folder_size, file_size) {
                (Some(folder), Some(file)) => folder >= file,
                (Some(_), None) => true,
                _ => false,
            };
            if folder_first {
                let child = folders[next_folder];
                next_folder += 1;
                if folder_size.map_or(0, |(on_disk, _)| on_disk) < filter.least {
                    continue;
                }
                rows.push(Row::Folder { id: child, depth });
                if self.expanded.contains(&child) {
                    self.push_inside(scan, child, depth + 1, rows);
                }
            } else {
                let file = &files[next_file];
                if filter.file(&file.name, file.allocated) {
                    rows.push(Row::File { folder: id, index: next_file as u32, depth });
                }
                next_file += 1;
            }
        }
        if matches!(self.files.get(&id), Some(FilesOf::Loading)) {
            rows.push(Row::Loading { depth });
        }
    }

    fn set_filter(&mut self, filter: Filter, cx: &mut Context<Self>) {
        if filter == self.filter {
            return;
        }
        self.filter = filter;
        self.selected = None;
        self.refilter();
        cx.notify();
    }

    fn zoom_by(&mut self, step: Option<f32>, cx: &mut Context<Self>) {
        self.zoom = match step {
            Some(step) => (self.zoom * step).clamp(ZOOM_MIN, ZOOM_MAX),
            None => 1.0,
        };
        LAST_ZOOM.store(self.zoom.to_bits(), Ordering::Relaxed);
        cx.notify();
    }

    /// Ctrl+= / Ctrl+- / Ctrl+0 from the pane's keys.
    pub(crate) fn zoom_key(&mut self, action: prime_files_core::shortcuts::Action, cx: &mut Context<Self>) {
        use prime_files_core::shortcuts::Action;
        match action {
            Action::ZoomIn => self.zoom_by(Some(ZOOM_STEP), cx),
            Action::ZoomOut => self.zoom_by(Some(1.0 / ZOOM_STEP), cx),
            _ => self.zoom_by(None, cx),
        }
    }

    /// Esc: the filter's text first, then the analysis itself. False when
    /// there was no text, and the pane closes the analysis.
    pub(crate) fn clear_text(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.filter.text.is_empty() {
            return false;
        }
        if let Some(input) = &self.filter_input {
            input.update(cx, |input, cx| input.set_value("", window, cx));
        }
        self.set_filter(Filter { text: String::new(), ..self.filter.clone() }, cx);
        true
    }

    fn width(&self, column: Column) -> f32 {
        self.widths[column as usize]
    }

    fn start_resize(&mut self, column: Column, at: Pixels) {
        self.resizing = Some((column, at, self.width(column)));
    }

    // The column grows as its left edge goes left: the name gives the room.
    fn drag_resize(&mut self, at: Pixels, cx: &mut Context<Self>) {
        let Some((column, from, width)) = self.resizing else {
            return;
        };
        let moved = f32::from(at - from) / self.zoom.min(TEXT_ZOOM_MAX);
        self.widths[column as usize] = (width - moved).clamp(NARROWEST, WIDEST);
        cx.notify();
    }

    fn end_resize(&mut self) {
        if self.resizing.take().is_some() {
            *WIDTHS.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = self.widths;
        }
    }

    fn release_pictures(&mut self, cx: &mut Context<Self>) {
        // Any name not a folder's: what the cache holds is dropped, and the
        // GPU's copies with it.
        self.thumbnails.show_directory("\u{1}", cx);
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        self.release_pictures(cx);
        self.pane.update(cx, |pane, cx| pane.close_storage(cx)).log_err();
    }

    // Shows `path` in the pane: a folder opens, a file is selected in its
    // folder. Leaving the folder the analysis opened on closes it.
    fn show_in_pane(&mut self, path: String, file: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.release_pictures(cx);
        self.pane
            .update(cx, |pane, cx| {
                pane.close_storage(cx);
                if file {
                    let folder = std::path::Path::new(&path)
                        .parent()
                        .map(|parent| parent.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    pane.change_dir(folder, window, cx);
                    pane.reveal(&path);
                } else {
                    pane.change_dir(path, window, cx);
                }
                cx.notify();
            })
            .log_err();
    }

    // The file whole in the pane's preview panel, opened if it was shut.
    fn preview(&mut self, path: String, window: &mut Window, cx: &mut Context<Self>) {
        self.pane
            .update(cx, |pane, cx| {
                pane.preview_visible = true;
                pane.open_preview(path, window, cx);
                cx.notify();
            })
            .log_err();
    }

    fn file_path(&self, folder: u32, index: u32) -> Option<String> {
        let scan = self.scan()?;
        match self.files.get(&folder) {
            Some(FilesOf::Loaded(files)) => {
                let file = files.get(index as usize)?;
                Some(scan.file_path(folder, &file.name))
            }
            _ => None,
        }
    }

    // What a row stands for on the disk, for a delete: its path and what
    // leaves the scan with it. The root is not one.
    fn target(&self, row: Row) -> Option<(String, Gone)> {
        let scan = self.scan()?;
        match row {
            Row::Folder { id, .. } | Row::Match { id } if id != 0 => Some((scan.path(id), Gone::Folder(id))),
            Row::File { folder, index, .. } => {
                let Some(FilesOf::Loaded(files)) = self.files.get(&folder) else {
                    return None;
                };
                let file = files.get(index as usize)?;
                Some((
                    self.file_path(folder, index)?,
                    Gone::File { folder, name: file.name.clone(), size: file.size, allocated: file.allocated },
                ))
            }
            Row::Top { index } => {
                let file = scan.largest(self.filter.category).get(index as usize)?;
                Some((
                    scan.file_path(file.folder, &file.name),
                    Gone::File { folder: file.folder, name: file.name.clone(), size: file.size, allocated: file.allocated },
                ))
            }
            _ => None,
        }
    }

    /// Delete, from the pane's keys: the selected row to the Recycle Bin.
    pub(crate) fn delete_selected(&mut self, cx: &mut Context<Self>) {
        if let Some(row) = self.selected {
            self.delete(row, cx);
        }
    }

    // Sends the row to the Recycle Bin through the pane, and takes it out
    // of the scan once the disk no longer has it: the pane's operation runs
    // on its own, may be undone, and may fail.
    fn delete(&mut self, row: Row, cx: &mut Context<Self>) {
        let Some((path, gone)) = self.target(row) else {
            return;
        };
        if !self.deleting.insert(path.clone()) {
            return;
        }
        self.pane.update(cx, |pane, cx| pane.trash_paths(vec![path.clone()], cx)).log_err();
        self._deletes.push(cx.spawn(async move |this, cx| {
            let started = Instant::now();
            while started.elapsed() < DELETE_WAIT {
                cx.background_executor().timer(Duration::from_millis(250)).await;
                let checked = path.clone();
                #[allow(clippy::disallowed_methods)]
                let gone_from_disk = cx.background_spawn(async move { std::fs::symlink_metadata(&checked).is_err() }).await;
                if gone_from_disk {
                    this.update(cx, |view, cx| {
                        view.removals.push(gone.clone());
                        view.apply_removals();
                        cx.notify();
                    })
                    .log_err();
                    break;
                }
            }
            this.update(cx, |view, cx| {
                view.deleting.remove(&path);
                cx.notify();
            })
            .log_err();
        }));
        cx.notify();
    }

    // Takes what left the disk out of the scan. The scan is shared with
    // the lists only while they draw; one still held waits for the next
    // frame.
    fn apply_removals(&mut self) {
        if self.removals.is_empty() {
            return;
        }
        let State::Done(scan) = &mut self.state else {
            self.removals.clear();
            return;
        };
        let Some(scan) = Arc::get_mut(scan) else {
            return;
        };
        for gone in self.removals.drain(..) {
            match gone {
                Gone::Folder(id) => {
                    scan.remove_folder(id);
                    if scan.is_inside(self.focus, id) {
                        self.focus = scan.folder(id).map_or(0, |folder| folder.parent);
                    }
                }
                Gone::File { folder, name, size, allocated } => {
                    scan.remove_file(folder, &name, size, allocated);
                    if let Some(FilesOf::Loaded(files)) = self.files.get_mut(&folder) {
                        let kept: Vec<FileRow> = files.iter().filter(|file| file.name != name).cloned().collect();
                        *files = Rc::new(kept);
                    }
                }
            }
        }
        self.matches = None;
        self.selected = None;
        self.hovered = None;
        self.refilter();
    }

    fn row_path_deleting(&self, row: Row) -> bool {
        !self.deleting.is_empty() && self.target(row).is_some_and(|(path, _)| self.deleting.contains(&path))
    }

    // A file's picture beside its name: the photo or the video's frame, or
    // the type's icon, at the size the zoom gives the row.
    fn picture(&mut self, path: &str, size: f32, scale: f32, cx: &mut Context<Self>) -> AnyElement {
        let bucket = crate::explorer::zoom::thumbnail_bucket(size, scale);
        match self.thumbnails.get_for(path, bucket, |view: &mut StorageView| &mut view.thumbnails, cx) {
            Some(image) => img(ImageSource::Render(image))
                .size(px(size))
                .flex_shrink_0()
                .rounded(px((size / 8.0).min(6.0)))
                .object_fit(ObjectFit::Contain)
                .into_any_element(),
            None => div()
                .size(px(size))
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .child(icon("icons/file.svg", theme::muted()))
                .into_any_element(),
        }
    }

    fn ensure_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.filter_input.is_some() {
            return;
        }
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(t!("Filtrar por nome…")));
        self._input_events = Some(cx.subscribe_in(&input, window, |view, input, event: &InputEvent, _, cx| {
            if let InputEvent::Change = event {
                let text = input.read(cx).value().trim().to_lowercase();
                view.set_filter(Filter { text, ..view.filter.clone() }, cx);
            }
        }));
        self.filter_input = Some(input);
    }

    fn set_focus(&mut self, id: u32, cx: &mut Context<Self>) {
        self.focus = id;
        self.hovered = None;
        cx.notify();
    }
}

impl Render for StorageView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        ZOOM.set(self.zoom);
        self.apply_removals();
        self.thumbnails.begin_frame(cx);
        self.ensure_input(window, cx);
        let body = match &self.state {
            State::Scanning { progress, started, .. } => {
                let (progress, started) = (progress.clone(), *started);
                self.render_progress(&progress, started, cx).into_any_element()
            }
            State::Failed => div()
                .flex_1()
                .p(px(24.0))
                .text_sm()
                .text_color(rgb(theme::fg_secondary()))
                .child(tf!("Não foi possível ler {path}.", path = self.root.clone()))
                .into_any_element(),
            State::Done(_) => {
                let visual = self.tab == Tab::Folders && self.look != Look::List;
                let empty = match self.tab {
                    Tab::Folders => self.rows.is_empty(),
                    Tab::Files => self.top_rows.is_empty(),
                    Tab::Kinds => self.kind_rows.is_empty(),
                };
                if empty && !visual && self.filter.active() {
                    div()
                        .flex_1()
                        .flex()
                        .justify_center()
                        .pt(px(48.0))
                        .text_sm()
                        .text_color(rgb(theme::muted()))
                        .child(t!("Nenhum item com esse filtro."))
                        .into_any_element()
                } else {
                    match (self.tab, self.look) {
                        (Tab::Folders, Look::List) => self.render_tree(cx).into_any_element(),
                        (Tab::Folders, Look::Blocks) => self.render_blocks(cx).into_any_element(),
                        (Tab::Folders, Look::Rings) => self.render_rings(cx).into_any_element(),
                        (Tab::Files, _) => self.render_top_files(cx).into_any_element(),
                        (Tab::Kinds, _) => self.render_kinds(cx).into_any_element(),
                    }
                }
            }
        };
        div()
            .size_full()
            .min_h(px(0.0))
            .min_w(px(0.0))
            .flex()
            .flex_col()
            .bg(rgb(theme::bg()))
            .when(self.resizing.is_some(), |this| this.cursor_col_resize())
            .on_mouse_move(cx.listener(|view, event: &MouseMoveEvent, _, cx| {
                if view.resizing.is_some() {
                    view.drag_resize(event.position.x, cx);
                }
            }))
            .on_mouse_up(MouseButton::Left, cx.listener(|view, _: &MouseUpEvent, _, _| view.end_resize()))
            .on_mouse_up_out(MouseButton::Left, cx.listener(|view, _: &MouseUpEvent, _, _| view.end_resize()))
            .on_scroll_wheel(cx.listener(|view, event: &ScrollWheelEvent, window, cx| {
                if !(event.modifiers.control || event.modifiers.platform) {
                    return;
                }
                let delta = f32::from(event.delta.pixel_delta(window.line_height()).y);
                if delta.abs() < 0.5 {
                    return;
                }
                view.zoom_by(Some(if delta > 0.0 { ZOOM_STEP } else { 1.0 / ZOOM_STEP }), cx);
                cx.stop_propagation();
            }))
            .child(self.render_header(cx))
            .child(body)
    }
}

fn button(id: &'static str, icon_path: &'static str, label: SharedString) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .items_center()
        .gap(px(6.0))
        .px(px(10.0))
        .h(px(28.0))
        .rounded(px(6.0))
        .border_1()
        .border_color(rgb(theme::border()))
        .text_xs()
        .text_color(rgb(theme::fg()))
        .cursor_pointer()
        .hover(|this| this.bg(rgb(theme::bg_hover())))
        .child(
            gpui_component::Icon::new(gpui_component::Icon::empty())
                .path(icon_path)
                .size(px(14.0))
                .text_color(rgb(theme::fg_secondary())),
        )
        .child(label)
}

// One choice of a segmented control.
fn tab_button(id: &'static str, label: SharedString, active: bool) -> Stateful<Div> {
    div()
        .id(id)
        .px(px(12.0))
        .h(px(24.0))
        .flex()
        .items_center()
        .rounded(px(5.0))
        .text_xs()
        .cursor_pointer()
        .when(active, |this| {
            this.bg(rgb(theme::bg())).text_color(rgb(theme::fg())).font_weight(FontWeight::MEDIUM).shadow_sm()
        })
        .when(!active, |this| this.text_color(rgb(theme::fg_secondary())).hover(|this| this.text_color(rgb(theme::fg()))))
        .child(label)
}

fn segmented(choices: Vec<Stateful<Div>>) -> Div {
    div().flex().flex_shrink_0().p(px(2.0)).gap(px(2.0)).rounded(px(7.0)).bg(rgb(theme::gray_100())).children(choices)
}

// One choice of a filter.
fn chip(id: impl Into<ElementId>, label: SharedString, active: bool) -> Stateful<Div> {
    div()
        .id(id)
        .px(px(10.0))
        .h(px(24.0))
        .flex()
        .flex_shrink_0()
        .items_center()
        .rounded(px(12.0))
        .border_1()
        .text_xs()
        .whitespace_nowrap()
        .cursor_pointer()
        .when(active, |this| {
            this.bg(rgb(theme::accent_subtle())).border_color(rgb(theme::accent())).text_color(rgb(theme::fg()))
        })
        .when(!active, |this| {
            this.border_color(rgb(theme::border()))
                .text_color(rgb(theme::fg_secondary()))
                .hover(|this| this.bg(rgb(theme::bg_hover())))
        })
        .child(label)
}

/// A bar of `fraction` (0..=1) of its width.
fn share_bar(fraction: f64, width: Pixels, color: u32) -> Div {
    div()
        .w(width)
        .h(px(6.0))
        .flex_shrink_0()
        .rounded(px(3.0))
        .bg(rgb(theme::gray_100()))
        .overflow_hidden()
        .child(div().h_full().rounded(px(3.0)).w(relative(fraction.clamp(0.0, 1.0) as f32)).bg(rgb(color)))
}

fn fraction(part: u64, whole: u64) -> f64 {
    if whole == 0 { 0.0 } else { part as f64 / whole as f64 }
}

fn percent(fraction: f64) -> String {
    format!("{:.1}%", fraction * 100.0)
}

/// `2.275.459` in Portuguese, `2,275,459` in English: a count of millions
/// is read at a glance only with its thousands apart.
fn grouped(count: u64) -> String {
    use prime_files_core::i18n::{Lang, current};
    let separator = match current() {
        Lang::Pt | Lang::Es | Lang::De | Lang::It => ".",
        // A narrow no-break space, as these languages write it.
        Lang::Fr | Lang::Ru | Lang::Hu => "\u{202F}",
        _ => ",",
    };
    let digits = count.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3 * separator.len());
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            out.push_str(separator);
        }
        out.push(digit);
    }
    out
}

fn icon(path: &'static str, color: u32) -> gpui_component::Icon {
    gpui_component::Icon::new(gpui_component::Icon::empty()).path(path).size(s(14.0)).text_color(rgb(color))
}

// The size of a file's picture in a row: the row less a margin.
fn picture_size() -> f32 {
    (ROW_HEIGHT * zoom() - 6.0).max(16.0)
}

// A figure of the summary: the number large, what it counts under it.
fn stat(value: String, label: &'static str) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(1.0))
        .child(div().text_base().font_weight(FontWeight::SEMIBOLD).text_color(rgb(theme::fg())).child(value))
        .child(div().text_xs().text_color(rgb(theme::muted())).child(label))
}

fn note_badge(text: &'static str) -> Div {
    div()
        .flex_shrink_0()
        .px(px(6.0))
        .h(s(18.0))
        .flex()
        .items_center()
        .rounded(px(4.0))
        .bg(rgb(theme::gray_100()))
        .text_size(s(11.0))
        .text_color(rgb(theme::muted()))
        .whitespace_nowrap()
        .child(text)
}

fn name_cell(name: String, color: u32, bold: bool) -> Div {
    div()
        .flex_1()
        .min_w(px(0.0))
        .text_size(s(TEXT))
        .text_color(rgb(color))
        .when(bold, |this| this.font_weight(FontWeight::SEMIBOLD))
        .overflow_hidden()
        .text_ellipsis()
        .whitespace_nowrap()
        .child(name)
}

// A name with where it is after it, fainter: the folders a filter found and
// the largest files.
fn name_and_place(name: String, place: String) -> Div {
    div()
        .flex_1()
        .min_w(px(0.0))
        .flex()
        .items_baseline()
        .gap(px(8.0))
        .overflow_hidden()
        .child(
            div()
                .flex_shrink_0()
                .max_w(relative(0.6))
                .text_size(s(TEXT))
                .text_color(rgb(theme::fg()))
                .overflow_hidden()
                .text_ellipsis()
                .whitespace_nowrap()
                .child(name),
        )
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .text_size(s(11.0))
                .text_color(rgb(theme::muted()))
                .overflow_hidden()
                .text_ellipsis()
                .whitespace_nowrap()
                .child(place),
        )
}

// Measures where the picture it sits in is drawn, and draws again when
// that changed: the blocks are laid out for the room they have.
fn measure(bounds: Rc<Cell<Bounds<Pixels>>>) -> impl IntoElement {
    canvas(
        move |area, window, _| {
            if bounds.get() != area {
                bounds.set(area);
                window.refresh();
            }
        },
        |_, _, _, _| {},
    )
    .absolute()
    .size_full()
}

impl StorageView {
    fn cell(&self, column: Column, text: impl Into<SharedString>, color: u32) -> Div {
        div()
            .w(s(self.width(column)))
            .flex_shrink_0()
            .flex()
            .justify_end()
            .text_size(s(TEXT))
            .text_color(rgb(color))
            .whitespace_nowrap()
            .overflow_hidden()
            .child(text.into())
    }

    // The bar and its percentage, as one column.
    fn share_cell(&self, fraction: f64, color: u32) -> Div {
        let bar = (self.width(Column::Share) - PERCENT_WIDTH - 8.0).max(12.0);
        div()
            .w(s(self.width(Column::Share)))
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap(px(8.0))
            .child(share_bar(fraction, s(bar), color))
            .child(
                div()
                    .flex_1()
                    .flex()
                    .justify_end()
                    .text_size(s(TEXT))
                    .text_color(rgb(theme::fg_secondary()))
                    .whitespace_nowrap()
                    .child(percent(fraction)),
            )
    }

    // A column's title, with a handle at its left edge that drags the
    // column wider or narrower, as in the Details view.
    fn heading(&self, column: Option<Column>, text: SharedString, cx: &mut Context<Self>) -> Div {
        let label = div()
            .text_size(s(TEXT))
            .font_weight(FontWeight::MEDIUM)
            .text_color(rgb(theme::muted()))
            .whitespace_nowrap();
        let Some(column) = column else {
            return label.flex_1().min_w(px(0.0)).child(text);
        };
        let dragging = self.resizing.is_some_and(|(which, _, _)| which == column);
        label
            .relative()
            .w(s(self.width(column)))
            .flex_shrink_0()
            .flex()
            .justify_end()
            .child(text)
            .child(
                div()
                    .id(SharedString::from(format!("storage-resize-{}", column as usize)))
                    .absolute()
                    .top(px(-6.0))
                    .bottom(px(-6.0))
                    .left(s(-GAP / 2.0 - 4.0))
                    .w(px(8.0))
                    .flex()
                    .justify_center()
                    .cursor_col_resize()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |view, event: &MouseDownEvent, _, cx| {
                            cx.stop_propagation();
                            if event.click_count >= 2 {
                                view.widths[column as usize] = DEFAULT_WIDTHS[column as usize];
                                view.resizing = Some((column, event.position.x, view.width(column)));
                                view.end_resize();
                                cx.notify();
                            } else {
                                view.start_resize(column, event.position.x);
                            }
                        }),
                    )
                    .child(
                        div()
                            .w(px(2.0))
                            .h_full()
                            .rounded(px(1.0))
                            .when(dragging, |this| this.bg(rgb(theme::accent())))
                            .when(!dragging, |this| this.hover(|this| this.bg(rgb(theme::border_hover())))),
                    ),
            )
    }

    fn header_row(&self, columns: Vec<Div>) -> Div {
        div()
            .w_full()
            .flex_shrink_0()
            .h(s(30.0))
            .px(px(PAD))
            .flex()
            .items_center()
            .gap(s(GAP))
            .border_b_1()
            .border_color(rgb(theme::border()))
            .children(columns)
    }

    // Every row of every list: full width, so the columns line up with the
    // header whatever the name's length. The bin shows on the row under
    // the pointer.
    fn row_base(&self, id: impl Into<ElementId>, row: Row) -> Stateful<Div> {
        let selected = self.selected == Some(row);
        let deleting = self.row_path_deleting(row);
        div()
            .id(id)
            .group("storage-row")
            .w_full()
            .h(z(ROW_HEIGHT))
            .px(px(PAD))
            .flex()
            .items_center()
            .gap(s(GAP))
            .when(deleting, |this| this.opacity(0.4))
            .when(selected, |this| this.bg(rgb(theme::accent_subtle())))
            .when(!selected, |this| this.hover(|this| this.bg(rgb(theme::bg_hover()))))
    }

    fn bin(&self, position: usize, row: Row, cx: &mut Context<Self>) -> Stateful<Div> {
        div()
            .id(("storage-bin", position))
            .flex_shrink_0()
            .p(px(3.0))
            .rounded(px(4.0))
            .invisible()
            .group_hover("storage-row", |this| this.visible())
            .cursor_pointer()
            .hover(|this| this.bg(rgb(theme::border())))
            .tooltip(|window, cx| gpui_component::tooltip::Tooltip::new(t!("Mandar para a Lixeira")).build(window, cx))
            .on_click(cx.listener(move |view, _, _, cx| {
                cx.stop_propagation();
                view.delete(row, cx);
            }))
            .child(icon("icons/trash-2.svg", theme::fg_secondary()))
    }

    fn zoom_control(&self, cx: &mut Context<Self>) -> Div {
        let zoom = self.zoom;
        let step = |id: &'static str, path: &'static str, enabled: bool| {
            div()
                .id(id)
                .size(px(24.0))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(5.0))
                .when(enabled, |this| this.cursor_pointer().hover(|this| this.bg(rgb(theme::bg_hover()))))
                .when(!enabled, |this| this.opacity(0.35))
                .child(
                    gpui_component::Icon::new(gpui_component::Icon::empty())
                        .path(path)
                        .size(px(12.0))
                        .text_color(rgb(theme::fg_secondary())),
                )
        };
        div()
            .flex()
            .items_center()
            .gap(px(2.0))
            .flex_shrink_0()
            .p(px(2.0))
            .rounded(px(7.0))
            .bg(rgb(theme::gray_100()))
            .child(
                step("storage-zoom-out", "icons/minus.svg", zoom > ZOOM_MIN + 0.01)
                    .on_click(cx.listener(|view, _, _, cx| view.zoom_by(Some(1.0 / ZOOM_STEP), cx))),
            )
            .child(
                div()
                    .id("storage-zoom-reset")
                    .w(px(44.0))
                    .flex()
                    .justify_center()
                    .text_xs()
                    .cursor_pointer()
                    .text_color(rgb(theme::fg_secondary()))
                    .on_click(cx.listener(|view, _, _, cx| view.zoom_by(None, cx)))
                    .child(format!("{}%", (zoom * 100.0).round())),
            )
            .child(
                step("storage-zoom-in", "icons/plus.svg", zoom < ZOOM_MAX - 0.01)
                    .on_click(cx.listener(|view, _, _, cx| view.zoom_by(Some(ZOOM_STEP), cx))),
            )
    }

    fn render_header(&self, cx: &mut Context<Self>) -> Div {
        let done = self.scan().cloned();
        let stats = done.as_ref().map(|scan| {
            let root = scan.folders.first().copied().unwrap_or_default();
            let mut note = tf!("Lido em {seconds} s", seconds = format!("{:.1}", scan.took.as_secs_f64()));
            if scan.source == storage::Source::Table {
                note.push_str(" · ");
                note.push_str(t!("pela tabela do disco (MFT)"));
            }
            let unread = scan.unread();
            if unread > 0 {
                note.push_str(" · ");
                note.push_str(&tf!("{n} pastas sem acesso", n = grouped(unread as u64)));
            }
            div()
                .flex()
                .items_end()
                .flex_wrap()
                .gap(px(28.0))
                .child(stat(human_bytes(root.allocated), t!("Em disco")))
                .child(stat(human_bytes(root.size), t!("Tamanho")))
                .child(stat(grouped(root.files), t!("Arquivos")))
                .child(stat(grouped(root.folders), t!("Pastas")))
                .child(div().flex_1())
                .child(div().pb(px(2.0)).text_xs().text_color(rgb(theme::muted())).child(note))
        });
        // On a drive's root, the disk as one bar: what was read, what the
        // walk could not see (the system's own files, other people's
        // profiles, restore points) and what is free.
        let drive = done.as_ref().and_then(|scan| {
            let space = crate::explorer::drives::space(&scan.root, cx)?;
            let used = space.total.saturating_sub(space.free);
            let seen = scan.folders.first().map_or(0, |root| root.allocated).min(used);
            let hidden = used - seen;
            let total = space.total.max(1) as f32;
            Some(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    .child(
                        div()
                            .w_full()
                            .h(px(8.0))
                            .flex()
                            .rounded(px(4.0))
                            .overflow_hidden()
                            .bg(rgb(theme::gray_100()))
                            .child(div().h_full().w(relative(seen as f32 / total)).bg(rgb(theme::accent())))
                            .child(div().h_full().w(relative(hidden as f32 / total)).bg(rgb(theme::gray_400()))),
                    )
                    .child(div().text_xs().text_color(rgb(theme::muted())).child(tf!(
                        "Disco: {used} usados de {total} · {hidden} fora da leitura (sistema, outros usuários, pontos de restauração)",
                        used = human_bytes(used),
                        total = human_bytes(space.total),
                        hidden = human_bytes(hidden)
                    ))),
            )
        });
        let deletable = self.selected.and_then(|row| self.target(row)).is_some();
        let controls = done.is_some().then(|| {
            let tab = |id: &'static str, label: &'static str, which: Tab| {
                tab_button(id, label.into(), self.tab == which).on_click(cx.listener(move |view, _, _, cx| {
                    view.tab = which;
                    cx.notify();
                }))
            };
            let look = |id: &'static str, label: &'static str, which: Look| {
                tab_button(id, label.into(), self.look == which).on_click(cx.listener(move |view, _, _, cx| {
                    view.look = which;
                    view.hovered = None;
                    cx.notify();
                }))
            };
            div()
                .flex()
                .items_center()
                .flex_wrap()
                .gap(px(12.0))
                .child(segmented(vec![
                    tab("storage-tab-folders", t!("Pastas"), Tab::Folders),
                    tab("storage-tab-files", t!("Maiores arquivos"), Tab::Files),
                    tab("storage-tab-kinds", t!("Tipos de arquivo"), Tab::Kinds),
                ]))
                .when(self.tab == Tab::Folders, |this| {
                    this.child(segmented(vec![
                        look("storage-look-list", t!("Lista"), Look::List),
                        look("storage-look-blocks", t!("Blocos"), Look::Blocks),
                        look("storage-look-rings", t!("Anéis"), Look::Rings),
                    ]))
                })
                .child(div().flex_1())
                .when(deletable, |this| {
                    this.child(
                        button("storage-delete", "icons/trash-2.svg", t!("Mandar para a Lixeira").into())
                            .on_click(cx.listener(|view, _, _, cx| view.delete_selected(cx))),
                    )
                })
                .child(self.zoom_control(cx))
        });
        let filters = done.is_some().then(|| {
            let categories = std::iter::once((None, t!("Tudo")))
                .chain(Category::ALL.into_iter().map(|category| {
                    let label = match category {
                        Category::Images => t!("Imagens"),
                        Category::Videos => t!("Vídeos"),
                        Category::Sounds => t!("Áudio"),
                        Category::Documents => t!("Documentos"),
                        Category::Archives => t!("Compactados"),
                        Category::Programs => t!("Programas"),
                    };
                    (Some(category), label)
                }))
                .enumerate()
                .map(|(index, (category, label))| {
                    chip(("storage-kind-chip", index), label.into(), self.filter.category == category).on_click(
                        cx.listener(move |view, _, _, cx| {
                            view.set_filter(Filter { category, ..view.filter.clone() }, cx);
                        }),
                    )
                });
            let sizes = LEAST_SIZES.into_iter().enumerate().map(|(index, least)| {
                let label: SharedString = if least == 0 {
                    t!("Qualquer tamanho").into()
                } else {
                    format!("≥ {}", human_bytes(least).replace(".0", "")).into()
                };
                chip(("storage-size-chip", index), label, self.filter.least == least).on_click(cx.listener(
                    move |view, _, _, cx| {
                        view.set_filter(Filter { least, ..view.filter.clone() }, cx);
                    },
                ))
            });
            div()
                .flex()
                .items_center()
                .gap(px(6.0))
                .flex_wrap()
                .child(
                    div()
                        .w(px(220.0))
                        .max_w(relative(1.0))
                        .h(px(28.0))
                        .px(px(8.0))
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .rounded(px(6.0))
                        .border_1()
                        .border_color(rgb(theme::border()))
                        .bg(rgb(theme::bg_secondary()))
                        .child(
                            gpui_component::Icon::new(gpui_component::Icon::empty())
                                .path("icons/search.svg")
                                .size(px(13.0))
                                .text_color(rgb(theme::muted())),
                        )
                        .children(self.filter_input.as_ref().map(|input| {
                            div().flex_1().min_w(px(0.0)).text_xs().child(Input::new(input).appearance(false))
                        })),
                )
                .child(div().w(px(6.0)).flex_shrink_0())
                .children(categories)
                .child(div().w(px(1.0)).h(px(16.0)).mx(px(4.0)).flex_shrink_0().bg(rgb(theme::border())))
                .children(sizes)
        });
        div()
            .w_full()
            .flex_shrink_0()
            .px(px(PAD))
            .pt(px(14.0))
            .pb(px(12.0))
            .flex()
            .flex_col()
            .gap(px(14.0))
            .border_b_1()
            .border_color(rgb(theme::border()))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .child(
                        div()
                            .size(px(30.0))
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(7.0))
                            .bg(rgb(theme::accent_subtle()))
                            .child(
                                gpui_component::Icon::new(gpui_component::Icon::empty())
                                    .path("icons/database.svg")
                                    .size(px(15.0))
                                    .text_color(rgb(theme::accent())),
                            ),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .text_base()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(theme::fg()))
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .child(tf!("Espaço em {path}", path = self.root.clone())),
                    )
                    .when(done.is_some(), |this| {
                        this.child(
                            button("storage-rescan", "icons/refresh-cw.svg", t!("Ler de novo").into())
                                .on_click(cx.listener(|view, _, _, cx| view.start(cx))),
                        )
                    })
                    .child(
                        button("storage-close", "icons/close.svg", t!("Fechar").into())
                            .on_click(cx.listener(|view, _, _, cx| view.close(cx))),
                    ),
            )
            .children(stats)
            .children(drive)
            .children(controls)
            .children(filters)
    }

    // While the walk runs: on a drive's root, how much of its used space
    // has been read, as a bar and an estimate of what is left; in a folder,
    // whose size nobody knows before the end, a band that keeps moving.
    fn render_progress(&self, progress: &Progress, started: Instant, cx: &mut Context<Self>) -> Div {
        let files = progress.files.load(Ordering::Relaxed);
        let folders = progress.folders.load(Ordering::Relaxed);
        let bytes = progress.bytes.load(Ordering::Relaxed);
        let read = progress.allocated.load(Ordering::Relaxed);
        let elapsed = started.elapsed().as_secs_f32();
        // The service answers only once it has read the whole table: until
        // the names stream in, nothing is counted.
        let from_table = progress.phase.load(Ordering::Relaxed) == storage::PHASE_TABLE;
        let waiting_for_table = from_table && files == 0;
        let share = crate::explorer::drives::space(&self.root, cx)
            .map(|space| space.total.saturating_sub(space.free))
            .filter(|used| *used > 0)
            .map(|used| (read as f32 / used as f32).clamp(0.0, 0.99))
            .filter(|_| !waiting_for_table);
        let track = div().w_full().h(px(8.0)).rounded(px(4.0)).bg(rgb(theme::gray_100())).overflow_hidden().relative();
        let bar = match share {
            Some(share) => track.child(div().h_full().rounded(px(4.0)).w(relative(share)).bg(rgb(theme::accent()))),
            None => {
                let at = (elapsed * 0.55).fract() * 1.35 - 0.35;
                track.child(
                    div()
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .left(relative(at))
                        .w(relative(0.35))
                        .rounded(px(4.0))
                        .bg(rgb(theme::accent())),
                )
            }
        };
        let remaining = share.filter(|share| *share > 0.05 && elapsed > 1.0).map(|share| {
            let left = (elapsed * (1.0 - share) / share).ceil();
            tf!("cerca de {seconds} s restantes", seconds = left)
        });
        div()
            .flex_1()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(12.0))
            .child(
                div()
                    .flex()
                    .items_baseline()
                    .gap(px(10.0))
                    .child(div().text_base().font_weight(FontWeight::SEMIBOLD).text_color(rgb(theme::fg())).child(if from_table {
                        t!("Lendo a tabela do disco (MFT)…")
                    } else {
                        t!("Lendo o disco…")
                    }))
                    .children(share.map(|share| {
                        div().text_base().text_color(rgb(theme::accent())).child(format!("{:.0}%", share * 100.0))
                    })),
            )
            .child(div().w(px(420.0)).max_w(relative(0.8)).child(bar))
            .child(div().text_xs().text_color(rgb(theme::fg_secondary())).child(tf!(
                "{files} arquivos · {folders} pastas · {size} · {seconds} s",
                files = grouped(files),
                folders = grouped(folders),
                size = human_bytes(bytes),
                seconds = format!("{:.1}", elapsed)
            )))
            .children(remaining.map(|text| div().text_xs().text_color(rgb(theme::muted())).child(text)))
            .child(
                button("storage-cancel", "icons/close.svg", t!("Cancelar").into())
                    .on_click(cx.listener(|view, _, _, cx| view.close(cx))),
            )
    }

    fn render_tree(&mut self, cx: &mut Context<Self>) -> Div {
        let rows = self.rows.clone();
        let list = uniform_list(
            "storage-tree",
            rows.len(),
            cx.processor(move |view: &mut StorageView, range: std::ops::Range<usize>, window, cx| {
                ZOOM.set(view.zoom);
                let Some(scan) = view.scan().cloned() else {
                    return Vec::new();
                };
                let scale = window.scale_factor();
                range
                    .filter_map(|position| Some((position, *rows.get(position)?)))
                    .map(|(position, row)| view.render_row(&scan, position, row, scale, cx))
                    .collect::<Vec<_>>()
            }),
        )
        .flex_1()
        .min_h(px(0.0))
        .pb(px(8.0))
        .track_scroll(self.scroll.clone());
        let columns = vec![
            self.heading(None, t!("Nome").into(), cx),
            self.heading(Some(Column::Share), t!("Da pasta de cima").into(), cx),
            self.heading(Some(Column::Disk), t!("Em disco").into(), cx),
            self.heading(Some(Column::Size), t!("Tamanho").into(), cx),
            self.heading(Some(Column::Files), t!("Arquivos").into(), cx),
            self.heading(Some(Column::Folders), t!("Pastas").into(), cx),
        ];
        div().flex_1().min_h(px(0.0)).flex().flex_col().child(self.header_row(columns)).child(list)
    }

    fn folder_note(flags: u8) -> Option<&'static str> {
        if flags & LINK != 0 {
            Some(t!("atalho, não seguido"))
        } else if flags & CLOUD != 0 {
            Some(t!("só na nuvem"))
        } else if flags & DENIED != 0 {
            Some(t!("sem acesso"))
        } else if flags & PARTIAL != 0 {
            Some(t!("lida em parte"))
        } else {
            None
        }
    }

    fn folder_columns(&self, base: Stateful<Div>, folder: &storage::Folder, share: f64) -> Stateful<Div> {
        base.child(self.share_cell(share, theme::accent()))
            .child(self.cell(Column::Disk, human_bytes(folder.allocated), if folder.allocated == 0 { theme::muted() } else { theme::fg() }))
            .child(self.cell(Column::Size, human_bytes(folder.size), theme::fg_secondary()))
            .child(self.cell(Column::Files, grouped(folder.files), theme::fg_secondary()))
            .child(self.cell(Column::Folders, grouped(folder.folders), theme::fg_secondary()))
    }

    fn render_row(&mut self, scan: &Scan, position: usize, row: Row, scale: f32, cx: &mut Context<Self>) -> AnyElement {
        let base = self.row_base(("storage-row", position), row);
        let indent = |depth: u16| div().w(s(f32::from(depth) * INDENT)).flex_shrink_0();
        match row {
            Row::Loading { depth } => base
                .child(indent(depth + 1))
                .child(div().text_size(s(TEXT)).text_color(rgb(theme::muted())).child(t!("Lendo os arquivos…")))
                .into_any_element(),
            Row::Top { .. } => base.into_any_element(),
            Row::Match { id } => {
                let Some(folder) = scan.folder(id).copied() else {
                    return base.into_any_element();
                };
                let root_size = scan.folders.first().map_or(0, |root| root.allocated);
                let place = scan.path(folder.parent);
                let base = base
                    .cursor_pointer()
                    .on_click(cx.listener(move |view, event: &ClickEvent, window, cx| {
                        view.selected = Some(row);
                        if event.click_count() >= 2
                            && let Some(path) = view.scan().map(|scan| scan.path(id))
                        {
                            view.show_in_pane(path, false, window, cx);
                            return;
                        }
                        cx.notify();
                    }))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(icon("icons/folder.svg", theme::accent()))
                            .child(name_and_place(scan.name(id).to_string(), place))
                            .children(Self::folder_note(folder.flags).map(note_badge))
                            .child(self.bin(position, row, cx)),
                    );
                self.folder_columns(base, &folder, fraction(folder.allocated, root_size)).into_any_element()
            }
            Row::Folder { id, depth } => {
                let Some(folder) = scan.folder(id).copied() else {
                    return base.into_any_element();
                };
                let parent_size = scan.folder(folder.parent).map_or(folder.allocated, |parent| parent.allocated);
                let share = if id == 0 { 1.0 } else { fraction(folder.allocated, parent_size) };
                let opens = !scan.children(id).is_empty() || folder.own_files > 0;
                let open = self.expanded.contains(&id);
                let name = if id == 0 { scan.root.clone() } else { scan.name(id).to_string() };
                let muted = folder.flags & (DENIED | LINK | CLOUD) != 0;
                let bin = (id != 0).then(|| self.bin(position, row, cx));
                let base = base
                    .cursor_pointer()
                    .on_click(cx.listener(move |view, event: &ClickEvent, window, cx| {
                        view.selected = Some(row);
                        if event.click_count() >= 2 {
                            if let Some(path) = view.scan().map(|scan| scan.path(id)) {
                                view.show_in_pane(path, false, window, cx);
                            }
                            return;
                        }
                        if opens {
                            view.toggle(id, cx);
                        } else {
                            cx.notify();
                        }
                    }))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(indent(depth))
                            .child(div().w(s(14.0)).flex_shrink_0().when(opens, |this| {
                                this.child(icon(
                                    if open { "icons/chevron-down.svg" } else { "icons/chevron-right.svg" },
                                    theme::muted(),
                                ))
                            }))
                            .child(icon(
                                if open { "icons/folder-open.svg" } else { "icons/folder.svg" },
                                if muted { theme::muted() } else { theme::accent() },
                            ))
                            .child(name_cell(name, if muted { theme::muted() } else { theme::fg() }, id == 0))
                            .children(Self::folder_note(folder.flags).map(note_badge))
                            .children(bin),
                    );
                self.folder_columns(base, &folder, share).into_any_element()
            }
            Row::File { folder, index, depth } => {
                let file = match self.files.get(&folder) {
                    Some(FilesOf::Loaded(files)) => files.get(index as usize).cloned(),
                    _ => None,
                };
                let (Some(file), Some(path)) = (file, self.file_path(folder, index)) else {
                    return base.into_any_element();
                };
                let share = fraction(file.allocated, scan.folder(folder).map_or(0, |folder| folder.allocated));
                let picture = self.picture(&path, picture_size(), scale, cx);
                let bin = self.bin(position, row, cx);
                base.cursor_pointer()
                    .on_click(cx.listener(move |view, event: &ClickEvent, window, cx| {
                        view.selected = Some(row);
                        if event.click_count() >= 2 {
                            view.show_in_pane(path.clone(), true, window, cx);
                            return;
                        }
                        view.preview(path.clone(), window, cx);
                        cx.notify();
                    }))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(indent(depth))
                            .child(div().w(s(14.0)).flex_shrink_0())
                            .child(picture)
                            .child(name_cell(file.name, theme::fg_secondary(), false))
                            .child(bin),
                    )
                    .child(self.share_cell(share, theme::gray_400()))
                    .child(self.cell(Column::Disk, human_bytes(file.allocated), theme::fg_secondary()))
                    .child(self.cell(Column::Size, human_bytes(file.size), theme::muted()))
                    .child(self.cell(Column::Files, "", theme::muted()))
                    .child(self.cell(Column::Folders, "", theme::muted()))
                    .into_any_element()
            }
        }
    }

    fn render_top_files(&mut self, cx: &mut Context<Self>) -> Div {
        let rows = self.top_rows.clone();
        let category = self.filter.category;
        let count = rows.len();
        let list = uniform_list(
            "storage-top-files",
            rows.len(),
            cx.processor(move |view: &mut StorageView, range: std::ops::Range<usize>, window, cx| {
                ZOOM.set(view.zoom);
                let Some(scan) = view.scan().cloned() else {
                    return Vec::new();
                };
                let largest = scan.largest(category).first().map_or(0, |file| file.allocated);
                let scale = window.scale_factor();
                range
                    .filter_map(|position| {
                        let index = *rows.get(position)?;
                        let file = scan.largest(category).get(index)?;
                        let folder = scan.path(file.folder);
                        let path = scan.file_path(file.folder, &file.name);
                        let picture = view.picture(&path, picture_size(), scale, cx);
                        let row = Row::Top { index: index as u32 };
                        let bin = view.bin(position, row, cx);
                        let share_width = view.width(Column::Share);
                        Some(
                            view.row_base(("storage-top", position), row)
                                .cursor_pointer()
                                .on_click(cx.listener(move |view, event: &ClickEvent, window, cx| {
                                    view.selected = Some(row);
                                    if event.click_count() >= 2 {
                                        view.show_in_pane(path.clone(), true, window, cx);
                                        return;
                                    }
                                    view.preview(path.clone(), window, cx);
                                    cx.notify();
                                }))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w(px(0.0))
                                        .flex()
                                        .items_center()
                                        .gap(px(8.0))
                                        .child(
                                            div()
                                                .w(s(28.0))
                                                .flex_shrink_0()
                                                .flex()
                                                .justify_end()
                                                .text_size(s(11.0))
                                                .text_color(rgb(theme::muted()))
                                                .child((position + 1).to_string()),
                                        )
                                        .child(picture)
                                        .child(name_and_place(file.name.clone(), folder))
                                        .child(bin),
                                )
                                .child(div().w(s(share_width)).flex_shrink_0().flex().child(share_bar(
                                    fraction(file.allocated, largest),
                                    s(share_width),
                                    theme::accent(),
                                )))
                                .child(view.cell(Column::Disk, human_bytes(file.allocated), theme::fg()))
                                .child(view.cell(Column::Size, human_bytes(file.size), theme::fg_secondary()))
                                .into_any_element(),
                        )
                    })
                    .collect::<Vec<_>>()
            }),
        )
        .flex_1()
        .min_h(px(0.0))
        .pb(px(8.0));
        let columns = vec![
            self.heading(None, tf!("{n} maiores arquivos", n = count).into(), cx),
            self.heading(Some(Column::Share), SharedString::default(), cx),
            self.heading(Some(Column::Disk), t!("Em disco").into(), cx),
            self.heading(Some(Column::Size), t!("Tamanho").into(), cx),
        ];
        div().flex_1().min_h(px(0.0)).flex().flex_col().child(self.header_row(columns)).child(list)
    }

    fn render_kinds(&mut self, cx: &mut Context<Self>) -> Div {
        let rows = self.kind_rows.clone();
        let list = uniform_list(
            "storage-kinds",
            rows.len(),
            cx.processor(move |view: &mut StorageView, range: std::ops::Range<usize>, _window, _cx| {
                ZOOM.set(view.zoom);
                let Some(scan) = view.scan().cloned() else {
                    return Vec::new();
                };
                let total = scan.folders.first().map_or(0, |root| root.allocated);
                range
                    .filter_map(|position| {
                        let kind = scan.kinds.get(*rows.get(position)?)?;
                        let share = fraction(kind.allocated, total);
                        let (name, color) = if kind.extension.is_empty() {
                            (t!("(sem extensão)").to_string(), theme::muted())
                        } else {
                            (format!(".{}", kind.extension), theme::fg())
                        };
                        Some(
                            div()
                                .w_full()
                                .h(z(ROW_HEIGHT))
                                .px(px(PAD))
                                .flex()
                                .items_center()
                                .gap(s(GAP))
                                .hover(|this| this.bg(rgb(theme::bg_hover())))
                                .child(name_cell(name, color, false))
                                .child(view.share_cell(share, theme::accent()))
                                .child(view.cell(Column::Disk, human_bytes(kind.allocated), theme::fg()))
                                .child(view.cell(Column::Size, human_bytes(kind.size), theme::fg_secondary()))
                                .child(view.cell(Column::Files, grouped(kind.files), theme::fg_secondary())),
                        )
                    })
                    .collect::<Vec<_>>()
            }),
        )
        .flex_1()
        .min_h(px(0.0))
        .pb(px(8.0));
        let columns = vec![
            self.heading(None, t!("Tipo").into(), cx),
            self.heading(Some(Column::Share), t!("Do total").into(), cx),
            self.heading(Some(Column::Disk), t!("Em disco").into(), cx),
            self.heading(Some(Column::Size), t!("Tamanho").into(), cx),
            self.heading(Some(Column::Files), t!("Arquivos").into(), cx),
        ];
        div().flex_1().min_h(px(0.0)).flex().flex_col().child(self.header_row(columns)).child(list)
    }

    // Root › … › the folder the picture shows; each a way back up.
    fn render_trail(&self, scan: &Scan, cx: &mut Context<Self>) -> Div {
        let mut chain = vec![self.focus];
        while let Some(folder) = chain.last().and_then(|&id| scan.folder(id)) {
            if folder.parent == storage::NO_PARENT || chain.len() > 64 {
                break;
            }
            chain.push(folder.parent);
        }
        chain.reverse();
        let last = chain.len() - 1;
        div()
            .flex()
            .items_center()
            .gap(px(2.0))
            .overflow_hidden()
            .children(chain.into_iter().enumerate().map(|(index, id)| {
                let name = if id == 0 { scan.root.clone() } else { scan.name(id).to_string() };
                div()
                    .flex()
                    .items_center()
                    .gap(px(2.0))
                    .flex_shrink_0()
                    .when(index > 0, |this| this.child(icon("icons/chevron-right.svg", theme::muted())))
                    .child(
                        div()
                            .id(("storage-trail", index))
                            .px(px(6.0))
                            .h(px(22.0))
                            .flex()
                            .items_center()
                            .rounded(px(5.0))
                            .text_xs()
                            .when(index == last, |this| this.text_color(rgb(theme::fg())).font_weight(FontWeight::MEDIUM))
                            .when(index != last, |this| {
                                this.text_color(rgb(theme::fg_secondary()))
                                    .cursor_pointer()
                                    .hover(|this| this.bg(rgb(theme::bg_hover())))
                            })
                            .on_click(cx.listener(move |view, _, _, cx| view.set_focus(id, cx)))
                            .child(name),
                    )
            }))
    }

    // What the pointer is over, at the foot of the blocks and the rings.
    fn hover_line(&self, scan: &Scan) -> Div {
        let total = scan.folder(self.focus).map_or(0, |folder| folder.allocated);
        let text = match self.hovered {
            Some(Item::Folder(id)) => scan.folder(id).map(|folder| {
                format!(
                    "{}  ·  {}  ·  {}  ·  {}",
                    scan.path(id),
                    human_bytes(folder.allocated),
                    percent(fraction(folder.allocated, total)),
                    i18n::plural(folder.files as usize, k!("{n} arquivo"), k!("{n} arquivos")),
                )
            }),
            Some(Item::Files(id)) => scan.folder(id).map(|folder| {
                format!(
                    "{}  ·  {}  ·  {}",
                    scan.path(id),
                    i18n::plural(folder.own_files as usize, k!("{n} arquivo"), k!("{n} arquivos")),
                    human_bytes(folder.own_allocated),
                )
            }),
            Some(Item::Rest(_)) => Some(t!("Outros").to_string()),
            None => None,
        };
        div()
            .flex_shrink_0()
            .h(px(28.0))
            .px(px(PAD))
            .flex()
            .items_center()
            .border_t_1()
            .border_color(rgb(theme::border()))
            .text_xs()
            .text_color(rgb(theme::fg_secondary()))
            .overflow_hidden()
            .whitespace_nowrap()
            .text_ellipsis()
            .child(text.unwrap_or_else(|| t!("Clique numa pasta para entrar; duplo clique abre.").to_string()))
    }

    fn render_blocks(&mut self, cx: &mut Context<Self>) -> Div {
        let Some(scan) = self.scan().cloned() else {
            return div();
        };
        let dark = theme::is_dark();
        let area = self.map_bounds.get().size;
        let rect = Rect { x: 0.0, y: 0.0, w: f32::from(area.width), h: f32::from(area.height) };
        let blocks = storage_map::treemap(&scan, self.focus, rect, self.filter.least, 3);
        let trail = self.render_trail(&scan, cx);
        let hovered = self.hovered;
        let tiles = blocks.into_iter().enumerate().map(|(index, block)| {
            let fill = match block.item {
                Item::Folder(_) => storage_map::tone(block.hue, block.depth, dark),
                Item::Files(_) | Item::Rest(_) => storage_map::neutral(block.depth, dark),
            };
            let label = match block.item {
                Item::Folder(id) => scan.name(id).to_string(),
                Item::Files(id) => i18n::plural(
                    scan.folder(id).map_or(0, |folder| folder.own_files) as usize,
                    k!("{n} arquivo"),
                    k!("{n} arquivos"),
                ),
                Item::Rest(_) => t!("Outros").to_string(),
            };
            let text = if block.rect.w > 110.0 { format!("{label}  {}", human_bytes(block.size)) } else { label };
            let shows_text = block.rect.w > 36.0 && block.rect.h > 15.0;
            let lit = hovered == Some(block.item);
            let item = block.item;
            div()
                .id(("storage-block", index))
                .absolute()
                .left(px(block.rect.x))
                .top(px(block.rect.y))
                .w(px(block.rect.w))
                .h(px(block.rect.h))
                .rounded(px(if block.depth == 0 { 5.0 } else { 3.0 }))
                .bg(fill)
                .border_1()
                .border_color(if lit { storage_map::ink(dark) } else { fill })
                .overflow_hidden()
                .cursor_pointer()
                .on_hover(cx.listener(move |view, over: &bool, _, cx| {
                    let now = if *over { Some(item) } else { None };
                    if *over || view.hovered == Some(item) {
                        view.hovered = now;
                        cx.notify();
                    }
                }))
                .on_click(cx.listener(move |view, event: &ClickEvent, window, cx| {
                    cx.stop_propagation();
                    let Item::Folder(id) = item else {
                        return;
                    };
                    if event.click_count() >= 2 {
                        if let Some(path) = view.scan().map(|scan| scan.path(id)) {
                            view.show_in_pane(path, false, window, cx);
                        }
                    } else {
                        view.selected = Some(Row::Folder { id, depth: 0 });
                        view.set_focus(id, cx);
                    }
                }))
                .when(shows_text, |this| {
                    this.child(
                        div()
                            .h(px(storage_map::TITLE))
                            .px(px(5.0))
                            .flex()
                            .items_center()
                            .text_size(px(11.0))
                            .text_color(storage_map::ink(dark))
                            .when(block.depth == 0, |this| this.font_weight(FontWeight::MEDIUM))
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .text_ellipsis()
                            .child(text),
                    )
                })
        });
        div()
            .flex_1()
            .min_h(px(0.0))
            .flex()
            .flex_col()
            .child(div().flex_shrink_0().px(px(PAD - 6.0)).py(px(6.0)).child(trail))
            .child(
                div()
                    .flex_1()
                    .min_h(px(0.0))
                    .mx(px(PAD))
                    .mb(px(8.0))
                    .relative()
                    .overflow_hidden()
                    .child(measure(self.map_bounds.clone()))
                    .children(tiles),
            )
            .child(self.hover_line(&scan))
    }

    fn render_rings(&mut self, cx: &mut Context<Self>) -> Div {
        let Some(scan) = self.scan().cloned() else {
            return div();
        };
        let dark = theme::is_dark();
        let segments = storage_map::sunburst(&scan, self.focus, RINGS, self.filter.least);
        *self.segments.borrow_mut() = segments.clone();
        let hovered = match self.hovered {
            Some(Item::Folder(id)) => Some(id),
            _ => None,
        };
        let bounds = self.map_bounds.clone();
        let focus = scan.folder(self.focus).copied().unwrap_or_default();
        let (title, size) = match hovered.and_then(|id| scan.folder(id).map(|folder| (id, folder))) {
            Some((id, folder)) => (scan.name(id).to_string(), folder.allocated),
            None => (if self.focus == 0 { scan.root.clone() } else { scan.name(self.focus).to_string() }, focus.allocated),
        };
        let picture = canvas(
            move |area, window, _| {
                if bounds.get() != area {
                    bounds.set(area);
                    window.refresh();
                }
                area
            },
            move |_, area, window, _| {
                let (center, radius) = ring_geometry(area);
                let hub = radius * HUB;
                let thickness = (radius - hub) / f32::from(RINGS);
                for segment in &segments {
                    let inner = hub + thickness * f32::from(segment.ring) + 1.0;
                    let outer = inner + thickness - 2.0;
                    let lit = hovered == Some(segment.id);
                    let mut color = storage_map::tone(segment.hue, segment.ring, dark);
                    if lit {
                        color.l = (color.l + 0.12).min(0.92);
                    }
                    if let Some(path) = arc_path(center, inner, outer, segment.start, segment.end) {
                        window.paint_path(path, color);
                    }
                }
                if let Some(path) = arc_path(center, 0.0, hub - 2.0, 0.0, TAU) {
                    window.paint_path(path, storage_map::neutral(0, dark));
                }
            },
        )
        .size_full();
        let trail = self.render_trail(&scan, cx);
        let legend_total = focus.allocated;
        let legend = scan
            .children(self.focus)
            .iter()
            .enumerate()
            // Its place among all the subfolders is its colour in the rings.
            .filter_map(|(hue, &id)| scan.folder(id).map(|folder| (hue, id, *folder)))
            .filter(|(_, _, folder)| {
                folder.flags & REMOVED == 0 && folder.allocated > 0 && folder.allocated >= self.filter.least
            })
            .take(14)
            .enumerate()
            .map(|(index, (hue, id, folder))| {
                div()
                    .id(("storage-legend", index))
                    .h(px(26.0))
                    .px(px(8.0))
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .rounded(px(5.0))
                    .cursor_pointer()
                    .when(hovered == Some(id), |this| this.bg(rgb(theme::bg_hover())))
                    .hover(|this| this.bg(rgb(theme::bg_hover())))
                    .on_hover(cx.listener(move |view, over: &bool, _, cx| {
                        if *over {
                            view.hovered = Some(Item::Folder(id));
                            cx.notify();
                        }
                    }))
                    .on_click(cx.listener(move |view, _, _, cx| view.set_focus(id, cx)))
                    .child(div().size(px(10.0)).flex_shrink_0().rounded(px(3.0)).bg(storage_map::tone(hue, 0, dark)))
                    .child(name_cell(scan.name(id).to_string(), theme::fg(), false))
                    .child(div().flex_shrink_0().text_xs().text_color(rgb(theme::fg_secondary())).child(human_bytes(folder.allocated)))
                    .child(
                        div()
                            .w(px(44.0))
                            .flex_shrink_0()
                            .flex()
                            .justify_end()
                            .text_xs()
                            .text_color(rgb(theme::muted()))
                            .child(percent(fraction(folder.allocated, legend_total))),
                    )
            });
        div()
            .flex_1()
            .min_h(px(0.0))
            .flex()
            .flex_col()
            .child(div().flex_shrink_0().px(px(PAD - 6.0)).py(px(6.0)).child(trail))
            .child(
                div()
                    .flex_1()
                    .min_h(px(0.0))
                    .flex()
                    .gap(px(12.0))
                    .px(px(PAD))
                    .child(
                        div()
                            .id("storage-rings")
                            .flex_1()
                            .min_w(px(0.0))
                            .relative()
                            .cursor_pointer()
                            .on_mouse_move(cx.listener(|view, event: &MouseMoveEvent, _, cx| {
                                let found = view.ring_at(event.position);
                                let now = found.map(Item::Folder);
                                if view.hovered != now {
                                    view.hovered = now;
                                    cx.notify();
                                }
                            }))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|view, event: &MouseDownEvent, window, cx| {
                                    let (center, radius) = ring_geometry(view.map_bounds.get());
                                    let distance = (event.position - center).magnitude() as f32;
                                    if distance < radius * HUB {
                                        // The middle: one level up.
                                        let up = view.scan().and_then(|scan| scan.folder(view.focus)).map(|folder| folder.parent);
                                        if let Some(up) = up.filter(|up| *up != storage::NO_PARENT) {
                                            view.set_focus(up, cx);
                                        }
                                        return;
                                    }
                                    let Some(id) = view.ring_at(event.position) else {
                                        return;
                                    };
                                    if event.click_count >= 2 {
                                        if let Some(path) = view.scan().map(|scan| scan.path(id)) {
                                            view.show_in_pane(path, false, window, cx);
                                        }
                                    } else {
                                        view.selected = Some(Row::Folder { id, depth: 0 });
                                        view.set_focus(id, cx);
                                    }
                                }),
                            )
                            .child(picture)
                            .child(
                                div()
                                    .absolute()
                                    .inset_0()
                                    .flex()
                                    .flex_col()
                                    .items_center()
                                    .justify_center()
                                    .child(
                                        div()
                                            .max_w(px(150.0))
                                            .text_sm()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(rgb(theme::fg()))
                                            .overflow_hidden()
                                            .text_ellipsis()
                                            .whitespace_nowrap()
                                            .child(title),
                                    )
                                    .child(div().text_xs().text_color(rgb(theme::fg_secondary())).child(human_bytes(size))),
                            ),
                    )
                    .child(
                        div()
                            .w(px(280.0))
                            .flex_shrink_0()
                            .py(px(8.0))
                            .flex()
                            .flex_col()
                            .gap(px(1.0))
                            .children(legend),
                    ),
            )
            .child(self.hover_line(&scan))
    }

    // The folder under `position` in the rings, if any.
    fn ring_at(&self, position: Point<Pixels>) -> Option<u32> {
        let (center, radius) = ring_geometry(self.map_bounds.get());
        let offset = position - center;
        let (dx, dy) = (f32::from(offset.x), f32::from(offset.y));
        let distance = (dx * dx + dy * dy).sqrt();
        let hub = radius * HUB;
        if distance < hub || distance > radius {
            return None;
        }
        let ring = ((distance - hub) / ((radius - hub) / f32::from(RINGS))) as u8;
        // From twelve o'clock, clockwise, as the arcs are laid out.
        let angle = dx.atan2(-dy).rem_euclid(TAU);
        storage_map::segment_at(&self.segments.borrow(), ring, angle).map(|segment| segment.id)
    }
}

// The rings' centre and outer radius in the area they are drawn in.
fn ring_geometry(area: Bounds<Pixels>) -> (Point<Pixels>, f32) {
    let radius = (f32::from(area.size.width).min(f32::from(area.size.height)) / 2.0 - 8.0).max(0.0);
    (area.center(), radius)
}

// One arc of a ring as a filled outline: out along the outer edge, back
// along the inner one. Its ends stand a hair apart from its neighbours'.
fn arc_path(center: Point<Pixels>, inner: f32, outer: f32, start: f32, end: f32) -> Option<Path<Pixels>> {
    let full = end - start >= TAU - 0.001;
    let gap = if full || end - start < 0.02 { 0.0 } else { 0.004 };
    let (start, end) = (start + gap, end - gap);
    if end <= start || outer <= inner {
        return None;
    }
    let steps = ((end - start) / 0.025).ceil().max(2.0) as usize;
    let point = |radius: f32, angle: f32| {
        Point::new(center.x + px(radius * angle.sin()), center.y - px(radius * angle.cos()))
    };
    let mut builder = PathBuilder::fill();
    builder.move_to(point(outer, start));
    for step in 1..=steps {
        builder.line_to(point(outer, start + (end - start) * step as f32 / steps as f32));
    }
    if inner > 0.0 {
        for step in (0..=steps).rev() {
            builder.line_to(point(inner, start + (end - start) * step as f32 / steps as f32));
        }
    } else {
        builder.line_to(center);
    }
    builder.close();
    builder.build().ok()
}

impl ExplorerPane {
    /// Opens the storage analysis of `root` in place of the listing.
    pub(crate) fn analyze_storage(&mut self, root: String, cx: &mut Context<Self>) {
        let pane = cx.entity().downgrade();
        let opened_at = self.cwd.clone();
        self.storage = Some(cx.new(|cx| StorageView::new(root, opened_at, pane, cx)));
        cx.notify();
    }

    /// Back to the listing.
    pub(crate) fn close_storage(&mut self, cx: &mut Context<Self>) {
        if self.storage.take().is_some() {
            cx.notify();
        }
    }

    /// What "Analisar espaço" reads: the one folder or drive selected, or
    /// the folder on screen. `None` where there is no folder on disk (This
    /// PC with nothing selected, the Recycle Bin, a phone).
    pub(crate) fn storage_target(&self) -> Option<String> {
        let selected = self.selected_paths();
        if let [one] = selected.as_slice() {
            let entry = self.filtered_entries.iter().find(|entry| crate::explorer::same_path(&entry.path, one));
            if entry.is_some_and(|entry| entry.kind == "dir") && on_disk(one) {
                return Some(one.clone());
            }
        }
        on_disk(&self.cwd).then(|| self.cwd.clone())
    }

    /// Runs "Analisar espaço" from a shortcut or a menu.
    pub(crate) fn analyze_storage_here(&mut self, cx: &mut Context<Self>) {
        match self.storage_target() {
            Some(root) => self.analyze_storage(root, cx),
            None => {
                self.set_status(
                    crate::explorer::StatusLevel::Info,
                    t!("Escolha um disco ou uma pasta para analisar o espaço.").to_string(),
                );
                cx.notify();
            }
        }
    }
}

/// An absolute native filesystem path that the storage walk can open,
/// rather than a virtual shell location or path relative to the process.
pub(crate) fn on_disk(path: &str) -> bool {
    std::path::Path::new(path).is_absolute()
        && !crate::explorer::recycle_bin::is_recycle_bin(path)
}

#[cfg(test)]
mod tests {
    // Not a glob: `gpui::*` above brings a `test` attribute of its own.
    use super::{Category, Filter, grouped, on_disk};

    #[test]
    fn only_folders_on_a_disk_are_analyzed() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("storage fixture");
        std::fs::create_dir(&folder).unwrap();
        assert!(folder.is_dir());
        assert!(on_disk(&folder.to_string_lossy()));

        #[cfg(windows)]
        {
            assert!(on_disk(r"C:\"));
            assert!(on_disk(r"D:\Projetos"));
            assert!(on_disk(r"\\servidor\pasta"));
            assert!(!on_disk("C:relative"));
            assert!(!on_disk("/relative-to-current-drive"));
        }

        #[cfg(not(windows))]
        {
            assert!(on_disk("/"));
            assert!(on_disk("/home/projects"));
            assert!(!on_disk(r"C:\"));
            assert!(!on_disk(r"\\servidor\pasta"));
        }

        assert!(!on_disk("relative/folder"));
        assert!(!on_disk(crate::explorer::places::THIS_PC));
        assert!(!on_disk(crate::explorer::recycle_bin::RECYCLE_BIN));
        let phone = format!(r"{}\\?\usb#device", crate::explorer::places::THIS_PC);
        assert!(!on_disk(&phone));
        assert!(!on_disk(""));
    }

    #[test]
    fn a_file_filter_holds_kind_and_least_size() {
        let filter = Filter { category: Some(Category::Images), least: 100, ..Filter::default() };
        assert!(filter.file("Foto.JPG", 500));
        assert!(!filter.file("Foto.JPG", 50), "too small");
        assert!(!filter.file("filme.mp4", 500), "another kind");
        assert!(!filter.file(".jpg", 500), "a dot file has no extension");
        assert!(Filter::default().file("qualquer", 0));
    }

    #[test]
    fn counts_have_their_thousands_apart() {
        prime_files_core::i18n::set_language(prime_files_core::i18n::Lang::Pt);
        assert_eq!(grouped(2_275_459), "2.275.459");
        assert_eq!(grouped(999), "999");
        assert_eq!(grouped(1_000), "1.000");
    }
}
