//! "Everything" mode: the bar under the listing searches every name on the
//! computer's fixed drives as you type, the way voidtools' Everything does.
//!
//! Everything reads the NTFS master file table, which needs administrator
//! rights; Prime Files installs per user, so it walks the drives instead and
//! keeps what it found as a flat table of names in memory. A search is then a
//! scan of that table on every core — a few tens of milliseconds for a
//! million names — and never touches the disk except to fill in size and date
//! for the hits shown.
//!
//! The table is saved to the cache folder after each walk and read back the
//! first time the mode is used, so a search answers at once while a fresh
//! walk runs behind it when the saved one is older than [`STALE_AFTER`].
//! Between walks, a watcher on each drive (`Fresh`) adds what is created or
//! renamed, so a file saved a second ago is found; one deleted is dropped
//! when the hits are read, by the size and date read for each.
//!
//! With the indexer service installed (Settings › Search › Instant
//! indexing, `prime_files_indexer`), each NTFS drive comes from its master file
//! table instead, read by the service in seconds; only the others are
//! walked.
//!
//! Each entry keeps its size and last write, so `tamanho:` and `data:` are
//! answered from the table, and a mask of its letters (`letter_mask`),
//! which turns most of a scan into one AND (both from Kensaku's design).
//!
//! Each drive is a segment of its own, published the moment its walk ends:
//! a refresh replaces one drive at a time instead of the whole. The very
//! first walk is searchable while it runs: a search reads the drive being
//! walked under its lock, which holds the walkers for the few milliseconds
//! a scan takes.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant, SystemTime};

use gpui::{App, AppContext as _, Context, Global, Subscription, Task, WeakEntity};
use prime_files_core::telemetry::LogErr;
use prime_files_services::fs::listing::FileEntryDto;

use super::ExplorerPane;
use super::quick_search::DeepSearch;

/// A saved table older than this is walked again when the mode opens. A
/// full walk of a busy system drive measured 14 minutes (2.5 million names
/// on this machine's C:, where every folder opened passes the system's file
/// filters; D: walked 88 thousand in under a second), so refreshing more
/// often would keep the disk busy for little.
/// With the watcher keeping a running app's table current, a walk is the
/// repair for what changed while it was closed.
const STALE_AFTER: Duration = Duration::from_secs(6 * 60 * 60);
/// The same with the indexer service, whose read takes seconds and catches
/// what changed while the app was closed.
const STALE_WITH_MFT: Duration = Duration::from_secs(30 * 60);
/// Hits handed to the listing. Past this a search is too broad to read
/// through anyway.
const MAX_RESULTS: usize = 5_000;
/// The first hits go out in a small batch so the listing fills at once.
const FIRST_BATCH: usize = 200;
const BATCH: usize = 1_000;
const NO_PARENT: u32 = u32::MAX;
const FILE_MAGIC: &[u8; 8] = b"PFEVRY04";
// Before the lowered names were shared (`SAME`): every name twice. Still
// read, and shared on reading.
const FILE_MAGIC_V3: &[u8; 8] = b"PFEVRY03";
// Before 0.3.2: no size or date. Still read, with both unknown, so an
// update searches at once instead of walking again from nothing.
const FILE_MAGIC_V2: &[u8; 8] = b"PFEVRY02";
/// The size of an entry from a table saved without sizes.
const UNKNOWN_SIZE: u64 = u64::MAX;
/// Hits below this from the matching pass call in the near-miss pass.
const FUZZY_BELOW: usize = 20;
/// Near misses shown at most: past the first few, they are noise.
const FUZZY_MOST: usize = 50;
/// Entries the watcher keeps between walks; past it the oldest half goes.
const FRESH_LIMIT: usize = 50_000;
const DIR: u8 = 1;
// Under Windows, Program Files, AppData, a .git or node_modules: ranked
// after the person's own files that match as well.
const NOISE: u8 = 2;
// The name is its own lowered form: `lower` points into `names` and the
// text is kept once. Nearly every name the system installs is lowercase
// already: 111 MB of names on this machine's C: were held twice.
const SAME: u8 = 4;

/// The longest name a table keeps, in bytes: 13 bits, with the flags in the
/// other 3 of `name_len_flags`. A Windows name is 255 UTF-16 units at most,
/// 765 bytes of UTF-8.
const NAME_LEN_MAX: usize = (1 << 13) - 1;

// 32 bytes, 4-aligned. Until 14/11/2026 it was 40 (a 64-bit size and mask
// made it 8-aligned, and the flags byte padded it out): 20 MB more for the
// 2.5 million names of this machine's C: (`docs/PERFORMANCE.md`, pass 32).
#[derive(Clone, Copy)]
struct Entry {
    /// Bytes, as two halves so the entry is 4-aligned; `UNKNOWN_SIZE` from
    /// an old table. Folders 0.
    size_low: u32,
    size_high: u32,
    /// `letter_mask` of the lowered name; worked out, never saved.
    mask: u32,
    parent: u32,
    name: u32,
    lower: u32,
    /// Last write, whole seconds since 1970; 0 when unknown.
    modified: u32,
    /// The name's length in bytes (low 13 bits) and the flags (high 3).
    name_len_flags: u16,
    lower_len: u16,
}

impl Entry {
    #[allow(clippy::too_many_arguments)]
    fn new(size: u64, mask: u32, parent: u32, name: u32, lower: u32, modified: u32, name_len: usize, lower_len: u16, flags: u8) -> Self {
        Self {
            size_low: size as u32,
            size_high: (size >> 32) as u32,
            mask,
            parent,
            name,
            lower,
            modified,
            name_len_flags: name_len.min(NAME_LEN_MAX) as u16 | u16::from(flags) << 13,
            lower_len,
        }
    }

    fn size(&self) -> u64 {
        u64::from(self.size_high) << 32 | u64::from(self.size_low)
    }

    fn flags(&self) -> u8 {
        (self.name_len_flags >> 13) as u8
    }

    fn set_flag(&mut self, flag: u8) {
        self.name_len_flags |= u16::from(flag) << 13;
    }

    fn name_len(&self) -> u16 {
        self.name_len_flags & NAME_LEN_MAX as u16
    }
}

/// Every name on the indexed drives, a segment per drive.
pub(crate) struct Index {
    segments: Vec<Arc<Segment>>,
    /// When the walk that produced it finished.
    pub built: SystemTime,
}

impl Index {
    /// Older than [`STALE_AFTER`], or with a drive whose first walk was
    /// cut short.
    fn stale(&self) -> bool {
        // Read from the MFT, a refresh costs seconds: worth it far sooner.
        let after = if mft::running() { STALE_WITH_MFT } else { STALE_AFTER };
        self.segments.iter().any(|segment| !segment.complete) || self.built.elapsed().map_or(true, |age| age > after)
    }

    /// How many names it holds.
    pub fn len(&self) -> usize {
        self.segments.iter().map(|segment| segment.entries.len()).sum()
    }
}

/// One drive's names.
struct Segment {
    names: String,
    // The names lowercased, apart: lowercasing can change a name's length,
    // and matching against a lowered copy keeps the scan a plain `contains`.
    lower: String,
    entries: Vec<Entry>,
    // Whole paths, in a table of loose entries with no parents to walk:
    // `Fresh`'s. Empty in a drive's table.
    paths: Vec<String>,
    /// The walk of this drive got to the end. A table saved in the middle
    /// of a first walk is not: searched at once on the next start, and
    /// walked again behind it.
    complete: bool,
}

impl Segment {
    /// The drive's own name ("C:"), its first entry.
    fn root(&self) -> &str {
        self.entries.first().map_or("", |entry| self.name(entry))
    }

    fn name(&self, entry: &Entry) -> &str {
        let start = entry.name as usize;
        self.names.get(start..start + entry.name_len() as usize).unwrap_or("")
    }

    fn lower(&self, entry: &Entry) -> &str {
        let start = entry.lower as usize;
        let text = if entry.flags() & SAME != 0 { &self.names } else { &self.lower };
        text.get(start..start + entry.lower_len as usize).unwrap_or("")
    }

    fn path(&self, index: u32) -> String {
        if let Some(path) = self.paths.get(index as usize) {
            return path.clone();
        }
        let mut parts = Vec::new();
        let mut current = index;
        // A broken table cannot loop forever: no path is deeper than the
        // table is long.
        while current != NO_PARENT && parts.len() <= self.entries.len() {
            let Some(entry) = self.entries.get(current as usize) else {
                break;
            };
            parts.push(self.name(entry));
            current = entry.parent;
        }
        parts.reverse();
        let mut path = parts.join("\\");
        // A drive alone is "C:\", not "C:".
        if parts.len() == 1 {
            path.push('\\');
        }
        path
    }

    /// (rank, name length, position) of every entry matching `query`.
    fn search(&self, query: &Query, fuzzy: bool, cancel: &AtomicBool) -> Vec<(u32, u16, u32)> {
        // A drive none of the `em:` folders is on is not scanned at all.
        if self.paths.is_empty() && !query.scopes.is_empty() {
            let root = self.root().to_lowercase();
            if !query.scopes.iter().any(|scope| scope.starts_with(&root)) {
                return Vec::new();
            }
        }
        let threads = std::thread::available_parallelism().map_or(4, usize::from).clamp(1, 16);
        let chunk = self.entries.len().div_ceil(threads).max(1);
        std::thread::scope(|scope| {
            let workers: Vec<_> = self
                .entries
                .chunks(chunk)
                .enumerate()
                .map(|(part, entries)| {
                    scope.spawn(move || {
                        let mut found = Vec::new();
                        let mut paths = LowerPaths::default();
                        for (offset, entry) in entries.iter().enumerate() {
                            if offset % 65_536 == 0 && cancel.load(Ordering::Relaxed) {
                                return found;
                            }
                            let index = (part * chunk + offset) as u32;
                            if let Some(rank) = query.rank(self, index, entry, fuzzy, &mut paths) {
                                found.push((rank, entry.name_len(), index));
                            }
                        }
                        found
                    })
                })
                .collect();
            workers.into_iter().flat_map(|worker| worker.join().unwrap_or_default()).collect()
        })
    }
}

/// The lowered paths a search worker asks for, built in one buffer.
///
/// A path term (`em:`, `pasta\`, `-node_modules\`) needs the whole path of
/// every entry whose name passed, and with no name typed beside it that is
/// every entry. Each used to climb its parents, join them and lower the
/// result: a climb and two allocations per entry, 2/3 of a path-only search
/// of 2.5 million names (docs/PERFORMANCE.md, passada 9). A walk adds a
/// folder's children together, so the entries a worker reads in a row share
/// a parent: its path is built once, and each child's is that, a `\` and the
/// child's lowered name.
///
/// Lowering the names one by one gives the text lowering the joined path
/// gave: the only rule of `to_lowercase` that looks at its neighbours (the
/// final sigma) does not look across a `\`, which is neither a letter nor
/// ignored. `the_search_finds_what_it_found_before_pass_9` holds it to that.
#[derive(Default)]
struct LowerPaths {
    parent: Option<u32>,
    // The parent's lowered path, and how many names it has.
    parent_path: String,
    parent_parts: usize,
    path: String,
    climb: Vec<u32>,
    // Parents' paths built, for the test that holds the reuse.
    built: usize,
}

impl LowerPaths {
    fn of(&mut self, segment: &Segment, position: u32) -> &str {
        self.path.clear();
        let entry = match segment.entries.get(position as usize) {
            Some(entry) if segment.paths.get(position as usize).is_none() => entry,
            // The watcher's table keeps whole paths.
            _ => {
                self.path.push_str(&segment.path(position).to_lowercase());
                return &self.path;
            }
        };
        if self.parent != Some(entry.parent) {
            self.parent = Some(entry.parent);
            self.built += 1;
            self.climb.clear();
            let mut current = entry.parent;
            // As in `Segment::path`: a broken table cannot loop forever.
            while current != NO_PARENT && self.climb.len() < segment.entries.len() {
                let Some(above) = segment.entries.get(current as usize) else {
                    break;
                };
                self.climb.push(current);
                current = above.parent;
            }
            self.parent_path.clear();
            for (at, &index) in self.climb.iter().rev().enumerate() {
                if at > 0 {
                    self.parent_path.push('\\');
                }
                if let Some(above) = segment.entries.get(index as usize) {
                    self.parent_path.push_str(segment.lower(above));
                }
            }
            self.parent_parts = self.climb.len();
        }
        if self.parent_parts == 0 {
            // A drive alone is "c:\", not "c:".
            self.path.push_str(segment.lower(entry));
            self.path.push('\\');
        } else {
            self.path.push_str(&self.parent_path);
            self.path.push('\\');
            self.path.push_str(segment.lower(entry));
        }
        &self.path
    }
}

/// What was typed: terms that must all match, terms that must not, and the
/// filters (`ext:`, `tipo:`, `tamanho:`, `data:`, `em:`, `pasta:`) that
/// narrow by what the table knows of each entry. The grammar follows
/// Kensaku's (MIT, github.com/yjid/kensaku): plain typing always works, a
/// key it does not know is searched as text, and a key still being typed
/// (`tamanho:`) is left out instead of finding nothing.
struct Query {
    terms: Vec<Term>,
    excluded: Vec<Term>,
    exts: Vec<String>,
    excluded_exts: Vec<String>,
    /// Folders only (`true`) or files only.
    kind: Option<bool>,
    /// Inclusive byte range.
    size: Option<(u64, u64)>,
    /// Inclusive range of last writes, seconds since 1970.
    modified: Option<(u32, u32)>,
    /// Lowered folder paths, each ending in `\`, a hit must be under.
    scopes: Vec<String>,
    // The name terms joined, to rank exact and prefix name matches.
    whole: String,
    // The first name term, to rank a match at the start of a word.
    first: Option<String>,
    // The letters every name term needs (`letter_mask`).
    mask: u32,
    needs_path: bool,
    now: u32,
    // The one plain name term a search with too few hits tries again with,
    // its letters in order but not side by side ("bnkwav" finds bonk.wav).
    fuzzy: Option<String>,
    /// The filters recognised, as typed, for the bar to show.
    filters: Vec<String>,
}

#[derive(Debug)]
enum Term {
    /// Part of the name.
    Name(String),
    /// Part of the full path (the term had a `\` or `/`).
    Path(String),
    /// A wildcard pattern over the whole name (`*.wav`).
    Pattern(Vec<char>),
}

struct Token {
    text: String,
    negated: bool,
    // Opened with a quote: a phrase, never a `key:value`.
    literal: bool,
}

// Splits on spaces outside quotes; a leading `-` negates.
fn tokenize(text: &str) -> Vec<Token> {
    let mut tokens = Vec::new();
    let mut current: Option<Token> = None;
    let mut quoted = false;
    for character in text.chars() {
        if character.is_whitespace() && !quoted {
            if let Some(token) = current.take().filter(|token| !token.text.is_empty()) {
                tokens.push(token);
            }
            continue;
        }
        let token = current.get_or_insert_with(|| Token { text: String::new(), negated: false, literal: false });
        match character {
            '"' => {
                if token.text.is_empty() {
                    token.literal = true;
                }
                quoted = !quoted;
            }
            '-' if token.text.is_empty() && !token.negated && !token.literal => token.negated = true,
            other => token.text.push(other),
        }
    }
    tokens.extend(current.filter(|token| !token.text.is_empty()));
    tokens
}

enum Filter {
    Exts(Vec<String>),
    Kind(bool),
    Size(u64, u64),
    Modified(u32, u32),
    Scope(String),
    // `em:sfx`: under a folder whose name starts so, anywhere.
    Folder(String),
}

enum Parsed {
    Filter(Filter),
    // A known key whose value is missing or not understood yet.
    Incomplete,
    Unknown,
}

const KB: u64 = 1024;
const MB: u64 = 1024 * KB;
const GB: u64 = 1024 * MB;
const DAY: i64 = 86_400;

pub(super) const IMAGES: &[&str] = &[
    "jpg", "jpeg", "png", "gif", "webp", "bmp", "tif", "tiff", "heic", "heif", "avif", "svg", "ico", "psd", "raw", "cr2",
    "cr3", "nef", "arw", "dng", "exr", "tga",
];
pub(super) const VIDEOS: &[&str] =
    &["mp4", "mov", "mkv", "avi", "webm", "wmv", "m4v", "flv", "mpg", "mpeg", "ts", "mts", "m2ts", "3gp", "mxf"];
