use std::env;
use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};
use zeroize::{Zeroize, ZeroizeOnDrop, Zeroizing};

static CONFIG_TMP_SEQ: AtomicU64 = AtomicU64::new(1);

fn unique_sibling_tmp_path(target: &Path) -> PathBuf {
    let seq = CONFIG_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let mut name = std::ffi::OsString::from(".");
    if let Some(fname) = target.file_name() {
        name.push(fname);
    } else {
        name.push("config");
    }
    name.push(format!(".{pid}.{seq}.sharlayan.tmp"));
    match target.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.join(name),
        _ => PathBuf::from(name),
    }
}

/// Handheld button prompt glyph theme (`个性化 -> 手柄按键提示`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ControllerPromptStyle {
    SteamDeck,
    Xbox,
}

impl ControllerPromptStyle {
    pub fn display_label(self) -> &'static str {
        match self {
            Self::SteamDeck => "Steam Deck / Steam Controller",
            Self::Xbox => "Xbox Controller",
        }
    }

    /// Auto-detects the host handheld brand on first launch (`/sys/devices/virtual/dmi/id/*`):
    /// - ROG Ally / Ally X (`RC71L`, `RC72L`, `ROG Ally`), Legion Go, MSI Claw, GPD, AYANEO -> [`Self::Xbox`]
    /// - Valve Steam Deck (`Jupiter`, `Galileo`) or generic desktop -> [`Self::SteamDeck`]
    pub fn detect_default_for_host() -> Self {
        let mut combined = String::new();
        for rel in ["product_name", "board_name", "product_family", "sys_vendor"] {
            if let Ok(s) = fs::read_to_string(Path::new("/sys/devices/virtual/dmi/id").join(rel)) {
                combined.push_str(&s.to_ascii_lowercase());
                combined.push(' ');
            }
        }
        Self::classify_dmi_fingerprint(&combined)
    }

    pub fn classify_dmi_fingerprint(lower_dmi: &str) -> Self {
        if lower_dmi.contains("jupiter")
            || lower_dmi.contains("galileo")
            || lower_dmi.contains("steam deck")
        {
            return Self::SteamDeck;
        }
        const XBOX_HANDHELD_TOKENS: &[&str] = &[
            "rog ally",
            "rc71l",
            "rc72l",
            "legion go",
            "83e1",
            "claw",
            "ayaneo",
            "onexplayer",
            "gpd",
        ];
        if XBOX_HANDHELD_TOKENS.iter().any(|tok| lower_dmi.contains(tok)) {
            return Self::Xbox;
        }
        Self::SteamDeck
    }
}

/// User preference for patch hydration & storage staging (`网络与更新 -> 资源整理优化 -> 整理方案`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AssetMergePreference {
    /// 「注重质量」 (default): 1-Read-3-Compute + pipelined dual-MD5 + atomic `.sharlayan.tmp` rename;
    /// stages MicroSD `.zip` downloads on internal SSD (`~/.cache/sharlayan/staging`).
    #[default]
    Better,
    /// 「注重速度」 (on internal high-speed storage) / 「注重效率」 (on MicroSD / removable flash):
    /// Speculative 64-bit in-place delta merge with `O(1)` extent/erase-block early-abort fallback,
    /// Undo Journal crash recovery, window `VCD_ADLER32` verification, and direct SD staging.
    Faster,
}

impl AssetMergePreference {
    /// Default display label (for internal high-speed storage such as NVMe / SATA SSD / eMMC).
    pub fn display_label(self) -> &'static str {
        self.display_label_for_sdcard(false)
    }

    /// Media-aware display label:
    /// - Internal high-speed storage (`!is_sdcard_target`): `注重质量` / `注重速度`
    /// - MicroSD / removable flash (`is_sdcard_target`): `注重质量` / `注重效率`
    pub fn display_label_for_sdcard(self, is_sdcard_target: bool) -> &'static str {
        match self {
            Self::Better => "注重质量",
            Self::Faster => {
                if is_sdcard_target {
                    "注重效率"
                } else {
                    "注重速度"
                }
            }
        }
    }

    pub fn display_label_for_storage(
        self,
        storage_kind: crate::storage::StorageKind,
    ) -> &'static str {
        self.display_label_for_sdcard(storage_kind == crate::storage::StorageKind::RemovableFlash)
    }

    pub fn is_faster(self) -> bool {
        matches!(self, Self::Faster)
    }
}

