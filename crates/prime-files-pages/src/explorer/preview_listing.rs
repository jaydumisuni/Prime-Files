//! What the preview pane lists for a folder (its contents) and for a zip
//! archive (the entries inside it), read off the UI thread.

use prime_files_core::{k, t, tf};
use prime_files_core::i18n;
use std::path::{Path, PathBuf};

use super::entries::SortName;

/// Entries listed before the rest is only counted: a folder of tens of
/// thousands of files would otherwise build a list nobody scrolls through.
const MAX_ITEMS: usize = 2000;

/// One line of a listing preview.
#[derive(Clone, Debug)]
pub(crate) struct ListingItem {
    /// What the line shows: a name, or a path inside an archive.
    pub name: String,
    /// The item on disk, for a folder's own contents; `None` inside a zip.
    pub path: Option<String>,
    /// The archive and member to extract when dragging an archive entry.
    pub archive_member: Option<(std::path::PathBuf, String)>,
    pub is_dir: bool,
    /// Size in bytes (uncompressed, inside a zip); `None` for folders.
    pub size: Option<u64>,
    /// Nesting inside a zip, for indenting; always 0 for a folder.
    pub depth: usize,
    /// Last change, Unix seconds, for a folder's own files (0 inside an
    /// archive): with the size, what tells a waveform is still the file's.
    pub modified: u64,
}

/// The items picked in the preview's listing with Ctrl or Shift, to drag out
/// together. Tied to the listing it was made in (by its address): another
/// folder, or the same one read again, starts with nothing picked.
#[derive(Default)]
pub(crate) struct ListingSelection {
    listing: usize,
    picked: std::collections::BTreeSet<usize>,
    anchor: Option<usize>,
}

impl ListingSelection {
    fn key(listing: &std::rc::Rc<PreviewListing>) -> usize {
        std::rc::Rc::as_ptr(listing) as usize
    }

    // Starts over when the listing is another one.
    fn for_listing(&mut self, listing: &std::rc::Rc<PreviewListing>) -> &mut Self {
        let key = Self::key(listing);
        if self.listing != key {
            *self = Self { listing: key, ..Self::default() };
        }
        self
    }

    /// Whether item `ix` of `listing` is picked.
    pub(crate) fn contains(&self, listing: &std::rc::Rc<PreviewListing>, ix: usize) -> bool {
        self.listing == Self::key(listing) && self.picked.contains(&ix)
    }

    /// Ctrl+click: picks item `ix`, or drops it if it was picked.
    pub(crate) fn toggle(&mut self, listing: &std::rc::Rc<PreviewListing>, ix: usize) {
        let this = self.for_listing(listing);
        if !this.picked.remove(&ix) {
            this.picked.insert(ix);
        }
        this.anchor = Some(ix);
    }

    /// Shift+click: picks everything from the last item clicked to `ix`.
    pub(crate) fn extend_to(&mut self, listing: &std::rc::Rc<PreviewListing>, ix: usize) {
        let this = self.for_listing(listing);
        let from = this.anchor.unwrap_or(ix);
        let (low, high) = if from <= ix { (from, ix) } else { (ix, from) };
        this.picked.extend((low..=high).filter(|ix| listing.items.get(*ix).is_some_and(|item| item.path.is_some())));
        this.anchor.get_or_insert(ix);
    }

    /// A plain click: item `ix` alone, as a click on a file of the listing.
    pub(crate) fn select_only(&mut self, listing: &std::rc::Rc<PreviewListing>, ix: usize) {
        let this = self.for_listing(listing);
        this.picked.clear();
        if listing.items.get(ix).is_some_and(|item| item.path.is_some()) {
            this.picked.insert(ix);
        }
        this.anchor = Some(ix);
    }

    /// What is picked in `listing` now (nothing if the pick was in another).
    pub(crate) fn picked_in(&self, listing: &std::rc::Rc<PreviewListing>) -> std::collections::BTreeSet<usize> {
        if self.listing == Self::key(listing) { self.picked.clone() } else { Default::default() }
    }

    /// Replaces the pick with what a selection rectangle made. Archive
    /// entries are not on disk and stay out, as with Shift.
    pub(crate) fn set_picked(
        &mut self,
        listing: &std::rc::Rc<PreviewListing>,
        picked: std::collections::BTreeSet<usize>,
        anchor: Option<usize>,
    ) {
        let this = self.for_listing(listing);
        this.picked = picked
            .into_iter()
            .filter(|ix| listing.items.get(*ix).is_some_and(|item| item.path.is_some()))
            .collect();
        if anchor.is_some() {
            this.anchor = anchor;
        }
    }

    pub(crate) fn clear(&mut self) {
        *self = Self::default();
    }

    /// Ctrl+A: everything in `listing` that is on disk.
    pub(crate) fn select_all(&mut self, listing: &std::rc::Rc<PreviewListing>) {
        let all = (0..listing.items.len()).collect();
        self.set_picked(listing, all, None);
    }

    /// The picked items that are on disk, in the listing's order.
    pub(crate) fn paths(&self, listing: &std::rc::Rc<PreviewListing>) -> Vec<std::path::PathBuf> {
        if self.listing != Self::key(listing) {
            return Vec::new();
        }
        self.picked
            .iter()
            .filter_map(|ix| listing.items.get(*ix)?.path.as_deref().map(std::path::PathBuf::from))
            .collect()
    }
}

/// A folder's or an archive's contents, as the preview pane shows them.
#[derive(Clone, Debug)]
pub(crate) struct PreviewListing {
    pub items: Vec<ListingItem>,
    /// "12 pastas, 40 arquivos" and the like.
    pub summary: String,
    /// Entries left out past [`MAX_ITEMS`].
    pub hidden: usize,
}

/// The contents of `folder`: subfolders first, then files, each by name.
#[allow(clippy::disallowed_methods)]
pub(crate) fn read_folder(folder: &Path, show_hidden: bool) -> std::io::Result<PreviewListing> {
    let mut items: Vec<ListingItem> = std::fs::read_dir(folder)?
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            if !show_hidden && is_hidden(&entry) {
                return None;
            }
            let metadata = entry.metadata().ok()?;
            Some(ListingItem {
                path: Some(entry.path().to_string_lossy().into_owned()),
                archive_member: None,
                is_dir: metadata.is_dir(),
                size: (!metadata.is_dir()).then_some(metadata.len()),
                depth: 0,
                modified: metadata
                    .modified()
                    .ok()
                    .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
                    .map_or(0, |elapsed| elapsed.as_secs()),
                name,
            })
        })
        .collect();
    // Once per name, not per comparison, and the listing's own order: this
    // lowercased both names on every comparison and put `f10` before `f2`,
    // so a folder read in the preview disagreed with the same folder opened
    // (OTIMIZACAO.md §7.5).
    items.sort_by_cached_key(|item| (!item.is_dir, natural_key(&item.name)));
    let folders = items.iter().filter(|item| item.is_dir).count();
    let files = items.len() - folders;
    let summary = if items.is_empty() {
        t!("Pasta vazia").to_string()
    } else {
        format!("{} · {}", count_folders(folders), count_files(files))
    };
    Ok(cap(items, summary))
}

/// The entries of the zip archive at `path`, as a tree: each one under the
/// folder it sits in, indented by depth. Only the archive's directory is
/// read; nothing is decompressed.
#[allow(clippy::disallowed_methods)]
pub(crate) fn read_zip(path: &Path) -> Result<PreviewListing, String> {
    let file = std::fs::File::open(path).map_err(|error| error.to_string())?;
    let mut archive = zip::ZipArchive::new(std::io::BufReader::new(file)).map_err(|error| error.to_string())?;
    let mut entries = Vec::with_capacity(archive.len());
    for index in 0..archive.len() {
        let Ok(entry) = archive.by_index_raw(index) else {
            continue;
        };
        entries.push((entry.name().to_string(), entry.is_dir(), entry.size()));
    }
    Ok(archive_tree(entries, path))
}

/// Archives the preview lists besides zip: what 7-Zip (or, without it, the
/// `tar.exe` Windows ships) can read the directory of.
pub(crate) fn is_other_archive(path: &str) -> bool {
    let extension = Path::new(path)
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_lowercase();
    matches!(
        extension.as_str(),
        "rar" | "7z" | "tar" | "tgz" | "gz" | "xz" | "bz2" | "zst" | "cab" | "iso"
    )
}

