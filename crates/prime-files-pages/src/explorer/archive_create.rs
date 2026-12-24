//! Model-free native ZIP writer; caller owns final no-replace publication.
use std::collections::HashSet;
use std::fs::{self, File, Metadata, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

const CANCELLED: &str = "Compression cancelled";
const CHUNK: usize = 128 * 1024;
const LEVEL: i64 = 5;

pub(crate) fn selection_parent(sources: &[PathBuf]) -> Option<&Path> {
    let parent = sources.first()?.parent()?;
    (!parent.as_os_str().is_empty() && sources.iter().all(|p| {
        p.is_absolute() && p.file_name().is_some() && p.parent() == Some(parent)
    })).then_some(parent)
}

struct Member {
    source: PathBuf,
    name: String,
    metadata: Metadata,
}

fn regular_metadata(path: &Path) -> Result<Metadata, String> {
    let m = fs::symlink_metadata(path).map_err(|e| format!("{}: {e}", path.display()))?;
    check_regular(&m)?;
    Ok(m)
}
fn check_regular(m: &Metadata) -> Result<(), String> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // FILE_ATTRIBUTE_REPARSE_POINT also covers junctions.
        if m.file_attributes() & 0x400 != 0 {
            return Err("ZIP creation does not follow reparse points".into());
        }
    }
    if m.file_type().is_symlink() || !(m.is_file() || m.is_dir()) {
        return Err("ZIP creation does not follow links or special files".into());
    }
    Ok(())
}

fn component(path: &Path) -> Result<&str, String> {
    let value = path.file_name().and_then(|name| name.to_str())
        .ok_or("ZIP member name is not valid UTF-8")?;
    // Do not silently reinterpret a Unix filename as nested ZIP directories.
    if value.contains(['/', '\\']) {
        return Err("ZIP member name contains a path separator".into());
    }
    Ok(value)
}

fn check_cancel(cancelled: &impl Fn() -> bool) -> Result<(), String> {
    if cancelled() { Err(CANCELLED.into()) } else { Ok(()) }
}

fn collect_members(
    sources: &[PathBuf],
    validate: &impl Fn(&str) -> Result<(), String>,
    cancelled: &impl Fn() -> bool,
) -> Result<(Vec<Member>, u64), String> {
    selection_parent(sources).ok_or("Select local files or folders from one folder")?;
    let mut stack = Vec::new();
    for source in sources.iter().rev() {
        stack.push((source.clone(), component(source)?.to_owned()));
    }
    let mut seen = HashSet::new();
    let mut members = Vec::new();
    let mut total = 0u64;
    while let Some((source, name)) = stack.pop() {
        check_cancel(cancelled)?;
        validate(&name)?;
        // Case-folded duplicates cannot be restored reliably on Windows.
        if !seen.insert(name.to_lowercase()) {
            return Err("Duplicate or case-conflicting ZIP member".into());
        }
        let metadata = regular_metadata(&source)?;
        if metadata.is_dir() {
            let mut children = fs::read_dir(&source).map_err(|e| e.to_string())?
                .collect::<Result<Vec<_>, _>>().map_err(|e| e.to_string())?;
            children.sort_by_key(|entry| entry.file_name());
            for child in children.into_iter().rev() {
                let path = child.path();
                let member = format!("{name}/{}", component(&path)?);
                stack.push((path, member));
            }
        } else {
            total = total.checked_add(metadata.len()).ok_or("ZIP source size overflow")?;
        }
        members.push(Member { source, name, metadata });
    }
    Ok((members, total))
}

fn matching_metadata(expected: &Metadata, actual: &Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if expected.dev() != actual.dev() || expected.ino() != actual.ino() {
            return false;
        }
    }
    expected.is_dir() == actual.is_dir() && expected.len() == actual.len()
        && expected.modified().ok() == actual.modified().ok()
}

fn open_member(member: &Member) -> Result<File, String> {
    let before = regular_metadata(&member.source)?;
    if !matching_metadata(&member.metadata, &before) {
        return Err(format!("Source changed: {}", member.source.display()));
    }
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // FILE_FLAG_OPEN_REPARSE_POINT prevents following a replaced link.
        options.custom_flags(0x00200000);
    }
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::OpenOptionsExt;
        // O_NOFOLLOW | O_NONBLOCK: never read a substituted link or block on a FIFO.
        options.custom_flags(0x20000 | 0x800);
    }
    let file = options.open(&member.source).map_err(|e| e.to_string())?;
    let opened = file.metadata().map_err(|e| e.to_string())?;
    check_regular(&opened)?;
    if !opened.is_file() || !matching_metadata(&member.metadata, &opened) {
        return Err(format!("Source changed: {}", member.source.display()));
    }
    Ok(file)
}