pub(super) const SOUNDS: &[&str] = &["mp3", "wav", "flac", "aac", "ogg", "opus", "m4a", "wma", "aif", "aiff", "mid", "midi"];
pub(super) const DOCUMENTS: &[&str] =
    &["pdf", "doc", "docx", "xls", "xlsx", "ppt", "pptx", "odt", "ods", "odp", "rtf", "txt", "md", "csv", "epub"];
pub(super) const ARCHIVES: &[&str] = &["zip", "rar", "7z", "tar", "gz", "bz2", "xz", "zst", "iso", "cab", "zxp"];
const CODE: &[&str] = &[
    "rs", "js", "mjs", "ts", "tsx", "jsx", "py", "c", "h", "cpp", "hpp", "cs", "java", "go", "rb", "php", "html", "css",
    "json", "toml", "yaml", "yml", "xml", "sh", "ps1", "bat", "lua", "sql", "kt", "swift",
];
pub(super) const PROGRAMS: &[&str] = &["exe", "msi", "bat", "cmd", "lnk", "appx", "msix"];
// The projects of the programs this app's people edit with.
const PROJECTS: &[&str] =
    &["prproj", "aep", "aepx", "mogrt", "psd", "ai", "blend", "fbx", "c4d", "drp", "veg", "kdenlive", "fla", "indd"];

fn category(value: &str) -> Parsed {
    let exts = match value {
        "imagem" | "imagens" | "imagen" | "imagenes" | "imágenes" | "image" | "images" | "img" | "foto" | "fotos" | "photo" | "picture" => IMAGES,
        "video" | "vídeo" | "videos" | "vídeos" => VIDEOS,
        "audio" | "áudio" | "audios" | "áudios" | "som" | "sons" | "sonido" | "sonidos" | "sound" | "music" | "musica" | "música" => SOUNDS,
        "doc" | "docs" | "documento" | "documentos" | "document" | "documents" => DOCUMENTS,
        "compactado" | "compactados" | "comprimido" | "comprimidos" | "zip" | "archive" | "archives" => ARCHIVES,
        "codigo" | "código" | "code" => CODE,
        "programa" | "programas" | "app" | "apps" | "exe" | "program" => PROGRAMS,
        "projeto" | "projetos" | "proyecto" | "proyectos" | "project" | "projects" => PROJECTS,
        "pasta" | "pastas" | "carpeta" | "carpetas" | "folder" | "folders" | "dir" => return Parsed::Filter(Filter::Kind(true)),
        "arquivo" | "arquivos" | "archivo" | "archivos" | "file" | "files" => return Parsed::Filter(Filter::Kind(false)),
        _ => return Parsed::Incomplete,
    };
    Parsed::Filter(Filter::Exts(exts.iter().map(|ext| (*ext).to_string()).collect()))
}

fn parse_filter(key: &str, value: &str, cwd: &str, now: time::OffsetDateTime) -> Parsed {
    let parsed = match key {
        "ext" | "extensão" | "extensao" | "extensión" | "extension" => {
            let exts: Vec<String> = value
                .split([',', ';', '|'])
                .map(|ext| ext.trim().trim_start_matches('.').to_string())
                .filter(|ext| !ext.is_empty())
                .collect();
            (!exts.is_empty()).then_some(Filter::Exts(exts))
        }
        "tipo" | "type" | "is" => return category(value),
        "pasta" | "carpeta" | "folder" | "dir" if value.is_empty() => Some(Filter::Kind(true)),
        "arquivo" | "archivo" | "file" if value.is_empty() => Some(Filter::Kind(false)),
        "tamanho" | "tamaño" | "tamano" | "size" | "tam" => size_range(value).map(|(low, high)| Filter::Size(low, high)),
        "data" | "date" | "fecha" | "modificado" | "modified" | "dm" | "mod" => {
            date_range(value, now).map(|(from, to)| Filter::Modified(from, to))
        }
        "em" | "en" | "in" | "dentro" | "caminho" | "path" | "ruta" => scope(value, cwd),
        _ => return Parsed::Unknown,
    };
    parsed.map_or(Parsed::Incomplete, Parsed::Filter)
}

// `10mb`, `1,5gb`, `300k`: a number and a unit, 1024 a step.
fn bytes(text: &str) -> Option<u64> {
    let text = text.trim();
    let split = text.find(|character: char| !(character.is_ascii_digit() || character == '.' || character == ','))?;
    if split == 0 {
        return None;
    }
    let (number, unit) = text.split_at(split);
    let number: f64 = number.replace(',', ".").parse().ok()?;
    let unit = match unit.trim() {
        "b" => 1,
        "k" | "kb" => KB,
        "m" | "mb" => MB,
        "g" | "gb" => GB,
        "t" | "tb" => GB * 1024,
        _ => return None,
    };
    Some((number * unit as f64) as u64)
}

fn bytes_or_plain(text: &str) -> Option<u64> {
    text.trim().parse::<u64>().ok().or_else(|| bytes(text))
}

// `>10mb`, `<=1gb`, `10mb..1gb`, `vazio`, and Everything's size words; a
// size alone means at least that much.
fn size_range(value: &str) -> Option<(u64, u64)> {
    let named = match value {
        "vazio" | "vacio" | "vacío" | "empty" => Some((0, 0)),
        "minusculo" | "minúsculo" | "diminuto" | "tiny" => Some((0, 10 * KB)),
        "pequeno" | "pequeño" | "small" => Some((10 * KB, 100 * KB)),
        "medio" | "médio" | "mediano" | "medium" => Some((100 * KB, MB)),
        "grande" | "large" => Some((MB, 16 * MB)),
        "enorme" | "huge" => Some((16 * MB, 128 * MB)),
        "gigante" | "gigantic" => Some((128 * MB, u64::MAX)),
        _ => None,
    };
    if named.is_some() {
        return named;
    }
    if let Some((low, high)) = value.split_once("..") {
        return Some((bytes_or_plain(low)?, bytes_or_plain(high)?));
    }
    let (operator, amount) = split_operator(value);
    let amount = bytes_or_plain(amount)?;
    Some(match operator {
        ">" => (amount.saturating_add(1), u64::MAX),
        "<" => (0, amount.saturating_sub(1)),
        "<=" => (0, amount),
        "=" => (amount, amount),
        _ => (amount, u64::MAX),
    })
}

fn split_operator(value: &str) -> (&str, &str) {
    for operator in [">=", "<=", ">", "<", "="] {
        if let Some(rest) = value.strip_prefix(operator) {
            return (operator, rest);
        }
    }
    ("", value)
}

fn clamp_seconds(seconds: i64) -> u32 {
    seconds.clamp(0, i64::from(u32::MAX)) as u32
}

// `hoje`, `ontem`, `semana`, `<7d` (in the last 7 days), `>2a` (older than
// two years), `2026`, `2026-10`, `05/10/2026`, `>=2026-01-01`, and
// `2026-01..2026-03`. Days start at local midnight.
fn date_range(value: &str, now: time::OffsetDateTime) -> Option<(u32, u32)> {
    let now_seconds = now.unix_timestamp();
    let midnight = now.replace_time(time::Time::MIDNIGHT).unix_timestamp();
    let named = match value {
        "hoje" | "hoy" | "today" => Some((midnight, i64::MAX)),
        "ontem" | "ayer" | "yesterday" => Some((midnight - DAY, midnight - 1)),
        "semana" | "week" => Some((now_seconds - 7 * DAY, i64::MAX)),
        "mes" | "mês" | "month" => Some((now_seconds - 30 * DAY, i64::MAX)),
        "ano" | "año" | "year" => Some((now_seconds - 365 * DAY, i64::MAX)),
        _ => None,
    };
    if let Some((from, to)) = named {
        return Some((clamp_seconds(from), clamp_seconds(to)));
    }
    if let Some((from, to)) = value.split_once("..") {
        let (start, _) = period(from, now.offset())?;
        let (_, end) = period(to, now.offset())?;
        return Some((clamp_seconds(start), clamp_seconds(end)));
    }
    let (operator, rest) = split_operator(value);
    if let Some(span) = span_seconds(rest) {
        let edge = now_seconds - span;
        return Some(match operator {
            ">" | ">=" => (0, clamp_seconds(edge)),
            _ => (clamp_seconds(edge), u32::MAX),
        });
    }
    let (start, end) = period(rest, now.offset())?;
    let (from, to) = match operator {
        "<" => (0, start - 1),
        "<=" => (0, end),
        ">" => (end + 1, i64::MAX),
        ">=" => (start, i64::MAX),
        _ => (start, end),
    };
    Some((clamp_seconds(from), clamp_seconds(to)))
}

// `7d`, `2sem`, `3m`, `1a`: how far back, in seconds.
fn span_seconds(text: &str) -> Option<i64> {
    let split = text.find(|character: char| !character.is_ascii_digit())?;
    if split == 0 {
        return None;
    }
    let (number, unit) = text.split_at(split);
    let number: i64 = number.parse().ok()?;
    let unit = match unit {
        "h" => 3_600,
        "d" => DAY,
        "s" | "sem" | "w" => 7 * DAY,
        "m" | "mes" | "mês" | "meses" | "mo" => 30 * DAY,
        "a" | "ano" | "anos" | "año" | "años" | "y" => 365 * DAY,
        _ => return None,
    };
    number.checked_mul(unit)
}

// The first and last second of a year, a month or a day.
fn period(text: &str, offset: time::UtcOffset) -> Option<(i64, i64)> {
    let numbers: Vec<&str> = text.split(['-', '/', '.']).collect();
    let parse = |text: &str| text.parse::<i32>().ok();
    // Day first when written with slashes, as people here write dates.
    let (year, month, day) = match numbers.as_slice() {
        [year] if year.len() == 4 => (parse(year)?, None, None),
        [year, month] if year.len() == 4 => (parse(year)?, Some(parse(month)?), None),
        [month, year] if year.len() == 4 => (parse(year)?, Some(parse(month)?), None),
        [year, month, day] if year.len() == 4 => (parse(year)?, Some(parse(month)?), Some(parse(day)?)),
        [day, month, year] if year.len() == 4 => (parse(year)?, Some(parse(month)?), Some(parse(day)?)),
        _ => return None,
    };
    let start_of = |year: i32, month: i32, day: i32| -> Option<i64> {
        let month = time::Month::try_from(u8::try_from(month).ok()?).ok()?;
        let date = time::Date::from_calendar_date(year, month, u8::try_from(day).ok()?).ok()?;
        Some(date.with_time(time::Time::MIDNIGHT).assume_offset(offset).unix_timestamp())
    };
    let (start, next) = match (month, day) {
        (None, _) => (start_of(year, 1, 1)?, start_of(year + 1, 1, 1)?),
        (Some(month), None) => {
            let next = if month == 12 { start_of(year + 1, 1, 1)? } else { start_of(year, month + 1, 1)? };
            (start_of(year, month, 1)?, next)
        }
        (Some(month), Some(day)) => {
            let start = start_of(year, month, day)?;
            (start, start + DAY)
        }
    };
    Some((start, next - 1))
}

// `em:C:\Projetos` is everything under that folder; `em:.` the folder on
// screen; `em:sfx` any folder whose name starts so.
fn scope(value: &str, cwd: &str) -> Option<Filter> {
    let value = value.trim().replace('/', "\\");
    if value.is_empty() {
        return None;
    }
    let absolute = if value == "." || value == "aqui" || value == "aquí" || value == "here" {
        Some(cwd.to_lowercase())
    } else if value.as_bytes().get(1) == Some(&b':') || value.starts_with("\\\\") {
        Some(value.clone())
    } else {
        None
    };
    Some(match absolute {
        Some(mut folder) => {
            if !folder.ends_with('\\') {
                folder.push('\\');
            }
            Filter::Scope(folder)
        }
        None => Filter::Folder(format!("\\{}", value.trim_matches('\\'))),
    })
}

/// Which letters a lowered name holds, one bit each (digits and the rest
/// share the high bits). A name lacking a letter of the query cannot match,
/// and one AND says so before the name's text is read: Kensaku's
/// "char bloom", which turns most of a scan into reading 8 bytes an entry.
fn letter_mask(lower: &str) -> u32 {
    // 26 bits for the letters; the digits and everything else share the
    // last 6 (until 14/11/2026 a 64-bit mask gave each digit its own). A
    // shared bit only lets a few more names through to the real test, and
    // never keeps a match out: a character in the name always sets its bit.
    lower.chars().fold(0u32, |mask, character| {
        let bit = match character {
            'a'..='z' => character as u32 - 'a' as u32,
            '0'..='9' => 26 + (character as u32 - '0' as u32) % 3,
            other => 29 + other as u32 % 3,
        };
        mask | 1 << bit
    })
}

// `term`'s letters appear in `name` in order, within twice its length:
// a typo or a dropped letter, not four letters strewn over a long name
// (unbounded, "bonk" brought in 900 sounds of the whole computer).
// It runs on every name the near-miss pass looks at, so it walks the two
// texts in place: copying both into `Vec<char>` was two allocations per name
// (docs/PERFORMANCE.md, passada 9).
fn subsequence(term: &str, name: &str) -> bool {
    let mut wanted = term.chars();
    let Some(first) = wanted.next() else {
        return false;
    };
    let reach = term.chars().count() * 2;
    let mut letters = name.chars();
    // Each `first` in the name is a start; `letters` is left just past it.
    while letters.any(|letter| letter == first) {
        let mut rest = wanted.clone().peekable();
        for (offset, letter) in letters.clone().enumerate() {
            if rest.peek().is_none() || offset + 1 >= reach {
                break;
            }
            if rest.peek() == Some(&letter) {
                rest.next();
            }
        }
        if rest.peek().is_none() {
            return true;
        }
    }
    false
}

// `term` begins a word of `name`: at its start or after a separator.
fn starts_a_word(name: &str, term: &str) -> bool {
    name.match_indices(term).any(|(at, _)| {
        at == 0 || name.get(..at).and_then(|before| before.chars().next_back()).is_some_and(|before| !before.is_alphanumeric())
    })
}

// 0 for what changed this week, 1 this season, 2 earlier, 3 unknown: among
// hits matched as well, the recent first, as Kensaku weighs recency.
fn recency(modified: u32, now: u32) -> u32 {
    if modified == 0 {
        return 3;
    }
    let age = i64::from(now) - i64::from(modified);
    if age < 7 * DAY {
        0
    } else if age < 90 * DAY {
        1
    } else {
        2
    }
}

fn local_now() -> time::OffsetDateTime {
    let offset = time::UtcOffset::current_local_offset().unwrap_or(time::UtcOffset::UTC);
    time::OffsetDateTime::now_utc().to_offset(offset)
}

impl Query {
    fn parse(text: &str, cwd: &str) -> Option<Query> {
        Self::parse_at(text, cwd, local_now())
    }

