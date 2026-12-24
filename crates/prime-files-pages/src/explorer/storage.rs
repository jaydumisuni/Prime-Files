//! "Analisar espaço": how much of a drive or folder each folder holds, as
//! TreeSize shows it (`view::storage` draws it).
//!
//! What makes it fast, measured on this machine's C: (`docs/PERFORMANCE.md`):
//!
//! - Each folder is opened by its name *relative to its parent's open
//!   handle* (`NtOpenFile` with a root directory), not by its full path.
//!   A full path is parsed and checked again from the drive's root on every
//!   open, which for a folder ten levels down is ten lookups instead of one.
//! - A folder is read with `NtQueryDirectoryFile` into a 256 KB buffer
//!   (`FindFirstFileEx`'s large fetch asks for 64 KB), and the size on disk
//!   comes in the same answer, so no file is ever opened.
//! - Many folders are read at once: the walk waits on the file system, not
//!   the processor, so there are more readers than cores.
//! - Only folders are kept, ~40 bytes each plus the name. A file is added to
//!   its folder's totals and forgotten, except the largest few, kept for
//!   "Maiores arquivos"; a folder's own files are read again, alone, when
//!   the person opens it in the tree. C: has ten times more files than
//!   folders, so this keeps a whole drive in tens of MB rather than hundreds.
//!
//! The administrator's way in (reading the master file table, as the
//! indexer service does for the search) would be faster still, but it
//! needs the service and the service hides other profiles by design.
//! Listing goes where the person's own rights go, which is what they can
//! free anyway.

use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use prime_files_core::telemetry::LogErr;

/// The parent of the folder scanned.
pub(crate) const NO_PARENT: u32 = u32::MAX;
/// A junction or symbolic link: named, not followed. One pointing at a
/// parent would walk forever, and the rest count space that is elsewhere.
pub(crate) const LINK: u8 = 1;
/// Online only (OneDrive and the like): listing it makes the sync app fetch
/// it from the network, and none of it is on the disk.
pub(crate) const CLOUD: u8 = 2;
/// Could not be opened: access denied, or gone since its parent was read.
pub(crate) const DENIED: u8 = 4;
/// The read stopped partway: what it holds is at least this.
pub(crate) const PARTIAL: u8 = 8;
/// Sent to the Recycle Bin from the analysis: counts as nothing, and is not
/// listed.
pub(crate) const REMOVED: u8 = 16;

/// How many of the largest files are kept.
pub(crate) const TOP_FILES: usize = 500;
/// How many of the largest files of each [`Category`] are kept besides: the
/// 500 largest of a drive are mostly videos and disk images, and a filter
/// for pictures would find none among them.
pub(crate) const TOP_BY_CATEGORY: usize = 200;
/// How many folders a name filter lists.
pub(crate) const MATCHES: usize = 2_000;

/// A kind of file, by its extension, for the filters.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Category {
    Images,
    Videos,
    Sounds,
    Documents,
    Archives,
    Programs,
}

impl Category {
    pub(crate) const ALL: [Category; 6] = [
        Category::Images,
        Category::Videos,
        Category::Sounds,
        Category::Documents,
        Category::Archives,
        Category::Programs,
    ];

    /// The category of a lowercase extension, by the lists the search's
    /// `tipo:` filter uses.
    pub(crate) fn of(extension: &str) -> Option<Category> {
        use super::everything::{ARCHIVES, DOCUMENTS, IMAGES, PROGRAMS, SOUNDS, VIDEOS};
        let lists = [IMAGES, VIDEOS, SOUNDS, DOCUMENTS, ARCHIVES, PROGRAMS];
        lists.iter().position(|list| list.contains(&extension)).map(|index| Category::ALL[index])
    }

    fn index(self) -> usize {
        self as usize
    }
}
// Bytes asked of the file system per read of a folder. Most folders fit in
// one; System32's 5,000 names take two.
const BUFFER_BYTES: usize = 256 * 1024;
// Extensions longer than this are not a file type: `.2024-backup-final`.
const LONGEST_EXTENSION: usize = 12;

/// Counts the walk publishes as it goes, for the screen to show.
#[derive(Default)]
pub(crate) struct Progress {
    pub files: AtomicU64,
    pub folders: AtomicU64,
    pub bytes: AtomicU64,
    /// Bytes on the disk so far: against a drive's used space, how far the
    /// walk has come.
    pub allocated: AtomicU64,
    /// [`PHASE_WALK`] or [`PHASE_TABLE`].
    pub phase: std::sync::atomic::AtomicU8,
}

/// A folder of the scan, with everything under it added up.
#[derive(Clone, Copy, Default)]
pub(crate) struct Folder {
    pub parent: u32,
    name_start: u32,
    name_len: u32,
    pub flags: u8,
    /// Bytes of the files under it.
    pub size: u64,
    /// Bytes they take on the disk: clusters, after compression, nothing for
    /// online-only files.
    pub allocated: u64,
    /// Files under it, at any depth.
    pub files: u64,
    /// Folders under it, at any depth.
    pub folders: u64,
    /// Files directly in it.
    pub own_files: u32,
    /// Bytes of the files directly in it.
    pub own_size: u64,
    /// Bytes they take on the disk.
    pub own_allocated: u64,
}

/// One of the largest files.
pub(crate) struct BigFile {
    pub folder: u32,
    pub name: String,
    pub size: u64,
    pub allocated: u64,
}

/// The files of one extension.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Kind {
    /// Lowercase, without the dot; empty for names without one.
    pub extension: String,
    pub category: Option<Category>,
    pub files: u64,
    pub size: u64,
    pub allocated: u64,
}

/// A finished scan.
pub(crate) struct Scan {
    /// What was scanned, as the person gave it.
    pub root: String,
    /// By id; 0 is the root, and a folder's id is always above its parent's.
    pub folders: Vec<Folder>,
    names: String,
    // Each folder's subfolders, largest first: `children[child_start[id]..child_start[id + 1]]`.
    child_start: Vec<u32>,
    children: Vec<u32>,
    /// The largest files, largest first.
    pub top_files: Vec<BigFile>,
    /// The largest of each [`Category`], by its index.
    pub top_by_category: Vec<Vec<BigFile>>,
    // Each folder's name lowercased, for the name filter: (start, length)
    // in `lower_names`. An arena of its own, as lowercasing can change a
    // name's length in bytes.
    lower: Vec<(u32, u32)>,
    lower_names: String,
    /// Every extension, largest first.
    pub kinds: Vec<Kind>,
    pub took: Duration,
    pub source: Source,
}

impl Scan {
    pub fn name(&self, id: u32) -> &str {
        let Some(folder) = self.folders.get(id as usize) else {
            return "";
        };
        let start = folder.name_start as usize;
        self.names.get(start..start + folder.name_len as usize).unwrap_or("")
    }

    /// The subfolders of `id`, largest first.
    pub fn children(&self, id: u32) -> &[u32] {
        let id = id as usize;
        match (self.child_start.get(id), self.child_start.get(id + 1)) {
            (Some(&start), Some(&end)) => self.children.get(start as usize..end as usize).unwrap_or(&[]),
            _ => &[],
        }
    }

    pub fn folder(&self, id: u32) -> Option<&Folder> {
        self.folders.get(id as usize)
    }

    /// The folder's full path.
    pub fn path(&self, id: u32) -> String {
        let mut parts = Vec::new();
        let mut at = id;
        // Ids only go down towards the root; the bound is for a table that
        // does not add up, which should never happen.
        while at != 0 && parts.len() < self.folders.len() {
            let Some(folder) = self.folders.get(at as usize) else {
                break;
            };
            parts.push(self.name(at));
            at = folder.parent;
        }
        let mut path = std::path::PathBuf::from(&self.root);
        #[cfg(windows)]
        if self.root.len() == 2 && self.root.ends_with(':') {
            path = std::path::PathBuf::from(format!("{}\\", self.root));
        }
        for part in parts.iter().rev() {
            path.push(part);
        }
        path.to_string_lossy().into_owned()
    }

    /// The native path of a file whose parent is in this scan.
    pub fn file_path(&self, folder: u32, name: &str) -> String {
        std::path::Path::new(&self.path(folder)).join(name).to_string_lossy().into_owned()
    }

    /// The largest files of `category`, or of all.
    pub fn largest(&self, category: Option<Category>) -> &[BigFile] {
        match category {
            Some(category) => self.top_by_category.get(category.index()).map_or(&[], Vec::as_slice),
            None => &self.top_files,
        }
    }

    /// Folders whose name holds `text` (lowercase), largest first, at most
    /// [`MATCHES`]. A scan of the names, a few ms for a whole drive.
    pub fn matching_folders(&self, text: &str) -> Vec<u32> {
        let mut found: Vec<u32> = self
            .lower
            .iter()
            .enumerate()
            .skip(1)
            .filter(|(id, _)| self.folders[*id].flags & REMOVED == 0)
            .filter(|(_, (start, length))| {
                self.lower_names.get(*start as usize..(*start + *length) as usize).is_some_and(|name| name.contains(text))
            })
            .map(|(id, _)| id as u32)
            .collect();
        found.sort_by_key(|&id| Reverse((self.folders[id as usize].allocated, self.folders[id as usize].size)));
        found.truncate(MATCHES);
        found
    }