/// The entries of a .rar, .7z or other archive [`is_other_archive`] names.
///
/// Neither format has a reader worth linking: RAR's only complete one is
/// the C++ unrar, whose licence forbids using it to write RAR. 7-Zip reads
/// both, RAR5 included, is on most machines that have such files, and
/// prints names as UTF-8 when asked to. Without it, `tar.exe` (libarchive,
/// in Windows since 10) reads both too, but writes names in the ANSI code
/// page, so a name outside it comes out with `?` in it.
pub(crate) fn read_archive(path: &Path) -> Result<PreviewListing, String> {
    let entries = match seven_zip() {
        Some(seven) => {
            // `-p` with no password: an encrypted archive fails at once
            // instead of waiting for a password on a console nobody sees.
            let output = hidden_command(&seven)
                .args(["l", "-slt", "-sccUTF-8", "-p", "--"])
                .arg(path)
                .output()
                .map_err(|error| error.to_string())?;
            if !output.status.success() {
                return Err(String::from_utf8_lossy(&output.stderr).trim().to_string());
            }
            parse_seven_zip(&String::from_utf8_lossy(&output.stdout))
        }
        #[cfg(not(windows))]
        None if path.extension().is_some_and(|ext|ext.eq_ignore_ascii_case("rar")) => {
            let rar=find_posix_tool(&["unrar"]).ok_or("RAR decoder unavailable")?;
            let output=hidden_command(&rar).args(["lt","-c-","-p-","-cfg-","-@","--"]).arg(path).output().map_err(|e|e.to_string())?;
            if !output.status.success(){return Err(format!("RAR listing failed: {}",output.status));}
            parse_rar_listing(&String::from_utf8(output.stdout).map_err(|_|"Invalid archive encoding")?)?
        }
        None => {
            let output = hidden_command(&native_tar())
                .arg("-tvf")
                .arg(path)
                .output()
                .map_err(|error| error.to_string())?;
            if !output.status.success() {
                return Err(ansi_to_string(&output.stderr).trim().to_string());
            }
            let text=ansi_to_string(&output.stdout);
            #[cfg(windows)]
            {parse_tar_listing(&text)}
            #[cfg(not(windows))]
            {parse_safe_tar_listing(&text)?}
        }
    };
    Ok(archive_tree(entries, path))
}

// 7-Zip's console program, where its installer puts it or on the PATH.
fn seven_zip() -> Option<std::path::PathBuf> {
    #[cfg(not(windows))]
    { return find_posix_tool(&["7zz", "7z", "7za"]); }
    #[cfg(windows)]
    {
    let installed = ["ProgramFiles", "ProgramW6432", "ProgramFiles(x86)"]
        .iter()
        .filter_map(std::env::var_os)
        .map(PathBuf::from);
    let on_path = std::env::var_os("PATH")
        .map(|paths| std::env::split_paths(&paths).collect::<Vec<_>>())
        .unwrap_or_default();
    windows_seven_zip_from_paths(installed, on_path)
    }
}

// A service/portable launcher may legitimately omit ProgramFiles and PATH.
// The OS still knows the installed program directories. Reuse the existing
// installed decoder, not another engine or a hard-coded drive letter.
#[cfg(windows)]
#[allow(unsafe_code)]
fn known_program_files_dirs() -> impl Iterator<Item=PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    use windows::Win32::UI::Shell::{
        FOLDERID_ProgramFiles, FOLDERID_ProgramFilesX64, FOLDERID_ProgramFilesX86,
        KF_FLAG_DEFAULT, SHGetKnownFolderPath,
    };
    use windows::Win32::System::Com::CoTaskMemFree;
    [FOLDERID_ProgramFilesX64, FOLDERID_ProgramFiles, FOLDERID_ProgramFilesX86]
        .into_iter()
        // SAFETY: a successful call returns a CoTaskMemAlloc-owned,
        // NUL-terminated UTF-16 buffer. Copy it before freeing it exactly once.
        .filter_map(|id| unsafe {
            let raw = SHGetKnownFolderPath(&id, KF_FLAG_DEFAULT, None).ok()?;
            if raw.is_null() { return None; }
            let dir = PathBuf::from(std::ffi::OsString::from_wide(raw.as_wide()));
            CoTaskMemFree(Some(raw.0.cast()));
            Some(dir)
        })
}

#[cfg(windows)]
fn windows_seven_zip_from_paths(
    installed: impl IntoIterator<Item=PathBuf>,
    on_path: impl IntoIterator<Item=PathBuf>,
) -> Option<PathBuf> {
    installed.into_iter()
        .chain(known_program_files_dirs())
        .map(|dir| dir.join("7-Zip").join("7z.exe"))
        .chain(on_path.into_iter().map(|dir| dir.join("7z.exe")))
        .find(|candidate| candidate.is_file())
}

#[cfg(not(windows))]
fn find_posix_tool(names: &[&str]) -> Option<PathBuf> {
    std::env::var_os("PATH").and_then(|paths| {
        std::env::split_paths(&paths).flat_map(|dir| names.iter().map(move |name| dir.join(name)))
            .find(|candidate| candidate.is_file())
    })
}

fn native_tar() -> PathBuf {
    #[cfg(windows)]
    { PathBuf::from(r"C:\Windows\System32\tar.exe") }
    #[cfg(not(windows))]
    { find_posix_tool(&["bsdtar", "tar"]).unwrap_or_else(|| PathBuf::from("tar")) }
}

// A console program run without flashing a console window over the app.
fn hidden_command(program: &Path) -> std::process::Command {
    let mut command = std::process::Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command.stdin(std::process::Stdio::null());
    command
}

/// The entries of `7z l -slt`: blocks of `Key = value` lines, one per entry,
/// after a `----------` line that ends the archive's own block.
fn parse_seven_zip(text: &str) -> Vec<(String, bool, u64)> {
    let Some((_, entries)) = text.split_once("\n----------") else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut current: Option<(String, bool, u64)> = None;
    for line in entries.lines() {
        let line = line.trim_end_matches('\r');
        let Some((key, value)) = line.split_once(" = ") else {
            continue;
        };
        match (key, current.as_mut()) {
            ("Path", _) => {
                out.extend(current.take());
                current = Some((value.to_string(), false, 0));
            }
            ("Size", Some(entry)) => entry.2 = value.parse().unwrap_or(0),
            ("Folder", Some(entry)) => entry.1 |= value == "+",
            // `D` among a RAR's or a 7z's attributes marks a folder.
            ("Attributes", Some(entry)) => {
                entry.1 |= value.split_whitespace().next().is_some_and(|attrs| attrs.contains('D'));
            }
            _ => {}
        }
    }
    out.extend(current);
    out
}

/// The entries of `tar -tvf`, an `ls -l` line each: mode, links, owner,
/// group, size, three fields of date, then the name, which may hold spaces.
fn parse_tar_listing(text: &str) -> Vec<(String, bool, u64)> {
    text.lines()
        .filter_map(|line| {
            let mut rest = line.trim_end_matches('\r');
            let mut fields = Vec::with_capacity(8);
            for _ in 0..8 {
                rest = rest.trim_start();
                let end = rest.find(char::is_whitespace)?;
                fields.push(&rest[..end]);
                rest = &rest[end..];
            }
            let name = rest.strip_prefix(' ').unwrap_or(rest).to_string();
            let is_dir = fields[0].starts_with('d') || name.ends_with('/');
            Some((name, is_dir, fields[4].parse().unwrap_or(0)))
        })
        .collect()
}

#[cfg(windows)]
#[allow(unsafe_code)]
fn ansi_to_string(bytes: &[u8]) -> String {
    use windows::Win32::Globalization::{CP_ACP, MULTI_BYTE_TO_WIDE_CHAR_FLAGS, MultiByteToWideChar};
    if bytes.is_empty() {
        return String::new();
    }
    // SAFETY: the first call only measures; the second writes into a buffer
    // of exactly the length the first returned.
    unsafe {
        let len = MultiByteToWideChar(CP_ACP, MULTI_BYTE_TO_WIDE_CHAR_FLAGS(0), bytes, None);
        let mut wide = vec![0u16; len.max(0) as usize];
        MultiByteToWideChar(CP_ACP, MULTI_BYTE_TO_WIDE_CHAR_FLAGS(0), bytes, Some(&mut wide));
        String::from_utf16_lossy(&wide)
    }
}