    fn parse_at(text: &str, cwd: &str, now: time::OffsetDateTime) -> Option<Query> {
        let mut query = Query {
            terms: Vec::new(),
            excluded: Vec::new(),
            exts: Vec::new(),
            excluded_exts: Vec::new(),
            kind: None,
            size: None,
            modified: None,
            scopes: Vec::new(),
            whole: String::new(),
            first: None,
            mask: 0,
            needs_path: false,
            now: clamp_seconds(now.unix_timestamp()),
            fuzzy: None,
            filters: Vec::new(),
        };
        let mut any = false;
        for token in tokenize(text) {
            let lower = token.text.to_lowercase();
            if !token.literal
                && let Some((key, value)) = lower.split_once(':')
            {
                match parse_filter(key, value, cwd, now) {
                    Parsed::Filter(filter) => {
                        any = true;
                        query.filters.push(format!("{}{}", if token.negated { "-" } else { "" }, token.text));
                        match (filter, token.negated) {
                            (Filter::Exts(exts), false) => query.exts.extend(exts),
                            (Filter::Exts(exts), true) => query.excluded_exts.extend(exts),
                            (Filter::Kind(dir), negated) => query.kind = Some(dir != negated),
                            (Filter::Size(low, high), _) => query.size = Some((low, high)),
                            (Filter::Modified(from, to), _) => query.modified = Some((from, to)),
                            (Filter::Scope(folder), false) => query.scopes.push(folder),
                            (Filter::Scope(folder) | Filter::Folder(folder), true) => {
                                query.excluded.push(Term::Path(folder));
                            }
                            (Filter::Folder(folder), false) => query.terms.push(Term::Path(folder)),
                        }
                        continue;
                    }
                    Parsed::Incomplete => continue,
                    Parsed::Unknown => {}
                }
            }
            any = true;
            let term = if !token.literal && (lower.contains('*') || lower.contains('?')) {
                Term::Pattern(lower.chars().collect())
            } else if !token.literal && (lower.contains('\\') || lower.contains('/')) {
                Term::Path(lower.replace('/', "\\"))
            } else {
                Term::Name(lower)
            };
            if token.negated {
                query.excluded.push(term);
            } else {
                query.terms.push(term);
            }
        }
        if !any {
            return None;
        }
        let names: Vec<&str> = query
            .terms
            .iter()
            .filter_map(|term| match term {
                Term::Name(part) => Some(part.as_str()),
                _ => None,
            })
            .collect();
        query.whole = names.join(" ");
        query.first = names.first().map(|first| (*first).to_string());
        query.mask = names.iter().fold(0, |mask, name| mask | letter_mask(name));
        query.fuzzy = match query.terms.as_slice() {
            [Term::Name(only)] if only.chars().count() >= 3 && !only.contains(' ') => Some(only.clone()),
            _ => None,
        };
        query.needs_path = !query.scopes.is_empty()
            || query.terms.iter().chain(&query.excluded).any(|term| matches!(term, Term::Path(_)));
        Some(query)
    }

    /// The sort key of `entry` if it matches: match class, then system
    /// folders after the person's own, then recency (see `recency`).
    /// `fuzzy` is the second pass, which takes only what the first refused.
    fn rank(&self, segment: &Segment, position: u32, entry: &Entry, fuzzy: bool, paths: &mut LowerPaths) -> Option<u32> {
        if entry.mask & self.mask != self.mask {
            return None;
        }
        let dir = entry.flags() & DIR != 0;
        if self.kind.is_some_and(|want| want != dir) {
            return None;
        }
        if let Some((low, high)) = self.size
            && (dir || entry.size() == UNKNOWN_SIZE || entry.size() < low || entry.size() > high)
        {
            return None;
        }
        if let Some((from, to)) = self.modified
            && (entry.modified == 0 || entry.modified < from || entry.modified > to)
        {
            return None;
        }
        let name = segment.lower(entry);
        if !self.exts.is_empty() || !self.excluded_exts.is_empty() {
            let ext = if dir { None } else { name.rsplit_once('.').map(|(_, ext)| ext) };
            if !self.exts.is_empty() && !ext.is_some_and(|ext| self.exts.iter().any(|want| want == ext)) {
                return None;
            }
            if ext.is_some_and(|ext| self.excluded_exts.iter().any(|unwanted| unwanted == ext)) {
                return None;
            }
        }
        // Name terms first: building a path walks the parents, so it is done
        // only for entries every name term already let through.
        let names_match = self.terms.iter().all(|term| match term {
            Term::Name(part) if fuzzy => !name.contains(part.as_str()) && subsequence(part, name),
            Term::Name(part) => name.contains(part.as_str()),
            Term::Pattern(pattern) => wildcard(pattern, name),
            Term::Path(_) => true,
        });
        if !names_match {
            return None;
        }
        let excluded_by_name = self.excluded.iter().any(|term| match term {
            Term::Name(part) => name.contains(part.as_str()),
            Term::Pattern(pattern) => wildcard(pattern, name),
            Term::Path(_) => false,
        });
        if excluded_by_name {
            return None;
        }
        if self.needs_path {
            let path = paths.of(segment, position);
            if !self.scopes.is_empty() && !self.scopes.iter().any(|scope| path.starts_with(scope.as_str())) {
                return None;
            }
            let paths_match = self.terms.iter().all(|term| match term {
                Term::Path(part) => path.contains(part.as_str()),
                _ => true,
            });
            let excluded_by_path = self.excluded.iter().any(|term| match term {
                Term::Path(part) => path.contains(part.as_str()),
                _ => false,
            });
            if !paths_match || excluded_by_path {
                return None;
            }
        }
        let class = if fuzzy {
            5
        } else if self.whole.is_empty() || name == self.whole {
            0
        } else if name.starts_with(&self.whole) {
            1
        } else if self.first.as_deref().is_some_and(|first| starts_a_word(name, first)) {
            2
        } else {
            3
        };
        let noise = u32::from(entry.flags() & NOISE != 0);
        Some(class << 8 | noise << 4 | recency(entry.modified, self.now))
    }
}

/// The part of `query` a hit's name is highlighted by: its longest name
/// term, without the filters, which are no part of any name.
pub(crate) fn highlight_term(query: &str) -> String {
    tokenize(query)
        .into_iter()
        .filter(|token| !token.negated && (token.literal || !token.text.contains(':')))
        .flat_map(|token| token.text.split(['*', '?', '\\', '/']).map(str::to_string).collect::<Vec<_>>())
        .max_by_key(String::len)
        .unwrap_or_default()
}

// `*` any run, `?` one character, over the whole name.
fn wildcard(pattern: &[char], name: &str) -> bool {
    let name: Vec<char> = name.chars().collect();
    let (mut p, mut n) = (0usize, 0usize);
    let mut star: Option<(usize, usize)> = None;
    while n < name.len() {
        match pattern.get(p) {
            Some('*') => {
                star = Some((p, n));
                p += 1;
            }
            Some(&c) if c == '?' || name.get(n) == Some(&c) => {
                p += 1;
                n += 1;
            }
            _ => match star {
                Some((star_p, star_n)) => {
                    p = star_p + 1;
                    n = star_n + 1;
                    star = Some((star_p, star_n + 1));
                }
                None => return false,
            },
        }
    }
    pattern.get(p..).is_some_and(|rest| rest.iter().all(|&c| c == '*'))
}

// ---------------------------------------------------------------------------
// Walking the drives

impl Segment {
    fn empty() -> Self {
        Self { names: String::new(), lower: String::new(), entries: Vec::new(), paths: Vec::new(), complete: false }
    }

    // Gives back what the table grew past its contents. Filled one name at
    // a time, each of its three buffers doubles as it goes and ends up to
    // twice what it holds: on a C: of 3.3 million names, 464 MB reserved
    // for 349 MB of table (measured in the running app, 09/11/2026).
    // A table read from a file of before `SAME`: the lowered names equal to
    // their names are dropped and read from `names` from here on.
    fn share_lower(&mut self) {
        let mut kept = String::new();
        for entry in &mut self.entries {
            if entry.flags() & SAME != 0 {
                continue;
            }
            let (name, lower) = (entry.name as usize, entry.lower as usize);
            let lowered = self.lower.get(lower..lower + entry.lower_len as usize).unwrap_or("");
            if self.names.get(name..name + entry.name_len() as usize) == Some(lowered) {
                entry.set_flag(SAME);
                entry.lower = entry.name;
            } else {
                entry.lower = kept.len() as u32;
                kept.push_str(lowered);
            }
        }
        kept.shrink_to_fit();
        self.lower = kept;
    }

    fn shrink(&mut self) {
        self.names.shrink_to_fit();
        self.lower.shrink_to_fit();
        self.entries.shrink_to_fit();
    }

    #[cfg(test)]
    fn push(&mut self, parent: u32, name: &str, dir: bool) -> u32 {
        self.add(parent, name, Found { dir, size: 0, modified: 0 })
    }

    fn add(&mut self, parent: u32, name: &str, found: Found) -> u32 {
        let lowered = name.to_lowercase();
        let mask = letter_mask(&lowered);
        self.add_lowered(parent, name, &lowered, mask, found)
    }

    // `add` with the lowering and the mask done beforehand: the walk does
    // them outside the lock its 32 readers share.
    fn add_lowered(&mut self, parent: u32, name: &str, lowered: &str, mask: u32, found: Found) -> u32 {
        // A name longer than this is not a real Windows name (255 UTF-16
        // units at most); clipping keeps the table's lengths in 16 bits.
        let name = clip(name, NAME_LEN_MAX);
        let lowered = clip(lowered, u16::MAX as usize);
        let parent_entry = self.entries.get(parent as usize).copied();
        let at_root = parent_entry.is_some_and(|entry| entry.parent == NO_PARENT);
        let noise = parent_entry.is_some_and(|entry| entry.flags() & NOISE != 0) || noisy(lowered, at_root);
        let same = name == lowered;
        let entry = Entry::new(
            if found.dir { 0 } else { found.size },
            mask,
            parent,
            self.names.len() as u32,
            if same { self.names.len() } else { self.lower.len() } as u32,
            found.modified,
            name.len(),
            lowered.len() as u16,
            if found.dir { DIR } else { 0 } | if noise { NOISE } else { 0 } | if same { SAME } else { 0 },
        );
        self.names.push_str(name);
        if !same {
            self.lower.push_str(lowered);
        }
        self.entries.push(entry);
        (self.entries.len() - 1) as u32
    }

    // An entry known by its whole path, in `Fresh`'s table.
    fn add_loose(&mut self, path: String, found: Found) {
        let name = path.rsplit(['\\', '/']).next().unwrap_or(&path).to_string();
        let index = self.add(NO_PARENT, &name, found);
        if path_is_noise(&path.to_lowercase())
            && let Some(entry) = self.entries.get_mut(index as usize)
        {
            entry.set_flag(NOISE);
        }
        self.paths.push(path);
    }
}

/// What a listing says of an entry.
#[derive(Clone, Copy)]
struct Found {
    dir: bool,
    size: u64,
    modified: u32,
}

impl Found {
    fn of(metadata: &std::fs::Metadata) -> Self {
        Self {
            dir: metadata.is_dir(),
            size: metadata.len(),
            modified: metadata
                .modified()
                .ok()
                .and_then(|time| time.duration_since(SystemTime::UNIX_EPOCH).ok())
                .map_or(0, |since| clamp_seconds(since.as_secs() as i64)),
        }
    }
}

fn noisy(lowered: &str, at_root: bool) -> bool {
    matches!(lowered, "appdata" | "node_modules" | ".git" | "$recycle.bin")
        || (at_root && (matches!(lowered, "windows" | "programdata") || lowered.starts_with("program files")))
}

fn path_is_noise(lowered: &str) -> bool {
    let mut parts = lowered.split('\\');
    parts.next();
    parts.enumerate().any(|(depth, part)| noisy(part, depth == 0))
}

fn clip(text: &str, max: usize) -> &str {
    if text.len() <= max {
        return text;
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

struct Walk {
    // Folders waiting to be read, and how many workers are reading one.
    queue: Mutex<(Vec<(PathBuf, u32)>, usize)>,
    wake: Condvar,
    out: Arc<Mutex<Segment>>,
    progress: Arc<AtomicUsize>,
    list: fn(&Path, &mut Vec<Listed>),
}

/// Walks every fixed drive, one after the other: each drive's table, while
/// it fills, goes to `walking`, and each finished drive's segment (with those
/// before it) to `finished`. `progress` counts names found so far.
fn build(
    previous: Option<Arc<Index>>,
    progress: Arc<AtomicUsize>,
    mut walking: impl FnMut(Arc<Mutex<Segment>>),
    mut finished: impl FnMut(Vec<Arc<Segment>>),
) -> Index {
    let started = Instant::now();
    // The previous drives one by one, not the previous index whole: each
    // goes as soon as its drive is done. Holding the whole index until the
    // last drive was walked kept a drive read from the MFT in seconds twice
    // over for the minutes another drive's walk took (pass 32).
    let previous_built = previous.as_ref().map(|previous| previous.built);
    let mut previous: Vec<Arc<Segment>> = previous.map(|previous| previous.segments.clone()).unwrap_or_default();
    let mut segments: Vec<Arc<Segment>> = Vec::new();
    let path = index_file();
    let from_mft = mft::snapshot(&progress);
    for drive in platform::fixed_drives() {
        let root = drive.trim_end_matches('\\').to_string();
        if let Some(segment) = from_mft.iter().find(|segment| segment.root().eq_ignore_ascii_case(&root)) {
            segments.push(segment.clone());
            let mut kept = segments.clone();
            kept.extend(previous.iter().filter(|old| !segments.iter().any(|new| new.root() == old.root())).cloned());
            let all: Vec<&Segment> = kept.iter().map(|segment| &**segment).collect();
            let built = previous_built.unwrap_or(SystemTime::UNIX_EPOCH);
            if let Err(error) = save_segments(built, &all, &path) {
                tracing::warn!("could not save the everything index so far: {error}");
            }
            previous.retain(|old| !old.root().eq_ignore_ascii_case(&root));
            finished(segments.clone());
            continue;
        }
        let table = Arc::new(Mutex::new(Segment::empty()));
        walking(table.clone());
        // What the saved file keeps besides the drive being walked: the
        // drives done in this walk and, for the rest, the previous ones.
        let others = |segments: &[Arc<Segment>]| -> Vec<Arc<Segment>> {
            let mut kept = segments.to_vec();
            kept.extend(
                previous
                    .iter()
                    .filter(|old| old.root() != root && !segments.iter().any(|new| new.root() == old.root()))
                    .cloned(),
            );
            kept
        };
        // A drive with no whole table yet has its walk saved as it goes:
        // the first walk of a system drive takes minutes, and an app closed
        // in the middle (an update, a restart) started it over from nothing.
        let first_walk = !previous.iter().any(|old| old.root() == root && old.complete);
        let kept = others(&segments);
        let mut checkpoint = |table: &Segment| {
            if !first_walk {
                return;
            }
            let mut all: Vec<&Segment> = kept.iter().map(|segment| &**segment).collect();
            all.push(table);
            if let Err(error) = save_segments(SystemTime::UNIX_EPOCH, &all, &path) {
                tracing::warn!("could not save the everything index so far: {error}");
            }
        };
        let segment = Arc::new(walk_drive(&drive, table, progress.clone(), WALKERS, platform::list, &mut checkpoint));
        tracing::info!(
            drive = %drive,
            entries = segment.entries.len(),
            elapsed_ms = started.elapsed().as_millis() as u64,
            "everything drive indexed"
        );
        segments.push(segment);
        // Each finished drive is saved with the rest as they were, so a
        // drive done is never walked from nothing again.
        let kept = others(&segments);
        let all: Vec<&Segment> = kept.iter().map(|segment| &**segment).collect();
        let built = previous_built.unwrap_or(SystemTime::UNIX_EPOCH);
        if let Err(error) = save_segments(built, &all, &path) {
            tracing::warn!("could not save the everything index so far: {error}");
        }
        previous.retain(|old| !old.root().eq_ignore_ascii_case(&root));
        finished(segments.clone());
    }
    Index { segments, built: SystemTime::now() }
}

/// The indexer service (`prime_files_indexer`): asking it for the names, and
/// installing or removing it from the settings page.
pub(crate) mod mft {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Instant;

    use gpui::{App, AppContext as _};
    use prime_files_core::telemetry::LogErr as _;

    use super::{Everything, Found, Segment};

    /// What the settings page shows.
    #[derive(Clone, Copy, PartialEq, Eq)]
    pub(crate) enum State {
        Off,
        /// Installed and not running.
        Stopped,
        On,
    }

    /// The service's state, as the Service Control Manager says.
    pub(crate) fn state() -> State {
        #[cfg(windows)]
        {
            match prime_files_indexer::client::status() {
                prime_files_indexer::client::Status::Running => State::On,
                prime_files_indexer::client::Status::Stopped => State::Stopped,
                prime_files_indexer::client::Status::NotInstalled => State::Off,
            }
        }
        #[cfg(not(windows))]
        State::Off
    }

    pub(crate) fn running() -> bool {
        state() == State::On
    }

    // Builds each volume's table as the service streams it.
    #[cfg(windows)]
    struct Builder<'a> {
        done: Vec<Arc<Segment>>,
        current: Option<Segment>,
        progress: &'a AtomicUsize,
        count: usize,
    }

    #[cfg(windows)]
    impl Builder<'_> {
        fn close(&mut self) {
            if let Some(mut segment) = self.current.take() {
                segment.complete = true;
                segment.shrink();
                self.done.push(Arc::new(segment));
            }
        }
    }

    #[cfg(windows)]
    impl prime_files_indexer::protocol::Sink for Builder<'_> {
        fn volume(&mut self, _root: &str) {
            self.close();
            self.current = Some(Segment::empty());
        }

        fn entry(&mut self, parent: u32, name: &str, dir: bool, size: u64, modified: u32) {
            if let Some(segment) = self.current.as_mut() {
                segment.add(parent, name, Found { dir, size, modified });
            }
            self.count += 1;
            if self.count % 4096 == 0 {
                self.progress.fetch_add(4096, Ordering::Relaxed);
            }
        }
    }

    /// Every NTFS drive's table from the service, or none when it is not
    /// installed or cannot answer (the drives are walked then).
    pub(super) fn snapshot(progress: &AtomicUsize) -> Vec<Arc<Segment>> {
        #[cfg(windows)]
        {
            if !running() {
                return Vec::new();
            }
            let started = Instant::now();
            let mut builder = Builder { done: Vec::new(), current: None, progress, count: 0 };
            match prime_files_indexer::client::snapshot(&mut builder) {
                Ok(()) => {
                    builder.close();
                    tracing::info!(
                        drives = builder.done.len(),
                        names = builder.count,
                        elapsed_ms = started.elapsed().as_millis() as u64,
                        "everything index read from the MFT"
                    );
                    builder.done
                }
                Err(error) => {
                    tracing::warn!("the indexer service did not answer; walking the drives: {error}");
                    Vec::new()
                }
            }
        }
        #[cfg(not(windows))]
        {
            let _unused = (progress, Instant::now());
            Vec::new()
        }
    }

    /// Installs (`true`) or removes the service: Windows asks the person
    /// first. The global's `mft_busy` holds the page's buttons meanwhile, and
    /// `mft_error` says what went wrong.
    pub(crate) fn set(enable: bool, cx: &mut App) {
        let state = cx.default_global::<Everything>();
        if state.mft_busy {
            return;
        }
        state.mft_busy = true;
        state.mft_error = None;
        let work = cx.background_spawn(async move { change(enable) });
        cx.spawn(async move |cx| {
            let outcome = work.await;
            cx.update(|cx| {
                let state = cx.global_mut::<Everything>();
                state.mft_busy = false;
                state.mft_error = outcome.err();
                state.generation += 1;
                // The settings page reads the state as it draws.
                cx.refresh_windows();
                // On: read the tables now instead of at the next refresh.
                if enable && running() {
                    super::rebuild(cx);
                }
            })
            .log_err();
        })
        .detach();
    }

    #[cfg(windows)]
    fn change(enable: bool) -> Result<(), String> {
        use prime_files_indexer::client;
        let report = std::env::temp_dir().join(format!("prime-files-indexer-{}.txt", std::process::id()));
        if let Err(error) = std::fs::remove_file(&report)
            && error.kind() != std::io::ErrorKind::NotFound
        {
            return Err(error.to_string());
        }
        let arguments = if enable {
            format!("--install --allow {}", client::current_user_sid().map_err(|error| error.to_string())?)
        } else {
            "--uninstall".to_string()
        };
        let outcome = client::run_elevated(&arguments, &report).map_err(|error| error.to_string())?;
        match outcome {
            // Declined at the prompt: nothing changed, nothing to report.
            None => Ok(()),
            Some((0, _)) => Ok(()),
            Some((code, message)) if message.is_empty() => Err(format!("code {code}")),
            Some((_, message)) => Err(message),
        }
    }

    #[cfg(not(windows))]
    fn change(_enable: bool) -> Result<(), String> {
        Err("Windows only".to_string())
    }
}