    /// Whether `id` is `folder` or inside it.
    pub fn is_inside(&self, mut id: u32, folder: u32) -> bool {
        for _ in 0..self.folders.len() {
            if id == folder {
                return true;
            }
            match self.folders.get(id as usize) {
                Some(found) if found.parent != NO_PARENT => id = found.parent,
                _ => return false,
            }
        }
        false
    }

    // Takes what went away off every folder above `id`, `id` included.
    fn subtract_up(&mut self, mut id: u32, size: u64, allocated: u64, files: u64, folders: u64) {
        for _ in 0..self.folders.len() {
            let Some(folder) = self.folders.get_mut(id as usize) else {
                return;
            };
            folder.size = folder.size.saturating_sub(size);
            folder.allocated = folder.allocated.saturating_sub(allocated);
            folder.files = folder.files.saturating_sub(files);
            folder.folders = folder.folders.saturating_sub(folders);
            if folder.parent == NO_PARENT {
                return;
            }
            id = folder.parent;
        }
    }

    /// A folder gone from the disk: out of the totals above it and of the
    /// lists. The root stays.
    pub fn remove_folder(&mut self, id: u32) {
        let Some(&folder) = self.folders.get(id as usize) else {
            return;
        };
        if id == 0 || folder.flags & REMOVED != 0 {
            return;
        }
        self.subtract_up(folder.parent, folder.size, folder.allocated, folder.files, folder.folders + 1);
        if let Some(gone) = self.folders.get_mut(id as usize) {
            gone.flags |= REMOVED;
            gone.size = 0;
            gone.allocated = 0;
        }
        let inside = |file: &BigFile, scan: &Scan| scan.is_inside(file.folder, id);
        let keep: Vec<bool> = self.top_files.iter().map(|file| !inside(file, self)).collect();
        let mut flags = keep.into_iter();
        self.top_files.retain(|_| flags.next().unwrap_or(true));
        for index in 0..self.top_by_category.len() {
            let keep: Vec<bool> = self.top_by_category[index].iter().map(|file| !inside(file, self)).collect();
            let mut flags = keep.into_iter();
            self.top_by_category[index].retain(|_| flags.next().unwrap_or(true));
        }
    }

    /// A file of `folder` gone from the disk.
    pub fn remove_file(&mut self, folder: u32, name: &str, size: u64, allocated: u64) {
        if self.folders.get(folder as usize).is_none() {
            return;
        }
        self.subtract_up(folder, size, allocated, 1, 0);
        if let Some(own) = self.folders.get_mut(folder as usize) {
            own.own_files = own.own_files.saturating_sub(1);
            own.own_size = own.own_size.saturating_sub(size);
            own.own_allocated = own.own_allocated.saturating_sub(allocated);
        }
        let other = |file: &BigFile| !(file.folder == folder && file.name == name);
        self.top_files.retain(other);
        for files in &mut self.top_by_category {
            files.retain(other);
        }
    }

    /// Folders that could not be read, and so count as empty.
    pub fn unread(&self) -> usize {
        self.folders.iter().filter(|folder| folder.flags & (DENIED | PARTIAL) != 0).count()
    }
}

/// What a folder listing says of one name.
pub(crate) struct Entry<'a> {
    /// UTF-16, as the file system has it.
    pub name: &'a [u16],
    pub dir: bool,
    pub link: bool,
    pub cloud: bool,
    pub size: u64,
    pub allocated: u64,
}

/// One file of a folder, for the tree.
#[derive(Clone, Debug)]
pub(crate) struct FileRow {
    pub name: String,
    pub size: u64,
    pub allocated: u64,
}

/// The files directly in `path`, largest first. Its own small read, for the
/// folder opened in the tree.
pub(crate) fn list_files(path: &str) -> std::io::Result<Vec<FileRow>> {
    let dir = platform::Dir::open_path(path)?;
    let mut buffer = vec![0u64; BUFFER_BYTES / 8];
    let mut files = Vec::new();
    dir.read(&mut buffer, &mut |entry| {
        if !entry.dir {
            files.push(FileRow { name: String::from_utf16_lossy(entry.name), size: entry.size, allocated: entry.allocated });
        }
    })?;
    files.sort_by(|left, right| {
        (right.allocated, right.size).cmp(&(left.allocated, left.size)).then_with(|| left.name.cmp(&right.name))
    });
    Ok(files)
}

/// How many folders are read at once. Above the cores, as the walk waits on
/// the file system; the measure is in `docs/PERFORMANCE.md`.
pub(crate) fn readers() -> usize {
    let cores = std::thread::available_parallelism().map_or(4, std::num::NonZero::get);
    (cores * 3).clamp(8, 48)
}

// A folder waiting to be read: the folder that holds it, open, and its name
// there. The root has no parent and is opened by its path.
struct Job {
    id: u32,
    parent: Option<Arc<platform::Dir>>,
    name: Box<[u16]>,
}

struct Shared {
    root: String,
    // Folders waiting, and how many readers are reading one.
    queue: Mutex<(Vec<Job>, usize)>,
    wake: Condvar,
    next_id: AtomicU32,
    progress: Arc<Progress>,
    cancel: Arc<AtomicBool>,
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct Top {
    // First: the order is by the room a file takes, not the size it names.
    allocated: u64,
    size: u64,
    folder: u32,
    name: Box<str>,
}

#[derive(Default)]
struct KindTotals {
    files: u64,
    size: u64,
    allocated: u64,
    category: Option<Category>,
}

// What one reader found. Merged once at the end, so the readers share
// nothing but the queue while they work.
#[derive(Default)]
struct Found {
    // A folder as its parent's listing named it: (id, parent, name in
    // `names`, flags).
    named: Vec<(u32, u32, u32, u32, u8)>,
    // A folder's own files, as its own read found them: (id, size,
    // allocated, files, flags).
    read: Vec<(u32, u64, u64, u32, u8)>,
    names: String,
    top: BinaryHeap<Reverse<Top>>,
    top_by_category: [BinaryHeap<Reverse<Top>>; 6],
    kinds: HashMap<Box<str>, KindTotals>,
}

impl Found {
    fn name(&mut self, id: u32, parent: u32, name: &[u16], flags: u8) {
        let start = self.names.len();
        self.names.extend(char::decode_utf16(name.iter().copied()).map(|unit| unit.unwrap_or(char::REPLACEMENT_CHARACTER)));
        self.named.push((id, parent, start as u32, (self.names.len() - start) as u32, flags));
    }

    // Adds the file to its extension's totals and says its category, found
    // once per extension and kept with the totals.
    fn count_kind(&mut self, name: &[u16], size: u64, allocated: u64) -> Option<Category> {
        // The extension lowercased in place, without a String per file: C:
        // has millions of files and a few hundred extensions.
        let mut key = [0u8; LONGEST_EXTENSION];
        let mut length = 0;
        if let Some(dot) = name.iter().rposition(|&unit| unit == u16::from(b'.'))
            && dot > 0
        {
            let extension = &name[dot + 1..];
            if extension.len() <= LONGEST_EXTENSION && extension.iter().all(|&unit| unit < 0x80 && unit != 0x20) {
                for (slot, &unit) in key.iter_mut().zip(extension) {
                    *slot = (unit as u8).to_ascii_lowercase();
                }
                length = extension.len();
            }
        }
        self.count_extension(std::str::from_utf8(&key[..length]).unwrap_or(""), size, allocated)
    }

    fn count_extension(&mut self, text: &str, size: u64, allocated: u64) -> Option<Category> {
        // `entry` would take a boxed key for every file, found or not.
        if !self.kinds.contains_key(text) {
            self.kinds.insert(text.into(), KindTotals { category: Category::of(text), ..KindTotals::default() });
        }
        let totals = self.kinds.get_mut(text)?;
        totals.files += 1;
        totals.size += size;
        totals.allocated += allocated;
        totals.category
    }

    fn consider_top(&mut self, folder: u32, name: &[u16], size: u64, allocated: u64, category: Option<Category>) {
        self.offer_top(folder, size, allocated, category, || String::from_utf16_lossy(name).into());
    }

