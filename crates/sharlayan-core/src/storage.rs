use std::collections::HashSet;
use std::env;
use std::ffi::CString;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use crate::config::AssetMergePreference;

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

/// Adaptive I/O, hydration, and concurrency policy tailored to the underlying storage medium.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IoSchedulePolicy {
    pub storage_kind: StorageKind,
    /// Number of concurrent `.dat` files to verify or patch in parallel.
    pub file_concurrency: usize,
    /// Sequential stream buffer size in bytes.
    pub stream_buffer_bytes: usize,
    /// Directory where downloaded patch archives should be staged before applying.
    pub staging_dir: PathBuf,
    /// Hydration & staging preference (`注重质量` Better vs `注重速度` Faster).
    pub merge_preference: AssetMergePreference,
}

impl IoSchedulePolicy {
    /// Computes the optimal I/O schedule policy for `target_dir` given `cpu_threads` (defaulting to `Better`).
    pub fn for_path(target_dir: &Path, cpu_threads: usize) -> Self {
        Self::for_path_with_preference(target_dir, cpu_threads, AssetMergePreference::Better)
    }

    /// Computes the optimal I/O schedule policy for `target_dir` under `merge_preference` (`注重质量` / `注重速度`).
    pub fn for_path_with_preference(
        target_dir: &Path,
        cpu_threads: usize,
        merge_preference: AssetMergePreference,
    ) -> Self {
        let storage_kind = detect_storage_kind(target_dir);
        Self::from_storage_kind_with_preference(
            storage_kind,
            target_dir,
            cpu_threads,
            merge_preference,
        )
    }

    /// Backward-compatible constructor mapping `sdcard_direct_write` (`false -> Better`, `true -> Faster`).
    pub fn for_path_with_options(
        target_dir: &Path,
        cpu_threads: usize,
        sdcard_direct_write: bool,
    ) -> Self {
        let pref = if sdcard_direct_write {
            AssetMergePreference::Faster
        } else {
            AssetMergePreference::Better
        };
        Self::for_path_with_preference(target_dir, cpu_threads, pref)
    }

    pub fn from_storage_kind(
        storage_kind: StorageKind,
        target_dir: &Path,
        cpu_threads: usize,
    ) -> Self {
        Self::from_storage_kind_with_preference(
            storage_kind,
            target_dir,
            cpu_threads,
            AssetMergePreference::Better,
        )
    }

    pub fn from_storage_kind_with_options(
        storage_kind: StorageKind,
        target_dir: &Path,
        cpu_threads: usize,
        sdcard_direct_write: bool,
    ) -> Self {
        let pref = if sdcard_direct_write {
            AssetMergePreference::Faster
        } else {
            AssetMergePreference::Better
        };
        Self::from_storage_kind_with_preference(storage_kind, target_dir, cpu_threads, pref)
    }

    pub fn from_storage_kind_with_preference(
        storage_kind: StorageKind,
        target_dir: &Path,
        cpu_threads: usize,
        merge_preference: AssetMergePreference,
    ) -> Self {
        let clamped_threads = cpu_threads.clamp(1, 8);
        match storage_kind {
            StorageKind::RemovableFlash => Self {
                storage_kind,
                // Strictly serialize writes on half-duplex MicroSD to prevent I/O queue thrashing
                // and write-speed collapse. In `Better` (`注重质量`) mode, stage downloads in persistent
                // internal SSD cache (`~/.cache/sharlayan/staging`); in `Faster` (`注重速度`) mode, stage
                // directly on the target SD card so internal SSD consumes 0 bytes.
                file_concurrency: 1,
                stream_buffer_bytes: 8 * 1024 * 1024, // 8 MiB sequential buffer
                staging_dir: if merge_preference.is_faster() {
                    target_dir.join(".sharlayan-staging")
                } else {
                    default_persistent_staging_dir()
                },
                merge_preference,
            },
            StorageKind::RotationalHdd => Self {
                storage_kind,
                file_concurrency: 1,
                stream_buffer_bytes: 8 * 1024 * 1024,
                staging_dir: if merge_preference.is_faster() {
                    target_dir.join(".sharlayan-staging")
                } else {
                    default_persistent_staging_dir()
                },
                merge_preference,
            },
            StorageKind::NvmeSsd => Self {
                storage_kind,
                file_concurrency: clamped_threads,
                stream_buffer_bytes: 4 * 1024 * 1024, // 4 MiB per worker
                staging_dir: target_dir.join(".sharlayan-staging"),
                merge_preference,
            },
            StorageKind::StandardSsd | StorageKind::Unknown => Self {
                storage_kind,
                file_concurrency: (clamped_threads / 2).max(2),
                stream_buffer_bytes: 4 * 1024 * 1024,
                staging_dir: target_dir.join(".sharlayan-staging"),
                merge_preference,
            },
        }
    }
}