/// Non-sensitive persistent user configuration (`~/.config/sharlayan/config.json`).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct LauncherConfig {
    pub compat_data_path: Option<PathBuf>,
    pub game_root_path: Option<PathBuf>,
    pub steam_root_path: Option<PathBuf>,
    pub selected_area_id: Option<String>,
    #[serde(default)]
    pub dark_mode: bool,
    #[serde(default)]
    pub disclaimer_accepted: bool,
    /// Optional official `CategoryCode=8322` launcher wallpaper key (e.g. `"bg1"`..`"bg14"`),
    /// or `None` / `"default"` for `LauncherSkin3.0/images/m_def.jpg`.
    #[serde(default)]
    pub wallpaper_key: Option<String>,
    /// Controller prompt glyph theme (`None` auto-detects ROG Ally -> Xbox, Steam Deck -> SteamDeck).
    #[serde(default)]
    pub controller_prompt_style: Option<ControllerPromptStyle>,
    /// Download rate cap in `kB/s` (`0` = unlimited, matching `0 代表不作限制`).
    #[serde(default)]
    pub download_speed_limit_kbps: u64,
    /// Unified asset hydration & staging preference (`整理方案`: `注重质量` / `注重速度`).
    /// When `None`, falls back to legacy `sdcard_direct_write` (`true -> Faster`, `false -> Better`).
    #[serde(default)]
    pub asset_merge_preference: Option<AssetMergePreference>,
    /// Legacy boolean field retained for backward-compatible `config.json` deserialization
    /// (`true` maps to [`AssetMergePreference::Faster`] when `asset_merge_preference` is unset).
    #[serde(default)]
    pub sdcard_direct_write: bool,
    /// Explicit Proton tool directory name (`None` or `"auto"` = `"自动"`).
    #[serde(default)]
    pub preferred_proton_name: Option<String>,
    /// Automatically check GitHub Releases for a newer Sharlayan version on startup (`true` by default).
    #[serde(default = "default_true")]
    pub auto_check_launcher_update: bool,
}

fn default_true() -> bool {
    true
}

impl LauncherConfig {
    pub fn effective_controller_style(&self) -> ControllerPromptStyle {
        self.controller_prompt_style
            .unwrap_or_else(ControllerPromptStyle::detect_default_for_host)
    }

    pub fn effective_asset_merge_preference(&self) -> AssetMergePreference {
        self.asset_merge_preference.unwrap_or(if self.sdcard_direct_write {
            AssetMergePreference::Faster
        } else {
            AssetMergePreference::Better
        })
    }

    pub fn set_asset_merge_preference(&mut self, pref: AssetMergePreference) {
        self.asset_merge_preference = Some(pref);
        self.sdcard_direct_write = pref.is_faster();
    }

    pub fn default_path() -> Option<PathBuf> {
        if let Some(xdg) = env::var_os("XDG_CONFIG_HOME") {
            return Some(PathBuf::from(xdg).join("sharlayan/config.json"));
        }
        env::var_os("HOME").map(|h| PathBuf::from(h).join(".config/sharlayan/config.json"))
    }

