//! Mainland China `NewVersionCenter` incremental updater & dual-mode integrity verifier.
//!
//! End-to-end capabilities:
//! 1. Reconciles local `game/LocalVersion3.xml` & `game/ffxivgame.ver` with `v2v3Check.json`.
//! 2. Fetches `ver2.dat` and plans shortest-path `PatchEdge` hops via BFS.
//! 3. Signs CDN requests via `CdnAuthSigner`, downloads `*_FileList.dat` and `.zip` archives into
//!    `policy.staging_dir` (`$XDG_CACHE_HOME/sharlayan/staging` on MicroSD to prevent flash contention) with
//!    HTTP `Range` resume and MD5 validation.
//! 4. Applies `patch_delta_direct.dat` using the zero-reread "1-Read-3-Compute" `xdelta3` pipeline,
//!    supporting idempotent crash recovery and committing `ffxivgame.ver` & `LocalVersion3.xml` LAST.
//! 5. Parses `client_all_files_list.dat` for `< 2s` Fast Verify, Deep Verify, and targeted single-file repair.

use std::cmp::Ordering as CmpOrdering;
use std::collections::HashMap;
use std::env;
use std::ffi::OsString;
use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use serde::Deserialize;
use sharlayan_core::config::AssetMergePreference;
use sharlayan_core::md5::Md5Hasher;
use sharlayan_core::patch::{
    apply_xdelta3_auto_with_fallback, apply_xdelta3_file_1read3compute_relay_with_hook,
    apply_xdelta3_file_1read3compute_with_hook, create_exclusive_patch_temp_file,
    recover_all_pending_inplace_journals, sync_parent_dir, write_verified_new_file_with_hook,
    AutoMergeOutcome, DEFAULT_INPLACE_MEMORY_CAP_BYTES, InPlaceMemoryBudget, InPlaceMergeLimits,
    RELAY_MERGED_SUFFIX,
};
use sharlayan_core::region::RegionProvider;
use sharlayan_core::storage::{
    format_free_space_gb, statvfs_free_and_fsid, statvfs_free_bytes, IoSchedulePolicy, StorageKind,
};
use sharlayan_core::verify::{
    compute_file_md5_upper, current_unix_timestamp_secs, normalize_rel_path, verify_manifest_files,
    verify_recent_unverified_manifest_files, ManifestFileEntry, VerifyIndex, VerifyMode,
    VerifyReport,
};

use crate::cdn_auth::CdnAuthSigner;
use crate::zip_archive::PatchZipArchive;
use crate::{
    parse_local_version_xml, plan_shortest_patch_chain, CnSdoProvider, PatchEdge,
    CN_ALL_FILES_LIST_URL, CN_GAME_APP_ID, CN_GAME_ZONE_CODE, CN_VER2_DAT_URL,
};

pub const CN_VER2_DAT_BACKUP_URL: &str =
    "https://v3launchertraffic1.jijiagames.com/v3launcher/build/ver2data/100001900/8847/-1/ver2.dat";
pub const CN_ALL_FILES_LIST_BACKUP_URL: &str =
    "https://v3launchertraffic1.jijiagames.com/v3launcher/build/100001900/8847/client-all-files-list/client_all_files_list.dat";
pub const CN_PRE_ALL_FILES_LIST_URL: &str =
    "https://ff.autopatch.sdo.com/v3launcher/build/791000814/8821/client-all-files-list/client_all_files_list.dat";
pub const CN_PRE_ALL_FILES_LIST_BACKUP_URL: &str =
    "https://fftraffic1.jijiagames.com/v3launcher/build/791000814/8821/client-all-files-list/client_all_files_list.dat";
pub const CN_LOCAL_VERSION3_TEMPLATE_URL: &str =
    "https://v3launcher.jijiagames.com/v3launcher/build/100001900/8847/client-all-files-list/LocalVersion3.xml";
pub const CN_LOCAL_VERSION3_TEMPLATE_BACKUP_URL: &str =
    "https://v3launchertraffic1.jijiagames.com/v3launcher/build/100001900/8847/client-all-files-list/LocalVersion3.xml";
pub const CN_V2V3_MAPPING_URL: &str =
    "https://ff.autopatch.sdo.com/v3launcher/mapping/v2v3Check.json";
pub const CN_V2V3_MAPPING_BACKUP_URL: &str =
    "https://fftraffic1.jijiagames.com/v3launcher/mapping/v2v3Check.json";

/// Shared lock-free control handle for cooperative pause/resume and live download throttling.
#[derive(Debug, Clone, Default)]
pub struct DownloadControl {
    pub paused: Arc<AtomicBool>,
    /// Speed limit in KiB/s (`0` = unlimited).
    pub speed_limit_kbps: Arc<AtomicU64>,
}

impl DownloadControl {
    pub fn new(speed_limit_kbps: u64) -> Self {
        Self {
            paused: Arc::new(AtomicBool::new(false)),
            speed_limit_kbps: Arc::new(AtomicU64::new(speed_limit_kbps)),
        }
    }

    pub fn unlimited() -> Self {
        Self::new(0)
    }

    pub fn set_paused(&self, paused: bool) {
        self.paused.store(paused, Ordering::Relaxed);
    }

    pub fn is_paused(&self) -> bool {
        self.paused.load(Ordering::Relaxed)
    }

    pub fn set_speed_limit_kbps(&self, kbps: u64) {
        self.speed_limit_kbps.store(kbps, Ordering::Relaxed);
    }

    pub fn speed_limit_kbps(&self) -> u64 {
        self.speed_limit_kbps.load(Ordering::Relaxed)
    }
}

/// Smooth token-bucket rate limiter that responds instantaneously to live `DownloadControl` updates.
struct TokenBucketLimiter {
    tokens: f64,
    last_refill: Instant,
}

impl TokenBucketLimiter {
    fn new() -> Self {
        Self {
            tokens: 0.0,
            last_refill: Instant::now(),
        }
    }

    /// Consumes `bytes` from the bucket, sleeping smoothly if the configured KiB/s cap is exceeded.
    fn consume(&mut self, bytes: u64, control: &DownloadControl) {
        let kbps = control.speed_limit_kbps();
        if kbps == 0 {
            self.tokens = 0.0;
            self.last_refill = Instant::now();
            return;
        }
        let rate_bps = (kbps as f64) * 1024.0;
        let now = Instant::now();
        let elapsed = now.duration_since(self.last_refill).as_secs_f64();
        self.last_refill = now;

        let burst_cap = (rate_bps * 0.5).max(64.0 * 1024.0);
        self.tokens = (self.tokens + elapsed * rate_bps).min(burst_cap) - (bytes as f64);

        while self.tokens < 0.0 {
            let live_kbps = control.speed_limit_kbps();
            if live_kbps == 0 {
                self.tokens = 0.0;
                self.last_refill = Instant::now();
                return;
            }
            let live_rate = (live_kbps as f64) * 1024.0;
            let wait_secs = (-self.tokens / live_rate).clamp(0.005, 0.25);
            thread::sleep(Duration::from_secs_f64(wait_secs));
            let after = Instant::now();
            let dt = after.duration_since(self.last_refill).as_secs_f64();
            self.last_refill = after;
            self.tokens += dt * live_rate;
        }
    }
}

/// Cooperatively sleeps while `control.is_paused()` is true, returning total paused time.
fn wait_while_paused(control: &DownloadControl) -> Duration {
    if !control.is_paused() {
        return Duration::ZERO;
    }
    let started = Instant::now();
    while control.is_paused() {
        thread::sleep(Duration::from_millis(60));
    }
    started.elapsed()
}

#[derive(Debug, Clone)]
pub struct RemoteVer2Manifest {
    pub base_url: String,
    pub backup_base_url: String,
    pub min_version: String,
    pub must_version: String,
    pub edges: Vec<PatchEdge>,
}

#[derive(Debug, Clone)]
pub struct PatchUpdatePlan {
    pub local_v3_version: String,
    pub local_display_version: String,
    pub target_v3_version: String,
    pub base_url: String,
    pub backup_base_url: String,
    pub steps: Vec<PatchEdge>,
}

impl PatchUpdatePlan {
    pub fn is_up_to_date(&self) -> bool {
        self.steps.is_empty()
    }
}

#[derive(Debug, Clone)]
pub struct RemoteAllFilesManifest {
    pub apppc_base_url: String,
    pub app_id: String,
    pub v3_version: String,
    pub files: Vec<ManifestFileEntry>,
}

#[derive(Debug, Clone, Default)]
pub struct PatchDeltaDirectManifest {
    /// `target_rel_path -> zip_entry_path`
    pub new_files: Vec<(String, String)>,
    pub new_md5: HashMap<String, String>,
    /// `target_rel_path -> zip_delta_entry_path`
    pub delta_files: Vec<(String, String)>,
    pub delta_md5: HashMap<String, String>,
    pub origin_md5: HashMap<String, String>,
    pub result_md5: HashMap<String, String>,
    pub empty_files: Vec<String>,
    pub delete_files: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct PackageApplySummary {
    pub from_ver: String,
    pub to_ver: String,
    pub version_view: String,
    pub delta_applied: usize,
    pub inplace_applied: usize,
    pub inplace_cow_fallbacks: usize,
    pub idempotent_skipped: usize,
    pub new_written: usize,
    pub deleted: usize,
    pub fallback_seeks_total: usize,
}

/// Structured stage & byte-level telemetry emitted by [`execute_cn_update_plan_with_stats`].
#[derive(Debug, Clone, PartialEq)]
pub enum PatchStageProgress {
    /// Fetching CDN signers / `FileList.dat` metadata before byte streaming starts.
    Preparing { detail: String },
    /// Streaming patch or repair payloads from CDN with live byte totals and transfer rate.
    Downloading {
        downloaded_bytes: u64,
        total_bytes: u64,
        bytes_per_sec: f64,
    },
    /// Merging `xdelta3` archives onto disk ("1-Read-3-Compute") with live byte/file progress & ETA.
    Applying {
        processed_bytes: u64,
        total_bytes: u64,
        files_done: usize,
        files_total: usize,
        bytes_per_sec: f64,
    },
}

/// Formats `Applying` (asset merge) progress into Figma's `Bottombar` status string
/// (e.g. `"合并中 3.2 GB / 8.5 GB - 42s"` or `"合并中 210 MB / 540 MB - 6s"`).
pub fn format_patch_apply_status(
    processed_bytes: u64,
    total_bytes: u64,
    files_done: usize,
    files_total: usize,
    bytes_per_sec: f64,
) -> String {
    if total_bytes > 0 {
        format!(
            "合并中 {}",
            format_patch_download_status(processed_bytes, total_bytes, bytes_per_sec)
        )
    } else if files_total > 0 {
        format!("合并中 {} / {}", files_done.min(files_total), files_total)
    } else {
        "合并中...".to_string()
    }
}

/// Formats byte progress and transfer speed into Figma's `Bottombar` status string
/// (e.g. `"92 GB / 140 GB - 1h 05m 29s"` or `"185 MB / 420 MB - 12s"`).
pub fn format_patch_download_status(
    downloaded_bytes: u64,
    total_bytes: u64,
    bytes_per_sec: f64,
) -> String {
    const MIB: f64 = (1024 * 1024) as f64;
    const GIB: f64 = (1024 * 1024 * 1024) as f64;

    let clamped_dl = if total_bytes > 0 {
        downloaded_bytes.min(total_bytes)
    } else {
        downloaded_bytes
    };

    let size_part = if total_bytes >= 1024 * 1024 * 1024 {
        let dl_gb = clamped_dl as f64 / GIB;
        let tot_gb = total_bytes as f64 / GIB;
        if total_bytes >= 10 * 1024 * 1024 * 1024
            || ((tot_gb - tot_gb.round()).abs() < 0.05 && (dl_gb - dl_gb.round()).abs() < 0.05)
        {
            format!("{:.0} GB / {:.0} GB", dl_gb, tot_gb)
        } else {
            format!("{:.1} GB / {:.1} GB", dl_gb, tot_gb)
        }
    } else if total_bytes > 0 {
        format!(
            "{:.0} MB / {:.0} MB",
            clamped_dl as f64 / MIB,
            total_bytes as f64 / MIB
        )
    } else {
        format!("{:.1} MB", clamped_dl as f64 / MIB)
    };

    if total_bytes > clamped_dl && bytes_per_sec > 1024.0 {
        let rem_secs = (((total_bytes - clamped_dl) as f64) / bytes_per_sec).ceil() as u64;
        let h = rem_secs / 3600;
        let m = (rem_secs % 3600) / 60;
        let s = rem_secs % 60;
        let eta = if h > 0 {
            format!("{h}h {m:02}m {s:02}s")
        } else if m > 0 {
            format!("{m}m {s:02}s")
        } else {
            format!("{s}s")
        };
        format!("{size_part} - {eta}")
    } else {
        size_part
    }
}

#[derive(Deserialize)]
struct RawVer2Root {
    #[serde(rename = "baseUrl", default)]
    base_url: String,
    #[serde(rename = "backupBaseUrl", default)]
    backup_base_url: String,
    #[serde(default)]
    areas: Vec<RawVer2Area>,
    #[serde(default)]
    packages: Vec<RawVer2Package>,
}

#[derive(Deserialize)]
struct RawVer2Area {
    #[serde(default)]
    min: String,
    #[serde(default)]
    must: String,
    // `max` / `back` are tolerated by serde but intentionally not parsed: neither drives an
    // update decision (`must` is authoritative and background pre-download is not implemented).
}

#[derive(Deserialize)]
struct RawVer2Package {
    #[serde(default)]
    name: String,
    #[serde(default)]
    from: String,
    #[serde(default)]
    to: String,
    #[serde(rename = "versionView", default)]
    version_view: String,
    #[serde(rename = "fileListUrl", default)]
    file_list_url: String,
    #[serde(default)]
    md5: String,
}

#[derive(Deserialize)]
struct RawFileListDat {
    #[serde(rename = "baseUrl", default)]
    base_url: String,
    #[serde(rename = "backupBaseUrl", default)]
    backup_base_url: String,
    #[serde(rename = "fileList", default)]
    file_list: Vec<RawFileListItem>,
}

#[derive(Deserialize)]
struct RawFileListItem {
    #[serde(default)]
    url: String,
    #[serde(default)]
    md5: String,
    #[serde(default)]
    size: serde_json::Value,
}

#[derive(Deserialize)]
struct RawV2V3Entry {
    #[serde(default)]
    v: String,
    #[serde(default)]
    view: String,
}

/// Resolves the top-level FF14 client root directory (containing `game/ffxiv_dx11.exe`),
/// gracefully handling callers who pass either `.../FF14` or `.../FF14/game` (including symlinks).
pub fn resolve_client_root(input_dir: &Path) -> PathBuf {
    // Note: Shengqu V3 ALSO places a launcher-shell `LocalVersion3.xml` (`zone791000814_8821_v3`)
    // directly inside the top-level client root (`.../FF14/LocalVersion3.xml`) alongside `game/`
    // and `sdo/`. Check top-level markers first so `.../FF14` is never stripped to `.../drive_c`!
    if input_dir.join("game").is_dir()
        || input_dir.join("sdo").is_dir()
        || input_dir.join("FFXIVBootV3.exe").is_file()
    {
        return input_dir.to_path_buf();
    }

    let is_game_subdir = input_dir.join("ffxiv_dx11.exe").is_file()
        || input_dir.join("ffxivgame.ver").is_file()
        || (input_dir
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.eq_ignore_ascii_case("game"))
            && input_dir.join("LocalVersion3.xml").is_file());

    if is_game_subdir {
        if let Some(parent) = input_dir.parent() {
            if parent.join("game").is_dir() || parent.join("sdo").is_dir() {
                return parent.to_path_buf();
            }
            if let Ok(canon) = fs::canonicalize(input_dir) {
                if let Some(canon_parent) = canon.parent() {
                    return canon_parent.to_path_buf();
                }
            }
            return parent.to_path_buf();
        }
    }
    input_dir.to_path_buf()
}

/// Returns `true` if `candidate` points to an existing Mainland China FF14 client installation.
/// Returns `true` only when `candidate` contains a completed CN client version marker
/// (`game/LocalVersion3.xml` or `game/ffxivgame.ver`).
///
/// Checking `game/ffxiv_dx11.exe` alone causes an interrupted fresh installation (which downloads
/// `ffxiv_dx11.exe` early before writing `LocalVersion3.xml`/`ffxivgame.ver` at completion) to be
/// misclassified as an installed client, routing subsequent retries into the incremental updater
/// instead of resuming `install_cn_client_from_scratch`.
pub fn is_valid_cn_client_root(candidate: &Path) -> bool {
    let root = resolve_client_root(candidate);
    let game = root.join("game");
    game.join("LocalVersion3.xml").is_file() || game.join("ffxivgame.ver").is_file()
}

/// Expands a Proton `compat_data` (or `pfx`) directory into standard CN client root locations:
/// `<drive_c>/FF14`, `<drive_c>/Program Files/上海数龙科技有限公司/最终幻想XIV`, and `(x86)`.
pub fn expand_compat_data_client_candidates(compat_data: &Path) -> Vec<PathBuf> {
    let drive_c = if compat_data.ends_with("drive_c") {
        compat_data.to_path_buf()
    } else if compat_data.ends_with("pfx") {
        compat_data.join("drive_c")
    } else {
        compat_data.join("pfx/drive_c")
    };
    vec![
        resolve_client_root(compat_data),
        drive_c.join("FF14"),
        drive_c.join("Program Files/上海数龙科技有限公司/最终幻想XIV"),
        drive_c.join("Program Files (x86)/上海数龙科技有限公司/最终幻想XIV"),
    ]
}

/// Discovers the active CN client root while protecting persisted `config.json` paths from being
/// clobbered by empty Non-Steam shortcut `STEAM_COMPAT_DATA_PATH` directories under Steam Gaming Mode.
pub fn discover_cn_client_root(
    explicit_game_dir: Option<&Path>,
    explicit_compat_data: Option<&Path>,
    cfg_game_root: Option<&Path>,
    cfg_compat_data: Option<&Path>,
    env_steam_compat: Option<&Path>,
) -> Option<PathBuf> {
    if let Some(gd) = explicit_game_dir {
        return Some(resolve_client_root(gd));
    }
    if let Some(cd) = explicit_compat_data {
        let cands = expand_compat_data_client_candidates(cd);
        if let Some(found) = cands.into_iter().find(|p| is_valid_cn_client_root(p)) {
            return Some(resolve_client_root(&found));
        }
        return Some(resolve_client_root(&cd.join("pfx/drive_c/FF14")));
    }

    let mut probe_list: Vec<PathBuf> = Vec::new();
    if let Some(saved_gd) = cfg_game_root {
        probe_list.push(resolve_client_root(saved_gd));
    }
    if let Some(saved_cd) = cfg_compat_data {
        probe_list.extend(expand_compat_data_client_candidates(saved_cd));
    }
    if let Some(env_cd) = env_steam_compat {
        probe_list.extend(expand_compat_data_client_candidates(env_cd));
    }
    if let Some(home) = env::var_os("HOME").map(PathBuf::from) {
        probe_list.push(resolve_client_root(&home.join(".sharlayan/game_bin")));
        probe_list.extend(expand_compat_data_client_candidates(
            &home.join(".sharlayan/prefix"),
        ));
        probe_list.extend(expand_compat_data_client_candidates(
            &home.join(".local/share/ff14-cn"),
        ));
    }

    if let Some(valid) = probe_list.into_iter().find(|p| is_valid_cn_client_root(p)) {
        return Some(resolve_client_root(&valid));
    }

    // Fallback when no client files exist yet (e.g. pre-install): honor saved config, NEVER empty Steam shortcut env
    cfg_game_root
        .map(resolve_client_root)
        .or_else(|| cfg_compat_data.map(|cd| resolve_client_root(&cd.join("pfx/drive_c/FF14"))))
}

/// Reads `(binary_display_version, window_version_label)` synchronously (`< 0.1ms`), falling back
/// cleanly to `game/ffxivgame.ver` when `game/LocalVersion3.xml` is absent.
pub fn read_local_binary_version_summary(client_root: &Path) -> Option<(String, String)> {
    let root = resolve_client_root(client_root);
    let game_dir = root.join("game");
    let provider = CnSdoProvider;
    if let Ok(ver) = provider.read_local_version(&game_dir) {
        if !ver.display_version.trim().is_empty() {
            let full = format!("{} ({})", ver.display_version, ver.internal_version);
            return Some((ver.display_version, full));
        }
    }
    let eng = fs::read_to_string(game_dir.join("ffxivgame.ver"))
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())?;
    Some((eng.clone(), eng))
}

pub fn default_verify_index_path(client_root: &Path) -> PathBuf {
    let key_hash = Md5Hasher::digest_lower_hex(client_root.to_string_lossy().as_bytes());
    let short = &key_hash[..12];
    if let Some(xdg) = env::var_os("XDG_CACHE_HOME") {
        return PathBuf::from(xdg).join(format!("sharlayan/verify-cn-{short}.json"));
    }
    if let Some(home) = env::var_os("HOME") {
        return PathBuf::from(home).join(format!(".cache/sharlayan/verify-cn-{short}.json"));
    }
    PathBuf::from(format!("/tmp/sharlayan-verify-cn-{short}.json"))
}

pub fn build_patch_http_agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(15))
        .timeout_read(Duration::from_secs(60))
        .user_agent("NewVersionCenter/3.0 Sharlayan/0.1")
        .build()
}

/// Parses `ver2.dat` JSON into `RemoteVer2Manifest`.
pub fn parse_ver2_dat(json_text: &str) -> Result<RemoteVer2Manifest, String> {
    let raw: RawVer2Root =
        serde_json::from_str(json_text).map_err(|e| format!("invalid ver2.dat JSON: {e}"))?;
    let area = raw
        .areas
        .first()
        .ok_or_else(|| "ver2.dat contains empty areas[]".to_string())?;
    let edges = raw
        .packages
        .into_iter()
        .map(|p| PatchEdge {
            name: p.name,
            from: p.from,
            to: p.to,
            version_view: p.version_view,
            file_list_url: p.file_list_url,
            md5: p.md5,
        })
        .collect();

    Ok(RemoteVer2Manifest {
        base_url: raw.base_url.trim_end_matches('/').to_string(),
        backup_base_url: raw.backup_base_url.trim_end_matches('/').to_string(),
        min_version: area.min.clone(),
        must_version: area.must.clone(),
        edges,
    })
}

/// Parses `client_all_files_list.dat` text into `RemoteAllFilesManifest`.
pub fn parse_all_files_list(text: &str) -> Result<RemoteAllFilesManifest, String> {
    let mut lines = text.lines().map(str::trim).filter(|l| !l.is_empty());
    let header = lines
        .next()
        .ok_or_else(|| "client_all_files_list.dat is empty".to_string())?;
    let mut hdr_parts = header.split('|');
    let apppc_base_url = hdr_parts
        .next()
        .ok_or("missing apppc base url")?
        .trim_end_matches('/')
        .to_string();
    let app_id = hdr_parts.next().unwrap_or(CN_GAME_APP_ID).to_string();
    let v3_version = hdr_parts.next().unwrap_or("").to_string();

    let mut files = Vec::new();
    for (idx, line) in lines.enumerate() {
        let mut parts = line.split('|');
        let (Some(rel_raw), Some(sz_str), Some(md5_str)) =
            (parts.next(), parts.next(), parts.next())
        else {
            return Err(format!("malformed line {} in client_all_files_list.dat", idx + 2));
        };
        validate_safe_rel_path(rel_raw)?;
        let size = sz_str
            .trim()
            .parse::<u64>()
            .map_err(|_| format!("invalid size `{sz_str}` on `{rel_raw}`"))?;
        files.push(ManifestFileEntry {
            rel_path: normalize_rel_path(rel_raw),
            size,
            md5_upper: md5_str.trim().to_ascii_uppercase(),
        });
    }

    Ok(RemoteAllFilesManifest {
        apppc_base_url,
        app_id,
        v3_version,
        files,
    })
}

