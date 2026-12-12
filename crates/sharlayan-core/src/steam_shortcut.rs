//! Pure-Rust Steam `shortcuts.vdf` lossless binary codec, Non-Steam AppID calculator,
//! Steam process lifecycle helper, and custom `config/grid/` artwork installer.
//!
//! Preserves 100% of existing non-Steam shortcuts and unknown binary VDF fields (including
//! arbitrary non-UTF8 byte sequences) while idempotently upserting Sharlayan and deploying
//! all 5 Steam Library artworks (`<appid>.png`, `<appid>p.png`, `<appid>_hero.png`,
//! `<appid>_logo.png`, `<appid>_icon.png`).

use std::env;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU8, Ordering};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use crc32fast::Hasher as Crc32Hasher;

const VDF_TYPE_MAP: u8 = 0x00;
const VDF_TYPE_STR: u8 = 0x01;
const VDF_TYPE_U32: u8 = 0x02;
const VDF_TYPE_F32: u8 = 0x03;
const VDF_TYPE_PTR: u8 = 0x04;
const VDF_TYPE_WSTR: u8 = 0x05;
const VDF_TYPE_COLOR: u8 = 0x06;
const VDF_TYPE_U64: u8 = 0x07;
const VDF_END_MAP: u8 = 0x08;
const VDF_TYPE_I64: u8 = 0x0A;
const VDF_ALT_END_MAP: u8 = 0x0B;

/// Ordered binary VDF map preserving original insertion order, key casing, and raw bytes.
pub type VdfMap = Vec<(Vec<u8>, VdfValue)>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VdfValue {
    Map { entries: VdfMap, end_tag: u8 },
    Str(Vec<u8>),
    U32(u32),
    F32([u8; 4]),
    Ptr([u8; 4]),
    WideStr(Vec<u8>),
    Color([u8; 4]),
    U64(u64),
    I64(i64),
}

/// Complete binary VDF document preserving top-level entries AND exact trailing root end-marker
/// bytes (such as Steam's trailing root `0x08`), guaranteeing byte-for-byte roundtrip identity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BinaryVdfDoc {
    pub entries: VdfMap,
    pub root_trailing_end_markers: Vec<u8>,
}

/// Packaging flavor of a running local Steam client.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SteamClientFlavor {
    Native,
    Flatpak,
}

static LAST_SHUTDOWN_STEAM_FLAVOR: AtomicU8 = AtomicU8::new(0);

/// Complete 5-piece custom Steam Library artwork bundle exported from Sharlayan's Figma marketing assets.
#[derive(Debug, Clone, Copy)]
pub struct SteamGridArtwork<'a> {
    /// `512 × 512` app icon (`<appid>_icon.png` + `shortcuts.vdf` `icon` path).
    pub icon_png: &'a [u8],
    /// `920 × 430` horizontal library header (`<appid>.png`).
    pub header_png: &'a [u8],
    /// `600 × 900` vertical library capsule/poster (`<appid>p.png`).
    pub capsule_png: &'a [u8],
    /// `1920 × 620` top banner hero (`<appid>_hero.png`).
    pub hero_png: &'a [u8],
    /// `951 × 140` transparent title logo (`<appid>_logo.png`).
    pub logo_png: &'a [u8],
}

/// Current registration state of Sharlayan inside local Steam `shortcuts.vdf`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SteamShortcutStatus {
    /// No local Steam `userdata/<uid>` directory found.
    NoSteamUserdata,
    /// Steam userdata exists, but Sharlayan is not registered yet.
    NotAdded { userdata_count: usize },
    /// Sharlayan is registered in at least one Steam user profile.
    Added {
        app_id: u32,
        userdata_count: usize,
        exe_matches_current: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SteamShortcutInstallOutcome {
    pub app_id: u32,
    pub exe_path: PathBuf,
    pub profiles_updated: usize,
    pub was_updated_in_place: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SteamShortcutRemoveOutcome {
    pub profiles_updated: usize,
    pub removed_entries: usize,
    pub removed_grid_files: usize,
}

/// Computes Steam's unsigned 32-bit Non-Steam Shortcut `appid`:
/// `CRC32(quoted_exe + app_name) | 0x8000_0000`.
pub fn compute_non_steam_appid(quoted_exe: &str, app_name: &str) -> u32 {
    let mut hasher = Crc32Hasher::new();
    hasher.update(quoted_exe.as_bytes());
    hasher.update(app_name.as_bytes());
    hasher.finalize() | 0x8000_0000
}

/// Resolves the canonical user-facing executable path to register in Steam:
/// prefers `$APPIMAGE` when running inside an AppImage mount so updates/reboots never break the path!
pub fn resolve_launcher_shortcut_exe() -> Result<PathBuf, String> {
    if let Some(appimage) = env::var_os("APPIMAGE") {
        let p = PathBuf::from(appimage);
        if p.is_file() {
            return Ok(p);
        }
    }
    env::current_exe().map_err(|e| format!("无法获取当前启动器可执行文件路径: {e}"))
}

/// Persistent user-space directory (`~/.local/share/sharlayan/steam-grid`) used to host `icon.png`
/// so AppImage temporary FUSE mount paths (`/tmp/.mount_*`) are never written into `shortcuts.vdf`.
pub fn persistent_steam_icon_dir() -> PathBuf {
    if let Some(xdg) = env::var_os("XDG_DATA_HOME").filter(|s| !s.is_empty()) {
        return PathBuf::from(xdg).join("sharlayan/steam-grid");
    }
    if let Some(home) = env::var_os("HOME").filter(|s| !s.is_empty()) {
        return PathBuf::from(home).join(".local/share/sharlayan/steam-grid");
    }
    PathBuf::from("/tmp/sharlayan-steam-grid")
}

/// Discovers active `<steam_root>/userdata/<steam3_uid>` directories on Linux / Bazzite / SteamOS.
pub fn discover_steam_userdata_dirs(explicit_steam_root: Option<&Path>) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Some(sr) = explicit_steam_root {
        roots.push(sr.to_path_buf());
    }
    if let Some(home) = env::var_os("HOME").map(PathBuf::from) {
        roots.push(home.join(".local/share/Steam"));
        roots.push(home.join(".steam/steam"));
        roots.push(home.join(".steam/root"));
        roots.push(home.join(".var/app/com.valvesoftware.Steam/.local/share/Steam"));
    }

    let mut seen_canon = std::collections::HashSet::new();
    let mut profiles: Vec<(SystemTime, PathBuf)> = Vec::new();

    for root in roots {
        let userdata = root.join("userdata");
        let Ok(canon_ud) = fs::canonicalize(&userdata) else {
            continue;
        };
        if !seen_canon.insert(canon_ud) {
            continue;
        }
        let Ok(entries) = fs::read_dir(&userdata) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            let Some(uid_str) = entry.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            // Exclude anonymous/system `0` dir; Steam3 account IDs are positive integers.
            if uid_str.is_empty() || uid_str == "0" || !uid_str.chars().all(|c| c.is_ascii_digit()) {
                continue;
            }
            let mtime = fs::metadata(path.join("config/localconfig.vdf"))
                .or_else(|_| fs::metadata(path.join("config/shortcuts.vdf")))
                .or_else(|_| fs::metadata(&path))
                .and_then(|m| m.modified())
                .unwrap_or(SystemTime::UNIX_EPOCH);
            profiles.push((mtime, path));
        }
    }

    profiles.sort_by_key(|a| std::cmp::Reverse(a.0));
    profiles.into_iter().map(|(_, p)| p).collect()
}