    pub fn load_from(path: &Path) -> Self {
        fs::read_to_string(path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    pub fn save_to(&self, path: &Path) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)
                    .map_err(|e| format!("failed to create config dir: {e}"))?;
            }
        }
        let body = serde_json::to_string_pretty(self)
            .map_err(|e| format!("failed to serialize config: {e}"))?;
        let tmp_path = unique_sibling_tmp_path(path);
        let _ = fs::remove_file(&tmp_path);
        let write_res = (|| -> Result<(), String> {
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&tmp_path)
                .map_err(|e| format!("failed to create temp config: {e}"))?;
            file.write_all(body.as_bytes())
                .map_err(|e| format!("failed to write temp config: {e}"))?;
            file.sync_all()
                .map_err(|e| format!("failed to sync temp config: {e}"))?;
            drop(file);
            fs::rename(&tmp_path, path)
                .map_err(|e| format!("failed to commit config atomically: {e}"))?;
            crate::patch::sync_parent_dir(path);
            Ok(())
        })();
        if write_res.is_err() {
            let _ = fs::remove_file(&tmp_path);
        }
        write_res
    }
}

/// Persistent session state stored strictly with mode `0600` (`~/.local/share/sharlayan/session-cn.json`).
///
/// Security Redline: zeroed in memory on drop; `Debug` never prints `tgt` or `auto_login_session_key`.
#[derive(Clone, Default, Serialize, Deserialize, Zeroize, ZeroizeOnDrop)]
pub struct SavedAuthSession {
    pub tgt: String,
    pub auto_login_session_key: String,
    pub guid: String,
    pub account_masked: String,
    pub updated_unix_sec: u64,
}

impl fmt::Debug for SavedAuthSession {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SavedAuthSession")
            .field("tgt", &format!("[REDACTED len={}]", self.tgt.len()))
            .field(
                "auto_login_session_key",
                &format!("[REDACTED len={}]", self.auto_login_session_key.len()),
            )
            .field("account_masked", &self.account_masked)
            .field("updated_unix_sec", &self.updated_unix_sec)
            .finish()
    }
}

impl SavedAuthSession {
    pub fn default_cn_path() -> Option<PathBuf> {
        if let Some(xdg) = env::var_os("XDG_DATA_HOME") {
            return Some(PathBuf::from(xdg).join("sharlayan/session-cn.json"));
        }
        env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share/sharlayan/session-cn.json"))
    }

    /// Loads a persisted session, failing closed when the file is accessible to anyone but its owner.
    ///
    /// A file with any group/other permission bit set (`0644`, `0640`, `0604`, ...) is rejected
    /// before it is read, and the caller treats it as "no saved session" and falls back to
    /// interactive login. The plaintext JSON buffer is held in [`Zeroizing`] so credentials do not
    /// outlive the deserialization step.
    pub fn load_private(path: &Path) -> Option<Self> {
        let meta = fs::metadata(path).ok()?;
        if meta.permissions().mode() & 0o077 != 0 {
            return None;
        }
        let raw = Zeroizing::new(fs::read_to_string(path).ok()?);
        let parsed: Self = serde_json::from_str(raw.as_str()).ok()?;
        if parsed.tgt.is_empty() && parsed.auto_login_session_key.is_empty() {
            return None;
        }
        Some(parsed)
    }

