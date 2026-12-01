//! Mainland China (Shengqu V3 / SDO) implementation for Sharlayan.
//!
//! Covers:
//! - `server.json` real-time Data Center discovery (`豆豆柴` / `莫古力` / `猫小胖` / `陆行鸟`)
//! - Native SDO CAS (`cas.sdo.com`) Daoyu QR, dynamic code, static password, push, and session reuse
//! - Read-only `SdoLoginComServer.tlb` parameter direction fix & `SdoComBridge` launch handoff
//! - `LocalVersion3.xml` and `ffxivgame.ver` local version parsing
//! - `ver2.dat` shortest-path patch graph planning (`0.0.0.x -> 0.0.0.y`)

pub mod auth;
pub mod cdn_auth;
pub mod com_bridge;
pub mod lan_bridge;
pub mod news;
pub mod server;
pub mod typelib;
pub mod updater;
pub mod zip_archive;

use std::collections::{HashMap, VecDeque};
use std::fs;
use std::path::Path;

use sharlayan_core::region::{DataCenterRoute, RegionKind, RegionProvider, VersionSummary};

pub const CN_LAUNCHER_ID: &str = "20";
pub const CN_PRE_APP_ID: &str = "791000814";
pub const CN_PRE_BRANCH_ID: &str = "8821";
pub const CN_GAME_APP_ID: &str = "100001900";
pub const CN_GAME_BRANCH_ID: &str = "8847";
pub const CN_GAME_ZONE_CODE: &str = "zone100001900_8847_v3";

pub const CN_SERVER_JSON_URL: &str =
    "https://v3launcher.jijiagames.com/v3launcher/server/100001900/8847/server.json";
pub const CN_SERVER_JSON_BACKUP_URL: &str =
    "https://v3launchertraffic1.jijiagames.com/v3launcher/server/100001900/8847/server.json";
pub const CN_VER2_DAT_URL: &str =
    "https://v3launcher.jijiagames.com/v3launcher/build/ver2data/100001900/8847/-1/ver2.dat";
pub const CN_ALL_FILES_LIST_URL: &str =
    "https://v3launcher.jijiagames.com/v3launcher/build/100001900/8847/client-all-files-list/client_all_files_list.dat";

/// Represents a single directed patch edge in Shengqu's `ver2.dat` manifest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PatchEdge {
    pub name: String,
    pub from: String,
    pub to: String,
    pub version_view: String,
    pub file_list_url: String,
    pub md5: String,
}

/// Mainland China (Shengqu SDO V3) provider.
#[derive(Debug, Default)]
pub struct CnSdoProvider;

impl RegionProvider for CnSdoProvider {
    fn region_kind(&self) -> RegionKind {
        RegionKind::CnSdo
    }

    fn read_local_version(&self, game_root: &Path) -> Result<VersionSummary, String> {
        let local_ver_xml_path = game_root.join("LocalVersion3.xml");
        let xml_raw = fs::read_to_string(&local_ver_xml_path).map_err(|e| {
            format!(
                "failed to read {}: {e}",
                local_ver_xml_path.to_string_lossy()
            )
        })?;
        let (internal_version, display_version) =
            parse_local_version_xml(&xml_raw, CN_GAME_ZONE_CODE)?;

        let engine_ver_path = game_root.join("ffxivgame.ver");
        let engine_version = fs::read_to_string(engine_ver_path)
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());

        Ok(VersionSummary {
            internal_version,
            display_version,
            engine_version,
        })
    }

    fn fetch_data_centers(&self) -> Result<Vec<DataCenterRoute>, String> {
        server::fetch_cn_data_centers()
    }
}

/// Parses Shengqu's `LocalVersion3.xml` (tolerating malformed `<?xmlversion=...?>` headers).
pub fn parse_local_version_xml(xml: &str, zone_tag: &str) -> Result<(String, String), String> {
    let open_tag = format!("<{zone_tag}>");
    let close_tag = format!("</{zone_tag}>");
    let start = xml
        .find(&open_tag)
        .ok_or_else(|| format!("missing <{zone_tag}> in LocalVersion3.xml"))?
        + open_tag.len();
    let end = xml[start..]
        .find(&close_tag)
        .ok_or_else(|| format!("missing </{zone_tag}> in LocalVersion3.xml"))?
        + start;

    let payload = xml[start..end].trim();
    let v = extract_json_string_field(payload, "v")
        .ok_or_else(|| "missing version.v field in LocalVersion3.xml payload".to_string())?;
    let view = extract_json_string_field(payload, "view").unwrap_or_else(|| v.clone());
    Ok((v, view))
}

