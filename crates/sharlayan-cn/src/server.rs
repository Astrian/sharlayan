use std::collections::BTreeMap;
use std::time::Duration;

use serde::Deserialize;
use sharlayan_core::region::DataCenterRoute;

use crate::{CN_SERVER_JSON_BACKUP_URL, CN_SERVER_JSON_URL};

#[derive(Debug, Deserialize)]
struct ServerJsonEnvelope {
    #[serde(rename = "resultCode")]
    result_code: i64,
    #[serde(rename = "resultMsg", default)]
    result_msg: String,
    data: Option<ServerJsonData>,
}

#[derive(Debug, Deserialize)]
struct ServerJsonData {
    #[serde(rename = "areaInfos", default)]
    area_infos: Vec<AreaInfoGroup>,
}

#[derive(Debug, Deserialize)]
struct AreaInfoGroup {
    #[serde(rename = "subArea", default)]
    sub_area: Vec<SubAreaEntry>,
}

#[derive(Debug, Deserialize)]
struct SubAreaEntry {
    id: String,
    name: String,
    #[serde(default)]
    open: i32,
    #[serde(default)]
    order: i32,
    #[serde(default)]
    status: String,
    #[serde(default)]
    meta: String,
}

/// Parses Shengqu V3 `server.json` payload into ordered `DataCenterRoute` entries.
pub fn parse_server_json(raw: &str) -> Result<Vec<DataCenterRoute>, String> {
    let env: ServerJsonEnvelope =
        serde_json::from_str(raw).map_err(|e| format!("invalid server.json format: {e}"))?;
    if env.result_code != 0 {
        return Err(format!(
            "server.json returned resultCode={} ({})",
            env.result_code, env.result_msg
        ));
    }

    let data = env
        .data
        .ok_or_else(|| "missing data object in server.json".to_string())?;

    let mut sub_areas: Vec<SubAreaEntry> = data
        .area_infos
        .into_iter()
        .flat_map(|g| g.sub_area)
        .collect();
    sub_areas.sort_by_key(|s| s.order);

    let mut routes = Vec::with_capacity(sub_areas.len());
    for sub in sub_areas {
        let launch_params: BTreeMap<String, String> = if sub.meta.trim().is_empty() {
            BTreeMap::new()
        } else {
            serde_json::from_str(&sub.meta)
                .map_err(|e| format!("invalid meta JSON for Data Center {}: {e}", sub.name))?
        };
        routes.push(DataCenterRoute {
            id: sub.id,
            name: sub.name,
            is_open: sub.open == 1,
            status_label: if sub.status.is_empty() {
                if sub.open == 1 {
                    "开放".to_string()
                } else {
                    "维护".to_string()
                }
            } else {
                sub.status
            },
            launch_params,
        });
    }

    if routes.is_empty() {
        return Err("server.json contained zero subArea entries".to_string());
    }
    Ok(routes)
}

/// Fetches real-time CN Data Center routes from primary CDN with automatic traffic backup fallback.
pub fn fetch_cn_data_centers() -> Result<Vec<DataCenterRoute>, String> {
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(8))
        .timeout_read(Duration::from_secs(10))
        .build();

    let mut last_err = String::new();
    for url in [CN_SERVER_JSON_URL, CN_SERVER_JSON_BACKUP_URL] {
        match agent.get(url).call() {
            Ok(resp) => {
                let body = resp
                    .into_string()
                    .map_err(|e| format!("failed reading {url}: {e}"))?;
                return parse_server_json(&body);
            }
            Err(e) => {
                last_err = crate::auth::format_redacted_ureq_error("server.json", e);
            }
        }
    }
    Err(format!("failed to fetch CN server.json ({last_err})"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_real_cn_v3_server_json_including_moogle_area6_lobby05() {
        let sample = r#"{"data":{"areaInfos":[{"id":"1","meta":"{}","name":"默认大区","order":1,"subArea":[{"domain":"","id":"8","ip":"","meta":"{\"AppID\":\"100001900\",\"AreaID\":\"8\",\"AreaOrder\":\"1\",\"AreaPatch\":\"ffxivpatch08.ff14.sdo.com\",\"DEV.MaxEntitledExpansionID\":\"1\",\"DXver\":\"9\",\"Dev.GMServerHost\":\"ffxivgm08.ff14.sdo.com\",\"Dev.LobbyHost01\":\"ffxivlobby08.ff14.sdo.com\",\"Dev.LobbyPort01\":\"54994\",\"Dev.SaveDataBankHost\":\"ffxivsdb08.ff14.sdo.com\",\"attribute_bit_map\":\"4\",\"resetConfig\":\"0\"}","name":"豆豆柴","open":1,"order":1,"status":"空闲","statusCode":1},{"domain":"211.27.89.22:35560","id":"6","ip":"","meta":"{\"AppID\":\"100001900\",\"AreaID\":\"6\",\"AreaOrder\":\"1\",\"AreaPatch\":\"ffxivpatch05.ff14.sdo.com\",\"DEV.MaxEntitledExpansionID\":\"1\",\"DXver\":\"9\",\"Dev.GMServerHost\":\"ffxivgm05.ff14.sdo.com\",\"Dev.LobbyHost01\":\"ffxivlobby05.ff14.sdo.com\",\"Dev.LobbyPort01\":\"54994\",\"Dev.SaveDataBankHost\":\"ffxivsdb05.ff14.sdo.com\",\"attribute_bit_map\":\"4\",\"resetConfig\":\"0\"}","name":"莫古力","open":1,"order":2,"status":"空闲","statusCode":1}]}]},"resultCode":0,"resultMsg":"success"}"#;

        let routes = parse_server_json(sample).unwrap();
        assert_eq!(routes.len(), 2);
        assert_eq!(routes[0].name, "豆豆柴");
        assert_eq!(routes[0].effective_area_id(), "8");
        assert_eq!(routes[1].name, "莫古力");
        assert_eq!(routes[1].effective_area_id(), "6");
        assert_eq!(
            routes[1].launch_params.get("Dev.LobbyHost01").map(String::as_str),
            Some("ffxivlobby05.ff14.sdo.com")
        );
        let args = routes[0].to_command_line_args();
        assert!(args.contains(&"AreaID=8".to_string()));
        assert!(args.contains(&"Dev.LobbyPort01=54994".to_string()));
    }
}