#[cfg(not(windows))]
fn ansi_to_string(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// An archive's entries (`path`, folder?, size) as a tree, folders first at
/// every level and each entry indented under the folder it sits in.
fn archive_tree(entries: Vec<(String, bool, u64)>, archive: &Path) -> PreviewListing {
    let mut paths: std::collections::BTreeMap<String, (bool, Option<u64>)> = std::collections::BTreeMap::new();
    let mut total: u64 = 0;
    for (name, is_dir, size) in entries {
        let name = name.replace('\\', "/");
        let trimmed = name.trim_end_matches('/').to_string();
        if trimmed.is_empty() {
            continue;
        }
        // Archives often list only files; their folders are implied.
        let mut parent = String::new();
        for part in trimmed.split('/').collect::<Vec<_>>().iter().rev().skip(1).rev() {
            if !parent.is_empty() {
                parent.push('/');
            }
            parent.push_str(part);
            paths.entry(parent.clone()).or_insert((true, None));
        }
        if !is_dir {
            total += size;
        }
        paths.insert(trimmed, (is_dir, (!is_dir).then_some(size)));
    }
    // Folders before files at every level, the way the listing orders them.
    let mut keys: Vec<(&String, &(bool, Option<u64>))> = paths.iter().collect();
    keys.sort_by_cached_key(|(path, (is_dir, _))| sort_key(path, *is_dir, &paths));
    let items: Vec<ListingItem> = keys
        .into_iter()
        .map(|(path, (is_dir, size))| ListingItem {
            name: path.rsplit('/').next().unwrap_or(path).to_string(),
            path: None,
            archive_member: Some((archive.to_path_buf(), path.clone())),
            is_dir: *is_dir,
            size: *size,
            depth: path.matches('/').count(),
            modified: 0,
        })
        .collect();
    let folders = items.iter().filter(|item| item.is_dir).count();
    let files = items.len() - folders;
    let summary = tf!(
        "{folders} · {files} · {size} descompactado",
        folders = count_folders(folders),
        files = count_files(files),
        size = human_size(total)
    );
    cap(items, summary)
}

/// Where an archive entry dragged out of the preview lands on disk, made the
/// moment the drag starts. Windows' file drag carries paths, and the Shell
/// builds its data object only from paths that exist, so the file (or folder)
/// is there, empty, before its contents are (`extract_staged`).
///
/// This is how 7-Zip's File Manager drags out of an archive (`PanelDrag.cpp`):
/// the drag starts at once, the extraction runs while the pointer travels,
/// and the drop waits for it to end (`QueryContinueDrag`). Extracting first
/// and dragging after is what failed here: by the time `7z.exe` had written a
/// file the button was usually up, and a drag started without it ends at once.
pub(crate) struct DragStage {
    /// What the drag carries: the file, or the folder with its contents.
    pub(crate) target: PathBuf,
    /// The drag's own temporary folder, removed when the extraction fails.
    directory: PathBuf,
}

pub(crate) fn stage_for_drag(member: &str, is_dir: bool) -> Result<DragStage, String> {
    let relative = safe_archive_path(member)?;
    let basename = relative
        .file_name()
        .ok_or_else(|| t!("Nome de arquivo inválido no arquivo compactado").to_string())?
        .to_owned();
    let directory = new_drag_directory()?;
    // A folder keeps its path inside the drag's folder, where `7z x` and
    // `tar -x` put it; a file comes out alone, where `7z e` puts it.
    let target = if is_dir { directory.join(&relative) } else { directory.join(basename) };
    let made = if is_dir {
        std::fs::create_dir_all(&target)
    } else {
        std::fs::File::create(&target).map(drop)
    };
    if let Err(error) = made {
        let _ = std::fs::remove_dir_all(&directory);
        return Err(error.to_string());
    }
    Ok(DragStage { target, directory })
}

/// The whole of `archive` as a folder named after it (`Fotos.zip` →
/// `Fotos`), made empty the moment the drag starts, as `stage_for_drag`
/// makes an entry. Its contents are written by `extract_staged` with an
/// empty member.
pub(crate) fn stage_whole_archive(archive: &Path) -> Result<DragStage, String> {
    let name = archive_folder_name(archive);
    let directory = new_drag_directory()?;
    let target = directory.join(name);
    if let Err(error) = std::fs::create_dir_all(&target) {
        let _ = std::fs::remove_dir_all(&directory);
        return Err(error.to_string());
    }
    Ok(DragStage { target, directory })
}

/// The folder an archive is extracted to: its name without the archive's
/// extensions, `.tar` included (`fotos.tar.gz` → `fotos`), as 7-Zip's
/// "Extract to" names it.
pub(crate) fn archive_folder_name(archive: &Path) -> String {
    let name = archive.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
    let mut stem = Path::new(&name).file_stem().map(|stem| stem.to_string_lossy().into_owned()).unwrap_or_default();
    if stem.to_ascii_lowercase().ends_with(".tar") {
        stem.truncate(stem.len() - 4);
    }
    let stem = stem.trim().trim_end_matches('.').to_string();
    if stem.is_empty() { name } else { stem }
}

// A folder of its own for one drag, under the drags' temporary folder.
fn new_drag_directory() -> Result<PathBuf, String> {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let root = std::env::temp_dir().join("PrimeFiles-ArchiveDrag");
    std::fs::create_dir_all(&root).map_err(|error| error.to_string())?;
    forget_old_drags(&root);
    loop {
        let nonce = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let candidate = root.join(format!("{}-{nonce}", std::process::id()));
        match std::fs::create_dir(&candidate) {
            Ok(()) => return Ok(candidate),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error.to_string()),
        }
    }
}

/// Writes the contents of the entry `stage` was made for (the whole archive
/// when `member` is empty: `stage_whole_archive`). Slow (the whole
/// entry is decompressed), so off the UI thread; a failure takes the drag's
/// folder with it.
pub(crate) fn extract_staged(stage: &DragStage, archive: &Path, member: &str, is_dir: bool) -> Result<(), String> {
    let result = extract_into(stage, archive, member, is_dir);
    if result.is_err() {
        let _ = std::fs::remove_dir_all(&stage.directory);
    }
    result
}

/// [`stage_for_drag`] and [`extract_staged`] in one go.
#[cfg(test)]
pub(crate) fn extract_for_drag(archive: &Path, member: &str, is_dir: bool) -> Result<PathBuf, String> {
    let stage = stage_for_drag(member, is_dir)?;
    extract_staged(&stage, archive, member, is_dir)?;
    Ok(stage.target)
}

fn extract_into(stage: &DragStage, archive: &Path, member: &str, is_dir: bool) -> Result<(), String> {
    if archive.extension().is_some_and(|extension| extension.eq_ignore_ascii_case("zip")) {
        match extract_zip(archive, member, is_dir, &stage.target) {
            Ok(()) => return Ok(()),
            // What the built-in reader lacks (LZMA, Deflate64, AES, a split
            // zip) 7-Zip reads, and `tar.exe` reads most of it too.
            Err(error) => tracing::debug!("zip reader could not extract {member}: {error}; trying 7-Zip"),
        }
    }
    extract_with_tool(stage, archive, member, is_dir)
}

// Native ZIP creation enables the Deflate codec, so the reader now reports
// method 8 as Deflated rather than Unsupported(8). Keep the raw flate2/CRC
// extraction path for unencrypted members.
const ZIP_DEFLATE: zip::CompressionMethod = zip::CompressionMethod::Deflated;

#[allow(clippy::disallowed_methods)]
fn extract_zip(archive: &Path, member: &str, is_dir: bool, target: &Path) -> Result<(), String> {
    let file = std::fs::File::open(archive).map_err(|error| error.to_string())?;
    let mut zip = zip::ZipArchive::new(std::io::BufReader::new(file)).map_err(|error| error.to_string())?;
    // The names as the preview listed them (`archive_tree`): `/` between
    // parts and no trailing `/` on a folder. Read from the central directory
    // only, so finding an entry costs nothing per entry it skips.
    let name_of = |zip: &zip::ZipArchive<_>, index: usize| {
        zip.name_for_index(index).map(|name| name.replace('\\', "/").trim_end_matches('/').to_string())
    };
    if !is_dir {
        let index = zip
            .index_for_name(member)
            .or_else(|| (0..zip.len()).find(|&index| name_of(&zip, index).as_deref() == Some(member)))
            .ok_or_else(|| format!("O item {member} não foi encontrado no ZIP"))?;
        return write_zip_entry(&mut zip, index, target, false);
    }
    // The whole archive: every entry, under its own path.
    let prefix = if member.is_empty() { String::new() } else { format!("{}/", member.trim_end_matches('/')) };
    let inside: Vec<(usize, PathBuf)> = (0..zip.len())
        .filter_map(|index| {
            let name = name_of(&zip, index)?;
            let relative = name.strip_prefix(&prefix)?;
            Some(safe_archive_path(relative).map(|relative| (index, relative)))
        })
        .collect::<Result<_, _>>()?;
    for (index, relative) in inside {
        write_zip_entry(&mut zip, index, &target.join(relative), false)?;
    }
    Ok(())
}

// One zip entry to `out`, stored or deflated, its CRC checked: a truncated or
// damaged entry must not reach the program it is dropped on as a whole file.
fn write_zip_entry<R: std::io::Read + std::io::Seek>(
    zip: &mut zip::ZipArchive<R>,
    index: usize,
    out: &Path,
    exclusive: bool,
) -> Result<(), String> {
    use std::io::Write as _;
    let entry = zip.by_index_raw(index).map_err(|error| error.to_string())?;
    if entry.is_dir() {
        return std::fs::create_dir_all(out).map_err(|error| error.to_string());
    }
    if entry.encrypted() {
        return Err("O arquivo compactado tem senha".to_string());
    }
    let (method, crc) = (entry.compression(), entry.crc32());
    let mut reader: Box<dyn std::io::Read + '_> = if method == zip::CompressionMethod::Stored {
        Box::new(entry)
    } else if method == ZIP_DEFLATE {
        Box::new(flate2::read::DeflateDecoder::new(entry))
    } else {
        return Err(format!("compression method {method} not built in"));
    };
    if let Some(parent) = out.parent() {
        std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    let file = if exclusive {
        std::fs::OpenOptions::new().create_new(true).write(true).open(out)
    } else { std::fs::File::create(out) }.map_err(|error| error.to_string())?;
    // A large buffer: written in 8 KiB pieces, a 1 GB video is 130 000 writes.
    let mut writer = std::io::BufWriter::with_capacity(1 << 20, file);
    let mut checked = flate2::CrcReader::new(&mut reader);
    std::io::copy(&mut checked, &mut writer).map_err(|error| error.to_string())?;
    writer.flush().map_err(|error| error.to_string())?;
    if checked.crc().sum() != crc {
        return Err("O arquivo compactado está corrompido".to_string());
    }
    Ok(())
}

