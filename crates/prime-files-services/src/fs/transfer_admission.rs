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