/// Folders read at once. The walk waits on the disk, not the processor —
/// a cold walk of this machine's C: used a third of one core — so more
/// readers than cores keep more requests in the drive's queue.
const WALKERS: usize = 32;
/// How often a first walk is saved as it goes.
const CHECKPOINT: Duration = Duration::from_secs(30);

/// One name a folder listing gave.
pub(crate) struct Listed {
    name: String,
    found: Found,
    // A link or junction: named, not followed.
    link: bool,
    // Online-only (OneDrive and the like): reading it would download it.
    cloud: bool,
}

fn walk_drive(
    drive: &str,
    table: Arc<Mutex<Segment>>,
    progress: Arc<AtomicUsize>,
    workers: usize,
    list: fn(&Path, &mut Vec<Listed>),
    checkpoint: &mut dyn FnMut(&Segment),
) -> Segment {
    let root = lock(&table).add(NO_PARENT, drive.trim_end_matches('\\'), Found { dir: true, size: 0, modified: 0 });
    let walk = Arc::new(Walk {
        queue: Mutex::new((vec![(PathBuf::from(drive), root)], 0)),
        wake: Condvar::new(),
        out: table,
        progress,
        list,
    });
    let handles: Vec<_> = (0..workers)
        .filter_map(|_| {
            let walk = walk.clone();
            std::thread::Builder::new()
                .name("prime-files-everything-walk".into())
                // A listing buffer and a few paths; the default 1 MB stack
                // times 32 readers is memory for nothing.
                .stack_size(256 * 1024)
                .spawn(move || worker(&walk))
                .log_err()
        })
        .collect();
    let mut saved = Instant::now();
    while !handles.iter().all(std::thread::JoinHandle::is_finished) {
        std::thread::sleep(Duration::from_millis(100));
        if saved.elapsed() >= CHECKPOINT {
            // Under the lock: the readers wait the second it takes, and no
            // copy of a table of millions is made to spare them that.
            checkpoint(&lock(&walk.out));
            saved = Instant::now();
        }
    }
    for handle in handles {
        if handle.join().is_err() {
            tracing::error!("an index walker panicked");
        }
    }
    let mut segment = std::mem::replace(&mut *lock(&walk.out), Segment::empty());
    segment.complete = true;
    segment.shrink();
    segment
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn worker(walk: &Walk) {
    loop {
        let job = {
            let mut queue = lock(&walk.queue);
            loop {
                if let Some(job) = queue.0.pop() {
                    queue.1 += 1;
                    break Some(job);
                }
                if queue.1 == 0 {
                    break None;
                }
                queue = walk.wake.wait(queue).unwrap_or_else(std::sync::PoisonError::into_inner);
            }
        };
        let Some((folder, id)) = job else {
            walk.wake.notify_all();
            return;
        };
        // Read outside every lock: this is the slow part.
        let mut listed = Vec::new();
        (walk.list)(&folder, &mut listed);
        let lowered: Vec<(String, u32)> = listed
            .iter()
            .map(|entry| {
                let lower = entry.name.to_lowercase();
                let mask = letter_mask(&lower);
                (lower, mask)
            })
            .collect();
        let mut children = Vec::new();
        {
            let mut out = lock(&walk.out);
            for (entry, (lower, mask)) in listed.iter().zip(&lowered) {
                let child = out.add_lowered(id, &entry.name, lower, *mask, entry.found);
                // Links and junctions are named but not followed: one that
                // points at a parent would walk forever, and the rest point
                // at folders the walk reaches anyway. A cloud folder not yet
                // on the disk (OneDrive's "online only") is named but not
                // read either: listing it makes the sync app fetch it from
                // the network, which held a walk to a few hundred names a
                // second.
                if entry.found.dir && !entry.link && !entry.cloud && !skipped(&entry.name) {
                    children.push((folder.join(&entry.name), child));
                }
            }
        }
        walk.progress.fetch_add(listed.len(), Ordering::Relaxed);
        // The queue is taken from its end, and the drive's root lists
        // Windows after Users: without this the first minutes went to
        // C:\Windows, and a search during the first walk found nothing of
        // the person's own files until it was done.
        if id == 0 {
            children.sort_by_key(|(path, _)| walk_priority(path));
        }
        let mut queue = lock(&walk.queue);
        queue.0.extend(children);
        queue.1 -= 1;
        drop(queue);
        walk.wake.notify_all();
    }
}

// Higher is walked sooner: people look for their own files first, and the
// system's folders are the largest and least searched.
fn walk_priority(path: &Path) -> u8 {
    let name = path.file_name().map(|name| name.to_string_lossy().to_lowercase()).unwrap_or_default();
    match name.as_str() {
        "users" => 3,
        "windows" | "programdata" | "$recycle.bin" | "system volume information" => 0,
        name if name.starts_with("program files") => 1,
        _ => 2,
    }
}

fn in_the_cloud(attributes: u32) -> bool {
    const FILE_ATTRIBUTE_OFFLINE: u32 = 0x1000;
    const FILE_ATTRIBUTE_RECALL_ON_OPEN: u32 = 0x40000;
    const FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS: u32 = 0x400000;
    attributes & (FILE_ATTRIBUTE_OFFLINE | FILE_ATTRIBUTE_RECALL_ON_OPEN | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS) != 0
}

/// A folder listed by the standard library: what the walk did before
/// `platform::list`, kept for the other systems and to measure against.
#[cfg_attr(windows, allow(dead_code))]
fn list_std(folder: &Path, out: &mut Vec<Listed>) {
    let Ok(read) = std::fs::read_dir(folder) else {
        return;
    };
    for entry in read.filter_map(Result::ok) {
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        let metadata = entry.metadata().ok();
        #[cfg(windows)]
        let attributes = metadata.as_ref().map_or(0, std::os::windows::fs::MetadataExt::file_attributes);
        #[cfg(not(windows))]
        let attributes = 0;
        out.push(Listed {
            name: entry.file_name().to_string_lossy().into_owned(),
            found: Found {
                dir: kind.is_dir(),
                ..metadata.as_ref().map_or(Found { dir: false, size: UNKNOWN_SIZE, modified: 0 }, Found::of)
            },
            link: kind.is_symlink(),
            cloud: in_the_cloud(attributes),
        });
    }
}

// Folders whose contents nobody searches for and that only answer "access
// denied" or hold copies of what is elsewhere.
fn skipped(name: &str) -> bool {
    name.eq_ignore_ascii_case("$Recycle.Bin")
        || name.eq_ignore_ascii_case("System Volume Information")
        || name.eq_ignore_ascii_case("$WinREAgent")
}

// ---------------------------------------------------------------------------
// The saved table

fn index_file() -> PathBuf {
    prime_files_core::config::paths::cache_dir().join("everything.idx")
}

fn save(index: &Index, path: &Path) -> std::io::Result<()> {
    let segments: Vec<&Segment> = index.segments.iter().map(|segment| &**segment).collect();
    save_segments(index.built, &segments, path)
}

fn save_segments(built: SystemTime, segments: &[&Segment], path: &Path) -> std::io::Result<()> {
    use std::io::Write as _;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let temporary = path.with_extension("tmp");
    let mut file = std::io::BufWriter::new(std::fs::File::create(&temporary)?);
    let built = built.duration_since(SystemTime::UNIX_EPOCH).map_or(0, |since| since.as_secs());
    file.write_all(FILE_MAGIC)?;
    file.write_all(&built.to_le_bytes())?;
    file.write_all(&(segments.len() as u64).to_le_bytes())?;
    for segment in segments {
        file.write_all(&(segment.entries.len() as u64).to_le_bytes())?;
        file.write_all(&(segment.names.len() as u64).to_le_bytes())?;
        file.write_all(&(segment.lower.len() as u64).to_le_bytes())?;
        file.write_all(&u64::from(segment.complete).to_le_bytes())?;
        for entry in &segment.entries {
            file.write_all(&entry.parent.to_le_bytes())?;
            file.write_all(&entry.name.to_le_bytes())?;
            file.write_all(&entry.lower.to_le_bytes())?;
            file.write_all(&entry.name_len().to_le_bytes())?;
            file.write_all(&entry.lower_len.to_le_bytes())?;
            file.write_all(&entry.size().to_le_bytes())?;
            file.write_all(&entry.modified.to_le_bytes())?;
            // Only what a listing said: the noise flag and the mask are
            // worked out again on reading.
            file.write_all(&[entry.flags() & (DIR | SAME)])?;
        }
        file.write_all(segment.names.as_bytes())?;
        file.write_all(segment.lower.as_bytes())?;
    }
    file.into_inner().map_err(|error| error.into_error())?.sync_all()?;
    std::fs::rename(&temporary, path)
}

const ENTRY_BYTES_V2: usize = 17;
const ENTRY_BYTES: usize = 29;

fn number(bytes: &[u8], at: usize) -> Option<u64> {
    Some(u64::from_le_bytes(bytes.get(at..at.checked_add(8)?)?.try_into().ok()?))
}

// Read a piece at a time, each buffer straight into the table it becomes.
// The file used to be read whole and the names copied out of it: with the
// 354 MB table of this machine, 354 MB of file and 349 MB of table at once,
// in a process that holds 120 MB without the index.
fn load(path: &Path) -> Option<Index> {
    use std::io::Read as _;
    let file = std::fs::File::open(path).ok()?;
    let mut left = file.metadata().ok()?.len();
    let mut file = std::io::BufReader::with_capacity(1 << 20, file);
    let mut head = [0u8; 24];
    file.read_exact(&mut head).ok()?;
    left = left.checked_sub(24)?;
    let version = match &head[..8] {
        magic if magic == FILE_MAGIC => 4,
        magic if magic == FILE_MAGIC_V3 => 3,
        magic if magic == FILE_MAGIC_V2 => 2,
        _ => return None,
    };
    let built = SystemTime::UNIX_EPOCH + Duration::from_secs(number(&head, 8)?);
    let count = usize::try_from(number(&head, 16)?).ok()?;
    let mut segments = Vec::new();
    for _ in 0..count {
        segments.push(Arc::new(load_segment(&mut file, version, &mut left)?));
    }
    (left == 0).then_some(Index { segments, built })
}

// The next segment of `file`, of whose bytes `left` are still unread.
fn load_segment(file: &mut impl std::io::Read, version: u8, left: &mut u64) -> Option<Segment> {
    let current = version > 2;
    // Which flags the file's version kept.
    let saved = if version > 3 { DIR | SAME } else { DIR };
    let entry_bytes = if current { ENTRY_BYTES } else { ENTRY_BYTES_V2 };
    // A table from before 0.3.2 was only ever saved whole.
    let header = if current { 32 } else { 24 };
    let mut head = [0u8; 32];
    file.read_exact(&mut head[..header]).ok()?;
    let count = usize::try_from(number(&head, 0)?).ok()?;
    let names_len = usize::try_from(number(&head, 8)?).ok()?;
    let lower_len = usize::try_from(number(&head, 16)?).ok()?;
    let complete = if current { number(&head, 24)? != 0 } else { true };
    // What the header promises must be in the file before any of it is
    // reserved: a broken length would otherwise ask for memory by the
    // gigabyte.
    let body = count.checked_mul(entry_bytes)?.checked_add(names_len)?.checked_add(lower_len)?;
    *left = left.checked_sub(header as u64)?.checked_sub(u64::try_from(body).ok()?)?;
    let mut entries = Vec::with_capacity(count);
    let mut raw = [0u8; ENTRY_BYTES];
    let raw = &mut raw[..entry_bytes];
    for position in 0..count {
        file.read_exact(raw).ok()?;
        let word = |at: usize| u32::from_le_bytes([raw[at], raw[at + 1], raw[at + 2], raw[at + 3]]);
        let half = |at: usize| u16::from_le_bytes([raw[at], raw[at + 1]]);
        let (size, modified, flags) = if entry_bytes == ENTRY_BYTES {
            (u64::from_le_bytes(raw[16..24].try_into().ok()?), word(24), raw[28] & saved)
        } else {
            (UNKNOWN_SIZE, 0, if raw[16] != 0 { DIR } else { 0 })
        };
        // A name past what an entry holds is no real one: the table is
        // refused and walked again.
        if usize::from(half(12)) > NAME_LEN_MAX {
            return None;
        }
        let entry = Entry::new(
            if flags & DIR != 0 { 0 } else { size },
            0,
            word(0),
            word(4),
            word(8),
            modified,
            usize::from(half(12)),
            half(14),
            flags,
        );
        // Every slice the table hands out must land inside its strings, and
        // a parent comes before its children (the noise flag below is
        // passed down in one sweep).
        if entry.name as usize + entry.name_len() as usize > names_len
            || entry.lower as usize + entry.lower_len as usize > if flags & SAME != 0 { names_len } else { lower_len }
            || (entry.parent != NO_PARENT && entry.parent as usize >= position)
        {
            return None;
        }
        entries.push(entry);
    }
    let mut text = |length: usize| {
        let mut bytes = vec![0u8; length];
        file.read_exact(&mut bytes).ok()?;
        String::from_utf8(bytes).ok()
    };
    let names = text(names_len)?;
    let lower = text(lower_len)?;
    let mut segment = Segment { names, lower, entries, paths: Vec::new(), complete };
    // A slice cut inside a character would come back empty; one such entry
    // means the file is not what this version wrote.
    let consistent = segment.entries.iter().all(|entry| {
        let lowered = if entry.flags() & SAME != 0 { &segment.names } else { &segment.lower };
        segment.names.is_char_boundary(entry.name as usize) && lowered.is_char_boundary(entry.lower as usize)
    });
    if !consistent {
        return None;
    }
    if version < 4 {
        segment.share_lower();
    }
    for position in 0..segment.entries.len() {
        let entry = segment.entries[position];
        let parent = segment.entries.get(entry.parent as usize).copied();
        let lowered = segment.lower(&entry);
        let mask = letter_mask(lowered);
        let at_root = parent.is_some_and(|parent| parent.parent == NO_PARENT);
        let noise = parent.is_some_and(|parent| parent.flags() & NOISE != 0) || noisy(lowered, at_root);
        if let Some(entry) = segment.entries.get_mut(position) {
            entry.mask = mask;
            if noise {
                entry.set_flag(NOISE);
            }
        }
    }
    Some(segment)
}

// ---------------------------------------------------------------------------
// The app-wide state

/// The index every pane searches, and the walk refreshing it.
#[derive(Default)]
pub(crate) struct Everything {
    pub index: Option<Arc<Index>>,
    /// Names found so far by the walk in progress.
    pub building: Option<Arc<AtomicUsize>>,
    // The drive being walked, searchable while it fills.
    walking: Option<Arc<Mutex<Segment>>>,
    loading: bool,
    /// Bumped each time `index` is replaced, so panes rerun their search.
    pub generation: u64,
    // What the watcher saw created since the walks.
    fresh: Arc<Mutex<Fresh>>,
    /// The indexer service is being installed or removed.
    pub mft_busy: bool,
    /// Why the last install or removal failed.
    pub mft_error: Option<String>,
    _watcher: Option<drive_watch::DriveWatch>,
    _task: Option<Task<()>>,
    // Cloned into each pane in the mode and each open Ctrl+T box
    // (`InUse`): more than this one means somebody may search.
    users: Arc<()>,
    // The timer that lets the index go (`release_when_idle`) is running.
    releasing: bool,
}

impl Global for Everything {}

/// Held by whatever searches the index, for as long as it may: a pane in
/// the mode, an open Ctrl+T box. With none left the index is let go
/// ([`RELEASE_AFTER`]).
#[derive(Clone)]
pub(crate) struct InUse {
    _held: Arc<()>,
}

/// Says the index is wanted from now until the answer is dropped.
pub(crate) fn hold(cx: &mut App) -> InUse {
    InUse { _held: cx.default_global::<Everything>().users.clone() }
}

/// With nobody searching for this long, the table leaves memory; the next
/// search reads it back from the cache file. The app stays open all day
/// (it starts with Windows) and the table of this machine is 349 MB — over
/// 500 before `Segment::shrink` — against 120 MB for everything else: one
/// search in the morning used to hold that until the app closed.
const RELEASE_AFTER: Duration = Duration::from_secs(5 * 60);
const RELEASE_CHECK: Duration = Duration::from_secs(30);

// Whether the index may leave memory now: nobody holds it, no walk is
// writing it, and it has been so for `idle`.
fn may_release(holders: usize, busy: bool, idle: Duration) -> bool {
    holders == 0 && !busy && idle >= RELEASE_AFTER
}

// Started with the first use of the index, ends when it lets the index go
// (or finds none); the next `ensure` starts it again.
fn release_when_idle(cx: &mut App) {
    let state = cx.default_global::<Everything>();
    if state.releasing {
        return;
    }
    state.releasing = true;
    cx.spawn(async move |cx| {
        let mut idle_since: Option<Instant> = None;
        loop {
            cx.background_executor().timer(RELEASE_CHECK).await;
            // Read, not written: writing the global repaints every pane
            // that watches it, twice a minute, for nothing.
            let Ok((holders, busy, loaded)) = cx.update(|cx| {
                let state = cx.global::<Everything>();
                let busy = state.loading || state.building.is_some();
                (Arc::strong_count(&state.users) - 1, busy, state.index.is_some())
            }) else {
                return;
            };
            if holders > 0 || busy {
                idle_since = None;
                continue;
            }
            let idle = idle_since.get_or_insert_with(Instant::now).elapsed();
            if loaded && !may_release(holders, busy, idle) {
                continue;
            }
            let stopped = cx.update(|cx| {
                let state = cx.global_mut::<Everything>();
                // Somebody may have come between the look and now.
                if Arc::strong_count(&state.users) > 1 || state.loading || state.building.is_some() {
                    return false;
                }
                if let Some(index) = state.index.take() {
                    tracing::info!(entries = index.len(), "everything index let go after idling");
                }
                state.releasing = false;
                true
            });
            if stopped.unwrap_or(true) {
                return;
            }
            idle_since = None;
        }
    })
    .detach();
}

/// Entries created or renamed since the walk of their drive, as the
/// watcher reported them, and when each was seen.
struct Fresh {
    table: Segment,
    seen: Vec<SystemTime>,
    /// When Windows last dropped changes it had no room for: names created
    /// then are missing until the next walk (`drive_watch`).
    lost: Option<SystemTime>,
}

impl Default for Fresh {
    fn default() -> Self {
        Self { table: Segment::empty(), seen: Vec::new(), lost: None }
    }
}

impl Fresh {
    fn record(&mut self, path: String, found: Found) {
        if self.table.entries.len() >= FRESH_LIMIT {
            let half = self.seen.get(FRESH_LIMIT / 2).copied().unwrap_or(SystemTime::UNIX_EPOCH);
            self.retain(|_, seen| seen > half);
        }
        self.table.add_loose(path, found);
        self.seen.push(SystemTime::now());
    }

    fn retain(&mut self, mut keep: impl FnMut(&str, SystemTime) -> bool) {
        let old = std::mem::take(self);
        self.lost = old.lost;
        for (position, (entry, seen)) in old.table.entries.iter().zip(&old.seen).enumerate() {
            let Some(path) = old.table.paths.get(position) else {
                continue;
            };
            if keep(path, *seen) {
                let found = Found { dir: entry.flags() & DIR != 0, size: entry.size(), modified: entry.modified };
                self.table.add_loose(path.clone(), found);
                self.seen.push(*seen);
            }
        }
    }
}

// Paths whose creation nobody searches for and that come by the thousand:
// temporary files, the system's own folders, version control.
fn churn(lowered: &str) -> bool {
    let name = lowered.rsplit('\\').next().unwrap_or(lowered);
    lowered.contains("\\appdata\\local\\temp\\")
        || lowered.contains("\\$recycle.bin\\")
        || lowered.contains("\\system volume information\\")
        || lowered.contains("\\.git\\")
        || lowered.get(1..).is_some_and(|rest| rest.starts_with(":\\windows\\"))
        || name.ends_with(".tmp")
        || name.starts_with("~$")
}

// Watches every fixed drive, without administrator rights (Everything's
// USN journal needs them), for names that appear.
fn watch_drives(fresh: Arc<Mutex<Fresh>>) -> Option<drive_watch::DriveWatch> {
    let drives: Vec<PathBuf> = platform::fixed_drives().into_iter().map(PathBuf::from).collect();
    watch_roots(&drives, fresh, |path| std::fs::symlink_metadata(path).ok().map(|metadata| Found::of(&metadata)))
}

/// Watches `roots` and everything under them, recording in `fresh` each name
/// that appears, as `inspect` finds it on disk, and when names were lost.
///
/// The watcher only queues the paths; `inspect`, the filter and the lock
/// run on a thread of their own. Until 12/11/2026 they ran inside the
/// watcher's callback, which Windows' change buffer waits on: while it ran,
/// the buffer filled and overflowed, and the overflow was silent — measured,
/// a handler of 3 ms got 3,585 events out of 20,000 new files. A video
/// rendered while the disk was busy was among the names lost (the owner's
/// complaint; `docs/PERFORMANCE.md`, pass 25). An overflow now marks the
/// index for a walk (`Fresh::lost`, pass 26).
fn watch_roots(
    roots: &[PathBuf],
    fresh: Arc<Mutex<Fresh>>,
    inspect: impl Fn(&Path) -> Option<Found> + Send + 'static,
) -> Option<drive_watch::DriveWatch> {
    watch_roots_with(roots, drive_watch::BUFFER, fresh, inspect)
}

fn watch_roots_with(
    roots: &[PathBuf],
    buffer: usize,
    fresh: Arc<Mutex<Fresh>>,
    inspect: impl Fn(&Path) -> Option<Found> + Send + 'static,
) -> Option<drive_watch::DriveWatch> {
    let (sender, receiver) = std::sync::mpsc::channel::<PathBuf>();
    let sender = Mutex::new(sender);
    let lost_in = fresh.clone();
    let watch = drive_watch::DriveWatch::start(roots, buffer, move |change| match change {
        drive_watch::Change::Appeared(path) => {
            lock(&sender).send(path).ok();
        }
        drive_watch::Change::Lost(root) => {
            tracing::debug!("changes under {} dropped by Windows; the index will be walked again", root.display());
            lock(&lost_in).lost = Some(SystemTime::now());
        }
    })?;
    let spawned = std::thread::Builder::new().name("prime-files-everything-fresh".into()).spawn(move || {
        // Ends when the watch, and the sender in its report, are dropped.
        while let Ok(path) = receiver.recv() {
            let text = path.to_string_lossy().into_owned();
            if churn(&text.to_lowercase()) {
                continue;
            }
            if let Some(found) = inspect(&path) {
                lock(&fresh).record(text, found);
            }
        }
    });
    if let Err(error) = spawned {
        tracing::error!("could not start recording new names for the everything index: {error}");
        return None;
    }
    Some(watch)
}

/// How old the index must be before names lost by the watcher call for a
/// walk: a flood of thousands of new files (a render's cache, an unzip)
/// overflows again and again, and each walk costs the disk minutes.
const LOST_WALK_AFTER: Duration = Duration::from_secs(10 * 60);
/// The same with the indexer service, whose read takes seconds.
const LOST_WALK_WITH_MFT: Duration = Duration::from_secs(2 * 60);

// Whether names lost after the index was built call for a walk now.
fn lost_since(lost: Option<SystemTime>, built: SystemTime, mft: bool) -> bool {
    let after = if mft { LOST_WALK_WITH_MFT } else { LOST_WALK_AFTER };
    lost.is_some_and(|lost| lost > built) && built.elapsed().is_ok_and(|age| age > after)
}

impl Everything {
    // Whether the drive being walked is missing from the index, so searches
    // read the walk itself.
    fn walking_is_new(&self) -> bool {
        let Some(table) = &self.walking else {
            return false;
        };
        // A drive only half walked before is searched in both tables, the
        // old half and the walk's: the walk shows what it found since.
        let root = lock(table).root().to_string();
        !self
            .index
            .as_ref()
            .is_some_and(|index| index.segments.iter().any(|segment| segment.root() == root && segment.complete))
    }
}

/// What the settings page shows about the index.
pub(crate) struct Status {
    pub entries: Option<usize>,
    pub built: Option<SystemTime>,
    pub building: Option<usize>,
}

/// The index's state, for display.
pub(crate) fn status(cx: &App) -> Status {
    let everything = cx.try_global::<Everything>();
    Status {
        entries: everything.and_then(|state| state.index.as_ref()).map(|index| index.len()),
        built: everything.and_then(|state| state.index.as_ref()).map(|index| index.built),
        building: everything
            .and_then(|state| state.building.as_ref())
            .map(|progress| progress.load(Ordering::Relaxed)),
    }
}

/// Reads the saved index on first use and walks the drives again when it is
/// missing or old.
/// What the Ctrl+T palette searches with: the index as it is now, ready to
/// run off the UI thread. `None` while there is nothing to search yet, or
/// when `query` says nothing.
pub(crate) fn finder(cx: &App, query: &str, cwd: &str) -> Option<Finder> {
    let state = cx.try_global::<Everything>()?;
    let index = state.index.clone();
    let walking = state.walking_is_new().then(|| state.walking.clone()).flatten();
    if index.is_none() && walking.is_none() {
        return None;
    }
    let parsed = Query::parse(query, cwd)?;
    Some(Finder { index, walking, fresh: state.fresh.clone(), parsed })
}

/// A search taken from [`finder`], to [`run`](Finder::run) on another thread.
pub(crate) struct Finder {
    index: Option<Arc<Index>>,
    walking: Option<Arc<Mutex<Segment>>>,
    fresh: Arc<Mutex<Fresh>>,
    parsed: Query,
}

impl Finder {
    /// The hits as (name, path, is a folder), best first.
    pub(crate) fn run(&self, cancel: &AtomicBool) -> Vec<(String, String, bool)> {
        gather(self.index.as_deref(), self.walking.as_deref(), Some(&*self.fresh), &self.parsed, cancel)
    }
}

pub(crate) fn ensure(cx: &mut App) {
    release_when_idle(cx);
    let state = cx.default_global::<Everything>();
    if state._watcher.is_none() {
        state._watcher = watch_drives(state.fresh.clone());
    }
    if state.index.is_some() {
        let lost = lock(&state.fresh).lost;
        let stale = state
            .index
            .as_ref()
            .is_some_and(|index| index.stale() || lost_since(lost, index.built, mft::running()));
        if stale && state.building.is_none() {
            rebuild(cx);
        }
        return;
    }
    if state.loading || state.building.is_some() {
        return;
    }
    state.loading = true;
    let load = cx.background_spawn(async { load(&index_file()) });
    let task = cx.spawn(async move |cx| {
        let loaded = load.await;
        cx.update(|cx| {
            let state = cx.default_global::<Everything>();
            state.loading = false;
            let stale = loaded.as_ref().map_or(true, Index::stale);
            if let Some(index) = loaded {
                state.index = Some(Arc::new(index));
                state.generation += 1;
            }
            if stale {
                rebuild(cx);
            }
        })
        .log_err();
    });
    cx.global_mut::<Everything>()._task = Some(task);
}

// What the walk thread reports.
enum Walked {
    // The table of the drive now being walked.
    Walking(Arc<Mutex<Segment>>),
    // Every drive finished so far.
    Drives(Vec<Arc<Segment>>),
    All(Index),
}

/// Walks the drives again now, keeping the current index until it is done.
pub(crate) fn rebuild(cx: &mut App) {
    let state = cx.default_global::<Everything>();
    if state.building.is_some() {
        return;
    }
    let progress = Arc::new(AtomicUsize::new(0));
    state.building = Some(progress.clone());
    let previous = state.index.clone();
    // What the watcher saw before this walk, the walk sees too.
    let walk_started = SystemTime::now();
    let fresh = state.fresh.clone();
    let (sender, receiver) = async_channel::unbounded::<Walked>();
    let spawned = std::thread::Builder::new().name("prime-files-everything".into()).spawn({
        let progress = progress.clone();
        move || {
            let index = build(
                previous,
                progress,
                |table| {
                    sender.send_blocking(Walked::Walking(table)).log_err();
                },
                |segments| {
                    sender.send_blocking(Walked::Drives(segments)).log_err();
                },
            );
            if let Err(error) = save(&index, &index_file()) {
                tracing::warn!("could not save the everything index: {error}");
            }
            sender.send_blocking(Walked::All(index)).log_err();
        }
    });
    if let Err(error) = spawned {
        tracing::error!("could not start the everything walk: {error}");
        cx.global_mut::<Everything>().building = None;
        return;
    }
    let task = cx.spawn(async move |cx| {
        // Wakes the panes a few times a second so the count moves while the
        // walk runs; the walk itself never waits on the UI.
        let mut ticks = 0u32;
        loop {
            cx.background_executor().timer(Duration::from_millis(400)).await;
            ticks += 1;
            match receiver.try_recv() {
                Ok(Walked::Walking(table)) => {
                    if cx.update(|cx| cx.global_mut::<Everything>().walking = Some(table)).is_err() {
                        return;
                    }
                }
                // A drive is done: searchable now, beside what the previous
                // index knew of the drives still being walked.
                Ok(Walked::Drives(done)) => {
                    let roots: Vec<String> = done.iter().map(|segment| segment.root().to_lowercase()).collect();
                    lock(&fresh).retain(|path, seen| {
                        seen >= walk_started || !roots.iter().any(|root| path.to_lowercase().starts_with(root.as_str()))
                    });
                    let updated = cx.update(|cx| {
                        let state = cx.global_mut::<Everything>();
                        let mut segments = done.clone();
                        if let Some(old) = &state.index {
                            segments.extend(
                                old.segments
                                    .iter()
                                    .filter(|segment| !done.iter().any(|new| new.root() == segment.root()))
                                    .cloned(),
                            );
                        }
                        let built = state.index.as_ref().map_or_else(SystemTime::now, |old| old.built);
                        state.index = Some(Arc::new(Index { segments, built }));
                        state.walking = None;
                        state.generation += 1;
                    });
                    if updated.is_err() {
                        return;
                    }
                }
                Ok(Walked::All(index)) => {
                    {
                        let mut fresh = lock(&fresh);
                        fresh.retain(|_, seen| seen >= walk_started);
                        // Lost before the walk: the walk found them.
                        if fresh.lost.is_some_and(|lost| lost < walk_started) {
                            fresh.lost = None;
                        }
                    }
                    cx.update(|cx| {
                        let state = cx.global_mut::<Everything>();
                        state.index = Some(Arc::new(index));
                        state.building = None;
                        state.walking = None;
                        state.generation += 1;
                    })
                    .log_err();
                    return;
                }
                Err(async_channel::TryRecvError::Closed) => {
                    cx.update(|cx| {
                        let state = cx.global_mut::<Everything>();
                        state.building = None;
                        state.walking = None;
                    })
                    .log_err();
                    return;
                }
                // Still walking: touching the global repaints the count. On
                // a first walk (no older table of the drive to answer from),
                // every few seconds a search also reruns, to take in what the
                // walk found since.
                Err(async_channel::TryRecvError::Empty) => {
                    let touched = cx.update(|cx| {
                        let state = cx.global_mut::<Everything>();
                        if ticks % 12 == 0 && state.walking_is_new() {
                            state.generation += 1;
                        }
                    });
                    if touched.is_err() {
                        return;
                    }
                }
            }
        }
    });
    cx.global_mut::<Everything>()._task = Some(task);
}

// ---------------------------------------------------------------------------
// The pane

/// The pane's side of the mode.
pub(crate) struct EverythingMode {
    // The query and index generation the hits on screen are for.
    last: Option<(String, u64)>,
    cancel: Arc<AtomicBool>,
    _subscription: Subscription,
    _index: InUse,
}

impl ExplorerPane {
    /// Whether the bar searches the whole computer.
    pub(crate) fn everything_on(&self) -> bool {
        self.everything.is_some()
    }

    /// Turns the mode on or off. On, it leaves subfolder search and starts
    /// reading the index; off, the folder comes back.
    pub(crate) fn set_everything(&mut self, on: bool, cx: &mut Context<Self>) {
        if on == self.everything_on() {
            return;
        }
        if on {
            self.name_filter.clear();
            self.end_subfolder_search_with_preview(cx);
            ensure(cx);
            // The global changes when the index arrives or the walk counts
            // more names: rerun or repaint.
            let subscription = cx.observe_global::<Everything>(|_pane, cx| cx.notify());
            self.everything = Some(EverythingMode {
                last: None,
                cancel: Arc::new(AtomicBool::new(false)),
                _subscription: subscription,
                _index: hold(cx),
            });
        } else {
            if let Some(mode) = self.everything.take() {
                mode.cancel.store(true, Ordering::Relaxed);
            }
            self.end_subfolder_search_with_preview(cx);
        }
        cx.notify();
    }

    /// Runs `query` against the index, unless the hits on screen already
    /// answer it. Called each render with what the bar holds.
    pub(crate) fn search_everything(&mut self, query: String, cx: &mut Context<Self>) {
        let Some(mode) = self.everything.as_mut() else {
            return;
        };
        let state = cx.try_global::<Everything>();
        let generation = state.map_or(0, |state| state.generation);
        let index = state.and_then(|state| state.index.clone());
        let walking = state.filter(|state| state.walking_is_new()).and_then(|state| state.walking.clone());
        let fresh = state.map(|state| state.fresh.clone());
        let built = index.as_ref().map(|index| index.built);
        let partial = index.as_ref().is_none_or(|index| index.segments.iter().any(|segment| !segment.complete));
        let key = (query.clone(), generation);
        if mode.last.as_ref() == Some(&key) {
            return;
        }
        if query.trim().is_empty() {
            mode.last = Some(key);
            mode.cancel.store(true, Ordering::Relaxed);
            self.end_subfolder_search_with_preview(cx);
            return;
        }
        if index.is_none() && walking.is_none() {
            // Nothing to search yet; the walk reruns this.
            return;
        }
        let Some(parsed) = Query::parse(&query, &self.cwd) else {
            return;
        };
        let filters = parsed.filters.join(" ");
        mode.last = Some(key);
        mode.cancel.store(true, Ordering::Relaxed);
        let cancel = Arc::new(AtomicBool::new(false));
        mode.cancel = cancel.clone();

        let (sender, receiver) = async_channel::unbounded::<Vec<FileEntryDto>>();
        let took = Arc::new(std::sync::atomic::AtomicU64::new(0));
        let spawned = std::thread::Builder::new().name("prime-files-everything-search".into()).spawn({
            let took = took.clone();
            move || {
            let started = Instant::now();
            let targets = gather_hits(index.as_deref(), walking.as_deref(), fresh.as_deref(), &parsed, &cancel);
            let elapsed = started.elapsed().as_millis() as u64;
            took.store(elapsed.max(1), Ordering::Relaxed);
            tracing::debug!(hits = targets.len(), elapsed_ms = elapsed, "everything search");
            let mut batch = Vec::new();
            let mut limit = FIRST_BATCH;
            let mut listed = 0;
            for hit in targets {
                if cancel.load(Ordering::Relaxed) {
                    return;
                }
                let Some(entry) = hit_entry(hit, listed < FIRST_BATCH, read_hit) else {
                    continue;
                };
                listed += 1;
                batch.push(entry);
                if batch.len() >= limit {
                    if sender.send_blocking(std::mem::take(&mut batch)).is_err() {
                        return;
                    }
                    limit = BATCH;
                }
            }
            if !batch.is_empty() {
                sender.send_blocking(batch).log_err();
            }
        }});
        if let Err(error) = spawned {
            tracing::error!("could not start the everything search: {error}");
            return;
        }
        // The hits on screen stay until the new ones come: typing never
        // blanks the list (Kensaku's rule), and most keystrokes narrow it.
        let run = super::quick_search::SearchRun::new(self.cwd.clone());
        let active_run = run.clone();
        let run_receiver = receiver.clone();
        let task = cx.spawn(async move |this: WeakEntity<Self>, cx| {
            let mut first = true;
            while let Ok(batch) = receiver.recv().await {
                if !matches!(this.update(cx, |pane, cx| {
                    if !pane.deep_search.as_ref().is_some_and(|search| search.same_run(&active_run, &pane.cwd)) {
                        return false;
                    }
                    if std::mem::take(&mut first) {
                        pane.begin_search_hits();
                    }
                    pane.add_search_hits(batch);
                    cx.notify();
                    true
                }), Ok(true)) {
                    return;
                }
            }
            let took = took.load(Ordering::Relaxed);
            this.update(cx, |pane, cx| {
                if !pane.deep_search.as_ref().is_some_and(|search| search.same_run(&active_run, &pane.cwd)) {
                    return;
                }
                if first && took > 0 {
                    pane.begin_search_hits();
                }
                if let Some(search) = pane.deep_search.as_mut() {
                    search.running = false;
                    // What was understood and how fresh the answer is.
                    let mut detail: Vec<String> = Vec::new();
                    if !filters.is_empty() {
                        detail.push(filters);
                    }
                    if took > 0 {
                        detail.push(format!("{took} ms"));
                    }
                    let building = cx
                        .try_global::<Everything>()
                        .and_then(|state| state.building.as_ref())
                        .map(|progress| progress.load(Ordering::Relaxed));
                    match (building, built.and_then(|built| built.elapsed().ok())) {
                        // A first walk still under way: say so, not an age.
                        (Some(found), _) if partial => {
                            detail.push(prime_files_core::tf!("Indexando o computador… {n} itens", n = found));
                        }
                        (_, Some(age)) if !partial => {
                            detail.push(prime_files_core::tf!("índice de {age} atrás", age = short_age(age)));
                        }
                        _ => {}
                    }
                    search.detail = detail.join(" · ");
                }
                cx.notify();
            })
            .log_err();
        });
        self.deep_search = Some(DeepSearch::new(query, run, run_receiver, task));
        cx.notify();
    }

    /// The bar's status while the index is being read or walked.
    pub(crate) fn everything_status(&self, cx: &App) -> Option<String> {
        self.everything.as_ref()?;
        let state = cx.try_global::<Everything>()?;
        match (&state.index, &state.building) {
            (None, Some(progress)) => Some(prime_files_core::tf!(
                "Indexando o computador… {n} itens",
                n = progress.load(Ordering::Relaxed)
            )),
            (None, None) => Some(prime_files_core::t!("Lendo o índice…").to_string()),
            _ => None,
        }
    }
}

// "3 min", "2 h", "4 d": how old the index is, in the bar.
fn short_age(age: Duration) -> String {
    let minutes = age.as_secs() / 60;
    if minutes < 1 {
        "< 1 min".to_string()
    } else if minutes < 60 {
        format!("{minutes} min")
    } else if minutes < 48 * 60 {
        format!("{} h", minutes / 60)
    } else {
        format!("{} d", minutes / (24 * 60))
    }
}

const WALKING: usize = usize::MAX;
const FRESH: usize = usize::MAX - 1;

// A hit with what the index knows of it.
struct Hit {
    name: String,
    path: String,
    dir: bool,
    size: u64,
    modified: u32,
}

impl Hit {
    // Size and date, unless the table was saved without them.
    fn known(&self) -> Option<(u64, u64)> {
        if self.modified == 0 || (!self.dir && self.size == UNKNOWN_SIZE) {
            return None;
        }
        Some((self.size, u64::from(self.modified)))
    }
}

// The size and date of `path` on the disk; `None` when it is gone.
#[allow(clippy::disallowed_methods)]
fn read_hit(path: &str) -> Option<(u64, u64)> {
    let metadata = std::fs::symlink_metadata(path).ok()?;
    let modified = metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(SystemTime::UNIX_EPOCH).ok())
        .map_or(0, |since| since.as_secs());
    Some((metadata.len(), modified))
}

