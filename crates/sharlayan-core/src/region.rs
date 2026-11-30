use std::collections::BTreeMap;
use std::fmt;
use std::path::Path;

use serde::{Deserialize, Serialize};
use zeroize::{Zeroize, ZeroizeOnDrop};

/// Supported FFXIV service regions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RegionKind {
    /// Mainland China (Shengqu Games / SDO V3).
    CnSdo,
    /// Global / International (Square Enix MogStation, reserved for community extension).
    GlobalSe,
}

/// Server routing entry for a selectable Data Center (e.g., 豆豆柴 / 莫古力 / 猫小胖 / 陆行鸟).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DataCenterRoute {
    pub id: String,
    pub name: String,
    pub is_open: bool,
    pub status_label: String,
    pub launch_params: BTreeMap<String, String>,
}

impl DataCenterRoute {
    /// Formats launch parameters as `key=value` tokens expected by `ffxiv_dx11.exe`.
    pub fn to_command_line_args(&self) -> Vec<String> {
        self.launch_params
            .iter()
            .map(|(k, v)| {
                if v.is_empty() {
                    k.clone()
                } else {
                    format!("{k}={v}")
                }
            })
            .collect()
    }

    /// Resolves the `AreaID` inside `meta` (falling back to `self.id`).
    pub fn effective_area_id(&self) -> &str {
        self.launch_params
            .get("AreaID")
            .map(String::as_str)
            .unwrap_or(&self.id)
    }
}

/// Local vs. remote version comparison summary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VersionSummary {
    pub internal_version: String,
    pub display_version: String,
    pub engine_version: Option<String>,
}

/// Public summary of an authenticated handoff (safe for UI display).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthHandoff {
    pub area_id: String,
    pub account_masked: String,
}

/// Ephemeral game launch credential container.
///
/// Security Redline: automatically zeroed on drop; `Debug` strictly redacts `ticket` and `snda_id`.
#[derive(Clone, Zeroize, ZeroizeOnDrop)]
pub struct SensitiveTicket {
    ticket: String,
    snda_id: String,
    area_id: String,
    account_masked: String,
}

impl SensitiveTicket {
    pub fn new(ticket: String, snda_id: String, area_id: String, account_masked: String) -> Self {
        Self {
            ticket,
            snda_id,
            area_id,
            account_masked,
        }
    }

    pub fn ticket(&self) -> &str {
        &self.ticket
    }

    pub fn snda_id(&self) -> &str {
        &self.snda_id
    }

    pub fn area_id(&self) -> &str {
        &self.area_id
    }

    pub fn account_masked(&self) -> &str {
        &self.account_masked
    }

    pub fn public_handoff(&self) -> AuthHandoff {
        AuthHandoff {
            area_id: self.area_id.clone(),
            account_masked: self.account_masked.clone(),
        }
    }
}

impl fmt::Debug for SensitiveTicket {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SensitiveTicket")
            .field("ticket", &format!("[REDACTED len={}]", self.ticket.len()))
            .field("snda_id", &format!("[REDACTED len={}]", self.snda_id.len()))
            .field("area_id", &self.area_id)
            .field("account_masked", &self.account_masked)
            .finish()
    }
}

/// Masks an account identifier so full phone numbers, emails, or IDs are never printed.
pub fn mask_account(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return "已认证账号".to_string();
    }
    if let Some((local, domain)) = trimmed.split_once('@') {
        let chars: Vec<char> = local.chars().collect();
        let prefix: String = chars.iter().take(2).collect();
        return format!("{prefix}***@{domain}");
    }
    let chars: Vec<char> = trimmed.chars().collect();
    if chars.len() >= 7 {
        let head: String = chars[..3].iter().collect();
        let tail: String = chars[chars.len() - 3..].iter().collect();
        format!("{head}****{tail}")
    } else if chars.len() >= 3 {
        let head: String = chars[..1].iter().collect();
        let tail: String = chars[chars.len() - 1..].iter().collect();
        format!("{head}***{tail}")
    } else {
        "***".to_string()
    }
}

/// Extension point for region-specific Data Center discovery and launch preparation.
pub trait RegionProvider {
    fn region_kind(&self) -> RegionKind;
    fn read_local_version(&self, game_root: &Path) -> Result<VersionSummary, String>;
    fn fetch_data_centers(&self) -> Result<Vec<DataCenterRoute>, String>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn masks_accounts_and_redacts_sensitive_ticket_debug() {
        assert_eq!(mask_account("13812345678"), "138****678");
        assert_eq!(mask_account("warrior@eorzea.cn"), "wa***@eorzea.cn");

        let secret = SensitiveTicket::new(
            "SECRET_TICKET_VALUE".into(),
            "1234567890".into(),
            "8".into(),
            mask_account("13812345678"),
        );
        let dbg = format!("{secret:?}");
        assert!(!dbg.contains("SECRET_TICKET_VALUE"));
        assert!(!dbg.contains("1234567890"));
        assert!(dbg.contains("REDACTED"));
    }
}