    fn offer_top(
        &mut self,
        folder: u32,
        size: u64,
        allocated: u64,
        category: Option<Category>,
        make_name: impl FnOnce() -> Box<str>,
    ) {
        let mut make_name = Some(make_name);
        let mut text: Option<Box<str>> = None;
        let mut offer = |heap: &mut BinaryHeap<Reverse<Top>>, most: usize| {
            if heap.len() >= most && heap.peek().is_some_and(|smallest| (smallest.0.allocated, smallest.0.size) >= (allocated, size)) {
                return;
            }
            // The name is made once, and only for a file that gets in.
            if text.is_none() {
                text = make_name.take().map(|make| make());
            }
            let name = text.clone().unwrap_or_default();
            heap.push(Reverse(Top { size, folder, name, allocated }));
            if heap.len() > most {
                heap.pop();
            }
        };
        offer(&mut self.top, TOP_FILES);
        if let Some(category) = category
            && let Some(heap) = self.top_by_category.get_mut(category.index())
        {
            offer(heap, TOP_BY_CATEGORY);
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Scans `root` with `readers` folders read at once. `None` when `cancel`
/// was set before the end, or the root itself cannot be read.
pub(crate) fn scan(root: &str, readers: usize, progress: Arc<Progress>, cancel: Arc<AtomicBool>) -> Option<Scan> {
    let started = Instant::now();
    // The root must open; past it, a folder that does not counts as empty.
    if let Err(error) = platform::Dir::open_path(root) {
        tracing::info!("storage scan: {root} cannot be read: {error}");
        return None;
    }
    let shared = Arc::new(Shared {
        root: root.to_string(),
        queue: Mutex::new((vec![Job { id: 0, parent: None, name: Box::default() }], 0)),
        wake: Condvar::new(),
        next_id: AtomicU32::new(1),
        progress,
        cancel,
    });
    let handles: Vec<_> = (0..readers.max(1))
        .filter_map(|_| {
            let shared = shared.clone();
            std::thread::Builder::new()
                .name("prime-files-storage-scan".into())
                // A 256 KB buffer on the heap and a few names: the default
                // 1 MB stack times dozens of readers is memory for nothing.
                .stack_size(256 * 1024)
                .spawn(move || read_folders(&shared))
                .log_err()
        })
        .collect();
    let mut found = Vec::with_capacity(handles.len());
    for handle in handles {
        match handle.join() {
            Ok(one) => found.push(one),
            Err(_) => tracing::error!("a storage scan reader panicked"),
        }
    }
    if shared.cancel.load(Ordering::Relaxed) {
        return None;
    }
    let count = shared.next_id.load(Ordering::Relaxed) as usize;
    let mut scan = assemble(root, count, found);
    scan.took = started.elapsed();
    Some(scan)
}

fn read_folders(shared: &Shared) -> Found {
    let mut found = Found::default();
    let mut buffer = vec![0u64; BUFFER_BYTES / 8];
    let mut subfolders: Vec<(Box<[u16]>, u8)> = Vec::new();
    loop {
        let job = {
            let mut queue = lock(&shared.queue);
            loop {
                if let Some(job) = queue.0.pop() {
                    queue.1 += 1;
                    break Some(job);
                }
                if queue.1 == 0 {
                    break None;
                }
                queue = shared.wake.wait(queue).unwrap_or_else(std::sync::PoisonError::into_inner);
            }
        };
        let Some(job) = job else {
            shared.wake.notify_all();
            return found;
        };
        let mut jobs = Vec::new();
        if !shared.cancel.load(Ordering::Relaxed) {
            read_one(shared, job, &mut found, &mut buffer, &mut subfolders, &mut jobs);
        }
        let mut queue = lock(&shared.queue);
        // Taken from the end: depth first, so the queue holds one branch of
        // open parents rather than a whole level of the drive.
        queue.0.extend(jobs);
        queue.1 -= 1;
        drop(queue);
        shared.wake.notify_all();
    }
}

fn read_one(
    shared: &Shared,
    job: Job,
    found: &mut Found,
    buffer: &mut [u64],
    subfolders: &mut Vec<(Box<[u16]>, u8)>,
    jobs: &mut Vec<Job>,
) {
    let opened = match &job.parent {
        None => platform::Dir::open_path(&shared.root),
        Some(parent) => parent.open_child(&job.name),
    };
    // The parent's handle closes once its last subfolder is open.
    drop(job.parent);
    let dir = match opened {
        Ok(dir) => dir,
        Err(_) => {
            found.read.push((job.id, 0, 0, 0, DENIED));
            return;
        }
    };
    let (mut size, mut allocated, mut files) = (0u64, 0u64, 0u32);
    subfolders.clear();
    let read = dir.read(buffer, &mut |entry| {
        if entry.dir {
            let flags = if entry.link { LINK } else if entry.cloud { CLOUD } else { 0 };
            subfolders.push((entry.name.into(), flags));
        } else {
            size += entry.size;
            allocated += entry.allocated;
            files += 1;
            let category = found.count_kind(entry.name, entry.size, entry.allocated);
            found.consider_top(job.id, entry.name, entry.size, entry.allocated, category);
        }
    });
    found.read.push((job.id, size, allocated, files, if read.is_err() { PARTIAL } else { 0 }));
    shared.progress.files.fetch_add(u64::from(files), Ordering::Relaxed);
    shared.progress.folders.fetch_add(1, Ordering::Relaxed);
    shared.progress.bytes.fetch_add(size, Ordering::Relaxed);
    shared.progress.allocated.fetch_add(allocated, Ordering::Relaxed);
    if subfolders.is_empty() {
        return;
    }
    let dir = Arc::new(dir);
    let first = shared.next_id.fetch_add(subfolders.len() as u32, Ordering::Relaxed);
    for (offset, (name, flags)) in subfolders.drain(..).enumerate() {
        let id = first + offset as u32;
        found.name(id, job.id, &name, flags);
        if flags == 0 {
            jobs.push(Job { id, parent: Some(dir.clone()), name });
        }
    }
}

fn assemble(root: &str, count: usize, found: Vec<Found>) -> Scan {
    let mut folders = vec![Folder { parent: NO_PARENT, ..Folder::default() }; count.max(1)];
    let mut names = String::with_capacity(found.iter().map(|one| one.names.len()).sum::<usize>() + root.len());
    names.push_str(root);
    folders[0].name_len = root.len() as u32;
    let mut top: Vec<Top> = Vec::new();
    let mut top_by_category: Vec<Vec<Top>> = (0..Category::ALL.len()).map(|_| Vec::new()).collect();
    let mut kinds: HashMap<Box<str>, KindTotals> = HashMap::new();
    for one in found {
        for (id, parent, start, length, flags) in one.named {
            let Some(folder) = folders.get_mut(id as usize) else {
                continue;
            };
            let text = one.names.get(start as usize..(start + length) as usize).unwrap_or("");
            folder.parent = parent;
            folder.name_start = names.len() as u32;
            folder.name_len = text.len() as u32;
            folder.flags |= flags;
            names.push_str(text);
        }
        for (id, size, allocated, files, flags) in one.read {
            let Some(folder) = folders.get_mut(id as usize) else {
                continue;
            };
            folder.size = size;
            folder.allocated = allocated;
            folder.files = u64::from(files);
            folder.own_files = files;
            folder.own_size = size;
            folder.own_allocated = allocated;
            folder.flags |= flags;
        }
        top.extend(one.top.into_iter().map(|Reverse(entry)| entry));
        for (into, heap) in top_by_category.iter_mut().zip(one.top_by_category) {
            into.extend(heap.into_iter().map(|Reverse(entry)| entry));
        }
        for (extension, totals) in one.kinds {
            let into = kinds.entry(extension).or_default();
            into.files += totals.files;
            into.size += totals.size;
            into.allocated += totals.allocated;
            into.category = totals.category;
        }
    }
    // Children before parents: every id is above its parent's, so walking
    // down from the last adds each folder in whole to the one above.
    for id in (1..folders.len()).rev() {
        let folder = folders[id];
        let parent = folder.parent as usize;
        if parent >= id {
            continue;
        }
        let above = &mut folders[parent];
        above.size += folder.size;
        above.allocated += folder.allocated;
        above.files += folder.files;
        above.folders += folder.folders + 1;
    }

    let largest_first = |mut files: Vec<Top>, most: usize| -> Vec<BigFile> {
        files.sort_by(|left, right| right.cmp(left));
        files.truncate(most);
        files
            .into_iter()
            .map(|entry| BigFile { folder: entry.folder, name: entry.name.into(), size: entry.size, allocated: entry.allocated })
            .collect()
    };
    let mut kinds: Vec<Kind> = kinds
        .into_iter()
        .map(|(extension, totals)| Kind {
            extension: extension.into(),
            files: totals.files,
            size: totals.size,
            allocated: totals.allocated,
            category: totals.category,
        })
        .collect();
    kinds.sort_by(|left, right| {
        (right.allocated, right.size).cmp(&(left.allocated, left.size)).then_with(|| left.extension.cmp(&right.extension))
    });
    let mut scan = Scan {
        root: root.to_string(),
        folders,
        names,
        child_start: Vec::new(),
        children: Vec::new(),
        top_files: largest_first(top, TOP_FILES),
        top_by_category: top_by_category.into_iter().map(|files| largest_first(files, TOP_BY_CATEGORY)).collect(),
        lower: Vec::new(),
        lower_names: String::new(),
        kinds,
        took: Duration::ZERO,
        source: Source::Walk,
    };
    scan.index();
    scan
}

impl Scan {
    // The lookups built from `folders`: each folder's subfolders largest
    // first, and the lowercase names the name filter reads.
    fn index(&mut self) {
        let folders = &self.folders;
        let mut child_start = vec![0u32; folders.len() + 1];
        for (id, folder) in folders.iter().enumerate().skip(1) {
            if (folder.parent as usize) < id {
                child_start[folder.parent as usize + 1] += 1;
            }
        }
        for index in 1..child_start.len() {
            child_start[index] += child_start[index - 1];
        }
        let mut children = vec![0u32; child_start[folders.len()] as usize];
        let mut next = child_start.clone();
        for (id, folder) in folders.iter().enumerate().skip(1) {
            if (folder.parent as usize) < id {
                let slot = &mut next[folder.parent as usize];
                children[*slot as usize] = id as u32;
                *slot += 1;
            }
        }
        for id in 0..folders.len() {
            let range = child_start[id] as usize..child_start[id + 1] as usize;
            children[range].sort_by(|&left, &right| {
                let (left, right) = (&folders[left as usize], &folders[right as usize]);
                // By the room taken: Windows' container layers name 70 GB
                // and hold 6, and would rank among the largest for nothing.
                right.allocated.cmp(&left.allocated).then(right.size.cmp(&left.size))
            });
        }
        let mut lower = Vec::with_capacity(folders.len());
        let mut lower_names = String::with_capacity(self.names.len());
        for folder in folders {
            let start = folder.name_start as usize;
            let name = self.names.get(start..start + folder.name_len as usize).unwrap_or("");
            let at = lower_names.len() as u32;
            lower_names.push_str(&name.to_lowercase());
            lower.push((at, lower_names.len() as u32 - at));
        }
        self.child_start = child_start;
        self.children = children;
        self.lower = lower;
        self.lower_names = lower_names;
    }

    /// Puts the scan `sub` of folder `at`'s contents in place of `at`'s
    /// (empty) contents: the folders the drive's table leaves out
    /// (`$Recycle.Bin`), walked on their own.
    pub(crate) fn graft(&mut self, at: u32, sub: Scan) {
        let Some(&root) = sub.folders.first() else {
            return;
        };
        if self.folders.get(at as usize).is_none() {
            return;
        }
        let base = self.folders.len() as u32;
        let place = |id: u32| if id == 0 { at } else { base + id - 1 };
        for (id, folder) in sub.folders.iter().enumerate().skip(1) {
            let name = sub.name(id as u32).to_string();
            let mut moved = *folder;
            moved.parent = place(folder.parent);
            moved.name_start = self.names.len() as u32;
            moved.name_len = name.len() as u32;
            self.names.push_str(&name);
            self.folders.push(moved);
        }
        if let Some(target) = self.folders.get_mut(at as usize) {
            target.own_files += root.own_files;
            target.own_size += root.own_size;
            target.own_allocated += root.own_allocated;
            target.flags |= root.flags & (DENIED | PARTIAL);
        }
        // `at`'s own totals and every folder's above it.
        let mut id = at;
        for _ in 0..self.folders.len() {
            let Some(folder) = self.folders.get_mut(id as usize) else {
                break;
            };
            folder.size += root.size;
            folder.allocated += root.allocated;
            folder.files += root.files;
            folder.folders += root.folders;
            if folder.parent == NO_PARENT {
                break;
            }
            id = folder.parent;
        }
        let moved = |files: Vec<BigFile>| files.into_iter().map(move |file| BigFile { folder: place(file.folder), ..file });
        let merge = |into: &mut Vec<BigFile>, more: Vec<BigFile>, most: usize| {
            into.extend(moved(more));
            into.sort_by_key(|file| Reverse((file.allocated, file.size)));
            into.truncate(most);
        };
        merge(&mut self.top_files, sub.top_files, TOP_FILES);
        for (into, more) in self.top_by_category.iter_mut().zip(sub.top_by_category) {
            merge(into, more, TOP_BY_CATEGORY);
        }
        for kind in sub.kinds {
            match self.kinds.iter_mut().find(|known| known.extension == kind.extension) {
                Some(known) => {
                    known.files += kind.files;
                    known.size += kind.size;
                    known.allocated += kind.allocated;
                }
                None => self.kinds.push(kind),
            }
        }
        self.kinds.sort_by(|left, right| {
            (right.allocated, right.size).cmp(&(left.allocated, left.size)).then_with(|| left.extension.cmp(&right.extension))
        });
        self.index();
    }
}

/// Where a scan's names came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Source {
    /// Each folder listed, as the person's rights allow.
    Walk,
    /// The drive's master file table, read by the indexer service: one
    /// sequential read, however cold the disk's cache, and the folders the
    /// person may not list (the system's own) counted too.
    Table,
}

/// [`Progress::phase`]: folders being listed.
pub(crate) const PHASE_WALK: u8 = 0;
/// [`Progress::phase`]: the indexer service reading the drive's table.
pub(crate) const PHASE_TABLE: u8 = 1;

/// The fastest way there is: the drive's table when the indexer service
/// answers for `root`'s drive, the walk otherwise (another file system, a
/// share, a service not installed or older than the table).
pub(crate) fn scan_fastest(root: &str, readers: usize, progress: Arc<Progress>, cancel: Arc<AtomicBool>) -> Option<Scan> {
    #[cfg(windows)]
    if let Some(scan) = table::scan(root, readers, &progress, &cancel) {
        return Some(scan);
    }
    if cancel.load(Ordering::Relaxed) {
        return None;
    }
    progress.phase.store(PHASE_WALK, Ordering::Relaxed);
    scan(root, readers, progress, cancel)
}

impl Found {
    // The same as `count_kind` and `consider_top`, for a name already text.
    fn add_file_named(&mut self, folder: u32, name: &str, size: u64, allocated: u64) {
        let mut key = [0u8; LONGEST_EXTENSION];
        let mut length = 0;
        if let Some((stem, extension)) = name.rsplit_once('.')
            && !stem.is_empty()
            && extension.len() <= LONGEST_EXTENSION
            && extension.bytes().all(|byte| byte.is_ascii() && byte != b' ')
        {
            for (slot, byte) in key.iter_mut().zip(extension.bytes()) {
                *slot = byte.to_ascii_lowercase();
            }
            length = extension.len();
        }
        let category = self.count_extension(std::str::from_utf8(&key[..length]).unwrap_or(""), size, allocated);
        self.offer_top(folder, size, allocated, category, || name.into());
    }
}

/// The analysis from the drive's table, as the indexer service streams it.
#[cfg(target_os = "windows")]
mod table {
    use std::sync::atomic::{AtomicBool, Ordering};

    use super::{Found, NO_PARENT, PHASE_TABLE, Progress, Scan, Source};

    // A name's place as the table streams in: outside what is analyzed, on
    // the way down to its root (how many folders of the root's path matched
    // so far), or a folder of the analysis by its id.
    const OUTSIDE: u32 = u32::MAX;
    const ON_PATH: u32 = 0x8000_0000;

    /// Builds the analysis of one folder from its volume's table.
    pub(super) struct Builder<'a> {
        // The root's folders below the drive, lowercase.
        path: Vec<String>,
        places: Vec<u32>,
        pub found: Found,
        // Each folder's own files: bytes, bytes on the disk, count.
        own: Vec<(u64, u64, u32)>,
        pub rooted: bool,
        // The records already counted, one bit each: a file's hard links
        // (WinSxS has tens of thousands) are one file on the disk.
        counted: Vec<u64>,
        progress: &'a Progress,
    }

    impl<'a> Builder<'a> {
        /// `None` for a root not on a drive letter.
        pub fn new(root: &str, progress: &'a Progress) -> Option<Self> {
            let root = root.replace('/', "\\");
            let mut parts = root.split('\\').filter(|part| !part.is_empty());
            let drive = parts.next()?;
            if drive.len() != 2 || !drive.ends_with(':') {
                return None;
            }
            Some(Self {
                path: parts.map(str::to_lowercase).collect(),
                places: Vec::new(),
                found: Found::default(),
                own: Vec::new(),
                rooted: false,
                counted: Vec::new(),
                progress,
            })
        }

        fn folder(&mut self, parent: u32, name: &str) -> u32 {
            let id = self.own.len() as u32;
            self.own.push((0, 0, 0));
            if id > 0 {
                let units: Vec<u16> = name.encode_utf16().collect();
                self.found.name(id, parent, &units, 0);
            }
            self.progress.folders.fetch_add(1, Ordering::Relaxed);
            id
        }

        // Whether `record` was counted before; marks it.
        fn seen(&mut self, record: u64) -> bool {
            let (word, bit) = ((record / 64) as usize, record % 64);
            // A record number far past any table is a bad reference: not
            // worth gigabytes of bits.
            if word > 64_000_000 {
                return false;
            }
            if word >= self.counted.len() {
                self.counted.resize(word + 1, 0);
            }
            let seen = self.counted[word] & (1 << bit) != 0;
            self.counted[word] |= 1 << bit;
            seen
        }

        /// The folders' own files, as a walk's reads would have found them.
        pub fn finish(&mut self) -> usize {
            for (id, (size, allocated, files)) in self.own.iter().enumerate() {
                self.found.read.push((id as u32, *size, *allocated, *files, 0));
            }
            self.own.len()
        }
    }

    impl prime_files_indexer::protocol::TableSink for Builder<'_> {
        fn entry(&mut self, parent: u32, name: &str, dir: bool, size: u64, allocated: u64, record: u64, _modified: u32) {
            let place = if parent == NO_PARENT {
                if self.path.is_empty() {
                    self.rooted = true;
                    self.folder(NO_PARENT, name)
                } else {
                    ON_PATH
                }
            } else {
                match self.places.get(parent as usize).copied().unwrap_or(OUTSIDE) {
                    OUTSIDE => OUTSIDE,
                    on_path if on_path & ON_PATH != 0 => {
                        let matched = (on_path & !ON_PATH) as usize;
                        if dir && self.path.get(matched).is_some_and(|wanted| name.to_lowercase() == *wanted) {
                            if matched + 1 == self.path.len() {
                                self.rooted = true;
                                self.folder(NO_PARENT, name)
                            } else {
                                ON_PATH | (matched as u32 + 1)
                            }
                        } else {
                            OUTSIDE
                        }
                    }
                    folder if dir => self.folder(folder, name),
                    folder => {
                        if !self.seen(record) {
                            if let Some(own) = self.own.get_mut(folder as usize) {
                                own.0 += size;
                                own.1 += allocated;
                                own.2 += 1;
                            }
                            self.found.add_file_named(folder, name, size, allocated);
                            self.progress.files.fetch_add(1, Ordering::Relaxed);
                            self.progress.bytes.fetch_add(size, Ordering::Relaxed);
                            self.progress.allocated.fetch_add(allocated, Ordering::Relaxed);
                        }
                        OUTSIDE
                    }
                }
            };
            self.places.push(place);
        }
    }