    pub fn save_private(&self, path: &Path) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)
                    .map_err(|e| format!("failed to create session dir: {e}"))?;
                let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));
            }
        }
        let mut body = serde_json::to_string(self)
            .map_err(|e| format!("failed to serialize session: {e}"))?;
        let tmp_path = unique_sibling_tmp_path(path);
        let _ = fs::remove_file(&tmp_path);
        let res = (|| -> Result<(), String> {
            let mut file = OpenOptions::new()
                .create_new(true)
                .write(true)
                .mode(0o600)
                .open(&tmp_path)
                .map_err(|e| format!("failed to open private session temp file: {e}"))?;
            file.set_permissions(fs::Permissions::from_mode(0o600))
                .map_err(|e| format!("failed to enforce 0600 on private session temp file: {e}"))?;
            file.write_all(body.as_bytes())
                .map_err(|e| format!("failed to write private session file: {e}"))?;
            file.sync_all()
                .map_err(|e| format!("failed to sync private session file: {e}"))?;
            drop(file);
            fs::rename(&tmp_path, path)
                .map_err(|e| format!("failed to commit private session file: {e}"))?;
            crate::patch::sync_parent_dir(path);
            Ok(())
        })();
        body.zeroize();
        if res.is_err() {
            let _ = fs::remove_file(&tmp_path);
        }
        res
    }

    pub fn clear_private(path: &Path) -> Result<(), String> {
        if path.exists() {
            // Zero-fill the on-disk copy before unlinking so a deleted persistent TGT cannot be
            // recovered by forensic undelete, matching the ephemeral handoff `shred_and_unlink`
            // contract. The overwrite is best-effort (an unwritable file is still unlinked);
            // removal remains the operation callers observe.
            if let Ok(meta) = fs::metadata(path) {
                let len = meta.len();
                if len > 0 && len <= 64 * 1024 {
                    if let Ok(mut f) = OpenOptions::new().write(true).open(path) {
                        let zeros = vec![0u8; len as usize];
                        let _ = f.write_all(&zeros);
                        let _ = f.sync_all();
                    }
                }
            }
            fs::remove_file(path).map_err(|e| format!("failed to remove session file: {e}"))?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saves_session_with_0600_permissions_and_redacts_debug() {
        let tmp = PathBuf::from("/tmp/sharlayan-session-unit-test.json");
        let _ = fs::remove_file(&tmp);

        let sess = SavedAuthSession {
            tgt: "DUMMY_TGT_FOR_UNIT_TEST".into(),
            auto_login_session_key: "DUMMY_AUTO_KEY".into(),
            guid: "0123456789abcdef".into(),
            account_masked: "138****000".into(),
            updated_unix_sec: 1700000000,
        };
        let dbg = format!("{sess:?}");
        assert!(!dbg.contains("DUMMY_TGT_FOR_UNIT_TEST"));
        assert!(!dbg.contains("DUMMY_AUTO_KEY"));

        sess.save_private(&tmp).unwrap();
        let mode = fs::metadata(&tmp).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);

        let loaded = SavedAuthSession::load_private(&tmp).unwrap();
        assert_eq!(loaded.account_masked, "138****000");
        SavedAuthSession::clear_private(&tmp).unwrap();
        assert!(!tmp.exists());
    }

    #[test]
    fn load_private_rejects_group_or_world_accessible_session_file() {
        let tmp = std::env::temp_dir().join(format!(
            "sharlayan-session-perm-{}.json",
            std::process::id()
        ));
        let _ = fs::remove_file(&tmp);

        let sess = SavedAuthSession {
            tgt: "DUMMY_TGT_PERM_TEST".into(),
            auto_login_session_key: "DUMMY_AUTO_KEY_PERM_TEST".into(),
            guid: "0123456789abcdef".into(),
            account_masked: "138****000".into(),
            updated_unix_sec: 1700000000,
        };
        sess.save_private(&tmp).unwrap();

        for insecure_mode in [0o644, 0o640, 0o604] {
            fs::set_permissions(&tmp, fs::Permissions::from_mode(insecure_mode)).unwrap();
            assert!(
                SavedAuthSession::load_private(&tmp).is_none(),
                "mode {insecure_mode:o} must be rejected"
            );
        }
        assert!(
            tmp.exists(),
            "rejecting an insecure session file must not delete it"
        );

        fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600)).unwrap();
        let loaded = SavedAuthSession::load_private(&tmp).unwrap();
        assert_eq!(loaded.account_masked, "138****000");
        SavedAuthSession::clear_private(&tmp).unwrap();
    }

    #[test]
    fn clear_private_zero_fills_the_inode_before_unlinking() {
        use std::os::unix::fs::MetadataExt;

        let tmp = std::env::temp_dir().join(format!(
            "sharlayan-session-shred-unit-test-{}.json",
            std::process::id()
        ));
        let alias = std::env::temp_dir().join(format!(
            "sharlayan-session-shred-unit-test-{}.alias",
            std::process::id()
        ));
        let _ = fs::remove_file(&tmp);
        let _ = fs::remove_file(&alias);

        let sess = SavedAuthSession {
            tgt: "SHRED_ME_TGT_SENTINEL".into(),
            auto_login_session_key: "SHRED_ME_AUTO_SENTINEL".into(),
            guid: "0123456789abcdef".into(),
            account_masked: "138****000".into(),
            updated_unix_sec: 1700000000,
        };
        sess.save_private(&tmp).unwrap();
        let len = fs::metadata(&tmp).unwrap().len();
        // A second hard link models an attacker-held handle to the same inode: `unlink` alone
        // leaves the plaintext readable through it.
        fs::hard_link(&tmp, &alias).unwrap();
        assert_eq!(
            fs::metadata(&tmp).unwrap().ino(),
            fs::metadata(&alias).unwrap().ino()
        );

        SavedAuthSession::clear_private(&tmp).unwrap();
        assert!(!tmp.exists());

        let survivors = fs::read(&alias).unwrap();
        assert_eq!(survivors.len(), len as usize);
        assert!(
            survivors.iter().all(|&b| b == 0),
            "persistent session payload survived `clear_private` unlink"
        );
        let _ = fs::remove_file(&alias);
    }

    #[test]
    fn config_asset_merge_preference_backward_compat_and_roundtrip() {
        // 1. Empty legacy config defaults to Better (注重质量)
        let empty: LauncherConfig = serde_json::from_str("{}").unwrap();
        assert_eq!(empty.effective_asset_merge_preference(), AssetMergePreference::Better);
        assert_eq!(
            empty.effective_asset_merge_preference().display_label(),
            "注重质量"
        );

        // 2. Legacy `sdcard_direct_write = true` upgrades cleanly to Faster
        //    (`注重速度` on internal SSD vs `注重效率` on MicroSD / RemovableFlash)
        let legacy_true: LauncherConfig =
            serde_json::from_str(r#"{"sdcard_direct_write": true}"#).unwrap();
        assert_eq!(
            legacy_true.effective_asset_merge_preference(),
            AssetMergePreference::Faster
        );
        assert_eq!(
            legacy_true
                .effective_asset_merge_preference()
                .display_label_for_storage(crate::storage::StorageKind::NvmeSsd),
            "注重速度"
        );
        assert_eq!(
            legacy_true
                .effective_asset_merge_preference()
                .display_label_for_storage(crate::storage::StorageKind::RemovableFlash),
            "注重效率"
        );

        // 3. Legacy `sdcard_direct_write = false` stays Better
        let legacy_false: LauncherConfig =
            serde_json::from_str(r#"{"sdcard_direct_write": false}"#).unwrap();
        assert_eq!(
            legacy_false.effective_asset_merge_preference(),
            AssetMergePreference::Better
        );

        // 4. Explicit `asset_merge_preference` takes precedence over legacy boolean,
        //    and `set_asset_merge_preference` synchronizes both fields on atomic save/load.
        let mut cfg: LauncherConfig = serde_json::from_str(
            r#"{"asset_merge_preference": "better", "sdcard_direct_write": true}"#,
        )
        .unwrap();
        assert_eq!(cfg.effective_asset_merge_preference(), AssetMergePreference::Better);

        let tmp = std::env::temp_dir().join(format!(
            "sharlayan-cfg-merge-pref-{}.json",
            std::process::id()
        ));
        let _ = fs::remove_file(&tmp);

        cfg.set_asset_merge_preference(AssetMergePreference::Faster);
        assert!(cfg.sdcard_direct_write);
        cfg.save_to(&tmp).unwrap();

        let mut reloaded = LauncherConfig::load_from(&tmp);
        assert_eq!(
            reloaded.effective_asset_merge_preference(),
            AssetMergePreference::Faster
        );

        reloaded.set_asset_merge_preference(AssetMergePreference::Better);
        assert!(!reloaded.sdcard_direct_write);
        reloaded.save_to(&tmp).unwrap();

        let reloaded_better = LauncherConfig::load_from(&tmp);
        assert_eq!(
            reloaded_better.effective_asset_merge_preference(),
            AssetMergePreference::Better
        );
        assert!(!reloaded_better.sdcard_direct_write);
        let _ = fs::remove_file(&tmp);
    }
}
