//! Unix stage identity and exclusive cooperative ownership.
//! The caller supplies a transfer-owned directory and authentic journal.
//! Advisory locks coordinate Prime Files instances, not arbitrary writers.

use std::{fs::File, io, os::unix::fs::MetadataExt, path::Path};
use super::{
    transfer_admission::{VolumeObservation, VolumeRelation, compare_volume},
    verified_resume::verify_resume_prefix_cancellable,
};
use rustix::fs::{self, Mode, OFlags};

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

/// Native file identity within one current attachment. Not a durable
/// filesystem identity across a reboot, remount or inode reuse.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EntryId(u64, u64);

fn identity(file: &File) -> io::Result<EntryId> {
    let m = file.metadata()?;
    if !m.is_file() {
        return Err(invalid("stage/source must be a regular file"));
    }
    Ok(EntryId(m.dev(), m.ino()))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct SourceVersion {
    entry: EntryId,
    length: u64,
    modified: (i64, i64),
    changed: (i64, i64),
}

fn source_version(file: &File) -> io::Result<SourceVersion> {
    let m = file.metadata()?;
    if !m.is_file() {
        return Err(invalid("source must be a regular file"));
    }
    Ok(SourceVersion {
        entry: EntryId(m.dev(), m.ino()),
        length: m.len(),
        modified: (m.mtime(), m.mtime_nsec()),
        changed: (m.ctime(), m.ctime_nsec()),
    })
}

/// A cooperatively exclusive regular-file stage. The caller must independently
/// retain the owning directory, volume and journal; no path is removed on drop.
pub struct OwnedStage {
    file: File,
}

impl OwnedStage {
    /// Claim a new regular file with a non-replacing, no-follow open.
    pub fn create(path: &Path) -> io::Result<Self> {
        let fd = fs::open(path, OFlags::RDWR | OFlags::CREATE | OFlags::EXCL
            | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC, Mode::RUSR | Mode::WUSR)?;
        let file = File::from(fd);
        identity(&file)?;
        file.try_lock().map_err(io::Error::from)?;
        Ok(Self { file })
    }

    /// Reopen a known transfer-owned stage without truncating it. The
    /// expected identity must come from the authenticated owning journal.
    /// Reattachment must be independently qualified before this call.
    pub fn reopen(path: &Path, expected: EntryId) -> io::Result<Self> {
        let fd = fs::open(path, OFlags::RDWR | OFlags::NOFOLLOW
            | OFlags::NONBLOCK | OFlags::CLOEXEC, Mode::empty())?;
        let file = File::from(fd);
        if identity(&file)? != expected {
            return Err(invalid("stage identity changed"));
        }
        file.try_lock().map_err(io::Error::from)?;
        if identity(&file)? != expected {
            return Err(invalid("stage identity changed while locking"));
        }
        Ok(Self { file })
    }

    /// Read the actual native file identity through the owned handle.
    pub fn identity(&self) -> io::Result<EntryId> {
        identity(&self.file)
    }
}

/// Publication is irreversible once the atomic rename succeeds. Never
/// report an ordinary failed copy if only the directory flush failed.
#[cfg(target_os = "linux")]
#[derive(Debug)]
pub enum PublishReceipt {
    /// Both affected directories were flushed after the rename.
    Durable,
    /// The name was published, but crash durability is not confirmed.
    PublishedNotDurable(io::Error),
}

/// In-memory journal binding for a source version, stage and destination
/// attachment. Persistence and reattachment requalification are caller
/// responsibilities, not implemented by this type.
pub struct ResumeBinding {
    hints: Option<CopyPathHints>,
    target: Option<CopyTarget>,
    source: SourceVersion,
    stage: EntryId,
    volume: VolumeObservation,
}

#[derive(Debug, PartialEq, Eq)]
struct CopyPathHints {
    source: std::path::PathBuf,
    destination: std::path::PathBuf,
}

fn path_hint_bytes(path: &Path) -> io::Result<&[u8]> {
    use std::os::unix::ffi::OsStrExt;
    let bytes=path.as_os_str().as_bytes();
    if !path.is_absolute() || bytes.is_empty() || bytes.len()>4096 || bytes.contains(&0) {
        return Err(invalid("invalid absolute copy path hint"));
    }
    Ok(bytes)
}

#[derive(Debug, PartialEq, Eq)]
struct CopyTarget {
    stage_dir: EntryId,
    stage_name: Vec<u8>,
    destination_dir: EntryId,
    destination_name: Vec<u8>,
}

fn directory_id(file: &File) -> io::Result<EntryId> {
    let m = file.metadata()?;
    if !m.is_dir() { return Err(invalid("expected held directory")); }
    Ok(EntryId(m.dev(), m.ino()))
}

fn leaf_bytes(name: &std::ffi::OsStr) -> io::Result<Vec<u8>> {
    use std::{os::unix::ffi::OsStrExt, path::Component};
    let mut pieces = Path::new(name).components();
    let bytes = name.as_bytes();
    if !matches!(pieces.next(), Some(Component::Normal(part)) if part == name)
        || pieces.next().is_some() || bytes.is_empty() || bytes.len() > 255 || bytes.contains(&0) {
        return Err(invalid("invalid copy leaf"));
    }
    Ok(bytes.to_vec())
}

impl CopyTarget {
    fn capture(stage_dir: &File, stage_name: &std::ffi::OsStr, destination_dir: &File,
        destination_name: &std::ffi::OsStr) -> io::Result<Self> {
        Ok(Self { stage_dir: directory_id(stage_dir)?, stage_name: leaf_bytes(stage_name)?,
            destination_dir: directory_id(destination_dir)?, destination_name: leaf_bytes(destination_name)? })
    }
}

impl ResumeBinding {
    /// Bind actual open handles and a fresh provider volume observation.
    pub fn capture(source: &File, stage: &OwnedStage, volume: VolumeObservation) -> io::Result<Self> {
        let source = source_version(source)?;
        let stage = stage.identity()?;
        if source.entry == stage || compare_volume(&volume, &volume) != VolumeRelation::SameAttachment {
            return Err(invalid("invalid source, stage or volume binding"));
        }
        Ok(Self { hints: None, target: None, source, stage, volume })
    }

    /// Verify the identity and byte prefix of a locked stage. Both file
    /// cursors are positioned for append on success. Remount recovery needs
    /// a separate qualification path; never identify a volume by path alone.
    pub fn verify(&self, source: &mut File, stage: &mut OwnedStage,
        current_volume: &VolumeObservation, should_stop: impl FnMut() -> bool) -> io::Result<u64> {
        if compare_volume(&self.volume, current_volume) != VolumeRelation::SameAttachment
            || source_version(source)? != self.source
            || stage.identity()? != self.stage
            || self.source.entry == self.stage {
            return Err(invalid("source, stage or attachment changed"));
        }
        let offset = verify_resume_prefix_cancellable(source, &mut stage.file, self.source.length, should_stop)?;
        if source_version(source)? != self.source || stage.identity()? != self.stage {
            return Err(invalid("source or stage changed during verification"));
        }
        Ok(offset)
    }

    /// Bind the actual Linux destination stage, not a caller-invented volume
    /// or the spelling of its parent path.
    #[cfg(target_os = "linux")]
    pub fn capture_linux(source: &File, stage: &OwnedStage, host: &str) -> io::Result<Self> {
        let volume = super::transfer_admission::observe_linux_attachment(&stage.file, host)?;
        Self::capture(source, stage, volume)
    }

    /// Capture the exact selected publication target in the immutable copy journal.
    /// The stage directory is allocated privately by the caller for this copy.
    #[cfg(target_os = "linux")]
    pub fn capture_copy_linux(source: &File, stage: &OwnedStage, stage_dir: &File,
        stage_name: &std::ffi::OsStr, destination_dir: &File,
        destination_name: &std::ffi::OsStr, host: &str) -> io::Result<Self> {
        use super::transfer_admission::observe_linux_attachment;
        let mut binding = Self::capture_linux(source, stage, host)?;
        let target = CopyTarget::capture(stage_dir, stage_name, destination_dir, destination_name)?;
        for dir in [stage_dir, destination_dir] {
            if compare_volume(&binding.volume, &observe_linux_attachment(dir, host)?) != VolumeRelation::SameAttachment {
                return Err(invalid("copy target attachment mismatch"));
            }
        }
        let named = File::from(fs::openat(stage_dir, stage_name,
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC, Mode::empty())?);
        if identity(&named)? != binding.stage { return Err(invalid("copy stage name mismatch")); }
        binding.target = Some(target);
        Ok(binding)
    }

    /// Complete a same-attachment Linux stage. It remains private and is
    /// never published by this method. The caller must still qualify the
    /// destination and atomically publish without clobbering a new arrival.
    #[cfg(target_os = "linux")]
    pub fn resume_linux(&self, source: &mut File, stage: &mut OwnedStage, host: &str,
        should_stop: impl FnMut() -> bool) -> io::Result<u64> {
        self.resume_linux_progress(source, stage, host, should_stop, |_,_| {})
    }

    #[cfg(target_os = "linux")]
    fn resume_linux_progress(&self, source: &mut File, stage: &mut OwnedStage, host: &str,
        should_stop: impl FnMut() -> bool, progress: impl FnMut(u64,u64)) -> io::Result<u64> {
        let current = super::transfer_admission::observe_linux_attachment(&stage.file, host)?;
        let bytes = self.append_verified_progress(source, stage, &current, should_stop, progress)?;
        let after = super::transfer_admission::observe_linux_attachment(&stage.file, host)?;
        if compare_volume(&current, &after) != VolumeRelation::SameAttachment {
            return Err(invalid("attachment changed during resume"));
        }
        Ok(bytes)
    }

    // Verify before writing; bounded append; flush; verify the complete
    // stage against the still-bound source. No truncation or destination
    // publication. A cancelled copy retains only its actual partial data,
    // whose prefix is verified afresh on a subsequent attempt.
    #[cfg(test)]
    fn append_verified(&self, source: &mut File, stage: &mut OwnedStage,
        volume: &VolumeObservation, should_stop: impl FnMut() -> bool) -> io::Result<u64> {
        self.append_verified_progress(source, stage, volume, should_stop, |_,_| {})
    }

    #[cfg(any(target_os = "linux", test))]
    fn append_verified_progress(&self, source: &mut File, stage: &mut OwnedStage,
        volume: &VolumeObservation, mut should_stop: impl FnMut() -> bool,
        mut progress: impl FnMut(u64,u64)) -> io::Result<u64> {
        use std::io::{Read, Write};
        use super::verified_resume::VERIFY_BLOCK_BYTES;
        let offset = self.verify(source, stage, volume, &mut should_stop)?;
        let mut remaining = self.source.length - offset;
        progress(offset, self.source.length);
        if remaining != 0 {
            let mut buffer = vec![0u8; VERIFY_BLOCK_BYTES];
            while remaining != 0 {
                if should_stop() {
                    stage.file.sync_data()?;
                    return Err(io::Error::new(io::ErrorKind::Interrupted, "resume append cancelled"));
                }
                let count = remaining.min(VERIFY_BLOCK_BYTES as u64) as usize;
                source.read_exact(&mut buffer[..count])?;
                stage.file.write_all(&buffer[..count])?;
                remaining -= count as u64;
                progress(self.source.length - remaining, self.source.length);
            }
        }
        stage.file.sync_all()?;
        let verified = self.verify(source, stage, volume, &mut should_stop)?;
        if verified != self.source.length {
            return Err(invalid("completed stage length differs from source"));
        }
        Ok(verified)
    }

    /// Publish a complete verified private stage under one unoccupied name.
    /// Both directory handles must be independently owned/selected by the
    /// caller. The stage directory must be private to the transfer; locking
    /// coordinates cooperating writers, not arbitrary hostile processes.
    /// No copy fallback or replacement is attempted. Final metadata policy
    /// (attributes/timestamps) is the copy orchestrator's responsibility.
    #[cfg(target_os = "linux")]
    pub fn publish_linux(&self, source: &mut File, stage: &mut OwnedStage,
        stage_dir: &File, stage_name: &std::ffi::OsStr,
        destination_dir: &File, destination_name: &std::ffi::OsStr,
        host: &str, mut should_stop: impl FnMut() -> bool) -> io::Result<PublishReceipt> {
        use std::path::Component;
        use rustix::fs::{RenameFlags, renameat_with, openat};
        use super::transfer_admission::observe_linux_attachment;
        let leaf = |name: &std::ffi::OsStr| {
            let mut pieces = Path::new(name).components();
            matches!(pieces.next(), Some(Component::Normal(part)) if part == name)
                && pieces.next().is_none()
        };
        if !leaf(stage_name) || !leaf(destination_name)
            || !stage_dir.metadata()?.is_dir() || !destination_dir.metadata()?.is_dir() {
            return Err(invalid("publication requires held directories and single entry names"));
        }
        if let Some(target) = &self.target {
            if &CopyTarget::capture(stage_dir, stage_name, destination_dir, destination_name)? != target {
                return Err(invalid("copy publication target differs from journal"));
            }
        }
        let current = observe_linux_attachment(&stage.file, host)?;
        for dir in [stage_dir, destination_dir] {
            if compare_volume(&current, &observe_linux_attachment(dir, host)?) != VolumeRelation::SameAttachment {
                return Err(invalid("publication directories are not on the same attachment"));
            }
        }
        // Ensure the completed content is durable before its name is moved.
        // The final verification independently detects source/version changes.
        stage.file.sync_all()?;
        if self.verify(source, stage, &current, &mut should_stop)? != self.source.length {
            return Err(invalid("cannot publish an incomplete stage"));
        }
        let named = File::from(openat(stage_dir, stage_name,
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC, Mode::empty())?);
        if identity(&named)? != self.stage || identity(&stage.file)? != self.stage {
            return Err(invalid("stage entry no longer names the owned file"));
        }
        if should_stop() {
            return Err(io::Error::new(io::ErrorKind::Interrupted, "publication cancelled"));
        }
        renameat_with(stage_dir, stage_name, destination_dir, destination_name, RenameFlags::NOREPLACE)?;
        // After this point the name is published. Attempt both flushes even
        // if one fails; communicate that distinction to the orchestrator.
        let stage_flush = stage_dir.sync_all();
        let dest_flush = destination_dir.sync_all();
        match stage_flush.and(dest_flush) {
            Ok(()) => Ok(PublishReceipt::Durable),
            Err(error) => Ok(PublishReceipt::PublishedNotDurable(error)),
        }
    }

    /// The stage identity for a subsequent open on the same attachment.
    pub fn stage_identity(&self) -> EntryId { self.stage }
}

// The existing transactional host KV is reused; this is not a new store.
// Journal values are owner-local records, not remotely supplied authority.
const JOURNAL_MAGIC: &[u8; 4] = b"PRJ1";
const COPY_JOURNAL_MAGIC: &[u8; 4] = b"PRJ2";
const PATH_JOURNAL_MAGIC: &[u8; 4] = b"PRJ3";
const MAX_PATH_RECORD: usize = 16_384;
const MAX_TOKEN: usize = 512;
const MAX_RECORD: usize = 4096;

fn journal_key(id: &str) -> io::Result<prime_files_store::KvKey> {
    if id.is_empty() || id.len() > 128 || !id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_') {
        return Err(invalid("invalid transfer journal id"));
    }
    prime_files_store::KvKey::new("transfer_resume", id).map_err(io::Error::other)
}
fn encode_token(out: &mut Vec<u8>, token: &str) -> io::Result<()> {
    if token.trim().is_empty() || token.len() > MAX_TOKEN {
        return Err(invalid("invalid journal token"));
    }
    out.extend_from_slice(&(token.len() as u16).to_le_bytes());
    out.extend_from_slice(token.as_bytes());
    Ok(())
}
fn read_token(input: &mut &[u8]) -> io::Result<String> {
    let len = u16::from_le_bytes(take::<2>(input)?) as usize;
    if len == 0 || len > MAX_TOKEN || input.len() < len {
        return Err(invalid("invalid journal token length"));
    }
    let (prefix, suffix) = input.split_at(len);
    *input = suffix;
    let value = std::str::from_utf8(prefix).map_err(|_| invalid("invalid journal token UTF-8"))?;
    if value.trim().is_empty() {
        return Err(invalid("empty journal token"));
    }
    Ok(value.to_owned())
}
fn take<const N: usize>(input: &mut &[u8]) -> io::Result<[u8; N]> {
    if input.len() < N { return Err(invalid("truncated journal")); }
    let (prefix, suffix) = input.split_at(N);
    *input = suffix;
    prefix.try_into().map_err(|_| invalid("truncated journal"))
}