/// Parses `patch_delta_direct.dat` XML inside a Shengqu V3 `.zip` patch archive.
pub fn parse_patch_delta_direct_xml(xml: &str) -> Result<PatchDeltaDirectManifest, String> {
    let mut out = PatchDeltaDirectManifest::default();

    for (k, v) in extract_subitems(xml, "NewPathInfo", "NewPathSubItem") {
        validate_safe_rel_path(&k)?;
        out.new_files.push((normalize_rel_path(&k), v));
    }
    for (k, v) in extract_subitems(xml, "NewMD5Info", "NewMD5SubItem") {
        out.new_md5
            .insert(normalize_rel_path(&k), v.trim().to_ascii_uppercase());
    }
    for (k, v) in extract_subitems(xml, "DeltaPathInfo", "DeltaPathSubItem") {
        validate_safe_rel_path(&k)?;
        out.delta_files.push((normalize_rel_path(&k), v));
    }
    for (k, v) in extract_subitems(xml, "DeltaMD5Info", "DeltaMD5SubItem") {
        out.delta_md5
            .insert(normalize_rel_path(&k), v.trim().to_ascii_uppercase());
    }
    for (k, v) in extract_subitems(xml, "OriginMD5Info", "OriginMD5SubItem") {
        out.origin_md5
            .insert(normalize_rel_path(&k), v.trim().to_ascii_uppercase());
    }
    for (k, v) in extract_subitems(xml, "ResultMD5Info", "ResultMD5SubItem") {
        out.result_md5
            .insert(normalize_rel_path(&k), v.trim().to_ascii_uppercase());
    }
    for (k, _) in extract_subitems(xml, "EmptyPathInfo", "EmptyPathSubItem") {
        validate_safe_rel_path(&k)?;
        out.empty_files.push(normalize_rel_path(&k));
    }
    for (k, _) in extract_subitems(xml, "DelPathInfo", "DelPathSubItem") {
        validate_safe_rel_path(&k)?;
        out.delete_files.push(normalize_rel_path(&k));
    }

    Ok(out)
}

fn validate_safe_rel_path(raw: &str) -> Result<(), String> {
    let norm = raw.replace('\\', "/");
    if norm.starts_with('/') || norm.contains(':') {
        return Err(format!("rejected non-relative path in patch manifest: {raw}"));
    }
    for comp in Path::new(&norm).components() {
        if !matches!(comp, Component::Normal(_)) {
            return Err(format!("rejected path traversal in patch manifest: {raw}"));
        }
    }
    Ok(())
}

fn extract_subitems(xml: &str, section_tag: &str, item_tag: &str) -> Vec<(String, String)> {
    let open = format!("<{section_tag}>");
    let close = format!("</{section_tag}>");
    let Some(s) = xml.find(&open).map(|i| i + open.len()) else {
        return Vec::new();
    };
    let Some(e) = xml[s..].find(&close).map(|i| s + i) else {
        return Vec::new();
    };
    let body = &xml[s..e];
    let pat = format!("<{item_tag}");
    let mut rest = body;
    let mut items = Vec::new();
    while let Some(idx) = rest.find(&pat) {
        let after = &rest[idx + pat.len()..];
        let Some(gt) = after.find('>') else {
            break;
        };
        let attrs = &after[..gt];
        if let (Some(k), Some(v)) = (extract_xml_attr(attrs, "Key"), extract_xml_attr(attrs, "Value")) {
            items.push((k, v));
        }
        rest = &after[gt + 1..];
    }
    items
}

fn extract_xml_attr(attrs: &str, name: &str) -> Option<String> {
    let needle = format!("{name}=\"");
    let s = attrs.find(&needle)? + needle.len();
    let e = attrs[s..].find('"')? + s;
    Some(attrs[s..e].to_string())
}

/// Write-ahead step commit journal (`game/.sharlayan-step-tx.json`) ensuring `ffxivgame.ver` +
/// `LocalVersion3.xml` behave as an atomic, crash-recoverable version transaction.
const PENDING_STEP_COMMIT_JOURNAL_REL: &str = "game/.sharlayan-step-tx.json";

#[derive(Debug, Clone, serde::Serialize, Deserialize, PartialEq, Eq)]
struct PendingStepCommitJournal {
    from_v3: String,
    from_view: String,
    to_v3: String,
    to_view: String,
}

fn write_pending_step_commit_journal(
    client_root: &Path,
    from_view: &str,
    edge: &PatchEdge,
) -> Result<PathBuf, String> {
    let journal_path = client_root.join(PENDING_STEP_COMMIT_JOURNAL_REL);
    if let Some(parent) = journal_path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("failed creating {}: {e}", parent.display()))?;
    }
    let tx = PendingStepCommitJournal {
        from_v3: edge.from.clone(),
        from_view: from_view.to_string(),
        to_v3: edge.to.clone(),
        to_view: edge.version_view.clone(),
    };
    let bytes = serde_json::to_vec(&tx)
        .map_err(|e| format!("failed serializing step commit journal: {e}"))?;
    let (mut f, tmp) = create_exclusive_patch_temp_file(&journal_path)
        .map_err(|e| format!("failed creating temp step commit journal: {e}"))?;
    let commit_res = (|| -> Result<(), String> {
        f.write_all(&bytes)
            .map_err(|e| format!("failed writing temp step commit journal: {e}"))?;
        f.sync_all()
            .map_err(|e| format!("failed syncing temp step commit journal: {e}"))?;
        drop(f);
        fs::rename(&tmp, &journal_path)
            .map_err(|e| format!("failed committing step commit journal: {e}"))?;
        sync_parent_dir(&journal_path);
        Ok(())
    })();
    if commit_res.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    commit_res?;
    Ok(journal_path)
}

fn read_pending_step_commit_journal(client_root: &Path) -> Option<PendingStepCommitJournal> {
    let raw = fs::read(client_root.join(PENDING_STEP_COMMIT_JOURNAL_REL)).ok()?;
    serde_json::from_slice::<PendingStepCommitJournal>(&raw).ok()
}

fn clear_pending_step_commit_journal(client_root: &Path) -> Result<(), String> {
    let journal_path = client_root.join(PENDING_STEP_COMMIT_JOURNAL_REL);
    match fs::remove_file(&journal_path) {
        Ok(()) => {
            sync_parent_dir(&journal_path);
            Ok(())
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!(
            "failed clearing step commit journal {}: {e}",
            journal_path.display()
        )),
    }
}

/// Conservatively reconciles `LocalVersion3.xml`, `ffxivgame.ver` (`v2v3Check.json`), and any
/// uncommitted `PendingStepCommitJournal`:
/// - Never lets a newer `ffxivgame.ver` promote `LocalVersion3.xml` forward (preventing a partial
///   step commit where `LocalVersion3.xml` write failed from skipping hops on retry).
/// - Rolls back to the older floor when `ffxivgame.ver` is behind `LocalVersion3.xml` or when an
///   interrupted `.sharlayan-step-tx.json` transaction is present.
fn reconcile_conservative_local_v3(
    xml_v3: Option<(String, String)>,
    engine_ver: Option<&str>,
    v2v3_mapping: Option<&HashMap<String, RawV2V3Entry>>,
    pending_tx: Option<&PendingStepCommitJournal>,
) -> Option<(String, String)> {
    let mapped_engine = engine_ver.and_then(|eng| {
        let m = v2v3_mapping?.get(eng)?;
        (!m.v.trim().is_empty()).then(|| (m.v.trim().to_string(), m.view.trim().to_string()))
    });

    let mut resolved = match (xml_v3, mapped_engine) {
        (Some((xv, xview)), Some((ev, eview))) => {
            // Only downgrade to `ev` if `ffxivgame.ver` is strictly OLDER than `LocalVersion3.xml`;
            // NEVER upgrade `xv` to a newer `ev` before `LocalVersion3.xml` has committed!
            if compare_dotted_v3_versions(&ev, &xv) == Some(CmpOrdering::Less) {
                Some((ev, eview))
            } else {
                Some((xv, xview))
            }
        }
        (Some(xml_pair), None) => Some(xml_pair),
        (None, Some(eng_pair)) => Some(eng_pair),
        (None, None) => None,
    };

    if let Some(tx) = pending_tx.filter(|t| !t.from_v3.trim().is_empty()) {
        let should_rollback = match resolved.as_ref() {
            Some((cur_v3, _)) => {
                compare_dotted_v3_versions(&tx.from_v3, cur_v3) == Some(CmpOrdering::Less)
            }
            None => true,
        };
        if should_rollback {
            resolved = Some((tx.from_v3.trim().to_string(), tx.from_view.trim().to_string()));
        }
    }

    resolved
}

/// Checks local version (reconciled via `v2v3Check.json` and step commit journal) against remote
/// `ver2.dat` and plans the shortest patch sequence.
pub fn check_cn_update_plan(
    agent: &ureq::Agent,
    client_root: &Path,
) -> Result<PatchUpdatePlan, String> {
    check_cn_update_plan_with_endpoints(
        agent,
        client_root,
        CN_V2V3_MAPPING_URL,
        CN_V2V3_MAPPING_BACKUP_URL,
        CN_VER2_DAT_URL,
        CN_VER2_DAT_BACKUP_URL,
    )
}

pub fn check_cn_update_plan_with_endpoints(
    agent: &ureq::Agent,
    client_root: &Path,
    v2v3_url: &str,
    v2v3_backup_url: &str,
    ver2_url: &str,
    ver2_backup_url: &str,
) -> Result<PatchUpdatePlan, String> {
    let root = resolve_client_root(client_root);
    // Invariant ③: ALWAYS roll back pending `.sharlayan-journal.tmp` files BEFORE reconciling
    // `LocalVersion3.xml`, `ffxivgame.ver`, or `game/.sharlayan-step-tx.json`!
    let _ = recover_all_pending_inplace_journals(&root)?;
    let game_dir = root.join("game");
    let provider = CnSdoProvider;

    let xml_pair = provider
        .read_local_version(&game_dir)
        .ok()
        .filter(|ver| !ver.internal_version.trim().is_empty())
        .map(|ver| (ver.internal_version, ver.display_version));

    let engine_ver = fs::read_to_string(game_dir.join("ffxivgame.ver"))
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    let v2v3_map = if engine_ver.is_some() {
        fetch_text_with_fallback(agent, v2v3_url, v2v3_backup_url)
            .ok()
            .and_then(|json| serde_json::from_str::<HashMap<String, RawV2V3Entry>>(&json).ok())
    } else {
        None
    };

    let pending_tx = read_pending_step_commit_journal(&root);
    let Some((local_v3, local_view)) = reconcile_conservative_local_v3(
        xml_pair,
        engine_ver.as_deref(),
        v2v3_map.as_ref(),
        pending_tx.as_ref(),
    ) else {
        return Err(format!(
            "无法在 {} 下识别本地客户端版本 (缺少 game/LocalVersion3.xml 与 game/ffxivgame.ver)",
            root.display()
        ));
    };

    let ver2_text = fetch_text_with_fallback(agent, ver2_url, ver2_backup_url)?;
    let ver2 = parse_ver2_dat(&ver2_text)?;

    let planned_refs = match plan_shortest_patch_chain(&local_v3, &ver2.must_version, &ver2.edges) {
        Ok(chain) => chain,
        Err(err) => {
            if !ver2.min_version.is_empty()
                && compare_dotted_v3_versions(&local_v3, &ver2.min_version)
                    == Some(CmpOrdering::Less)
            {
                return Err(format!(
                    "本地客户端版本 ({local_v3}) 低于当前增量更新最低版本 ({})，无法通过增量补丁升级；请前往「偏好设置 → 游戏与环境 → 游戏资源修复」执行全量校验修复或重新安装。",
                    ver2.min_version
                ));
            }
            return Err(err);
        }
    };
    let steps: Vec<PatchEdge> = planned_refs.into_iter().cloned().collect();

    Ok(PatchUpdatePlan {
        local_v3_version: local_v3,
        local_display_version: local_view,
        target_v3_version: ver2.must_version,
        base_url: ver2.base_url,
        backup_base_url: ver2.backup_base_url,
        steps,
    })
}

fn compare_dotted_v3_versions(a: &str, b: &str) -> Option<CmpOrdering> {
    let parse = |s: &str| -> Option<Vec<u64>> {
        s.trim()
            .split('.')
            .map(|seg| seg.parse::<u64>().ok())
            .collect()
    };
    let va = parse(a)?;
    let vb = parse(b)?;
    let max_len = va.len().max(vb.len());
    for i in 0..max_len {
        let xa = va.get(i).copied().unwrap_or(0);
        let xb = vb.get(i).copied().unwrap_or(0);
        match xa.cmp(&xb) {
            CmpOrdering::Equal => continue,
            non_eq => return Some(non_eq),
        }
    }
    Some(CmpOrdering::Equal)
}

/// Executes all planned patch steps sequentially onto `client_root`, staging `.zip` downloads in
/// `policy.staging_dir` (`/tmp/sharlayan-staging` on MicroSD) and updating `verify_index`.
pub fn execute_cn_update_plan<F>(
    agent: &ureq::Agent,
    client_root: &Path,
    plan: &PatchUpdatePlan,
    policy: &IoSchedulePolicy,
    verify_index: &mut VerifyIndex,
    mut on_progress: F,
) -> Result<Vec<PackageApplySummary>, String>
where
    F: FnMut(&str),
{
    execute_cn_update_plan_with_stats(
        agent,
        client_root,
        plan,
        policy,
        verify_index,
        &mut on_progress,
        |_| {},
    )
}

/// Executes all planned patch steps while reporting both human-readable log lines and structured
/// [`PatchStageProgress`] byte-level download / ETA telemetry for the handheld GUI bottom bar.
pub fn execute_cn_update_plan_with_stats<F, S>(
    agent: &ureq::Agent,
    client_root: &Path,
    plan: &PatchUpdatePlan,
    policy: &IoSchedulePolicy,
    verify_index: &mut VerifyIndex,
    on_progress: &mut F,
    on_stage: S,
) -> Result<Vec<PackageApplySummary>, String>
where
    F: FnMut(&str),
    S: FnMut(PatchStageProgress),
{
    execute_cn_update_plan_with_control(
        agent,
        client_root,
        plan,
        policy,
        verify_index,
        &DownloadControl::unlimited(),
        on_progress,
        on_stage,
    )
}

/// Executes all planned patch steps with cooperative pause/resume & live speed-limit throttling.
#[allow(clippy::too_many_arguments)]
pub fn execute_cn_update_plan_with_control<F, S>(
    agent: &ureq::Agent,
    client_root: &Path,
    plan: &PatchUpdatePlan,
    policy: &IoSchedulePolicy,
    verify_index: &mut VerifyIndex,
    control: &DownloadControl,
    on_progress: &mut F,
    on_stage: S,
) -> Result<Vec<PackageApplySummary>, String>
where
    F: FnMut(&str),
    S: FnMut(PatchStageProgress),
{
    execute_cn_update_plan_with_signer(
        agent,
        client_root,
        plan,
        policy,
        verify_index,
        control,
        None,
        on_progress,
        on_stage,
    )
}

/// Executes all planned patch steps, optionally using a pre-supplied [`CdnAuthSigner`]
/// (used by offline Mock V3 CDN end-to-end QA tests).
///
/// Updates `verify_index` in-place (atomically evicting verified fingerprints into
/// `recent_unverified` for files patched in-place without full `ResultMD5`).
#[allow(clippy::too_many_arguments)]
pub fn execute_cn_update_plan_with_signer<F, S>(
    agent: &ureq::Agent,
    client_root: &Path,
    plan: &PatchUpdatePlan,
    policy: &IoSchedulePolicy,
    verify_index: &mut VerifyIndex,
    control: &DownloadControl,
    override_signer: Option<&CdnAuthSigner>,
    on_progress: &mut F,
    mut on_stage: S,
) -> Result<Vec<PackageApplySummary>, String>
where
    F: FnMut(&str),
    S: FnMut(PatchStageProgress),
{
    let root = resolve_client_root(client_root);
    // Invariant ③: ALWAYS roll back pending `.sharlayan-journal.tmp` files first!
    let _ = recover_all_pending_inplace_journals(&root)?;

    if plan.is_up_to_date() {
        return Ok(Vec::new());
    }

    fs::create_dir_all(&policy.staging_dir).map_err(|e| {
        format!(
            "failed creating staging directory {}: {e}",
            policy.staging_dir.display()
        )
    })?;

    // Invariant ③-adjacent staging hygiene: reclaim `.merged` relay files orphaned by a
    // previously crashed run BEFORE this update's peak staging math begins (the in-place
    // journal rollback above already ran first, preserving the fixed recovery order).
    sweep_stale_relay_staging_files(&policy.staging_dir);

    let auth_msg = "正在获取盛趣版本中心 CDN 鉴权参数 (v3ctrl.xml)...";
    on_progress(auth_msg);
    on_stage(PatchStageProgress::Preparing {
        detail: auth_msg.to_string(),
    });
    let signer = match override_signer {
        Some(s) => s.clone(),
        None => CdnAuthSigner::fetch_for_game(agent, CN_GAME_APP_ID)?,
    };

    // Pre-fetch all planned `FileList.dat` manifests (typically 1–3 tiny JSONs) so `total_bytes`
    // across the entire patch chain is known accurately before byte streaming begins.
    struct PlannedZipDownload {
        zip_url: String,
        zip_backup: String,
        expected_size: Option<u64>,
        md5: String,
        display_name: String,
        staged_path: PathBuf,
        already_staged_bytes: u64,
    }

    let mut step_downloads: Vec<Vec<PlannedZipDownload>> = Vec::with_capacity(plan.steps.len());
    let mut total_plan_bytes = 0u64;
    let mut remaining_staging_bytes = 0u64;
    let mut stage_chk_buf = vec![0u8; 256 * 1024];

    for (step_idx, edge) in plan.steps.iter().enumerate() {
        let fl_url = join_url_path(&plan.base_url, &edge.file_list_url);
        let fl_backup = if plan.backup_base_url.is_empty() {
            fl_url.clone()
        } else {
            join_url_path(&plan.backup_base_url, &edge.file_list_url)
        };

        let fl_bytes = fetch_signed_bytes_with_fallback(agent, &signer, &fl_url, &fl_backup)?;
        if !edge.md5.trim().is_empty() {
            let actual_fl_md5 = Md5Hasher::digest_upper_hex(&fl_bytes);
            if !actual_fl_md5.eq_ignore_ascii_case(edge.md5.trim()) {
                return Err(format!(
                    "FileList.dat MD5 校验失败 ({}): 期望 {}, 实际 {}",
                    edge.name, edge.md5, actual_fl_md5
                ));
            }
        }

        let fl_dat: RawFileListDat = serde_json::from_slice(&fl_bytes)
            .map_err(|e| format!("failed parsing FileList.dat for {}: {e}", edge.name))?;
        let mut zips_for_step = Vec::with_capacity(fl_dat.file_list.len());
        for (zip_idx, item) in fl_dat.file_list.iter().enumerate() {
            let zip_url = join_url_path(&fl_dat.base_url, &item.url);
            let zip_backup = if fl_dat.backup_base_url.is_empty() {
                zip_url.clone()
            } else {
                join_url_path(&fl_dat.backup_base_url, &item.url)
            };
            let expected_size = json_val_to_u64(&item.size);
            let sz_val = expected_size.unwrap_or(0);
            total_plan_bytes = total_plan_bytes.saturating_add(sz_val);

            let raw_leaf = item
                .url
                .rsplit('/')
                .next()
                .filter(|s| !s.is_empty())
                .unwrap_or("patch.zip");
            let safe_leaf: String = raw_leaf
                .chars()
                .map(|c| {
                    if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') {
                        c
                    } else {
                        '_'
                    }
                })
                .collect();
            // Collision-free staged filename across multi-ZIP & multi-hop plans
            let staged_name = format!("step{step_idx:02}_part{zip_idx:03}_{safe_leaf}");
            let staged_path = policy.staging_dir.join(staged_name);

            let mut already_bytes = 0u64;
            if staged_path.is_file() {
                let sz_ok = match expected_size {
                    Some(exp) => fs::metadata(&staged_path).map(|m| m.len() == exp).unwrap_or(false),
                    None => true,
                };
                if sz_ok {
                    let md5_ok = if item.md5.trim().is_empty() {
                        true
                    } else {
                        compute_file_md5_upper(&staged_path, &mut stage_chk_buf)
                            .map(|m| m.eq_ignore_ascii_case(item.md5.trim()))
                            .unwrap_or(false)
                    };
                    if md5_ok {
                        already_bytes =
                            expected_size.or_else(|| fs::metadata(&staged_path).ok().map(|m| m.len())).unwrap_or(0);
                    }
                }
            } else {
                let part_path = resumable_part_path_for(&staged_path);
                if let Ok(meta) = fs::metadata(&part_path) {
                    already_bytes = meta.len().min(sz_val);
                }
            }
            remaining_staging_bytes =
                remaining_staging_bytes.saturating_add(sz_val.saturating_sub(already_bytes));

            zips_for_step.push(PlannedZipDownload {
                zip_url,
                zip_backup,
                expected_size,
                md5: item.md5.clone(),
                display_name: raw_leaf.to_string(),
                staged_path,
                already_staged_bytes: already_bytes,
            });
        }
        step_downloads.push(zips_for_step);
    }

    // Dual-disk free-space pre-check & `SD 卡直接写入` threshold:
    // Verifies BOTH internal SSD staging capacity (when separate_staging_disk) AND target disk
    // hydration headroom (`same_disk_staging + net_delta + max(largest_dat, 13 GiB) + 1 GiB`).
    let staging_stat = statvfs_free_and_fsid(&policy.staging_dir);
    let target_stat = statvfs_free_and_fsid(&root);
    let separate_staging_disk = match (staging_stat, target_stat) {
        (Some((_, s_fsid)), Some((_, t_fsid))) if s_fsid != 0 && t_fsid != 0 => s_fsid != t_fsid,
        _ => policy.storage_kind == StorageKind::RemovableFlash
            && !policy.staging_dir.starts_with(&root),
    };
    let (local_game_total_bytes, largest_local_dat_bytes) = scan_local_game_tree_footprint(&root);
    let is_full_scale_client =
        local_game_total_bytes >= 512 * 1024 * 1024 || total_plan_bytes >= 128 * 1024 * 1024;
    let merge_workers = effective_merge_concurrency(policy);
    if let Some(space_warning) = evaluate_dual_disk_update_space_precheck_for_preference(
        policy.storage_kind,
        policy.merge_preference,
        separate_staging_disk,
        staging_stat.map(|(free, _)| free),
        target_stat.map(|(free, _)| free),
        remaining_staging_bytes,
        total_plan_bytes,
        largest_local_dat_bytes,
        merge_workers,
        is_full_scale_client,
    )? {
        on_progress(&space_warning);
    }

    // =========================================================================
    // Global Stage 1 (`正在下载 0% → 100%`): Download all planned `.zip` packages
    // across all hops continuously so the UI never bounces back and forth!
    // =========================================================================
    let mut completed_archive_bytes = 0u64;
    let mut net_transferred_bytes = 0u64;
    let mut net_transfer_elapsed = Duration::ZERO;
    let mut downloaded_step_zips: Vec<Vec<PathBuf>> = Vec::with_capacity(plan.steps.len());

    for (step_idx, (edge, zips)) in plan.steps.iter().zip(step_downloads.iter()).enumerate() {
        on_progress(&format!(
            "[{}/{}] 正在下载补丁包 {} ({} -> {}, 展示版本 {})...",
            step_idx + 1,
            plan.steps.len(),
            edge.name,
            edge.from,
            edge.to,
            edge.version_view
        ));
        let mut step_paths = Vec::with_capacity(zips.len());
        for z in zips {
            let _ = z.already_staged_bytes;
            on_progress(&format!(
                "  下载分卷 {} (暂存至 {})...",
                z.display_name,
                z.staged_path.display()
            ));
            let base_done = completed_archive_bytes;
            let dl_t0 = Instant::now();
            let mut file_net_bytes = 0u64;
            let prev_net_bytes = net_transferred_bytes;
            let prev_net_elapsed = net_transfer_elapsed;

            let paused_dur = download_file_resumable_with_control(
                agent,
                Some(&signer),
                &z.zip_url,
                &z.zip_backup,
                &z.staged_path,
                z.expected_size,
                Some(&z.md5),
                policy.stream_buffer_bytes,
                control,
                |cur_file_bytes, net_delta, cur_paused| {
                    file_net_bytes = file_net_bytes.saturating_add(net_delta);
                    let tot_net = prev_net_bytes.saturating_add(file_net_bytes);
                    let active_file_dt = dl_t0.elapsed().saturating_sub(cur_paused);
                    let tot_elapsed = (prev_net_elapsed + active_file_dt).as_secs_f64();
                    let bps = if tot_elapsed >= 0.05 && tot_net > 0 {
                        tot_net as f64 / tot_elapsed
                    } else {
                        0.0
                    };
                    on_stage(PatchStageProgress::Downloading {
                        downloaded_bytes: base_done.saturating_add(cur_file_bytes),
                        total_bytes: total_plan_bytes,
                        bytes_per_sec: bps,
                    });
                },
            )?;

            if file_net_bytes > 0 {
                net_transferred_bytes = net_transferred_bytes.saturating_add(file_net_bytes);
                net_transfer_elapsed += dl_t0.elapsed().saturating_sub(paused_dur);
            }
            let finished_sz = z
                .expected_size
                .or_else(|| fs::metadata(&z.staged_path).ok().map(|m| m.len()))
                .unwrap_or(0);
            completed_archive_bytes = completed_archive_bytes.saturating_add(finished_sz);
            step_paths.push(z.staged_path.clone());
        }
        downloaded_step_zips.push(step_paths);
    }

    // =========================================================================
    // Global Stage 2 (`资源整理中 0% → 100%`): Pre-scan all downloaded `.zip`
    // manifests upfront for exact global merge byte total + fail-closed MD5,
    // then run NVMe bucketed parallel hydration hop-by-hop with deferred markers!
    // =========================================================================
    let mut global_merge_total_bytes = 0u64;
    let mut global_merge_total_files = 0usize;
    let mut preloaded_steps: Vec<Vec<(PatchZipArchive, PatchDeltaDirectManifest)>> =
        Vec::with_capacity(plan.steps.len());

    for step_paths in &downloaded_step_zips {
        let mut opened_zips = Vec::with_capacity(step_paths.len());
        for zip_path in step_paths {
            let arch = PatchZipArchive::open(zip_path)?;
            let xml_bytes = arch.read_entry_to_vec("patch_delta_direct.dat")?;
            let xml_text = String::from_utf8_lossy(&xml_bytes);
            let manifest = parse_and_validate_patch_manifest_fail_closed(&xml_text)?;
            let (m_bytes, m_files) = estimate_manifest_merge_weight(&root, &arch, &manifest);
            global_merge_total_bytes = global_merge_total_bytes.saturating_add(m_bytes);
            global_merge_total_files += m_files;
            opened_zips.push((arch, manifest));
        }
        preloaded_steps.push(opened_zips);
    }

    let tracker = GlobalMergeTracker::new(global_merge_total_bytes, global_merge_total_files);
    on_stage(PatchStageProgress::Applying {
        processed_bytes: 0,
        total_bytes: global_merge_total_bytes,
        files_done: 0,
        files_total: global_merge_total_files,
        bytes_per_sec: 0.0,
    });

    let mut summaries = Vec::with_capacity(plan.steps.len());
    for ((edge, step_paths), opened_zips) in plan
        .steps
        .iter()
        .zip(downloaded_step_zips.iter())
        .zip(preloaded_steps)
    {
        let merge_workers = effective_merge_concurrency(policy);
        on_progress(&format!(
            "  正在流式水合补丁 {} ({} -> {}, 合并线程={merge_workers})...",
            edge.name, edge.from, edge.to
        ));

        let step_summary = apply_step_archives_bucketed(
            &root,
            &opened_zips,
            edge,
            policy,
            verify_index,
            &tracker,
            on_progress,
            &mut on_stage,
        )?;

        // Commit `game/LocalVersion3.xml` ONLY after ALL `.zip` archives and deferred `ffxivgame.ver`
        // markers in this step have succeeded on disk, then finalize & clear the write-ahead step journal!
        commit_local_version3_xml(
            &root.join("game/LocalVersion3.xml"),
            &edge.to,
            &edge.version_view,
        )?;
        clear_pending_step_commit_journal(&root)?;

        // Free this step's staged `.zip` packages immediately once the hop is durably committed.
        for zip_path in step_paths {
            let _ = fs::remove_file(zip_path);
        }
        summaries.push(step_summary);
    }

    // Best-effort cleanup of empty `.sharlayan-staging` directory so client tree stays pristine
    let _ = fs::remove_dir(&policy.staging_dir);

    Ok(summaries)
}

