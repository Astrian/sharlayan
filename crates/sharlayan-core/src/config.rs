use std::env;
use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use zeroize::{Zeroize, ZeroizeOnDrop};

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
}

impl LauncherConfig {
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
            fs::create_dir_all(parent).map_err(|e| format!("failed to create config dir: {e}"))?;
        }
        let body = serde_json::to_string_pretty(self)
            .map_err(|e| format!("failed to serialize config: {e}"))?;
        fs::write(path, body).map_err(|e| format!("failed to write config: {e}"))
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
            fs::create_dir_all(parent).map_err(|e| format!("failed to create session dir: {e}"))?;
            let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));
        }
        let mut body = serde_json::to_string(self)
            .map_err(|e| format!("failed to serialize session: {e}"))?;
        let res = (|| -> Result<(), String> {
            let mut file = OpenOptions::new()
                .create(true)
                .truncate(true)
                .write(true)
                .mode(0o600)
                .open(path)
                .map_err(|e| format!("failed to open private session file: {e}"))?;
            let _ = file.set_permissions(fs::Permissions::from_mode(0o600));
            file.write_all(body.as_bytes())
                .map_err(|e| format!("failed to write private session file: {e}"))?;
            file.sync_all()
                .map_err(|e| format!("failed to sync private session file: {e}"))
        })();
        body.zeroize();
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