    /// The analysis of `root` from its drive's table; `None` when the
    /// service does not run, does not know the request (installed before
    /// it), or has not `root`'s drive.
    pub(super) fn scan(root: &str, readers: usize, progress: &std::sync::Arc<Progress>, cancel: &std::sync::Arc<AtomicBool>) -> Option<Scan> {
        if prime_files_indexer::client::status() != prime_files_indexer::client::Status::Running {
            return None;
        }
        let started = std::time::Instant::now();
        let mut builder = Builder::new(root, progress)?;
        let drive = root.get(..2)?.to_uppercase();
        progress.phase.store(PHASE_TABLE, Ordering::Relaxed);
        if let Err(error) = prime_files_indexer::client::table(&drive, &mut builder) {
            tracing::info!("storage: no table for {drive} from the indexer, walking instead: {error}");
            reset(progress);
            return None;
        }
        if !builder.rooted || cancel.load(Ordering::Relaxed) {
            reset(progress);
            return None;
        }
        let count = builder.finish();
        let found = std::mem::take(&mut builder.found);
        let mut scan = super::assemble(root, count, vec![found]);
        scan.source = Source::Table;
        // The service names `$Recycle.Bin` and leaves it empty (it holds
        // every user's bin): walked here, where the person's own is readable.
        let bins: Vec<u32> =
            scan.children(0).iter().copied().filter(|&id| scan.name(id).eq_ignore_ascii_case("$recycle.bin")).collect();
        for bin in bins {
            let path = scan.path(bin);
            if let Some(walked) = super::scan(&path, readers, std::sync::Arc::default(), cancel.clone()) {
                scan.graft(bin, walked);
            }
        }
        if cancel.load(Ordering::Relaxed) {
            return None;
        }
        scan.took = started.elapsed();
        tracing::info!("storage: {root} from the drive's table in {:?}", scan.took);
        Some(scan)
    }

