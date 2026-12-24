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

/// In-memory journal binding for a source version, stage and destination
/// attachment. Persistence and reattachment requalification are caller
/// responsibilities, not implemented by this type.
pub struct ResumeBinding {
    source: SourceVersion,
    stage: EntryId,
    volume: VolumeObservation,
}

impl ResumeBinding {
    /// Bind actual open handles and a fresh provider volume observation.
    pub fn capture(source: &File, stage: &OwnedStage, volume: VolumeObservation) -> io::Result<Self> {
        let source = source_version(source)?;
        let stage = stage.identity()?;
        if source.entry == stage || compare_volume(&volume, &volume) != VolumeRelation::SameAttachment {
            return Err(invalid("invalid source, stage or volume binding"));
        }
        Ok(Self { source, stage, volume })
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

    /// Complete a same-attachment Linux stage. It remains private and is
    /// never published by this method. The caller must still qualify the
    /// destination and atomically publish without clobbering a new arrival.
    #[cfg(target_os = "linux")]
    pub fn resume_linux(&self, source: &mut File, stage: &mut OwnedStage, host: &str,
        should_stop: impl FnMut() -> bool) -> io::Result<u64> {
        let current = super::transfer_admission::observe_linux_attachment(&stage.file, host)?;
        let bytes = self.append_verified(source, stage, &current, should_stop)?;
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
    #[cfg(any(target_os = "linux", test))]
    fn append_verified(&self, source: &mut File, stage: &mut OwnedStage,
        volume: &VolumeObservation, mut should_stop: impl FnMut() -> bool) -> io::Result<u64> {
        use std::io::{Read, Write};
        use super::verified_resume::VERIFY_BLOCK_BYTES;
        let offset = self.verify(source, stage, volume, &mut should_stop)?;
        let mut remaining = self.source.length - offset;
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
            }
        }
        stage.file.sync_all()?;
        let verified = self.verify(source, stage, volume, &mut should_stop)?;
        if verified != self.source.length {
            return Err(invalid("completed stage length differs from source"));
        }
        Ok(verified)
    }

    /// The stage identity for a subsequent open on the same attachment.
    pub fn stage_identity(&self) -> EntryId { self.stage }
}

// The existing transactional host KV is reused; this is not a new store.
// Journal values are owner-local records, not remotely supplied authority.
const JOURNAL_MAGIC: &[u8; 4] = b"PRJ1";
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
        out.extend_from_slice(JOURNAL_MAGIC);
        for value in [self.source.entry.0, self.source.entry.1, self.source.length,
            self.source.modified.0 as u64, self.source.modified.1 as u64,
            self.source.changed.0 as u64, self.source.changed.1 as u64,
            self.stage.0, self.stage.1] {
            out.extend_from_slice(&value.to_le_bytes());
        }
        for token in [id, &self.volume.host, &self.volume.filesystem, &self.volume.boot, &self.volume.attachment] {
            encode_token(&mut out, token)?;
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
        if record.len() > MAX_RECORD { return Err(invalid("oversized journal")); }
        let mut input = record.as_slice();
        if &take::<4>(&mut input)? != JOURNAL_MAGIC { return Err(invalid("unknown journal version")); }
        let mut n = || -> io::Result<u64> { Ok(u64::from_le_bytes(take::<8>(&mut input)?)) };
        let source = SourceVersion {
            entry: EntryId(n()?, n()?), length: n()?,
            modified: (n()? as i64, n()? as i64), changed: (n()? as i64, n()? as i64),
        };
        let stage = EntryId(n()?, n()?);
        if read_token(&mut input)? != id { return Err(invalid("journal transfer mismatch")); }
        let volume = VolumeObservation { host: read_token(&mut input)?, filesystem: read_token(&mut input)?,
            boot: read_token(&mut input)?, attachment: read_token(&mut input)? };
        if !input.is_empty() || source.entry == stage
            || compare_volume(&volume, &volume) != VolumeRelation::SameAttachment {
            return Err(invalid("invalid journal binding"));
        }
        Ok(Some(Self { source, stage, volume }))
    }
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

    #[test]
    fn source_cannot_be_the_stage() {
        let dir = tempfile::tempdir().unwrap();
        let dst = dir.path().join("stage");
        let stage = OwnedStage::create(&dst).unwrap();
        let source = File::open(&dst).unwrap();
        assert!(ResumeBinding::capture(&source, &stage, volume()).is_err());
    }
}

