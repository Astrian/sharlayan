use std::fs;
use std::path::{Path, PathBuf};

/// Physical storage class detected for the target game installation directory.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StorageKind {
    /// High-IOPS internal NVMe SSD (`nvme*`).
    NvmeSsd,
    /// Half-duplex flash media such as MicroSD (`mmcblk*`) or external USB flash.
    RemovableFlash,
    /// Standard SATA/virtual non-rotational SSD.
    StandardSsd,
    /// Rotational magnetic disk.
    RotationalHdd,
    /// Fallback when `/proc/mounts` or `/sys/block` cannot classify the device.
    Unknown,
}

/// Adaptive I/O and concurrency policy tailored to the underlying storage medium.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IoSchedulePolicy {
    pub storage_kind: StorageKind,
    /// Number of concurrent `.dat` files to verify or patch in parallel.
    pub file_concurrency: usize,
    /// Sequential stream buffer size in bytes.
    pub stream_buffer_bytes: usize,
    /// Directory where downloaded patch archives should be staged before applying.
    pub staging_dir: PathBuf,
}

impl IoSchedulePolicy {
    /// Computes the optimal I/O schedule policy for `target_dir` given `cpu_threads`.
    pub fn for_path(target_dir: &Path, cpu_threads: usize) -> Self {
        let storage_kind = detect_storage_kind(target_dir);
        Self::from_storage_kind(storage_kind, target_dir, cpu_threads)
    }

    pub fn from_storage_kind(
        storage_kind: StorageKind,
        target_dir: &Path,
        cpu_threads: usize,
    ) -> Self {
        let clamped_threads = cpu_threads.clamp(1, 8);
        match storage_kind {
            StorageKind::RemovableFlash | StorageKind::RotationalHdd => Self {
                storage_kind,
                // Strictly serialize writes on half-duplex MicroSD / rotational media
                // to prevent I/O queue thrashing and write-speed collapse.
                file_concurrency: 1,
                stream_buffer_bytes: 8 * 1024 * 1024, // 8 MiB sequential buffer
                staging_dir: PathBuf::from("/tmp/sharlayan-staging"),
            },
            StorageKind::NvmeSsd => Self {
                storage_kind,
                file_concurrency: clamped_threads,
                stream_buffer_bytes: 4 * 1024 * 1024, // 4 MiB per worker
                staging_dir: target_dir.join(".sharlayan-staging"),
            },
            StorageKind::StandardSsd | StorageKind::Unknown => Self {
                storage_kind,
                file_concurrency: (clamped_threads / 2).max(2),
                stream_buffer_bytes: 4 * 1024 * 1024,
                staging_dir: target_dir.join(".sharlayan-staging"),
            },
        }
    }
}

/// Classifies a Linux block device name (e.g., `mmcblk0p1`, `nvme0n1p3`, `sda1`).
pub fn classify_block_device(dev_name: &str, rotational: Option<bool>) -> StorageKind {
    if dev_name.starts_with("mmcblk") {
        return StorageKind::RemovableFlash;
    }
    if dev_name.starts_with("nvme") {
        return StorageKind::NvmeSsd;
    }
    match rotational {
        Some(true) => StorageKind::RotationalHdd,
        Some(false) => StorageKind::StandardSsd,
        None => StorageKind::Unknown,
    }
}

/// Resolves the longest-prefix mount in `/proc/mounts` for `target_dir` and inspects `/sys/block`.
pub fn detect_storage_kind(target_dir: &Path) -> StorageKind {
    let canonical = fs::canonicalize(target_dir).unwrap_or_else(|_| target_dir.to_path_buf());
    let Ok(mounts) = fs::read_to_string("/proc/mounts") else {
        return StorageKind::Unknown;
    };

    let mut best_mount_len = 0usize;
    let mut best_dev = None::<String>;
    for line in mounts.lines() {
        let mut parts = line.split_whitespace();
        let (Some(dev), Some(mnt)) = (parts.next(), parts.next()) else {
            continue;
        };
        if !dev.starts_with("/dev/") {
            continue;
        }
        let mnt_path = Path::new(mnt);
        if canonical.starts_with(mnt_path) && mnt.len() >= best_mount_len {
            best_mount_len = mnt.len();
            best_dev = dev.strip_prefix("/dev/").map(str::to_owned);
        }
    }

    let Some(dev_name) = best_dev else {
        return StorageKind::Unknown;
    };
    let base_block = strip_partition_suffix(&dev_name);
    let rotational = fs::read_to_string(format!("/sys/block/{base_block}/queue/rotational"))
        .ok()
        .and_then(|s| match s.trim() {
            "0" => Some(false),
            "1" => Some(true),
            _ => None,
        });

    classify_block_device(base_block, rotational)
}

fn strip_partition_suffix(dev_name: &str) -> &str {
    if (dev_name.starts_with("nvme") || dev_name.starts_with("mmcblk")) && dev_name.contains('p') {
        if let Some((base, part)) = dev_name.rsplit_once('p') {
            if !part.is_empty() && part.chars().all(|c| c.is_ascii_digit()) {
                return base;
            }
        }
    }
    dev_name.trim_end_matches(|c: char| c.is_ascii_digit())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_rog_ally_microsd_and_nvme() {
        assert_eq!(strip_partition_suffix("mmcblk0p1"), "mmcblk0");
        assert_eq!(strip_partition_suffix("nvme0n1p3"), "nvme0n1");
        assert_eq!(
            classify_block_device(strip_partition_suffix("mmcblk0p1"), Some(false)),
            StorageKind::RemovableFlash
        );
        assert_eq!(
            classify_block_device(strip_partition_suffix("nvme0n1p3"), Some(false)),
            StorageKind::NvmeSsd
        );

        let sd_policy = IoSchedulePolicy::from_storage_kind(
            StorageKind::RemovableFlash,
            Path::new("/run/media/Astrian/sdcard/ff14-cn"),
            16,
        );
        assert_eq!(sd_policy.file_concurrency, 1);
        assert_eq!(sd_policy.staging_dir, PathBuf::from("/tmp/sharlayan-staging"));

        let nvme_policy = IoSchedulePolicy::from_storage_kind(
            StorageKind::NvmeSsd,
            Path::new("/var/home/Astrian/Games/ff14-cn"),
            16,
        );
        assert_eq!(nvme_policy.file_concurrency, 8);
    }
}