/// Detects whether the current user has a running `steam` client process in `/proc`,
/// distinguishing native host Steam (`steam`) from Flatpak Steam (`com.valvesoftware.Steam`).
pub fn detect_running_steam_flavor() -> Option<SteamClientFlavor> {
    let my_uid = unsafe { libc::geteuid() };
    let proc_entries = fs::read_dir("/proc").ok()?;
    let mut found_any = false;

    for entry in proc_entries.flatten() {
        let fname = entry.file_name();
        let Some(pid_str) = fname.to_str() else {
            continue;
        };
        if !pid_str.chars().all(|c| c.is_ascii_digit()) {
            continue;
        }
        let proc_path = entry.path();
        let Ok(meta) = fs::metadata(&proc_path) else {
            continue;
        };
        use std::os::unix::fs::MetadataExt;
        if meta.uid() != my_uid {
            continue;
        }
        let Ok(comm) = fs::read_to_string(proc_path.join("comm")) else {
            continue;
        };
        if comm.trim() != "steam" {
            continue;
        }
        found_any = true;
        if let Ok(env_bytes) = fs::read(proc_path.join("environ")) {
            if env_bytes
                .windows(b"FLATPAK_ID=com.valvesoftware.Steam".len())
                .any(|w| w == b"FLATPAK_ID=com.valvesoftware.Steam")
            {
                return Some(SteamClientFlavor::Flatpak);
            }
        }
        if let Ok(cgroup) = fs::read_to_string(proc_path.join("cgroup")) {
            if cgroup.contains("com.valvesoftware.Steam") {
                return Some(SteamClientFlavor::Flatpak);
            }
        }
    }

    found_any.then_some(SteamClientFlavor::Native)
}

/// Checks whether the current user has a running `steam` client process in `/proc`.
pub fn is_steam_client_running() -> bool {
    detect_running_steam_flavor().is_some()
}

/// Requests a clean Steam shutdown (`steam -shutdown` or `flatpak run com.valvesoftware.Steam -shutdown`)
/// and waits until the `steam` process exits so its in-memory shortcut list cannot overwrite our
/// `shortcuts.vdf` edits on exit.
pub fn graceful_shutdown_steam_and_wait(timeout: Duration) -> Result<(), String> {
    let Some(mut flavor) = detect_running_steam_flavor() else {
        return Ok(());
    };

    match flavor {
        SteamClientFlavor::Flatpak => {
            let _ = Command::new("flatpak")
                .args(["run", "com.valvesoftware.Steam", "-shutdown"])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
        SteamClientFlavor::Native => {
            let native_res = Command::new("steam")
                .arg("-shutdown")
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
            if matches!(native_res, Err(ref e) if e.kind() == io::ErrorKind::NotFound) {
                flavor = SteamClientFlavor::Flatpak;
                let _ = Command::new("flatpak")
                    .args(["run", "com.valvesoftware.Steam", "-shutdown"])
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status();
            }
        }
    }

    LAST_SHUTDOWN_STEAM_FLAVOR.store(
        match flavor {
            SteamClientFlavor::Native => 1,
            SteamClientFlavor::Flatpak => 2,
        },
        Ordering::Relaxed,
    );

    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if !is_steam_client_running() {
            // Brief settle pause so Steam's background writer finishes closing descriptors.
            thread::sleep(Duration::from_millis(450));
            return Ok(());
        }
        thread::sleep(Duration::from_millis(250));
    }
    Err("等待 Steam 客户端退出超时，请先手动退出 Steam 后再试".to_string())
}