fn member_options(member: &Member) -> zip::write::SimpleFileOptions {
    let mut options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated)
        .compression_level(Some(LEVEL))
        .large_file(member.metadata.len() >= u32::MAX as u64);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        options = options.unix_permissions(member.metadata.permissions().mode() & 0o777);
    }
    if let Ok(modified) = member.metadata.modified() {
        let d = time::OffsetDateTime::from(modified);
        if let Ok(datetime) = zip::DateTime::from_date_and_time(
            d.year() as u16, u8::from(d.month()), d.day(), d.hour(), d.minute(), d.second(),
        ) {
            options = options.last_modified_time(datetime);
        }
    }
    options
}

/// Streams input with a bounded buffer. On cancellation or failed writing,
/// removes only the staging file it created, never a pre-existing path.
pub(crate) fn write_zip(
    sources: &[PathBuf], output: &Path,
    validate: impl Fn(&str) -> Result<(), String>,
    cancelled: impl Fn() -> bool,
    progress: impl Fn(u64, u64),
) -> Result<(), String> {
    let (members, total) = collect_members(sources, &validate, &cancelled)?;
    check_cancel(&cancelled)?;
    let output_file = OpenOptions::new().write(true).create_new(true).open(output)
        .map_err(|e| e.to_string())?;
    let result = (|| {
        let mut writer = zip::ZipWriter::new(std::io::BufWriter::new(output_file));
        let mut buffer = vec![0u8; CHUNK];
        let mut done = 0u64;
        progress(done, total);
        for member in &members {
            check_cancel(&cancelled)?;
            let options = member_options(member);
            if member.metadata.is_dir() {
                let now = regular_metadata(&member.source)?;
                if !matching_metadata(&member.metadata, &now) {
                    return Err(format!("Source changed: {}", member.source.display()));
                }
                writer.add_directory(format!("{}/", member.name), options)
                    .map_err(|e| e.to_string())?;
                continue;
            }
            let mut file = open_member(member)?;
            writer.start_file(&member.name, options).map_err(|e| e.to_string())?;
            let mut member_bytes = 0u64;
            loop {
                check_cancel(&cancelled)?;
                let n = file.read(&mut buffer).map_err(|e| e.to_string())?;
                if n == 0 { break; }
                member_bytes += n as u64;
                if member_bytes > member.metadata.len() {
                    return Err(format!("Source changed: {}", member.source.display()));
                }
                writer.write_all(&buffer[..n]).map_err(|e| e.to_string())?;
                done += n as u64;
                progress(done, total);
            }
            if member_bytes != member.metadata.len()
                || !matching_metadata(&member.metadata, &file.metadata().map_err(|e| e.to_string())?)
            {
                return Err(format!("Source changed: {}", member.source.display()));
            }
        }
        check_cancel(&cancelled)?;
        let mut final_file = writer.finish().map_err(|e| e.to_string())?;
        final_file.flush().map_err(|e| e.to_string())?;
        final_file.get_ref().sync_all().map_err(|e| e.to_string())?;
        check_cancel(&cancelled)?;
        Ok(())
    })();
    if result.is_err() { let _ = fs::remove_file(output); }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;
    use std::sync::atomic::{AtomicU64, Ordering};
    struct Fixture(PathBuf);
    impl Fixture {
        fn new() -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let p = std::env::temp_dir().join(format!("prime-zip-test-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
            std::fs::create_dir(&p).unwrap();
            Self(p)
        }
    }
    impl Drop for Fixture { fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.0); } }
    fn valid(_: &str) -> Result<(), String> { Ok(()) }

    #[test]
    fn native_zip_deflate_roundtrip_and_empty_directory() {
        let f = Fixture::new();
        let folder = f.0.join("folder");
        std::fs::create_dir_all(folder.join("empty")).unwrap();
        let content = vec![b'A'; 200_000];
        std::fs::write(folder.join("data.bin"), &content).unwrap();
        let output = f.0.join("created.zip");
        let progress = std::cell::Cell::new((0, 0));
        write_zip(&[folder.clone()], &output, valid, || false, |n,t| progress.set((n,t))).unwrap();
        let mut archive = zip::ZipArchive::new(std::fs::File::open(&output).unwrap()).unwrap();
        assert!(archive.by_name("folder/empty/").unwrap().is_dir());
        let mut entry = archive.by_name("folder/data.bin").unwrap();
        assert_eq!(entry.compression(), zip::CompressionMethod::Deflated);
        assert!(entry.compressed_size() < entry.size());
        let mut bytes = Vec::new();
        entry.read_to_end(&mut bytes).unwrap();
        assert_eq!(bytes, content);
        assert_eq!(progress.get(), (200_000, 200_000));
        assert_eq!(std::fs::read(folder.join("data.bin")).unwrap(), content);
    }

    #[test]
    fn cancel_leaves_no_output_and_preserves_sources() {
        let f = Fixture::new();
        let src = f.0.join("a.bin");
        std::fs::write(&src, vec![7; 800_000]).unwrap();
        let out = f.0.join("created.zip");
        let n = std::cell::Cell::new(0);
        assert!(write_zip(&[src.clone()], &out, valid, || n.get()>0, |bytes,_| n.set(bytes)).is_err());
        assert!(!out.exists());
        assert_eq!(std::fs::metadata(src).unwrap().len(), 800_000);
    }

    #[test]
    fn existing_output_remains_unchanged() {
        let f = Fixture::new();
        let src = f.0.join("src.txt");
        let dst = f.0.join("existing.zip");
        std::fs::write(&src, b"fresh").unwrap();
        std::fs::write(&dst, b"owner content").unwrap();
        assert!(write_zip(&[src], &dst, valid, || false, |_,_| {}).is_err());
        assert_eq!(std::fs::read(dst).unwrap(), b"owner content");
    }

    #[test]
    fn invalid_member_is_rejected_before_output() {
        let f = Fixture::new();
        let src = f.0.join("bad.txt");
        std::fs::write(&src, b"data").unwrap();
        let dst = f.0.join("archive.zip");
        assert!(write_zip(&[src], &dst, |_| Err("invalid".into()), || false, |_,_| {}).is_err());
        assert!(!dst.exists());
    }

    #[test]
    fn multiple_sources_keep_exact_names_and_reject_different_parents() {
        let f=Fixture::new();
        let a=f.0.join("a.txt");
        let b=f.0.join("b.txt");
        std::fs::write(&a,b"one").unwrap();
        std::fs::write(&b,b"two").unwrap();
        let output=f.0.join("combined.zip");
        write_zip(&[a.clone(),b.clone()],&output,valid,||false,|_,_|{}).unwrap();
        let mut archive=zip::ZipArchive::new(std::fs::File::open(output).unwrap()).unwrap();
        assert_eq!(archive.len(),2);
        let mut one=String::new();
        archive.by_name("a.txt").unwrap().read_to_string(&mut one).unwrap();
        assert_eq!(one,"one");
        let mut two=String::new();
        archive.by_name("b.txt").unwrap().read_to_string(&mut two).unwrap();
        assert_eq!(two,"two");
        let directory=f.0.join("nested");
        std::fs::create_dir(&directory).unwrap();
        let nested=directory.join("other.txt");
        std::fs::write(&nested,b"outside selection parent").unwrap();
        assert!(selection_parent(&[a,nested]).is_none());
    }

    #[test]
    fn source_zip_metadata_preserves_modification_date() {
        let f=Fixture::new();
        let source=f.0.join("data.txt");
        std::fs::write(&source,b"contents").unwrap();
        let metadata=std::fs::metadata(&source).unwrap();
        let expected=time::OffsetDateTime::from(metadata.modified().unwrap());
        let out=f.0.join("result.zip");
        write_zip(&[source],&out,valid,||false,|_,_|{}).unwrap();
        let mut archive=zip::ZipArchive::new(std::fs::File::open(out).unwrap()).unwrap();
        let entry=archive.by_name("data.txt").unwrap();
        let date=entry.last_modified().unwrap();
        assert_eq!(date.year(),expected.year() as u16);
        assert_eq!(date.month(),u8::from(expected.month()));
        assert_eq!(date.day(),expected.day());
        assert_eq!(date.hour(),expected.hour());
        assert_eq!(date.minute(),expected.minute());
        assert_eq!(date.second(),expected.second()/2*2);
    }

    #[cfg(unix)]
    #[test]
    fn symbolic_link_is_not_followed() {
        let f = Fixture::new();
        let folder = f.0.join("folder");
        std::fs::create_dir(&folder).unwrap();
        std::fs::write(f.0.join("outside.txt"), b"not selected").unwrap();
        std::os::unix::fs::symlink(f.0.join("outside.txt"), folder.join("link")).unwrap();
        let dst = f.0.join("archive.zip");
        assert!(write_zip(&[folder], &dst, valid, || false, |_,_| {}).is_err());
        assert!(!dst.exists());
    }
}