/// Persistent internal-disk staging directory (`$XDG_CACHE_HOME/sharlayan/staging` or
/// `~/.cache/sharlayan/staging`, falling back to `/tmp/sharlayan-staging`).
pub fn default_persistent_staging_dir() -> PathBuf {
    if let Some(xdg) = env::var_os("XDG_CACHE_HOME") {
        let p = PathBuf::from(xdg);
        if !p.as_os_str().is_empty() {
            return p.join("sharlayan").join("staging");
        }
    }
    if let Some(home) = env::var_os("HOME") {
        let p = PathBuf::from(home);
        if !p.as_os_str().is_empty() {
            return p.join(".cache").join("sharlayan").join("staging");
        }
    }
    PathBuf::from("/tmp/sharlayan-staging")
}

/// Extra sysfs device attributes used to distinguish MicroSD vs soldered eMMC vs USB flash.
#[derive(Debug, Clone, Default)]
pub struct BlockDeviceSysfsHints {
    pub rotational: Option<bool>,
    pub removable: Option<bool>,
    pub is_usb: bool,
    /// `/sys/block/<mmcblk>/device/type` (`"SD"`, `"SDIO"`, `"MMC"`, etc.).
    pub mmc_type: Option<String>,
}

/// Classifies a Linux block device name (e.g., `mmcblk0p1`, `nvme0n1p3`, `sda1`).
pub fn classify_block_device(dev_name: &str, rotational: Option<bool>) -> StorageKind {
    classify_block_device_with_hints(
        dev_name,
        &BlockDeviceSysfsHints {
            rotational,
            ..Default::default()
        },
    )
}

/// Classifies a physical base block device using `/sys/block/<dev>` attributes:
/// - `mmcblk*` with `device/type == "MMC"` (internal soldered eMMC, e.g. 64GB Steam Deck) -> `StandardSsd`
/// - `mmcblk*` (MicroSD / SDIO) -> `RemovableFlash`
/// - `nvme*` -> `NvmeSsd`
/// - USB or removable non-rotational flash (`sd*` thumb drives / card readers) -> `RemovableFlash`
pub fn classify_block_device_with_hints(
    dev_name: &str,
    hints: &BlockDeviceSysfsHints,
) -> StorageKind {
    let base = strip_partition_suffix(dev_name);
    if base.starts_with("mmcblk") {
        if hints
            .mmc_type
            .as_deref()
            .map(|t| t.trim().eq_ignore_ascii_case("MMC"))
            .unwrap_or(false)
            && hints.removable != Some(true)
        {
            return StorageKind::StandardSsd;
        }
        return StorageKind::RemovableFlash;
    }
    if base.starts_with("nvme") {
        return StorageKind::NvmeSsd;
    }
    if hints.rotational == Some(true) {
        return StorageKind::RotationalHdd;
    }
    if hints.is_usb || hints.removable == Some(true) {
        return StorageKind::RemovableFlash;
    }
    match hints.rotational {
        Some(false) => StorageKind::StandardSsd,
        Some(true) => StorageKind::RotationalHdd,
        None => StorageKind::Unknown,
    }
}