/// Relaunches Steam quietly in the background (`steam -silent` or Flatpak equivalent)
/// detached from Sharlayan's process group.
pub fn relaunch_steam_background() {
    let recorded = LAST_SHUTDOWN_STEAM_FLAVOR.load(Ordering::Relaxed);
    if recorded == 2 {
        let mut cmd = Command::new("flatpak");
        cmd.args(["run", "com.valvesoftware.Steam", "-silent"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .process_group(0);
        let _ = cmd.spawn();
        return;
    }

    let mut cmd = Command::new("steam");
    cmd.arg("-silent")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0);
    if let Err(e) = cmd.spawn() {
        if e.kind() == io::ErrorKind::NotFound {
            let mut fp = Command::new("flatpak");
            fp.args(["run", "com.valvesoftware.Steam", "-silent"])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .process_group(0);
            let _ = fp.spawn();
        }
    }
}

/// Probes current `shortcuts.vdf` state across discovered Steam user profiles (`< 1ms`).
pub fn detect_steam_shortcut_status(explicit_steam_root: Option<&Path>) -> SteamShortcutStatus {
    let profiles = discover_steam_userdata_dirs(explicit_steam_root);
    if profiles.is_empty() {
        return SteamShortcutStatus::NoSteamUserdata;
    }
    let expected_quoted_exe = resolve_launcher_shortcut_exe()
        .ok()
        .map(|p| format!("\"{}\"", p.display()));

    for prof in &profiles {
        let vdf_path = prof.join("config/shortcuts.vdf");
        let Ok(bytes) = fs::read(&vdf_path) else {
            continue;
        };
        if bytes.is_empty() {
            continue;
        };
        let Ok(doc) = parse_binary_vdf_doc(&bytes) else {
            continue;
        };
        if let Some((app_id, cur_exe)) = find_existing_sharlayan_entry(&doc.entries) {
            let exe_matches_current = expected_quoted_exe
                .as_deref()
                .is_some_and(|exp| exp == cur_exe);
            return SteamShortcutStatus::Added {
                app_id,
                userdata_count: profiles.len(),
                exe_matches_current,
            };
        }
    }

    SteamShortcutStatus::NotAdded {
        userdata_count: profiles.len(),
    }
}

/// Installs or updates the Sharlayan Non-Steam Shortcut and all 5 custom Grid artworks across
/// all local Steam `userdata/<uid>` profiles (or a specified slice of `userdata_dirs` for tests).
pub fn install_sharlayan_steam_shortcut_to_profiles(
    userdata_dirs: &[PathBuf],
    exe_path: &Path,
    persistent_icon_dir: &Path,
    artwork: &SteamGridArtwork<'_>,
) -> Result<SteamShortcutInstallOutcome, String> {
    if userdata_dirs.is_empty() {
        return Err("未在系统中检测到 Steam 用户目录 (userdata)".to_string());
    }

    fs::create_dir_all(persistent_icon_dir)
        .map_err(|e| format!("无法创建图标目录 {}: {e}", persistent_icon_dir.display()))?;
    let stable_icon_path = persistent_icon_dir.join("sharlayan_icon.png");
    write_atomic_file(&stable_icon_path, artwork.icon_png)?;

    let start_dir = exe_path.parent().unwrap_or_else(|| Path::new("/"));
    let quoted_exe = format!("\"{}\"", exe_path.display());
    let quoted_start_dir = format!("\"{}\"", start_dir.display());
    let icon_str = stable_icon_path.to_string_lossy().into_owned();

    let mut chosen_appid = compute_non_steam_appid(&quoted_exe, "Sharlayan");
    let mut any_updated_in_place = false;
    let mut profiles_updated = 0usize;

    for prof in userdata_dirs {
        let cfg_dir = prof.join("config");
        let grid_dir = cfg_dir.join("grid");
        fs::create_dir_all(&grid_dir)
            .map_err(|e| format!("无法创建 Steam grid 目录 {}: {e}", grid_dir.display()))?;

        let vdf_path = cfg_dir.join("shortcuts.vdf");
        let mut doc = if vdf_path.is_file() {
            let raw = fs::read(&vdf_path)
                .map_err(|e| format!("读取 {} 失败: {e}", vdf_path.display()))?;
            // Create safety backup before modifying non-empty `shortcuts.vdf`
            if !raw.is_empty() {
                let bak_path = cfg_dir.join("shortcuts.vdf.sharlayan.bak");
                let _ = fs::write(&bak_path, &raw);
                parse_binary_vdf_doc(&raw)?
            } else {
                empty_shortcuts_doc()
            }
        } else {
            empty_shortcuts_doc()
        };

        let (entry_appid, updated_existing) = upsert_sharlayan_in_vdf(
            &mut doc.entries,
            &quoted_exe,
            &quoted_start_dir,
            &icon_str,
        );
        chosen_appid = entry_appid;
        if updated_existing {
            any_updated_in_place = true;
        }

        let encoded = encode_binary_vdf_doc(&doc);
        write_atomic_file(&vdf_path, &encoded)?;

        // Deploy all 5 custom Steam Library artworks under `<appid>*`!
        write_atomic_file(&grid_dir.join(format!("{entry_appid}.png")), artwork.header_png)?;
        write_atomic_file(&grid_dir.join(format!("{entry_appid}p.png")), artwork.capsule_png)?;
        write_atomic_file(&grid_dir.join(format!("{entry_appid}_hero.png")), artwork.hero_png)?;
        write_atomic_file(&grid_dir.join(format!("{entry_appid}_logo.png")), artwork.logo_png)?;
        write_atomic_file(&grid_dir.join(format!("{entry_appid}_icon.png")), artwork.icon_png)?;

        profiles_updated += 1;
    }

    Ok(SteamShortcutInstallOutcome {
        app_id: chosen_appid,
        exe_path: exe_path.to_path_buf(),
        profiles_updated,
        was_updated_in_place: any_updated_in_place,
    })
}

/// High-level entry point discovering local Steam profiles and installing Sharlayan + Grid artwork.
pub fn install_sharlayan_steam_shortcut(
    explicit_steam_root: Option<&Path>,
    artwork: &SteamGridArtwork<'_>,
) -> Result<SteamShortcutInstallOutcome, String> {
    let profiles = discover_steam_userdata_dirs(explicit_steam_root);
    let exe_path = resolve_launcher_shortcut_exe()?;
    let icon_dir = persistent_steam_icon_dir();
    install_sharlayan_steam_shortcut_to_profiles(&profiles, &exe_path, &icon_dir, artwork)
}

/// Removes Sharlayan Non-Steam Shortcut entries and their 5 custom Grid artworks across the
/// supplied Steam `userdata/<uid>` profiles, preserving all other shortcuts losslessly.
pub fn remove_sharlayan_steam_shortcut_from_profiles(
    userdata_dirs: &[PathBuf],
    persistent_icon_dir: &Path,
) -> Result<SteamShortcutRemoveOutcome, String> {
    let mut outcome = SteamShortcutRemoveOutcome::default();

    for prof in userdata_dirs {
        let cfg_dir = prof.join("config");
        let grid_dir = cfg_dir.join("grid");
        let vdf_path = cfg_dir.join("shortcuts.vdf");
        if !vdf_path.is_file() {
            continue;
        }
        let raw = fs::read(&vdf_path)
            .map_err(|e| format!("读取 {} 失败: {e}", vdf_path.display()))?;
        if raw.is_empty() {
            continue;
        }
        let mut doc = parse_binary_vdf_doc(&raw)?;
        let removed_appids = remove_sharlayan_from_vdf(&mut doc.entries);
        if removed_appids.is_empty() {
            continue;
        }

        let bak_path = cfg_dir.join("shortcuts.vdf.sharlayan.bak");
        let _ = fs::write(&bak_path, &raw);

        let encoded = encode_binary_vdf_doc(&doc);
        write_atomic_file(&vdf_path, &encoded)?;

        for appid in &removed_appids {
            for name in [
                format!("{appid}.png"),
                format!("{appid}p.png"),
                format!("{appid}_hero.png"),
                format!("{appid}_logo.png"),
                format!("{appid}_icon.png"),
            ] {
                let p = grid_dir.join(name);
                if p.is_file() && fs::remove_file(&p).is_ok() {
                    outcome.removed_grid_files += 1;
                }
            }
        }

        outcome.profiles_updated += 1;
        outcome.removed_entries += removed_appids.len();
    }

    let stable_icon_path = persistent_icon_dir.join("sharlayan_icon.png");
    if stable_icon_path.is_file() {
        let _ = fs::remove_file(&stable_icon_path);
    }
    if persistent_icon_dir.is_dir() {
        let _ = fs::remove_dir(persistent_icon_dir);
    }

    Ok(outcome)
}

/// High-level entry point discovering local Steam profiles and removing Sharlayan + Grid artwork.
pub fn remove_sharlayan_steam_shortcut(
    explicit_steam_root: Option<&Path>,
) -> Result<SteamShortcutRemoveOutcome, String> {
    let profiles = discover_steam_userdata_dirs(explicit_steam_root);
    let icon_dir = persistent_steam_icon_dir();
    remove_sharlayan_steam_shortcut_from_profiles(&profiles, &icon_dir)
}

fn write_atomic_file(dest: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("无法创建目录 {}: {e}", parent.display()))?;
    }
    let fname = dest
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("file");
    let tmp = dest.with_file_name(format!(".{fname}.sharlayan.tmp"));
    let mut f = OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .open(&tmp)
        .map_err(|e| format!("无法写入临时文件 {}: {e}", tmp.display()))?;
    f.write_all(bytes)
        .map_err(|e| format!("写入 {} 失败: {e}", tmp.display()))?;
    f.sync_all()
        .map_err(|e| format!("同步 {} 失败: {e}", tmp.display()))?;
    drop(f);
    fs::rename(&tmp, dest).map_err(|e| format!("提交 {} 失败: {e}", dest.display()))
}