// 7-Zip, or without it `tar.exe`, writing straight into the drag's folder.
fn extract_with_tool(stage: &DragStage, archive: &Path, member: &str, is_dir: bool) -> Result<(), String> {
    if member.is_empty() {
        return extract_all_with_tool(archive, &stage.target);
    }
    if let Some(seven) = seven_zip() {
        // `e` writes the file alone, `x` the folder with its path; `-spd`
        // takes the name literally (a `[` or `*` in it is no wildcard), `-p`
        // with no password fails an encrypted archive instead of waiting on a
        // console nobody sees, and `-aoa` replaces the empty file the drag
        // started with.
        let output = hidden_command(&seven)
            .arg(if is_dir { "x" } else { "e" })
            .args(["-y", "-aoa", "-p", "-spd", "-bsp0", "-sccUTF-8"])
            .arg(format!("-o{}", stage.directory.display()))
            .arg("--")
            .arg(archive)
            .arg(member.replace('/', "\\"))
            .output()
            .map_err(|error| error.to_string())?;
        let stdout = String::from_utf8_lossy(&output.stdout);
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
            return Err(if stderr.is_empty() { stdout.trim().to_string() } else { stderr });
        }
        // A name that matched nothing is no failure to 7-Zip.
        if stdout.contains("No files to process") {
            return Err(format!("O item {member} não foi encontrado"));
        }
        return Ok(());
    }
    let tar = native_tar();
    if is_dir {
        let output = hidden_command(&tar)
            .arg("-xf")
            .arg(archive)
            .arg("-C")
            .arg(&stage.directory)
            .arg("--")
            .arg(member)
            .output()
            .map_err(|error| error.to_string())?;
        if !output.status.success() {
            return Err(ansi_to_string(&output.stderr).trim().to_string());
        }
        return Ok(());
    }
    // `tar` has no "without its path", so the file comes out on stdout.
    let file = std::fs::File::create(&stage.target).map_err(|error| error.to_string())?;
    let output = hidden_command(&tar)
        .arg("-xOf")
        .arg(archive)
        .arg("--")
        .arg(member)
        .stdout(file)
        .stderr(std::process::Stdio::piped())
        .output()
        .map_err(|error| error.to_string())?;
    if !output.status.success() {
        return Err(ansi_to_string(&output.stderr).trim().to_string());
    }
    Ok(())
}

// The whole archive into `target`, by 7-Zip or `tar.exe`.
fn extract_all_with_tool(archive: &Path, target: &Path) -> Result<(), String> {
    if let Some(seven) = seven_zip() {
        let output = hidden_command(&seven)
            .args(["x", "-y", "-aoa", "-p", "-bsp0", "-sccUTF-8"])
            .arg(format!("-o{}", target.display()))
            .arg("--")
            .arg(archive)
            .output()
            .map_err(|error| error.to_string())?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
            let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
            return Err(if stderr.is_empty() { stdout } else { stderr });
        }
        return Ok(());
    }
    let output = hidden_command(&native_tar())
        .arg("-xf")
        .arg(archive)
        .arg("-C")
        .arg(target)
        .output()
        .map_err(|error| error.to_string())?;
    if !output.status.success() {
        return Err(ansi_to_string(&output.stderr).trim().to_string());
    }
    Ok(())
}

/// Explicit extraction is staged next to the archive and published only
/// through the existing no-replace file operation, never directly over files.
#[allow(clippy::disallowed_methods)]
#[cfg(test)]
pub(crate) fn extract_archive_to_folder(archive: &Path, named: bool) -> Result<(), String> {
    extract_archive_with_password(archive,named,None)
}

/// Password lives only in the caller's ephemeral zeroized buffer.
pub(crate) fn extract_archive_with_password(archive:&Path,named:bool,password:Option<&[u8]>)->Result<(),String> {
    use prime_files_services::fs::ops;
    if !archive.is_absolute() || !archive.is_file() {
        return Err("Archive is not a local file".into());
    }
    let parent = archive.parent().ok_or("Archive has no parent")?;
    let stage = new_archive_directory(parent, "extract")?;
    let target = stage.join("contents");
    let _batch=password.is_some().then(ops::transfers::Batch::begin);
    let _transfer=password.is_some().then(||ops::transfers::Transfer::start(&target));
    let result = (|| {
        std::fs::create_dir(&target).map_err(|e|e.to_string())?;
        if archive.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("zip")) {
            // A corrupt or unsafe native member is not an invitation to try a
            // less restrictive external extractor.
            extract_zip_for_publish(archive,&target,password)?;
        } else {
            extract_external_regular_files(archive,&target,password)?;
        }
        let sources = if named {
            vec![(target.clone(),parent.join(archive_folder_name(archive)))]
        } else {
            std::fs::read_dir(&target).map_err(|e|e.to_string())?
                .map(|entry| entry.map(|entry|(entry.path(),parent.join(entry.file_name()))))
                .collect::<Result<Vec<_>,_>>().map_err(|e|e.to_string())?
        };
        if ops::transfers::batch_cancelled(){return Err("Extraction cancelled".into());}
        // Check all names before publishing. The no-replace operation also
        // guards against a name claimed after this preflight.
        for (_,dst) in &sources {
            if ops::would_conflict(dst) {
                return Err(format!("Destination already exists: {}",dst.display()));
            }
        }
        for (src,dst) in sources {
            if let Err(failure)=ops::move_path_no_replace(&src,&dst) {
                let _=failure.discard_partial_destination(&dst);
                return Err(format!("{}: {failure}",dst.display()));
            }
        }
        Ok(())
    })();
    let _=std::fs::remove_dir_all(&stage);
    result
}

/// Native ZIP creation follows the same private staging and no-replace
/// publication policy as extraction. Progress is uncompressed input bytes.
pub(crate) fn compress_selected_to_zip(sources:&[PathBuf])->Result<PathBuf,String> {
    use prime_files_services::fs::ops;
    let parent = super::archive_create::selection_parent(sources)
        .ok_or("Select local files or folders from one folder")?;
    let name = if let [source] = sources {
        format!("{}.zip", source.file_name().and_then(|name|name.to_str()).ok_or("Invalid ZIP name")?)
    } else {
        "Archive.zip".into()
    };
    let destination = parent.join(ops::unique_name(parent,&name));
    let stage = new_archive_directory(parent,"compress")?;
    let output = stage.join("archive.zip");
    let _batch = ops::transfers::Batch::begin();
    let transfer = ops::transfers::Transfer::start_compression(&output);
    let result = (|| {
        super::archive_create::write_zip(
            sources, &output, |name|publish_member_path(name).map(|_|()),
            ops::transfers::batch_cancelled,
            |done,total|transfer.update(done,total),
        )?;
        if ops::transfers::batch_cancelled() {
            return Err("Compression cancelled".into());
        }
        if let Err(failure) = ops::move_path_no_replace(&output,&destination) {
            let _ = failure.discard_partial_destination(&destination);
            return Err(format!("{}: {failure}",destination.display()));
        }
        Ok(destination)
    })();
    let _ = std::fs::remove_dir_all(&stage);
    result
}

fn new_archive_directory(parent:&Path,role:&str)->Result<PathBuf,String> {
    static NEXT: std::sync::atomic::AtomicU64=std::sync::atomic::AtomicU64::new(0);
    let mut builder=std::fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    loop {
        let nonce=NEXT.fetch_add(1,std::sync::atomic::Ordering::Relaxed);
        let stage=parent.join(format!(".prime-{role}-{}-{nonce}",std::process::id()));
        match builder.create(&stage) {
            Ok(())=>return Ok(stage),
            Err(error) if error.kind()==std::io::ErrorKind::AlreadyExists=>continue,
            Err(error)=>return Err(error.to_string()),
        }
    }
}

fn extract_zip_for_publish(archive: &Path,target:&Path,password:Option<&[u8]>) -> Result<(),String> {
    let mut zip=zip::ZipArchive::new(std::fs::File::open(archive).map_err(|e|e.to_string())?)
        .map_err(|e|e.to_string())?;
    let mut seen=std::collections::HashSet::new();
    for index in 0..zip.len() {
        if prime_files_services::fs::ops::transfers::batch_cancelled(){return Err("Extraction cancelled".into());}
        let entry=zip.by_index_raw(index).map_err(|e|e.to_string())?;
        let name=entry.name().trim_end_matches('/');
        let path=publish_member_path(name)?;
        if !seen.insert(path.clone()) {return Err("Duplicate archive member".into());}
        if entry.unix_mode().is_some_and(|mode| {
            let kind=mode&0o170000;
            kind != 0 && kind != 0o100000 && kind != 0o040000
        }) {return Err("Archive contains a link or special file".into());}
        let encrypted=entry.encrypted() && !entry.is_dir();
        drop(entry);
        let destination=target.join(path);
        if encrypted {
            let password=password.ok_or(super::archive_password::REQUIRED)?;
            if let Some(parent)=destination.parent() {
                std::fs::create_dir_all(parent).map_err(|e|e.to_string())?;
            }
            let file=std::fs::OpenOptions::new().write(true).create_new(true).open(&destination).map_err(|e|e.to_string())?;
            let mut writer=std::io::BufWriter::with_capacity(128*1024,file);
            super::archive_password::decrypt_zip_member(&mut zip,index,password,&mut writer,prime_files_services::fs::ops::transfers::batch_cancelled)?;
        } else {
            write_zip_entry(&mut zip,index,&destination,true)?;
        }
    }
    Ok(())
}

