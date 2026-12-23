//! Bounded verification of a previously staged copy before any append.
//! File handles are supplied by the transfer's exclusive stage owner.


use std::{fs::File, io::{self, Read, Seek, SeekFrom}};

/// Each buffer is 256 KiB; memory is independent of the partial's size.
pub const VERIFY_BLOCK_BYTES: usize = 256 * 1024;

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

/// Verify that every byte already present in a transfer-owned stage equals
/// the current source prefix. Success leaves both handles at the verified
/// offset. Failure never writes or truncates either file.
///
/// Callers must separately establish source/version identity, distinct
/// exclusive stage ownership, destination volume identity, cancellation,
/// durability and final no-clobber publication. This helper does not admit
/// a resume on its own, nor guarantee a file cannot change after return.
pub fn verify_resume_prefix(
    source: &mut File,
    stage: &mut File,
    expected_source_bytes: u64,
) -> io::Result<u64> {
    verify_resume_prefix_cancellable(source, stage, expected_source_bytes, || false)
}

/// Like the basic verifier, with a cooperative cancellation check before
/// reading each block and before returning success. Partial data is retained.
pub fn verify_resume_prefix_cancellable(
    source: &mut File,
    stage: &mut File,
    expected_source_bytes: u64,
    mut should_stop: impl FnMut() -> bool,
) -> io::Result<u64> {
    let cancelled = || io::Error::new(io::ErrorKind::Interrupted, "resume verification cancelled");
    if should_stop() {
        return Err(cancelled());
    }
    let src_before = source.metadata()?;
    let stage_before = stage.metadata()?;
    if !src_before.is_file() || !stage_before.is_file() {
        return Err(invalid("resume requires two regular file handles"));
    }
    if src_before.len() != expected_source_bytes {
        return Err(invalid("source length changed"));
    }
    let offset = stage_before.len();
    if offset > expected_source_bytes {
        return Err(invalid("stage exceeds source length"));
    }
    let source_modified = src_before.modified()?;
    let stage_modified = stage_before.modified()?;
    source.seek(SeekFrom::Start(0))?;
    stage.seek(SeekFrom::Start(0))?;
    if offset != 0 {
        let mut a = vec![0; VERIFY_BLOCK_BYTES];
        let mut b = vec![0; VERIFY_BLOCK_BYTES];
        let mut remaining = offset;
        while remaining != 0 {
            if should_stop() {
                return Err(cancelled());
            }
            let count = remaining.min(VERIFY_BLOCK_BYTES as u64) as usize;
            source.read_exact(&mut a[..count])?;
            stage.read_exact(&mut b[..count])?;
            if a[..count] != b[..count] {
                return Err(invalid("stage prefix differs from source"));
            }
            remaining -= count as u64;
        }
    }
    let src_after = source.metadata()?;
    let stage_after = stage.metadata()?;
    if src_after.len() != expected_source_bytes
        || stage_after.len() != offset
        || src_after.modified()? != source_modified
        || stage_after.modified()? != stage_modified
    {
        return Err(invalid("source or stage changed during verification"));
    }
    if should_stop() {
        return Err(cancelled());
    }
    Ok(offset)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs::{self, File, OpenOptions}, io::{Read, Seek, SeekFrom}, path::PathBuf, sync::atomic::{AtomicU64, Ordering}};

    struct Fixture(PathBuf);
    impl Fixture {
        fn new() -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let dir = std::env::temp_dir().join(format!("prime-resume-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
            fs::create_dir(&dir).unwrap();
            Self(dir)
        }
        fn files(&self, source: &[u8], partial: &[u8]) -> (File, File) {
            fs::write(self.0.join("source"), source).unwrap();
            fs::write(self.0.join("stage"), partial).unwrap();
            let src = File::open(self.0.join("source")).unwrap();
            let stage = OpenOptions::new().read(true).write(true).open(self.0.join("stage")).unwrap();
            (src, stage)
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) { let _ = fs::remove_dir_all(&self.0); }
    }

    #[test]
    fn exact_partial_across_buffer_boundary_is_ready_to_append() {
        let fixture = Fixture::new();
        let bytes: Vec<u8> = (0..(VERIFY_BLOCK_BYTES * 2 + 91)).map(|i| (i % 251) as u8).collect();
        let offset = VERIFY_BLOCK_BYTES + 17;
        let (mut src, mut stage) = fixture.files(&bytes, &bytes[..offset]);
        assert_eq!(verify_resume_prefix(&mut src, &mut stage, bytes.len() as u64).unwrap(), offset as u64);
        assert_eq!(src.stream_position().unwrap(), offset as u64);
        assert_eq!(stage.stream_position().unwrap(), offset as u64);
        assert_eq!(stage.metadata().unwrap().len(), offset as u64);
        let mut next = [0; 1];
        src.read_exact(&mut next).unwrap();
        assert_eq!(next[0], bytes[offset]);
    }

    #[test]
    fn corruption_is_rejected_without_writing_stage() {
        let fixture = Fixture::new();
        let src_bytes = vec![42; VERIFY_BLOCK_BYTES + 89];
        let mut partial = src_bytes[..VERIFY_BLOCK_BYTES + 2].to_vec();
        partial[VERIFY_BLOCK_BYTES + 1] = 99;
        let (mut src, mut stage) = fixture.files(&src_bytes, &partial);
        assert_eq!(verify_resume_prefix(&mut src, &mut stage, src_bytes.len() as u64).unwrap_err().kind(), std::io::ErrorKind::InvalidData);
        stage.seek(SeekFrom::Start(0)).unwrap();
        let mut actual = Vec::new();
        stage.read_to_end(&mut actual).unwrap();
        assert_eq!(actual, partial);
    }

    #[test]
    fn source_length_change_or_oversized_stage_cannot_resume() {
        let fixture = Fixture::new();
        let (mut src, mut stage) = fixture.files(b"new", b"newly");
        assert_eq!(verify_resume_prefix(&mut src, &mut stage, 8).unwrap_err().kind(), std::io::ErrorKind::InvalidData);
        assert_eq!(verify_resume_prefix(&mut src, &mut stage, 3).unwrap_err().kind(), std::io::ErrorKind::InvalidData);
        assert_eq!(stage.metadata().unwrap().len(), 5);
    }

    #[test]
    fn zero_byte_stage_and_complete_file_are_valid_offsets() {
        let fixture = Fixture::new();
        let (mut src, mut stage) = fixture.files(b"whole", b"");
        assert_eq!(verify_resume_prefix(&mut src, &mut stage, 5).unwrap(), 0);
        let (mut src, mut stage) = fixture.files(b"whole", b"whole");
        assert_eq!(verify_resume_prefix(&mut src, &mut stage, 5).unwrap(), 5);
    }

    #[test]
    fn cancel_during_prefix_check_does_not_mutate_stage() {
        let fixture = Fixture::new();
        let bytes = vec![17; VERIFY_BLOCK_BYTES * 3];
        let (mut source, mut stage) = fixture.files(&bytes, &bytes);
        let mut checks = 0;
        let failure = verify_resume_prefix_cancellable(&mut source, &mut stage, bytes.len() as u64, || {
            checks += 1;
            checks == 3
        }).unwrap_err();
        assert_eq!(failure.kind(), std::io::ErrorKind::Interrupted);
        assert_eq!(stage.metadata().unwrap().len(), bytes.len() as u64);
        stage.seek(SeekFrom::Start(0)).unwrap();
        let mut actual = Vec::new();
        stage.read_to_end(&mut actual).unwrap();
        assert_eq!(actual, bytes);
    }

    #[test]
    fn verified_prefix_allows_exact_continuation_on_real_files() {
        let fixture = Fixture::new();
        let bytes: Vec<u8> = (0..(VERIFY_BLOCK_BYTES * 3 + 1)).map(|i| (i % 251) as u8).collect();
        let prefix = VERIFY_BLOCK_BYTES + 3;
        let (mut src, mut stage) = fixture.files(&bytes, &bytes[..prefix]);
        assert_eq!(verify_resume_prefix(&mut src, &mut stage, bytes.len() as u64).unwrap(), prefix as u64);
        std::io::copy(&mut src, &mut stage).unwrap();
        stage.sync_all().unwrap();
        assert_eq!(verify_resume_prefix(&mut src, &mut stage, bytes.len() as u64).unwrap(), bytes.len() as u64);
        assert_eq!(fs::read(fixture.0.join("stage")).unwrap(), bytes);
    }

}