    // The walk that follows starts its counts from zero.
    fn reset(progress: &Progress) {
        for count in [&progress.files, &progress.folders, &progress.bytes, &progress.allocated] {
            count.store(0, Ordering::Relaxed);
        }
    }

    #[cfg(test)]
    #[allow(clippy::unwrap_used)]
    mod tests {
        use prime_files_indexer::protocol::TableSink as _;

        use super::*;

        // A volume as the service streams it: parents first.
        fn stream(builder: &mut Builder<'_>) {
            builder.entry(NO_PARENT, "C:", true, 0, 0, 5, 0); // 0
            builder.entry(0, "Users", true, 0, 0, 30, 0); // 1
            builder.entry(0, "Windows", true, 0, 0, 31, 0); // 2
            builder.entry(0, "pagefile.sys", false, 8_000_000, 8_003_584, 40, 0); // 3
            builder.entry(1, "ana", true, 0, 0, 32, 0); // 4
            builder.entry(2, "explorer.exe", false, 5_000_000, 5_001_216, 41, 0); // 5
            builder.entry(4, "Filme.mp4", false, 9_000, 12_288, 42, 0); // 6
            builder.entry(4, "nota.txt", false, 100, 0, 43, 0); // 7
            builder.entry(4, "Projetos", true, 0, 0, 33, 0); // 8
            builder.entry(8, "a.psd", false, 3_000, 4_096, 44, 0); // 9
            // A hard link of explorer.exe: the same file, counted once.
            builder.entry(4, "explorer link.exe", false, 5_000_000, 5_001_216, 41, 0); // 10
        }

        fn build(root: &str) -> Scan {
            let progress = Progress::default();
            let mut builder = Builder::new(root, &progress).unwrap();
            stream(&mut builder);
            assert!(builder.rooted);
            let count = builder.finish();
            super::super::assemble(root, count, vec![std::mem::take(&mut builder.found)])
        }

        #[test]
        fn a_drive_comes_whole_from_the_table_with_hard_links_once() {
            let scan = build("C:\\");
            let root = scan.folders[0];
            assert_eq!(root.size, 8_000_000 + 5_000_000 + 9_000 + 100 + 3_000);
            assert_eq!(root.allocated, 8_003_584 + 5_001_216 + 12_288 + 4_096);
            assert_eq!(root.files, 5);
            assert_eq!(root.folders, 4);
            let names: Vec<&str> = scan.children(0).iter().map(|&id| scan.name(id)).collect();
            assert_eq!(names, ["Windows", "Users"]);
            assert_eq!(scan.top_files[0].name, "pagefile.sys");
            assert!(scan.top_files.iter().all(|file| file.name != "explorer link.exe"));
            assert_eq!(scan.kinds.iter().find(|kind| kind.extension == "mp4").map(|kind| kind.files), Some(1));
        }

        #[test]
        fn a_folder_is_cut_out_of_the_volume_by_its_path() {
            let scan = build("c:\\users\\ANA");
            let root = scan.folders[0];
            // The link's other name is outside what is analyzed: here it is
            // the file's first name, and what deleting it would be weighed by.
            assert_eq!(root.size, 9_000 + 100 + 3_000 + 5_000_000);
            assert_eq!(root.own_files, 3);
            assert_eq!(scan.folders.len(), 2);
            assert_eq!(scan.name(1), "Projetos");
            assert!(crate::explorer::same_path(&scan.path(1), "c:\\users\\ANA\\Projetos"));
        }

        #[test]
        fn the_room_on_disk_ranks_folders_files_and_rings() {
            let progress = Progress::default();
            let mut builder = Builder::new("C:\\", &progress).unwrap();
            builder.entry(NO_PARENT, "C:", true, 0, 0, 5, 0);
            builder.entry(0, "Camadas", true, 0, 0, 30, 0);
            builder.entry(0, "Videos", true, 0, 0, 31, 0);
            builder.entry(0, "Fotos", true, 0, 0, 32, 0);
            builder.entry(1, "base.vhdx", false, 70 << 30, 4096, 40, 0);
            builder.entry(2, "filme.mp4", false, 5 << 30, 5 << 30, 41, 0);
            builder.entry(3, "foto.png", false, 1 << 30, 1 << 30, 42, 0);
            let count = builder.finish();
            let mut scan = super::super::assemble("C:\\", count, vec![std::mem::take(&mut builder.found)]);
            let names: Vec<&str> = scan.children(0).iter().map(|&id| scan.name(id)).collect();
            assert_eq!(names, ["Videos", "Fotos", "Camadas"]);
            assert_eq!(scan.top_files[0].name, "filme.mp4");
            assert_eq!(scan.kinds[0].extension, "mp4");
            let videos = scan.children(0)[0];
            scan.remove_folder(videos);
            let rings = crate::explorer::view::storage_map::sunburst(&scan, 0, 1, 0);
            assert!(rings.iter().any(|arc| scan.name(arc.id) == "Fotos"), "a folder sent away does not end its ring");
        }

        #[test]
        fn a_path_not_in_the_table_is_left_to_the_walk() {
            let progress = Progress::default();
            let mut builder = Builder::new("C:\\Nada", &progress).unwrap();
            stream(&mut builder);
            assert!(!builder.rooted);
            assert!(Builder::new(r"\\servidor\pasta", &progress).is_none());
        }
    }
}

#[cfg(not(target_os = "windows"))]
mod table {
    use super::{Progress, Scan};
    use std::sync::{atomic::AtomicBool, Arc};