fn publish_member_path(name:&str)->Result<PathBuf,String> {
    let path=safe_archive_path(name)?;
    for part in name.replace('\\',"/").split('/') {
        // Prevent Windows device names, lossy aliases, wildcards, and
        // external archive-tool argument interpretation on every platform.
        let stem=part.split('.').next().unwrap_or("").trim_end_matches(' ').to_ascii_uppercase();
        if part.ends_with(['.',' ']) || part.chars().any(|c| c.is_control() || "<>|\"?*".contains(c))
            || matches!(stem.as_str(),"CON"|"PRN"|"AUX"|"NUL"|"COM1"|"COM2"|"COM3"|"COM4"|"COM5"|"COM6"|"COM7"|"COM8"|"COM9"|"COM¹"|"COM²"|"COM³"|"LPT¹"|"LPT²"|"LPT³"|"LPT1"|"LPT2"|"LPT3"|"LPT4"|"LPT5"|"LPT6"|"LPT7"|"LPT8"|"LPT9") {
            return Err("Unsafe archive member name".into());
        }
    }
    Ok(path)
}

/// TAR's own reader understands its directory and member types directly.
fn is_tar_family(path:&Path)->bool {
    let name=path.file_name().and_then(|name|name.to_str()).unwrap_or("").to_ascii_lowercase();
    [".tar",".tgz",".tar.gz",".tar.xz",".tar.bz2",".tar.zst"].iter().any(|suffix|name.ends_with(suffix))
}

fn parse_safe_seven_zip_listing(text:&str)->Result<Vec<(String,bool,u64)>,String> {
    let (_,members)=text.split_once("\n----------").ok_or("Unknown 7-Zip directory format")?;
    for line in members.lines() {
        let Some((key,value))=line.trim_end_matches('\r').split_once(" = ") else {continue;};
        // 7-Zip may emit empty link fields for regular TAR/7z members.
        // Reject actual link targets, not the mere presence of the field.
        if matches!(key,"Symbolic Link"|"Hard Link") && !value.trim().is_empty() {
            return Err("Archive contains a link or special file".into());
        }
        if matches!(key,"Attributes"|"Mode") && value.split_whitespace().any(|mode| {
            let bytes=mode.as_bytes();
            bytes.len()>=10 && matches!(bytes[0],b'l'|b'b'|b'c'|b'p'|b's')
                && bytes[1..10].iter().all(|b| matches!(b,b'r'|b'w'|b'x'|b'-'|b's'|b'S'|b't'|b'T'))
        }) {
            return Err("Archive contains a link or special file".into());
        }
    }
    Ok(parse_seven_zip(text))
}

/// Per-member streaming gives the external decoder no destination path. It
/// cannot create links or write through a member-controlled symlink. Listing
/// failures, unknown entry types and missing codecs are surfaced as errors.
#[allow(clippy::disallowed_methods)]
fn extract_external_regular_files(archive:&Path,target:&Path,password:Option<&[u8]>)->Result<(),String> {
    enum Tool { Seven(PathBuf), Tar(PathBuf), Rar(PathBuf) }
    let tool=if is_tar_family(archive) { Tool::Tar(native_tar()) }
        else if let Some(seven)=seven_zip() { Tool::Seven(seven) } else {
        let fallback=Tool::Tar(native_tar());
        #[cfg(not(windows))]
        let fallback=if archive.extension().is_some_and(|ext|ext.eq_ignore_ascii_case("rar")) {
            let rar=find_posix_tool(&["unrar"]).ok_or("RAR decoder unavailable; install a supported archive reader")?;
            Tool::Rar(rar)
        } else {fallback};
        fallback
    };
    if password.is_some() && matches!(&tool,Tool::Tar(_)) {
        return Err("Encrypted archive requires a supported 7-Zip or RAR decoder".into());
    }
    let mut list_command=match &tool {
        Tool::Seven(program)=>{
            let mut command=hidden_command(program);
            command.args(["l","-slt","-sccUTF-8"]);
            if password.is_none(){command.arg("-p");}
            command.arg("--").arg(archive);command
        },
        Tool::Tar(program)=>{
            let mut command=hidden_command(program);
            command.arg("-tvf").arg(archive).env("LC_ALL","C");command
        },
        Tool::Rar(program)=>{
            let mut command=hidden_command(program);
            command.args(["lt","-c-","-cfg-","-@"]);
            if password.is_none(){command.arg("-p-");}
            command.arg("--").arg(archive);command
        },
    };
    list_command.stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped());
    let listing=super::archive_password::run_decoder(&mut list_command,password,prime_files_services::fs::ops::transfers::batch_cancelled)?;
    if !listing.status.success() {
        if password.is_some(){return Err(super::archive_password::REJECTED.into());}
        if !matches!(&tool,Tool::Tar(_)) && super::archive_password::decoder_requests_password(&listing){
            return Err(super::archive_password::REQUIRED.into());
        }
        return Err(format!("Archive listing failed: {} {}",listing.status,String::from_utf8_lossy(&listing.stderr)));
    }
    let text=match &tool {
        Tool::Seven(_)|Tool::Rar(_)=>String::from_utf8(listing.stdout).map_err(|_|"Invalid archive directory encoding")?,
        Tool::Tar(_)=>ansi_to_string(&listing.stdout),
    };
    if password.is_none() && super::archive_password::listing_contains_encrypted_member(&text) {
        return Err(super::archive_password::REQUIRED.into());
    }
    let entries=match &tool {
        Tool::Seven(_)=>parse_safe_seven_zip_listing(&text)?,
        Tool::Tar(_)=>parse_safe_tar_listing(&text)?,
        Tool::Rar(_)=>parse_rar_listing(&text)?,
    };
    if entries.is_empty() {return Err("Archive has no readable members".into());}
    let mut seen=std::collections::HashSet::new();
    for (raw,is_dir,size) in entries {
        if prime_files_services::fs::ops::transfers::batch_cancelled(){return Err("Extraction cancelled".into());}
        // GNU tar commonly records an explicit "." directory as archive root.
        if is_dir && matches!(raw.as_str(),"."|"./") {continue;}
        let member=raw.strip_prefix("./").unwrap_or(&raw).trim_end_matches('/');
        let name=publish_member_path(member)?;
        if !seen.insert(name.clone()) {return Err("Duplicate archive member".into());}
        let output=target.join(name);
        if is_dir {
            std::fs::create_dir_all(output).map_err(|e|e.to_string())?;
            continue;
        }
        if let Some(dir)=output.parent() {std::fs::create_dir_all(dir).map_err(|e|e.to_string())?;}
        let file=std::fs::OpenOptions::new().create_new(true).write(true).open(&output).map_err(|e|e.to_string())?;
        let mut command=match &tool {
            Tool::Seven(program)=>{
                let mut command=hidden_command(program);
                command.args(["x","-so","-spd","-bsp0"]);
                if password.is_some(){command.args(["-bso2","-bse2","-sccUTF-8"]);}else{command.arg("-p");}
                command.arg("--").arg(archive).arg(&raw);
                command
            }
            Tool::Tar(program)=>{
                let mut command=hidden_command(program);
                command.arg("-xOf").arg(archive).arg("--").arg(&raw);
                command
            }
            Tool::Rar(program)=>{
                let mut command=hidden_command(program);
                command.args(["p","-inul","-cfg-","-@"]);
                if password.is_none(){command.arg("-p-");}
                command.arg("--").arg(archive).arg(&raw);
                command
            }
        };
        command.stdout(file).stderr(std::process::Stdio::piped());
        let response=super::archive_password::run_decoder(&mut command,password,prime_files_services::fs::ops::transfers::batch_cancelled)?;
        if !response.status.success(){
            if password.is_some(){return Err(super::archive_password::REJECTED.into());}
            if !matches!(&tool,Tool::Tar(_)) && super::archive_password::decoder_requests_password(&response){
                return Err(super::archive_password::REQUIRED.into());
            }
            return Err(format!("Archive member {raw}: {} {}",response.status,String::from_utf8_lossy(&response.stderr)));
        }
        if std::fs::metadata(&output).map_err(|e|e.to_string())?.len()!=size {
            return Err(format!("Archive member {raw}: decoded size differs from directory"));
        }
    }
    Ok(())
}

fn parse_safe_tar_listing(text:&str)->Result<Vec<(String,bool,u64)>,String> {
    let mut result=Vec::new();
    for line in text.lines() {
        let line=line.trim_end_matches('\r');
        if line.is_empty(){continue;}
        let mode=line.as_bytes().first().copied().unwrap_or_default();
        if !matches!(mode,b'-'|b'd'){return Err("Archive contains a link or special file".into());}
        // GNU tar: mode owner/group bytes date time name. Windows bsdtar:
        // mode links owner group bytes month day time/year name.
        let count=if line.split_whitespace().nth(1).is_some_and(|field|field.contains('/')) {5} else {8};
        let mut rest=line;
        let mut fields=Vec::new();
        for _ in 0..count {
            rest=rest.trim_start();
            let end=rest.find(char::is_whitespace).ok_or("Unknown tar directory format")?;
            fields.push(&rest[..end]);
            rest=&rest[end..];
        }
        let size=fields[if count==5 {2}else{4}].parse().map_err(|_|"Unknown tar member size")?;
        let name=rest.strip_prefix(' ').ok_or("Unknown tar member name")?.to_string();
        if name.contains('\\') {return Err("Escaped tar member name is not supported safely".into());}
        result.push((name,mode==b'd',size));
    }
    Ok(result)
}