/// Peak single `.dat` copy-on-write headroom reserved on full-scale CN client installations.
pub const INCREMENTAL_DAT_PEAK_FLOOR_BYTES: u64 = 13 * 1024 * 1024 * 1024;
/// Minimum target-disk safety margin above peak staging + net delta + copy-on-write `.dat` temp space.
pub const INCREMENTAL_TARGET_SAFETY_MARGIN_BYTES: u64 = 1024 * 1024 * 1024;

/// Computes target-disk free space required to complete an incremental patch safely without `ENOSPC`
/// under `AssetMergePreference::Better` (atomic copy-on-write).
pub fn compute_incremental_target_required_bytes(
    same_disk_remaining_staging: u64,
    estimated_net_delta_bytes: u64,
    largest_local_dat_bytes: u64,
    merge_concurrency: usize,
    is_full_scale_client: bool,
) -> u64 {
    compute_incremental_target_required_bytes_for_preference(
        AssetMergePreference::Better,
        same_disk_remaining_staging,
        estimated_net_delta_bytes,
        largest_local_dat_bytes,
        merge_concurrency,
        is_full_scale_client,
    )
}

/// Computes target-disk free space required for `merge_preference` (`注重质量` Better vs `注重速度` Faster):
/// - `Better`: reserves `max(largest_local_dat, 13 GiB) + 1 GiB` for full `.sharlayan.tmp` CoW.
/// - `Faster`: Undo Journal only backs up overwritten bytes bounded by `DEFAULT_INPLACE_MEMORY_CAP_BYTES`
///   (`512 MiB`) + `1 GiB` safety margin, reducing required target-disk headroom from `~14 GiB` to `~1.5 GiB`.
pub fn compute_incremental_target_required_bytes_for_preference(
    merge_preference: AssetMergePreference,
    same_disk_remaining_staging: u64,
    estimated_net_delta_bytes: u64,
    largest_local_dat_bytes: u64,
    merge_concurrency: usize,
    is_full_scale_client: bool,
) -> u64 {
    match merge_preference {
        AssetMergePreference::Better => {
            if is_full_scale_client {
                let cow_peak = largest_local_dat_bytes.max(INCREMENTAL_DAT_PEAK_FLOOR_BYTES);
                same_disk_remaining_staging
                    .saturating_add(estimated_net_delta_bytes)
                    .saturating_add(cow_peak)
                    .saturating_add(INCREMENTAL_TARGET_SAFETY_MARGIN_BYTES)
            } else {
                let cow_peak =
                    largest_local_dat_bytes.saturating_mul(merge_concurrency.max(1) as u64);
                same_disk_remaining_staging
                    .saturating_add(estimated_net_delta_bytes)
                    .saturating_add(cow_peak)
                    .saturating_add(64 * 1024 * 1024)
            }
        }
        AssetMergePreference::Faster => {
            if is_full_scale_client {
                let journal_peak = DEFAULT_INPLACE_MEMORY_CAP_BYTES;
                same_disk_remaining_staging
                    .saturating_add(estimated_net_delta_bytes)
                    .saturating_add(journal_peak)
                    .saturating_add(INCREMENTAL_TARGET_SAFETY_MARGIN_BYTES)
            } else {
                let journal_peak = (largest_local_dat_bytes / 4).max(4 * 1024 * 1024);
                same_disk_remaining_staging
                    .saturating_add(estimated_net_delta_bytes)
                    .saturating_add(journal_peak)
                    .saturating_add(64 * 1024 * 1024)
            }
        }
    }
}

/// Evaluates both staging-disk and target-disk space constraints under `Better` (`注重质量`) mode.
#[allow(clippy::too_many_arguments)]
pub fn evaluate_dual_disk_update_space_precheck(
    storage_kind: StorageKind,
    separate_staging_disk: bool,
    staging_free_bytes: Option<u64>,
    target_free_bytes: Option<u64>,
    remaining_staging_bytes: u64,
    estimated_net_delta_bytes: u64,
    largest_local_dat_bytes: u64,
    merge_concurrency: usize,
    is_full_scale_client: bool,
) -> Result<Option<String>, String> {
    evaluate_dual_disk_update_space_precheck_for_preference(
        storage_kind,
        AssetMergePreference::Better,
        separate_staging_disk,
        staging_free_bytes,
        target_free_bytes,
        remaining_staging_bytes,
        estimated_net_delta_bytes,
        largest_local_dat_bytes,
        merge_concurrency,
        is_full_scale_client,
    )
}

/// Evaluates both staging-disk and target-disk space constraints before downloading patch archives,
/// adapting headroom and user guidance to `merge_preference` and `storage_kind`
/// (`注重速度` on internal SSD vs `注重效率` on MicroSD / removable flash).
#[allow(clippy::too_many_arguments)]
pub fn evaluate_dual_disk_update_space_precheck_for_preference(
    storage_kind: StorageKind,
    merge_preference: AssetMergePreference,
    separate_staging_disk: bool,
    staging_free_bytes: Option<u64>,
    target_free_bytes: Option<u64>,
    remaining_staging_bytes: u64,
    estimated_net_delta_bytes: u64,
    largest_local_dat_bytes: u64,
    merge_concurrency: usize,
    is_full_scale_client: bool,
) -> Result<Option<String>, String> {
    const ONE_GIB: u64 = 1024 * 1024 * 1024;
    const FIVE_GIB: u64 = 5 * ONE_GIB;
    let faster_label = AssetMergePreference::Faster.display_label_for_storage(storage_kind);

    let mut warning = None;
    if separate_staging_disk {
        if let Some(staging_free) = staging_free_bytes {
            let staging_margin = if is_full_scale_client || remaining_staging_bytes >= ONE_GIB {
                ONE_GIB
            } else {
                64 * 1024 * 1024
            };
            if remaining_staging_bytes > 0
                && staging_free <= remaining_staging_bytes.saturating_add(staging_margin)
            {
                if storage_kind == StorageKind::RemovableFlash {
                    return Err(format!(
                        "内置 SSD 暂存空间不足：待下载补丁包总计 {}（需额外保留安全余量），当前内置缓存盘仅剩 {}。请前往「偏好设置 → 网络与更新」将「整理方案」切换为「{faster_label}」后重试。",
                        format_free_space_gb(remaining_staging_bytes),
                        format_free_space_gb(staging_free)
                    ));
                }
                return Err(format!(
                    "补丁暂存盘剩余空间不足：暂存下载需 {}，当前仅剩 {}。",
                    format_free_space_gb(remaining_staging_bytes.saturating_add(staging_margin)),
                    format_free_space_gb(staging_free)
                ));
            }
            if storage_kind == StorageKind::RemovableFlash
                && remaining_staging_bytes > 0
                && staging_free <= remaining_staging_bytes.saturating_add(FIVE_GIB)
            {
                warning = Some(format!(
                    "提示: 内置 SSD 缓存剩余空间偏紧（下载暂存需 {}，当前可用 {}），建议关注空间或在「偏好设置 → 网络与更新」将「整理方案」切换为「{faster_label}」。",
                    format_free_space_gb(remaining_staging_bytes),
                    format_free_space_gb(staging_free)
                ));
            }
        }
    }

    let same_disk_staging = if separate_staging_disk {
        0
    } else {
        remaining_staging_bytes
    };
    let effective_target_free = if separate_staging_disk {
        target_free_bytes
    } else {
        target_free_bytes.or(staging_free_bytes)
    };
    if let Some(target_free) = effective_target_free {
        let target_required = compute_incremental_target_required_bytes_for_preference(
            merge_preference,
            same_disk_staging,
            estimated_net_delta_bytes,
            largest_local_dat_bytes,
            merge_concurrency,
            is_full_scale_client,
        );
        if (remaining_staging_bytes > 0 || estimated_net_delta_bytes > 0)
            && target_free < target_required
        {
            return match merge_preference {
                AssetMergePreference::Better => Err(format!(
                    "游戏目标磁盘剩余空间不足：「注重质量」方案补丁水合与原子写回至少需要 {}（含最大资源分卷双份写回缓冲），当前目标盘仅剩 {}。请清理磁盘空间，或前往「偏好设置 → 网络与更新」将「整理方案」切换为「{faster_label}」以启用省空间原地合并。",
                    format_free_space_gb(target_required),
                    format_free_space_gb(target_free)
                )),
                AssetMergePreference::Faster => Err(format!(
                    "游戏目标磁盘剩余空间不足：「{faster_label}」方案原地合并与回滚日志至少需要 {}，当前目标盘仅剩 {}。",
                    format_free_space_gb(target_required),
                    format_free_space_gb(target_free)
                )),
            };
        }
    }

    Ok(warning)
}

/// Minimum free space the internal-SSD staging disk must retain above the single-file relay peak
/// before `Better` (`注重质量`) may relay a merged `.dat` through it. When
/// `ssd_free < expected_size + 2 GiB` (e.g. a 64 GB Steam Deck), the updater silently falls back
/// to the legacy same-disk `.sharlayan.tmp` flow.
pub const BETTER_RELAY_SSD_MIN_FREE_BYTES: u64 = 2 * 1024 * 1024 * 1024;

/// Pure eligibility core for the one-way internal-SSD relay (unit-tested at its boundaries):
/// `Better` + `RemovableFlash` target + staging on a separate disk + enough free space.
pub fn better_relay_eligible(
    merge_preference: AssetMergePreference,
    storage_kind: StorageKind,
    staging_separate_from_target: bool,
    ssd_free_bytes: u64,
    expected_size: u64,
) -> bool {
    matches!(merge_preference, AssetMergePreference::Better)
        && storage_kind == StorageKind::RemovableFlash
        && staging_separate_from_target
        && ssd_free_bytes >= expected_size.saturating_add(BETTER_RELAY_SSD_MIN_FREE_BYTES)
}

/// Resolves the internal-SSD relay directory for one `Better` delta merge on MicroSD, or `None`
/// to keep the legacy same-disk `.sharlayan.tmp` flow (wrong medium/preference, staging not on a
/// separate disk, `statvfs` failure, or `ssd_free < expected_size + 2 GiB`).
///
/// The per-file `expected_size` is the origin `.dat` size, matching the spec's `1× 单文件体积`
/// peak (largest `.dat` ≈ 13 GiB).
pub fn better_ssd_relay_dir(
    policy: &IoSchedulePolicy,
    client_root: &Path,
    target_file: &Path,
    expected_size: u64,
) -> Option<PathBuf> {
    if !matches!(policy.merge_preference, AssetMergePreference::Better)
        || policy.storage_kind != StorageKind::RemovableFlash
    {
        return None;
    }
    let (ssd_free, ssd_fsid) = statvfs_free_and_fsid(&policy.staging_dir)?;
    let (_, target_fsid) = statvfs_free_and_fsid(target_file)?;
    let staging_separate = if ssd_fsid != 0 && target_fsid != 0 {
        ssd_fsid != target_fsid
    } else {
        !policy.staging_dir.starts_with(client_root)
    };
    better_relay_eligible(
        policy.merge_preference,
        policy.storage_kind,
        staging_separate,
        ssd_free,
        expected_size,
    )
    .then(|| policy.staging_dir.clone())
}

/// Removes stale one-way relay staging files (`*.merged`, named by
/// `sharlayan_core::patch::create_exclusive_temp_file_in`) left behind by a crashed run so
/// internal-SSD space is reclaimed before the next update. Staged `.zip` / `.part` files are
/// never touched. Returns the number of relay files removed.
pub fn sweep_stale_relay_staging_files(staging_dir: &Path) -> usize {
    let Ok(entries) = fs::read_dir(staging_dir) else {
        return 0;
    };
    let mut swept = 0usize;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_file()
            && entry
                .file_name()
                .as_encoded_bytes()
                .ends_with(RELAY_MERGED_SUFFIX.as_bytes())
            && fs::remove_file(&path).is_ok()
        {
            swept += 1;
        }
    }
    swept
}

fn scan_local_game_tree_footprint(client_root: &Path) -> (u64, u64) {
    fn walk(dir: &Path, depth: usize, total: &mut u64, largest: &mut u64) {
        if depth > 6 {
            return;
        }
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(meta) = fs::symlink_metadata(&path) else {
                continue;
            };
            if meta.file_type().is_symlink() {
                continue;
            }
            if meta.file_type().is_dir() {
                walk(&path, depth + 1, total, largest);
            } else if meta.file_type().is_file() {
                let sz = meta.len();
                *total = total.saturating_add(sz);
                if sz > *largest {
                    *largest = sz;
                }
            }
        }
    }

    let mut total = 0u64;
    let mut largest = 0u64;
    let game_dir = client_root.join("game");
    let scan_root = if let Ok(canon) = fs::canonicalize(&game_dir) {
        canon
    } else {
        game_dir
    };
    walk(&scan_root, 0, &mut total, &mut largest);
    (total, largest)
}

/// Maximum parallel hydration worker cap on NVMe/SSD (`<= 4` keeps peak RAM bounded to ~270 MiB
/// while saturating handheld multi-core Deflate + VCDIFF + dual-MD5 pipelines; MicroSD stays `1`).
const MAX_PARALLEL_HYDRATION_WORKERS: usize = 4;

fn effective_merge_concurrency(policy: &IoSchedulePolicy) -> usize {
    policy
        .file_concurrency
        .clamp(1, MAX_PARALLEL_HYDRATION_WORKERS)
}

fn is_deferred_version_marker(rel: &str) -> bool {
    let lower = rel.to_ascii_lowercase();
    lower == "game/ffxivgame.ver"
        || lower == "game/localversion3.xml"
        || lower.ends_with("/ffxivgame.ver")
        || lower.ends_with("/localversion3.xml")
        || lower == "ffxivgame.ver"
        || lower == "localversion3.xml"
}

/// Parses `patch_delta_direct.dat` and enforces fail-closed MD5 presence for every
/// `DeltaPathInfo` (`OriginMD5Info` + `ResultMD5Info`) and `NewPathInfo` (`NewMD5Info`) entry.
fn parse_and_validate_patch_manifest_fail_closed(
    xml_text: &str,
) -> Result<PatchDeltaDirectManifest, String> {
    let manifest = parse_patch_delta_direct_xml(xml_text)?;
    let is_valid_md5_hex = |s: &str| s.len() == 32 && s.chars().all(|c| c.is_ascii_hexdigit());

    for (target_rel, _) in &manifest.delta_files {
        let orig = manifest
            .origin_md5
            .get(target_rel)
            .map(String::as_str)
            .filter(|s| is_valid_md5_hex(s));
        let res = manifest
            .result_md5
            .get(target_rel)
            .map(String::as_str)
            .filter(|s| is_valid_md5_hex(s));
        if orig.is_none() || res.is_none() {
            return Err(format!(
                "patch_delta_direct.dat 缺少必需的 OriginMD5Info/ResultMD5Info 校验值: {target_rel}"
            ));
        }
    }
    for (target_rel, _) in &manifest.new_files {
        let new_m = manifest
            .new_md5
            .get(target_rel)
            .map(String::as_str)
            .filter(|s| is_valid_md5_hex(s));
        if new_m.is_none() {
            return Err(format!(
                "patch_delta_direct.dat 缺少必需的 NewMD5Info 校验值: {target_rel}"
            ));
        }
    }
    for (delta_key, delta_hash) in &manifest.delta_md5 {
        if !delta_hash.is_empty() && !is_valid_md5_hex(delta_hash) {
            return Err(format!(
                "patch_delta_direct.dat 包含无效的 DeltaMD5Info 校验值: {delta_key}"
            ));
        }
    }
    Ok(manifest)
}

fn estimate_manifest_merge_weight(
    client_root: &Path,
    arch: &PatchZipArchive,
    manifest: &PatchDeltaDirectManifest,
) -> (u64, usize) {
    let mut bytes = 0u64;
    let files = manifest.delta_files.len() + manifest.new_files.len();
    for (target_rel, zip_delta_entry) in &manifest.delta_files {
        let disk_sz = fs::metadata(client_root.join(target_rel))
            .map(|m| m.len())
            .unwrap_or_else(|_| arch.entry_uncompressed_size(zip_delta_entry).unwrap_or(0));
        bytes = bytes.saturating_add(disk_sz);
    }
    for (_, zip_new_entry) in &manifest.new_files {
        let sz = arch.entry_uncompressed_size(zip_new_entry).unwrap_or(0);
        bytes = bytes.saturating_add(sz);
    }
    (bytes, files)
}

/// Streaming reader wrapper that verifies optional `<DeltaMD5Info>` on `.delta` entries in flight
/// before the atomic target rename can occur.
struct DeltaMd5CheckedReader {
    inner: Box<dyn Read>,
    expected_md5_upper: Option<String>,
    hasher: Md5Hasher,
    target_rel: String,
    verified: bool,
}

impl DeltaMd5CheckedReader {
    fn new(inner: Box<dyn Read>, expected_md5_upper: Option<String>, target_rel: &str) -> Self {
        Self {
            inner,
            expected_md5_upper,
            hasher: Md5Hasher::new(),
            target_rel: target_rel.to_string(),
            verified: false,
        }
    }
}

impl Read for DeltaMd5CheckedReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let n = self.inner.read(buf)?;
        if n > 0 {
            if self.expected_md5_upper.is_some() {
                self.hasher.update(&buf[..n]);
            }
        } else if !self.verified {
            self.verified = true;
            if let Some(ref exp) = self.expected_md5_upper {
                let actual = self.hasher.clone().finalize_upper_hex();
                if !actual.eq_ignore_ascii_case(exp) {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!(
                            "DeltaMD5 mismatch on {}: expected {}, got {actual}",
                            self.target_rel, exp
                        ),
                    ));
                }
            }
        }
        Ok(n)
    }
}

struct MergeTelemetryInner {
    finished_bytes: u64,
    finished_files: usize,
    worker_in_flight: [u64; MAX_PARALLEL_HYDRATION_WORKERS],
    max_emitted_bytes: u64,
    started_at: Instant,
    last_sample_at: Instant,
    last_sample_bytes: u64,
    ema_bps: f64,
    last_ui_emit: Option<Instant>,
}

/// Monotonic multi-worker progress & EMA wall-clock throughput aggregator shared across all hops.
struct GlobalMergeTracker {
    total_bytes: u64,
    total_files: usize,
    inner: Mutex<MergeTelemetryInner>,
}

impl GlobalMergeTracker {
    fn new(total_bytes: u64, total_files: usize) -> Self {
        let now = Instant::now();
        Self {
            total_bytes,
            total_files,
            inner: Mutex::new(MergeTelemetryInner {
                finished_bytes: 0,
                finished_files: 0,
                worker_in_flight: [0; MAX_PARALLEL_HYDRATION_WORKERS],
                max_emitted_bytes: 0,
                started_at: now,
                last_sample_at: now,
                last_sample_bytes: 0,
                ema_bps: 0.0,
                last_ui_emit: None,
            }),
        }
    }

    fn update_progress(
        &self,
        worker_slot: usize,
        in_file_bytes: u64,
        file_finished_weight: Option<u64>,
    ) -> Option<PatchStageProgress> {
        let mut st = self.inner.lock().ok()?;
        let slot = worker_slot.min(MAX_PARALLEL_HYDRATION_WORKERS - 1);
        let force_emit = if let Some(done_weight) = file_finished_weight {
            // Atomically clear in-flight slot and advance finished counter in the SAME lock!
            st.worker_in_flight[slot] = 0;
            st.finished_bytes = st.finished_bytes.saturating_add(done_weight);
            st.finished_files += 1;
            true
        } else {
            st.worker_in_flight[slot] = in_file_bytes;
            match st.last_ui_emit {
                Some(prev) => prev.elapsed() >= Duration::from_millis(45),
                None => true,
            }
        };

        if !force_emit {
            return None;
        }

        let in_flight_sum: u64 = st.worker_in_flight.iter().copied().sum();
        let raw_cur = st.finished_bytes.saturating_add(in_flight_sum);
        let clamped_cur = if self.total_bytes > 0 {
            raw_cur.max(st.max_emitted_bytes).min(self.total_bytes)
        } else {
            raw_cur.max(st.max_emitted_bytes)
        };
        st.max_emitted_bytes = clamped_cur;

        let now = Instant::now();
        let sample_dt = now.saturating_duration_since(st.last_sample_at).as_secs_f64();
        if sample_dt >= 0.20 {
            let delta_b = clamped_cur.saturating_sub(st.last_sample_bytes);
            let inst_bps = (delta_b as f64) / sample_dt;
            if inst_bps > 0.0 {
                st.ema_bps = if st.ema_bps <= 1.0 {
                    inst_bps
                } else {
                    0.30 * inst_bps + 0.70 * st.ema_bps
                };
            }
            st.last_sample_at = now;
            st.last_sample_bytes = clamped_cur;
        }

        let bps = if st.ema_bps > 1.0 {
            st.ema_bps
        } else {
            let elapsed = now.saturating_duration_since(st.started_at).as_secs_f64();
            if elapsed >= 0.05 && clamped_cur > 0 {
                (clamped_cur as f64) / elapsed
            } else {
                0.0
            }
        };
        st.last_ui_emit = Some(now);

        Some(PatchStageProgress::Applying {
            processed_bytes: clamped_cur,
            total_bytes: self.total_bytes,
            files_done: st.finished_files.min(self.total_files.max(st.finished_files)),
            files_total: self.total_files,
            bytes_per_sec: bps,
        })
    }
}

enum HydrateFileOp {
    Delta {
        zip_idx: usize,
        zip_entry: String,
        exp_orig_md5: String,
        exp_res_md5: String,
        exp_delta_md5: Option<String>,
        est_weight: u64,
    },
    New {
        zip_idx: usize,
        zip_entry: String,
        exp_new_md5: String,
        est_weight: u64,
    },
    Empty,
    Delete,
}

struct TargetFileBucket {
    target_rel: String,
    already_unverified_for_hop: bool,
    ops: Vec<HydrateFileOp>,
}