// A hit as a row of the listing. Reading every hit from the disk took 205 ms
// for 5,000 with the cache warm and 935 ms cold, for values the index already
// holds, so only the rows that open the list (`confirm`, so a file just
// deleted does not show there) and those the index knows nothing of are read.
fn hit_entry(hit: Hit, confirm: bool, read: impl FnOnce(&str) -> Option<(u64, u64)>) -> Option<FileEntryDto> {
    let (size, modified) = match hit.known() {
        Some(known) if !confirm => known,
        _ => read(&hit.path)?,
    };
    Some(FileEntryDto {
        name: hit.name,
        path: hit.path,
        kind: if hit.dir { "dir" } else { "file" }.to_string(),
        size: if hit.dir { 0 } else { size },
        modified,
        created: 0,
        attributes: 0,
    })
}

// `gather_hits` for who needs only the names.
fn gather(
    index: Option<&Index>,
    walking: Option<&Mutex<Segment>>,
    fresh: Option<&Mutex<Fresh>>,
    query: &Query,
    cancel: &AtomicBool,
) -> Vec<(String, String, bool)> {
    gather_hits(index, walking, fresh, query, cancel)
        .into_iter()
        .map(|hit| (hit.name, hit.path, hit.dir))
        .collect()
}

// The best hits of the index, of the drive being walked and of what the
// watcher saw since, merged and ranked. The two live tables are read under
// their locks and let go before any disk is touched. With too few hits, the
// near-miss pass adds what has the letters in order.
fn gather_hits(
    index: Option<&Index>,
    walking: Option<&Mutex<Segment>>,
    fresh: Option<&Mutex<Fresh>>,
    query: &Query,
    cancel: &AtomicBool,
) -> Vec<Hit> {
    let table = walking.map(lock);
    let fresh = fresh.map(lock);
    let mut sources: Vec<(usize, &Segment)> = Vec::new();
    if let Some(index) = index {
        sources.extend(index.segments.iter().enumerate().map(|(at, segment)| (at, &**segment)));
    }
    if let Some(table) = &table {
        sources.push((WALKING, &**table));
    }
    if let Some(fresh) = &fresh {
        sources.push((FRESH, &fresh.table));
    }
    let scan = |fuzzy: bool| {
        let mut hits: Vec<(u32, u16, usize, u32)> = Vec::new();
        for (source, segment) in &sources {
            hits.extend(
                segment
                    .search(query, fuzzy, cancel)
                    .into_iter()
                    .map(|(rank, length, position)| (rank, length, *source, position)),
            );
        }
        hits
    };
    let mut hits = scan(false);
    if hits.len() < FUZZY_BELOW && query.fuzzy.is_some() {
        let mut near = scan(true);
        let most = near.len().min(FUZZY_MOST);
        let mut kept = 0;
        in_order_while(&mut near, most, |_| {
            kept += 1;
            kept < most
        });
        near.truncate(most);
        hits.extend(near);
    }
    // A file the watcher saw may also be in a table walked since.
    let mut shown = std::collections::HashSet::new();
    let mut out = Vec::new();
    in_order_while(&mut hits, MAX_RESULTS, |(_, _, source, position)| {
        let Some(segment) = sources.iter().find(|(id, _)| *id == source).map(|(_, segment)| *segment) else {
            return true;
        };
        let Some(entry) = segment.entries.get(position as usize) else {
            return true;
        };
        let path = segment.path(position);
        if shown.insert(path.to_lowercase()) {
            out.push(Hit {
                name: segment.name(entry).to_string(),
                path,
                dir: entry.flags() & DIR != 0,
                size: entry.size(),
                modified: entry.modified,
            });
        }
        out.len() < MAX_RESULTS
    });
    out
}