fn parse_rar_listing(text:&str)->Result<Vec<(String,bool,u64)>,String> {
    let mut name=None;
    let mut kind=None;
    let mut result=Vec::new();
    for line in text.lines() {
        let line=line.trim_start();
        if let Some(value)=line.strip_prefix("Name: ") {
            if name.is_some() {return Err("Unknown RAR directory format".into());}
            name=Some(value.to_string());
        }
        if let Some(value)=line.strip_prefix("Type: ") {
            kind=Some(match value.trim() {
                "File"=>false,
                "Directory"=>true,
                _=>return Err("Archive contains a link or special file".into()),
            });
        }
        if let Some(value)=line.strip_prefix("Size: ") {
            let name=name.take().ok_or("Unknown RAR directory format")?;
            let is_dir=kind.take().ok_or("Unknown RAR directory format")?;
            let size=value.trim().parse().map_err(|_|"Unknown RAR file size")?;
            result.push((name,is_dir,size));
        }
    }
    if name.is_some() || kind.is_some() {return Err("Unknown RAR directory format".into());}
    Ok(result)
}

// The copies earlier drags left: the program they were dropped on has long
// taken its own copy, so a day later they are only taking up the disk.
fn forget_old_drags(root: &Path) {
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    let day = std::time::Duration::from_secs(24 * 60 * 60);
    for entry in entries.flatten() {
        let old = entry
            .metadata()
            .and_then(|metadata| metadata.modified())
            .ok()
            .and_then(|modified| modified.elapsed().ok())
            .is_some_and(|age| age > day);
        if old && let Err(error) = std::fs::remove_dir_all(entry.path()) {
            tracing::debug!("could not clear {}: {error}", entry.path().display());
        }
    }
}

fn safe_archive_path(member: &str) -> Result<PathBuf, String> {
    let mut path = PathBuf::new();
    for component in member.replace('\\', "/").split('/') {
        if component.is_empty() || component == "." || component == ".." || component.contains(':') {
            return Err(t!("Caminho inválido dentro do arquivo compactado").to_string());
        }
        path.push(component);
    }
    if path.as_os_str().is_empty() {
        return Err(t!("Caminho vazio dentro do arquivo compactado").to_string());
    }
    Ok(path)
}

// The key that sorts an archive entry into tree order with folders first at each
// level: every ancestor component tagged as a folder, then the entry itself.
fn sort_key(
    path: &str,
    is_dir: bool,
    paths: &std::collections::BTreeMap<String, (bool, Option<u64>)>,
) -> Vec<(bool, SortName)> {
    let parts: Vec<&str> = path.split('/').collect();
    let mut key = Vec::with_capacity(parts.len());
    let mut prefix = String::new();
    for (index, part) in parts.iter().enumerate() {
        if index > 0 {
            prefix.push('/');
        }
        prefix.push_str(part);
        let dir = if index + 1 == parts.len() {
            is_dir
        } else {
            paths.get(&prefix).is_none_or(|(dir, _)| *dir)
        };
        // `false` sorts first: folders before files.
        key.push((!dir, natural_key(part)));
    }
    key
}

fn cap(mut items: Vec<ListingItem>, summary: String) -> PreviewListing {
    let hidden = items.len().saturating_sub(MAX_ITEMS);
    items.truncate(MAX_ITEMS);
    PreviewListing { items, summary, hidden }
}

// The order the listing sorts names in, Explorer's.
fn natural_key(name: &str) -> SortName {
    SortName::new(name)
}

fn count_folders(n: usize) -> String {
    i18n::plural(n, k!("{n} pasta"), k!("{n} pastas"))
}

fn count_files(n: usize) -> String {
    i18n::plural(n, k!("{n} arquivo"), k!("{n} arquivos"))
}

/// `1.5 MB`, `320 KB`: the size as the listing shows it.
pub(crate) fn human_size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

#[cfg(windows)]
fn is_hidden(entry: &std::fs::DirEntry) -> bool {
    use std::os::windows::fs::MetadataExt;
    let attributes = entry.metadata().map_or(0, |metadata| metadata.file_attributes());
    super::state::hidden_for_platform(&entry.file_name().to_string_lossy(), attributes, true)
}

#[cfg(not(windows))]
fn is_hidden(entry: &std::fs::DirEntry) -> bool {
    super::state::hidden_for_platform(&entry.file_name().to_string_lossy(), 0, false)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::disallowed_methods)]
mod tests {
    use super::*;
    use std::io::Write;

    // A zip with only file entries (its folders implied), a name with a
    // space and a nested folder, written stored so no codec is needed.
    fn sample_zip(at: &Path) {
        let file = std::fs::File::create(at).unwrap();
        let mut zip = zip::ZipWriter::new(file);
        let options = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
        for (name, body) in [("docs/a b.txt", "alfa"), ("docs/sub/c.txt", "gama"), ("top.txt", "topo")] {
            zip.start_file(name, options).unwrap();
            zip.write_all(body.as_bytes()).unwrap();
        }
        zip.finish().unwrap();
    }

    #[test]
    fn a_file_dragged_out_of_a_zip_is_extracted() {
        let dir = tempfile::tempdir().unwrap();
        let archive = dir.path().join("x.zip");
        sample_zip(&archive);
        let out = extract_for_drag(&archive, "docs/a b.txt", false).unwrap();
        assert_eq!(out.file_name().unwrap(), "a b.txt");
        assert_eq!(std::fs::read_to_string(&out).unwrap(), "alfa");
    }

    #[test]
    fn a_native_deflated_zip_is_inflated_with_crc() {
        let dir=tempfile::tempdir().unwrap();
        let archive=dir.path().join("native.zip");
        let file=std::fs::File::create(&archive).unwrap();
        let mut writer=zip::ZipWriter::new(file);
        let options=zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
        let body=b"native deflate roundtrip fixture".repeat(500);
        writer.start_file("folder/member.txt",options).unwrap();
        writer.write_all(&body).unwrap();
        writer.finish().unwrap();
        // Exercise the actual raw native decoder; no external tool fallback
        // can mask a method mismatch or failing CRC in this regression.
        let output=dir.path().join("member.txt");
        extract_zip(&archive,"folder/member.txt",false,&output).unwrap();
        assert_eq!(std::fs::read(output).unwrap(),body);
    }