// ============================================================================
// Lossless Binary VDF Parser, Encoder & Upsert Helpers
// ============================================================================

fn empty_shortcuts_doc() -> BinaryVdfDoc {
    BinaryVdfDoc {
        entries: vec![(
            b"shortcuts".to_vec(),
            VdfValue::Map {
                entries: Vec::new(),
                end_tag: VDF_END_MAP,
            },
        )],
        root_trailing_end_markers: vec![VDF_END_MAP],
    }
}

pub fn parse_binary_vdf(bytes: &[u8]) -> Result<VdfMap, String> {
    Ok(parse_binary_vdf_doc(bytes)?.entries)
}

const MAX_VDF_RECURSION_DEPTH: usize = 32;

pub fn parse_binary_vdf_doc(bytes: &[u8]) -> Result<BinaryVdfDoc, String> {
    let mut pos = 0usize;
    let (entries, first_root_end) = parse_vdf_map_until(bytes, &mut pos, false, 0)?;
    let mut root_trailing_end_markers = Vec::new();
    if let Some(end_b) = first_root_end {
        root_trailing_end_markers.push(end_b);
        while pos < bytes.len() {
            let b = bytes[pos];
            if b == VDF_END_MAP || b == VDF_ALT_END_MAP {
                root_trailing_end_markers.push(b);
                pos += 1;
            } else {
                return Err(format!(
                    "unexpected trailing byte 0x{b:02x} after root end marker at offset {pos}"
                ));
            }
        }
    }
    Ok(BinaryVdfDoc {
        entries,
        root_trailing_end_markers,
    })
}

fn parse_vdf_map_until(
    bytes: &[u8],
    pos: &mut usize,
    expect_end_marker: bool,
    depth: usize,
) -> Result<(VdfMap, Option<u8>), String> {
    if depth > MAX_VDF_RECURSION_DEPTH {
        return Err(format!(
            "binary VDF exceeds maximum nesting depth ({MAX_VDF_RECURSION_DEPTH})"
        ));
    }
    let mut map = Vec::new();
    while *pos < bytes.len() {
        let tag = bytes[*pos];
        *pos += 1;
        if tag == VDF_END_MAP || tag == VDF_ALT_END_MAP {
            return Ok((map, Some(tag)));
        }
        let key = read_c_bytes(bytes, pos)?;
        let val = match tag {
            VDF_TYPE_MAP => {
                let (sub, end_opt) = parse_vdf_map_until(bytes, pos, true, depth + 1)?;
                VdfValue::Map {
                    entries: sub,
                    end_tag: end_opt.unwrap_or(VDF_END_MAP),
                }
            }
            VDF_TYPE_STR => VdfValue::Str(read_c_bytes(bytes, pos)?),
            VDF_TYPE_U32 => {
                let b = read_fixed_4(bytes, pos, "u32")?;
                VdfValue::U32(u32::from_le_bytes(b))
            }
            VDF_TYPE_F32 => VdfValue::F32(read_fixed_4(bytes, pos, "f32")?),
            VDF_TYPE_PTR => VdfValue::Ptr(read_fixed_4(bytes, pos, "ptr")?),
            VDF_TYPE_WSTR => VdfValue::WideStr(read_utf16le_c_bytes(bytes, pos)?),
            VDF_TYPE_COLOR => VdfValue::Color(read_fixed_4(bytes, pos, "color")?),
            VDF_TYPE_U64 => {
                let b = read_fixed_8(bytes, pos, "u64")?;
                VdfValue::U64(u64::from_le_bytes(b))
            }
            VDF_TYPE_I64 => {
                let b = read_fixed_8(bytes, pos, "i64")?;
                VdfValue::I64(i64::from_le_bytes(b))
            }
            other => {
                return Err(format!(
                    "unsupported binary VDF value tag 0x{other:02x} at byte offset {}",
                    *pos - 1
                ));
            }
        };
        map.push((key, val));
    }
    if expect_end_marker {
        return Err("unexpected EOF inside binary VDF sub-map (missing 0x08)".to_string());
    }
    Ok((map, None))
}