/// Hands `items` to `keep` in order, best first, until it says stop, and
/// sorts only as far as it read. A one-letter search matches nearly every
/// name on the computer (2.5 million on this machine's C:) and only the
/// first `MAX_RESULTS` are read: sorting all of them was 2/3 of the search
/// (docs/PERFORMANCE.md, passada 9). The first `first` are picked out
/// (`select_nth_unstable`, linear) and sorted; when `keep` wants more — the
/// same file twice, once in the drive's table and once in the watcher's —
/// the next block, twice as large, is picked out of what is left. The items
/// are distinct (the source and the position are part of each), so the
/// order is exactly that of sorting the whole.
fn in_order_while<T: Ord + Copy>(items: &mut [T], first: usize, mut keep: impl FnMut(T) -> bool) {
    let mut done = 0;
    let mut step = first.max(1);
    while done < items.len() {
        let rest = &mut items[done..];
        let take = step.min(rest.len());
        if take < rest.len() {
            rest.select_nth_unstable(take - 1);
        }
        rest[..take].sort_unstable();
        for &item in &rest[..take] {
            if !keep(item) {
                return;
            }
        }
        done += take;
        step = step.saturating_mul(2);
    }
}

#[cfg(target_os = "windows")]
#[allow(unsafe_code)]
mod platform {
    use std::os::windows::ffi::OsStrExt as _;
    use std::path::Path;