impl ResumeBinding {
    /// Persist the immutable binding into the caller's trusted host store.
    /// The caller owns the stage directory and allocates unique serialized
    /// transfer IDs. Do not overwrite a different binding for an existing ID.
    pub fn persist(&self, store: &dyn prime_files_store::KvStore, id: &str) -> io::Result<()> {
        let key = journal_key(id)?;
        let mut out = Vec::with_capacity(256);
        out.extend_from_slice(if self.hints.is_some() { PATH_JOURNAL_MAGIC }
            else if self.target.is_some() { COPY_JOURNAL_MAGIC } else { JOURNAL_MAGIC });
        for value in [self.source.entry.0, self.source.entry.1, self.source.length,
            self.source.modified.0 as u64, self.source.modified.1 as u64,
            self.source.changed.0 as u64, self.source.changed.1 as u64,
            self.stage.0, self.stage.1] {
            out.extend_from_slice(&value.to_le_bytes());
        }
        for token in [id, &self.volume.host, &self.volume.filesystem, &self.volume.boot, &self.volume.attachment] {
            encode_token(&mut out, token)?;
        }
        if let Some(target) = &self.target {
            for n in [target.stage_dir.0, target.stage_dir.1, target.destination_dir.0, target.destination_dir.1] {
                out.extend_from_slice(&n.to_le_bytes());
            }
            for name in [&target.stage_name, &target.destination_name] {
                out.extend_from_slice(&(name.len() as u16).to_le_bytes());
                out.extend_from_slice(name);
            }
        }
        if let Some(hints)=&self.hints {
            if self.target.is_none() { return Err(invalid("copy path hints require target binding")); }
            for path in [&hints.source,&hints.destination] {
                let bytes=path_hint_bytes(path)?;
                out.extend_from_slice(&(bytes.len() as u16).to_le_bytes());
                out.extend_from_slice(bytes);
            }
        }
        if let Some(existing) = store.get(&key).map_err(io::Error::other)? {
            return if existing == out { Ok(()) } else { Err(invalid("transfer id already binds a different stage")) };
        }
        store.put(&key, &out).map_err(io::Error::other)
    }