/// Resolves the longest-prefix mount in `/proc/mounts` for `target_dir` and inspects `/sys`.
pub fn detect_storage_kind(target_dir: &Path) -> StorageKind {
    let canonical = fs::canonicalize(target_dir).unwrap_or_else(|_| target_dir.to_path_buf());
    let Ok(mounts) = fs::read_to_string("/proc/mounts") else {
        return StorageKind::Unknown;
    };
    detect_storage_kind_from_mounts_and_sysfs(&canonical, &mounts, Path::new("/sys"), |dev_path| {
        fs::canonicalize(dev_path).ok()
    })
}

fn detect_storage_kind_from_mounts_and_sysfs<F>(
    canonical_target: &Path,
    mounts: &str,
    sysfs_root: &Path,
    resolve_dev_node: F,
) -> StorageKind
where
    F: Fn(&Path) -> Option<PathBuf>,
{
    let Some(raw_dev) = backing_block_dev_for_canonical(canonical_target, mounts) else {
        return StorageKind::Unknown;
    };
    let resolved_dev = resolve_dev_node(Path::new(&raw_dev)).unwrap_or_else(|| PathBuf::from(&raw_dev));
    let Some(short_dev) = resolved_dev
        .file_name()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
    else {
        return StorageKind::Unknown;
    };

    let phys_base = resolve_physical_base_block(short_dev, sysfs_root);
    let hints = read_sysfs_block_hints(&phys_base, sysfs_root);
    classify_block_device_with_hints(&phys_base, &hints)
}

/// Walks `<sysfs_root>/class/block/<dev>/slaves/*` (e.g. `dm-0` LUKS / LVM mapper) up to depth 4
/// to uncover the underlying physical block device (`nvme0n1`, `mmcblk0`, `sda`, etc.).
fn resolve_physical_base_block(short_dev: &str, sysfs_root: &Path) -> String {
    let mut current = short_dev.to_string();
    for _ in 0..4 {
        let slaves_dir = sysfs_root.join("class/block").join(&current).join("slaves");
        let first_slave = fs::read_dir(&slaves_dir).ok().and_then(|mut it| {
            it.find_map(|entry| {
                entry
                    .ok()
                    .and_then(|e| e.file_name().into_string().ok())
                    .filter(|s| !s.is_empty())
            })
        });
        if let Some(slave) = first_slave {
            current = slave;
            continue;
        }
        let stripped = strip_partition_suffix(&current);
        if stripped != current
            && sysfs_root
                .join("class/block")
                .join(stripped)
                .join("slaves")
                .is_dir()
        {
            current = stripped.to_string();
            continue;
        }
        break;
    }
    strip_partition_suffix(&current).to_string()
}

fn read_sysfs_block_hints(base_block: &str, sysfs_root: &Path) -> BlockDeviceSysfsHints {
    let block_dir = sysfs_root.join("block").join(base_block);
    let parse_flag = |rel: &str| -> Option<bool> {
        fs::read_to_string(block_dir.join(rel))
            .ok()
            .and_then(|s| match s.trim() {
                "0" => Some(false),
                "1" => Some(true),
                _ => None,
            })
    };
    let rotational = parse_flag("queue/rotational");
    let removable = parse_flag("removable");
    let mmc_type = fs::read_to_string(block_dir.join("device/type"))
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    let is_usb = fs::canonicalize(&block_dir)
        .or_else(|_| fs::read_link(&block_dir))
        .ok()
        .and_then(|p| p.to_str().map(str::to_owned))
        .map(|s| s.contains("/usb"))
        .unwrap_or(false)
        || fs::canonicalize(block_dir.join("device"))
            .or_else(|_| fs::read_link(block_dir.join("device")))
            .ok()
            .and_then(|p| p.to_str().map(str::to_owned))
            .map(|s| s.contains("/usb"))
            .unwrap_or(false);

    BlockDeviceSysfsHints {
        rotational,
        removable,
        is_usb,
        mmc_type,
    }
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

/// Discovered logical filesystem partition/volume suitable for `<mount>/.sharlayan/game_bin`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StorageVolumeCandidate {
    pub mount_path: PathBuf,
    pub display_label: String,
    pub storage_kind: StorageKind,
    pub free_bytes: Option<u64>,
}