fn read_fixed_4(bytes: &[u8], pos: &mut usize, label: &str) -> Result<[u8; 4], String> {
    let slice = bytes
        .get(*pos..*pos + 4)
        .ok_or_else(|| format!("truncated {label} in binary VDF"))?;
    *pos += 4;
    Ok([slice[0], slice[1], slice[2], slice[3]])
}

fn read_fixed_8(bytes: &[u8], pos: &mut usize, label: &str) -> Result<[u8; 8], String> {
    let slice = bytes
        .get(*pos..*pos + 8)
        .ok_or_else(|| format!("truncated {label} in binary VDF"))?;
    *pos += 8;
    Ok([
        slice[0], slice[1], slice[2], slice[3], slice[4], slice[5], slice[6], slice[7],
    ])
}

fn read_c_bytes(bytes: &[u8], pos: &mut usize) -> Result<Vec<u8>, String> {
    let start = *pos;
    let rel_nul = bytes[start..]
        .iter()
        .position(|&b| b == 0)
        .ok_or_else(|| "unterminated C string in binary VDF".to_string())?;
    let out = bytes[start..start + rel_nul].to_vec();
    *pos = start + rel_nul + 1;
    Ok(out)
}

fn read_utf16le_c_bytes(bytes: &[u8], pos: &mut usize) -> Result<Vec<u8>, String> {
    let start = *pos;
    let mut cur = start;
    loop {
        let pair = bytes
            .get(cur..cur + 2)
            .ok_or_else(|| "unterminated UTF-16LE WideString in binary VDF".to_string())?;
        if pair[0] == 0 && pair[1] == 0 {
            let out = bytes[start..cur].to_vec();
            *pos = cur + 2;
            return Ok(out);
        }
        cur += 2;
    }
}

pub fn encode_binary_vdf(root: &VdfMap) -> Vec<u8> {
    let mut out = Vec::new();
    encode_vdf_map_into(root, &mut out, None);
    out
}

pub fn encode_binary_vdf_doc(doc: &BinaryVdfDoc) -> Vec<u8> {
    let mut out = Vec::new();
    encode_vdf_map_into(&doc.entries, &mut out, None);
    out.extend_from_slice(&doc.root_trailing_end_markers);
    out
}

fn encode_vdf_map_into(map: &VdfMap, out: &mut Vec<u8>, closing_end_tag: Option<u8>) {
    for (k, v) in map {
        match v {
            VdfValue::Map { entries, end_tag } => {
                out.push(VDF_TYPE_MAP);
                out.extend_from_slice(k);
                out.push(0);
                encode_vdf_map_into(entries, out, Some(*end_tag));
            }
            VdfValue::Str(s) => {
                out.push(VDF_TYPE_STR);
                out.extend_from_slice(k);
                out.push(0);
                out.extend_from_slice(s);
                out.push(0);
            }
            VdfValue::U32(n) => {
                out.push(VDF_TYPE_U32);
                out.extend_from_slice(k);
                out.push(0);
                out.extend_from_slice(&n.to_le_bytes());
            }
            VdfValue::F32(raw4) => {
                out.push(VDF_TYPE_F32);
                out.extend_from_slice(k);
                out.push(0);
                out.extend_from_slice(raw4);
            }
            VdfValue::Ptr(raw4) => {
                out.push(VDF_TYPE_PTR);
                out.extend_from_slice(k);
                out.push(0);
                out.extend_from_slice(raw4);
            }
            VdfValue::WideStr(ws) => {
                out.push(VDF_TYPE_WSTR);
                out.extend_from_slice(k);
                out.push(0);
                out.extend_from_slice(ws);
                out.extend_from_slice(&[0, 0]);
            }
            VdfValue::Color(raw4) => {
                out.push(VDF_TYPE_COLOR);
                out.extend_from_slice(k);
                out.push(0);
                out.extend_from_slice(raw4);
            }
            VdfValue::U64(n) => {
                out.push(VDF_TYPE_U64);
                out.extend_from_slice(k);
                out.push(0);
                out.extend_from_slice(&n.to_le_bytes());
            }
            VdfValue::I64(n) => {
                out.push(VDF_TYPE_I64);
                out.extend_from_slice(k);
                out.push(0);
                out.extend_from_slice(&n.to_le_bytes());
            }
        }
    }
    if let Some(end_b) = closing_end_tag {
        out.push(end_b);
    }
}

fn key_eq_ignore_case(k: &[u8], ascii_target: &str) -> bool {
    k.eq_ignore_ascii_case(ascii_target.as_bytes())
}

fn map_get_str(entry: &VdfMap, key: &str) -> Option<String> {
    entry.iter().find_map(|(k, v)| {
        if key_eq_ignore_case(k, key) {
            if let VdfValue::Str(b) = v {
                return Some(String::from_utf8_lossy(b).into_owned());
            }
        }
        None
    })
}

fn map_get_u32(entry: &VdfMap, key: &str) -> Option<u32> {
    entry.iter().find_map(|(k, v)| {
        if key_eq_ignore_case(k, key) {
            if let VdfValue::U32(n) = v {
                return Some(*n);
            }
        }
        None
    })
}

fn map_set_str(entry: &mut VdfMap, key: &str, val: &str) {
    for (k, v) in entry.iter_mut() {
        if key_eq_ignore_case(k, key) {
            *v = VdfValue::Str(val.as_bytes().to_vec());
            return;
        }
    }
    entry.push((key.as_bytes().to_vec(), VdfValue::Str(val.as_bytes().to_vec())));
}

fn map_set_u32(entry: &mut VdfMap, key: &str, val: u32) {
    for (k, v) in entry.iter_mut() {
        if key_eq_ignore_case(k, key) {
            *v = VdfValue::U32(val);
            return;
        }
    }
    entry.push((key.as_bytes().to_vec(), VdfValue::U32(val)));
}

fn is_sharlayan_appimage_filename(lower_leaf: &str) -> bool {
    if !lower_leaf.ends_with(".appimage") {
        return false;
    }
    let stem = &lower_leaf[..lower_leaf.len() - ".appimage".len()];
    stem == "sharlayan"
        || stem == "sharlayan-x86_64"
        || stem.starts_with("sharlayan-v")
        || stem.starts_with("sharlayan_v")
        || stem.starts_with("sharlayan-dryrun")
}