    pub(super) fn scan(
        _root: &str,
        _readers: usize,
        _progress: &Arc<Progress>,
        _cancel: &Arc<AtomicBool>,
    ) -> Option<Scan> {
        None
    }
}

#[cfg(windows)]
#[allow(unsafe_code)]
mod platform {
    use std::io;

    use windows::Win32::Foundation::{CloseHandle, HANDLE, NTSTATUS, UNICODE_STRING};
    use windows::Win32::System::IO::IO_STATUS_BLOCK;
    use windows::core::PWSTR;

    use super::Entry;

    // Declared here rather than through the `windows` crate's `Wdk_*`
    // features: a feature added to `windows` is added for every crate that
    // uses it (gpui among them), and the whole tree builds again.
    #[repr(C)]
    #[allow(non_camel_case_types)]
    struct OBJECT_ATTRIBUTES {
        length: u32,
        root_directory: HANDLE,
        object_name: *const UNICODE_STRING,
        attributes: u32,
        security_descriptor: *const core::ffi::c_void,
        security_quality_of_service: *const core::ffi::c_void,
    }

    // FileFullDirectoryInformation.
    const FILE_FULL_DIRECTORY_INFORMATION: i32 = 2;

    // raw-dylib: named by the DLL itself, so no import library is needed.
    #[link(name = "ntdll", kind = "raw-dylib")]
    #[allow(non_snake_case)]
    unsafe extern "system" {
        fn NtOpenFile(
            file_handle: *mut HANDLE,
            desired_access: u32,
            object_attributes: *const OBJECT_ATTRIBUTES,
            io_status_block: *mut IO_STATUS_BLOCK,
            share_access: u32,
            open_options: u32,
        ) -> NTSTATUS;

        fn NtQueryDirectoryFile(
            file_handle: HANDLE,
            event: HANDLE,
            apc_routine: *const core::ffi::c_void,
            apc_context: *const core::ffi::c_void,
            io_status_block: *mut IO_STATUS_BLOCK,
            file_information: *mut core::ffi::c_void,
            length: u32,
            file_information_class: i32,
            return_single_entry: u8,
            file_name: *const UNICODE_STRING,
            restart_scan: u8,
        ) -> NTSTATUS;
    }

    const FILE_LIST_DIRECTORY: u32 = 0x0001;
    const SYNCHRONIZE: u32 = 0x0010_0000;
    const FILE_SHARE_ALL: u32 = 0x7;
    const FILE_DIRECTORY_FILE: u32 = 0x0001;
    const FILE_SYNCHRONOUS_IO_NONALERT: u32 = 0x0020;
    // Lets an elevated process holding the backup privilege past folders its
    // user may not list; ignored otherwise.
    const FILE_OPEN_FOR_BACKUP_INTENT: u32 = 0x4000;
    const OBJ_CASE_INSENSITIVE: u32 = 0x40;
    const STATUS_NO_MORE_FILES: i32 = 0x8000_0006_u32 as i32;
    const STATUS_NO_SUCH_FILE: i32 = 0xC000_000F_u32 as i32;
    const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x10;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
    const FILE_ATTRIBUTE_OFFLINE: u32 = 0x1000;
    const FILE_ATTRIBUTE_RECALL_ON_OPEN: u32 = 0x40000;
    const FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS: u32 = 0x40_0000;
    // Set on tags that stand for another name: junctions, symbolic links,
    // WSL's links. Those are named and not followed.
    const NAME_SURROGATE: u32 = 0x2000_0000;

    // FILE_FULL_DIR_INFORMATION, by offset (MS-FSCC 2.4.17).
    const NEXT_ENTRY: usize = 0;
    const END_OF_FILE: usize = 40;
    const ALLOCATION_SIZE: usize = 48;
    const ATTRIBUTES: usize = 56;
    const NAME_LENGTH: usize = 60;
    // Holds the reparse tag when the entry is a reparse point.
    const EA_SIZE: usize = 64;
    const NAME: usize = 68;

    /// An open folder.
    pub struct Dir(HANDLE);

    // A handle is a number the kernel resolves for the whole process; the
    // folder is only listed by the reader that opened it, and only used by
    // the others as the root of their own opens, which the kernel serializes.
    unsafe impl Send for Dir {}
    unsafe impl Sync for Dir {}

    impl Drop for Dir {
        fn drop(&mut self) {
            if let Err(error) = unsafe { CloseHandle(self.0) } {
                tracing::debug!("CloseHandle failed: {error}");
            }
        }
    }

    fn check(status: NTSTATUS) -> io::Result<()> {
        if status.is_ok() {
            return Ok(());
        }
        Err(io::Error::other(format!("NTSTATUS {:#010x}", status.0 as u32)))
    }

