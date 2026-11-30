use std::collections::BTreeMap;
use std::path::Path;

/// Supported FFXIV service regions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RegionKind {
    /// Mainland China (Shengqu Games / SDO V3).
    CnSdo,
    /// Global / International (Square EnixMogStation, reserved for community extension).
    GlobalSe,
}

/// Server routing entry for a selectable Data Center (e.g., 豆豆柴 / 莫古力 / 猫小胖 / 陆行鸟).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DataCenterRoute {
    pub id: String,
    pub name: String,
    pub is_open: bool,
    pub status_label: String,
    pub launch_params: BTreeMap<String, String>,
}

impl DataCenterRoute {
    /// Formats launch parameters as space-separated `key=value` tokens expected by `ffxiv_dx11.exe`.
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
}

/// Local vs. remote version comparison summary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VersionSummary {
    pub internal_version: String,
    pub display_version: String,
    pub engine_version: Option<String>,
}

/// Opaque handoff descriptor after authentication succeeds (never logged in plaintext).
#[derive(Clone)]
pub struct AuthHandoff {
    pub area_id: String,
    pub account_masked: String,
}

/// Extension point for region-specific Data Center discovery and launch preparation.
pub trait RegionProvider {
    fn region_kind(&self) -> RegionKind;
    fn read_local_version(&self, game_root: &Path) -> Result<VersionSummary, String>;
}
