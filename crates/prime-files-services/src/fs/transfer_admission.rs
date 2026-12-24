//! Transfer admission using a typed, current storage observation.
//! This is policy arithmetic, not a storage scanner or an authorization to write.

pub const FAT32_FILE_MAX: u64 = 4_294_967_295;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CapacityObservation {
    /// Filesystem available bytes, already excluding filesystem-reserved bytes.
    pub available_bytes: Option<u64>,
    /// Byte limit of one regular file, not total volume capacity.
    pub max_file_bytes: Option<u64>,
    /// Other admitted transfers' outstanding reservations on this volume.
    pub queued_bytes: u64,
    /// Applicable protected storage reserve; zero for ordinary external media.
    pub protected_bytes: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AdmissionError {
    Unavailable,
    FileSizeLimitUnknown,
    FileTooLarge { bytes: u64, max: u64 },
    InsufficientSpace { needed: u64, available: u64 },
    Overflow,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Reservation {
    pub bytes: u64,
    pub remaining_bytes: u64,
}

pub fn check_transfer_capacity(
    file_sizes: &[u64],
    capacity: CapacityObservation,
) -> Result<Reservation, AdmissionError> {
    let max = capacity.max_file_bytes.ok_or(AdmissionError::FileSizeLimitUnknown)?;
    let available = capacity.available_bytes.ok_or(AdmissionError::Unavailable)?;
    let mut needed = 0u64;
    for &bytes in file_sizes {
        if bytes > max {
            return Err(AdmissionError::FileTooLarge { bytes, max });
        }
        needed = needed.checked_add(bytes).ok_or(AdmissionError::Overflow)?;
    }
    let reserved = capacity.queued_bytes.checked_add(capacity.protected_bytes)
        .ok_or(AdmissionError::Overflow)?;
    let effective_available = available.saturating_sub(reserved);
    if needed > effective_available {
        return Err(AdmissionError::InsufficientSpace { needed, available: effective_available });
    }
    Ok(Reservation { bytes: needed, remaining_bytes: effective_available - needed })
}

/// Owner-local stable filesystem identity plus fresh attachment/boot identity.
/// Opaque native provider tokens; a path, model name or drive letter alone is not enough.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VolumeObservation {
    pub host: String,
    pub filesystem: String,
    pub boot: String,
    pub attachment: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VolumeRelation {
    Unknown,
    DifferentVolume,
    SameAttachment,
    SameVolumeRevalidate,
}

/// Returns relationship evidence only. A resumed transfer must still validate
/// source and partial content, even for SameAttachment.
pub fn compare_volume(old: &VolumeObservation, current: &VolumeObservation) -> VolumeRelation {
    if [old, current].iter().any(|stamp| {
        [&stamp.host, &stamp.filesystem, &stamp.boot, &stamp.attachment]
            .iter().any(|value| value.trim().is_empty())
    }) {
        return VolumeRelation::Unknown;
    }
    if old.host != current.host || old.filesystem != current.filesystem {
        return VolumeRelation::DifferentVolume;
    }
    if old.boot == current.boot && old.attachment == current.attachment {
        VolumeRelation::SameAttachment
    } else {
        VolumeRelation::SameVolumeRevalidate
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn capacity(max: Option<u64>, free: Option<u64>, queued: u64, protected: u64) -> CapacityObservation {
        CapacityObservation { available_bytes: free, max_file_bytes: max, queued_bytes: queued, protected_bytes: protected }
    }

    #[test]
    fn fat32_exact_limit_and_samsung_file_rejected() {
        let c = capacity(Some(FAT32_FILE_MAX), Some(20_000_000_000), 0, 0);
        assert_eq!(check_transfer_capacity(&[FAT32_FILE_MAX], c).unwrap().bytes, FAT32_FILE_MAX);
        assert_eq!(check_transfer_capacity(&[FAT32_FILE_MAX + 1], c), Err(AdmissionError::FileTooLarge { bytes: FAT32_FILE_MAX + 1, max: FAT32_FILE_MAX }));
        assert_eq!(check_transfer_capacity(&[5_163_599_465], c), Err(AdmissionError::FileTooLarge { bytes: 5_163_599_465, max: FAT32_FILE_MAX }));
    }

    #[test]
    fn exfat_admits_intact_models_with_real_capacity() {
        let c = capacity(Some(u64::MAX), Some(66_215_346_176), 5_163_599_465, 0);
        let r = check_transfer_capacity(&[21_166_758_496,18_556_689_920,12_109_567_264], c).unwrap();
        assert_eq!(r.bytes, 51_833_015_680);
        assert_eq!(r.remaining_bytes, 9_218_731_031);
    }

    #[test]
    fn other_jobs_and_protected_reserve_reduce_available_space() {
        let c = capacity(Some(u64::MAX), Some(100), 70, 10);
        assert_eq!(check_transfer_capacity(&[21], c), Err(AdmissionError::InsufficientSpace { needed:21, available:20 }));
        assert_eq!(check_transfer_capacity(&[20], c).unwrap().remaining_bytes, 0);
    }

    #[test]
    fn missing_or_overflowing_observations_never_fabricate_admission() {
        assert_eq!(check_transfer_capacity(&[1], capacity(None,Some(100),0,0)), Err(AdmissionError::FileSizeLimitUnknown));
        assert_eq!(check_transfer_capacity(&[1], capacity(Some(100),None,0,0)), Err(AdmissionError::Unavailable));
        assert_eq!(check_transfer_capacity(&[u64::MAX,1], capacity(Some(u64::MAX),Some(u64::MAX),0,0)), Err(AdmissionError::Overflow));
        assert_eq!(check_transfer_capacity(&[0], capacity(Some(100),Some(0),0,0)).unwrap().bytes, 0);
    }

    fn stamp(host: &str, fs: &str, boot: &str, attach: &str) -> VolumeObservation {
        VolumeObservation { host:host.into(),filesystem:fs.into(),boot:boot.into(),attachment:attach.into() }
    }

    #[test]
    fn same_mount_and_reconnect_are_distinguished() {
        let old=stamp("host","volume-A","boot-1","mount-5");
        assert_eq!(compare_volume(&old,&old),VolumeRelation::SameAttachment);
        assert_eq!(compare_volume(&old,&stamp("host","volume-A","boot-1","mount-9")),VolumeRelation::SameVolumeRevalidate);
        assert_eq!(compare_volume(&old,&stamp("host","volume-A","boot-2","mount-5")),VolumeRelation::SameVolumeRevalidate);
    }

    #[test]
    fn reused_mount_name_cannot_identify_other_volume() {
        let old=stamp("host","volume-A","boot-1","mount-5");
        assert_eq!(compare_volume(&old,&stamp("host","volume-B","boot-1","mount-5")),VolumeRelation::DifferentVolume);
        assert_eq!(compare_volume(&old,&stamp("other","volume-A","boot-1","mount-5")),VolumeRelation::DifferentVolume);
        assert_eq!(compare_volume(&old,&stamp("host","","boot-1","mount-5")),VolumeRelation::Unknown);
    }
}

/// Native Linux observation of one existing destination directory.
/// Read both values through the same open descriptor so a path change between
/// calls cannot mix measurements from two separate volumes. This observation
/// does not hold the destination stable for subsequent writes.
#[cfg(target_os = "linux")]
pub fn observe_linux_capacity(
    directory: &std::path::Path,
    queued_bytes: u64,
    protected_bytes: u64,
) -> std::io::Result<CapacityObservation> {
    use rustix::fs::{Mode, OFlags, fstatfs, fstatvfs, open};

    let dir = open(directory, OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC, Mode::empty())?;
    let capacity = fstatvfs(&dir)?;
    let filesystem = fstatfs(&dir)?;
    Ok(CapacityObservation {
        available_bytes: capacity.f_bavail.checked_mul(capacity.f_frsize),
        max_file_bytes: linux_file_limit(filesystem.f_type as u64),
        queued_bytes,
        protected_bytes,
    })
}

/// Known upper bounds, not a guarantee that every size below them fits.
/// Linux FAT (MSDOS_SUPER_MAGIC) is bounded by its 32-bit file length.
/// Native exFAT is also bounded by the kernel signed file offset.
/// Ext4 and other variable-limit filesystems need further evidence.
#[cfg(target_os = "linux")]
fn linux_file_limit(magic: u64) -> Option<u64> {
    match magic {
        0x4d44 => Some(FAT32_FILE_MAX),
        0x2011bab0 => Some(i64::MAX as u64),
        _ => None,
    }
}

#[cfg(all(test, target_os = "linux"))]
mod native_tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn live_directory_reports_available_bytes() {
        let path = std::env::temp_dir();
        let result = observe_linux_capacity(&path, 0, 0).unwrap();
        assert!(result.available_bytes.unwrap() > 0);
        let native = rustix::fs::statvfs(&path).unwrap();
        let expected = native.f_bavail.checked_mul(native.f_frsize).unwrap();
        assert!(result.available_bytes.unwrap().abs_diff(expected) < 64 * 1024 * 1024);
    }

    #[test]
    fn missing_destination_is_not_a_fabricated_volume() {
        let path = Path::new("/proc/self/prime-files-nonexistent-destination");
        assert!(observe_linux_capacity(path, 0, 0).is_err());
    }

    #[test]
    fn file_limit_is_not_invented_for_unknown_filesystems() {
        assert_eq!(linux_file_limit(0x4d44), Some(FAT32_FILE_MAX));
        assert_eq!(linux_file_limit(0x2011bab0), Some(i64::MAX as u64));
        assert_eq!(linux_file_limit(0xEF53), None);
        assert_eq!(linux_file_limit(0xdeadbeef), None);
    }
}

/// A known per-file ceiling can refuse a copy without treating unknown
/// capacity or sparse logical size as a definite space failure.
pub fn check_known_file_limit(bytes: u64, max: Option<u64>) -> Result<(), AdmissionError> {
    if let Some(max) = max {
        if bytes > max {
            return Err(AdmissionError::FileTooLarge { bytes, max });
        }
    }
    Ok(())
}

#[cfg(any(windows, test))]
fn windows_file_limit(name: &str) -> Option<u64> {
    if name.eq_ignore_ascii_case("FAT") || name.eq_ignore_ascii_case("FAT32") {
        Some(FAT32_FILE_MAX)
    } else if name.eq_ignore_ascii_case("exFAT") {
        Some(i64::MAX as u64)
    } else {
        None
    }
}

#[cfg(windows)]
#[allow(unsafe_code)]
pub fn observe_windows_capacity(
    directory: &std::path::Path,
    queued_bytes: u64,
    protected_bytes: u64,
) -> std::io::Result<CapacityObservation> {
    use std::os::windows::ffi::OsStrExt;
    use windows::core::PCWSTR;
    use windows::Win32::Storage::FileSystem::{
        GetDiskFreeSpaceExW, GetVolumeInformationW, GetVolumePathNameW,
    };

    let wide: Vec<u16> = directory.as_os_str().encode_wide().chain(Some(0)).collect();
    let mut root = vec![0u16; 32768];
    let mut name = [0u16; 64];
    let mut available = 0u64;
    // SAFETY: terminated input, valid writable buffers, and valid output pointers.
    // The observations are advisory: a later operation must still check identity
    // and report any real I/O failure. Windows volume changes need revalidation.
    unsafe {
        GetVolumePathNameW(PCWSTR(wide.as_ptr()), &mut root)
            .map_err(std::io::Error::other)?;
        GetVolumeInformationW(PCWSTR(root.as_ptr()), None, None, None, None, Some(&mut name))
            .map_err(std::io::Error::other)?;
        GetDiskFreeSpaceExW(PCWSTR(wide.as_ptr()), Some(&mut available), None, None)
            .map_err(std::io::Error::other)?;
    }
    let len = name.iter().position(|&unit| unit == 0).unwrap_or(name.len());
    Ok(CapacityObservation {
        available_bytes: Some(available),
        max_file_bytes: windows_file_limit(&String::from_utf16_lossy(&name[..len])),
        queued_bytes,
        protected_bytes,
    })
}

/// Fast-path proof at the copy boundary for files exceeding the FAT ceiling.
/// Most files skip all volume queries. Failed observation or an unknown limit
/// leaves the original native operation responsible for its normal I/O errors.
/// This is not a reservation or a guarantee that the destination has room.
pub fn preflight_large_copy(bytes: u64, destination: &std::path::Path) -> std::io::Result<()> {
    if bytes <= FAT32_FILE_MAX {
        return Ok(());
    }
    let Some(parent) = destination.parent() else { return Ok(()); };
    // If replacing a symlink, its target volume may not match its parent.
    if std::fs::symlink_metadata(destination).is_ok_and(|m| m.file_type().is_symlink()) {
        return Ok(());
    }
    #[cfg(target_os = "linux")]
    let maximum = observe_linux_capacity(parent, 0, 0).ok().and_then(|c| c.max_file_bytes);
    #[cfg(windows)]
    let maximum = observe_windows_capacity(parent, 0, 0).ok().and_then(|c| c.max_file_bytes);
    #[cfg(not(any(target_os = "linux", windows)))]
    let maximum = None;
    if let Err(AdmissionError::FileTooLarge { bytes, max }) = check_known_file_limit(bytes, maximum) {
        return Err(std::io::Error::other(format!(
            "Destination filesystem supports at most {max} bytes per file; source is {bytes} bytes."
        )));
    }
    Ok(())
}

#[cfg(test)]
mod large_copy_tests {
    use super::*;

    #[test]
    fn only_confirmed_size_limit_can_stop_copy() {
        assert!(check_known_file_limit(FAT32_FILE_MAX, Some(FAT32_FILE_MAX)).is_ok());
        assert_eq!(check_known_file_limit(FAT32_FILE_MAX + 1, Some(FAT32_FILE_MAX)),
            Err(AdmissionError::FileTooLarge { bytes: FAT32_FILE_MAX + 1, max: FAT32_FILE_MAX }));
        assert!(check_known_file_limit(5_163_599_465, None).is_ok());
        assert!(check_known_file_limit(5_163_599_465, Some(i64::MAX as u64)).is_ok());
    }

    #[test]
    fn tiny_files_skip_native_volume_observation() {
        let nonexistent = std::path::Path::new("/proc/prime-files-unavailable/fixture");
        assert!(preflight_large_copy(42, nonexistent).is_ok());
    }

    #[test]
    fn windows_filesystem_names_are_explicit() {
        assert_eq!(windows_file_limit("FAT32"), Some(FAT32_FILE_MAX));
        assert_eq!(windows_file_limit("FAT"), Some(FAT32_FILE_MAX));
        assert_eq!(windows_file_limit("exFAT"), Some(i64::MAX as u64));
        assert_eq!(windows_file_limit("NTFS"), None);
        assert_eq!(windows_file_limit("unknown"), None);
    }
}

/// Observe a local UUID-backed filesystem through an already-held handle.
/// Uses the same device identity concept as Prime Storage, augmented with
/// the kernel's non-recycled mount ID and current boot. The caller supplies
/// the established owner-local host ID. No mount-path match or guess from a
/// drive name can qualify a resume. Anonymous/remote or older-kernel mounts
/// stay unqualified for resume; ordinary copies remain unaffected.
///
/// UUID equality alone is not physical-media identity (clones can share a
/// UUID). A different attachment always requires independent requalification,
/// which is deliberately not conferred by this observation.
#[cfg(target_os = "linux")]
pub fn observe_linux_attachment(handle: &std::fs::File, host: &str) -> std::io::Result<VolumeObservation> {
    use std::{fs, io, os::unix::fs::{FileTypeExt, MetadataExt}};
    use rustix::fs::{AtFlags, StatxFlags, fstatfs, statx};

    let unavailable = |message| io::Error::new(io::ErrorKind::Unsupported, message);
    if host.trim().is_empty() || host.len() > 512 {
        return Err(unavailable("established host identity required"));
    }
    let metadata = handle.metadata()?;
    if !metadata.is_file() && !metadata.is_dir() {
        return Err(unavailable("attachment requires a file or directory handle"));
    }
    // Linux UAPI STATX_MNT_ID_UNIQUE (0x4000, Linux 6.8+). Unlike
    // STATX_MNT_ID this identifier is not recycled during the same boot.
    // rustix 1.1.4 exposes the returned field but not the newer named bit.
    let unique = StatxFlags::from_bits_retain(0x4000);
    let mount = statx(handle, "", AtFlags::EMPTY_PATH, unique)?;
    if mount.stx_mask & unique.bits() == 0 || mount.stx_mnt_id == 0 {
        return Err(unavailable("kernel did not supply a unique mount identity"));
    }

    // udev's existing device-to-UUID mapping is reused for the one held
    // device. This is not a second mount inventory or capacity scanner.
    let mut uuid = None;
    for entry in fs::read_dir("/dev/disk/by-uuid")? {
        let entry = entry?;
        let Ok(device) = fs::metadata(entry.path()) else { continue };
        if !device.file_type().is_block_device() || device.rdev() != metadata.dev() { continue; }
        let name = entry.file_name();
        let Some(name) = name.to_str() else { return Err(unavailable("invalid filesystem UUID")); };
        if name.len() < 4 || name.len() > 64 || !name.bytes().all(|c| c.is_ascii_hexdigit() || c == b'-') {
            return Err(unavailable("invalid filesystem UUID"));
        }
        if uuid.replace(name.to_ascii_lowercase()).is_some() {
            return Err(unavailable("ambiguous filesystem UUID"));
        }
    }
    let uuid = uuid.ok_or_else(|| unavailable("no UUID-backed local block device for handle"))?;
    let boot = fs::read_to_string("/proc/sys/kernel/random/boot_id")?;
    let boot = boot.trim();
    if boot.len() != 36 || !boot.bytes().all(|c| c.is_ascii_hexdigit() || c == b'-') {
        return Err(unavailable("invalid boot identity"));
    }
    let kind = fstatfs(handle)?.f_type;
    // The descriptor holds the mount, so no later path lookup supplies its identity.
    Ok(VolumeObservation {
        host: host.to_owned(),
        filesystem: format!("uuid:{uuid}:type:{kind:x}"),
        boot: boot.to_owned(),
        attachment: format!("mnt-unique:{}", mount.stx_mnt_id),
    })
}

#[cfg(all(test, target_os = "linux"))]
mod native_attachment_tests {
    use super::*;
    use std::fs::File;

    // The actual test worktree's filesystem must be a local UUID-backed
    // mount for this host qualification. Do not substitute a simulated mount.
    #[test]
    #[ignore = "requires a local UUID-backed filesystem and Linux unique mount IDs; run in host qualification"]
    fn actual_descriptor_identity_matches_same_mount_and_different_directories() {
        let dir = tempfile::tempdir_in(std::env::current_dir().unwrap()).unwrap();
        let child = dir.path().join("entry");
        std::fs::write(&child, b"attachment proof").unwrap();
        let first = observe_linux_attachment(&File::open(dir.path()).unwrap(), "local-test-host").unwrap();
        let second = observe_linux_attachment(&File::open(&child).unwrap(), "local-test-host").unwrap();
        assert_eq!(compare_volume(&first, &second), VolumeRelation::SameAttachment);
        assert!(first.filesystem.starts_with("uuid:"));
        assert!(first.attachment.starts_with("mnt-unique:"));
        assert_eq!(compare_volume(&first, &observe_linux_attachment(&File::open(&child).unwrap(), "other-host").unwrap()), VolumeRelation::DifferentVolume);
    }

    #[test]
    fn pseudo_filesystem_or_missing_host_cannot_mint_durable_attachment() {
        assert!(observe_linux_attachment(&File::open("/proc/self").unwrap(), "local-test-host").is_err());
        assert!(observe_linux_attachment(&File::open(std::env::current_dir().unwrap()).unwrap(), "").is_err());
    }
}