    // The zips people have are deflated, which the stored sample above is
    // not: dragging out of one failed on the reader built without codecs.
    // `tar -a` (libarchive, in Windows) writes a deflated zip.
    #[cfg(windows)]
    #[test]
    fn a_file_dragged_out_of_a_deflated_zip_is_inflated() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("src");
        std::fs::create_dir_all(source.join("docs")).unwrap();
        let body = "texto que se repete ".repeat(500);
        std::fs::write(source.join("docs").join("a b.txt"), &body).unwrap();
        let archive = dir.path().join("x.zip");
        let status = std::process::Command::new(r"C:\Windows\System32\tar.exe")
            .arg("-a")
            .arg("-cf")
            .arg(&archive)
            .arg("-C")
            .arg(&source)
            .arg("docs")
            .status()
            .unwrap();
        assert!(status.success());
        let file = std::fs::File::open(&archive).unwrap();
        let mut zip = zip::ZipArchive::new(file).unwrap();
        let index = zip.index_for_name("docs/a b.txt").unwrap();
        assert_eq!(zip.by_index_raw(index).unwrap().compression(), ZIP_DEFLATE, "the case under test");
        let out = extract_for_drag(&archive, "docs/a b.txt", false).unwrap();
        assert_eq!(std::fs::read_to_string(&out).unwrap(), body);
        let folder = extract_for_drag(&archive, "docs", true).unwrap();
        assert_eq!(std::fs::read_to_string(folder.join("a b.txt")).unwrap(), body);
    }

    // The drag starts before the extraction: the Shell needs the path to
    // exist then, and the extraction fills in what is already there.
    #[test]
    fn a_drag_out_of_an_archive_has_its_path_before_its_contents() {
        let dir = tempfile::tempdir().unwrap();
        let archive = dir.path().join("x.zip");
        sample_zip(&archive);
        let stage = stage_for_drag("docs/sub/c.txt", false).unwrap();
        assert_eq!(stage.target.file_name().unwrap(), "c.txt");
        assert_eq!(std::fs::metadata(&stage.target).unwrap().len(), 0);
        extract_staged(&stage, &archive, "docs/sub/c.txt", false).unwrap();
        assert_eq!(std::fs::read_to_string(&stage.target).unwrap(), "gama");
    }

    #[test]
    fn a_failed_extraction_leaves_nothing_behind() {
        let dir = tempfile::tempdir().unwrap();
        let archive = dir.path().join("x.zip");
        sample_zip(&archive);
        let stage = stage_for_drag("nao/existe.txt", false).unwrap();
        assert!(extract_staged(&stage, &archive, "nao/existe.txt", false).is_err());
        assert!(!stage.directory.exists());
    }

    #[test]
    fn a_folder_dragged_out_of_a_zip_brings_its_contents() {
        let dir = tempfile::tempdir().unwrap();
        let archive = dir.path().join("x.zip");
        sample_zip(&archive);
        let out = extract_for_drag(&archive, "docs", true).unwrap();
        assert_eq!(out.file_name().unwrap(), "docs");
        assert_eq!(std::fs::read_to_string(out.join("a b.txt")).unwrap(), "alfa");
        assert_eq!(std::fs::read_to_string(out.join("sub").join("c.txt")).unwrap(), "gama");
        assert!(!out.join("top.txt").exists(), "only the folder dragged");
    }

    // The archive's own strip: everything, in a folder named after it.
    #[test]
    fn a_whole_zip_dragged_out_is_a_folder_named_after_it() {
        let dir = tempfile::tempdir().unwrap();
        let archive = dir.path().join("Fotos da viagem.zip");
        sample_zip(&archive);
        let stage = stage_whole_archive(&archive).unwrap();
        assert_eq!(stage.target.file_name().unwrap(), "Fotos da viagem");
        assert!(stage.target.is_dir(), "there, empty, before the drag starts");
        extract_staged(&stage, &archive, "", true).unwrap();
        assert_eq!(std::fs::read_to_string(stage.target.join("top.txt")).unwrap(), "topo");
        assert_eq!(std::fs::read_to_string(stage.target.join("docs").join("a b.txt")).unwrap(), "alfa");
        assert_eq!(std::fs::read_to_string(stage.target.join("docs").join("sub").join("c.txt")).unwrap(), "gama");
    }

    #[test]
    fn archive_menu_compresses_multiple_sources_without_clobbering() {
        let dir=tempfile::tempdir().unwrap();
        let a=dir.path().join("one.txt");
        let b=dir.path().join("two");
        std::fs::write(&a,"one").unwrap();
        std::fs::create_dir(&b).unwrap();
        std::fs::write(b.join("nested.txt"),"two").unwrap();
        let existing=dir.path().join("Archive.zip");
        std::fs::write(&existing,"do not overwrite").unwrap();
        let made=compress_selected_to_zip(&[a.clone(),b.clone()]).unwrap();
        assert_ne!(made,existing);
        assert_eq!(std::fs::read_to_string(&existing).unwrap(),"do not overwrite");
        extract_archive_to_folder(&made,true).unwrap();
        let restored=dir.path().join(archive_folder_name(&made));
        assert_eq!(std::fs::read_to_string(restored.join("one.txt")).unwrap(),"one");
        assert_eq!(std::fs::read_to_string(restored.join("two/nested.txt")).unwrap(),"two");
        assert_eq!(std::fs::read_to_string(a).unwrap(),"one");
        assert_eq!(std::fs::read_to_string(b.join("nested.txt")).unwrap(),"two");
        assert!(!std::fs::read_dir(dir.path()).unwrap().any(|entry|entry.unwrap().file_name().to_string_lossy().starts_with(".prime-compress-")));
    }

    #[test]
    fn encrypted_zip_requires_password_and_never_publishes_wrong_attempt() {
        let dir=tempfile::tempdir().unwrap();
        let archive=dir.path().join("secret.zip");
        let fixture=include_bytes!("archive_fixtures/zipcrypto.zip");
        std::fs::write(&archive,fixture).unwrap();
        let output=dir.path().join("secret");
        assert_eq!(extract_archive_with_password(&archive,true,None),Err(super::super::archive_password::REQUIRED.into()));
        assert!(!output.exists());
        assert_eq!(extract_archive_with_password(&archive,true,Some(b"wrong-fixture")),Err(super::super::archive_password::REJECTED.into()));
        assert!(!output.exists());
        assert!(!std::fs::read_dir(dir.path()).unwrap().any(|entry|entry.unwrap().file_name().to_string_lossy().starts_with(".prime-extract-")));
        extract_archive_with_password(&archive,true,Some(b"disposable-fixture-password-20261224")).unwrap();
        assert_eq!(std::fs::read(output.join("member.txt")).unwrap(),b"legacy zipcrypto fixture\n".repeat(32));
        assert_eq!(std::fs::read(&archive).unwrap(),fixture);
    }
    #[test]
    fn archive_menu_extracts_zip_and_preserves_existing_files() {
        let dir=tempfile::tempdir().unwrap();
        let archive=dir.path().join("sample.zip");
        sample_zip(&archive);
        extract_archive_to_folder(&archive,true).unwrap();
        assert_eq!(std::fs::read_to_string(dir.path().join("sample/docs/sub/c.txt")).unwrap(),"gama");
        assert!(extract_archive_to_folder(&archive,true).is_err());
        std::fs::write(dir.path().join("top.txt"),"keep me").unwrap();
        assert!(extract_archive_to_folder(&archive,false).is_err());
        assert_eq!(std::fs::read_to_string(dir.path().join("top.txt")).unwrap(),"keep me");
        assert!(!dir.path().join("docs").exists());
        std::fs::remove_file(dir.path().join("top.txt")).unwrap();
        extract_archive_to_folder(&archive,false).unwrap();
        assert_eq!(std::fs::read_to_string(dir.path().join("top.txt")).unwrap(),"topo");
    }

    #[test]
    fn archive_menu_rejects_path_traversal_without_publishing() {
        let dir=tempfile::tempdir().unwrap();
        let archive=dir.path().join("bad.zip");
        let mut writer=zip::ZipWriter::new(std::fs::File::create(&archive).unwrap());
        let options=zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
        writer.start_file("ok.txt",options).unwrap();
        writer.write_all(b"first").unwrap();
        writer.start_file("../escape.txt",options).unwrap();
        writer.write_all(b"unsafe").unwrap();
        writer.finish().unwrap();
        assert!(extract_archive_to_folder(&archive,false).is_err());
        assert!(!dir.path().join("ok.txt").exists());
        assert!(!dir.path().join("escape.txt").exists());
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(),1);
    }

    #[test]
    fn archive_publish_rejects_unsafe_member_names() {
        for name in ["../escape","/absolute","C:/escape","folder/CON","folder/name.","folder/a*b"] {
            assert!(publish_member_path(name).is_err(),"{name}");
        }
        assert_eq!(publish_member_path("docs/a b.txt").unwrap(),Path::new("docs").join("a b.txt"));
        assert!(parse_safe_tar_listing("lrwxrwxrwx user/group 0 2026-12-24 12:00 link -> /outside").is_err());
        assert!(parse_rar_listing("Name: link\nType: Unix symlink\n").is_err());
    }

    #[cfg(windows)]
    #[test]
    fn archive_decoder_uses_known_program_folder_without_environment() {
        // Native test on hosts with 7-Zip installed; no global env mutation.
        let expected = known_program_files_dirs()
            .map(|dir| dir.join("7-Zip").join("7z.exe"))
            .find(|path| path.is_file());
        if let Some(expected) = expected {
            assert_eq!(windows_seven_zip_from_paths([], []), Some(expected));
        }
    }

    #[test]
    fn archive_menu_seven_zip_empty_link_fields_are_regular_members() {
        let regular="7-Zip\n----------\nPath = a b.txt\nSize = 9\nFolder = -\nMode = -rw-r--r--\nSymbolic Link = \nHard Link = \n";
        assert_eq!(parse_safe_seven_zip_listing(regular).unwrap(),vec![("a b.txt".into(),false,9)]);
        for unsafe_listing in [
            regular.replace("Symbolic Link = ","Symbolic Link = ../outside"),
            regular.replace("Hard Link = ","Hard Link = target"),
            regular.replace("-rw-r--r--","lrwxrwxrwx"),
            regular.replace("-rw-r--r--","prw-r--r--"),
            regular.replace("Mode = -rw-r--r--","Attributes = A crw-r--r--"),
        ] {
            assert!(parse_safe_seven_zip_listing(&unsafe_listing).is_err(),"{unsafe_listing}");
        }
        assert!(is_tar_family(Path::new("archive.tar")));
        assert!(is_tar_family(Path::new("archive.TAR.GZ")));
        assert!(!is_tar_family(Path::new("file.gz")));
        assert!(!is_tar_family(Path::new("file.7z")));
    }

    #[cfg(target_os="linux")]
    #[test]
    fn archive_menu_extracts_real_tar_without_following_links() {
        let dir=tempfile::tempdir().unwrap();
        let source=dir.path().join("input");
        std::fs::create_dir(&source).unwrap();
        std::fs::write(source.join("a b.txt"),"hello tar").unwrap();
        let archive=dir.path().join("sample.tar");
        assert!(std::process::Command::new("tar").arg("-cf").arg(&archive).arg("-C").arg(&source).arg("a b.txt").status().unwrap().success());
        extract_archive_to_folder(&archive,true).unwrap();
        assert_eq!(std::fs::read_to_string(dir.path().join("sample/a b.txt")).unwrap(),"hello tar");
        let outside=dir.path().join("outside.txt");
        std::fs::write(&outside,"unchanged").unwrap();
        std::os::unix::fs::symlink(&outside,source.join("link")).unwrap();
        let unsafe_archive=dir.path().join("unsafe.tar");
        assert!(std::process::Command::new("tar").arg("-cf").arg(&unsafe_archive).arg("-C").arg(&source).args(["a b.txt","link"]).status().unwrap().success());
        assert!(extract_archive_to_folder(&unsafe_archive,true).is_err());
        assert!(!dir.path().join("unsafe").exists());
        assert_eq!(std::fs::read_to_string(outside).unwrap(),"unchanged");
    }

    #[cfg(any(windows,target_os="linux"))]
    #[test]
    fn archive_menu_extracts_real_stored_rar() {
        #[cfg(not(windows))]
        if find_posix_tool(&["unrar"]).is_none() && seven_zip().is_none() {return;}
        let dir=tempfile::tempdir().unwrap();
        let archive=dir.path().join("sample.rar");
        // Minimal authored RAR4 stored-data fixture with CRCs for hello.txt.
        let hex="526172211a0700cf907300000d000000000000008e2a740080290009000000090000000317c951840000000014300900a481000068656c6c6f2e74787468656c6c6f2072617204b07b00000700";
        let bytes=(0..hex.len()).step_by(2).map(|i|u8::from_str_radix(&hex[i..i+2],16).unwrap()).collect::<Vec<_>>();
        std::fs::write(&archive,bytes).unwrap();
        extract_archive_to_folder(&archive,true).unwrap();
        assert_eq!(std::fs::read_to_string(dir.path().join("sample/hello.txt")).unwrap(),"hello rar");
    }

    #[test]
    fn an_archive_folder_drops_every_archive_extension() {
        assert_eq!(archive_folder_name(Path::new("Fotos.zip")), "Fotos");
        assert_eq!(archive_folder_name(Path::new("codigo.tar.gz")), "codigo");
        assert_eq!(archive_folder_name(Path::new("v1.2.rar")), "v1.2");
    }

    // Through 7-Zip, as .rar/.7z/.iso go; skipped where it is not installed.
    #[cfg(windows)]
    #[test]
    fn a_file_and_a_folder_dragged_out_of_a_7z_are_extracted() {
        let Some(seven) = seven_zip() else {
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let tree = dir.path().join("tree");
        std::fs::create_dir_all(tree.join("docs").join("sub")).unwrap();
        std::fs::write(tree.join("docs").join("a b.txt"), "alfa").unwrap();
        std::fs::write(tree.join("docs").join("sub").join("c.txt"), "gama").unwrap();
        std::fs::write(tree.join("top.txt"), "topo").unwrap();
        let archive = dir.path().join("x.7z");
        let made = std::process::Command::new(&seven)
            .current_dir(&tree)
            .args(["a", "-y"])
            .arg(&archive)
            .args(["docs", "top.txt"])
            .output()
            .unwrap();
        assert!(made.status.success(), "{}", String::from_utf8_lossy(&made.stdout));
        // The member names as the listing has them: '/' between folders.
        let listing = read_archive(&archive).unwrap();
        let member = |name: &str| {
            listing
                .items
                .iter()
                .find_map(|item| item.archive_member.as_ref().filter(|(_, member)| member == name).map(|(_, m)| m.clone()))
                .unwrap_or_else(|| panic!("{name} not listed"))
        };
        let file = extract_for_drag(&archive, &member("docs/a b.txt"), false).unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "alfa");
        let folder = extract_for_drag(&archive, &member("docs"), true).unwrap();
        assert_eq!(std::fs::read_to_string(folder.join("sub").join("c.txt")).unwrap(), "gama");
        assert!(!folder.parent().unwrap().join("top.txt").exists(), "only the folder dragged");
    }

    #[test]
    fn a_folder_in_the_preview_is_in_the_listing_order() {
        // Numbers as numbers, as the listing (and Explorer) sorts: the
        // preview used to put `f10` before `f2`.
        let dir = tempfile::tempdir().unwrap();
        for name in ["f10.txt", "f2.txt", "F1.txt"] {
            std::fs::write(dir.path().join(name), "x").unwrap();
        }
        let listing = read_folder(dir.path(), false).unwrap();
        let names: Vec<_> = listing.items.iter().map(|item| item.name.as_str()).collect();
        assert_eq!(names, ["F1.txt", "f2.txt", "f10.txt"]);
    }

    #[test]
    fn a_folder_preview_uses_native_hidden_semantics() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join(".workspace")).unwrap();
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            std::fs::OpenOptions::new().write(true).create_new(true).attributes(0x2)
                .open(dir.path().join("hidden.txt")).unwrap();
        }
        #[cfg(not(windows))]
        std::fs::write(dir.path().join(".hidden"), b"").unwrap();
        let listing = read_folder(dir.path(), false).unwrap();
        assert_eq!(listing.items.iter().any(|item| item.name == ".workspace"), cfg!(windows));
        assert_eq!(listing.items.len(), if cfg!(windows) { 1 } else { 0 });
        assert_eq!(read_folder(dir.path(), true).unwrap().items.len(), 2);
    }

    #[test]
    fn a_folder_lists_subfolders_first() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.txt"), "a").unwrap();
        std::fs::create_dir(dir.path().join("Zeta")).unwrap();
        std::fs::create_dir(dir.path().join("beta")).unwrap();
        let listing = read_folder(dir.path(), false).unwrap();
        let names: Vec<_> = listing.items.iter().map(|item| item.name.as_str()).collect();
        assert_eq!(names, ["beta", "Zeta", "a.txt"]);
        assert_eq!(listing.summary, "2 pastas · 1 arquivo");
    }

    #[test]
    fn a_zip_lists_its_tree_with_implied_folders() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pack.zip");
        let mut writer = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
        let options = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
        writer.start_file("readme.txt", options).unwrap();
        writer.write_all(b"hi").unwrap();
        writer.start_file("src/main.rs", options).unwrap();
        writer.write_all(b"fn main() {}").unwrap();
        writer.finish().unwrap();

        let listing = read_zip(&path).unwrap();
        let lines: Vec<_> = listing.items.iter().map(|item| (item.depth, item.name.as_str(), item.is_dir)).collect();
        assert_eq!(lines, [(0, "src", true), (1, "main.rs", false), (0, "readme.txt", false)]);
        assert!(listing.summary.starts_with("1 pasta · 2 arquivos"));
    }

    #[test]
    fn seven_zip_blocks_become_entries() {
        let text = "Listing archive: x.rar\n\n--\nPath = x.rar\nType = Rar5\n\n----------\nPath = docs\\a b.txt\nFolder = -\nSize = 12\nAttributes = A\n\nPath = docs\nFolder = +\nSize = 0\nAttributes = D\n\n";
        let entries = parse_seven_zip(text);
        assert_eq!(entries, [("docs\\a b.txt".to_string(), false, 12), ("docs".to_string(), true, 0)]);
        let listing = archive_tree(entries, Path::new("sample.rar"));
        let lines: Vec<_> = listing.items.iter().map(|item| (item.depth, item.name.as_str())).collect();
        assert_eq!(lines, [(0, "docs"), (1, "a b.txt")]);
    }

    #[test]
    fn tar_lines_keep_spaces_in_names() {
        let text = "-rw-rw-rw-  0 0      0           3 nov  04 11:11 pasta/ação teste.txt\r\ndrwxr-xr-x  0 0      0           0 nov  04 11:11 pasta/\r\n";
        assert_eq!(
            parse_tar_listing(text),
            [("pasta/ação teste.txt".to_string(), false, 3), ("pasta/".to_string(), true, 0)]
        );
    }

    #[test]
    fn safe_archive_path_rejects_empty_and_traversal_paths() {
        assert!(safe_archive_path("").is_err());
        assert!(safe_archive_path("../secret.txt").is_err());
        assert!(safe_archive_path("docs/../../secret.txt").is_err());
        assert_eq!(safe_archive_path("docs/a.txt").unwrap(), PathBuf::from("docs").join("a.txt"));
    }
}