/// Queries `(available_bytes_for_unprivileged_user, f_fsid)` via POSIX `statvfs`.
pub fn statvfs_free_and_fsid(path: &Path) -> Option<(u64, u64)> {
    let mut probe = path;
    while !probe.exists() {
        probe = probe.parent()?;
    }
    let c_path = CString::new(probe.as_os_str().as_bytes()).ok()?;
    let mut buf: libc::statvfs = unsafe { std::mem::zeroed() };
    let rc = unsafe { libc::statvfs(c_path.as_ptr(), &mut buf) };
    if rc != 0 {
        return None;
    }
    let free = (buf.f_bavail as u64).saturating_mul(buf.f_frsize as u64);
    #[allow(clippy::useless_conversion)]
    let fsid = u64::from(buf.f_fsid);
    Some((free, fsid))
}

/// Queries available free space in bytes for `path` (walking up to existing ancestor if needed).
pub fn statvfs_free_bytes(path: &Path) -> Option<u64> {
    statvfs_free_and_fsid(path).map(|(free, _)| free)
}

/// Formats byte counts into human-friendly decimal/binary `GB` labels matching Figma (`"723 GB"`).
pub fn format_free_space_gb(bytes: u64) -> String {
    let gib = (bytes as f64) / (1024.0 * 1024.0 * 1024.0);
    if gib >= 10.0 {
        format!("{:.0} GB", gib.round())
    } else {
        format!("{gib:.1} GB")
    }
}

fn unescape_proc_mount_field(raw: &str) -> String {
    raw.replace("\\040", " ")
        .replace("\\011", "\t")
        .replace("\\012", "\n")
        .replace("\\134", "\\")
}

/// Enumerates mounted data partitions distinct from `$HOME`'s filesystem pool (deduplicating
/// Btrfs subvolumes that share the same `f_fsid` or block device partition).
pub fn discover_partition_volumes() -> Vec<StorageVolumeCandidate> {
    let home_dir = env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/"));
    let home_fsid = statvfs_free_and_fsid(&home_dir)
        .map(|(_, id)| id)
        .filter(|&id| id != 0);

    let Ok(mounts) = fs::read_to_string("/proc/mounts") else {
        return Vec::new();
    };

    let mut seen_fsids = HashSet::new();
    if let Some(hid) = home_fsid {
        seen_fsids.insert(hid);
    }
    let mut seen_devs = HashSet::new();
    // Also record `$HOME`'s backing `/dev/*` device so Btrfs subvolumes with `f_fsid == 0` are deduplicated
    if let Some(hdev) = backing_block_dev_for_path(&home_dir, &mounts) {
        seen_devs.insert(hdev);
    }

    let mut out = Vec::new();
    for line in mounts.lines() {
        let mut parts = line.split_whitespace();
        let (Some(dev), Some(raw_mnt), Some(fstype), Some(opts)) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        if !dev.starts_with("/dev/") {
            continue;
        }
        let short_dev = dev.trim_start_matches("/dev/");
        if short_dev.starts_with("loop")
            || short_dev.starts_with("zram")
            || short_dev.starts_with("ram")
            || short_dev.starts_with("sr")
        {
            continue;
        }
        // Exclude FAT32 (`4 GiB - 1` max file size breaks sqpack `.dat` archives) and read-only media
        if matches!(
            fstype,
            "vfat" | "msdos" | "iso9660" | "udf" | "squashfs" | "erofs" | "swap"
        ) {
            continue;
        }
        if opts.split(',').any(|o| o == "ro") {
            continue;
        }

        let mnt_str = unescape_proc_mount_field(raw_mnt);
        let is_user_data_mount = mnt_str.starts_with("/run/media/")
            || mnt_str.starts_with("/var/mnt/")
            || mnt_str.starts_with("/mnt/")
            || mnt_str.starts_with("/media/");
        if !is_user_data_mount {
            continue;
        }

        let mnt_path = PathBuf::from(&mnt_str);
        if !seen_devs.insert(dev.to_string()) {
            continue;
        }
        let stats = statvfs_free_and_fsid(&mnt_path);
        if let Some((_, fsid)) = stats {
            if fsid != 0 && !seen_fsids.insert(fsid) {
                continue;
            }
        }

        let kind = detect_storage_kind(&mnt_path);
        let display_label = format_volume_display_label(&mnt_path, kind);
        out.push(StorageVolumeCandidate {
            display_label,
            mount_path: mnt_path,
            storage_kind: kind,
            free_bytes: stats.map(|(free, _)| free),
        });
    }
    out
}