    use windows::Win32::Storage::FileSystem::{
        FIND_FIRST_EX_LARGE_FETCH, FindClose, FindExInfoBasic, FindExSearchNameMatch, FindFirstFileExW, FindNextFileW,
        GetDriveTypeW, GetLogicalDrives, GetVolumeInformationW, WIN32_FIND_DATAW,
    };
    use windows::core::{HSTRING, PCWSTR};

    // DRIVE_FIXED; the constant's type moved between windows-rs versions.
    const DRIVE_FIXED: u32 = 3;
    const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x10;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
    const IO_REPARSE_TAG_MOUNT_POINT: u32 = 0xA000_0003;
    const IO_REPARSE_TAG_SYMLINK: u32 = 0xA000_000C;
    // 100 ns ticks from 1601 to 1970.
    const EPOCH_TICKS: u64 = 116_444_736_000_000_000;

    /// Lists `folder` the way the walk needs it. Unlike `std::fs::read_dir`
    /// it asks for large fetches (`FIND_FIRST_EX_LARGE_FETCH`: fewer trips
    /// to the file system per folder, which on a cold disk is most of the
    /// cost) and takes size, date and attributes from the listing itself,
    /// with no path built per entry.
    pub fn list(folder: &Path, out: &mut Vec<super::Listed>) {
        let mut pattern: Vec<u16> = Vec::new();
        // Past MAX_PATH only the verbatim form opens.
        let text = folder.as_os_str();
        if text.len() > 240 && !text.to_string_lossy().starts_with("\\\\") {
            pattern.extend("\\\\?\\".encode_utf16());
        }
        pattern.extend(text.encode_wide());
        if pattern.last() != Some(&u16::from(b'\\')) {
            pattern.push(u16::from(b'\\'));
        }
        pattern.push(u16::from(b'*'));
        pattern.push(0);
        let mut data = WIN32_FIND_DATAW::default();
        let handle = unsafe {
            FindFirstFileExW(
                PCWSTR(pattern.as_ptr()),
                FindExInfoBasic,
                std::ptr::from_mut(&mut data).cast(),
                FindExSearchNameMatch,
                None,
                FIND_FIRST_EX_LARGE_FETCH,
            )
        };
        let Ok(handle) = handle else {
            return;
        };
        loop {
            let length = data.cFileName.iter().position(|&unit| unit == 0).unwrap_or(data.cFileName.len());
            let name = &data.cFileName[..length];
            let dot = name == [u16::from(b'.')] || name == [u16::from(b'.'), u16::from(b'.')];
            if !dot {
                let attributes = data.dwFileAttributes;
                let dir = attributes & FILE_ATTRIBUTE_DIRECTORY != 0;
                let tag = data.dwReserved0;
                let ticks = (u64::from(data.ftLastWriteTime.dwHighDateTime) << 32)
                    | u64::from(data.ftLastWriteTime.dwLowDateTime);
                let seconds = ticks.saturating_sub(EPOCH_TICKS) / 10_000_000;
                out.push(super::Listed {
                    name: String::from_utf16_lossy(name),
                    found: super::Found {
                        dir,
                        size: if dir { 0 } else { (u64::from(data.nFileSizeHigh) << 32) | u64::from(data.nFileSizeLow) },
                        modified: if ticks == 0 { 0 } else { super::clamp_seconds(seconds as i64) },
                    },
                    link: attributes & FILE_ATTRIBUTE_REPARSE_POINT != 0
                        && (tag == IO_REPARSE_TAG_SYMLINK || tag == IO_REPARSE_TAG_MOUNT_POINT),
                    cloud: super::in_the_cloud(attributes),
                });
            }
            if unsafe { FindNextFileW(handle, &mut data) }.is_err() {
                break;
            }
        }
        if let Err(error) = unsafe { FindClose(handle) } {
            tracing::debug!("FindClose failed: {error}");
        }
    }

    /// `C:\`, `D:\`… for every fixed drive but cloud drives (Google Drive
    /// mounts one), whose every folder read is a trip to the network.
    pub fn fixed_drives() -> Vec<String> {
        let mask = unsafe { GetLogicalDrives() };
        (0..26u8)
            .filter(|bit| mask & (1 << bit) != 0)
            .map(|bit| format!("{}:\\", char::from(b'A' + bit)))
            .filter(|root| {
                let wide = HSTRING::from(root.as_str());
                if unsafe { GetDriveTypeW(&wide) } != DRIVE_FIXED {
                    return false;
                }
                let mut label = [0u16; 261];
                let named = unsafe { GetVolumeInformationW(&wide, Some(&mut label), None, None, None, None) }.is_ok();
                let label = String::from_utf16_lossy(&label);
                !(named && label.trim_end_matches('\0').to_lowercase().contains("google drive"))
            })
            .collect()
    }
}

#[cfg(not(target_os = "windows"))]
mod platform {
    use super::Listed;
    use std::path::Path;

    pub(super) fn list(folder: &Path, out: &mut Vec<Listed>) {
        super::list_std(folder, out);
    }

    pub fn fixed_drives() -> Vec<String> {
        vec!["/".to_string()]
    }
}

#[path = "drive_watch.rs"]
mod drive_watch;