#[cfg(test)]
mod selection_tests {
    use super::{ListingItem, ListingSelection, PreviewListing};
    use std::rc::Rc;

    fn listing(names: &[&str]) -> Rc<PreviewListing> {
        Rc::new(PreviewListing {
            items: names
                .iter()
                .map(|name| ListingItem {
                    name: name.to_string(),
                    path: Some(format!("C:/pasta/{name}")),
                    archive_member: None,
                    is_dir: false,
                    size: Some(1),
                    depth: 0,
                    modified: 0,
                })
                .collect(),
            summary: String::new(),
            hidden: 0,
        })
    }

    #[test]
    fn ctrl_picks_and_drops_shift_picks_a_run() {
        let list = listing(&["a", "b", "c", "d", "e"]);
        let mut picked = ListingSelection::default();
        picked.toggle(&list, 1);
        picked.toggle(&list, 3);
        picked.toggle(&list, 1);
        assert_eq!(picked.paths(&list), [std::path::PathBuf::from("C:/pasta/d")]);
        picked.extend_to(&list, 0);
        let names: Vec<_> = picked.paths(&list).iter().map(|path| path.file_name().unwrap().to_owned()).collect();
        // From the last item clicked (b, dropped by its Ctrl+click) to a, as
        // in the Explorer; d stays picked.
        assert_eq!(names, ["a", "b", "d"]);
    }

    #[test]
    fn select_all_picks_what_is_on_disk_and_only_that() {
        let mut list = listing(&["a", "b", "c"]);
        if let Some(item) = Rc::get_mut(&mut list).and_then(|list| list.items.get_mut(1)) {
            item.path = None;
        }
        let mut picked = ListingSelection::default();
        picked.select_all(&list);
        assert_eq!(
            picked.paths(&list),
            [std::path::PathBuf::from("C:/pasta/a"), std::path::PathBuf::from("C:/pasta/c")]
        );
    }

    #[test]
    fn another_listing_starts_with_nothing_picked() {
        let first = listing(&["a", "b"]);
        let second = listing(&["x", "y"]);
        let mut picked = ListingSelection::default();
        picked.toggle(&first, 0);
        assert!(picked.contains(&first, 0));
        assert!(!picked.contains(&second, 0));
        assert!(picked.paths(&second).is_empty());
        picked.toggle(&second, 1);
        assert!(!picked.contains(&first, 0), "picking in the new listing forgot the old one");
    }
}