enum VerifyIndexMutation {
    Record {
        rel_path: String,
        full_path: PathBuf,
        md5_upper: String,
    },
    MarkInPlaceUnverified {
        rel_path: String,
        to_v3: String,
    },
    Remove {
        rel_path: String,
    },
}

struct BucketExecResult {
    delta_applied: usize,
    inplace_applied: usize,
    inplace_cow_fallbacks: usize,
    idempotent_skipped: usize,
    new_written: usize,
    deleted: usize,
    fallback_seeks: usize,
    index_mutations: Vec<VerifyIndexMutation>,
}

enum WorkerUiEvent {
    Log(String),
    Stage(PatchStageProgress),
}

fn apply_verify_index_mutations(
    mutations: Vec<VerifyIndexMutation>,
    verify_index: &mut VerifyIndex,
) {
    let now_ts = current_unix_timestamp_secs();
    for m in mutations {
        match m {
            VerifyIndexMutation::Record {
                rel_path,
                full_path,
                md5_upper,
            } => {
                verify_index.record_known_file(&rel_path, &full_path, md5_upper);
            }
            VerifyIndexMutation::MarkInPlaceUnverified { rel_path, to_v3 } => {
                // Encapsulated invariant: atomically evicts any verified fingerprint from
                // `VerifyIndex` and records `{ rel_path, patched_at, to_v3 }` in `recent_unverified`!
                verify_index.record_inplace_skip_md5(&rel_path, now_ts, &to_v3);
            }
            VerifyIndexMutation::Remove { rel_path } => {
                verify_index.remove_file(&rel_path);
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn apply_step_archives_bucketed<F, S>(
    client_root: &Path,
    opened_zips: &[(PatchZipArchive, PatchDeltaDirectManifest)],
    edge: &PatchEdge,
    policy: &IoSchedulePolicy,
    verify_index: &mut VerifyIndex,
    tracker: &GlobalMergeTracker,
    on_progress: &mut F,
    on_stage: &mut S,
) -> Result<PackageApplySummary, String>
where
    F: FnMut(&str),
    S: FnMut(PatchStageProgress),
{
    let mut data_buckets: Vec<TargetFileBucket> = Vec::new();
    let mut data_bucket_map: HashMap<String, usize> = HashMap::new();
    let mut marker_buckets: Vec<TargetFileBucket> = Vec::new();
    let mut marker_bucket_map: HashMap<String, usize> = HashMap::new();

    let push_op = |buckets: &mut Vec<TargetFileBucket>,
                   map: &mut HashMap<String, usize>,
                   rel: &str,
                   already_unverified: bool,
                   op: HydrateFileOp| {
        if let Some(&b_idx) = map.get(rel) {
            buckets[b_idx].ops.push(op);
        } else {
            let b_idx = buckets.len();
            map.insert(rel.to_string(), b_idx);
            buckets.push(TargetFileBucket {
                target_rel: rel.to_string(),
                already_unverified_for_hop: already_unverified,
                ops: vec![op],
            });
        }
    };

    for (zip_idx, (arch, manifest)) in opened_zips.iter().enumerate() {
        // Queue obsolete deletions before Delta/New/Empty ops within the same archive so a path
        // deleted and recreated in one manifest executes in deterministic Delete -> Write order.
        for del_rel in &manifest.delete_files {
            push_op(
                &mut data_buckets,
                &mut data_bucket_map,
                del_rel,
                false,
                HydrateFileOp::Delete,
            );
        }

        for (target_rel, zip_delta_entry) in &manifest.delta_files {
            let exp_orig = manifest.origin_md5.get(target_rel).cloned().unwrap_or_default();
            let exp_res = manifest.result_md5.get(target_rel).cloned().unwrap_or_default();
            let exp_delta = manifest
                .delta_md5
                .get(target_rel)
                .or_else(|| manifest.delta_md5.get(&normalize_rel_path(zip_delta_entry)))
                .cloned()
                .filter(|s| !s.is_empty());
            let est_weight = fs::metadata(client_root.join(target_rel))
                .map(|m| m.len())
                .unwrap_or_else(|_| arch.entry_uncompressed_size(zip_delta_entry).unwrap_or(0));
            let already_unverified = verify_index
                .get_recent_unverified(target_rel)
                .is_some_and(|e| e.to_v3 == edge.to);
            let op = HydrateFileOp::Delta {
                zip_idx,
                zip_entry: zip_delta_entry.clone(),
                exp_orig_md5: exp_orig,
                exp_res_md5: exp_res,
                exp_delta_md5: exp_delta,
                est_weight,
            };
            if is_deferred_version_marker(target_rel) {
                push_op(&mut marker_buckets, &mut marker_bucket_map, target_rel, false, op);
            } else {
                push_op(
                    &mut data_buckets,
                    &mut data_bucket_map,
                    target_rel,
                    already_unverified,
                    op,
                );
            }
        }

        for (target_rel, zip_new_entry) in &manifest.new_files {
            let exp_new = manifest.new_md5.get(target_rel).cloned().unwrap_or_default();
            let est_weight = arch.entry_uncompressed_size(zip_new_entry).unwrap_or(0);
            let op = HydrateFileOp::New {
                zip_idx,
                zip_entry: zip_new_entry.clone(),
                exp_new_md5: exp_new,
                est_weight,
            };
            if is_deferred_version_marker(target_rel) {
                push_op(&mut marker_buckets, &mut marker_bucket_map, target_rel, false, op);
            } else {
                push_op(&mut data_buckets, &mut data_bucket_map, target_rel, false, op);
            }
        }

        for empty_rel in &manifest.empty_files {
            push_op(
                &mut data_buckets,
                &mut data_bucket_map,
                empty_rel,
                false,
                HydrateFileOp::Empty,
            );
        }
    }

    let mut summary = PackageApplySummary {
        from_ver: edge.from.clone(),
        to_ver: edge.to.clone(),
        version_view: edge.version_view.clone(),
        delta_applied: 0,
        inplace_applied: 0,
        inplace_cow_fallbacks: 0,
        idempotent_skipped: 0,
        new_written: 0,
        deleted: 0,
        fallback_seeks_total: 0,
    };

    let inplace_limits = InPlaceMergeLimits::for_storage_kind(policy.storage_kind);
    let inplace_budget = InPlaceMemoryBudget::default();

    // Phase A: Execute all non-marker file buckets across `1..=4` workers (`1` on MicroSD).
    if !data_buckets.is_empty() {
        let worker_count = effective_merge_concurrency(policy).min(data_buckets.len());
        let next_idx = AtomicUsize::new(0);
        let abort_flag = AtomicBool::new(false);
        let first_err: Mutex<Option<String>> = Mutex::new(None);
        let collected: Mutex<Vec<BucketExecResult>> = Mutex::new(Vec::with_capacity(data_buckets.len()));

        thread::scope(|scope| {
            let (ui_tx, ui_rx) = mpsc::channel::<WorkerUiEvent>();
            let buckets_ref = &data_buckets;
            let next_ref = &next_idx;
            let abort_ref = &abort_flag;
            let err_ref = &first_err;
            let col_ref = &collected;
            let lim_ref = &inplace_limits;
            let bdg_ref = &inplace_budget;
            let to_v3 = edge.to.as_str();

            for worker_slot in 0..worker_count {
                let tx = ui_tx.clone();
                scope.spawn(move || {
                    loop {
                        if abort_ref.load(Ordering::Acquire) {
                            break;
                        }
                        let b_idx = next_ref.fetch_add(1, Ordering::AcqRel);
                        let Some(bucket) = buckets_ref.get(b_idx) else {
                            break;
                        };
                        match execute_single_target_bucket(
                            worker_slot,
                            bucket,
                            client_root,
                            opened_zips,
                            to_v3,
                            policy,
                            lim_ref,
                            bdg_ref,
                            tracker,
                            &tx,
                        ) {
                            Ok(res) => {
                                if let Ok(mut guard) = col_ref.lock() {
                                    guard.push(res);
                                }
                            }
                            Err(e) => {
                                abort_ref.store(true, Ordering::Release);
                                if let Ok(mut guard) = err_ref.lock() {
                                    if guard.is_none() {
                                        *guard = Some(e);
                                    }
                                }
                                break;
                            }
                        }
                    }
                });
            }
            drop(ui_tx);

            for ev in ui_rx {
                match ev {
                    WorkerUiEvent::Log(msg) => on_progress(&msg),
                    WorkerUiEvent::Stage(st) => on_stage(st),
                }
            }
        });

        // Commit index/log mutations for any completed buckets BEFORE returning an error so
        // files already modified in-place by sibling workers are never left stale in `VerifyIndex`!
        for res in collected.into_inner().unwrap_or_default() {
            summary.delta_applied += res.delta_applied;
            summary.inplace_applied += res.inplace_applied;
            summary.inplace_cow_fallbacks += res.inplace_cow_fallbacks;
            summary.idempotent_skipped += res.idempotent_skipped;
            summary.new_written += res.new_written;
            summary.deleted += res.deleted;
            summary.fallback_seeks_total += res.fallback_seeks;
            apply_verify_index_mutations(res.index_mutations, verify_index);
        }

        if let Some(err) = first_err.into_inner().unwrap_or(None) {
            return Err(err);
        }
    }

    // Write-ahead step commit journal BEFORE mutating any version marker (`ffxivgame.ver` /
    // `LocalVersion3.xml`) so an interrupted commit or `LocalVersion3.xml` write failure always
    // rolls back to `edge.from` on retry instead of falsely reporting "already up to date".
    let prev_view = fs::read_to_string(client_root.join("game/ffxivgame.ver"))
        .ok()
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    write_pending_step_commit_journal(client_root, &prev_view, edge)?;

    // Phase B: Commit deferred version markers (`ffxivgame.ver`, `LocalVersion3.xml`) LAST,
    // strictly after 100% of all `.zip` archives' data files in this step have succeeded!
    if !marker_buckets.is_empty() {
        let (ui_tx, ui_rx) = mpsc::channel::<WorkerUiEvent>();
        let mut marker_results = Vec::with_capacity(marker_buckets.len());
        for bucket in &marker_buckets {
            let res = execute_single_target_bucket(
                0,
                bucket,
                client_root,
                opened_zips,
                &edge.to,
                policy,
                &inplace_limits,
                &inplace_budget,
                tracker,
                &ui_tx,
            )?;
            marker_results.push(res);
        }
        drop(ui_tx);
        for ev in ui_rx {
            match ev {
                WorkerUiEvent::Log(msg) => on_progress(&msg),
                WorkerUiEvent::Stage(st) => on_stage(st),
            }
        }
        for res in marker_results {
            summary.delta_applied += res.delta_applied;
            summary.inplace_applied += res.inplace_applied;
            summary.inplace_cow_fallbacks += res.inplace_cow_fallbacks;
            summary.idempotent_skipped += res.idempotent_skipped;
            summary.new_written += res.new_written;
            summary.deleted += res.deleted;
            summary.fallback_seeks_total += res.fallback_seeks;
            apply_verify_index_mutations(res.index_mutations, verify_index);
        }
    }

    Ok(summary)
}

fn verify_delta_entry_md5_ok(
    arch: &PatchZipArchive,
    zip_entry: &str,
    exp_delta_md5: &Option<String>,
) -> bool {
    let Some(ref exp_d) = *exp_delta_md5 else {
        return true;
    };
    let Ok(mut ds) = arch.open_entry_stream(zip_entry) else {
        return false;
    };
    let mut h = Md5Hasher::new();
    let mut b = vec![0u8; 64 * 1024];
    loop {
        match ds.read(&mut b) {
            Ok(0) => break,
            Ok(n) => h.update(&b[..n]),
            Err(_) => return false,
        }
    }
    h.finalize_upper_hex().eq_ignore_ascii_case(exp_d)
}

#[allow(clippy::too_many_arguments)]
fn execute_single_target_bucket(
    worker_slot: usize,
    bucket: &TargetFileBucket,
    client_root: &Path,
    opened_zips: &[(PatchZipArchive, PatchDeltaDirectManifest)],
    edge_to_v3: &str,
    policy: &IoSchedulePolicy,
    inplace_limits: &InPlaceMergeLimits,
    inplace_budget: &InPlaceMemoryBudget,
    tracker: &GlobalMergeTracker,
    ui_tx: &mpsc::Sender<WorkerUiEvent>,
) -> Result<BucketExecResult, String> {
    let mut out = BucketExecResult {
        delta_applied: 0,
        inplace_applied: 0,
        inplace_cow_fallbacks: 0,
        idempotent_skipped: 0,
        new_written: 0,
        deleted: 0,
        fallback_seeks: 0,
        index_mutations: Vec::with_capacity(bucket.ops.len()),
    };
    let target_rel = &bucket.target_rel;
    let target_full = client_root.join(target_rel);

    for op in &bucket.ops {
        match op {
            HydrateFileOp::Delta {
                zip_idx,
                zip_entry,
                exp_orig_md5,
                exp_res_md5,
                exp_delta_md5,
                est_weight,
            } => {
                let (arch, _) = &opened_zips[*zip_idx];
                let orig_mb = (*est_weight as f64) / (1024.0 * 1024.0);
                let weight = *est_weight;

                // Pre-apply crash-resume guard for `Faster` mode: if a previous interrupted run of
                // this hop already patched `target_rel` in-place, confirm `ResultMD5` and skip!
                if bucket.already_unverified_for_hop
                    && !exp_res_md5.is_empty()
                    && verify_delta_entry_md5_ok(arch, zip_entry, exp_delta_md5)
                {
                    let mut chk_buf = vec![0u8; 256 * 1024];
                    if let Ok(cur_md5) = compute_file_md5_upper(&target_full, &mut chk_buf) {
                        if cur_md5.eq_ignore_ascii_case(exp_res_md5) {
                            let _ = ui_tx.send(WorkerUiEvent::Log(format!(
                                "    ↻ 跳过已完成原地合并的文件: {target_rel}"
                            )));
                            out.idempotent_skipped += 1;
                            out.index_mutations.push(VerifyIndexMutation::Record {
                                rel_path: target_rel.clone(),
                                full_path: target_full.clone(),
                                md5_upper: cur_md5,
                            });
                            if let Some(st) = tracker.update_progress(worker_slot, 0, Some(weight)) {
                                let _ = ui_tx.send(WorkerUiEvent::Stage(st));
                            }
                            continue;
                        }
                    }
                }

                let _ = ui_tx.send(WorkerUiEvent::Log(format!(
                    "    合并 {target_rel} ({orig_mb:.1} MiB)..."
                )));

                let use_faster_inplace = policy.merge_preference.is_faster()
                    && !is_deferred_version_marker(target_rel);

                let apply_outcome: Result<AutoMergeOutcome, String> = if use_faster_inplace {
                    apply_xdelta3_auto_with_fallback(
                        &target_full,
                        || {
                            let raw_s = arch.open_entry_stream(zip_entry)?;
                            Ok(DeltaMd5CheckedReader::new(
                                raw_s,
                                exp_delta_md5.clone(),
                                target_rel,
                            ))
                        },
                        Some(exp_orig_md5.as_str()),
                        Some(exp_res_md5.as_str()),
                        policy.stream_buffer_bytes,
                        inplace_limits,
                        inplace_budget,
                        |cur_orig_bytes| {
                            if let Some(st) = tracker.update_progress(
                                worker_slot,
                                cur_orig_bytes.min(weight),
                                None,
                            ) {
                                let _ = ui_tx.send(WorkerUiEvent::Stage(st));
                            }
                        },
                    )
                } else {
                    let raw_delta_stream = arch.open_entry_stream(zip_entry)?;
                    let checked_delta = DeltaMd5CheckedReader::new(
                        raw_delta_stream,
                        exp_delta_md5.clone(),
                        target_rel,
                    );
                    let mut on_cursor = |cur_orig_bytes: u64| {
                        if let Some(st) =
                            tracker.update_progress(worker_slot, cur_orig_bytes.min(weight), None)
                        {
                            let _ = ui_tx.send(WorkerUiEvent::Stage(st));
                        }
                    };
                    let relay_dir = better_ssd_relay_dir(policy, client_root, &target_full, weight);
                    let apply_res = if let Some(relay_dir) = &relay_dir {
                        let _ = ui_tx.send(WorkerUiEvent::Log(format!(
                            "    ⇄ 单向 SSD 中转（阶段A 读 SD 写 SSD / 阶段B 写 SD）: {target_rel}"
                        )));
                        apply_xdelta3_file_1read3compute_relay_with_hook(
                            &target_full,
                            checked_delta,
                            &target_full,
                            relay_dir,
                            Some(exp_orig_md5.as_str()),
                            Some(exp_res_md5.as_str()),
                            policy.stream_buffer_bytes,
                            &mut on_cursor,
                        )
                    } else {
                        apply_xdelta3_file_1read3compute_with_hook(
                            &target_full,
                            checked_delta,
                            &target_full,
                            Some(exp_orig_md5.as_str()),
                            Some(exp_res_md5.as_str()),
                            policy.stream_buffer_bytes,
                            &mut on_cursor,
                        )
                    };
                    apply_res.map(|stats| AutoMergeOutcome::AtomicCow {
                        stats,
                        fallback_reason: None,
                    })
                };

                match apply_outcome {
                    Ok(AutoMergeOutcome::InPlaceFast(_)) => {
                        out.delta_applied += 1;
                        out.inplace_applied += 1;
                        out.index_mutations
                            .push(VerifyIndexMutation::MarkInPlaceUnverified {
                                rel_path: target_rel.clone(),
                                to_v3: edge_to_v3.to_string(),
                            });
                        if let Some(st) = tracker.update_progress(worker_slot, 0, Some(weight)) {
                            let _ = ui_tx.send(WorkerUiEvent::Stage(st));
                        }
                    }
                    Ok(AutoMergeOutcome::AtomicCow {
                        stats,
                        fallback_reason,
                    }) => {
                        out.delta_applied += 1;
                        if fallback_reason.is_some() {
                            out.inplace_cow_fallbacks += 1;
                        }
                        out.fallback_seeks += stats.fallback_seeks;
                        out.index_mutations.push(VerifyIndexMutation::Record {
                            rel_path: target_rel.clone(),
                            full_path: target_full.clone(),
                            md5_upper: stats.result_md5_upper,
                        });
                        if let Some(st) = tracker.update_progress(worker_slot, 0, Some(weight)) {
                            let _ = ui_tx.send(WorkerUiEvent::Stage(st));
                        }
                    }
                    Err(err) => {
                        // Crash-resume idempotency: if a previous interrupted run already patched
                        // this file to `ResultMD5` AND `.delta` itself is untampered, verify & skip!
                        let delta_ok = verify_delta_entry_md5_ok(arch, zip_entry, exp_delta_md5);
                        if delta_ok && !exp_res_md5.is_empty() {
                            let mut chk_buf = vec![0u8; 256 * 1024];
                            if let Ok(cur_md5) = compute_file_md5_upper(&target_full, &mut chk_buf)
                            {
                                if cur_md5.eq_ignore_ascii_case(exp_res_md5) {
                                    let _ = ui_tx.send(WorkerUiEvent::Log(format!(
                                        "    ↻ 跳过已完成合并的文件: {target_rel}"
                                    )));
                                    out.idempotent_skipped += 1;
                                    out.index_mutations.push(VerifyIndexMutation::Record {
                                        rel_path: target_rel.clone(),
                                        full_path: target_full.clone(),
                                        md5_upper: cur_md5,
                                    });
                                    if let Some(st) =
                                        tracker.update_progress(worker_slot, 0, Some(weight))
                                    {
                                        let _ = ui_tx.send(WorkerUiEvent::Stage(st));
                                    }
                                    continue;
                                }
                            }
                        }
                        let _ = tracker.update_progress(worker_slot, 0, None);
                        return Err(err);
                    }
                }
            }
            HydrateFileOp::New {
                zip_idx,
                zip_entry,
                exp_new_md5,
                est_weight,
            } => {
                let (arch, _) = &opened_zips[*zip_idx];
                let entry_stream = arch.open_entry_stream(zip_entry)?;
                let weight = *est_weight;
                let (actual_md5, written) = write_verified_new_file_with_hook(
                    entry_stream,
                    &target_full,
                    Some(exp_new_md5.as_str()),
                    policy.stream_buffer_bytes,
                    |cur_written| {
                        let cap = if weight > 0 {
                            cur_written.min(weight)
                        } else {
                            cur_written
                        };
                        if let Some(st) = tracker.update_progress(worker_slot, cap, None) {
                            let _ = ui_tx.send(WorkerUiEvent::Stage(st));
                        }
                    },
                )?;
                out.new_written += 1;
                out.index_mutations.push(VerifyIndexMutation::Record {
                    rel_path: target_rel.clone(),
                    full_path: target_full.clone(),
                    md5_upper: actual_md5,
                });
                let done_w = if weight > 0 { weight } else { written };
                if let Some(st) = tracker.update_progress(worker_slot, 0, Some(done_w)) {
                    let _ = ui_tx.send(WorkerUiEvent::Stage(st));
                }
            }
            HydrateFileOp::Empty => {
                if let Some(parent) = target_full.parent() {
                    fs::create_dir_all(parent)
                        .map_err(|e| format!("failed creating dir {}: {e}", parent.display()))?;
                }
                let (empty_md5, _) = write_verified_new_file_with_hook(
                    io::empty(),
                    &target_full,
                    None,
                    64 * 1024,
                    |_| {},
                )?;
                out.index_mutations.push(VerifyIndexMutation::Record {
                    rel_path: target_rel.clone(),
                    full_path: target_full.clone(),
                    md5_upper: empty_md5,
                });
            }
            HydrateFileOp::Delete => match fs::remove_file(&target_full) {
                Ok(()) => {
                    sync_parent_dir(&target_full);
                    out.deleted += 1;
                    out.index_mutations.push(VerifyIndexMutation::Remove {
                        rel_path: target_rel.clone(),
                    });
                }
                Err(e) if e.kind() == io::ErrorKind::NotFound => {
                    out.index_mutations.push(VerifyIndexMutation::Remove {
                        rel_path: target_rel.clone(),
                    });
                }
                Err(e) => {
                    return Err(format!(
                        "failed deleting obsolete file {}: {e}",
                        target_full.display()
                    ));
                }
            },
        }
    }

    Ok(out)
}

/// Applies a single Shengqu `.zip` patch archive onto `client_root`, deferring version marker files
/// (`game/ffxivgame.ver`, `game/LocalVersion3.xml`) until all data files succeed!
pub fn apply_patch_zip_archive<F>(
    client_root: &Path,
    zip_path: &Path,
    edge: &PatchEdge,
    policy: &IoSchedulePolicy,
    verify_index: &mut VerifyIndex,
    on_progress: &mut F,
) -> Result<PackageApplySummary, String>
where
    F: FnMut(&str),
{
    apply_patch_zip_archive_with_hook(
        client_root,
        zip_path,
        edge,
        policy,
        verify_index,
        on_progress,
        |_, _, _| {},
    )
}

/// Applies a single Shengqu `.zip` patch archive via the bucketed parallel hydration engine
/// while streaming `(processed_bytes, total_bytes, done)` to `on_merge_progress`.
pub fn apply_patch_zip_archive_with_hook<F, H>(
    client_root: &Path,
    zip_path: &Path,
    edge: &PatchEdge,
    policy: &IoSchedulePolicy,
    verify_index: &mut VerifyIndex,
    on_progress: &mut F,
    mut on_merge_progress: H,
) -> Result<PackageApplySummary, String>
where
    F: FnMut(&str),
    H: FnMut(u64, u64, bool),
{
    let root = resolve_client_root(client_root);
    let _ = recover_all_pending_inplace_journals(&root)?;

    let archive = PatchZipArchive::open(zip_path)?;
    let xml_bytes = archive.read_entry_to_vec("patch_delta_direct.dat")?;
    let xml_text = String::from_utf8_lossy(&xml_bytes);
    let manifest = parse_and_validate_patch_manifest_fail_closed(&xml_text)?;
    let (m_bytes, m_files) = estimate_manifest_merge_weight(&root, &archive, &manifest);
    let tracker = GlobalMergeTracker::new(m_bytes, m_files);
    let opened = vec![(archive, manifest)];

    let mut stage_bridge = |st: PatchStageProgress| {
        if let PatchStageProgress::Applying {
            processed_bytes,
            total_bytes,
            files_done,
            files_total,
            ..
        } = st
        {
            on_merge_progress(
                processed_bytes,
                total_bytes,
                files_total > 0 && files_done >= files_total,
            );
        }
    };

    apply_step_archives_bucketed(
        &root,
        &opened,
        edge,
        policy,
        verify_index,
        &tracker,
        on_progress,
        &mut stage_bridge,
    )
}

fn validate_safe_version_token(label: &str, val: &str) -> Result<(), String> {
    if val.trim().is_empty() || val.len() > 128 {
        return Err(format!("invalid {label} length in LocalVersion3.xml commit"));
    }
    if val
        .chars()
        .any(|c| c.is_control() || matches!(c, '"' | '\\' | '<' | '>' | '&'))
    {
        return Err(format!(
            "rejected unsafe XML/JSON characters in {label} for LocalVersion3.xml"
        ));
    }
    Ok(())
}

pub fn commit_local_version3_xml(
    xml_path: &Path,
    new_v3_ver: &str,
    new_view: &str,
) -> Result<(), String> {
    validate_safe_version_token("v3_version", new_v3_ver)?;
    validate_safe_version_token("version_view", new_view)?;
    if let Some(parent) = xml_path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("failed creating {}: {e}", parent.display()))?;
    }
    let payload = format!(
        "<?xmlversion=\"1.0\"encoding=\"utf-8\"?><Root><{CN_GAME_ZONE_CODE}>{{\"product_name\":\"{CN_GAME_ZONE_CODE}\",\"version\":{{\"v\":\"{new_v3_ver}\",\"view\":\"{new_view}\"}}}}</{CN_GAME_ZONE_CODE}></Root>"
    );
    let (mut f, tmp) = create_exclusive_patch_temp_file(xml_path)
        .map_err(|e| format!("failed creating temp LocalVersion3.xml: {e}"))?;
    let commit_res = (|| -> Result<(), String> {
        f.write_all(payload.as_bytes())
            .map_err(|e| format!("failed writing temp LocalVersion3.xml: {e}"))?;
        f.sync_all()
            .map_err(|e| format!("failed syncing temp LocalVersion3.xml: {e}"))?;
        drop(f);
        fs::rename(&tmp, xml_path)
            .map_err(|e| format!("failed committing LocalVersion3.xml: {e}"))?;
        sync_parent_dir(xml_path);
        Ok(())
    })();
    if commit_res.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    commit_res
}

/// Fetches `client_all_files_list.dat` and verifies the local client in `Fast` (`< 2s`) or `Deep` mode,
/// automatically prioritizing & reconciling `recent_unverified` entries inside `verify_index`.
pub fn verify_cn_client(
    agent: &ureq::Agent,
    client_root: &Path,
    mode: VerifyMode,
    policy: &IoSchedulePolicy,
    verify_index: &mut VerifyIndex,
) -> Result<(RemoteAllFilesManifest, VerifyReport), String> {
    verify_cn_client_with_endpoints(
        agent,
        CN_ALL_FILES_LIST_URL,
        CN_ALL_FILES_LIST_BACKUP_URL,
        client_root,
        mode,
        policy,
        verify_index,
    )
}

pub fn verify_cn_client_with_endpoints(
    agent: &ureq::Agent,
    all_files_url: &str,
    all_files_backup_url: &str,
    client_root: &Path,
    mode: VerifyMode,
    policy: &IoSchedulePolicy,
    verify_index: &mut VerifyIndex,
) -> Result<(RemoteAllFilesManifest, VerifyReport), String> {
    let root = resolve_client_root(client_root);
    let _ = recover_all_pending_inplace_journals(&root)?;
    let text = fetch_text_with_fallback(agent, all_files_url, all_files_backup_url)?;
    let remote = parse_all_files_list(&text)?;
    let report = verify_manifest_files(&root, &remote.files, mode, policy, verify_index);
    Ok((remote, report))
}

/// Phase 1 Targeted Priority Rollback Verification (`两阶段优先回溯修复` Phase 1):
/// Hashes ONLY the recently in-place-patched unverified files tracked in `verify_index` against
/// `client_all_files_list.dat`, promoting clean files to verified and surfacing damaged files in seconds.
pub fn verify_cn_recent_unverified(
    agent: &ureq::Agent,
    client_root: &Path,
    policy: &IoSchedulePolicy,
    verify_index: &mut VerifyIndex,
) -> Result<(RemoteAllFilesManifest, VerifyReport), String> {
    verify_cn_recent_unverified_with_endpoints(
        agent,
        CN_ALL_FILES_LIST_URL,
        CN_ALL_FILES_LIST_BACKUP_URL,
        client_root,
        policy,
        verify_index,
    )
}

pub fn verify_cn_recent_unverified_with_endpoints(
    agent: &ureq::Agent,
    all_files_url: &str,
    all_files_backup_url: &str,
    client_root: &Path,
    policy: &IoSchedulePolicy,
    verify_index: &mut VerifyIndex,
) -> Result<(RemoteAllFilesManifest, VerifyReport), String> {
    let root = resolve_client_root(client_root);
    let _ = recover_all_pending_inplace_journals(&root)?;
    let text = fetch_text_with_fallback(agent, all_files_url, all_files_backup_url)?;
    let remote = parse_all_files_list(&text)?;
    let report =
        verify_recent_unverified_manifest_files(&root, &remote.files, policy, verify_index);
    Ok((remote, report))
}

/// Repairs damaged or missing files identified in `report` directly from `<apppc_base_url>/<rel_path>`!
pub fn repair_cn_damaged_files<F>(
    agent: &ureq::Agent,
    client_root: &Path,
    remote: &RemoteAllFilesManifest,
    report: &VerifyReport,
    policy: &IoSchedulePolicy,
    verify_index: &mut VerifyIndex,
    on_progress: F,
) -> Result<usize, String>
where
    F: FnMut(&str),
{
    repair_cn_damaged_files_with_signer(
        agent,
        client_root,
        remote,
        report,
        policy,
        verify_index,
        None,
        on_progress,
    )
}

/// Repairs damaged or missing files, optionally using a pre-supplied [`CdnAuthSigner`],
/// atomically recording verified MD5 fingerprints in `verify_index` (and clearing `recent_unverified`).
#[allow(clippy::too_many_arguments)]
pub fn repair_cn_damaged_files_with_signer<F>(
    agent: &ureq::Agent,
    client_root: &Path,
    remote: &RemoteAllFilesManifest,
    report: &VerifyReport,
    policy: &IoSchedulePolicy,
    verify_index: &mut VerifyIndex,
    override_signer: Option<&CdnAuthSigner>,
    mut on_progress: F,
) -> Result<usize, String>
where
    F: FnMut(&str),
{
    if report.issues.is_empty() {
        return Ok(0);
    }
    let root = resolve_client_root(client_root);
    let signer = match override_signer {
        Some(s) => s.clone(),
        None => CdnAuthSigner::fetch_for_game(agent, CN_GAME_APP_ID)?,
    };
    let lookup: HashMap<&str, &ManifestFileEntry> = remote
        .files
        .iter()
        .map(|f| (f.rel_path.as_str(), f))
        .collect();

    let mut repaired = 0usize;
    for (idx, issue) in report.issues.iter().enumerate() {
        let Some(&entry) = lookup.get(issue.rel_path.as_str()) else {
            continue;
        };
        validate_safe_rel_path(&entry.rel_path)?;
        on_progress(&format!(
            "[{}/{}] 正在修复文件 {} ({} bytes)...",
            idx + 1,
            report.issues.len(),
            entry.rel_path,
            entry.size
        ));
        let raw_url = build_apppc_file_url(
            &remote.apppc_base_url,
            &remote.app_id,
            &remote.v3_version,
            &entry.rel_path,
        );
        let backup_url = derive_cn_backup_cdn_url(&raw_url);
        let dest = root.join(&entry.rel_path);
        download_signed_file_resumable(
            agent,
            &signer,
            &raw_url,
            &backup_url,
            &dest,
            Some(entry.size),
            Some(&entry.md5_upper),
            policy.stream_buffer_bytes,
        )?;
        verify_index.record_known_file(&entry.rel_path, &dest, entry.md5_upper.clone());
        repaired += 1;
    }
    Ok(repaired)
}

/// Extracts the relative path underneath `sdo/` for `791000814/8821` manifest entries
/// (supporting both `sdo/...` and `Launcher3Update/sdo/...`).
pub fn extract_sdo_subpath(rel_path: &str) -> Option<String> {
    let norm = normalize_rel_path(rel_path);
    let lower = norm.to_ascii_lowercase();
    if let Some(rest) = lower.strip_prefix("sdo/") {
        if !rest.is_empty() {
            return Some(norm[4..].to_string());
        }
    } else if let Some(idx) = lower.find("/sdo/") {
        let after = &norm[idx + 5..];
        if !after.is_empty() {
            return Some(after.to_string());
        }
    }
    None
}

/// Bootstraps Shengqu's standalone SDO login COM runtime (`sdo/sdologin/*`, ~15 MB) directly from
/// the official `791000814/8821` launcher-shell manifest into `sdo_dir` (typically `~/.sharlayan/sdo`).
///
/// Already-present files matching expected size & MD5 are skipped. Uses direct `No Auth` CDN
/// downloads first, falling back lazily to `CdnAuthSigner::fetch_launcher_shell_signers`.
pub fn bootstrap_sdo_runtime_components<F>(
    agent: &ureq::Agent,
    sdo_dir: &Path,
    mut on_progress: F,
) -> Result<usize, String>
where
    F: FnMut(&str),
{
    fs::create_dir_all(sdo_dir)
        .map_err(|e| format!("failed creating SDO runtime dir {}: {e}", sdo_dir.display()))?;

    on_progress("正在获取盛趣 SDO 登录组件清单 (791000814/8821)...");
    let manifest_text = fetch_text_with_fallback(
        agent,
        CN_PRE_ALL_FILES_LIST_URL,
        CN_PRE_ALL_FILES_LIST_BACKUP_URL,
    )?;
    let remote = parse_all_files_list(&manifest_text)?;

    let mut targets: Vec<(&ManifestFileEntry, String)> = Vec::new();
    for entry in &remote.files {
        if let Some(sub) = extract_sdo_subpath(&entry.rel_path) {
            validate_safe_rel_path(&sub)?;
            targets.push((entry, sub));
        }
    }
    if targets.is_empty() {
        return Err("791000814/8821 清单中未找到 sdo/ 登录组件条目".to_string());
    }

    let unlimited = DownloadControl::unlimited();
    let mut cached_signers: Option<Vec<CdnAuthSigner>> = None;
    let mut downloaded = 0usize;
    let mut md5_buf = vec![0u8; 256 * 1024];

    for (idx, (entry, sub_rel)) in targets.iter().enumerate() {
        let dest = sdo_dir.join(sub_rel);
        if dest.is_file() {
            if let Ok(meta) = fs::metadata(&dest) {
                if meta.len() == entry.size {
                    if let Ok(cur_md5) = compute_file_md5_upper(&dest, &mut md5_buf) {
                        if cur_md5.eq_ignore_ascii_case(&entry.md5_upper) {
                            continue;
                        }
                    }
                }
            }
        }

        on_progress(&format!(
            "[{}/{}] 正在拉取 SDO 登录组件 sdo/{sub_rel}...",
            idx + 1,
            targets.len()
        ));
        let raw_url = build_apppc_file_url(
            &remote.apppc_base_url,
            &remote.app_id,
            &remote.v3_version,
            &entry.rel_path,
        );
        let backup_url = derive_cn_backup_cdn_url(&raw_url);

        // `791000814/8821` apppc assets are typically accessible without auth; fall back to
        // `791000827` / `100001900` v3ctrl signers if the CDN requires a signature.
        let mut dl_res = download_file_resumable_with_control(
            agent,
            None,
            &raw_url,
            &backup_url,
            &dest,
            Some(entry.size),
            Some(&entry.md5_upper),
            512 * 1024,
            &unlimited,
            |_, _, _| {},
        );
        if dl_res.is_err() {
            if cached_signers.is_none() {
                cached_signers = CdnAuthSigner::fetch_launcher_shell_signers(agent).ok();
            }
            if let Some(ref signers) = cached_signers {
                for signer in signers {
                    dl_res = download_file_resumable_with_control(
                        agent,
                        Some(signer),
                        &raw_url,
                        &backup_url,
                        &dest,
                        Some(entry.size),
                        Some(&entry.md5_upper),
                        512 * 1024,
                        &unlimited,
                        |_, _, _| {},
                    );
                    if dl_res.is_ok() {
                        break;
                    }
                }
            }
        }
        dl_res?;
        downloaded += 1;
    }

    Ok(downloaded)
}

/// Zero-to-full Mainland China client installer (`100001900/8847` `client_all_files_list.dat`).
///
/// Streams every `game/*` file directly into `target_root/game/*` with:
/// - `statvfs` free-space pre-check (`remaining_bytes + 4 GiB` safety headroom),
/// - crash-resilient resume via `verify_index` + HTTP `Range` `.part` files,
/// - cooperative pause/resume & live `DownloadControl` token-bucket throttling,
/// - deferred commit of `game/ffxivgame.ver` & `game/LocalVersion3.xml` LAST.
///
/// Returns `(display_version, v3_version)` upon completion.
#[allow(clippy::too_many_arguments)]
pub fn install_cn_client_from_scratch<F, S>(
    agent: &ureq::Agent,
    target_root: &Path,
    policy: &IoSchedulePolicy,
    verify_index: &mut VerifyIndex,
    verify_index_path: Option<&Path>,
    control: &DownloadControl,
    on_progress: F,
    on_stage: S,
) -> Result<(String, String), String>
where
    F: FnMut(&str),
    S: FnMut(PatchStageProgress),
{
    install_cn_client_from_endpoints(
        agent,
        CN_ALL_FILES_LIST_URL,
        CN_ALL_FILES_LIST_BACKUP_URL,
        CN_LOCAL_VERSION3_TEMPLATE_URL,
        CN_LOCAL_VERSION3_TEMPLATE_BACKUP_URL,
        None,
        target_root,
        policy,
        verify_index,
        verify_index_path,
        control,
        on_progress,
        on_stage,
    )
}

/// Endpoint-configurable zero-to-full client installer (used by both production Shengqu CDN
/// and offline Mock V3 CDN fault-injection QA tests).
#[allow(clippy::too_many_arguments)]
pub fn install_cn_client_from_endpoints<F, S>(
    agent: &ureq::Agent,
    all_files_url: &str,
    all_files_backup_url: &str,
    local_ver_tpl_url: &str,
    local_ver_tpl_backup_url: &str,
    override_signer: Option<&CdnAuthSigner>,
    target_root: &Path,
    policy: &IoSchedulePolicy,
    verify_index: &mut VerifyIndex,
    verify_index_path: Option<&Path>,
    control: &DownloadControl,
    mut on_progress: F,
    mut on_stage: S,
) -> Result<(String, String), String>
where
    F: FnMut(&str),
    S: FnMut(PatchStageProgress),
{
    const FREE_SPACE_SAFETY_MARGIN: u64 = 4 * 1024 * 1024 * 1024; // 4 GiB headroom

    let root = resolve_client_root(target_root);
    fs::create_dir_all(root.join("game"))
        .map_err(|e| format!("failed creating install directory {}: {e}", root.display()))?;

    let prep_msg = "正在拉取国服完整客户端文件清单 (100001900/8847)...";
    on_progress(prep_msg);
    on_stage(PatchStageProgress::Preparing {
        detail: prep_msg.to_string(),
    });

    let manifest_text = fetch_text_with_fallback(agent, all_files_url, all_files_backup_url)?;
    let remote = parse_all_files_list(&manifest_text)?;
    let signer = match override_signer {
        Some(s) => s.clone(),
        None => CdnAuthSigner::fetch_for_game(agent, CN_GAME_APP_ID)?,
    };

    // Separate regular `game/*` payloads from version markers so markers are committed LAST.
    let is_install_marker = |rel: &str| {
        let lower = rel.to_ascii_lowercase();
        lower == "game/ffxivgame.ver"
            || lower == "game/localversion3.xml"
            || lower.ends_with("/ffxivgame.ver")
            || lower.ends_with("/localversion3.xml")
    };
    let mut payload_entries: Vec<&ManifestFileEntry> = Vec::new();
    let mut marker_entries: Vec<&ManifestFileEntry> = Vec::new();
    for entry in &remote.files {
        let norm = normalize_rel_path(&entry.rel_path);
        if !norm.to_ascii_lowercase().starts_with("game/") {
            continue;
        }
        validate_safe_rel_path(&norm)?;
        if is_install_marker(&norm) {
            marker_entries.push(entry);
        } else {
            payload_entries.push(entry);
        }
    }
    if payload_entries.is_empty() {
        return Err("client_all_files_list.dat 中未包含有效的 game/* 客户端文件".to_string());
    }

    on_stage(PatchStageProgress::Preparing {
        detail: "正在扫描已下载文件并检查磁盘空间...".to_string(),
    });

    let total_bytes: u64 = payload_entries
        .iter()
        .chain(marker_entries.iter())
        .map(|e| e.size)
        .sum();
    let mut already_done_bytes = 0u64;
    let mut pending_payloads: Vec<&ManifestFileEntry> = Vec::with_capacity(payload_entries.len());
    let mut chk_buf = vec![0u8; 256 * 1024];

    for entry in payload_entries {
        let dest = root.join(&entry.rel_path);
        if is_verified_on_disk(&dest, entry, verify_index, &mut chk_buf) {
            already_done_bytes = already_done_bytes.saturating_add(entry.size);
        } else {
            pending_payloads.push(entry);
        }
    }

    let remaining_bytes = total_bytes.saturating_sub(already_done_bytes);
    if let Some(free_bytes) = statvfs_free_bytes(&root) {
        let required_bytes = remaining_bytes.saturating_add(FREE_SPACE_SAFETY_MARGIN);
        if free_bytes < required_bytes {
            return Err(format!(
                "目标磁盘剩余空间不足：需要 {}（含 4 GB 缓冲），当前可用 {}",
                format_free_space_gb(required_bytes),
                format_free_space_gb(free_bytes)
            ));
        }
    }

    let mut completed_bytes = already_done_bytes;
    let mut net_transferred_bytes = 0u64;
    let mut net_transfer_elapsed = Duration::ZERO;
    let mut since_last_index_flush = 0usize;

    on_stage(PatchStageProgress::Downloading {
        downloaded_bytes: completed_bytes,
        total_bytes,
        bytes_per_sec: 0.0,
    });

    for (idx, entry) in pending_payloads.iter().enumerate() {
        let raw_url = build_apppc_file_url(
            &remote.apppc_base_url,
            &remote.app_id,
            &remote.v3_version,
            &entry.rel_path,
        );
        let backup_url = derive_cn_backup_cdn_url(&raw_url);
        let dest = root.join(&entry.rel_path);

        on_progress(&format!(
            "[{}/{}] 正在下载 {}...",
            idx + 1,
            pending_payloads.len(),
            entry.rel_path
        ));

        let base_done = completed_bytes;
        let dl_t0 = Instant::now();
        let mut file_net_bytes = 0u64;
        let prev_net_bytes = net_transferred_bytes;
        let prev_net_elapsed = net_transfer_elapsed;

        let paused_dur = download_file_resumable_with_control(
            agent,
            Some(&signer),
            &raw_url,
            &backup_url,
            &dest,
            Some(entry.size),
            Some(&entry.md5_upper),
            policy.stream_buffer_bytes,
            control,
            |cur_file_bytes, net_delta, cur_paused| {
                file_net_bytes = file_net_bytes.saturating_add(net_delta);
                let tot_net = prev_net_bytes.saturating_add(file_net_bytes);
                let active_file_dt = dl_t0.elapsed().saturating_sub(cur_paused);
                let tot_elapsed = (prev_net_elapsed + active_file_dt).as_secs_f64();
                let bps = if tot_elapsed >= 0.05 && tot_net > 0 {
                    tot_net as f64 / tot_elapsed
                } else {
                    0.0
                };
                on_stage(PatchStageProgress::Downloading {
                    downloaded_bytes: base_done.saturating_add(cur_file_bytes),
                    total_bytes,
                    bytes_per_sec: bps,
                });
            },
        )?;

        if file_net_bytes > 0 {
            net_transferred_bytes = net_transferred_bytes.saturating_add(file_net_bytes);
            net_transfer_elapsed += dl_t0.elapsed().saturating_sub(paused_dur);
        }
        completed_bytes = completed_bytes.saturating_add(entry.size);
        verify_index.record_known_file(&entry.rel_path, &dest, entry.md5_upper.clone());
        since_last_index_flush += 1;
        if since_last_index_flush >= 20 {
            if let Some(idx_path) = verify_index_path {
                let _ = verify_index.save_to(idx_path);
            }
            since_last_index_flush = 0;
        }
    }

    // Commit deferred version markers LAST (`game/ffxivgame.ver`, `game/LocalVersion3.xml`).
    on_progress("正在写入版本标记 (ffxivgame.ver / LocalVersion3.xml)...");
    for entry in &marker_entries {
        let raw_url = build_apppc_file_url(
            &remote.apppc_base_url,
            &remote.app_id,
            &remote.v3_version,
            &entry.rel_path,
        );
        let backup_url = derive_cn_backup_cdn_url(&raw_url);
        let dest = root.join(&entry.rel_path);
        let _ = download_file_resumable_with_control(
            agent,
            Some(&signer),
            &raw_url,
            &backup_url,
            &dest,
            Some(entry.size),
            Some(&entry.md5_upper),
            policy.stream_buffer_bytes,
            control,
            |_, _, _| {},
        )?;
        verify_index.record_known_file(&entry.rel_path, &dest, entry.md5_upper.clone());
    }

    // Ensure `game/LocalVersion3.xml` exists with valid zone100001900_8847_v3 version metadata.
    let local_xml_path = root.join("game/LocalVersion3.xml");
    let mut display_version = remote.v3_version.clone();
    if let Ok(xml_text) =
        fetch_text_with_fallback(agent, local_ver_tpl_url, local_ver_tpl_backup_url)
    {
        if let Ok((tpl_v3, tpl_view)) = parse_local_version_xml(&xml_text, CN_GAME_ZONE_CODE) {
            display_version = tpl_view.clone();
            if !local_xml_path.is_file() {
                commit_local_version3_xml(&local_xml_path, &tpl_v3, &tpl_view)?;
            }
        }
    }
    if !local_xml_path.is_file() {
        commit_local_version3_xml(&local_xml_path, &remote.v3_version, &display_version)?;
    }

    if let Some(idx_path) = verify_index_path {
        let _ = verify_index.save_to(idx_path);
    }

    on_stage(PatchStageProgress::Downloading {
        downloaded_bytes: total_bytes,
        total_bytes,
        bytes_per_sec: 0.0,
    });
    Ok((display_version, remote.v3_version))
}

fn is_verified_on_disk(
    dest: &Path,
    entry: &ManifestFileEntry,
    verify_index: &mut VerifyIndex,
    chk_buf: &mut [u8],
) -> bool {
    let Ok(meta) = fs::symlink_metadata(dest) else {
        return false;
    };
    if !meta.file_type().is_file() || meta.len() != entry.size {
        return false;
    }
    if let Some(cached) = verify_index.get_verified(&entry.rel_path) {
        if cached.dev == meta.dev()
            && cached.ino == meta.ino()
            && cached.size == entry.size
            && cached.mtime_sec == meta.mtime()
            && cached.mtime_nsec == meta.mtime_nsec()
            && cached.ctime_sec == meta.ctime()
            && cached.ctime_nsec == meta.ctime_nsec()
            && cached.md5_upper.eq_ignore_ascii_case(&entry.md5_upper)
        {
            return true;
        }
    }
    if let Ok(actual_md5) = compute_file_md5_upper(dest, chk_buf) {
        if actual_md5.eq_ignore_ascii_case(&entry.md5_upper) {
            verify_index.record_known_file(&entry.rel_path, dest, actual_md5);
            return true;
        }
    }
    false
}

/// Maps a primary Shengqu CDN URL strictly by host authority to its official traffic backup domain.
pub(crate) fn derive_cn_backup_cdn_url(raw_url: &str) -> String {
    let Some((scheme, after_scheme)) = raw_url.split_once("://") else {
        return raw_url.to_string();
    };
    let (authority, path_and_rest) = match after_scheme.find('/') {
        Some(idx) => (&after_scheme[..idx], &after_scheme[idx..]),
        None => (after_scheme, ""),
    };
    let mapped_host = match authority {
        "ff14.jijiagames.com" => "ff14traffic1.jijiagames.com",
        "ff.autopatch.sdo.com" => "fftraffic1.jijiagames.com",
        "v3launcher.jijiagames.com" => "v3launchertraffic1.jijiagames.com",
        _ => return raw_url.to_string(),
    };
    format!("{scheme}://{mapped_host}{path_and_rest}")
}

/// Deterministic sibling `.part` path used for resumable HTTP `Range` downloads and staging accounting.
pub(crate) fn resumable_part_path_for(dest_path: &Path) -> PathBuf {
    let mut name = OsString::from(".");
    match dest_path.file_name() {
        Some(f) => name.push(f),
        None => name.push("payload"),
    }
    name.push(".sharlayan.part");
    match dest_path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.join(name),
        _ => PathBuf::from(name),
    }
}

/// Computes Shengqu `ClientAllFilesCheck.dll`'s `apppc` single-file CDN URL:
/// `<apppc_base_url>/<parent_dir_slash><MD5_UPPER_HEX(UTF16LE("{app_id}_{v3_version}_{rel_win_path}"))>`.
pub fn build_apppc_file_url(
    apppc_base_url: &str,
    app_id: &str,
    v3_version: &str,
    rel_path_norm: &str,
) -> String {
    let norm = rel_path_norm.replace('\\', "/");
    let win_rel = norm.replace('/', "\\");
    let key_str = format!("{app_id}_{v3_version}_{win_rel}");
    let mut utf16_bytes = Vec::with_capacity(key_str.len() * 2);
    for unit in key_str.encode_utf16() {
        utf16_bytes.extend_from_slice(&unit.to_le_bytes());
    }
    let name_hash = Md5Hasher::digest_upper_hex(&utf16_bytes);
    let base = apppc_base_url.trim_end_matches('/');
    match norm.rfind('/') {
        Some(slash_idx) => format!("{base}/{}{name_hash}", &norm[..=slash_idx]),
        None => format!("{base}/{name_hash}"),
    }
}

// ============================================================================
// HTTP Helpers (Backup Host Fallback + Signed Resumable Range Download)
// ============================================================================

/// Safety cap for plain-text CDN manifests (`v2v3Check.json`, `ver2.dat`, `*_FileList.dat`).
/// Anything larger is rejected instead of being silently truncated.
const MAX_TEXT_BODY_BYTES: u64 = 10 * 1024 * 1024;
/// Safety cap for signed CDN binary payloads (signed `FileList.dat` fetches).
const MAX_SIGNED_BODY_BYTES: u64 = 16 * 1024 * 1024;

/// Reads a response body with an explicit overflow check: `cap` bytes are accepted, `cap + 1`
/// guarantees the over-cap evidence is observed and reported instead of silently truncated.
fn read_capped_body(resp: ureq::Response, cap: u64, label: &str) -> Result<Vec<u8>, String> {
    let mut buf = Vec::with_capacity(64 * 1024);
    resp.into_reader()
        .take(cap + 1)
        .read_to_end(&mut buf)
        .map_err(|e| format!("failed reading {label} response: {e}"))?;
    if buf.len() as u64 > cap {
        return Err(format!("{label} response exceeded {cap} byte safety cap"));
    }
    Ok(buf)
}

fn fetch_text_once(agent: &ureq::Agent, url: &str, label: &str) -> Result<String, String> {
    let resp = agent
        .get(url)
        .call()
        .map_err(|e| crate::auth::format_redacted_ureq_error(label, e))?;
    let raw = read_capped_body(resp, MAX_TEXT_BODY_BYTES, label)?;
    String::from_utf8(raw).map_err(|e| format!("{label} response invalid UTF-8: {e}"))
}

/// Fetches a text manifest, falling back to the official backup traffic domain on *any* failure
/// (connect/status errors, truncated reads, oversized bodies, invalid UTF-8) — a manifest that
/// cannot be consumed from the primary host must not bypass the backup host.
fn fetch_text_with_fallback(
    agent: &ureq::Agent,
    primary_url: &str,
    backup_url: &str,
) -> Result<String, String> {
    match fetch_text_once(agent, primary_url, "primary CDN") {
        Ok(text) => Ok(text),
        Err(primary_err) if !backup_url.is_empty() && backup_url != primary_url => {
            fetch_text_once(agent, backup_url, "backup CDN").map_err(|backup_err| {
                format!("primary CDN failed ({primary_err}); backup CDN failed ({backup_err})")
            })
        }
        Err(err) => Err(err),
    }
}

fn fetch_signed_bytes_with_fallback(
    agent: &ureq::Agent,
    signer: &CdnAuthSigner,
    primary_url: &str,
    backup_url: &str,
) -> Result<Vec<u8>, String> {
    let call_once = |raw_u: &str| -> Result<Vec<u8>, String> {
        let signed = signer.sign_url_now(raw_u)?;
        let mut req = agent.get(&signed.url);
        if let Some(ref r) = signed.referer {
            req = req.set("Referer", r);
        }
        let resp = req
            .call()
            .map_err(|e| crate::auth::format_redacted_ureq_error("signed CDN GET failed", e))?;
        read_capped_body(resp, MAX_SIGNED_BODY_BYTES, "signed CDN")
    };

    match call_once(primary_url) {
        Ok(b) => Ok(b),
        Err(e1) if !backup_url.is_empty() && backup_url != primary_url => {
            call_once(backup_url).map_err(|e2| format!("primary failed ({e1}); backup failed ({e2})"))
        }
        Err(e1) => Err(e1),
    }
}

#[allow(clippy::too_many_arguments)]
fn download_signed_file_resumable(
    agent: &ureq::Agent,
    signer: &CdnAuthSigner,
    primary_url: &str,
    backup_url: &str,
    dest_path: &Path,
    expected_size: Option<u64>,
    expected_md5: Option<&str>,
    stream_buf_bytes: usize,
) -> Result<(), String> {
    download_signed_file_resumable_with_hook(
        agent,
        signer,
        primary_url,
        backup_url,
        dest_path,
        expected_size,
        expected_md5,
        stream_buf_bytes,
        |_, _| {},
    )
}

#[allow(clippy::too_many_arguments)]
fn download_signed_file_resumable_with_hook<P>(
    agent: &ureq::Agent,
    signer: &CdnAuthSigner,
    primary_url: &str,
    backup_url: &str,
    dest_path: &Path,
    expected_size: Option<u64>,
    expected_md5: Option<&str>,
    stream_buf_bytes: usize,
    mut on_chunk: P,
) -> Result<(), String>
where
    P: FnMut(u64, u64),
{
    let _ = download_file_resumable_with_control(
        agent,
        Some(signer),
        primary_url,
        backup_url,
        dest_path,
        expected_size,
        expected_md5,
        stream_buf_bytes,
        &DownloadControl::unlimited(),
        |cur, delta, _| on_chunk(cur, delta),
    )?;
    Ok(())
}

/// Resumable HTTP `Range` download with optional `CdnAuthSigner`, cooperative pause/resume,
/// and live `TokenBucketLimiter` throttling. Returns total time spent paused during this file.
#[allow(clippy::too_many_arguments)]
fn download_file_resumable_with_control<P>(
    agent: &ureq::Agent,
    signer: Option<&CdnAuthSigner>,
    primary_url: &str,
    backup_url: &str,
    dest_path: &Path,
    expected_size: Option<u64>,
    expected_md5: Option<&str>,
    stream_buf_bytes: usize,
    control: &DownloadControl,
    mut on_chunk: P,
) -> Result<Duration, String>
where
    P: FnMut(u64, u64, Duration),
{
    let buf_cap = stream_buf_bytes.clamp(64 * 1024, 4 * 1024 * 1024);
    let mut total_paused = wait_while_paused(control);

    // Reuse already-downloaded file if size + MD5 already match!
    if dest_path.is_file() {
        if let Ok(meta) = fs::metadata(dest_path) {
            let size_ok = expected_size.map(|sz| meta.len() == sz).unwrap_or(true);
            if size_ok {
                if let Some(exp_md5) = expected_md5.map(str::trim).filter(|s| !s.is_empty()) {
                    let mut buf = vec![0u8; buf_cap];
                    if let Ok(cur_md5) = compute_file_md5_upper(dest_path, &mut buf) {
                        if cur_md5.eq_ignore_ascii_case(exp_md5) {
                            on_chunk(meta.len(), 0, total_paused);
                            return Ok(total_paused);
                        }
                    }
                }
            }
        }
    }

    if let Some(parent) = dest_path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("failed creating dir {}: {e}", parent.display()))?;
    }

    let part_path = resumable_part_path_for(dest_path);
    let mut existing_len = match fs::symlink_metadata(&part_path) {
        Ok(m) if m.file_type().is_file() => m.len(),
        Ok(_) => {
            let _ = fs::remove_file(&part_path);
            0
        }
        Err(_) => 0,
    };

    // Handle pre-existing `.part` files at or beyond `expected_size` before issuing any Range request
    // (avoiding HTTP 416 when an earlier run crashed right after fsyncing 100% of `.part`!).
    if let Some(exp_sz) = expected_size {
        if existing_len > exp_sz {
            let _ = fs::remove_file(&part_path);
            existing_len = 0;
        } else if existing_len == exp_sz && exp_sz > 0 {
            let md5_ok = match expected_md5.map(str::trim).filter(|s| !s.is_empty()) {
                Some(exp_md5) => {
                    let mut buf = vec![0u8; buf_cap];
                    compute_file_md5_upper(&part_path, &mut buf)
                        .map(|cur| cur.eq_ignore_ascii_case(exp_md5))
                        .unwrap_or(false)
                }
                None => false,
            };
            if md5_ok {
                fs::rename(&part_path, dest_path).map_err(|e| {
                    format!(
                        "failed committing completed part file {}: {e}",
                        dest_path.display()
                    )
                })?;
                sync_parent_dir(dest_path);
                on_chunk(exp_sz, 0, total_paused);
                return Ok(total_paused);
            }
            let _ = fs::remove_file(&part_path);
            existing_len = 0;
        }
    }

    struct RangeOpenResponse {
        status: u16,
        content_range: Option<String>,
        reader: Box<dyn Read + Send + Sync>,
    }

    enum RangeCallError {
        RangeNotSatisfiable,
        Other(String),
    }

    let try_url = |raw_u: &str, resume_from: u64| -> Result<RangeOpenResponse, RangeCallError> {
        let mut req = if let Some(s) = signer {
            let signed = s.sign_url_now(raw_u).map_err(RangeCallError::Other)?;
            let mut r = agent.get(&signed.url);
            if let Some(ref referer) = signed.referer {
                r = r.set("Referer", referer);
            }
            r
        } else {
            agent.get(raw_u)
        };
        if resume_from > 0 {
            req = req.set("Range", &format!("bytes={resume_from}-"));
        }
        let resp = req.call().map_err(|e| match e {
            ureq::Error::Status(416, _) if resume_from > 0 => RangeCallError::RangeNotSatisfiable,
            other => RangeCallError::Other(crate::auth::format_redacted_ureq_error(
                "CDN file download failed",
                other,
            )),
        })?;
        let content_range = resp.header("Content-Range").map(str::to_owned);
        Ok(RangeOpenResponse {
            status: resp.status(),
            content_range,
            reader: resp.into_reader(),
        })
    };

    let try_url_with_416_reset =
        |raw_u: &str, cur_len: &mut u64| -> Result<RangeOpenResponse, String> {
            match try_url(raw_u, *cur_len) {
                Ok(opened) => Ok(opened),
                Err(RangeCallError::RangeNotSatisfiable) => {
                    let _ = fs::remove_file(&part_path);
                    *cur_len = 0;
                    try_url(raw_u, 0).map_err(|e| match e {
                        RangeCallError::RangeNotSatisfiable => {
                            "CDN file download failed: HTTP 416".to_string()
                        }
                        RangeCallError::Other(msg) => msg,
                    })
                }
                Err(RangeCallError::Other(msg)) => Err(msg),
            }
        };

    let RangeOpenResponse {
        status,
        content_range,
        reader: mut net_reader,
    } = match try_url_with_416_reset(primary_url, &mut existing_len) {
        Ok(opened) => opened,
        Err(e1) if !backup_url.is_empty() && backup_url != primary_url => {
            try_url_with_416_reset(backup_url, &mut existing_len)
                .map_err(|e2| format!("primary download failed ({e1}); backup failed ({e2})"))?
        }
        Err(e1) => return Err(e1),
    };

    if status != 200 && status != 206 {
        return Err(format!(
            "unexpected HTTP status {status} downloading {}",
            dest_path.display()
        ));
    }
    if status == 206 {
        if existing_len == 0 {
            return Err(format!(
                "unexpected HTTP 206 Partial Content without Range request on {}",
                dest_path.display()
            ));
        }
        if let Some(ref cr) = content_range {
            let expected_prefix = format!("bytes {existing_len}-");
            if !cr.trim().to_ascii_lowercase().starts_with(&expected_prefix) {
                let _ = fs::remove_file(&part_path);
                return Err(format!(
                    "mismatched Content-Range `{cr}` (expected `{expected_prefix}*`) on {}",
                    dest_path.display()
                ));
            }
        }
    }

    let append_mode = existing_len > 0 && status == 206;
    let mut cur_file_bytes = if append_mode { existing_len } else { 0 };
    on_chunk(cur_file_bytes, 0, total_paused);

    let mut file = OpenOptions::new()
        .create(true)
        .write(true)
        .append(append_mode)
        .truncate(!append_mode)
        .open(&part_path)
        .map_err(|e| format!("failed opening part file {}: {e}", part_path.display()))?;

    let mut io_buf = vec![0u8; buf_cap];
    let mut limiter = TokenBucketLimiter::new();
    let mut last_report = Instant::now();
    let mut pending_net_delta = 0u64;
    loop {
        let p_dt = wait_while_paused(control);
        if !p_dt.is_zero() {
            total_paused += p_dt;
            last_report = Instant::now();
        }

        let live_kbps = control.speed_limit_kbps();
        let max_read = if live_kbps > 0 {
            ((live_kbps as usize).saturating_mul(1024) / 4).clamp(16 * 1024, buf_cap)
        } else {
            buf_cap
        };

        let n = net_reader
            .read(&mut io_buf[..max_read])
            .map_err(|e| format!("network read error downloading {}: {e}", dest_path.display()))?;
        if n == 0 {
            break;
        }
        file.write_all(&io_buf[..n])
            .map_err(|e| format!("disk write error on {}: {e}", part_path.display()))?;
        limiter.consume(n as u64, control);
        cur_file_bytes = cur_file_bytes.saturating_add(n as u64);
        pending_net_delta = pending_net_delta.saturating_add(n as u64);
        if last_report.elapsed() >= Duration::from_millis(120) {
            on_chunk(cur_file_bytes, pending_net_delta, total_paused);
            pending_net_delta = 0;
            last_report = Instant::now();
        }
    }
    if pending_net_delta > 0 {
        on_chunk(cur_file_bytes, pending_net_delta, total_paused);
    }
    file.sync_all()
        .map_err(|e| format!("fsync failed on {}: {e}", part_path.display()))?;
    drop(file);

    if let Some(exp_sz) = expected_size {
        let actual_sz = fs::metadata(&part_path).map(|m| m.len()).unwrap_or(0);
        if actual_sz != exp_sz {
            // Only discard `.part` if it overflowed `exp_sz`; preserve truncated `.part` (`actual_sz < exp_sz`)
            // from premature TCP FIN so the next retry resumes via HTTP 206 Range!
            if actual_sz > exp_sz {
                let _ = fs::remove_file(&part_path);
            }
            return Err(format!(
                "downloaded size mismatch on {}: expected {exp_sz}, got {actual_sz}",
                dest_path.display()
            ));
        }
    }

    if let Some(exp_md5) = expected_md5.map(str::trim).filter(|s| !s.is_empty()) {
        let actual_md5 = compute_file_md5_upper(&part_path, &mut io_buf)?;
        if !actual_md5.eq_ignore_ascii_case(exp_md5) {
            let _ = fs::remove_file(&part_path);
            return Err(format!(
                "downloaded MD5 mismatch on {}: expected {}, got {actual_md5}",
                dest_path.display(),
                exp_md5.to_ascii_uppercase()
            ));
        }
    }

    fs::rename(&part_path, dest_path)
        .map_err(|e| format!("failed committing downloaded file {}: {e}", dest_path.display()))?;
    sync_parent_dir(dest_path);
    Ok(total_paused)
}