#[cfg(test)]
#[path = "everything_pass9.rs"]
mod pass9;

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn sample() -> Index {
        let mut other = Segment::empty();
        let d = other.push(NO_PARENT, "D:", true);
        other.push(d, "kickstarter.txt", false);
        let mut builder = Segment::empty();
        let drive = builder.push(NO_PARENT, "C:", true);
        let music = builder.push(drive, "Música", true);
        builder.push(music, "Kick 01.WAV", false);
        builder.push(music, "kick", false);
        let projects = builder.push(drive, "Projetos", true);
        builder.push(projects, "kick_final.mp3", false);
        builder.complete = true;
        other.complete = true;
        Index { segments: vec![Arc::new(builder), Arc::new(other)], built: SystemTime::now() }
    }

    fn names(index: &Index, query: &str) -> Vec<String> {
        let query = Query::parse(query, "C:\\Projetos").unwrap();
        gather(Some(index), None, None, &query, &AtomicBool::new(false))
            .into_iter()
            .map(|(_, path, _)| path)
            .collect()
    }

    fn hit(dir: bool, size: u64, modified: u32) -> Hit {
        Hit { name: "a.wav".into(), path: "C:\\a.wav".into(), dir, size, modified }
    }

    #[test]
    fn a_hit_the_index_knows_is_not_read_from_the_disk() {
        let entry = hit_entry(hit(false, 42, 1_000), false, |_| panic!("read the disk")).unwrap();
        assert_eq!((entry.size, entry.modified), (42, 1_000));
    }

    #[test]
    fn the_rows_that_open_the_list_are_confirmed_and_a_gone_file_leaves() {
        let entry = hit_entry(hit(false, 42, 1_000), true, |_| Some((7, 2_000))).unwrap();
        assert_eq!((entry.size, entry.modified), (7, 2_000));
        assert!(hit_entry(hit(false, 42, 1_000), true, |_| None).is_none());
    }

    #[test]
    fn a_hit_without_size_or_date_is_read_from_the_disk() {
        for unknown in [hit(false, UNKNOWN_SIZE, 1_000), hit(false, 42, 0), hit(true, 0, 0)] {
            let entry = hit_entry(unknown, false, |_| Some((7, 2_000))).unwrap();
            assert_eq!(entry.modified, 2_000);
        }
    }

    #[test]
    fn a_folder_has_no_size_in_the_listing() {
        let entry = hit_entry(hit(true, 4_096, 1_000), false, |_| panic!("read the disk")).unwrap();
        assert_eq!(entry.size, 0);
    }

    #[test]
    fn exact_names_come_first_and_case_does_not_matter() {
        let index = sample();
        assert_eq!(
            names(&index, "KICK"),
            ["C:\\Música\\kick", "C:\\Música\\Kick 01.WAV", "C:\\Projetos\\kick_final.mp3", "D:\\kickstarter.txt"]
        );
    }

    #[test]
    fn every_term_must_match_and_slashes_match_the_path() {
        let index = sample();
        assert_eq!(names(&index, "kick projetos\\"), ["C:\\Projetos\\kick_final.mp3"]);
        assert_eq!(names(&index, "*.wav"), ["C:\\Música\\Kick 01.WAV"]);
        assert_eq!(names(&index, "música"), ["C:\\Música"]);
    }

    #[test]
    fn the_saved_table_reads_back_the_same() {
        let index = sample();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("everything.idx");
        save(&index, &path).unwrap();
        let loaded = load(&path).unwrap();
        assert_eq!(loaded.len(), index.len());
        assert_eq!(loaded.segments.len(), 2);
        assert_eq!(names(&loaded, "kick"), names(&index, "kick"));
        // A cut file is refused instead of read wrong.
        let bytes = std::fs::read(&path).unwrap();
        std::fs::write(&path, &bytes[..bytes.len() - 3]).unwrap();
        assert!(load(&path).is_none());
    }

    #[test]
    fn a_header_promising_more_than_the_file_holds_is_refused_before_reserving() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("everything.idx");
        save(&sample(), &path).unwrap();
        let mut bytes = std::fs::read(&path).unwrap();
        // The first segment's entry count, right after the file's header.
        bytes[24..32].copy_from_slice(&(u64::MAX / 64).to_le_bytes());
        std::fs::write(&path, &bytes).unwrap();
        assert!(load(&path).is_none());
    }

    #[test]
    fn a_table_filled_name_by_name_gives_back_what_it_did_not_use() {
        let mut segment = Segment::empty();
        let root = segment.push(NO_PARENT, "C:", true);
        for number in 0..1_000 {
            segment.push(root, &format!("Arquivo {number}.txt"), false);
        }
        assert!(segment.entries.capacity() > segment.entries.len());
        segment.shrink();
        assert_eq!(segment.entries.capacity(), segment.entries.len());
        assert_eq!(segment.names.capacity(), segment.names.len());
        assert_eq!(segment.lower.capacity(), segment.lower.len());
        assert_eq!(segment.path(1_000), "C:\\Arquivo 999.txt");
    }

    #[test]
    fn a_name_already_lowercase_is_kept_once() {
        let mut segment = Segment::empty();
        let root = segment.push(NO_PARENT, "C:", true);
        let plain = segment.push(root, "amd64_microsoft-windows.dll", false);
        let mixed = segment.push(root, "Relatorio FINAL.pdf", false);
        assert_eq!(segment.lower, "c:relatorio final.pdf");
        assert_eq!(segment.lower(&segment.entries[plain as usize]), "amd64_microsoft-windows.dll");
        assert_eq!(segment.lower(&segment.entries[mixed as usize]), "relatorio final.pdf");
        // And it comes back from the file the same.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("everything.idx");
        let index = Index { segments: vec![Arc::new(segment)], built: SystemTime::now() };
        save(&index, &path).unwrap();
        let loaded = load(&path).unwrap();
        assert_eq!(loaded.segments[0].lower, index.segments[0].lower);
        assert_eq!(names(&loaded, "WINDOWS"), ["C:\\amd64_microsoft-windows.dll"]);
        assert_eq!(names(&loaded, "relatorio"), ["C:\\Relatorio FINAL.pdf"]);
    }

    #[test]
    fn the_index_is_let_go_only_with_nobody_searching_for_a_while() {
        assert!(may_release(0, false, RELEASE_AFTER));
        assert!(!may_release(0, false, RELEASE_AFTER - Duration::from_secs(1)));
        // A pane in the mode or an open Ctrl+T box.
        assert!(!may_release(1, false, RELEASE_AFTER * 10));
        // A walk is writing it.
        assert!(!may_release(0, true, RELEASE_AFTER * 10));
    }

    #[test]
    fn a_drive_being_walked_is_searched_beside_the_finished_ones() {
        let index = sample();
        let mut walking = Segment::empty();
        let e = walking.push(NO_PARENT, "E:", true);
        walking.push(e, "Kick.wav", false);
        let walking = Mutex::new(walking);
        let query = Query::parse("kick", "").unwrap();
        let found = gather(Some(&index), Some(&walking), None, &query, &AtomicBool::new(false));
        let paths: Vec<&str> = found.iter().map(|(_, path, _)| path.as_str()).collect();
        assert_eq!(paths.first(), Some(&"C:\\Música\\kick"));
        assert!(paths.contains(&"E:\\Kick.wav"));
        assert_eq!(paths.len(), 5);
    }

    #[test]
    fn the_root_walks_users_first_and_windows_last() {
        let mut children = vec![
            (PathBuf::from("C:\\Users"), 1),
            (PathBuf::from("C:\\Windows"), 2),
            (PathBuf::from("C:\\Program Files"), 3),
            (PathBuf::from("C:\\Projetos"), 4),
        ];
        children.sort_by_key(|(path, _)| walk_priority(path));
        // Taken from the end: Windows last of all, Users first.
        let order: Vec<u32> = children.iter().rev().map(|(_, id)| *id).collect();
        assert_eq!(order, [1, 4, 3, 2]);
    }

    // 2026-11-05 12:00 UTC, the day these were written.
    const NOW: i64 = 1_793_880_000;

    fn now() -> time::OffsetDateTime {
        time::OffsetDateTime::from_unix_timestamp(NOW).unwrap()
    }

    fn found(dir: bool, size: u64, days_old: i64) -> Found {
        Found { dir, size, modified: clamp_seconds(NOW - days_old * DAY) }
    }

    // A drive with sizes and dates, a system folder among the person's own.
    fn detailed() -> Index {
        let mut table = Segment::empty();
        let drive = table.add(NO_PARENT, "C:", found(true, 0, 400));
        let users = table.add(drive, "Users", found(true, 0, 400));
        let sfx = table.add(users, "SFX", found(true, 0, 400));
        table.add(sfx, "Bonk.wav", found(false, 300 * KB, 2));
        table.add(sfx, "Big Bonk.wav", found(false, 40 * MB, 200));
        table.add(sfx, "bonk notes.md", found(false, 2 * KB, 30));
        let windows = table.add(drive, "Windows", found(true, 0, 400));
        let media = table.add(windows, "Media", found(true, 0, 400));
        table.add(media, "bonk.wav", found(false, 300 * KB, 2));
        table.complete = true;
        Index { segments: vec![Arc::new(table)], built: SystemTime::now() }
    }

    fn search(index: &Index, query: &str) -> Vec<String> {
        let query = Query::parse_at(query, "C:\\Users\\SFX", now()).unwrap();
        gather(Some(index), None, None, &query, &AtomicBool::new(false))
            .into_iter()
            .map(|(_, path, _)| path)
            .collect()
    }

    #[test]
    fn the_persons_files_rank_before_the_systems_and_recent_before_old() {
        let index = detailed();
        assert_eq!(
            search(&index, "bonk"),
            [
                // Prefix matches, the week's first, the system's after the
                // person's; then the word inside a name.
                "C:\\Users\\SFX\\Bonk.wav",
                "C:\\Users\\SFX\\bonk notes.md",
                "C:\\Windows\\Media\\bonk.wav",
                "C:\\Users\\SFX\\Big Bonk.wav",
            ]
        );
    }

    #[test]
    fn filters_narrow_by_extension_kind_size_date_and_folder() {
        let index = detailed();
        assert_eq!(search(&index, "bonk ext:md"), ["C:\\Users\\SFX\\bonk notes.md"]);
        assert_eq!(search(&index, "tipo:som tamanho:>10mb"), ["C:\\Users\\SFX\\Big Bonk.wav"]);
        assert_eq!(search(&index, "bonk data:<7d em:."), ["C:\\Users\\SFX\\Bonk.wav"]);
        assert_eq!(search(&index, "pasta: s"), ["C:\\Users\\SFX", "C:\\Users", "C:\\Windows"]);
        assert_eq!(search(&index, "wav -big em:users"), ["C:\\Users\\SFX\\Bonk.wav"]);
        assert_eq!(search(&index, "\"big bonk\""), ["C:\\Users\\SFX\\Big Bonk.wav"]);
        assert_eq!(search(&index, "bonk -ext:wav"), ["C:\\Users\\SFX\\bonk notes.md"]);
    }

    #[test]
    fn spanish_filters_work_like_portuguese_and_english() {
        let index = detailed();
        assert_eq!(search(&index, "bonk extensión:md"), ["C:\\Users\\SFX\\bonk notes.md"]);
        assert_eq!(search(&index, "tipo:sonido tamaño:>10mb"), ["C:\\Users\\SFX\\Big Bonk.wav"]);
        assert_eq!(search(&index, "bonk fecha:<7d en:aquí"), ["C:\\Users\\SFX\\Bonk.wav"]);
        assert_eq!(search(&index, "carpeta: s"), ["C:\\Users\\SFX", "C:\\Users", "C:\\Windows"]);
        assert_eq!(search(&index, "archivo: bonk"), [
            "C:\\Users\\SFX\\Bonk.wav",
            "C:\\Users\\SFX\\bonk notes.md",
            "C:\\Windows\\Media\\bonk.wav",
            "C:\\Users\\SFX\\Big Bonk.wav",
        ]);
        assert_eq!(size_range("vacío"), Some((0, 0)));
        assert_eq!(size_range("pequeño"), Some((10 * KB, 100 * KB)));
        assert!(date_range("hoy", now()).is_some_and(|(from, _)| from <= clamp_seconds(NOW)));
        assert!(date_range("ayer", now()).is_some());
        assert_eq!(date_range(">2años", now()), Some((0, clamp_seconds(NOW - 2 * 365 * DAY))));
    }

    #[test]
    fn a_filter_still_being_typed_is_left_out_and_an_unknown_key_is_text() {
        let index = detailed();
        assert_eq!(search(&index, "notes tamanho:"), ["C:\\Users\\SFX\\bonk notes.md"]);
        assert!(Query::parse_at("tamanho:", "", now()).is_none());
        assert!(search(&index, "foo:bonk").is_empty());
    }

    #[test]
    fn too_few_hits_bring_in_the_letters_in_order() {
        let index = detailed();
        assert_eq!(search(&index, "bnknotes"), ["C:\\Users\\SFX\\bonk notes.md"]);
        assert!(subsequence("bonk", "bomnk.wav"));
        assert!(!subsequence("bonk", "boom - robo night k.mp3"));
    }

    #[test]
    fn sizes_and_dates_are_read_the_way_people_write_them() {
        assert_eq!(size_range(">10mb"), Some((10 * MB + 1, u64::MAX)));
        assert_eq!(size_range("1,5gb..2gb"), Some(((1.5 * GB as f64) as u64, 2 * GB)));
        assert_eq!(size_range("vazio"), Some((0, 0)));
        assert_eq!(size_range("10"), Some((10, u64::MAX)));
        let utc = time::UtcOffset::UTC;
        let (start, end) = period("05/11/2026", utc).unwrap();
        assert_eq!(end - start, DAY - 1);
        assert_eq!(period("2026-11-05", utc), Some((start, end)));
        let (from, to) = date_range("2026", now()).unwrap();
        assert!(from < clamp_seconds(NOW) && clamp_seconds(NOW) < to);
        assert_eq!(date_range(">2a", now()), Some((0, clamp_seconds(NOW - 2 * 365 * DAY))));
        assert!(date_range("hoje", now()).is_some_and(|(from, _)| from <= clamp_seconds(NOW)));
    }

    #[test]
    fn sizes_and_dates_survive_saving_and_old_tables_still_read() {
        let index = detailed();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("everything.idx");
        save(&index, &path).unwrap();
        let loaded = load(&path).unwrap();
        assert_eq!(search(&loaded, "tipo:som tamanho:>10mb"), ["C:\\Users\\SFX\\Big Bonk.wav"]);
        assert_eq!(search(&loaded, "bonk"), search(&index, "bonk"));

        // The same table as 0.3.1 wrote it: no size or date per entry.
        let segment = &index.segments[0];
        let lowered: String = segment.entries.iter().map(|entry| segment.lower(entry)).collect();
        let mut at = 0u32;
        let mut old = Vec::new();
        old.extend_from_slice(FILE_MAGIC_V2);
        old.extend_from_slice(&0u64.to_le_bytes());
        old.extend_from_slice(&1u64.to_le_bytes());
        old.extend_from_slice(&(segment.entries.len() as u64).to_le_bytes());
        old.extend_from_slice(&(segment.names.len() as u64).to_le_bytes());
        old.extend_from_slice(&(lowered.len() as u64).to_le_bytes());
        for entry in &segment.entries {
            old.extend_from_slice(&entry.parent.to_le_bytes());
            old.extend_from_slice(&entry.name.to_le_bytes());
            old.extend_from_slice(&at.to_le_bytes());
            at += u32::from(entry.lower_len);
            old.extend_from_slice(&entry.name_len().to_le_bytes());
            old.extend_from_slice(&entry.lower_len.to_le_bytes());
            old.push(entry.flags() & DIR);
        }
        old.extend_from_slice(segment.names.as_bytes());
        old.extend_from_slice(lowered.as_bytes());
        std::fs::write(&path, old).unwrap();
        let loaded = load(&path).unwrap();
        // Read from before the lowered names were shared, it shares them.
        let read = &loaded.segments[0];
        assert_eq!(read.lower, segment.lower);
        assert!(read.entries.iter().zip(&segment.entries).all(|(new, old)| read.lower(new) == segment.lower(old)));
        assert_eq!(search(&loaded, "bonk").len(), 4);
        assert!(search(&loaded, "bonk tamanho:>1kb").is_empty());
    }

    // A flood of new files while each takes 3 ms to look at (a busy disk, a
    // cloud folder): every one is recorded, the render among them. With the
    // look inside the watcher's callback, Windows' change buffer overflowed
    // and most were lost without a word (`watch_roots`).
    #[test]
    fn no_new_name_is_lost_while_the_disk_is_busy() {
        // Not under the temp folder, whose names the index skips (`churn`).
        let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..").join("target");
        let dir = tempfile::Builder::new().prefix("everything-flood").tempdir_in(&base).unwrap();
        let busy = dir.path().join("cache");
        std::fs::create_dir(&busy).unwrap();
        let fresh = Arc::new(Mutex::new(Fresh::default()));
        let watcher = watch_roots(&[dir.path().to_path_buf()], fresh.clone(), |path| {
            std::thread::sleep(Duration::from_millis(3));
            std::fs::symlink_metadata(path).ok().map(|metadata| Found::of(&metadata))
        })
        .unwrap();
        std::thread::sleep(Duration::from_millis(200));
        const FILES: usize = 3_000;
        for index in 0..FILES {
            std::fs::write(busy.join(format!("cache-{index:05}-um-nome-comprido-de-cache.bin")), b"x").unwrap();
        }
        std::fs::write(dir.path().join("Render final.mp4"), b"video").unwrap();
        let recorded = || lock(&fresh).table.entries.len();
        let until = Instant::now() + Duration::from_secs(60);
        while recorded() < FILES + 1 && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(100));
        }
        drop(watcher);
        let paths = lock(&fresh).table.paths.clone();
        assert!(paths.iter().any(|path| path.ends_with("Render final.mp4")), "the render was lost");
        assert_eq!(paths.len(), FILES + 1, "names lost in the flood");
    }

    // More new names than the change buffer holds between two reads: the
    // watch says names were lost, so the index is walked again, instead of
    // the silence `notify` gave (pass 26). The report is slowed so the
    // writes outrun the reads, the way a busy disk does.
    #[test]
    fn a_flood_past_the_buffer_is_reported_as_lost() {
        let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..").join("target");
        let dir = tempfile::Builder::new().prefix("everything-overflow").tempdir_in(&base).unwrap();
        let lost = Arc::new(AtomicBool::new(false));
        let watch = drive_watch::DriveWatch::start(&[dir.path().to_path_buf()], 1024, {
            let lost = lost.clone();
            move |change| match change {
                drive_watch::Change::Appeared(_) => std::thread::sleep(Duration::from_millis(5)),
                drive_watch::Change::Lost(_) => lost.store(true, Ordering::SeqCst),
            }
        })
        .unwrap();
        std::thread::sleep(Duration::from_millis(200));
        for index in 0..2_000 {
            std::fs::write(dir.path().join(format!("flood-{index:05}-um-nome-comprido.bin")), b"x").unwrap();
        }
        let until = Instant::now() + Duration::from_secs(20);
        while !lost.load(Ordering::SeqCst) && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(50));
        }
        drop(watch);
        assert!(lost.load(Ordering::SeqCst), "the overflow went unreported");
    }

    // 32 bytes a name (pass 32): 40 cost 20 MB more on a C: of 2.5 million.
    // Size and flags still read back what was put in.
    #[test]
    fn an_entry_is_32_bytes_and_keeps_what_it_was_given() {
        assert_eq!(std::mem::size_of::<Entry>(), 32);
        let big = 5 * 1024 * 1024 * 1024 + 7;
        let mut entry = Entry::new(big, 0, NO_PARENT, 0, 0, 0, 765, 765, DIR | SAME);
        assert_eq!(entry.size(), big);
        assert_eq!(entry.name_len(), 765);
        assert_eq!(entry.flags(), DIR | SAME);
        entry.set_flag(NOISE);
        assert_eq!(entry.flags(), DIR | SAME | NOISE);
        assert_eq!(entry.name_len(), 765);
        assert_eq!(Entry::new(UNKNOWN_SIZE, 0, 0, 0, 0, 0, 1, 1, 0).size(), UNKNOWN_SIZE);
    }

    #[test]
    fn lost_names_call_for_a_walk_only_after_the_index_has_aged() {
        let now = SystemTime::now();
        let old = now - Duration::from_secs(60 * 60);
        let young = now - Duration::from_secs(30);
        assert!(lost_since(Some(now), old, false));
        assert!(!lost_since(Some(now), young, false), "a fresh index waits");
        assert!(!lost_since(None, old, false));
        assert!(!lost_since(Some(old - Duration::from_secs(1)), old, false), "lost before the walk");
        assert!(lost_since(Some(now), now - Duration::from_secs(3 * 60), true));
        assert!(!lost_since(Some(now), now - Duration::from_secs(3 * 60), false));
    }

    #[test]
    fn what_the_watcher_saw_is_found_once() {
        let index = detailed();
        let fresh = Mutex::new(Fresh::default());
        lock(&fresh).record("C:\\Users\\SFX\\Bonk Remix.wav".into(), found(false, KB, 0));
        lock(&fresh).record("C:\\Users\\SFX\\Bonk.wav".into(), found(false, KB, 0));
        let query = Query::parse_at("bonk remix", "", now()).unwrap();
        let hits = gather(Some(&index), None, Some(&fresh), &query, &AtomicBool::new(false));
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].1, "C:\\Users\\SFX\\Bonk Remix.wav");
        let query = Query::parse_at("bonk ext:wav", "", now()).unwrap();
        let hits = gather(Some(&index), None, Some(&fresh), &query, &AtomicBool::new(false));
        assert_eq!(hits.iter().filter(|(_, path, _)| path == "C:\\Users\\SFX\\Bonk.wav").count(), 1);
        lock(&fresh).retain(|path, _| !path.ends_with("Remix.wav"));
        assert_eq!(lock(&fresh).table.paths, ["C:\\Users\\SFX\\Bonk.wav"]);
        assert!(churn("c:\\users\\a\\appdata\\local\\temp\\x.wav"));
        assert!(!churn("c:\\users\\a\\desktop\\x.wav"));
    }

    // cargo test -p prime-files-pages --release letter_mask_speed -- --ignored --nocapture
    #[test]
    #[ignore]
    fn letter_mask_speed() {
        let words = ["render", "final", "bonk", "projeto", "audio", "cena", "take", "export", "img", "backup", "v2"];
        let mut table = Segment::empty();
        let drive = table.add(NO_PARENT, "C:", found(true, 0, 1));
        let mut seed = 7u64;
        for index in 0..2_000_000u32 {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            let first = words[(seed >> 33) as usize % words.len()];
            let second = words[(seed >> 45) as usize % words.len()];
            table.add(drive, &format!("{first}_{second}_{index}.dat"), found(false, 1, 1));
        }
        let index = Index { segments: vec![Arc::new(table)], built: SystemTime::now() };
        for text in ["zq", "bonk render", "xyz"] {
            let mut query = Query::parse_at(text, "", now()).unwrap();
            query.fuzzy = None;
            let started = Instant::now();
            let with = gather(Some(&index), None, None, &query, &AtomicBool::new(false)).len();
            let masked = started.elapsed();
            query.mask = 0;
            let started = Instant::now();
            let without = gather(Some(&index), None, None, &query, &AtomicBool::new(false)).len();
            let plain = started.elapsed();
            assert_eq!(with, without);
            println!("{text:>12}: {with} hits, with mask {masked:?}, without {plain:?}");
        }
    }

    // PRIME_FILES_WALK_ROOT=C:\\ cargo test -p prime-files-pages --release walk_speed -- --ignored --nocapture
    // Each run reads the same folders, so after the first they come from
    // the system's cache: this compares the listing's own cost, not the disk's.
    #[test]
    #[ignore]
    fn walk_speed() {
        let root = std::env::var("PRIME_FILES_WALK_ROOT").unwrap_or_else(|_| "C:\\Users".into());
        let runs: [(&str, fn(&Path, &mut Vec<Listed>), usize); 5] = [
            ("warm-up", platform::list, 32),
            ("std, 12", list_std, 12),
            ("large fetch, 12", platform::list, 12),
            ("large fetch, 32", platform::list, 32),
            ("large fetch, 64", platform::list, 64),
        ];
        for (label, list, workers) in runs {
            let started = Instant::now();
            let table = Arc::new(Mutex::new(Segment::empty()));
            let segment = walk_drive(&root, table, Arc::new(AtomicUsize::new(0)), workers, list, &mut |_| {});
            let elapsed = started.elapsed();
            println!(
                "{label:>16}: {} names in {elapsed:?} ({:.0} k/s)",
                segment.entries.len(),
                segment.entries.len() as f64 / elapsed.as_secs_f64() / 1000.0
            );
        }
    }

    #[test]
    fn the_new_listing_reads_what_the_standard_one_does() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.wav"), [0u8; 1234]).unwrap();
        std::fs::create_dir(dir.path().join("pasta com espaço")).unwrap();
        std::fs::write(dir.path().join("pasta com espaço").join("ção.txt"), b"x").unwrap();
        let read = |list: fn(&Path, &mut Vec<Listed>)| {
            let mut out = Vec::new();
            list(dir.path(), &mut out);
            let mut seen: Vec<(String, bool, u64, bool)> =
                out.into_iter().map(|entry| (entry.name, entry.found.dir, entry.found.size, entry.found.modified > 0)).collect();
            seen.sort();
            seen
        };
        assert_eq!(read(platform::list), read(list_std));
        assert_eq!(read(platform::list), [("a.wav".to_string(), false, 1234, true), ("pasta com espaço".to_string(), true, 0, true)]);
    }

    #[test]
    fn a_walk_cut_short_is_kept_searchable_and_walked_again() {
        let whole = detailed();
        let mut partial = Segment::empty();
        let drive = partial.add(NO_PARENT, "D:", found(true, 0, 1));
        partial.add(drive, "Bonk Remix.wav", found(false, KB, 1));
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("everything.idx");
        save_segments(SystemTime::UNIX_EPOCH, &[&*whole.segments[0], &partial], &path).unwrap();
        let loaded = load(&path).unwrap();
        assert!(loaded.segments[0].complete);
        assert!(!loaded.segments[1].complete);
        assert!(loaded.stale());
        assert!(search(&loaded, "remix").contains(&"D:\\Bonk Remix.wav".to_string()));
        assert!(!whole.stale());
    }

    #[test]
    fn highlighting_skips_the_filters() {
        assert_eq!(highlight_term("bonk ext:wav tamanho:>1mb"), "bonk");
        assert_eq!(highlight_term("\"big bonk\" -remix"), "big bonk");
    }

    #[test]
    fn wildcards_cover_the_whole_name() {
        let pattern: Vec<char> = "k?ck*.wav".chars().collect();
        assert!(wildcard(&pattern, "kick 01.wav"));
        assert!(!wildcard(&pattern, "kick 01.wav.bak"));
        assert!(wildcard(&"*".chars().collect::<Vec<_>>(), ""));
    }
}