fn looks_like_uuid(name: &str) -> bool {
    name.len() == 36
        && name.chars().enumerate().all(|(i, c)| match i {
            8 | 13 | 18 | 23 => c == '-',
            _ => c.is_ascii_hexdigit(),
        })
}

fn format_volume_display_label(mount_path: &Path, kind: StorageKind) -> String {
    let leaf = mount_path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or_default()
        .trim();
    match kind {
        StorageKind::RemovableFlash => {
            if leaf.is_empty() || looks_like_uuid(leaf) {
                "SD 卡根目录".to_string()
            } else {
                format!("SD 卡（{leaf}）")
            }
        }
        _ => {
            if leaf.is_empty() || looks_like_uuid(leaf) {
                mount_path.display().to_string()
            } else {
                format!("分区（{leaf}）")
            }
        }
    }
}

fn backing_block_dev_for_path(target_dir: &Path, mounts: &str) -> Option<String> {
    let canonical = fs::canonicalize(target_dir).unwrap_or_else(|_| target_dir.to_path_buf());
    backing_block_dev_for_canonical(&canonical, mounts)
}

fn backing_block_dev_for_canonical(canonical: &Path, mounts: &str) -> Option<String> {
    let mut best_len = 0usize;
    let mut best_dev = None;
    for line in mounts.lines() {
        let mut parts = line.split_whitespace();
        let (Some(raw_dev), Some(raw_mnt)) = (parts.next(), parts.next()) else {
            continue;
        };
        let dev = unescape_proc_mount_field(raw_dev);
        if !dev.starts_with("/dev/") {
            continue;
        }
        let mnt_str = unescape_proc_mount_field(raw_mnt);
        let mnt_path = Path::new(&mnt_str);
        if canonical.starts_with(mnt_path) && mnt_str.len() >= best_len {
            best_len = mnt_str.len();
            best_dev = Some(dev);
        }
    }
    best_dev
}