    /// The kernel's spelling of a Win32 path: `C:\x` is `\??\C:\x`, a share
    /// `\??\UNC\server\share`. A drive keeps its backslash: `\??\C:` is the
    /// volume itself, not its root folder.
    pub(super) fn nt_path(path: &str) -> Vec<u16> {
        let path = path.replace('/', "\\");
        let (prefix, rest) = if let Some(rest) = path.strip_prefix(r"\\?\") {
            (r"\??\", rest.to_string())
        } else if let Some(rest) = path.strip_prefix(r"\\") {
            (r"\??\UNC\", rest.to_string())
        } else {
            (r"\??\", path)
        };
        let mut rest = rest.trim_end_matches('\\').to_string();
        if rest.len() == 2 && rest.ends_with(':') {
            rest.push('\\');
        }
        prefix.encode_utf16().chain(rest.encode_utf16()).collect()
    }

    fn open(root: HANDLE, name: &[u16]) -> io::Result<Dir> {
        let bytes = u16::try_from(name.len() * 2).map_err(|_| io::Error::other("name too long"))?;
        let unicode = UNICODE_STRING { Length: bytes, MaximumLength: bytes, Buffer: PWSTR(name.as_ptr().cast_mut()) };
        let attributes = OBJECT_ATTRIBUTES {
            length: std::mem::size_of::<OBJECT_ATTRIBUTES>() as u32,
            root_directory: root,
            object_name: &unicode,
            attributes: OBJ_CASE_INSENSITIVE,
            security_descriptor: std::ptr::null(),
            security_quality_of_service: std::ptr::null(),
        };
        let mut handle = HANDLE::default();
        let mut status_block = IO_STATUS_BLOCK::default();
        // The kernel only reads the name; `Buffer` is `*mut` in the type
        // because the same struct is filled by other calls.
        check(unsafe {
            NtOpenFile(
                &mut handle,
                FILE_LIST_DIRECTORY | SYNCHRONIZE,
                &attributes,
                &mut status_block,
                FILE_SHARE_ALL,
                FILE_DIRECTORY_FILE | FILE_SYNCHRONOUS_IO_NONALERT | FILE_OPEN_FOR_BACKUP_INTENT,
            )
        })?;
        Ok(Dir(handle))
    }

    fn u32_at(bytes: &[u8], at: usize) -> Option<u32> {
        Some(u32::from_le_bytes(bytes.get(at..at.checked_add(4)?)?.try_into().ok()?))
    }

    fn u64_at(bytes: &[u8], at: usize) -> Option<u64> {
        Some(u64::from_le_bytes(bytes.get(at..at.checked_add(8)?)?.try_into().ok()?))
    }

    impl Dir {
        pub fn open_path(path: &str) -> io::Result<Dir> {
            open(HANDLE::default(), &nt_path(path))
        }

        pub fn open_child(&self, name: &[u16]) -> io::Result<Dir> {
            open(self.0, name)
        }

        /// Every name in the folder but `.` and `..`.
        pub fn read(&self, buffer: &mut [u64], each: &mut dyn FnMut(Entry<'_>)) -> io::Result<()> {
            let length = u32::try_from(buffer.len() * 8).map_err(|_| io::Error::other("buffer too large"))?;
            let mut name = Vec::<u16>::with_capacity(260);
            loop {
                let mut status_block = IO_STATUS_BLOCK::default();
                let status = unsafe {
                    NtQueryDirectoryFile(
                        self.0,
                        HANDLE::default(),
                        std::ptr::null(),
                        std::ptr::null(),
                        &mut status_block,
                        buffer.as_mut_ptr().cast(),
                        length,
                        FILE_FULL_DIRECTORY_INFORMATION,
                        0,
                        std::ptr::null(),
                        0,
                    )
                };
                if status.0 == STATUS_NO_MORE_FILES || status.0 == STATUS_NO_SUCH_FILE {
                    return Ok(());
                }
                check(status)?;
                // The u64s seen as bytes: a u8 has no alignment to break,
                // and the length is the same memory's.
                let bytes: &[u8] = unsafe { std::slice::from_raw_parts(buffer.as_ptr().cast::<u8>(), buffer.len() * 8) };
                let filled = status_block.Information.min(bytes.len());
                let bytes = &bytes[..filled];
                let mut at = 0usize;
                while let (Some(next), Some(attributes), Some(name_length), Some(size), Some(allocated), Some(tag)) = (
                    u32_at(bytes, at + NEXT_ENTRY),
                    u32_at(bytes, at + ATTRIBUTES),
                    u32_at(bytes, at + NAME_LENGTH),
                    u64_at(bytes, at + END_OF_FILE),
                    u64_at(bytes, at + ALLOCATION_SIZE),
                    u32_at(bytes, at + EA_SIZE),
                ) {
                    let Some(units) = bytes.get(at + NAME..at + NAME + name_length as usize) else {
                        break;
                    };
                    name.clear();
                    name.extend(units.as_chunks::<2>().0.iter().map(|pair| u16::from_le_bytes(*pair)));
                    let dot = name == [u16::from(b'.')] || name == [u16::from(b'.'), u16::from(b'.')];
                    if !dot {
                        let reparse = attributes & FILE_ATTRIBUTE_REPARSE_POINT != 0;
                        each(Entry {
                            name: &name,
                            dir: attributes & FILE_ATTRIBUTE_DIRECTORY != 0,
                            link: reparse && tag & NAME_SURROGATE != 0,
                            cloud: attributes
                                & (FILE_ATTRIBUTE_OFFLINE
                                    | FILE_ATTRIBUTE_RECALL_ON_OPEN
                                    | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS)
                                != 0,
                            size,
                            allocated,
                        });
                    }
                    if next == 0 {
                        break;
                    }
                    at += next as usize;
                }
            }
        }
    }
}

#[cfg(not(windows))]
mod platform {
    use std::io;
    use std::path::PathBuf;

    use super::Entry;

    /// An open folder: here, its path.
    pub struct Dir(PathBuf);

    impl Dir {
        pub fn open_path(path: &str) -> io::Result<Dir> {
            let path = PathBuf::from(path);
            std::fs::read_dir(&path)?;
            Ok(Dir(path))
        }

        pub fn open_child(&self, name: &[u16]) -> io::Result<Dir> {
            Dir::open_path(&self.0.join(String::from_utf16_lossy(name)).to_string_lossy())
        }

        pub fn read(&self, _buffer: &mut [u64], each: &mut dyn FnMut(Entry<'_>)) -> io::Result<()> {
            for entry in std::fs::read_dir(&self.0)? {
                let entry = entry?;
                let kind = entry.file_type()?;
                let size = if kind.is_file() { entry.metadata().map_or(0, |metadata| metadata.len()) } else { 0 };
                let name: Vec<u16> = entry.file_name().to_string_lossy().encode_utf16().collect();
                each(Entry { name: &name, dir: kind.is_dir(), link: kind.is_symlink(), cloud: false, size, allocated: size });
            }
            Ok(())
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::disallowed_methods)]
mod tests {
    use super::*;

    fn write(path: &std::path::Path, bytes: usize) {
        std::fs::write(path, vec![7u8; bytes]).unwrap();
    }

    fn run(root: &std::path::Path) -> Scan {
        scan(&root.to_string_lossy(), 4, Arc::default(), Arc::default()).unwrap()
    }

    fn id_of(scan: &Scan, path: &std::path::Path) -> u32 {
        let wanted = path.to_string_lossy().to_string();
        (0..scan.folders.len() as u32)
            .find(|&id| crate::explorer::same_path(&scan.path(id), &wanted))
            .unwrap_or_else(|| panic!("{wanted} not in the scan"))
    }

    #[test]
    fn sizes_add_up_from_the_files_to_the_root() {
        let root = tempfile::tempdir().unwrap();
        let big = root.path().join("grande");
        let deep = big.join("a").join("b");
        std::fs::create_dir_all(&deep).unwrap();
        std::fs::create_dir(root.path().join("pequena")).unwrap();
        write(&root.path().join("solto.txt"), 10);
        write(&big.join("um.bin"), 3000);
        write(&deep.join("dois.bin"), 5000);
        write(&root.path().join("pequena").join("tres.txt"), 20);

        let scan = run(root.path());
        let top = &scan.folders[0];
        assert_eq!(top.size, 8030);
        assert_eq!(top.files, 4);
        assert_eq!(top.folders, 4);
        assert_eq!(top.own_files, 1);
        assert_eq!(top.own_size, 10);
        assert!(top.allocated >= top.size, "{} on disk for {} bytes", top.allocated, top.size);

        let names: Vec<&str> = scan.children(0).iter().map(|&id| scan.name(id)).collect();
        assert_eq!(names, ["grande", "pequena"], "largest first");
        let deep_id = id_of(&scan, &deep);
        assert_eq!(scan.folders[deep_id as usize].size, 5000);
        assert_eq!(scan.folders[id_of(&scan, &big) as usize].size, 8000);
        assert_eq!(std::path::Path::new(&scan.path(0)), root.path());
        assert_eq!(std::path::Path::new(&scan.path(deep_id)), deep.as_path());
        assert_eq!(std::path::Path::new(&scan.file_path(deep_id, "dois.bin")), deep.join("dois.bin"));
        assert_eq!(std::fs::metadata(scan.file_path(deep_id, "dois.bin")).unwrap().len(), 5000);
        assert_eq!(scan.unread(), 0);
    }

    #[test]
    fn the_largest_files_and_the_types_are_kept() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir(root.path().join("videos")).unwrap();
        write(&root.path().join("videos").join("Filme.MP4"), 9000);
        write(&root.path().join("clipe.mp4"), 1000);
        write(&root.path().join("nota.txt"), 5);
        write(&root.path().join("LEIAME"), 7);

        let scan = run(root.path());
        let top: Vec<(&str, u64)> = scan.top_files.iter().map(|file| (file.name.as_str(), file.size)).collect();
        assert_eq!(top, [("Filme.MP4", 9000), ("clipe.mp4", 1000), ("LEIAME", 7), ("nota.txt", 5)]);
        assert_eq!(scan.name(scan.top_files[0].folder), "videos");
        for file in scan.largest(None) {
            let path = scan.file_path(file.folder, &file.name);
            assert_eq!(std::fs::metadata(path).unwrap().len(), file.size);
        }
        let kinds: Vec<(&str, u64, u64)> =
            scan.kinds.iter().map(|kind| (kind.extension.as_str(), kind.files, kind.size)).collect();
        assert_eq!(kinds, [("mp4", 2, 10_000), ("", 1, 7), ("txt", 1, 5)]);
        assert_eq!(scan.kinds[0].category, Some(Category::Videos));
        let names = |category| -> Vec<&str> { scan.largest(Some(category)).iter().map(|file| file.name.as_str()).collect() };
        assert_eq!(names(Category::Videos), ["Filme.MP4", "clipe.mp4"]);
        assert_eq!(names(Category::Documents), ["nota.txt"]);
        assert!(names(Category::Images).is_empty());
    }

    #[test]
    fn what_is_sent_away_leaves_the_totals_above_it() {
        let root = tempfile::tempdir().unwrap();
        let videos = root.path().join("videos");
        let old = videos.join("velhos");
        std::fs::create_dir_all(&old).unwrap();
        write(&old.join("a.mp4"), 7000);
        write(&videos.join("b.mp4"), 2000);
        write(&root.path().join("c.txt"), 10);
        let mut scan = run(root.path());
        let old_id = id_of(&scan, &old);
        let videos_id = id_of(&scan, &videos);
        assert!(scan.is_inside(old_id, videos_id) && !scan.is_inside(videos_id, old_id));

        scan.remove_folder(old_id);
        assert_eq!(scan.folders[0].size, 2010);
        assert_eq!(scan.folders[0].files, 2);
        assert_eq!(scan.folders[0].folders, 1);
        assert_eq!(scan.folders[videos_id as usize].size, 2000);
        assert!(scan.top_files.iter().all(|file| file.name != "a.mp4"));
        assert!(scan.largest(Some(Category::Videos)).iter().all(|file| file.name != "a.mp4"));
        assert!(scan.matching_folders("velhos").is_empty());

        scan.remove_file(videos_id, "b.mp4", 2000, scan.folders[videos_id as usize].allocated);
        assert_eq!(scan.folders[0].size, 10);
        assert_eq!(scan.folders[videos_id as usize].own_files, 0);
        assert!(scan.top_files.iter().all(|file| file.name != "b.mp4"));
        scan.remove_folder(0);
        assert_eq!(scan.folders[0].size, 10, "the root stays");
    }

    #[test]
    fn a_walked_folder_is_put_in_place_of_an_empty_one() {
        let main = tempfile::tempdir().unwrap();
        let bin = main.path().join("$Recycle.Bin");
        std::fs::create_dir(&bin).unwrap();
        write(&main.path().join("a.txt"), 100);
        let other = tempfile::tempdir().unwrap();
        std::fs::create_dir(other.path().join("S-1-5-21")).unwrap();
        write(&other.path().join("S-1-5-21").join("$R1.mp4"), 5000);
        write(&other.path().join("desktop.ini"), 10);

        let mut scan = run(main.path());
        let bin_id = id_of(&scan, &bin);
        scan.graft(bin_id, run(other.path()));
        assert_eq!(scan.folders[0].size, 5110);
        assert_eq!(scan.folders[0].files, 3);
        assert_eq!(scan.folders[0].folders, 2);
        assert_eq!(scan.folders[bin_id as usize].size, 5010);
        assert_eq!(scan.folders[bin_id as usize].own_files, 1);
        let inside: Vec<&str> = scan.children(bin_id).iter().map(|&id| scan.name(id)).collect();
        assert_eq!(inside, ["S-1-5-21"]);
        assert_eq!(scan.top_files[0].name, "$R1.mp4");
        assert!(scan.is_inside(scan.top_files[0].folder, bin_id));
        assert_eq!(scan.matching_folders("s-1-5").len(), 1);
    }

    /// The table against the walk, by hand:
    /// `cargo test -p prime-files-pages --release measure_storage_sources -- --ignored --nocapture`.
    #[test]
    #[ignore = "reads a whole drive"]
    fn measure_storage_sources() {
        let root = std::env::var("PRIME_FILES_SCAN_ROOT").unwrap_or_else(|_| "C:\\".to_string());
        let started = Instant::now();
        let fastest = scan_fastest(&root, readers(), Arc::default(), Arc::default()).unwrap();
        let top = fastest.folders[0];
        println!(
            "{:?}: {} ms, {} folders, {} files, {} bytes, {} on disk",
            fastest.source,
            started.elapsed().as_millis(),
            top.folders,
            top.files,
            top.size,
            top.allocated
        );
        // Where the name of a size and the room it takes part ways: sparse
        // files and online-only placeholders.
        let mut stack = vec![(0u32, 0u8)];
        while let Some((id, level)) = stack.pop() {
            let folder = fastest.folders[id as usize];
            if folder.size.saturating_sub(folder.allocated) > 2 << 30 {
                println!(
                    "gap {}: {} GB named, {} GB on disk",
                    fastest.path(id),
                    folder.size >> 30,
                    folder.allocated >> 30
                );
                if level < 6 {
                    stack.extend(fastest.children(id).iter().map(|&child| (child, level + 1)));
                }
            }
        }
        let started = Instant::now();
        let walked = scan(&root, readers(), Arc::default(), Arc::default()).unwrap();
        let top = walked.folders[0];
        println!(
            "Walk: {} ms, {} folders, {} files, {} bytes, {} on disk",
            started.elapsed().as_millis(),
            top.folders,
            top.files,
            top.size,
            top.allocated
        );
    }

    #[test]
    fn folders_are_found_by_name_without_case() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(root.path().join("Projetos").join("Render Final")).unwrap();
        std::fs::create_dir(root.path().join("render-velho")).unwrap();
        write(&root.path().join("Projetos").join("Render Final").join("a.mov"), 900);
        write(&root.path().join("render-velho").join("b.mov"), 100);
        let scan = run(root.path());
        let names: Vec<&str> = scan.matching_folders("render").iter().map(|&id| scan.name(id)).collect();
        assert_eq!(names, ["Render Final", "render-velho"], "largest first");
        assert!(scan.matching_folders("nada").is_empty());
    }

    #[test]
    fn only_the_largest_files_are_held() {
        let mut found = Found::default();
        for size in 0..(TOP_FILES as u64 * 3) {
            found.consider_top(0, &"x".encode_utf16().collect::<Vec<_>>(), size, size, Some(Category::Images));
        }
        assert_eq!(found.top.len(), TOP_FILES);
        assert_eq!(found.top.peek().unwrap().0.size, TOP_FILES as u64 * 2);
        let images = &found.top_by_category[Category::Images.index()];
        assert_eq!(images.len(), TOP_BY_CATEGORY);
        assert_eq!(images.peek().unwrap().0.size, TOP_FILES as u64 * 3 - TOP_BY_CATEGORY as u64);
    }

    #[cfg(windows)]
    #[test]
    fn a_junction_is_named_and_not_followed() {
        let root = tempfile::tempdir().unwrap();
        let inside = root.path().join("dentro");
        std::fs::create_dir(&inside).unwrap();
        write(&inside.join("dado.bin"), 4000);
        // Pointing back up: followed, it would walk forever.
        let link = inside.join("volta");
        let made = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&link)
            .arg(root.path())
            .output()
            .unwrap();
        assert!(made.status.success(), "{}", String::from_utf8_lossy(&made.stderr));

        let scan = run(root.path());
        assert_eq!(scan.folders[0].size, 4000);
        let link_id = id_of(&scan, &link);
        assert_ne!(scan.folders[link_id as usize].flags & LINK, 0);
        assert_eq!(scan.folders[link_id as usize].size, 0);
    }

    #[test]
    fn a_cancelled_scan_gives_nothing() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir(root.path().join("a")).unwrap();
        let cancel = Arc::new(AtomicBool::new(true));
        assert!(scan(&root.path().to_string_lossy(), 2, Arc::default(), cancel).is_none());
        assert!(scan(&root.path().join("nao-existe").to_string_lossy(), 2, Arc::default(), Arc::default()).is_none());
    }

    #[test]
    fn a_folders_files_are_listed_largest_first() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir(root.path().join("pasta")).unwrap();
        write(&root.path().join("b.txt"), 10);
        write(&root.path().join("a.txt"), 300);
        let files: Vec<(String, u64)> =
            list_files(&root.path().to_string_lossy()).unwrap().into_iter().map(|file| (file.name, file.size)).collect();
        assert_eq!(files, [("a.txt".to_string(), 300), ("b.txt".to_string(), 10)]);
    }

    #[cfg(windows)]
    #[test]
    fn paths_are_spelled_for_the_kernel() {
        let spelled = |path: &str| String::from_utf16_lossy(&platform::nt_path(path));
        assert_eq!(spelled("C:"), r"\??\C:\");
        assert_eq!(spelled("C:\\"), r"\??\C:\");
        assert_eq!(spelled("C:/Users/ana/"), r"\??\C:\Users\ana");
        assert_eq!(spelled(r"\\servidor\pasta"), r"\??\UNC\servidor\pasta");
        assert_eq!(spelled(r"\\?\C:\muito\longo"), r"\??\C:\muito\longo");
    }

    /// How long a whole drive takes, by readers; run by hand:
    /// `cargo test -p prime-files-pages --release measure_storage_scan -- --ignored --nocapture`.
    /// `PRIME_FILES_SCAN_ROOT` picks the drive (C:\ by default).
    #[test]
    #[ignore = "reads a whole drive"]
    fn measure_storage_scan() {
        let root = std::env::var("PRIME_FILES_SCAN_ROOT").unwrap_or_else(|_| "C:\\".to_string());
        // What a walk usually is: each folder by its full path through
        // `read_dir` (FindFirstFileExW), as many at once as this one reads.
        let baseline = |readers: usize| {
            let queue = Mutex::new((vec![std::path::PathBuf::from(&root)], 0usize));
            let wake = Condvar::new();
            let (files, bytes) = (AtomicU64::new(0), AtomicU64::new(0));
            std::thread::scope(|scope| {
                for _ in 0..readers {
                    scope.spawn(|| loop {
                        let folder = {
                            let mut held = lock(&queue);
                            loop {
                                if let Some(folder) = held.0.pop() {
                                    held.1 += 1;
                                    break Some(folder);
                                }
                                if held.1 == 0 {
                                    break None;
                                }
                                held = wake.wait(held).unwrap();
                            }
                        };
                        let Some(folder) = folder else {
                            wake.notify_all();
                            return;
                        };
                        let mut found = Vec::new();
                        if let Ok(read) = std::fs::read_dir(&folder) {
                            for entry in read.flatten() {
                                let Ok(kind) = entry.file_type() else { continue };
                                if kind.is_dir() {
                                    found.push(entry.path());
                                } else if let Ok(metadata) = entry.metadata() {
                                    files.fetch_add(1, Ordering::Relaxed);
                                    bytes.fetch_add(metadata.len(), Ordering::Relaxed);
                                }
                            }
                        }
                        let mut held = lock(&queue);
                        held.0.extend(found);
                        held.1 -= 1;
                        drop(held);
                        wake.notify_all();
                    });
                }
            });
            (files.into_inner(), bytes.into_inner())
        };
        for readers in [readers(), 12, readers()] {
            let started = Instant::now();
            let (files, bytes) = baseline(readers);
            println!("read_dir, {readers:>2} readers: {:>6} ms, {files} files, {bytes} bytes", started.elapsed().as_millis());
        }
        for readers in [readers(), 1, 4, 12, 24, 36, 48, readers()] {
            let started = Instant::now();
            let scan = scan(&root, readers, Arc::default(), Arc::default()).unwrap();
            let top = &scan.folders[0];
            println!(
                "{readers:>2} readers: {:>6} ms, {} folders, {} files, {} bytes ({} on disk), {} unread",
                started.elapsed().as_millis(),
                top.folders,
                top.files,
                top.size,
                top.allocated,
                scan.unread()
            );
        }
    }
}
