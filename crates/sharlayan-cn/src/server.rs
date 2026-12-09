use std::collections::BTreeMap;
use std::io::Read;
use std::time::Duration;

use serde::Deserialize;
use sharlayan_core::region::DataCenterRoute;

use crate::{CN_SERVER_JSON_BACKUP_URL, CN_SERVER_JSON_URL};

const MAX_SERVER_JSON_BYTES: u64 = 1024 * 1024;

#[derive(Debug, Deserialize)]
struct ServerJsonEnvelope {
    #[serde(rename = "resultCode")]
    result_code: i64,
    #[serde(rename = "resultMsg", default)]
    result_msg: Option<String>,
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
    id: serde_json::Value,
    name: String,
    #[serde(default)]
    open: Option<i32>,
    #[serde(default)]
    state: Option<i32>,
    #[serde(default)]
    order: i32,
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    meta: Option<String>,
}

fn parse_sub_area_id(val: &serde_json::Value, dc_name: &str) -> Result<String, String> {
    let raw = match val {
        serde_json::Value::String(s) => s.trim().to_string(),
        serde_json::Value::Number(n) => {
            if let Some(u) = n.as_u64() {
                u.to_string()
            } else if let Some(i) = n.as_i64() {
                i.to_string()
            } else {
                return Err(format!("non-integer Data Center id for {dc_name}"));
            }
        }
        _ => return Err(format!("invalid Data Center id type for {dc_name}")),
    };
    if raw.is_empty() {
        return Err(format!("empty Data Center id for {dc_name}"));
    }
    Ok(raw)
}

fn parse_launch_meta_map(raw_meta: &str, dc_name: &str) -> Result<BTreeMap<String, String>, String> {
    let trimmed = raw_meta.trim();
    if trimmed.is_empty() {
        return Ok(BTreeMap::new());
    }
    let raw_map: BTreeMap<String, serde_json::Value> = serde_json::from_str(trimmed)
        .map_err(|e| format!("invalid meta JSON for Data Center {dc_name}: {e}"))?;
    let mut out = BTreeMap::new();
    for (k, v) in raw_map {
        match v {
            serde_json::Value::String(s) => {
                out.insert(k, s);
            }
            serde_json::Value::Number(n) => {
                out.insert(k, n.to_string());
            }
            serde_json::Value::Bool(b) => {
                out.insert(k, b.to_string());
            }
            serde_json::Value::Null => {}
            _ => {
                return Err(format!(
                    "unsupported non-scalar value for meta key `{k}` in Data Center {dc_name}"
                ));
            }
        }
    }
    Ok(out)
}

/// Parses Shengqu V3 `server.json` payload into ordered `DataCenterRoute` entries.
pub fn parse_server_json(raw: &str) -> Result<Vec<DataCenterRoute>, String> {
    let env: ServerJsonEnvelope =
        serde_json::from_str(raw).map_err(|e| format!("invalid server.json format: {e}"))?;
    if env.result_code != 0 {
        return Err(format!(
            "server.json returned resultCode={} ({})",
            env.result_code,
            env.result_msg.unwrap_or_default()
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
        let id = parse_sub_area_id(&sub.id, &sub.name)?;
        let effective_open = sub.open.or(sub.state).unwrap_or(0);
        let status_clean = sub.status.unwrap_or_default().trim().to_string();
        let meta_str = sub.meta.unwrap_or_default();
        let launch_params = parse_launch_meta_map(&meta_str, &sub.name)?;
        routes.push(DataCenterRoute {
            id,
            name: sub.name,
            is_open: effective_open == 1,
            status_label: if status_clean.is_empty() {
                if effective_open == 1 {
                    "开放".to_string()
                } else {
                    "维护".to_string()
                }
            } else {
                status_clean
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
    fetch_cn_data_centers_from_urls(&[CN_SERVER_JSON_URL, CN_SERVER_JSON_BACKUP_URL])
}

fn fetch_cn_data_centers_from_urls(urls: &[&str]) -> Result<Vec<DataCenterRoute>, String> {
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(8))
        .timeout_read(Duration::from_secs(10))
        .build();

    let mut last_err = String::new();
    for &url in urls {
        match agent.get(url).call() {
            Ok(resp) => {
                let mut body_bytes = Vec::with_capacity(8 * 1024);
                if let Err(e) = resp
                    .into_reader()
                    .take(MAX_SERVER_JSON_BYTES + 1)
                    .read_to_end(&mut body_bytes)
                {
                    last_err = format!("failed reading server.json stream: {e}");
                    continue;
                }
                if body_bytes.len() as u64 > MAX_SERVER_JSON_BYTES {
                    last_err = "server.json exceeded 1 MiB safety limit".to_string();
                    continue;
                }
                let Ok(body) = String::from_utf8(body_bytes) else {
                    last_err = "server.json contained invalid UTF-8".to_string();
                    continue;
                };
                match parse_server_json(&body) {
                    Ok(routes) => return Ok(routes),
                    Err(e) => {
                        last_err = e;
                    }
                }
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

    #[test]
    fn parses_numeric_id_state_alias_null_fields_and_falls_back_on_corrupt_primary() {
        use std::io::Write as _;
        use std::net::TcpListener;
        use std::thread;

        let variant_json = r#"{"data":{"areaInfos":[{"subArea":[{"id":7,"name":"猫小胖","state":1,"order":2,"status":null,"meta":"{\"AreaID\":7,\"Dev.LobbyPort01\":54994,\"resetConfig\":false}"},{"id":"1","name":"陆行鸟","state":0,"order":1,"status":"","meta":null}]}]},"resultCode":0,"resultMsg":null}"#;
        let routes = parse_server_json(variant_json).unwrap();
        assert_eq!(routes.len(), 2);
        assert_eq!(routes[0].id, "1");
        assert!(!routes[0].is_open);
        assert_eq!(routes[0].status_label, "维护");
        assert_eq!(routes[1].id, "7");
        assert!(routes[1].is_open);
        assert_eq!(routes[1].status_label, "开放");
        assert_eq!(
            routes[1].launch_params.get("Dev.LobbyPort01").map(String::as_str),
            Some("54994")
        );

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let body_good = variant_json.to_string();
        let srv = thread::spawn(move || {
            for idx in 0..2 {
                let (mut s, _) = listener.accept().unwrap();
                let mut buf = [0u8; 1024];
                let _ = s.read(&mut buf);
                let body = if idx == 0 {
                    "<html>502 captive portal</html>"
                } else {
                    body_good.as_str()
                };
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = s.write_all(resp.as_bytes());
            }
        });
        let primary_url = format!("http://{addr}/primary/server.json");
        let backup_url = format!("http://{addr}/backup/server.json");
        let fetched =
            fetch_cn_data_centers_from_urls(&[primary_url.as_str(), backup_url.as_str()]).unwrap();
        assert_eq!(fetched.len(), 2);
        srv.join().unwrap();
    }
}
