//! Mainland China official launcher news, banners, portal links, and per-World server status client.
//!
//! Endpoints sourced from official `LauncherSkin3.0` (`swp.js` & `rtnav.js`):
//! - Banners (`CategoryCode=8319`)
//! - News (`CategoryCode=8324,8325,8326,8327`)
//! - Topics (`CategoryCode=5310,5311,5312,5313,5316`)
//! - Per-World status (`https://ff14act.web.sdo.com/api/serverStatus/getServerStatus`)

use std::io::Read;
use std::time::Duration;

use serde::Deserialize;

pub const CN_BANNER_LIST_URL: &str =
    "https://cqnews.web.sdo.com/api/news/newsList?gameCode=ff&CategoryCode=8319&pageIndex=0&pageSize=6";
pub const CN_NEWS_LIST_URL: &str =
    "https://cqnews.web.sdo.com/api/news/newsList?gameCode=ff&CategoryCode=8324,8325,8326,8327&pageIndex=0&pageSize=12";
pub const CN_TOPICS_LIST_URL: &str =
    "https://cqnews.web.sdo.com/api/news/newsList?gameCode=ff&CategoryCode=5310,5311,5312,5313,5316&pageIndex=0&pageSize=8";
pub const CN_WORLD_STATUS_URL: &str =
    "https://ff14act.web.sdo.com/api/serverStatus/getServerStatus";

/// Primary official portal links shown in the handheld Top Bar.
pub const PRIMARY_PORTAL_LINKS: &[(&str, &str)] = &[
    ("官方网站", "https://ff.web.sdo.com/"),
    ("购卡充值", "https://pay.sdo.com/item/GWPAY-100001900"),
    ("商城中心", "https://qu.sdo.com/game/1"),
    (
        "活动中心",
        "https://actff1.web.sdo.com/Project/20181018ffactive/index.html",
    ),
];