fn is_sharlayan_shortcut_entry(entry: &VdfMap) -> bool {
    if let Some(name) = map_get_str(entry, "AppName") {
        if name.trim().eq_ignore_ascii_case("sharlayan") {
            return true;
        }
    }
    if let Some(exe) = map_get_str(entry, "Exe") {
        let unquoted = exe.trim().trim_matches('"');
        let leaf = Path::new(unquoted)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if leaf == "sharlayan" || is_sharlayan_appimage_filename(&leaf) {
            return true;
        }
    }
    false
}

fn find_existing_sharlayan_entry(root: &VdfMap) -> Option<(u32, String)> {
    let shortcuts_map = root.iter().find_map(|(k, v)| {
        if key_eq_ignore_case(k, "shortcuts") {
            if let VdfValue::Map { entries, .. } = v {
                return Some(entries);
            }
        }
        None
    })?;

    for (_, v) in shortcuts_map {
        let VdfValue::Map { entries: entry, .. } = v else {
            continue;
        };
        if is_sharlayan_shortcut_entry(entry) {
            let exe = map_get_str(entry, "Exe").unwrap_or_default();
            let app_name = map_get_str(entry, "AppName").unwrap_or_else(|| "Sharlayan".into());
            let app_id = map_get_u32(entry, "appid")
                .filter(|&id| id != 0)
                .unwrap_or_else(|| compute_non_steam_appid(&exe, &app_name));
            return Some((app_id, exe));
        }
    }
    None
}

fn remove_sharlayan_from_vdf(root: &mut VdfMap) -> Vec<u32> {
    let mut removed_appids = Vec::new();
    let Some(shortcuts_idx) = root.iter().position(|(k, v)| {
        key_eq_ignore_case(k, "shortcuts") && matches!(v, VdfValue::Map { .. })
    }) else {
        return removed_appids;
    };

    let VdfValue::Map {
        ref mut entries, ..
    } = root[shortcuts_idx].1
    else {
        return removed_appids;
    };

    let mut kept = Vec::with_capacity(entries.len());
    for (k, v) in entries.drain(..) {
        let is_target = if let VdfValue::Map {
            entries: ref sub, ..
        } = v
        {
            if is_sharlayan_shortcut_entry(sub) {
                let exe = map_get_str(sub, "Exe").unwrap_or_default();
                let app_name = map_get_str(sub, "AppName").unwrap_or_else(|| "Sharlayan".into());
                let app_id = map_get_u32(sub, "appid")
                    .filter(|&id| id != 0)
                    .unwrap_or_else(|| compute_non_steam_appid(&exe, &app_name));
                removed_appids.push(app_id);
                true
            } else {
                false
            }
        } else {
            false
        };
        if !is_target {
            kept.push((k, v));
        }
    }

    if !removed_appids.is_empty() {
        let mut next_numeric = 0usize;
        for (k, _) in &mut kept {
            let is_numeric = std::str::from_utf8(k)
                .ok()
                .is_some_and(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()));
            if is_numeric {
                *k = next_numeric.to_string().into_bytes();
                next_numeric += 1;
            }
        }
    }

    *entries = kept;
    removed_appids
}