    /// Recover only record metadata. A recovered record does not confer file
    /// access: reopen must prove native identity and verify source, attachment,
    /// and actual stage content before any append.
    pub fn recover(store: &dyn prime_files_store::KvStore, id: &str) -> io::Result<Option<Self>> {
        let key = journal_key(id)?;
        let Some(record) = store.get(&key).map_err(io::Error::other)? else { return Ok(None) };
        if record.len() > MAX_PATH_RECORD { return Err(invalid("oversized journal")); }
        let mut input = record.as_slice();
        let magic = take::<4>(&mut input)?;
        if &magic != JOURNAL_MAGIC && &magic != COPY_JOURNAL_MAGIC && &magic != PATH_JOURNAL_MAGIC {
            return Err(invalid("unknown journal version"));
        }
        if &magic != PATH_JOURNAL_MAGIC && record.len()>MAX_RECORD { return Err(invalid("oversized journal")); }
        let mut n = || -> io::Result<u64> { Ok(u64::from_le_bytes(take::<8>(&mut input)?)) };
        let source = SourceVersion {
            entry: EntryId(n()?, n()?), length: n()?,
            modified: (n()? as i64, n()? as i64), changed: (n()? as i64, n()? as i64),
        };
        let stage = EntryId(n()?, n()?);
        if read_token(&mut input)? != id { return Err(invalid("journal transfer mismatch")); }
        let volume = VolumeObservation { host: read_token(&mut input)?, filesystem: read_token(&mut input)?,
            boot: read_token(&mut input)?, attachment: read_token(&mut input)? };
        let target = if &magic == COPY_JOURNAL_MAGIC || &magic == PATH_JOURNAL_MAGIC {
            use std::os::unix::ffi::OsStrExt;
            let mut n = || -> io::Result<u64> { Ok(u64::from_le_bytes(take::<8>(&mut input)?)) };
            let stage_dir = EntryId(n()?, n()?);
            let destination_dir = EntryId(n()?, n()?);
            let mut name = || -> io::Result<Vec<u8>> {
                let len = u16::from_le_bytes(take::<2>(&mut input)?) as usize;
                if len == 0 || len > 255 || input.len() < len { return Err(invalid("invalid journal leaf length")); }
                let (bytes, rest) = input.split_at(len);
                input = rest;
                leaf_bytes(std::ffi::OsStr::from_bytes(bytes))
            };
            Some(CopyTarget { stage_dir, destination_dir, stage_name: name()?, destination_name: name()? })
        } else { None };
        let hints = if &magic == PATH_JOURNAL_MAGIC {
            use std::os::unix::ffi::OsStrExt;
            let mut path=|| -> io::Result<std::path::PathBuf> {
                let len=u16::from_le_bytes(take::<2>(&mut input)?) as usize;
                if len==0 || len>4096 || input.len()<len { return Err(invalid("invalid path hint length")); }
                let (bytes,rest)=input.split_at(len);
                input=rest;
                let p=Path::new(std::ffi::OsStr::from_bytes(bytes));
                path_hint_bytes(p)?;
                Ok(p.to_path_buf())
            };
            Some(CopyPathHints {source:path()?,destination:path()?})
        } else {None};
        if !input.is_empty() || source.entry == stage
            || compare_volume(&volume, &volume) != VolumeRelation::SameAttachment {
            return Err(invalid("invalid journal binding"));
        }
        Ok(Some(Self { hints, target, source, stage, volume }))
    }
}

/// Result of an explicitly requested same-attachment staged copy.
#[cfg(target_os = "linux")]
#[derive(Debug)]
pub enum CopyJobOutcome {
    /// The verified private prefix and journal are retained for explicit resume.
    Paused,
    /// The selected name is published, durable, and its journal removed.
    Published,
    /// Publication happened; never retry as a failed ordinary copy.
    PublishedNeedsAttention(io::Error),
}

#[cfg(target_os = "linux")]
fn copy_stage_dir_name(id: &str) -> io::Result<String> {
    journal_key(id)?;
    Ok(format!(".prime-files-resume-{id}"))
}