/// Secondary service links placed inside the Settings drawer (`超域传送` intentionally omitted).
pub const SECONDARY_PORTAL_LINKS: &[(&str, &str)] = &[
    ("石之家社区", "https://ff14risingstones.web.sdo.com/"),
    (
        "萌新招待",
        "https://actff1.web.sdo.com/20180707jifen/index.html",
    ),
    (
        "后勤补给站",
        "https://actff1.web.sdo.com/20180525ighzp/index.html",
    ),
    (
        "客服中心",
        "https://qryai.crm.sdo.com/?gameid=100001900&S=1",
    ),
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CnBannerItem {
    pub id: u64,
    pub title: String,
    pub image_url: String,
    pub link_url: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CnNewsBadge {
    Normal,
    Maintenance,
    Fault,
    Resolved,
    Important,
}

impl CnNewsBadge {
    pub fn label(self) -> Option<&'static str> {
        match self {
            Self::Normal => None,
            Self::Maintenance => Some("维护"),
            Self::Fault => Some("故障"),
            Self::Resolved => Some("修复"),
            Self::Important => Some("重要"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CnNewsItem {
    pub id: u64,
    pub title: String,
    pub date_short: String,
    pub summary: String,
    pub link_url: String,
    pub badge: CnNewsBadge,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CnWorldStatus {
    pub name: String,
    pub running: bool,
    pub is_new_preferred: bool,
    pub is_preferred: bool,
    pub can_create_char: bool,
}

impl CnWorldStatus {
    pub fn tier_label(&self) -> &'static str {
        if self.is_new_preferred {
            "特别优待"
        } else if self.is_preferred {
            "优待"
        } else {
            "通常"
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CnAreaWorldGroup {
    pub area_name: String,
    pub worlds: Vec<CnWorldStatus>,
}

#[derive(Debug, Clone, Default)]
pub struct CnLauncherFeed {
    pub banners: Vec<CnBannerItem>,
    pub news: Vec<CnNewsItem>,
    pub topics: Vec<CnNewsItem>,
    pub world_groups: Vec<CnAreaWorldGroup>,
}

#[derive(Deserialize)]
struct RawNewsEnvelope {
    #[serde(rename = "Data", default)]
    data: Vec<RawNewsRecord>,
}

#[derive(Deserialize)]
struct RawNewsRecord {
    #[serde(rename = "Id", default)]
    id: u64,
    #[serde(rename = "CategoryCode", default)]
    category_code: serde_json::Value,
    #[serde(rename = "HomeImagePath", default)]
    home_image_path: String,
    #[serde(rename = "OutLink", default)]
    out_link: String,
    #[serde(rename = "PublishDate", default)]
    publish_date: String,
    #[serde(rename = "Summary", default)]
    summary: String,
    #[serde(rename = "Title", default)]
    title: String,
    #[serde(rename = "TitleClass", default)]
    title_class: String,
}

#[derive(Deserialize)]
struct RawWorldStatusEnvelope {
    #[serde(rename = "Data", default)]
    data: Vec<RawAreaGroup>,
}

#[derive(Deserialize)]
struct RawAreaGroup {
    #[serde(rename = "AreaName", default)]
    area_name: String,
    #[serde(rename = "Group", default)]
    group: Vec<RawWorldEntry>,
}

#[derive(Deserialize)]
struct RawWorldEntry {
    #[serde(default)]
    name: String,
    #[serde(default)]
    runing: bool,
    #[serde(default)]
    isnew: bool,
    #[serde(default)]
    isupgrade: bool,
    #[serde(default)]
    iscreate: bool,
}

fn build_feed_agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(8))
        .timeout_read(Duration::from_secs(12))
        .user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64) Sharlayan/0.1")
        .build()
}

/// Fetches banners, official news, event topics, and per-World status (best-effort per section).
pub fn fetch_cn_launcher_feed() -> Result<CnLauncherFeed, String> {
    let agent = build_feed_agent();
    let mut feed = CnLauncherFeed::default();

    if let Ok(raw) = fetch_json_text(&agent, CN_BANNER_LIST_URL) {
        if let Ok(parsed) = parse_banners_json(&raw) {
            feed.banners = parsed;
        }
    }
    if let Ok(raw) = fetch_json_text(&agent, CN_NEWS_LIST_URL) {
        if let Ok(parsed) = parse_news_json(&raw, 7) {
            feed.news = parsed;
        }
    }
    if let Ok(raw) = fetch_json_text(&agent, CN_TOPICS_LIST_URL) {
        if let Ok(parsed) = parse_news_json(&raw, 5) {
            feed.topics = parsed;
        }
    }
    if let Ok(raw) = fetch_json_text(&agent, CN_WORLD_STATUS_URL) {
        if let Ok(parsed) = parse_world_status_json(&raw) {
            feed.world_groups = parsed;
        }
    }

    if feed.banners.is_empty() && feed.news.is_empty() && feed.world_groups.is_empty() {
        return Err("未能拉取到官方资讯与服务器状态，请检查网络连接".to_string());
    }
    Ok(feed)
}

/// Downloads a banner image (`JPEG`/`PNG`, capped at 4 MiB) for native GPU texture display.
pub fn fetch_banner_image_bytes(image_url: &str) -> Result<Vec<u8>, String> {
    let trimmed = image_url.trim();
    if !trimmed.starts_with("https://") && !trimmed.starts_with("http://") {
        return Err("invalid banner image URL".to_string());
    }
    let agent = build_feed_agent();
    let resp = agent
        .get(trimmed)
        .call()
        .map_err(|e| format!("failed downloading banner image: {e}"))?;
    let mut bytes = Vec::with_capacity(128 * 1024);
    resp.into_reader()
        .take(4 * 1024 * 1024)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("failed reading banner image stream: {e}"))?;
    Ok(bytes)
}

pub fn parse_banners_json(raw: &str) -> Result<Vec<CnBannerItem>, String> {
    let env: RawNewsEnvelope =
        serde_json::from_str(strip_optional_jsonp(raw)).map_err(|e| format!("banner JSON: {e}"))?;
    Ok(env
        .data
        .into_iter()
        .filter(|r| !r.home_image_path.trim().is_empty())
        .map(|r| {
            let link_url = resolve_article_link(&r.out_link, r.id);
            CnBannerItem {
                id: r.id,
                title: r.title.trim().to_string(),
                image_url: r.home_image_path.trim().to_string(),
                link_url,
            }
        })
        .collect())
}

pub fn parse_news_json(raw: &str, max_items: usize) -> Result<Vec<CnNewsItem>, String> {
    let env: RawNewsEnvelope =
        serde_json::from_str(strip_optional_jsonp(raw)).map_err(|e| format!("news JSON: {e}"))?;
    let mut out = Vec::with_capacity(max_items);
    for r in env.data {
        // Official `swp.js` filters out placeholder entries with Summary == "333"
        if r.summary.trim() == "333" || r.title.trim().is_empty() {
            continue;
        }
        let cat_code = r
            .category_code
            .as_u64()
            .map(|n| n.to_string())
            .or_else(|| r.category_code.as_str().map(str::to_owned))
            .unwrap_or_default();
        let badge = if r.title_class.eq_ignore_ascii_case("Strong") {
            CnNewsBadge::Important
        } else {
            match cat_code.as_str() {
                "8325" => CnNewsBadge::Maintenance,
                "8326" => CnNewsBadge::Fault,
                "8327" => CnNewsBadge::Resolved,
                _ => CnNewsBadge::Normal,
            }
        };
        let date_short = format_short_date(&r.publish_date);
        let link_url = resolve_article_link(&r.out_link, r.id);
        out.push(CnNewsItem {
            id: r.id,
            title: r.title.trim().to_string(),
            date_short,
            summary: r.summary.trim().to_string(),
            link_url,
            badge,
        });
        if out.len() >= max_items {
            break;
        }
    }
    Ok(out)
}

pub fn parse_world_status_json(raw: &str) -> Result<Vec<CnAreaWorldGroup>, String> {
    let slice = strip_optional_jsonp(raw);
    let groups = if slice.starts_with('[') {
        serde_json::from_str::<Vec<RawAreaGroup>>(slice)
            .map_err(|e| format!("world status array JSON: {e}"))?
    } else {
        let env: RawWorldStatusEnvelope =
            serde_json::from_str(slice).map_err(|e| format!("world status JSON: {e}"))?;
        env.data
    };

    Ok(groups
        .into_iter()
        .map(|g| CnAreaWorldGroup {
            area_name: g.area_name.trim().to_string(),
            worlds: g
                .group
                .into_iter()
                .filter(|w| !w.name.trim().is_empty() && w.name.trim() != "—")
                .map(|w| CnWorldStatus {
                    name: w.name.trim().to_string(),
                    running: w.runing,
                    is_new_preferred: w.isnew,
                    is_preferred: w.isupgrade,
                    can_create_char: w.iscreate,
                })
                .collect(),
        })
        .collect())
}

fn resolve_article_link(out_link: &str, id: u64) -> String {
    let t = out_link.trim();
    if t.starts_with("https://") || t.starts_with("http://") {
        t.to_string()
    } else {
        format!("https://ff.web.sdo.com/web7/news/news.html?id={id}")
    }
}

fn format_short_date(raw: &str) -> String {
    let date_part = raw.split_whitespace().next().unwrap_or(raw).trim();
    date_part.replace('/', "-")
}

fn strip_optional_jsonp(s: &str) -> &str {
    let t = s.trim();
    if t.starts_with('{') || t.starts_with('[') {
        return t;
    }
    if let (Some(l), Some(r)) = (t.find('('), t.rfind(')')) {
        if l < r {
            return t[l + 1..r].trim();
        }
    }
    t
}

fn fetch_json_text(agent: &ureq::Agent, url: &str) -> Result<String, String> {
    agent
        .get(url)
        .call()
        .map_err(|e| format!("GET {url} failed: {e}"))?
        .into_string()
        .map_err(|e| format!("reading {url} failed: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_real_cn_news_banners_and_world_status_envelopes() {
        let news_json = r#"{"Data":[{"Id":396041,"CategoryCode":8325,"HomeImagePath":"","OutLink":"","PublishDate":"2026/11/27 19:57:44","Summary":"维护公告","Title":"《最终幻想14》12月1日全区全服更新维护公告","TitleClass":""},{"Id":1,"CategoryCode":8324,"Summary":"333","Title":"Hidden"}]}"#;
        let items = parse_news_json(news_json, 7).unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].badge, CnNewsBadge::Maintenance);
        assert_eq!(items[0].date_short, "2026-11-27");
        assert_eq!(
            items[0].link_url,
            "https://ff.web.sdo.com/web7/news/news.html?id=396041"
        );

        let worlds_json = r#"{"IsSuccess":true,"Data":[{"AreaName":"陆行鸟","Group":[{"name":"拉诺西亚","runing":true,"isnew":false,"iscreate":false,"isupgrade":true}]}]}"#;
        let groups = parse_world_status_json(worlds_json).unwrap();
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].area_name, "陆行鸟");
        assert_eq!(groups[0].worlds[0].name, "拉诺西亚");
        assert_eq!(groups[0].worlds[0].tier_label(), "优待");
    }
}
