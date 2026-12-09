use std::env;
use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};
use zeroize::{Zeroize, ZeroizeOnDrop};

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
    /// When true and target storage is `RemovableFlash` (SD card), write directly to SD card
    /// skipping internal SSD staging (`SD 卡直接写入`).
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

    pub fn load_private(path: &Path) -> Option<Self> {
        let raw = fs::read_to_string(path).ok()?;
        let parsed: Self = serde_json::from_str(&raw).ok()?;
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
}