/// Scans well-known external FFXIV CN launcher installations (e.g. XIVLauncher CN `~/.xlcore_cn`,
/// Flatpak XIVLauncher, and local Wine/Proton prefixes) so users can link them in 1 click.
pub fn discover_external_cn_game_dirs() -> Vec<(String, PathBuf)> {
    let Some(home) = env::var_os("HOME").map(PathBuf::from) else {
        return Vec::new();
    };
    let candidates = [
        ("XIVLauncher CN (~/.xlcore_cn)", home.join(".xlcore_cn/ffxiv")),
        (
            "XIVLauncher CN (Flatpak)",
            home.join(".var/app/dev.goats.xivlauncher/data/xlcore_cn/ffxiv"),
        ),
        (
            "XIVLauncher CN (Flatpak CN)",
            home.join(".var/app/cn.ottercorp.xivlauncher_cn/data/xlcore_cn/ffxiv"),
        ),
        (
            "本地 Wine 客户端 (~/.local/share/ff14-cn)",
            home.join(".local/share/ff14-cn/pfx/drive_c/Program Files/上海数龙科技有限公司/最终幻想XIV"),
        ),
    ];

    let mut seen = HashSet::new();
    let mut found = Vec::new();
    for (label, base) in candidates {
        let game_dir = if base.join("ffxiv_dx11.exe").is_file() || base.join("ffxivgame.ver").is_file()
        {
            base
        } else if base.join("game/ffxiv_dx11.exe").is_file()
            || base.join("game/ffxivgame.ver").is_file()
        {
            base.join("game")
        } else {
            continue;
        };
        let canon = fs::canonicalize(&game_dir).unwrap_or_else(|_| game_dir.clone());
        if seen.insert(canon) {
            found.push((label.to_string(), game_dir));
        }
    }
    found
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
        assert_eq!(sd_policy.staging_dir, default_persistent_staging_dir());

        let sd_direct_policy = IoSchedulePolicy::from_storage_kind_with_options(
            StorageKind::RemovableFlash,
            Path::new("/run/media/Astrian/sdcard/ff14-cn"),
            16,
            true,
        );
        assert_eq!(sd_direct_policy.file_concurrency, 1);
        assert_eq!(
            sd_direct_policy.staging_dir,
            PathBuf::from("/run/media/Astrian/sdcard/ff14-cn/.sharlayan-staging")
        );

        let nvme_policy = IoSchedulePolicy::from_storage_kind(
            StorageKind::NvmeSsd,
            Path::new("/var/home/Astrian/Games/ff14-cn"),
            16,
        );
        assert_eq!(nvme_policy.file_concurrency, 8);
        assert_eq!(nvme_policy.merge_preference, AssetMergePreference::Better);
    }

    #[test]
    fn storage_policy_maps_merge_preference_across_nvme_and_microsd() {
        let sd_root = Path::new("/run/media/Astrian/sdcard/ff14-cn");
        let nvme_root = Path::new("/var/home/Astrian/Games/ff14-cn");

        let sd_better = IoSchedulePolicy::from_storage_kind_with_preference(
            StorageKind::RemovableFlash,
            sd_root,
            8,
            AssetMergePreference::Better,
        );
        assert_eq!(sd_better.merge_preference, AssetMergePreference::Better);
        assert_eq!(sd_better.staging_dir, default_persistent_staging_dir());
        assert_eq!(sd_better.file_concurrency, 1);

        let sd_faster = IoSchedulePolicy::from_storage_kind_with_preference(
            StorageKind::RemovableFlash,
            sd_root,
            8,
            AssetMergePreference::Faster,
        );
        assert_eq!(sd_faster.merge_preference, AssetMergePreference::Faster);
        assert_eq!(sd_faster.staging_dir, sd_root.join(".sharlayan-staging"));
        assert_eq!(sd_faster.file_concurrency, 1);

        // NVMe SSD ALSO preserves `Faster` preference (no longer grayed out or ignored on SSD!)
        let nvme_faster = IoSchedulePolicy::from_storage_kind_with_preference(
            StorageKind::NvmeSsd,
            nvme_root,
            8,
            AssetMergePreference::Faster,
        );
        assert_eq!(nvme_faster.merge_preference, AssetMergePreference::Faster);
        assert_eq!(nvme_faster.staging_dir, nvme_root.join(".sharlayan-staging"));
        assert_eq!(nvme_faster.file_concurrency, 8);
    }

    #[test]
    fn unescapes_proc_mounts_spaces_and_resolves_usb_emmc_and_luks_slaves() {
        let fake_sys = env::temp_dir().join(format!(
            "sharlayan_sysfs_test_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&fake_sys);

        // 1. MicroSD `mmcblk0` (`device/type = SD`)
        fs::create_dir_all(fake_sys.join("block/mmcblk0/queue")).unwrap();
        fs::create_dir_all(fake_sys.join("block/mmcblk0/device")).unwrap();
        fs::write(fake_sys.join("block/mmcblk0/queue/rotational"), "0\n").unwrap();
        fs::write(fake_sys.join("block/mmcblk0/device/type"), "SD\n").unwrap();

        // 2. Soldered eMMC `mmcblk1` (`device/type = MMC`, `removable = 0`)
        fs::create_dir_all(fake_sys.join("block/mmcblk1/queue")).unwrap();
        fs::create_dir_all(fake_sys.join("block/mmcblk1/device")).unwrap();
        fs::write(fake_sys.join("block/mmcblk1/queue/rotational"), "0\n").unwrap();
        fs::write(fake_sys.join("block/mmcblk1/removable"), "0\n").unwrap();
        fs::write(fake_sys.join("block/mmcblk1/device/type"), "MMC\n").unwrap();

        // 3. USB flash thumb drive `sda` (`rotational = 0`, `removable = 1`)
        fs::create_dir_all(fake_sys.join("block/sda/queue")).unwrap();
        fs::write(fake_sys.join("block/sda/queue/rotational"), "0\n").unwrap();
        fs::write(fake_sys.join("block/sda/removable"), "1\n").unwrap();

        // 4. LUKS `/dev/mapper/luks-nvme` -> `/dev/dm-0` -> `slaves/nvme0n1p3`
        fs::create_dir_all(fake_sys.join("block/nvme0n1/queue")).unwrap();
        fs::write(fake_sys.join("block/nvme0n1/queue/rotational"), "0\n").unwrap();
        fs::create_dir_all(fake_sys.join("class/block/dm-0/slaves/nvme0n1p3")).unwrap();

        let mounts = "\
/dev/mapper/luks-nvme / btrfs rw 0 0
/dev/mmcblk0p1 /run/media/deck/SD\\040Card ext4 rw 0 0
/dev/mmcblk1p1 /var/mnt/emmc_pool ext4 rw 0 0
/dev/sda1 /run/media/deck/USB\\040Flash exfat rw 0 0
";
        let resolver = |dev: &Path| -> Option<PathBuf> {
            if dev == Path::new("/dev/mapper/luks-nvme") {
                Some(PathBuf::from("/dev/dm-0"))
            } else {
                Some(dev.to_path_buf())
            }
        };

        assert_eq!(
            detect_storage_kind_from_mounts_and_sysfs(
                Path::new("/run/media/deck/SD Card/FF14"),
                mounts,
                &fake_sys,
                resolver,
            ),
            StorageKind::RemovableFlash,
            "mount point with \\040 space escape must match MicroSD!"
        );
        assert_eq!(
            detect_storage_kind_from_mounts_and_sysfs(
                Path::new("/var/mnt/emmc_pool/FF14"),
                mounts,
                &fake_sys,
                resolver,
            ),
            StorageKind::StandardSsd,
            "soldered internal eMMC (type=MMC) must classify as StandardSsd!"
        );
        assert_eq!(
            detect_storage_kind_from_mounts_and_sysfs(
                Path::new("/run/media/deck/USB Flash/FF14"),
                mounts,
                &fake_sys,
                resolver,
            ),
            StorageKind::RemovableFlash,
            "removable USB flash drive must classify as RemovableFlash!"
        );
        assert_eq!(
            detect_storage_kind_from_mounts_and_sysfs(
                Path::new("/var/home/deck/.sharlayan/game_bin"),
                mounts,
                &fake_sys,
                resolver,
            ),
            StorageKind::NvmeSsd,
            "LUKS /dev/mapper -> dm-0 -> slaves/nvme0n1p3 must classify as NvmeSsd!"
        );

        let _ = fs::remove_dir_all(&fake_sys);
    }
}