fn upsert_sharlayan_in_vdf(
    root: &mut VdfMap,
    quoted_exe: &str,
    quoted_start_dir: &str,
    icon_path: &str,
) -> (u32, bool) {
    // Locate or create top-level `"shortcuts"` map
    let shortcuts_idx = root
        .iter()
        .position(|(k, v)| {
            key_eq_ignore_case(k, "shortcuts") && matches!(v, VdfValue::Map { .. })
        })
        .unwrap_or_else(|| {
            root.push((
                b"shortcuts".to_vec(),
                VdfValue::Map {
                    entries: Vec::new(),
                    end_tag: VDF_END_MAP,
                },
            ));
            root.len() - 1
        });

    let VdfValue::Map {
        ref mut entries, ..
    } = root[shortcuts_idx].1
    else {
        unreachable!();
    };

    // 1. Update in place if an existing Sharlayan shortcut is present
    for (_, val) in entries.iter_mut() {
        let VdfValue::Map {
            entries: ref mut entry,
            ..
        } = val
        else {
            continue;
        };
        if is_sharlayan_shortcut_entry(entry) {
            let app_name = map_get_str(entry, "AppName").unwrap_or_else(|| "Sharlayan".into());
            let app_id = map_get_u32(entry, "appid")
                .filter(|&id| id != 0)
                .unwrap_or_else(|| compute_non_steam_appid(quoted_exe, &app_name));
            map_set_u32(entry, "appid", app_id);
            map_set_str(entry, "Exe", quoted_exe);
            map_set_str(entry, "StartDir", quoted_start_dir);
            map_set_str(entry, "icon", icon_path);
            return (app_id, true);
        }
    }

    // 2. Otherwise append a brand-new shortcut entry at the next numeric index `"0"`, `"1"`, ...
    let mut next_idx = 0usize;
    for (k, _) in entries.iter() {
        if let Ok(s) = std::str::from_utf8(k) {
            if let Ok(n) = s.parse::<usize>() {
                next_idx = next_idx.max(n + 1);
            }
        }
    }

    let app_name = "Sharlayan";
    let app_id = compute_non_steam_appid(quoted_exe, app_name);
    let new_entry: VdfMap = vec![
        (b"appid".to_vec(), VdfValue::U32(app_id)),
        (b"AppName".to_vec(), VdfValue::Str(app_name.as_bytes().to_vec())),
        (b"Exe".to_vec(), VdfValue::Str(quoted_exe.as_bytes().to_vec())),
        (
            b"StartDir".to_vec(),
            VdfValue::Str(quoted_start_dir.as_bytes().to_vec()),
        ),
        (b"icon".to_vec(), VdfValue::Str(icon_path.as_bytes().to_vec())),
        (b"ShortcutPath".to_vec(), VdfValue::Str(Vec::new())),
        (b"LaunchOptions".to_vec(), VdfValue::Str(Vec::new())),
        (b"IsHidden".to_vec(), VdfValue::U32(0)),
        (b"AllowDesktopConfig".to_vec(), VdfValue::U32(1)),
        (b"AllowOverlay".to_vec(), VdfValue::U32(1)),
        (b"OpenVR".to_vec(), VdfValue::U32(0)),
        (b"Devkit".to_vec(), VdfValue::U32(0)),
        (b"DevkitGameID".to_vec(), VdfValue::Str(Vec::new())),
        (b"DevkitOverrideAppID".to_vec(), VdfValue::U32(0)),
        (b"LastPlayTime".to_vec(), VdfValue::U32(0)),
        (b"FlatpakAppID".to_vec(), VdfValue::Str(Vec::new())),
        (
            b"tags".to_vec(),
            VdfValue::Map {
                entries: Vec::new(),
                end_tag: VDF_END_MAP,
            },
        ),
    ];
    entries.push((
        next_idx.to_string().into_bytes(),
        VdfValue::Map {
            entries: new_entry,
            end_tag: VDF_END_MAP,
        },
    ));
    (app_id, false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lossless_vdf_roundtrip_all_tags_trailing_0x08_and_strict_companion_isolation() {
        let base = PathBuf::from(format!(
            "/tmp/sharlayan-steam-shortcut-qa-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&base);

        let userdata_1 = base.join("Steam/userdata/108847001");
        fs::create_dir_all(userdata_1.join("config")).unwrap();

        // Pre-populate TWO existing non-Steam entries:
        // - Entry `"0"`: CJK game carrying EVERY Valve binary VDF tag (`0x01..=0x07`, `0x0A`, `0x0B`)
        // - Entry `"1"`: User-named `"Sharlayan Companion"` (`Sharlayan-Companion.AppImage`) which
        //   MUST NOT be misidentified or overwritten as Sharlayan itself!
        let existing_entry: VdfMap = vec![
            (b"appid".to_vec(), VdfValue::U32(0x9123_4567)),
            (
                b"AppName".to_vec(),
                VdfValue::Str("艾尔登法环 ModLoader".as_bytes().to_vec()),
            ),
            (
                b"Exe".to_vec(),
                VdfValue::Str(b"\"/home/deck/Games/er/launch.sh\"".to_vec()),
            ),
            (
                b"LaunchOptions".to_vec(),
                VdfValue::Str(b"MANGOHUD=1 %command%".to_vec()),
            ),
            (b"CustomFloat32".to_vec(), VdfValue::F32(1.5_f32.to_le_bytes())),
            (b"CustomPtr".to_vec(), VdfValue::Ptr([0x10, 0x20, 0x30, 0x40])),
            (
                b"CustomWideStr".to_vec(),
                VdfValue::WideStr(vec![0x46, 0x00, 0x46, 0x00, 0x31, 0x00, 0x34, 0x00]),
            ),
            (b"CustomColor".to_vec(), VdfValue::Color([0x10, 0xB9, 0x81, 0xFF])),
            (b"CustomFutureField64".to_vec(), VdfValue::U64(0xDEAD_BEEF_CAFE_1234)),
            (b"CustomSigned64".to_vec(), VdfValue::I64(-9_876_543_210)),
            (
                b"tags".to_vec(),
                VdfValue::Map {
                    entries: vec![(b"0".to_vec(), VdfValue::Str(b"Favorite".to_vec()))],
                    end_tag: VDF_ALT_END_MAP,
                },
            ),
        ];
        let companion_entry: VdfMap = vec![
            (b"appid".to_vec(), VdfValue::U32(0xA555_6666)),
            (
                b"AppName".to_vec(),
                VdfValue::Str(b"Sharlayan Companion".to_vec()),
            ),
            (
                b"Exe".to_vec(),
                VdfValue::Str(b"\"/home/deck/Apps/Sharlayan-Companion.AppImage\"".to_vec()),
            ),
        ];

        // Include Steam's canonical trailing root `0x08` (`\x08\x08` at EOF)!
        let initial_doc = BinaryVdfDoc {
            entries: vec![(
                b"shortcuts".to_vec(),
                VdfValue::Map {
                    entries: vec![
                        (
                            b"0".to_vec(),
                            VdfValue::Map {
                                entries: existing_entry.clone(),
                                end_tag: VDF_END_MAP,
                            },
                        ),
                        (
                            b"1".to_vec(),
                            VdfValue::Map {
                                entries: companion_entry.clone(),
                                end_tag: VDF_END_MAP,
                            },
                        ),
                    ],
                    end_tag: VDF_END_MAP,
                },
            )],
            root_trailing_end_markers: vec![VDF_END_MAP],
        };
        let initial_bytes = encode_binary_vdf_doc(&initial_doc);
        assert_eq!(
            &initial_bytes[initial_bytes.len() - 2..],
            &[VDF_END_MAP, VDF_END_MAP],
            "canonical Steam shortcuts.vdf ends with \\x08\\x08"
        );
        // Verify pure codec 100% byte-for-byte identity (including trailing root 0x08 and all 9 tags!)
        assert_eq!(
            encode_binary_vdf_doc(&parse_binary_vdf_doc(&initial_bytes).unwrap()),
            initial_bytes
        );

        let vdf_path = userdata_1.join("config/shortcuts.vdf");
        fs::write(&vdf_path, &initial_bytes).unwrap();

        let artwork = SteamGridArtwork {
            icon_png: b"PNG_ICON_512",
            header_png: b"PNG_HEADER_920x430",
            capsule_png: b"PNG_CAPSULE_600x900",
            hero_png: b"PNG_HERO_1920x620",
            logo_png: b"PNG_LOGO_951x140",
        };
        let exe_v1 = base.join("opt/sharlayan");
        let icon_dir = base.join("share/steam-grid");

        // 1. First install appends entry `"2"` (preserving `"0"` AND `"1"` `"Sharlayan Companion"`)!
        let out1 = install_sharlayan_steam_shortcut_to_profiles(
            std::slice::from_ref(&userdata_1),
            &exe_v1,
            &icon_dir,
            &artwork,
        )
        .unwrap();
        assert!(!out1.was_updated_in_place);
        assert_eq!(out1.profiles_updated, 1);
        assert_ne!(out1.app_id & 0x8000_0000, 0);
        assert_eq!(
            fs::read(userdata_1.join("config/shortcuts.vdf.sharlayan.bak")).unwrap(),
            initial_bytes,
            "must preserve pre-edit backup of shortcuts.vdf"
        );

        let grid_dir = userdata_1.join("config/grid");
        let id = out1.app_id;
        assert_eq!(fs::read(grid_dir.join(format!("{id}.png"))).unwrap(), b"PNG_HEADER_920x430");
        assert_eq!(fs::read(grid_dir.join(format!("{id}p.png"))).unwrap(), b"PNG_CAPSULE_600x900");
        assert_eq!(fs::read(grid_dir.join(format!("{id}_hero.png"))).unwrap(), b"PNG_HERO_1920x620");
        assert_eq!(fs::read(grid_dir.join(format!("{id}_logo.png"))).unwrap(), b"PNG_LOGO_951x140");
        assert_eq!(fs::read(grid_dir.join(format!("{id}_icon.png"))).unwrap(), b"PNG_ICON_512");

        // 2. Second install (user moved to `Sharlayan-v0.2.0-x86_64.AppImage`) updates entry `"2"`
        //    in place without duplicating AND leaves `"0"` & `"1"` (`Sharlayan Companion`) untouched!
        let exe_v2 = base.join("Applications/Sharlayan-v0.2.0-x86_64.AppImage");
        let out2 = install_sharlayan_steam_shortcut_to_profiles(
            std::slice::from_ref(&userdata_1),
            &exe_v2,
            &icon_dir,
            &artwork,
        )
        .unwrap();
        assert!(out2.was_updated_in_place);
        assert_eq!(out2.app_id, out1.app_id, "must preserve existing appid across path updates");

        let raw_after = fs::read(&vdf_path).unwrap();
        assert_eq!(
            &raw_after[raw_after.len() - 2..],
            &[VDF_END_MAP, VDF_END_MAP],
            "trailing root 0x08 marker must be preserved after upsert"
        );
        let doc_after = parse_binary_vdf_doc(&raw_after).unwrap();
        assert_eq!(doc_after.root_trailing_end_markers, vec![VDF_END_MAP]);

        let VdfValue::Map { ref entries, .. } = doc_after.entries[0].1 else {
            panic!("expected shortcuts map");
        };
        assert_eq!(entries.len(), 3, "must have 2 original entries + 1 Sharlayan entry");
        assert_eq!(
            entries[0].1,
            VdfValue::Map {
                entries: existing_entry,
                end_tag: VDF_END_MAP,
            },
            "existing non-Steam game entry with all VDF tag types must remain 100% byte-identical"
        );
        assert_eq!(
            entries[1].1,
            VdfValue::Map {
                entries: companion_entry,
                end_tag: VDF_END_MAP,
            },
            "Sharlayan Companion shortcut must never be clobbered"
        );
        let VdfValue::Map {
            entries: ref sh_entry,
            ..
        } = entries[2].1
        else {
            panic!("expected sharlayan entry map");
        };
        assert_eq!(
            map_get_str(sh_entry, "Exe").unwrap(),
            format!("\"{}\"", exe_v2.display())
        );

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn rejects_excessively_nested_binary_vdf_without_stack_overflow() {
        let mut deeply_nested = Vec::with_capacity(256);
        for _ in 0..80 {
            deeply_nested.push(VDF_TYPE_MAP);
            deeply_nested.extend_from_slice(b"m\0");
        }
        deeply_nested.extend(std::iter::repeat_n(VDF_END_MAP, 81));
        let err = parse_binary_vdf_doc(&deeply_nested).unwrap_err();
        assert!(
            err.contains("maximum nesting depth"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn remove_sharlayan_shortcut_preserves_other_entries_and_cleans_grid_artwork() {
        let base = env::temp_dir().join(format!(
            "sharlayan-vdf-remove-test-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&base);
        let prof = base.join("userdata/123456");
        let cfg_dir = prof.join("config");
        let icon_dir = base.join("icon-dir");
        fs::create_dir_all(&cfg_dir).unwrap();

        let other_entry: VdfMap = vec![
            (b"appid".to_vec(), VdfValue::U32(0x8000_1234)),
            (b"AppName".to_vec(), VdfValue::Str(b"OtherGame".to_vec())),
            (b"Exe".to_vec(), VdfValue::Str(b"\"/games/other\"".to_vec())),
        ];
        let initial_doc = BinaryVdfDoc {
            entries: vec![(
                b"shortcuts".to_vec(),
                VdfValue::Map {
                    entries: vec![(
                        b"0".to_vec(),
                        VdfValue::Map {
                            entries: other_entry.clone(),
                            end_tag: VDF_END_MAP,
                        },
                    )],
                    end_tag: VDF_END_MAP,
                },
            )],
            root_trailing_end_markers: vec![VDF_END_MAP],
        };
        fs::write(cfg_dir.join("shortcuts.vdf"), encode_binary_vdf_doc(&initial_doc)).unwrap();

        let art = SteamGridArtwork {
            icon_png: b"ICON",
            header_png: b"HDR",
            capsule_png: b"CAP",
            hero_png: b"HERO",
            logo_png: b"LOGO",
        };
        let exe = base.join("sharlayan");
        let installed = install_sharlayan_steam_shortcut_to_profiles(
            std::slice::from_ref(&prof),
            &exe,
            &icon_dir,
            &art,
        )
        .unwrap();
        assert_eq!(installed.profiles_updated, 1);
        assert!(cfg_dir
            .join(format!("grid/{}_hero.png", installed.app_id))
            .is_file());
        assert!(icon_dir.join("sharlayan_icon.png").is_file());

        let removed =
            remove_sharlayan_steam_shortcut_from_profiles(std::slice::from_ref(&prof), &icon_dir)
                .unwrap();
        assert_eq!(removed.profiles_updated, 1);
        assert_eq!(removed.removed_entries, 1);
        assert_eq!(removed.removed_grid_files, 5);
        assert!(!cfg_dir
            .join(format!("grid/{}_hero.png", installed.app_id))
            .exists());
        assert!(!icon_dir.join("sharlayan_icon.png").exists());

        let after_bytes = fs::read(cfg_dir.join("shortcuts.vdf")).unwrap();
        let after_doc = parse_binary_vdf_doc(&after_bytes).unwrap();
        let VdfValue::Map { ref entries, .. } = after_doc.entries[0].1 else {
            panic!("expected shortcuts map");
        };
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].0, b"0");
        assert_eq!(
            entries[0].1,
            VdfValue::Map {
                entries: other_entry,
                end_tag: VDF_END_MAP,
            }
        );

        let _ = fs::remove_dir_all(&base);
    }
}