#[cfg(target_os = "linux")]
fn open_private_stage_dir(destination: &File, leaf: &str) -> io::Result<File> {
    let dir = File::from(fs::openat(destination, leaf,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC, Mode::empty())?);
    if dir.metadata()?.mode() & 0o077 != 0 {
        return Err(invalid("copy stage directory is not private"));
    }
    Ok(dir)
}

/// Allocate a private stage and persist its exact source and selected target.
/// The owner-local store must be exclusively opened by this application.
/// IDs are allocated once by the copy coordinator and never reused across jobs.
/// Ordinary fast, sparse, recursive and move paths do not use this function.
#[cfg(target_os = "linux")]
pub fn prepare_copy_linux(store: &dyn prime_files_store::KvStore, id: &str,
    source: &File, destination: &File, name: &std::ffi::OsStr, host: &str) -> io::Result<()> {
    prepare_copy_linux_hints(store,id,source,destination,name,host,None)
}

#[cfg(target_os = "linux")]
fn prepare_copy_linux_hints(store: &dyn prime_files_store::KvStore, id: &str,
    source: &File, destination: &File, name: &std::ffi::OsStr, host: &str,
    hints: Option<CopyPathHints>) -> io::Result<()> {
    use super::transfer_admission::observe_linux_attachment;
    use rustix::fs::AtFlags;
    static PREPARATION: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _guard = PREPARATION.lock().map_err(|_| io::Error::other("copy preparation mutex poisoned"))?;
    let dir_name = copy_stage_dir_name(id)?;
    leaf_bytes(name)?;
    let meta = source.metadata()?;
    source_version(source)?;
    if meta.blocks().saturating_mul(512) < meta.len() {
        return Err(invalid("sparse source requires the ordinary copy path"));
    }
    observe_linux_attachment(destination, host)?;
    if ResumeBinding::recover(store, id)?.is_some() {
        return Err(invalid("copy id already has a journal"));
    }
    match fs::statat(destination, name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(_) => return Err(io::Error::new(io::ErrorKind::AlreadyExists, "destination exists")),
        Err(rustix::io::Errno::NOENT) => (),
        Err(e) => return Err(e.into()),
    }
    fs::mkdirat(destination, dir_name.as_str(), Mode::RUSR | Mode::WUSR | Mode::XUSR)?;
    let dir = open_private_stage_dir(destination, &dir_name)?;
    let result = (|| {
        let file = File::from(fs::openat(&dir, "part", OFlags::RDWR | OFlags::CREATE | OFlags::EXCL
            | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC, Mode::RUSR | Mode::WUSR)?);
        identity(&file)?;
        file.try_lock().map_err(io::Error::from)?;
        let stage = OwnedStage { file };
        let mut b = ResumeBinding::capture_copy_linux(source, &stage, &dir, std::ffi::OsStr::new("part"),
            destination, name, host)?;
        b.hints=hints;
        stage.file.sync_all()?;
        dir.sync_all()?;
        destination.sync_all()?;
        b.persist(store, id)
    })();
    // A failed/ambiguous journal commit is not authority to remove data.
    // Leave the private, uniquely allocated directory for explicit inspection.
    result
}

/// Continue only a previously prepared copy ID and exact target. The caller
/// supplies the original source handle and selected destination descriptor.
/// A pause is not a cancellation of ordinary copy, nor a final publication.
#[cfg(target_os = "linux")]
pub fn continue_copy_linux(store: &dyn prime_files_store::KvStore, id: &str,
    source: &mut File, destination: &File, name: &std::ffi::OsStr,
    host: &str, should_pause: impl FnMut() -> bool) -> io::Result<CopyJobOutcome> {
    continue_copy_linux_progress(store,id,source,destination,name,host,should_pause,|_,_| {})
}

#[cfg(target_os = "linux")]
fn open_bound_copy_stage(store:&dyn prime_files_store::KvStore,id:&str,source:&File,
    destination:&File,name:&std::ffi::OsStr,host:&str) -> io::Result<(ResumeBinding,String,File,OwnedStage)> {
    use super::transfer_admission::observe_linux_attachment;
    let dir_name = copy_stage_dir_name(id)?;
    let b = ResumeBinding::recover(store, id)?.ok_or_else(|| invalid("no copy journal"))?;
    let target = b.target.as_ref().ok_or_else(|| invalid("not a copy job journal"))?;
    if directory_id(destination)? != target.destination_dir || leaf_bytes(name)? != target.destination_name
        || compare_volume(&b.volume, &observe_linux_attachment(destination,host)?) != VolumeRelation::SameAttachment {
        return Err(invalid("copy destination changed"));
    }
    let dir = open_private_stage_dir(destination, &dir_name)?;
    if CopyTarget::capture(&dir, std::ffi::OsStr::new("part"), destination, name)? != *target {
        return Err(invalid("private stage directory changed"));
    }
    let flags = OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let fd = match fs::openat(&dir,"part",OFlags::RDWR | flags,Mode::empty()) {
        // A crash after copying source permissions may leave a complete,
        // read-only stage. Verification can still publish that exact file.
        Err(rustix::io::Errno::ACCESS) => fs::openat(&dir,"part",OFlags::RDONLY | flags,Mode::empty())?,
        other => other?,
    };
    let file = File::from(fd);
    if identity(&file)? != b.stage { return Err(invalid("copy stage changed")); }
    file.try_lock().map_err(io::Error::from)?;
    if source_version(source)? != b.source {return Err(invalid("copy source changed"));}
    let stage = OwnedStage { file };
    Ok((b,dir_name,dir,stage))
}

#[cfg(target_os = "linux")]
fn continue_copy_linux_progress(store: &dyn prime_files_store::KvStore, id: &str,
    source: &mut File, destination: &File, name: &std::ffi::OsStr,
    host: &str, mut should_pause: impl FnMut() -> bool,
    progress: impl FnMut(u64,u64)) -> io::Result<CopyJobOutcome> {
    let (b, dir_name, dir, mut stage)=open_bound_copy_stage(store,id,source,destination,name,host)?;
    let target=b.target.as_ref().ok_or_else(||invalid("not a copy job journal"))?;
    match b.resume_linux_progress(source,&mut stage,host,&mut should_pause,progress) {
        Err(e) if e.kind()==io::ErrorKind::Interrupted => return Ok(CopyJobOutcome::Paused),
        Err(e) => return Err(e),
        Ok(_) => (),
    }
    // Match the ordinary Unix copy path's source permissions using held handles.
    stage.file.set_permissions(source.metadata()?.permissions())?;
    let receipt = match b.publish_linux(source,&mut stage,&dir,std::ffi::OsStr::new("part"),
        destination,name,host,&mut should_pause) {
        Err(e) if e.kind()==io::ErrorKind::Interrupted => return Ok(CopyJobOutcome::Paused),
        Err(e) => return Err(e),
        Ok(r) => r,
    };
    if let PublishReceipt::PublishedNotDurable(e) = receipt {
        return Ok(CopyJobOutcome::PublishedNeedsAttention(e));
    }
    // Only remove our empty named directory, still matching the journal;
    // never recursively clean a replacement or other file.
    let cleanup = (|| {
        let current = open_private_stage_dir(destination,&dir_name)?;
        if directory_id(&current)? != target.stage_dir { return Err(invalid("stage directory was replaced")); }
        fs::unlinkat(destination,dir_name.as_str(),fs::AtFlags::REMOVEDIR)?;
        destination.sync_all()?;
        store.delete(&journal_key(id)?).map_err(io::Error::other)
    })();
    Ok(match cleanup {
        Ok(()) => CopyJobOutcome::Published,
        Err(e) => CopyJobOutcome::PublishedNeedsAttention(e),
    })
}

