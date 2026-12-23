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

    /// The stage identity for a subsequent open on the same attachment.
    pub fn stage_identity(&self) -> EntryId { self.stage }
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
    fn source_cannot_be_the_stage() {
        let dir = tempfile::tempdir().unwrap();
        let dst = dir.path().join("stage");
        let stage = OwnedStage::create(&dst).unwrap();
        let source = File::open(&dst).unwrap();
        assert!(ResumeBinding::capture(&source, &stage, volume()).is_err());
    }
}