fn extract_json_string_field(json_snippet: &str, key: &str) -> Option<String> {
    let needle = format!("\"{key}\"");
    let mut rest = json_snippet;
    while let Some(idx) = rest.find(&needle) {
        let after_key = &rest[idx + needle.len()..].trim_start();
        if let Some(after_colon) = after_key.strip_prefix(':') {
            let after_colon = after_colon.trim_start();
            if let Some(after_quote) = after_colon.strip_prefix('"') {
                if let Some(end_quote) = after_quote.find('"') {
                    return Some(after_quote[..end_quote].to_string());
                }
            }
        }
        rest = &rest[idx + needle.len()..];
    }
    None
}

/// Computes the shortest patch sequence from `current_ver` to `target_ver` using BFS
/// so multi-version jumps (e.g., `0.0.0.9 -> 0.0.0.11`) minimize redundant disk writes.
pub fn plan_shortest_patch_chain<'a>(
    current_ver: &str,
    target_ver: &str,
    edges: &'a [PatchEdge],
) -> Result<Vec<&'a PatchEdge>, String> {
    if current_ver == target_ver {
        return Ok(Vec::new());
    }

    let mut adj: HashMap<&str, Vec<usize>> = HashMap::new();
    for (idx, edge) in edges.iter().enumerate() {
        adj.entry(edge.from.as_str()).or_default().push(idx);
    }

    let mut queue = VecDeque::new();
    let mut parent: HashMap<&str, (&str, usize)> = HashMap::new();
    queue.push_back(current_ver);

    while let Some(ver) = queue.pop_front() {
        if ver == target_ver {
            break;
        }
        if let Some(edge_indices) = adj.get(ver) {
            for &edge_idx in edge_indices {
                let next_ver = edges[edge_idx].to.as_str();
                if next_ver != current_ver && !parent.contains_key(next_ver) {
                    parent.insert(next_ver, (ver, edge_idx));
                    queue.push_back(next_ver);
                }
            }
        }
    }

    if !parent.contains_key(target_ver) {
        return Err(format!(
            "no valid patch chain from {current_ver} to {target_ver}"
        ));
    }

    let mut chain = Vec::new();
    let mut cursor = target_ver;
    while cursor != current_ver {
        let &(prev_ver, edge_idx) = parent.get(cursor).unwrap();
        chain.push(&edges[edge_idx]);
        cursor = prev_ver;
    }
    chain.reverse();
    Ok(chain)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_real_rog_ally_local_version3_xml() {
        let raw = r#"<?xmlversion="1.0"encoding="utf-8"?><Root><zone100001900_8847_v3>{"product_name":"zone100001900_8847_v3","version":{"v":"0.0.0.30","view":"2026.10.06.0000.0000_7.57"}}</zone100001900_8847_v3></Root>"#;
        let (v, view) = parse_local_version_xml(raw, CN_GAME_ZONE_CODE).unwrap();
        assert_eq!(v, "0.0.0.30");
        assert_eq!(view, "2026.10.06.0000.0000_7.57");
    }

    #[test]
    fn plans_shortest_patch_chain_across_jump_packages() {
        let edges = vec![
            PatchEdge {
                name: "p8-9".into(),
                from: "0.0.0.8".into(),
                to: "0.0.0.9".into(),
                version_view: "7.4".into(),
                file_list_url: "/8-9.dat".into(),
                md5: "AAA".into(),
            },
            PatchEdge {
                name: "p9-10".into(),
                from: "0.0.0.9".into(),
                to: "0.0.0.10".into(),
                version_view: "7.40".into(),
                file_list_url: "/9-10.dat".into(),
                md5: "BBB".into(),
            },
            PatchEdge {
                name: "p10-11".into(),
                from: "0.0.0.10".into(),
                to: "0.0.0.11".into(),
                version_view: "7.41".into(),
                file_list_url: "/10-11.dat".into(),
                md5: "CCC".into(),
            },
            PatchEdge {
                name: "p9-11-jump".into(),
                from: "0.0.0.9".into(),
                to: "0.0.0.11".into(),
                version_view: "7.41".into(),
                file_list_url: "/9-11.dat".into(),
                md5: "DDD".into(),
            },
        ];

        let plan = plan_shortest_patch_chain("0.0.0.8", "0.0.0.11", &edges).unwrap();
        assert_eq!(plan.len(), 2);
        assert_eq!(plan[0].name, "p8-9");
        assert_eq!(plan[1].name, "p9-11-jump");
    }
}