fn join_url_path(base: &str, rel: &str) -> String {
    let b = base.trim_end_matches('/');
    let r = rel.replace('\\', "/");
    if r.starts_with('/') {
        format!("{b}{r}")
    } else {
        format!("{b}/{r}")
    }
}

fn json_val_to_u64(v: &serde_json::Value) -> Option<u64> {
    v.as_u64()
        .or_else(|| v.as_str().and_then(|s| s.trim().parse::<u64>().ok()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crc32fast::Hasher as Crc32Hasher;
    use flate2::write::DeflateEncoder;
    use flate2::Compression;
    use sharlayan_core::storage::StorageKind;

    #[test]
    fn parse_ver2_dat_tolerates_unused_max_and_back_area_fields() {
        let json = r#"{
            "baseUrl": "https://example.test/diff/",
            "backupBaseUrl": "https://backup.test/diff/",
            "areas": [{ "min": "0.0.0.19", "must": "0.0.0.30", "max": "0.0.0.40", "back": "0.0.0.35" }],
            "packages": []
        }"#;
        let manifest = parse_ver2_dat(json).expect("max/back must be tolerated");
        assert_eq!(manifest.base_url, "https://example.test/diff");
        assert_eq!(manifest.backup_base_url, "https://backup.test/diff");
        assert_eq!(manifest.min_version, "0.0.0.19");
        assert_eq!(manifest.must_version, "0.0.0.30");
        assert!(manifest.edges.is_empty());
    }

    fn build_synthetic_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut cd = Vec::new();
        for &(name, data) in entries {
            let local_off = out.len() as u32;
            let mut crc_h = Crc32Hasher::new();
            crc_h.update(data);
            let crc = crc_h.finalize();

            let mut enc = DeflateEncoder::new(Vec::new(), Compression::default());
            enc.write_all(data).unwrap();
            let comp = enc.finish().unwrap();

            let nb = name.as_bytes();
            // Local file header
            out.extend_from_slice(b"PK\x03\x04");
            out.extend_from_slice(&20u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&8u16.to_le_bytes()); // Deflate
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&crc.to_le_bytes());
            out.extend_from_slice(&(comp.len() as u32).to_le_bytes());
            out.extend_from_slice(&(data.len() as u32).to_le_bytes());
            out.extend_from_slice(&(nb.len() as u16).to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(nb);
            out.extend_from_slice(&comp);

            // Central directory header
            cd.extend_from_slice(b"PK\x01\x02");
            cd.extend_from_slice(&20u16.to_le_bytes());
            cd.extend_from_slice(&20u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&8u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&crc.to_le_bytes());
            cd.extend_from_slice(&(comp.len() as u32).to_le_bytes());
            cd.extend_from_slice(&(data.len() as u32).to_le_bytes());
            cd.extend_from_slice(&(nb.len() as u16).to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u32.to_le_bytes());
            cd.extend_from_slice(&local_off.to_le_bytes());
            cd.extend_from_slice(nb);
        }

        let cd_off = out.len() as u32;
        out.extend_from_slice(&cd);
        out.extend_from_slice(b"PK\x05\x06");
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        out.extend_from_slice(&(cd.len() as u32).to_le_bytes());
        out.extend_from_slice(&cd_off.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out
    }

    #[test]
    fn applies_end_to_end_patch_zip_with_1read3compute_and_idempotent_crash_recovery() {
        let dir = PathBuf::from("/tmp/sharlayan-cn-updater-e2e");
        let _ = fs::remove_dir_all(&dir);
        let client_root = dir.join("FF14");
        fs::create_dir_all(client_root.join("game")).unwrap();

        let old_ver = b"2026.10.06.0000.0000";
        let new_ver = b"2026.11.03.0000.0000";
        // Real 27-byte xdelta3 delta from CN 0.0.0.30 -> 0.0.0.31
        let real_ver_delta: [u8; 27] = [
            0xd6, 0xc3, 0xc4, 0x00, 0x00, 0x05, 0x14, 0x00, 0x12, 0x14, 0x00, 0x04, 0x03, 0x02,
            0x28, 0x0c, 0x03, 0xc8, 0x31, 0x2e, 0x30, 0x33, 0x16, 0x05, 0x1a, 0x00, 0x0a,
        ];
        let new_asset = b"brand_new_sqpack_payload";

        fs::write(client_root.join("game/ffxivgame.ver"), old_ver).unwrap();
        fs::write(client_root.join("game/obsolete.tmp"), b"old").unwrap();

        let xml = format!(
            r#"<XMLROOT>
<NewPathInfo><NewPathSubItem Key="game\new_asset.dat" Value="Pkg\game\new_asset.dat"/></NewPathInfo>
<NewMD5Info><NewMD5SubItem Key="game\new_asset.dat" Value="{}"/></NewMD5Info>
<DeltaPathInfo><DeltaPathSubItem Key="game\ffxivgame.ver" Value="Pkg\game\ffxivgame.ver.delta"/></DeltaPathInfo>
<OriginMD5Info><OriginMD5SubItem Key="game\ffxivgame.ver" Value="{}"/></OriginMD5Info>
<ResultMD5Info><ResultMD5SubItem Key="game\ffxivgame.ver" Value="{}"/></ResultMD5Info>
<DelPathInfo><DelPathSubItem Key="game\obsolete.tmp" Value="game\obsolete.tmp"/></DelPathInfo>
</XMLROOT>"#,
            Md5Hasher::digest_upper_hex(new_asset),
            Md5Hasher::digest_upper_hex(old_ver),
            Md5Hasher::digest_upper_hex(new_ver),
        );

        let zip_bytes = build_synthetic_zip(&[
            ("patch_delta_direct.dat", xml.as_bytes()),
            ("Pkg\\game\\ffxivgame.ver.delta", &real_ver_delta),
            ("Pkg\\game\\new_asset.dat", new_asset),
        ]);
        let zip_path = dir.join("100001900_0.0.0.30-0.0.0.31.zip");
        fs::write(&zip_path, zip_bytes).unwrap();

        let edge = PatchEdge {
            name: "patch-30-31".into(),
            from: "0.0.0.30".into(),
            to: "0.0.0.31".into(),
            version_view: "2026.11.03.0000.0000_7.58".into(),
            file_list_url: String::new(),
            md5: String::new(),
        };
        let policy =
            IoSchedulePolicy::from_storage_kind(StorageKind::RemovableFlash, &client_root, 8);
        let mut v_idx = VerifyIndex::default();

        let sum1 =
            apply_patch_zip_archive(&client_root, &zip_path, &edge, &policy, &mut v_idx, &mut |_| {})
                .unwrap();
        assert_eq!(sum1.delta_applied, 1);
        assert_eq!(sum1.new_written, 1);
        assert_eq!(sum1.deleted, 1);
        assert_eq!(sum1.fallback_seeks_total, 0);
        assert_eq!(
            fs::read(client_root.join("game/ffxivgame.ver")).unwrap(),
            new_ver
        );
        assert!(!client_root.join("game/obsolete.tmp").exists());

        // Simulate interrupted crash-resume by re-applying the same zip onto already-patched files!
        let sum2 =
            apply_patch_zip_archive(&client_root, &zip_path, &edge, &policy, &mut v_idx, &mut |_| {})
                .unwrap();
        assert_eq!(sum2.idempotent_skipped, 1);

        commit_local_version3_xml(
            &client_root.join("game/LocalVersion3.xml"),
            &edge.to,
            &edge.version_view,
        )
        .unwrap();
        let ver_after = CnSdoProvider
            .read_local_version(&client_root.join("game"))
            .unwrap();
        assert_eq!(ver_after.internal_version, "0.0.0.31");
        assert_eq!(ver_after.display_version, "2026.11.03.0000.0000_7.58");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn parses_all_files_list_and_blocks_path_traversal() {
        let sample = "https://ff14.jijiagames.com/v3client/build/100001900/8847/apppc/1179|100001900|0.0.0.31\r\ngame\\ffxiv_dx11.exe|51961600|B5D62F5C56F87CDCE03B875469C0144B\r\n";
        let parsed = parse_all_files_list(sample).unwrap();
        assert_eq!(parsed.v3_version, "0.0.0.31");
        assert_eq!(parsed.files.len(), 1);
        assert_eq!(parsed.files[0].rel_path, "game/ffxiv_dx11.exe");

        let traversal_list = "https://ff14.jijiagames.com/v3client/build/100001900/8847/apppc/1179|100001900|0.0.0.31\r\n..\\outside.dll|128|B5D62F5C56F87CDCE03B875469C0144B\r\n";
        assert!(
            parse_all_files_list(traversal_list).is_err(),
            "parse_all_files_list must reject .. path traversal!"
        );

        let traversal_xml = r#"<XMLROOT><NewPathInfo><NewPathSubItem Key="..\evil.dll" Value="Pkg\evil.dll"/></NewPathInfo></XMLROOT>"#;
        assert!(parse_patch_delta_direct_xml(traversal_xml).is_err());

        // Fail-closed MD5 check: missing NewMD5Info or missing OriginMD5Info/ResultMD5Info must fail
        let missing_new_md5_xml =
            r#"<XMLROOT><NewPathInfo><NewPathSubItem Key="game\a.dat" Value="Pkg\game\a.dat"/></NewPathInfo></XMLROOT>"#;
        assert!(parse_and_validate_patch_manifest_fail_closed(missing_new_md5_xml).is_err());
        let missing_delta_md5_xml =
            r#"<XMLROOT><DeltaPathInfo><DeltaPathSubItem Key="game\a.dat" Value="Pkg\game\a.dat.delta"/></DeltaPathInfo></XMLROOT>"#;
        assert!(parse_and_validate_patch_manifest_fail_closed(missing_delta_md5_xml).is_err());

        let m_def_url = build_apppc_file_url(
            "https://ff.autopatch.sdo.com/v3launcher/build/791000814/8821/apppc/1208",
            "791000814",
            "0.0.0.31",
            "Launcher3Update/LauncherSkin3.0/images/m_def.jpg",
        );
        assert_eq!(
            m_def_url,
            "https://ff.autopatch.sdo.com/v3launcher/build/791000814/8821/apppc/1208/Launcher3Update/LauncherSkin3.0/images/469CA645BB9684A80E89DFBAE0A1EBC5"
        );
        assert_eq!(
            derive_cn_backup_cdn_url(&m_def_url),
            "https://fftraffic1.jijiagames.com/v3launcher/build/791000814/8821/apppc/1208/Launcher3Update/LauncherSkin3.0/images/469CA645BB9684A80E89DFBAE0A1EBC5"
        );
        // Host-scoped mapping must never rewrite substrings appearing in URL paths!
        assert_eq!(
            derive_cn_backup_cdn_url("https://example.invalid/mirror/ff.autopatch.sdo.com/file.dat"),
            "https://example.invalid/mirror/ff.autopatch.sdo.com/file.dat"
        );
    }

    #[test]
    fn cdn_reads_reject_over_cap_bodies_and_fall_back_on_read_errors() {
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let oversize_text = vec![b'a'; (MAX_TEXT_BODY_BYTES + 1) as usize];
        let oversize_signed = vec![b'b'; (MAX_SIGNED_BODY_BYTES + 1) as usize];

        let srv = thread::spawn(move || {
            // Request order: malformed chunked (no backup), malformed chunked + backup,
            // oversize text + backup, oversize text without backup, oversize signed without backup.
            for _ in 0..7 {
                let (mut s, _) = listener.accept().unwrap();
                let mut req_buf = [0u8; 2048];
                let n = io::Read::read(&mut s, &mut req_buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&req_buf[..n]);
                let raw_path = req
                    .lines()
                    .next()
                    .and_then(|l| l.split_whitespace().nth(1))
                    .unwrap_or("/");
                let clean_path = raw_path.split('?').next().unwrap_or(raw_path);
                match clean_path {
                    "/malformed-chunked" => {
                        let _ = io::Write::write_all(
                            &mut s,
                            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\nZZZ\r\n",
                        );
                    }
                    "/oversize-text" => {
                        let hdr = format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            oversize_text.len()
                        );
                        let _ = io::Write::write_all(&mut s, hdr.as_bytes());
                        let _ = io::Write::write_all(&mut s, &oversize_text);
                    }
                    p if p == "/oversize-signed"
                        || p.ends_with("/oversize-signed")
                        || p.starts_with("/oversize-signed?") =>
                    {
                        let hdr = format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            oversize_signed.len()
                        );
                        let _ = io::Write::write_all(&mut s, hdr.as_bytes());
                        let _ = io::Write::write_all(&mut s, &oversize_signed);
                    }
                    "/ok-text" => {
                        let body = b"backup-manifest";
                        let hdr = format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            body.len()
                        );
                        let _ = io::Write::write_all(&mut s, hdr.as_bytes());
                        let _ = io::Write::write_all(&mut s, body);
                    }
                    other => panic!("unexpected request path {other}"),
                }
            }
        });

        let agent = build_patch_http_agent();
        let ok_url = format!("{origin}/ok-text");
        let malformed_url = format!("{origin}/malformed-chunked");

        // Prove the malformed chunked body fails inside the body read (after headers parse OK),
        // so the next assertion exercises the read-error -> backup fallback path, not a connect error.
        let err = fetch_text_with_fallback(&agent, &malformed_url, "")
            .expect_err("malformed chunked body must fail");
        assert!(
            err.contains("failed reading primary CDN response"),
            "unexpected error: {err}"
        );

        // A body read error on the primary host must try the official backup traffic domain.
        let text = fetch_text_with_fallback(&agent, &malformed_url, &ok_url)
            .expect("primary body read error must fall back to the backup host");
        assert_eq!(text, "backup-manifest");

        // An over-cap body must not be silently truncated: consume the backup host instead.
        let oversize_url = format!("{origin}/oversize-text");
        let text = fetch_text_with_fallback(&agent, &oversize_url, &ok_url)
            .expect("over-cap primary manifest must fall back to the backup host");
        assert_eq!(text, "backup-manifest");

        // Without a usable backup the over-cap manifest must surface an explicit error.
        let err = fetch_text_with_fallback(&agent, &oversize_url, "")
            .expect_err("over-cap manifest without backup must fail, not truncate");
        assert!(err.contains("safety cap"), "unexpected error: {err}");

        // The signed FileList fetch shares the same over-cap guarantee.
        let signer = CdnAuthSigner::new_for_testing(2, "0123456789abcdefFEDCBA9876543210", "");
        let err = fetch_signed_bytes_with_fallback(
            &agent,
            &signer,
            &format!("{origin}/oversize-signed"),
            "",
        )
        .expect_err("over-cap signed body must fail, not truncate");
        assert!(err.contains("safety cap"), "unexpected error: {err}");

        let _ = srv.join();
    }

    #[test]
    fn formats_figma_download_status_with_hours_minutes_seconds() {
        const GIB: u64 = 1024 * 1024 * 1024;
        const MIB: u64 = 1024 * 1024;
        // 48 GiB remaining divided by 3929s -> exact "92 GB / 140 GB - 1h 05m 29s"
        let rem_bytes = (140 - 92) * GIB;
        let bps = (rem_bytes as f64) / 3929.0;
        assert_eq!(
            format_patch_download_status(92 * GIB, 140 * GIB, bps),
            "92 GB / 140 GB - 1h 05m 29s"
        );
        assert_eq!(
            format_patch_download_status(185 * MIB, 420 * MIB, (235 * MIB) as f64 / 12.0),
            "185 MB / 420 MB - 12s"
        );
        assert_eq!(
            format_patch_apply_status(200 * MIB, 500 * MIB, 2, 5, (300 * MIB) as f64 / 10.0),
            "合并中 200 MB / 500 MB - 10s"
        );
        assert_eq!(format_patch_apply_status(0, 0, 3, 7, 0.0), "合并中 3 / 7");
    }

    #[test]
    fn heals_poisoned_shortcut_client_root_and_reads_engine_ver_fallback() {
        let base = PathBuf::from(format!("/tmp/sharlayan-discover-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);

        // 1. Real Shengqu installation inside `cfg_compat_data/pfx/drive_c/Program Files/...`
        let real_cd = base.join("real-ff14-prefix");
        let real_root = real_cd.join("pfx/drive_c/Program Files/上海数龙科技有限公司/最终幻想XIV");
        fs::create_dir_all(real_root.join("game")).unwrap();
        fs::write(real_root.join("game/ffxivgame.ver"), "2026.11.25.0000.0000\n").unwrap();

        // 2. Empty Steam Non-Steam shortcut `STEAM_COMPAT_DATA_PATH` (`compatdata/3999999999`)
        let empty_shortcut_cd = base.join("Steam/steamapps/compatdata/3999999999");
        let poisoned_root = empty_shortcut_cd.join("pfx/drive_c/FF14");
        fs::create_dir_all(&empty_shortcut_cd).unwrap();

        let resolved = discover_cn_client_root(
            None,
            None,
            Some(&poisoned_root),
            Some(&real_cd),
            Some(&empty_shortcut_cd),
        )
        .expect("should heal poisoned game_root_path using real compat_data_path");
        assert_eq!(resolved, real_root);

        // `LocalVersion3.xml` absent -> falls back to `game/ffxivgame.ver`
        let (bin_ver, full_ver) =
            read_local_binary_version_summary(&resolved).expect("engine version fallback");
        assert_eq!(bin_ver, "2026.11.25.0000.0000");
        assert_eq!(full_ver, "2026.11.25.0000.0000");

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn preserves_symlinked_client_root_containing_shell_local_version3_xml() {
        let base = PathBuf::from(format!(
            "/tmp/sharlayan-symlink-root-test-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&base);

        // External full CN V3 installation containing BOTH root shell `LocalVersion3.xml`
        // (`zone791000814_8821_v3`) and `game/LocalVersion3.xml` (`zone100001900_8847_v3`)
        let external_inst = base.join("external-storage/FF14-CN-Instance");
        fs::create_dir_all(external_inst.join("game")).unwrap();
        fs::create_dir_all(external_inst.join("sdo/sdologin")).unwrap();
        fs::write(
            external_inst.join("LocalVersion3.xml"),
            r#"<?xmlversion="1.0"encoding="utf-8"?><Root><zone791000814_8821_v3>{"product_name":"zone791000814_8821_v3","version":{"v":"0.0.0.12","view":"3.0.1.2"}}</zone791000814_8821_v3></Root>"#,
        )
        .unwrap();
        fs::write(
            external_inst.join("game/LocalVersion3.xml"),
            r#"<?xmlversion="1.0"encoding="utf-8"?><Root><zone100001900_8847_v3>{"product_name":"zone100001900_8847_v3","version":{"v":"0.0.0.31","view":"2026.11.25.0000.0000_7.58"}}</zone100001900_8847_v3></Root>"#,
        )
        .unwrap();

        // Proton prefix symlinking `drive_c/FF14 -> external_inst`
        let compat_data = base.join("compatdata");
        let drive_c = compat_data.join("pfx/drive_c");
        fs::create_dir_all(&drive_c).unwrap();
        let symlink_ff14 = drive_c.join("FF14");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&external_inst, &symlink_ff14).unwrap();

        let resolved = discover_cn_client_root(
            None,
            None,
            Some(&symlink_ff14),
            Some(&compat_data),
            None,
        )
        .expect("should resolve symlinked drive_c/FF14 without stripping to drive_c");
        assert_eq!(resolved, symlink_ff14);
        assert!(is_valid_cn_client_root(&resolved));

        let (bin_ver, full_ver) =
            read_local_binary_version_summary(&resolved).expect("reads game LocalVersion3.xml");
        assert_eq!(bin_ver, "2026.11.25.0000.0000_7.58");
        assert_eq!(full_ver, "2026.11.25.0000.0000_7.58 (0.0.0.31)");

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn interrupted_fresh_install_without_version_markers_is_not_treated_as_installed() {
        let base = env::temp_dir().join(format!(
            "sharlayan-partial-install-test-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&base);
        let game = base.join("game");
        fs::create_dir_all(&game).unwrap();
        // Partial fresh install: executable landed, but version markers are not written yet.
        fs::write(game.join("ffxiv_dx11.exe"), b"MZ").unwrap();
        assert!(
            !is_valid_cn_client_root(&base),
            "partial fresh install without LocalVersion3.xml/ffxivgame.ver must resume full install"
        );
        // Once either version marker is written, it becomes a valid updatable client root.
        fs::write(game.join("ffxivgame.ver"), b"2026.11.25.0000.0000").unwrap();
        assert!(is_valid_cn_client_root(&base));
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn extracts_sdo_runtime_subpaths_from_pre_manifest() {
        assert_eq!(
            extract_sdo_subpath("sdo\\sdologin\\SdoLoginComServer.exe").as_deref(),
            Some("sdologin/SdoLoginComServer.exe")
        );
        assert_eq!(
            extract_sdo_subpath("Launcher3Update/sdo/sdologin/sdologin.dll").as_deref(),
            Some("sdologin/sdologin.dll")
        );
        assert_eq!(extract_sdo_subpath("FFXIVBootV3.exe"), None);
        assert_eq!(extract_sdo_subpath("game/ffxiv_dx11.exe"), None);
    }

    #[test]
    fn download_control_and_token_bucket_limiter_respect_dynamic_limits() {
        let ctrl = DownloadControl::new(0);
        assert!(!ctrl.is_paused());
        assert_eq!(ctrl.speed_limit_kbps(), 0);

        let mut limiter = TokenBucketLimiter::new();
        let t0 = Instant::now();
        limiter.consume(256 * 1024, &ctrl);
        assert!(t0.elapsed() < Duration::from_millis(50));

        // 1000 KiB/s cap: consuming 200 KiB after 0 burst should throttle noticeably (>= 100ms)
        ctrl.set_speed_limit_kbps(1000);
        let t1 = Instant::now();
        limiter.consume(200 * 1024, &ctrl);
        assert!(t1.elapsed() >= Duration::from_millis(80));
    }

    #[test]
    fn multi_zip_step_defers_ffxivgame_ver_across_archives_and_hydrates_in_parallel_monotonically() {
        let dir = PathBuf::from(format!(
            "/tmp/sharlayan-multizip-parallel-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        let client_root = dir.join("FF14");
        fs::create_dir_all(client_root.join("game")).unwrap();

        let old_ver = b"2026.10.06.0000.0000";
        let new_ver = b"2026.11.03.0000.0000";
        let real_ver_delta: [u8; 27] = [
            0xd6, 0xc3, 0xc4, 0x00, 0x00, 0x05, 0x14, 0x00, 0x12, 0x14, 0x00, 0x04, 0x03, 0x02,
            0x28, 0x0c, 0x03, 0xc8, 0x31, 0x2e, 0x30, 0x33, 0x16, 0x05, 0x1a, 0x00, 0x0a,
        ];
        fs::write(client_root.join("game/ffxivgame.ver"), old_ver).unwrap();

        // ZIP 1 carries `game/ffxivgame.ver` + 3 new data files + DeltaMD5Info
        let f1 = vec![0x11u8; 32 * 1024];
        let f2 = vec![0x22u8; 48 * 1024];
        let f3 = vec![0x33u8; 64 * 1024];
        let xml1 = format!(
            r#"<XMLROOT>
<DeltaPathInfo><DeltaPathSubItem Key="game\ffxivgame.ver" Value="Pkg\game\ffxivgame.ver.delta"/></DeltaPathInfo>
<DeltaMD5Info><DeltaMD5SubItem Key="game\ffxivgame.ver" Value="{}"/></DeltaMD5Info>
<OriginMD5Info><OriginMD5SubItem Key="game\ffxivgame.ver" Value="{}"/></OriginMD5Info>
<ResultMD5Info><ResultMD5SubItem Key="game\ffxivgame.ver" Value="{}"/></ResultMD5Info>
<NewPathInfo>
  <NewPathSubItem Key="game\p1.dat" Value="Pkg\game\p1.dat"/>
  <NewPathSubItem Key="game\p2.dat" Value="Pkg\game\p2.dat"/>
  <NewPathSubItem Key="game\p3.dat" Value="Pkg\game\p3.dat"/>
</NewPathInfo>
<NewMD5Info>
  <NewMD5SubItem Key="game\p1.dat" Value="{}"/>
  <NewMD5SubItem Key="game\p2.dat" Value="{}"/>
  <NewMD5SubItem Key="game\p3.dat" Value="{}"/>
</NewMD5Info>
</XMLROOT>"#,
            Md5Hasher::digest_upper_hex(&real_ver_delta),
            Md5Hasher::digest_upper_hex(old_ver),
            Md5Hasher::digest_upper_hex(new_ver),
            Md5Hasher::digest_upper_hex(&f1),
            Md5Hasher::digest_upper_hex(&f2),
            Md5Hasher::digest_upper_hex(&f3),
        );
        let zip1_path = dir.join("part1.zip");
        fs::write(
            &zip1_path,
            build_synthetic_zip(&[
                ("patch_delta_direct.dat", xml1.as_bytes()),
                ("Pkg\\game\\ffxivgame.ver.delta", &real_ver_delta),
                ("Pkg\\game\\p1.dat", &f1),
                ("Pkg\\game\\p2.dat", &f2),
                ("Pkg\\game\\p3.dat", &f3),
            ]),
        )
        .unwrap();

        // ZIP 2 initially has a corrupted MD5 so the multi-ZIP step fails AFTER ZIP 1's data files!
        let f4 = vec![0x44u8; 40 * 1024];
        let f5 = vec![0x55u8; 56 * 1024];
        let xml2_bad = format!(
            r#"<XMLROOT>
<NewPathInfo>
  <NewPathSubItem Key="game\p4.dat" Value="Pkg\game\p4.dat"/>
  <NewPathSubItem Key="game\p5.dat" Value="Pkg\game\p5.dat"/>
</NewPathInfo>
<NewMD5Info>
  <NewMD5SubItem Key="game\p4.dat" Value="{}"/>
  <NewMD5SubItem Key="game\p5.dat" Value="00000000000000000000000000000000"/>
</NewMD5Info>
</XMLROOT>"#,
            Md5Hasher::digest_upper_hex(&f4),
        );
        let zip2_bad_path = dir.join("part2_bad.zip");
        fs::write(
            &zip2_bad_path,
            build_synthetic_zip(&[
                ("patch_delta_direct.dat", xml2_bad.as_bytes()),
                ("Pkg\\game\\p4.dat", &f4),
                ("Pkg\\game\\p5.dat", &f5),
            ]),
        )
        .unwrap();

        let edge = PatchEdge {
            name: "multizip-30-31".into(),
            from: "0.0.0.30".into(),
            to: "0.0.0.31".into(),
            version_view: "2026.11.03.0000.0000_7.58".into(),
            file_list_url: String::new(),
            md5: String::new(),
        };
        let nvme_policy = IoSchedulePolicy::from_storage_kind(StorageKind::NvmeSsd, &client_root, 8);
        assert_eq!(effective_merge_concurrency(&nvme_policy), 4);
        let mut v_idx = VerifyIndex::default();

        // Open both ZIPs for attempt 1 (must fail on `p5.dat` MD5 mismatch AND leave `ffxivgame.ver` at `old_ver`!)
        let open_pair = |p1: &Path, p2: &Path| {
            [p1, p2]
                .into_iter()
                .map(|zp| {
                    let a = PatchZipArchive::open(zp).unwrap();
                    let xb = a.read_entry_to_vec("patch_delta_direct.dat").unwrap();
                    let m = parse_and_validate_patch_manifest_fail_closed(
                        &String::from_utf8_lossy(&xb),
                    )
                    .unwrap();
                    (a, m)
                })
                .collect::<Vec<_>>()
        };

        let opened_bad = open_pair(&zip1_path, &zip2_bad_path);
        let tracker_bad = GlobalMergeTracker::new(240 * 1024, 6);
        let res_bad = apply_step_archives_bucketed(
            &client_root,
            &opened_bad,
            &edge,
            &nvme_policy,
            &mut v_idx,
            &tracker_bad,
            &mut |_| {},
            &mut |_| {},
        );
        assert!(res_bad.is_err(), "corrupted ZIP 2 must fail step");
        assert_eq!(
            fs::read(client_root.join("game/ffxivgame.ver")).unwrap(),
            old_ver,
            "P1-2 regression: ZIP 1 must NOT advance ffxivgame.ver when ZIP 2 fails!"
        );

        // Attempt 2: valid ZIP 2 -> 4-worker parallel NVMe hydration succeeds with monotonic progress!
        let xml2_good = format!(
            r#"<XMLROOT>
<NewPathInfo>
  <NewPathSubItem Key="game\p4.dat" Value="Pkg\game\p4.dat"/>
  <NewPathSubItem Key="game\p5.dat" Value="Pkg\game\p5.dat"/>
</NewPathInfo>
<NewMD5Info>
  <NewMD5SubItem Key="game\p4.dat" Value="{}"/>
  <NewMD5SubItem Key="game\p5.dat" Value="{}"/>
</NewMD5Info>
</XMLROOT>"#,
            Md5Hasher::digest_upper_hex(&f4),
            Md5Hasher::digest_upper_hex(&f5),
        );
        let zip2_good_path = dir.join("part2_good.zip");
        fs::write(
            &zip2_good_path,
            build_synthetic_zip(&[
                ("patch_delta_direct.dat", xml2_good.as_bytes()),
                ("Pkg\\game\\p4.dat", &f4),
                ("Pkg\\game\\p5.dat", &f5),
            ]),
        )
        .unwrap();

        let opened_good = open_pair(&zip1_path, &zip2_good_path);
        let total_w: u64 = opened_good
            .iter()
            .map(|(a, m)| estimate_manifest_merge_weight(&client_root, a, m).0)
            .sum();
        let tracker_good = GlobalMergeTracker::new(total_w, 6);
        let mut observed_bytes = Vec::new();
        let sum_good = apply_step_archives_bucketed(
            &client_root,
            &opened_good,
            &edge,
            &nvme_policy,
            &mut v_idx,
            &tracker_good,
            &mut |_| {},
            &mut |st| {
                if let PatchStageProgress::Applying {
                    processed_bytes, ..
                } = st
                {
                    observed_bytes.push(processed_bytes);
                }
            },
        )
        .unwrap();

        assert_eq!(sum_good.delta_applied, 1);
        assert_eq!(sum_good.new_written, 5);
        assert_eq!(
            fs::read(client_root.join("game/ffxivgame.ver")).unwrap(),
            new_ver
        );
        for win in observed_bytes.windows(2) {
            assert!(
                win[1] >= win[0],
                "parallel hydration progress dipped backward: {} -> {}",
                win[0],
                win[1]
            );
        }
        assert_eq!(observed_bytes.last().copied(), Some(total_w));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn xml_commit_failure_after_ffxivgame_ver_write_never_skips_hop_and_replays_idempotently() {
        use std::net::TcpListener;
        use std::sync::atomic::{AtomicBool, Ordering};

        let dir = PathBuf::from(format!(
            "/tmp/sharlayan-tx-journal-fault-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        let client_root = dir.join("FF14");
        fs::create_dir_all(client_root.join("game")).unwrap();

        let v0_view = "2026.10.06.0000.0000";
        let v1_view = "2026.11.03.0000.0000";
        let real_ver_delta: [u8; 27] = [
            0xd6, 0xc3, 0xc4, 0x00, 0x00, 0x05, 0x14, 0x00, 0x12, 0x14, 0x00, 0x04, 0x03, 0x02,
            0x28, 0x0c, 0x03, 0xc8, 0x31, 0x2e, 0x30, 0x33, 0x16, 0x05, 0x1a, 0x00, 0x0a,
        ];
        fs::write(client_root.join("game/ffxivgame.ver"), v0_view).unwrap();
        fs::write(client_root.join("game/tx_delta.dat"), v0_view).unwrap();
        commit_local_version3_xml(&client_root.join("game/LocalVersion3.xml"), "1.0.0.0", v0_view)
            .unwrap();

        let payload_data = b"TRANSACTIONAL_DATA_PAYLOAD_V1".to_vec();
        let old_ver_bytes = v0_view.as_bytes();
        let new_ver_bytes = v1_view.as_bytes().to_vec();
        let orig_md5 = Md5Hasher::digest_upper_hex(old_ver_bytes);
        let res_md5 = Md5Hasher::digest_upper_hex(&new_ver_bytes);
        let delta_md5 = Md5Hasher::digest_upper_hex(&real_ver_delta);
        let patch_xml = format!(
            r#"<XMLROOT>
<NewPathInfo>
  <NewPathSubItem Key="game\tx_data.dat" Value="Pkg\game\tx_data.dat"/>
</NewPathInfo>
<NewMD5Info>
  <NewMD5SubItem Key="game\tx_data.dat" Value="{}"/>
</NewMD5Info>
<DeltaPathInfo>
  <DeltaPathSubItem Key="game\tx_delta.dat" Value="Pkg\game\ver.delta"/>
  <DeltaPathSubItem Key="game\ffxivgame.ver" Value="Pkg\game\ver.delta"/>
</DeltaPathInfo>
<DeltaMD5Info>
  <DeltaMD5SubItem Key="game\tx_delta.dat" Value="{delta_md5}"/>
  <DeltaMD5SubItem Key="game\ffxivgame.ver" Value="{delta_md5}"/>
</DeltaMD5Info>
<OriginMD5Info>
  <OriginMD5SubItem Key="game\tx_delta.dat" Value="{orig_md5}"/>
  <OriginMD5SubItem Key="game\ffxivgame.ver" Value="{orig_md5}"/>
</OriginMD5Info>
<ResultMD5Info>
  <ResultMD5SubItem Key="game\tx_delta.dat" Value="{res_md5}"/>
  <ResultMD5SubItem Key="game\ffxivgame.ver" Value="{res_md5}"/>
</ResultMD5Info>
</XMLROOT>"#,
            Md5Hasher::digest_upper_hex(&payload_data),
        );
        let zip_bytes = build_synthetic_zip(&[
            ("patch_delta_direct.dat", patch_xml.as_bytes()),
            ("Pkg\\game\\tx_data.dat", &payload_data),
            ("Pkg\\game\\ver.delta", &real_ver_delta),
        ]);
        let zip_md5 = Md5Hasher::digest_upper_hex(&zip_bytes);

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let origin = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());

        let v2v3_json = serde_json::json!({
            v0_view: { "v": "1.0.0.0", "view": v0_view },
            v1_view: { "v": "1.0.0.1", "view": v1_view }
        })
        .to_string()
        .into_bytes();

        let fl_hop1 = serde_json::json!({
            "baseUrl": origin,
            "backupBaseUrl": origin,
            "fileList": [{
                "url": "patches/hop1.zip",
                "md5": zip_md5,
                "size": zip_bytes.len()
            }]
        })
        .to_string()
        .into_bytes();
        let fl_hop1_md5 = Md5Hasher::digest_upper_hex(&fl_hop1);

        let ver2_dat = serde_json::json!({
            "baseUrl": origin,
            "backupBaseUrl": origin,
            "areas": [{
                "min": "1.0.0.0",
                "must": "1.0.0.1",
                "max": "1.0.0.1"
            }],
            "packages": [{
                "name": "hop1.patch",
                "from": "1.0.0.0",
                "to": "1.0.0.1",
                "versionView": v1_view,
                "fileListUrl": "patches/hop1_FileList.dat",
                "md5": fl_hop1_md5
            }]
        })
        .to_string()
        .into_bytes();

        let mut routes: HashMap<String, Vec<u8>> = HashMap::new();
        routes.insert("/v2v3Check.json".into(), v2v3_json);
        routes.insert("/ver2.dat".into(), ver2_dat);
        routes.insert("/patches/hop1_FileList.dat".into(), fl_hop1);
        routes.insert("/patches/hop1.zip".into(), zip_bytes);

        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = Arc::clone(&stop);
        let srv = std::thread::spawn(move || {
            while !stop_bg.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((mut s, _)) => {
                        let _ = s.set_nonblocking(false);
                        let mut buf = [0u8; 2048];
                        let n = io::Read::read(&mut s, &mut buf).unwrap_or(0);
                        let req = String::from_utf8_lossy(&buf[..n]);
                        let raw_path = req
                            .lines()
                            .next()
                            .and_then(|l| l.split_whitespace().nth(1))
                            .unwrap_or("/");
                        let clean_path = raw_path.split('?').next().unwrap_or(raw_path);
                        // Type-2 CDN signing prepends `/<md5>/<hex_ts>` to the path; the mock
                        // serves the unsigned tail after stripping those two segments.
                        let signed_tail = clean_path
                            .splitn(4, '/')
                            .nth(3)
                            .map(|tail| format!("/{tail}"));
                        let body = routes
                            .get(clean_path)
                            .or_else(|| signed_tail.as_ref().and_then(|k| routes.get(k)));
                        if let Some(body) = body {
                            let hdr = format!(
                                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                body.len()
                            );
                            let _ = io::Write::write_all(&mut s, hdr.as_bytes());
                            let _ = io::Write::write_all(&mut s, body);
                        } else {
                            let _ = io::Write::write_all(
                                &mut s,
                                b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n",
                            );
                        }
                    }
                    Err(ref e) if e.kind() == io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });

        let agent = build_patch_http_agent();
        let v2v3_url = format!("{origin}/v2v3Check.json");
        let ver2_url = format!("{origin}/ver2.dat");

        // 1. Plan from 1.0.0.0 -> 1.0.0.1
        let plan_initial = check_cn_update_plan_with_endpoints(
            &agent,
            &client_root,
            &v2v3_url,
            &v2v3_url,
            &ver2_url,
            &ver2_url,
        )
        .unwrap();
        assert_eq!(plan_initial.steps.len(), 1);

        // 2. Inject a real OS `EISDIR` rename fault on `game/LocalVersion3.xml` so `ffxivgame.ver`
        //    commits `v1_view` while `commit_local_version3_xml` fails!
        fs::remove_file(client_root.join("game/LocalVersion3.xml")).unwrap();
        fs::create_dir_all(client_root.join("game/LocalVersion3.xml/fault_pin")).unwrap();

        let policy = IoSchedulePolicy::from_storage_kind(StorageKind::NvmeSsd, &client_root, 4);
        let ctl = DownloadControl::default();
        let test_signer =
            CdnAuthSigner::new_for_testing(2, "0123456789abcdefFEDCBA9876543210", "");
        let mut v_idx = VerifyIndex::default();
        let mut noop_log = |_: &str| {};
        let err = execute_cn_update_plan_with_signer(
            &agent,
            &client_root,
            &plan_initial,
            &policy,
            &mut v_idx,
            &ctl,
            Some(&test_signer),
            &mut noop_log,
            |_| {},
        );
        assert!(err.is_err(), "injected LocalVersion3.xml fault must fail step");

        // Verify the exact split-brain failure condition occurred on disk:
        // `ffxivgame.ver` is ALREADY at `v1_view` (`1.0.0.1`), while `LocalVersion3.xml` failed!
        assert_eq!(
            fs::read_to_string(client_root.join("game/ffxivgame.ver"))
                .unwrap()
                .trim(),
            v1_view
        );
        assert!(
            client_root.join(PENDING_STEP_COMMIT_JOURNAL_REL).is_file(),
            "write-ahead step journal must remain on disk when XML commit fails"
        );

        // 3a. Re-check update plan while `LocalVersion3.xml` is unreadable/missing (journal active):
        //     MUST NOT report up-to-date!
        let plan_after_xml_missing = check_cn_update_plan_with_endpoints(
            &agent,
            &client_root,
            &v2v3_url,
            &v2v3_url,
            &ver2_url,
            &ver2_url,
        )
        .unwrap();
        assert_eq!(
            plan_after_xml_missing.local_v3_version, "1.0.0.0",
            "write-ahead journal must roll local_v3 back to 1.0.0.0 even when XML is missing"
        );
        assert_eq!(plan_after_xml_missing.steps.len(), 1);

        // 3b. Restore older `LocalVersion3.xml` (`1.0.0.0`) AND remove journal to test pure
        //     `LocalVersion3.xml` vs newer `ffxivgame.ver` reconciliation:
        fs::remove_dir_all(client_root.join("game/LocalVersion3.xml")).unwrap();
        commit_local_version3_xml(&client_root.join("game/LocalVersion3.xml"), "1.0.0.0", v0_view)
            .unwrap();
        clear_pending_step_commit_journal(&client_root).unwrap();

        let plan_xml_vs_newer_ver = check_cn_update_plan_with_endpoints(
            &agent,
            &client_root,
            &v2v3_url,
            &v2v3_url,
            &ver2_url,
            &ver2_url,
        )
        .unwrap();
        assert_eq!(
            plan_xml_vs_newer_ver.local_v3_version, "1.0.0.0",
            "newer ffxivgame.ver must never overwrite older LocalVersion3.xml"
        );
        assert_eq!(plan_xml_vs_newer_ver.steps.len(), 1);

        // 4. Retry execution -> idempotently skips already-hydrated files, commits XML, clears journal!
        let summaries = execute_cn_update_plan_with_signer(
            &agent,
            &client_root,
            &plan_xml_vs_newer_ver,
            &policy,
            &mut v_idx,
            &ctl,
            Some(&test_signer),
            &mut noop_log,
            |_| {},
        )
        .unwrap();
        assert_eq!(summaries.len(), 1);
        assert!(
            summaries[0].idempotent_skipped >= 2,
            "retry must idempotently fast-skip already-written files"
        );
        assert!(
            !client_root.join(PENDING_STEP_COMMIT_JOURNAL_REL).exists(),
            "step commit journal must be cleaned up after full transaction succeeds"
        );

        let plan_final = check_cn_update_plan_with_endpoints(
            &agent,
            &client_root,
            &v2v3_url,
            &v2v3_url,
            &ver2_url,
            &ver2_url,
        )
        .unwrap();
        assert_eq!(plan_final.local_v3_version, "1.0.0.1");
        assert!(plan_final.steps.is_empty());

        stop.store(true, Ordering::Relaxed);
        let _ = srv.join();
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn resumable_downloader_handles_full_part_direct_commit_http_416_reset_and_premature_fin_retention() {
        use std::net::TcpListener;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let dir = std::env::temp_dir().join(format!(
            "sharlayan-resumable-416-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let payload = b"SHARLAYAN_RESUMABLE_RANGE_416_AND_TRUNCATION_PAYLOAD_0123456789".to_vec();
        let exp_md5 = Md5Hasher::digest_upper_hex(&payload);
        let agent = build_patch_http_agent();
        let ctl = DownloadControl::unlimited();

        // 1. Pre-existing 100%-complete `.part` file with matching MD5 commits with ZERO network calls!
        let dest_zero_net = dir.join("zero_net.bin");
        let part_zero_net = resumable_part_path_for(&dest_zero_net);
        fs::write(&part_zero_net, &payload).unwrap();
        download_file_resumable_with_control(
            &agent,
            None,
            "http://127.0.0.1:9/unreachable",
            "",
            &dest_zero_net,
            Some(payload.len() as u64),
            Some(&exp_md5),
            64 * 1024,
            &ctl,
            |_, _, _| {},
        )
        .expect("complete MD5-verified .part must commit without network");
        assert_eq!(fs::read(&dest_zero_net).unwrap(), payload);
        assert!(!part_zero_net.exists());

        // 2. HTTP 416 recovery + HTTP/1.0 premature FIN `.part` retention -> HTTP 206 resume
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let step = Arc::new(AtomicUsize::new(0));
        let step_bg = Arc::clone(&step);
        let payload_srv = payload.clone();

        let srv = thread::spawn(move || {
            for _ in 0..4 {
                let (mut s, _) = listener.accept().unwrap();
                let mut req_buf = [0u8; 2048];
                let n = s.read(&mut req_buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&req_buf[..n]);
                match step_bg.fetch_add(1, Ordering::SeqCst) {
                    0 => {
                        // First call had stale `.part` -> sends Range -> server returns 416!
                        assert!(req.to_ascii_lowercase().contains("range: bytes="));
                        let _ = s.write_all(
                            b"HTTP/1.1 416 Range Not Satisfiable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        );
                    }
                    1 => {
                        // Immediate retry after 416 must NOT send Range!
                        assert!(!req.to_ascii_lowercase().contains("range:"));
                        let hdr = format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            payload_srv.len()
                        );
                        let _ = s.write_all(hdr.as_bytes());
                        let _ = s.write_all(&payload_srv);
                    }
                    2 => {
                        // Premature FIN without Content-Length (ureq returns Ok(0) at half length!)
                        let half = payload_srv.len() / 2;
                        let _ = s.write_all(b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n");
                        let _ = s.write_all(&payload_srv[..half]);
                    }
                    _ => {
                        // Retry must find retained `.part` and resume via 206!
                        let half = payload_srv.len() / 2;
                        assert!(
                            req.to_ascii_lowercase()
                                .contains(&format!("range: bytes={half}-"))
                        );
                        let tail = &payload_srv[half..];
                        let hdr = format!(
                            "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {}-{}/{}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            half,
                            payload_srv.len() - 1,
                            payload_srv.len(),
                            tail.len()
                        );
                        let _ = s.write_all(hdr.as_bytes());
                        let _ = s.write_all(tail);
                    }
                }
            }
        });

        let url = format!("http://{addr}/patch.bin");

        // 2a. Stale corrupt `.part` triggers 416 -> auto-wipes `.part` and succeeds from offset 0!
        let dest_416 = dir.join("recover_416.bin");
        let part_416 = resumable_part_path_for(&dest_416);
        fs::write(&part_416, b"STALE_PARTIAL_BYTES").unwrap();
        download_file_resumable_with_control(
            &agent,
            None,
            &url,
            "",
            &dest_416,
            Some(payload.len() as u64),
            Some(&exp_md5),
            64 * 1024,
            &ctl,
            |_, _, _| {},
        )
        .expect("HTTP 416 must automatically reset .part and succeed");
        assert_eq!(fs::read(&dest_416).unwrap(), payload);

        // 2b. Premature FIN without Content-Length keeps `.part` intact -> next call resumes via 206!
        let dest_fin = dir.join("premature_fin.bin");
        let part_fin = resumable_part_path_for(&dest_fin);
        let fin_err = download_file_resumable_with_control(
            &agent,
            None,
            &url,
            "",
            &dest_fin,
            Some(payload.len() as u64),
            Some(&exp_md5),
            64 * 1024,
            &ctl,
            |_, _, _| {},
        )
        .unwrap_err();
        assert!(fin_err.contains("downloaded size mismatch"));
        assert_eq!(
            fs::metadata(&part_fin).unwrap().len(),
            (payload.len() / 2) as u64,
            "truncated .part must be preserved on premature TCP FIN"
        );

        download_file_resumable_with_control(
            &agent,
            None,
            &url,
            "",
            &dest_fin,
            Some(payload.len() as u64),
            Some(&exp_md5),
            64 * 1024,
            &ctl,
            |_, _, _| {},
        )
        .expect("second call must resume retained .part via HTTP 206");
        assert_eq!(fs::read(&dest_fin).unwrap(), payload);
        assert!(!part_fin.exists());

        srv.join().unwrap();
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn dual_disk_space_precheck_and_local_version3_xml_injection_guards_hold() {
        const GIB: u64 = 1024 * 1024 * 1024;

        // 1. Same-disk full-scale NVMe: 2 GiB staging + 2 GiB net delta + max(2 GiB, 13 GiB) + 1 GiB = 18 GiB
        let req_same = compute_incremental_target_required_bytes(2 * GIB, 2 * GIB, 2 * GIB, 4, true);
        assert_eq!(req_same, 18 * GIB);
        assert!(evaluate_dual_disk_update_space_precheck(
            StorageKind::NvmeSsd,
            false,
            Some(17 * GIB),
            Some(17 * GIB),
            2 * GIB,
            2 * GIB,
            2 * GIB,
            4,
            true,
        )
        .is_err());

        // 2. Separate-disk MicroSD: internal SSD has plenty of space (40 GiB), BUT MicroSD target only has 10 GiB (< 16 GiB required)!
        let sd_target_err = evaluate_dual_disk_update_space_precheck(
            StorageKind::RemovableFlash,
            true,
            Some(40 * GIB),
            Some(10 * GIB),
            2 * GIB,
            2 * GIB,
            2 * GIB,
            1,
            true,
        )
        .expect_err("must reject full MicroSD target disk even when internal SSD staging has 40 GiB free");
        assert!(sd_target_err.contains("游戏目标磁盘剩余空间不足"));

        // 3. `commit_local_version3_xml` blocks XML/JSON injection characters fail-closed
        let tmp_xml = std::env::temp_dir().join(format!(
            "sharlayan-xml-inject-{}.xml",
            std::process::id()
        ));
        assert!(commit_local_version3_xml(&tmp_xml, "0.0.0.31\",\"evil\":\"1", "7.58").is_err());
        assert!(commit_local_version3_xml(&tmp_xml, "0.0.0.31", "7.58</Root><Inject>").is_err());
        assert!(!tmp_xml.exists());

        // 4. Write-ahead step commit journal (`game/.sharlayan-step-tx.json`) crash injection:
        //    Even if power failed AFTER both `ffxivgame.ver` AND `LocalVersion3.xml` reached `0.0.0.30`
        //    before `clear_pending_step_commit_journal` executed (or mid-way with `ffxivgame.ver` at
        //    `0.0.0.30` and `LocalVersion3.xml` missing/at `0.0.0.29`), reconciliation MUST roll back
        //    to `from_v3 = 0.0.0.29` so idempotent replay verifies the step end-to-end.
        let crash_root = std::env::temp_dir().join(format!(
            "sharlayan-journal-crash-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&crash_root);
        fs::create_dir_all(crash_root.join("game")).unwrap();
        let edge = PatchEdge {
            name: "0.0.0.29-0.0.0.30".to_string(),
            from: "0.0.0.29".to_string(),
            to: "0.0.0.30".to_string(),
            version_view: "2026.10.06.0000.0000_7.57".to_string(),
            file_list_url: "/diff/FileList.dat".to_string(),
            md5: "0123456789ABCDEF0123456789ABCDEF".to_string(),
        };
        let jpath = write_pending_step_commit_journal(
            &crash_root,
            "2026.09.10.0000.0000_7.56",
            &edge,
        )
        .unwrap();
        assert!(jpath.exists());
        let loaded_tx = read_pending_step_commit_journal(&crash_root).expect("read journal");
        let mut mapping = HashMap::new();
        mapping.insert(
            "2026.10.06.0000.0000".to_string(),
            RawV2V3Entry {
                v: "0.0.0.30".to_string(),
                view: "2026.10.06.0000.0000_7.57".to_string(),
            },
        );
        // Case A: `ffxivgame.ver` advanced to `0.0.0.30`, `LocalVersion3.xml` still at `0.0.0.29`
        let rolled_a = reconcile_conservative_local_v3(
            Some(("0.0.0.29".to_string(), "2026.09.10.0000.0000_7.56".to_string())),
            Some("2026.10.06.0000.0000"),
            Some(&mapping),
            Some(&loaded_tx),
        );
        assert_eq!(
            rolled_a,
            Some(("0.0.0.29".to_string(), "2026.09.10.0000.0000_7.56".to_string()))
        );
        // Case B: both `ffxivgame.ver` and `LocalVersion3.xml` reached `0.0.0.30`, journal still uncommitted
        let rolled_b = reconcile_conservative_local_v3(
            Some(("0.0.0.30".to_string(), "2026.10.06.0000.0000_7.57".to_string())),
            Some("2026.10.06.0000.0000"),
            Some(&mapping),
            Some(&loaded_tx),
        );
        assert_eq!(
            rolled_b,
            Some(("0.0.0.29".to_string(), "2026.09.10.0000.0000_7.56".to_string()))
        );
        clear_pending_step_commit_journal(&crash_root).unwrap();
        assert!(read_pending_step_commit_journal(&crash_root).is_none());
        let _ = fs::remove_dir_all(&crash_root);
    }

    #[test]
    fn space_precheck_adapts_headroom_and_guidance_for_better_vs_faster() {
        const MIB: u64 = 1024 * 1024;
        const GIB: u64 = 1024 * 1024 * 1024;

        // Full-scale client with a 64 MiB incremental patch (`7.57 -> 7.58` scale) and 12.5 GiB largest `.dat`,
        // where target disk only has 4 GiB free:
        // 1a. NVMe `Better` (`注重质量`) requires ~14.1 GiB -> blocks & guides to `整理方案 -> 注重速度`!
        let err_better = evaluate_dual_disk_update_space_precheck_for_preference(
            StorageKind::NvmeSsd,
            AssetMergePreference::Better,
            false,
            Some(4 * GIB),
            Some(4 * GIB),
            64 * MIB,
            64 * MIB,
            12 * GIB + 512 * MIB,
            4,
            true,
        )
        .expect_err("Better CoW mode must reject 4 GiB free target disk on full-scale client");
        assert!(err_better.contains("游戏目标磁盘剩余空间不足"));
        assert!(
            err_better.contains("整理方案") && err_better.contains("注重速度"),
            "NVMe Better space error must guide user to switch 整理方案 to 注重速度, got: {err_better}"
        );

        // 1b. MicroSD `Better` (`注重质量`) -> blocks & guides to `整理方案 -> 注重效率`!
        let err_sd_better = evaluate_dual_disk_update_space_precheck_for_preference(
            StorageKind::RemovableFlash,
            AssetMergePreference::Better,
            true,
            Some(500 * MIB),
            Some(40 * GIB),
            64 * MIB,
            64 * MIB,
            12 * GIB + 512 * MIB,
            1,
            true,
        )
        .expect_err("MicroSD separate-SSD low space must guide to 注重效率");
        assert!(
            err_sd_better.contains("整理方案") && err_sd_better.contains("注重效率"),
            "MicroSD space error must guide user to switch 整理方案 to 注重效率, got: {err_sd_better}"
        );

        // 2. `Faster` (`注重速度`) only reserves `512 MiB` Undo Journal peak + `1 GiB` margin + `128 MiB` staging/net (~1.625 GiB) -> PASSES on 4 GiB free!
        let ok_faster = evaluate_dual_disk_update_space_precheck_for_preference(
            StorageKind::NvmeSsd,
            AssetMergePreference::Faster,
            false,
            Some(4 * GIB),
            Some(4 * GIB),
            64 * MIB,
            64 * MIB,
            12 * GIB + 512 * MIB,
            4,
            true,
        )
        .expect("Faster in-place mode must allow patching when 4 GiB free exceeds 1.625 GiB journal budget");
        assert!(ok_faster.is_none());

        // 3. `Faster` on MicroSD (`注重效率`) still fails closed when free space drops below `~1.625 GiB` (e.g. only 800 MiB free)!
        let err_faster_low = evaluate_dual_disk_update_space_precheck_for_preference(
            StorageKind::RemovableFlash,
            AssetMergePreference::Faster,
            false,
            Some(800 * MIB),
            Some(800 * MIB),
            64 * MIB,
            64 * MIB,
            12 * GIB + 512 * MIB,
            1,
            true,
        )
        .expect_err("Faster mode must still reject dangerously full <1 GiB target disk");
        assert!(err_faster_low.contains("「注重效率」方案原地合并与回滚日志至少需要"));
    }

    #[test]
    fn better_relay_eligibility_enforces_medium_preference_and_ssd_space_boundary() {
        const GIB: u64 = 1024 * 1024 * 1024;
        let expected_size = 4 * GIB;

        // Space boundary: exactly `expected + 2 GiB` relays; one byte less silently falls back
        // to the same-disk `.sharlayan.tmp` flow (spec: `ssd_free < expected_size + 2 GiB`).
        assert!(better_relay_eligible(
            AssetMergePreference::Better,
            StorageKind::RemovableFlash,
            true,
            expected_size + 2 * GIB,
            expected_size,
        ));
        assert!(!better_relay_eligible(
            AssetMergePreference::Better,
            StorageKind::RemovableFlash,
            true,
            expected_size + 2 * GIB - 1,
            expected_size,
        ));

        // Wrong target medium, wrong preference, or same-disk staging never relay.
        assert!(!better_relay_eligible(
            AssetMergePreference::Better,
            StorageKind::NvmeSsd,
            true,
            u64::MAX,
            expected_size,
        ));
        assert!(!better_relay_eligible(
            AssetMergePreference::Faster,
            StorageKind::RemovableFlash,
            true,
            u64::MAX,
            expected_size,
        ));
        assert!(!better_relay_eligible(
            AssetMergePreference::Better,
            StorageKind::RemovableFlash,
            false,
            u64::MAX,
            expected_size,
        ));
        // Unknown free space (0) fails the `+ 2 GiB` margin even for a 0-byte file.
        assert!(!better_relay_eligible(
            AssetMergePreference::Better,
            StorageKind::RemovableFlash,
            true,
            0,
            0,
        ));
    }

    #[test]
    fn better_ssd_relay_dir_glue_refuses_same_disk_staging_and_non_sd_targets() {
        let dir = std::env::temp_dir().join(format!("sharlayan-relay-glue-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let root = dir.join("game_root");
        fs::create_dir_all(root.join("game")).unwrap();
        let target = root.join("game/sqpack.dat");
        fs::write(&target, b"origin").unwrap();

        // Staging shares the target's filesystem -> relay refused (no double write amplification).
        let mut same_disk = IoSchedulePolicy::from_storage_kind_with_preference(
            StorageKind::RemovableFlash,
            &root,
            4,
            AssetMergePreference::Better,
        );
        same_disk.staging_dir = dir.join("staging_same_disk");
        assert!(better_ssd_relay_dir(&same_disk, &root, &target, 1024).is_none());

        // `Faster` and internal-SSD targets never relay regardless of staging location.
        let faster = IoSchedulePolicy::from_storage_kind_with_preference(
            StorageKind::RemovableFlash,
            &root,
            4,
            AssetMergePreference::Faster,
        );
        assert!(better_ssd_relay_dir(&faster, &root, &target, 1024).is_none());
        let nvme = IoSchedulePolicy::from_storage_kind_with_preference(
            StorageKind::NvmeSsd,
            &root,
            4,
            AssetMergePreference::Better,
        );
        assert!(better_ssd_relay_dir(&nvme, &root, &target, 1024).is_none());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn sweep_stale_relay_staging_files_removes_only_merged_relay_files() {
        let dir =
            std::env::temp_dir().join(format!("sharlayan-relay-sweep-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("step00_part000_a.zip"), b"zip").unwrap();
        fs::write(dir.join(".a.dat.1.2.aaaa.0.sharlayan.part"), b"part").unwrap();
        let relay_name = format!(".b.dat.1.3.bbbb.0{}", RELAY_MERGED_SUFFIX);
        fs::write(dir.join(&relay_name), b"merged").unwrap();
        fs::write(dir.join("keep.merged.bak"), b"not-a-relay").unwrap();

        assert_eq!(sweep_stale_relay_staging_files(&dir), 1);
        assert!(dir.join("step00_part000_a.zip").exists());
        assert!(dir.join(".a.dat.1.2.aaaa.0.sharlayan.part").exists());
        assert!(dir.join("keep.merged.bak").exists());
        assert!(!dir.join(&relay_name).exists());
        assert_eq!(sweep_stale_relay_staging_files(&dir.join("missing")), 0);

        let _ = fs::remove_dir_all(&dir);
    }
}