#[cfg(target_os = "linux")]
fn open_copy_paths<'a>(src: &Path, dst: &'a Path) -> io::Result<(File,File,&'a std::ffi::OsStr)> {
    let name=dst.file_name().ok_or_else(||invalid("missing destination leaf"))?;
    leaf_bytes(name)?;
    let parent=dst.parent().filter(|p|!p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let source=File::from(fs::open(src,OFlags::RDONLY|OFlags::NOFOLLOW|OFlags::NONBLOCK|OFlags::CLOEXEC,Mode::empty())?);
    source_version(&source)?;
    let destination=File::from(fs::open(parent,OFlags::RDONLY|OFlags::DIRECTORY|OFlags::CLOEXEC,Mode::empty())?);
    Ok((source,destination,name))
}

/// Prepare one explicit path-based copy with the existing store and file-size
/// preflight. Source and destination are independently opened as real handles.
#[cfg(target_os = "linux")]
pub fn prepare_copy_path_linux(store: &dyn prime_files_store::KvStore,id:&str,
    src:&Path,dst:&Path,host:&str) -> io::Result<()> {
    let src=std::path::absolute(src)?;
    let dst=std::path::absolute(dst)?;
    path_hint_bytes(&src)?;
    path_hint_bytes(&dst)?;
    let (source,destination,name)=open_copy_paths(&src,&dst)?;
    super::transfer_admission::preflight_large_copy(source.metadata()?.len(),&dst)?;
    let hints=CopyPathHints {source:src.clone(),destination:dst.clone()};
    prepare_copy_linux_hints(store,id,&source,&destination,name,host,Some(hints))
}

/// Resume the exact prepared copy from the actual selected source/target.
/// Reports real verified/written bytes through the existing transfer tracker.
#[cfg(target_os = "linux")]
pub fn continue_copy_path_linux(store:&dyn prime_files_store::KvStore,id:&str,
    src:&Path,dst:&Path,host:&str,should_pause:impl FnMut()->bool) -> io::Result<CopyJobOutcome> {
    let (mut source,destination,name)=open_copy_paths(src,dst)?;
    let transfer=super::ops::transfers::Transfer::start(dst);
    continue_copy_linux_progress(store,id,&mut source,&destination,name,host,should_pause,
        |copied,total|transfer.update(copied,total))
}

/// Explicit cancellation of a prepared copy. Never removes the final
/// destination or a changed source. A publication is not a discardable stage.
#[cfg(target_os = "linux")]
pub fn discard_copy_path_linux(store:&dyn prime_files_store::KvStore,id:&str,
    src:&Path,dst:&Path,host:&str) -> io::Result<()> {
    use super::transfer_admission::observe_linux_attachment;
    let (source,destination,name)=open_copy_paths(src,dst)?;
    let (b,dir_name,dir,stage)=open_bound_copy_stage(store,id,&source,&destination,name,host)?;
    let target=b.target.as_ref().ok_or_else(||invalid("not a copy job journal"))?;
    if compare_volume(&b.volume,&observe_linux_attachment(&stage.file,host)?)!=VolumeRelation::SameAttachment {
        return Err(invalid("copy stage attachment changed"));
    }
    let named=File::from(fs::openat(&dir,"part",OFlags::RDONLY|OFlags::NOFOLLOW|OFlags::NONBLOCK|OFlags::CLOEXEC,Mode::empty())?);
    if identity(&named)?!=b.stage {return Err(invalid("copy stage name changed"));}
    let current=open_private_stage_dir(&destination,&dir_name)?;
    if directory_id(&current)?!=target.stage_dir {return Err(invalid("copy stage directory changed"));}
    fs::unlinkat(&dir,"part",fs::AtFlags::empty())?;
    dir.sync_all()?;
    // Empty-directory removal only; a replacement or extraneous entry remains.
    fs::unlinkat(&destination,dir_name.as_str(),fs::AtFlags::REMOVEDIR)?;
    destination.sync_all()?;
    store.delete(&journal_key(id)?).map_err(io::Error::other)
}

/// Owner-local display hints for one interrupted copy; not file authority.
#[derive(Debug)]
pub struct CopyJobHint {
    pub id: String,
    pub source: std::path::PathBuf,
    pub destination: std::path::PathBuf,
}

/// Existing journal discovery, without accessing the source or destination.
#[derive(Debug,Default)]
pub struct CopyJobList {
    pub jobs: Vec<CopyJobHint>,
    pub unreadable: usize,
}

impl CopyJobList {
    /// Select only a job in the chosen directory, optionally narrowed by exact
    /// copied source. Never choose silently between multiple jobs.
    pub fn select(&self,directory:&Path,source:Option<&Path>) -> io::Result<Option<&CopyJobHint>> {
        let directory=std::path::absolute(directory)?;
        let source=source.map(std::path::absolute).transpose()?;
        let mut matches=self.jobs.iter().filter(|job|
            job.destination.parent()==Some(directory.as_path())
                && source.as_ref().is_none_or(|src|*src==job.source));
        let first=matches.next();
        if matches.next().is_some() {return Err(invalid("multiple interrupted copies match"));}
        Ok(first)
    }
}

/// Read durable path hints. Unknown/legacy records do not grant access, and
/// all actual resume operations still re-verify original source and target.
pub fn list_copy_jobs(store:&dyn prime_files_store::KvStore) -> io::Result<CopyJobList> {
    let mut result=CopyJobList::default();
    for (key,_) in store.list_namespace("transfer_resume").map_err(io::Error::other)? {
        let Some(id)=key.as_str().strip_prefix("transfer_resume.") else {continue};
        match ResumeBinding::recover(store,id) {
            Ok(Some(binding)) => if let Some(hints)=binding.hints {
                result.jobs.push(CopyJobHint {id:id.to_owned(),source:hints.source,destination:hints.destination});
            },
            Ok(None) => (),
            Err(_) => result.unreadable+=1,
        }
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, io::{Read, Seek, Write}};

    fn volume() -> VolumeObservation {
        VolumeObservation { host: "host".into(), filesystem: "volume".into(), boot: "boot".into(), attachment: "mount".into() }
    }

    #[test]
    fn fresh_stage_does_not_overwrite_existing_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("stage");
        fs::write(&path, b"unowned").unwrap();
        assert!(OwnedStage::create(&path).is_err());
        assert_eq!(fs::read(path).unwrap(), b"unowned");
    }

    #[test]
    fn only_one_instance_can_own_existing_stage() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("stage");
        let first = OwnedStage::create(&path).unwrap();
        let id = first.identity().unwrap();
        assert!(OwnedStage::reopen(&path, id).is_err());
        drop(first);
        assert!(OwnedStage::reopen(&path, id).is_ok());
    }

    #[test]
    fn replaced_path_and_symbolic_link_are_not_owned() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("stage");
        let first = OwnedStage::create(&path).unwrap();
        let id = first.identity().unwrap();
        drop(first);
        let original = dir.path().join("old");
        fs::rename(&path, &original).unwrap();
        fs::write(&path, b"stranger").unwrap();
        assert!(OwnedStage::reopen(&path, id).is_err());
        assert_eq!(fs::read(&path).unwrap(), b"stranger");
        fs::remove_file(&path).unwrap();
        std::os::unix::fs::symlink(&original, &path).unwrap();
        assert!(OwnedStage::reopen(&path, id).is_err());
    }

    #[test]
    fn journal_binds_original_source_stage_and_volume() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("source");
        let dst = dir.path().join("stage");
        fs::write(&src, b"abcdef").unwrap();
        let mut source = File::open(&src).unwrap();
        let mut stage = OwnedStage::create(&dst).unwrap();
        stage.file.write_all(b"abc").unwrap();
        let receipt = ResumeBinding::capture(&source, &stage, volume()).unwrap();
        drop(stage);
        let mut stage = OwnedStage::reopen(&dst, receipt.stage).unwrap();
        assert_eq!(receipt.verify(&mut source, &mut stage, &volume(), || false).unwrap(), 3);
        let mut new_volume = volume();
        new_volume.filesystem = "other".into();
        assert!(receipt.verify(&mut source, &mut stage, &new_volume, || false).is_err());
        let mut reattached = volume();
        reattached.attachment = "different".into();
        assert!(receipt.verify(&mut source, &mut stage, &reattached, || false).is_err());
        let old_source = dir.path().join("old-source");
        fs::rename(&src, &old_source).unwrap();
        fs::write(&src, b"abcdef").unwrap();
        let mut substitute = File::open(&src).unwrap();
        assert!(receipt.verify(&mut substitute, &mut stage, &volume(), || false).is_err());
        stage.file.rewind().unwrap();
        let mut actual = Vec::new();
        stage.file.read_to_end(&mut actual).unwrap();
        assert_eq!(actual, b"abc");
    }

    #[test]
    fn durable_journal_round_trip_after_store_close() {
        use prime_files_store::{RedbKvStore, StoreLogConfig};
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("source");
        let dst = dir.path().join("stage");
        let journal = dir.path().join("state.redb");
        fs::write(&src, b"abcdef").unwrap();
        let mut source = File::open(&src).unwrap();
        let mut stage = OwnedStage::create(&dst).unwrap();
        stage.file.write_all(b"abc").unwrap();
        stage.file.sync_all().unwrap();
        let binding = ResumeBinding::capture(&source, &stage, volume()).unwrap();
        {
            let store = RedbKvStore::open(&journal, &StoreLogConfig::default()).unwrap();
            binding.persist(&store, "test_transfer").unwrap();
        }
        drop(stage);
        let store = RedbKvStore::open(&journal, &StoreLogConfig::default()).unwrap();
        let recovered = ResumeBinding::recover(&store, "test_transfer").unwrap().unwrap();
        assert!(ResumeBinding::recover(&store, "absent").unwrap().is_none());
        let mut stage = OwnedStage::reopen(&dst, recovered.stage_identity()).unwrap();
        assert_eq!(recovered.verify(&mut source, &mut stage, &volume(), || false).unwrap(), 3);
        assert!(ResumeBinding::recover(&store, "bad/id").is_err());
    }

    #[test]
    fn durable_journal_rejects_unrecognized_truncated_and_oversize_records() {
        use prime_files_store::{RedbKvStore, StoreLogConfig, KvStore, KvKey};
        let store = RedbKvStore::open_in_memory(&StoreLogConfig::default()).unwrap();
        let key = KvKey::new("transfer_resume", "fixture").unwrap();
        for broken in [b"invalid".to_vec(), b"PRJ1".to_vec(), vec![0; 5000]] {
            store.put(&key, &broken).unwrap();
            assert!(ResumeBinding::recover(&store, "fixture").is_err());
        }
    }

    #[test]
    fn durable_journal_rejects_rebinding_and_cross_key_replay() {
        use prime_files_store::{RedbKvStore, StoreLogConfig, KvStore, KvKey};
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("source");
        fs::write(&src, b"abcdef").unwrap();
        let source = File::open(&src).unwrap();
        let a = OwnedStage::create(&dir.path().join("a")).unwrap();
        let b = OwnedStage::create(&dir.path().join("b")).unwrap();
        let first = ResumeBinding::capture(&source, &a, volume()).unwrap();
        let second = ResumeBinding::capture(&source, &b, volume()).unwrap();
        let store = RedbKvStore::open_in_memory(&StoreLogConfig::default()).unwrap();
        first.persist(&store, "fixture").unwrap();
        first.persist(&store, "fixture").unwrap();
        assert!(second.persist(&store, "fixture").is_err());
        let record = store.get(&KvKey::new("transfer_resume", "fixture").unwrap()).unwrap().unwrap();
        store.put(&KvKey::new("transfer_resume", "other").unwrap(), &record).unwrap();
        assert!(ResumeBinding::recover(&store, "other").is_err());
        assert_eq!(ResumeBinding::recover(&store, "fixture").unwrap().unwrap().stage_identity(), a.identity().unwrap());
    }

    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "requires a local UUID-backed filesystem and Linux unique mount IDs; run in host qualification"]
    fn real_linux_partial_resumes_after_journal_reopen() {
        use prime_files_store::{RedbKvStore, StoreLogConfig};
        let dir = tempfile::tempdir_in(std::env::current_dir().unwrap()).unwrap();
        let src = dir.path().join("source");
        let dst = dir.path().join("stage");
        let journal = dir.path().join("state.redb");
        let bytes: Vec<u8> = (0..700_003).map(|i| (i % 251) as u8).collect();
        fs::write(&src, &bytes).unwrap();
        let mut source = File::open(&src).unwrap();
        let mut stage = OwnedStage::create(&dst).unwrap();
        stage.file.write_all(&bytes[..17]).unwrap();
        stage.file.sync_all().unwrap();
        let binding = ResumeBinding::capture_linux(&source, &stage, "local-test-host").unwrap();
        {
            let store = RedbKvStore::open(&journal, &StoreLogConfig::default()).unwrap();
            binding.persist(&store, "native_resume").unwrap();
        }
        drop(stage);
        let store = RedbKvStore::open(&journal, &StoreLogConfig::default()).unwrap();
        let binding = ResumeBinding::recover(&store, "native_resume").unwrap().unwrap();
        let mut stage = OwnedStage::reopen(&dst, binding.stage_identity()).unwrap();
        assert!(binding.resume_linux(&mut source, &mut stage, "wrong-host", || false).is_err());
        assert_eq!(fs::read(&dst).unwrap(), bytes[..17]);
        assert_eq!(binding.resume_linux(&mut source, &mut stage, "local-test-host", || false).unwrap(), bytes.len() as u64);
        assert_eq!(fs::read(&dst).unwrap(), bytes);
        assert_eq!(fs::read(&src).unwrap(), bytes);
    }

    #[test]
    fn resume_append_rejects_corruption_and_preserves_cancellable_prefix() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("source");
        let dst = dir.path().join("stage");
        let bytes = vec![17; super::super::verified_resume::VERIFY_BLOCK_BYTES * 3 + 7];
        fs::write(&src, &bytes).unwrap();
        let mut source = File::open(&src).unwrap();
        let mut stage = OwnedStage::create(&dst).unwrap();
        stage.file.write_all(b"x").unwrap();
        let binding = ResumeBinding::capture(&source, &stage, volume()).unwrap();
        assert!(binding.append_verified(&mut source, &mut stage, &volume(), || false).is_err());
        assert_eq!(fs::read(&dst).unwrap(), b"x");
        stage.file.set_len(0).unwrap();
        stage.file.rewind().unwrap();
        stage.file.write_all(&bytes[..17]).unwrap();
        let mut checks = 0;
        let error = binding.append_verified(&mut source, &mut stage, &volume(), || {
            checks += 1;
            checks >= 5
        }).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::Interrupted);
        let partial = fs::read(&dst).unwrap();
        assert!(partial.len() >= 17 && partial.len() < bytes.len());
        assert_eq!(partial, bytes[..partial.len()]);
        assert_eq!(binding.append_verified(&mut source, &mut stage, &volume(), || false).unwrap(), bytes.len() as u64);
        assert_eq!(fs::read(&dst).unwrap(), bytes);
    }

    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "requires a local UUID-backed filesystem and Linux unique mount IDs; run in host qualification"]
    fn native_publish_refuses_collision_then_renames_verified_stage() {
        use std::ffi::OsStr;
        let dir = tempfile::tempdir_in(std::env::current_dir().unwrap()).unwrap();
        let staging = dir.path().join("private");
        fs::create_dir(&staging).unwrap();
        let dest = dir.path().join("dest");
        fs::create_dir(&dest).unwrap();
        let src = dir.path().join("source");
        fs::write(&src,b"actual source data").unwrap();
        let mut source=File::open(&src).unwrap();
        let path=staging.join("stage");
        let mut stage=OwnedStage::create(&path).unwrap();
        let b=ResumeBinding::capture_linux(&source,&stage,"local-test-host").unwrap();
        let stage_dir=File::open(&staging).unwrap();
        let dest_dir=File::open(&dest).unwrap();
        let target=dest.join("final");
        // Incomplete stage cannot be published, even at a free name.
        assert!(b.publish_linux(&mut source,&mut stage,&stage_dir,OsStr::new("stage"),&dest_dir,OsStr::new("final"),"local-test-host",||false).is_err());
        assert!(!target.exists());
        b.resume_linux(&mut source,&mut stage,"local-test-host",||false).unwrap();
        fs::write(&target,b"other person's file").unwrap();
        assert!(b.publish_linux(&mut source,&mut stage,&stage_dir,OsStr::new("stage"),&dest_dir,OsStr::new("final"),"local-test-host",||false).is_err());
        assert_eq!(fs::read(&target).unwrap(),b"other person's file");
        assert_eq!(fs::read(&path).unwrap(),b"actual source data");
        fs::remove_file(&target).unwrap();
        assert!(matches!(b.publish_linux(&mut source,&mut stage,&stage_dir,OsStr::new("stage"),&dest_dir,OsStr::new("final"),"local-test-host",||false).unwrap(),PublishReceipt::Durable));
        assert!(!path.exists());
        assert_eq!(fs::read(&target).unwrap(),b"actual source data");
        assert_eq!(fs::read(&src).unwrap(),b"actual source data");
    }

    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "requires a local UUID-backed filesystem and Linux unique mount IDs; run in host qualification"]
    fn native_publish_refuses_replaced_stage_name_or_nested_destination() {
        use std::ffi::OsStr;
        let dir = tempfile::tempdir_in(std::env::current_dir().unwrap()).unwrap();
        let src=dir.path().join("source");
        fs::write(&src,b"source").unwrap();
        let mut source=File::open(&src).unwrap();
        let path=dir.path().join("stage");
        let mut stage=OwnedStage::create(&path).unwrap();
        let b=ResumeBinding::capture_linux(&source,&stage,"local-test-host").unwrap();
        b.resume_linux(&mut source,&mut stage,"local-test-host",||false).unwrap();
        let handle=File::open(dir.path()).unwrap();
        assert!(b.publish_linux(&mut source,&mut stage,&handle,OsStr::new("stage"),&handle,OsStr::new("../outside"),"local-test-host",||false).is_err());
        fs::rename(&path,dir.path().join("original")).unwrap();
        fs::write(&path,b"stranger").unwrap();
        assert!(b.publish_linux(&mut source,&mut stage,&handle,OsStr::new("stage"),&handle,OsStr::new("final"),"local-test-host",||false).is_err());
        assert_eq!(fs::read(&path).unwrap(),b"stranger");
        assert_eq!(fs::read(dir.path().join("original")).unwrap(),b"source");
        assert!(!dir.path().join("final").exists());
    }

    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "requires actual local UUID-backed filesystem"]
    fn native_copy_target_survives_journal_reopen_and_refuses_redirection() {
        use prime_files_store::{RedbKvStore, StoreLogConfig};
        use std::ffi::OsStr;
        let d = tempfile::tempdir_in(std::env::current_dir().unwrap()).unwrap();
        for name in ["stage-dir", "destination", "other"] {
            fs::create_dir(d.path().join(name)).unwrap();
        }
        let source_path = d.path().join("source");
        let stage_path = d.path().join("stage-dir/part");
        fs::write(&source_path, b"exact bytes").unwrap();
        let mut source = File::open(&source_path).unwrap();
        let mut stage = OwnedStage::create(&stage_path).unwrap();
        let sd = File::open(d.path().join("stage-dir")).unwrap();
        let dest = File::open(d.path().join("destination")).unwrap();
        let other = File::open(d.path().join("other")).unwrap();
        let journal = d.path().join("state.redb");
        {
            let store = RedbKvStore::open(&journal, &StoreLogConfig::default()).unwrap();
            let b = ResumeBinding::capture_copy_linux(&source, &stage, &sd, OsStr::new("part"), &dest, OsStr::new("final"), "local-test-host").unwrap();
            b.persist(&store, "copy_fixture").unwrap();
            b.resume_linux(&mut source, &mut stage, "local-test-host", || false).unwrap();
        }
        drop(stage);
        let store = RedbKvStore::open(&journal, &StoreLogConfig::default()).unwrap();
        let b = ResumeBinding::recover(&store, "copy_fixture").unwrap().unwrap();
        let mut stage = OwnedStage::reopen(&stage_path, b.stage_identity()).unwrap();
        for (dir, leaf) in [(&other, "final"), (&dest, "different")] {
            assert!(b.publish_linux(&mut source, &mut stage, &sd, OsStr::new("part"), dir, OsStr::new(leaf), "local-test-host", || false).is_err());
        }
        assert!(!d.path().join("other/final").exists());
        assert!(!d.path().join("destination/different").exists());
        assert_eq!(fs::read(&stage_path).unwrap(), b"exact bytes");
        assert!(matches!(b.publish_linux(&mut source, &mut stage, &sd, OsStr::new("part"), &dest, OsStr::new("final"), "local-test-host", || false).unwrap(), PublishReceipt::Durable));
        assert_eq!(fs::read(d.path().join("destination/final")).unwrap(), b"exact bytes");
    }

    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "requires actual local UUID-backed filesystem"]
    fn real_copy_job_pauses_then_recovers_same_target_and_cleans_journal() {
        use prime_files_store::{RedbKvStore, StoreLogConfig};
        use std::os::unix::fs::PermissionsExt;
        use std::ffi::OsStr;
        let d = tempfile::tempdir_in(std::env::current_dir().unwrap()).unwrap();
        fs::create_dir(d.path().join("destination")).unwrap();
        let destination = File::open(d.path().join("destination")).unwrap();
        let bytes: Vec<u8> = (0..800_003).map(|i| (i % 251) as u8).collect();
        let source_path=d.path().join("source");
        fs::write(&source_path,&bytes).unwrap();
        fs::set_permissions(&source_path,fs::Permissions::from_mode(0o640)).unwrap();
        let mut source=File::open(&source_path).unwrap();
        let journal=d.path().join("store.redb");
        {
            let store=RedbKvStore::open(&journal,&StoreLogConfig::default()).unwrap();
            prepare_copy_linux(&store,"job_fixture",&source,&destination,OsStr::new("final"),"local-proof").unwrap();
            let mut checks=0;
            let result=continue_copy_linux(&store,"job_fixture",&mut source,&destination,OsStr::new("final"),"local-proof",||{checks+=1; checks>=5}).unwrap();
            assert!(matches!(result,CopyJobOutcome::Paused));
            assert!(!d.path().join("destination/final").exists());
            let staged=fs::read(d.path().join("destination/.prime-files-resume-job_fixture/part")).unwrap();
            assert!(!staged.is_empty() && staged.len()<bytes.len());
            assert_eq!(staged,&bytes[..staged.len()]);
            assert!(prepare_copy_linux(&store,"job_fixture",&source,&destination,OsStr::new("final"),"local-proof").is_err());
        }
        let store=RedbKvStore::open(&journal,&StoreLogConfig::default()).unwrap();
        assert!(continue_copy_linux(&store,"job_fixture",&mut source,&destination,OsStr::new("wrong"),"local-proof",||false).is_err());
        assert!(!d.path().join("destination/wrong").exists());
        let target=d.path().join("destination/final");
        fs::write(&target,b"existing").unwrap();
        assert!(continue_copy_linux(&store,"job_fixture",&mut source,&destination,OsStr::new("final"),"local-proof",||false).is_err());
        assert_eq!(fs::read(&target).unwrap(),b"existing");
        fs::remove_file(&target).unwrap();
        assert!(matches!(continue_copy_linux(&store,"job_fixture",&mut source,&destination,OsStr::new("final"),"local-proof",||false).unwrap(),CopyJobOutcome::Published));
        assert_eq!(fs::read(&target).unwrap(),bytes);
        assert_eq!(fs::metadata(&target).unwrap().permissions().mode()&0o777,0o640);
        assert_eq!(fs::read(&source_path).unwrap(),bytes);
        assert!(!d.path().join("destination/.prime-files-resume-job_fixture").exists());
        assert!(ResumeBinding::recover(&store,"job_fixture").unwrap().is_none());
    }

    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "requires actual local UUID-backed filesystem"]
    fn copy_job_uses_existing_native_transfer_progress() {
        use prime_files_store::{RedbKvStore, StoreLogConfig};
        use super::super::ops::transfers;
        let d=tempfile::tempdir_in(std::env::current_dir().unwrap()).unwrap();
        let src=d.path().join("source");
        let dst=d.path().join("final");
        let bytes=vec![37; 800_003];
        fs::write(&src,&bytes).unwrap();
        let store=RedbKvStore::open_in_memory(&StoreLogConfig::default()).unwrap();
        prepare_copy_path_linux(&store,"progress_fixture",&src,&dst,"local-proof").unwrap();
        let mut seen=Vec::new();
        let result=continue_copy_path_linux(&store,"progress_fixture",&src,&dst,"local-proof",||{
            if let Some(p)=transfers::progress(&dst) {seen.push(p)}
            false
        }).unwrap();
        assert!(matches!(result,CopyJobOutcome::Published));
        assert!(seen.iter().any(|&(done,total)| done>0 && done<total && total==bytes.len() as u64));
        assert!(seen.contains(&(bytes.len() as u64,bytes.len() as u64)));
        assert!(seen.windows(2).all(|w|w[0].0<=w[1].0));
        assert!(transfers::progress(&dst).is_none());
        assert_eq!(fs::read(dst).unwrap(),bytes);
    }

    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "requires actual local UUID-backed filesystem"]
    fn path_copy_jobs_are_discoverable_after_store_reopen_without_authorizing_replacement() {
        use prime_files_store::{RedbKvStore, StoreLogConfig, KvStore, KvKey};
        use std::os::unix::ffi::OsStrExt;
        let d=tempfile::tempdir_in(std::env::current_dir().unwrap()).unwrap();
        let src=d.path().join(std::ffi::OsStr::from_bytes(b"source-\xff"));
        let dst=d.path().join("selected-destination");
        let state=d.path().join("store.redb");
        fs::write(&src,b"original data").unwrap();
        {
            let store=RedbKvStore::open(&state,&StoreLogConfig::default()).unwrap();
            prepare_copy_path_linux(&store,"discover_fixture",&src,&dst,"local-proof").unwrap();
            store.put(&KvKey::new("transfer_resume","malformed").unwrap(),b"bad").unwrap();
        }
        let store=RedbKvStore::open(&state,&StoreLogConfig::default()).unwrap();
        let jobs=list_copy_jobs(&store).unwrap();
        assert_eq!(jobs.unreadable,1);
        assert_eq!(jobs.jobs.len(),1);
        let job=&jobs.jobs[0];
        assert_eq!(job.id,"discover_fixture");
        assert_eq!(job.source,src);
        assert_eq!(job.destination,dst);
        fs::rename(&src,d.path().join("moved-source")).unwrap();
        fs::write(&src,b"original data").unwrap();
        assert!(continue_copy_path_linux(&store,&job.id,&job.source,&job.destination,"local-proof",||false).is_err());
        assert!(!dst.exists());
        assert_eq!(fs::read(&src).unwrap(),b"original data");
    }

    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "requires actual local UUID-backed filesystem"]
    fn cancelling_copy_discards_only_its_owned_partial_not_source_or_destination() {
        use prime_files_store::{RedbKvStore,StoreLogConfig};
        let d=tempfile::tempdir_in(std::env::current_dir().unwrap()).unwrap();
        let src=d.path().join("source");
        let dst=d.path().join("final");
        let bytes=vec![29;800_003];
        fs::write(&src,&bytes).unwrap();
        let store=RedbKvStore::open_in_memory(&StoreLogConfig::default()).unwrap();
        prepare_copy_path_linux(&store,"cancel_fixture",&src,&dst,"local-proof").unwrap();
        let mut checks=0;
        assert!(matches!(continue_copy_path_linux(&store,"cancel_fixture",&src,&dst,"local-proof",||{checks+=1; checks>=5}).unwrap(),CopyJobOutcome::Paused));
        let stage=d.path().join(".prime-files-resume-cancel_fixture/part");
        let partial=fs::read(&stage).unwrap();
        assert!(!partial.is_empty()&&partial.len()<bytes.len());
        fs::write(&dst,b"other file").unwrap();
        let held=File::open(&stage).unwrap();
        held.try_lock().unwrap();
        assert!(discard_copy_path_linux(&store,"cancel_fixture",&src,&dst,"local-proof").is_err());
        drop(held);
        discard_copy_path_linux(&store,"cancel_fixture",&src,&dst,"local-proof").unwrap();
        assert!(!stage.exists());
        assert_eq!(fs::read(&dst).unwrap(),b"other file");
        assert_eq!(fs::read(&src).unwrap(),bytes);
        assert!(ResumeBinding::recover(&store,"cancel_fixture").unwrap().is_none());
    }

    #[test]
    fn job_selection_requires_exact_directory_and_disambiguates_by_source() {
        let hint=|id:&str,source:&str,destination:&str|CopyJobHint {
            id:id.into(),source:source.into(),destination:destination.into(),
        };
        let jobs=||CopyJobList {jobs:vec![
            hint("a","/work/a","/target/a"),
            hint("b","/work/b","/target/b"),
            hint("c","/work/c","/elsewhere/c"),
        ],unreadable:0};
        assert!(jobs().select(Path::new("/target"),None).is_err());
        assert_eq!(jobs().select(Path::new("/target"),Some(Path::new("/work/b"))).unwrap().unwrap().id,"b");
        assert!(jobs().select(Path::new("/target"),Some(Path::new("/work/c"))).unwrap().is_none());
        assert_eq!(jobs().select(Path::new("/elsewhere"),None).unwrap().unwrap().id,"c");
    }

    #[test]
    fn source_cannot_be_the_stage() {
        let dir = tempfile::tempdir().unwrap();
        let dst = dir.path().join("stage");
        let stage = OwnedStage::create(&dst).unwrap();
        let source = File::open(&dst).unwrap();
        assert!(ResumeBinding::capture(&source, &stage, volume()).is_err());
    }
}

