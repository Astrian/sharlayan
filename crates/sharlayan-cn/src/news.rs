//! Mainland China official launcher news, banners, portal links, and per-World server status client.
//!
//! Endpoints sourced from official `LauncherSkin3.0` (`swp.js` & `rtnav.js`):
//! - Banners (`CategoryCode=8319`)
//! - News (`CategoryCode=8324,8325,8326,8327`)
//! - Topics (`CategoryCode=5310,5311,5312,5313,5316`)
//! - Per-World status (`https://ff14act.web.sdo.com/api/serverStatus/getServerStatus`)

use std::env;
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::Deserialize;
use sharlayan_core::md5::Md5Hasher;
use sharlayan_core::patch::{create_exclusive_patch_temp_file, sync_parent_dir};

use crate::cdn_auth::CdnAuthSigner;
use crate::updater::{build_apppc_file_url, derive_cn_backup_cdn_url, parse_all_files_list};

const MAX_FEED_JSON_BYTES: u64 = 4 * 1024 * 1024;
const MAX_LAUNCHER_IMAGE_BYTES: u64 = 4 * 1024 * 1024;

pub(crate) fn is_supported_image_magic(bytes: &[u8]) -> bool {
    (bytes.len() >= 3 && bytes[0..3] == [0xFF, 0xD8, 0xFF])
        || (bytes.len() >= 8 && bytes[0..8] == [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A])
}

pub const CN_BANNER_LIST_URL: &str =
    "https://cqnews.web.sdo.com/api/news/newsList?gameCode=ff&CategoryCode=8319&pageIndex=0&pageSize=6";
pub const CN_NEWS_LIST_URL: &str =
    "https://cqnews.web.sdo.com/api/news/newsList?gameCode=ff&CategoryCode=8324,8325,8326,8327&pageIndex=0&pageSize=12";
pub const CN_TOPICS_LIST_URL: &str =
    "https://cqnews.web.sdo.com/api/news/newsList?gameCode=ff&CategoryCode=5310,5311,5312,5313,5316&pageIndex=0&pageSize=8";
pub const CN_WALLPAPER_LIST_URL: &str =
    "https://cqnews.web.sdo.com/api/news/newsList?gameCode=ff&CategoryCode=8322&pageIndex=0&pageSize=20";
pub const CN_WORLD_STATUS_URL: &str =
    "https://ff14act.web.sdo.com/api/serverStatus/getServerStatus";
pub const CN_PRE_ALL_FILES_LIST_URL: &str =
    "https://ff.autopatch.sdo.com/v3launcher/build/791000814/8821/client-all-files-list/client_all_files_list.dat";
pub const CN_PRE_ALL_FILES_LIST_BACKUP_URL: &str =
    "https://fftraffic1.jijiagames.com/v3launcher/build/791000814/8821/client-all-files-list/client_all_files_list.dat";

/// 3×2 Bento Quick Links (`78:3608` on `Main - news page`).
pub const BENTO_QUICK_LINKS: &[(&str, &str)] = &[
    ("官方网站", "https://ff.web.sdo.com/"),
    ("游戏充值", "https://pay.sdo.com/item/GWPAY-100001900"),
    ("商城中心", "https://qu.sdo.com/game/1"),
    (
        "玩家服务",
        "https://qryai.crm.sdo.com/?gameid=100001900&S=1",
    ),
    (
        "新人招待",
        "https://actff1.web.sdo.com/20250713_ZhaoDaiNew/index.html#/index",
    ),
    (
        "后勤补给站",
        "https://actff1.web.sdo.com/project/141028dgf/index.html",
    ),
];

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
        "https://actff1.web.sdo.com/20250713_ZhaoDaiNew/index.html#/index",
    ),
    (
        "后勤补给站",
        "https://actff1.web.sdo.com/project/141028dgf/index.html",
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
pub enum CnNewsTagKind {
    None,
    Maintenance,
    Fault,
    Resolved,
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
    pub date_mm_dd: String,
    pub summary: String,
    pub link_url: String,
    pub badge: CnNewsBadge,
    pub tag_kind: CnNewsTagKind,
    pub is_important: bool,
    pub is_new: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CnWorldStatus {
    pub name: String,
    pub running: bool,
    pub is_new_preferred: bool,
    pub is_preferred: bool,
    pub transfer_in: bool,
    pub transfer_out: bool,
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

    /// Label shown on the bottom-right of Figma `World tile` (`162:3568`): empty on standard worlds.
    pub fn special_tag(&self) -> &'static str {
        if self.is_new_preferred {
            "特别优待"
        } else if self.is_preferred {
            "优待"
        } else {
            ""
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
    pub wallpapers: Vec<CnBannerItem>,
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
    #[serde(rename = "IsSuccess")]
    is_success: Option<bool>,
    #[serde(rename = "Message", default)]
    message: Option<String>,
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
    isint: bool,
    #[serde(default)]
    isout: bool,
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

/// Fetches banners, official news, event topics, per-World status, and official wallpapers (best-effort per section).
pub fn fetch_cn_launcher_feed() -> Result<CnLauncherFeed, String> {
    let agent = build_feed_agent();
    let mut feed = CnLauncherFeed::default();

    if let Ok(raw) = fetch_json_text(&agent, CN_BANNER_LIST_URL) {
        if let Ok(parsed) = parse_banners_json(&raw) {
            feed.banners = parsed;
        }
    }
    let now_unix = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .ok();

    if let Ok(raw) = fetch_json_text(&agent, CN_NEWS_LIST_URL) {
        if let Ok(parsed) = parse_news_json_with_cutoff(&raw, 7, 24, now_unix) {
            feed.news = parsed;
        }
    }
    if let Ok(raw) = fetch_json_text(&agent, CN_TOPICS_LIST_URL) {
        // Official `swp.js` (`topscrollFun`) takes 4 topics with a 72h `NEW` cutoff; topics carry no category badge
        if let Ok(mut parsed) = parse_news_json_with_cutoff(&raw, 4, 72, now_unix) {
            for t in &mut parsed {
                t.tag_kind = CnNewsTagKind::None;
                t.is_important = false;
                t.badge = CnNewsBadge::Normal;
            }
            feed.topics = parsed;
        }
    }
    if let Ok(raw) = fetch_json_text(&agent, CN_WORLD_STATUS_URL) {
        if let Ok(parsed) = parse_world_status_json(&raw) {
            feed.world_groups = parsed;
        }
    }
    if let Ok(raw) = fetch_json_text(&agent, CN_WALLPAPER_LIST_URL) {
        if let Ok(mut parsed) = parse_banners_json(&raw) {
            parsed.truncate(7);
            feed.wallpapers = parsed;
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
        .map_err(|e| crate::auth::format_redacted_ureq_error("failed downloading banner image", e))?;
    let mut bytes = Vec::with_capacity(128 * 1024);
    resp.into_reader()
        .take(MAX_LAUNCHER_IMAGE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("failed reading banner image stream: {e}"))?;
    if bytes.len() as u64 > MAX_LAUNCHER_IMAGE_BYTES {
        return Err("banner image exceeded 4 MiB safety limit".to_string());
    }
    if !is_supported_image_magic(&bytes) {
        return Err("downloaded banner response is not a valid JPEG or PNG image".to_string());
    }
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
    let now_unix = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .ok();
    parse_news_json_with_cutoff(raw, max_items, 24, now_unix)
}

pub fn parse_news_json_with_cutoff(
    raw: &str,
    max_items: usize,
    new_cutoff_hours: u64,
    now_unix_sec: Option<i64>,
) -> Result<Vec<CnNewsItem>, String> {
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
        let is_important = r.title_class.trim().eq_ignore_ascii_case("Strong");
        let tag_kind = match cat_code.as_str() {
            "8325" => CnNewsTagKind::Maintenance,
            "8326" => CnNewsTagKind::Fault,
            "8327" => CnNewsTagKind::Resolved,
            _ => CnNewsTagKind::None,
        };
        let badge = if is_important {
            CnNewsBadge::Important
        } else {
            match tag_kind {
                CnNewsTagKind::Maintenance => CnNewsBadge::Maintenance,
                CnNewsTagKind::Fault => CnNewsBadge::Fault,
                CnNewsTagKind::Resolved => CnNewsBadge::Resolved,
                CnNewsTagKind::None => CnNewsBadge::Normal,
            }
        };
        let date_short = format_short_date(&r.publish_date);
        let date_mm_dd = format_mm_dd(&date_short);
        let is_new = match (
            now_unix_sec,
            parse_beijing_datetime_unix_sec(&r.publish_date),
        ) {
            (Some(now_s), Some(pub_s)) => now_s < pub_s + (new_cutoff_hours as i64) * 3600,
            _ => false,
        };
        let link_url = resolve_article_link(&r.out_link, r.id);
        out.push(CnNewsItem {
            id: r.id,
            title: r.title.trim().to_string(),
            date_short,
            date_mm_dd,
            summary: r.summary.trim().to_string(),
            link_url,
            badge,
            tag_kind,
            is_important,
            is_new,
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
        if env.is_success == Some(false) {
            return Err(format!(
                "world status API reported IsSuccess=false ({})",
                env.message.unwrap_or_default()
            ));
        }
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
                    transfer_in: w.isint,
                    transfer_out: w.isout,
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

fn format_mm_dd(date_short: &str) -> String {
    let mut parts = date_short.split('-');
    if let (Some(_year), Some(m), Some(d)) = (parts.next(), parts.next(), parts.next()) {
        format!("{:0>2}-{:0>2}", m.trim(), d.trim())
    } else {
        date_short.to_string()
    }
}

/// Parses `"YYYY/MM/DD HH:mm:ss"` or `"YYYY-MM-DD HH:mm:ss"` in Beijing Time (`UTC+8`) into UTC Unix seconds.
fn parse_beijing_datetime_unix_sec(raw: &str) -> Option<i64> {
    let mut ws = raw.split_whitespace();
    let date_s = ws.next()?;
    let time_s = ws.next().unwrap_or("00:00:00");

    let mut dp = date_s.split(['/', '-']);
    let year: i64 = dp.next()?.parse().ok()?;
    let month: u32 = dp.next()?.parse().ok()?;
    let day: u32 = dp.next()?.parse().ok()?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }

    let mut tp = time_s.split(':');
    let hour: i64 = tp.next().and_then(|s| s.parse().ok()).unwrap_or(0);
    let min: i64 = tp.next().and_then(|s| s.parse().ok()).unwrap_or(0);
    let sec: i64 = tp.next().and_then(|s| s.parse().ok()).unwrap_or(0);
    if !(0..24).contains(&hour) || !(0..60).contains(&min) || !(0..60).contains(&sec) {
        return None;
    }

    // Howard Hinnant civil-from-days inverse (`1970-01-01` = day 0)
    let y = year - i64::from(month <= 2);
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let m = month as i64;
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + (day as i64) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;

    let cst_secs = days * 86_400 + hour * 3600 + min * 60 + sec;
    Some(cst_secs - 8 * 3600)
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
    let resp = agent
        .get(url)
        .call()
        .map_err(|e| crate::auth::format_redacted_ureq_error("GET news feed failed", e))?;
    let mut buf = Vec::with_capacity(16 * 1024);
    resp.into_reader()
        .take(MAX_FEED_JSON_BYTES + 1)
        .read_to_end(&mut buf)
        .map_err(|e| format!("reading news feed failed: {e}"))?;
    if buf.len() as u64 > MAX_FEED_JSON_BYTES {
        return Err("news feed payload exceeded 4 MiB safety cap".to_string());
    }
    String::from_utf8(buf).map_err(|e| format!("news feed invalid UTF-8: {e}"))
}

pub fn default_m_def_cache_path() -> Option<PathBuf> {
    if let Some(xdg) = env::var_os("XDG_CACHE_HOME").filter(|s| !s.is_empty()) {
        return Some(PathBuf::from(xdg).join("sharlayan/m_def.jpg"));
    }
    env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache/sharlayan/m_def.jpg"))
}

fn read_validated_local_image(path: &Path, min_bytes: u64) -> Option<Vec<u8>> {
    let meta = fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() <= min_bytes || meta.len() > MAX_LAUNCHER_IMAGE_BYTES {
        return None;
    }
    let bytes = fs::read(path).ok()?;
    if bytes.len() as u64 <= min_bytes
        || bytes.len() as u64 > MAX_LAUNCHER_IMAGE_BYTES
        || !is_supported_image_magic(&bytes)
    {
        return None;
    }
    Some(bytes)
}

/// Discovers and reads the official high-key silver-mist launcher background (`m_def.jpg`)
/// read-only from the user's local FFXIV CN installation (`Launcher3Update/LauncherSkin3.0` or
/// `LauncherSkin3.0`) or XDG cache without bundling copyrighted assets in Git.
pub fn load_local_m_def_background(
    client_root: Option<&Path>,
    compat_data: Option<&Path>,
) -> Option<Vec<u8>> {
    const REL_SKINS: &[&str] = &[
        "Launcher3Update/LauncherSkin3.0/images/m_def.jpg",
        "LauncherSkin3.0/images/m_def.jpg",
    ];
    let mut candidates: Vec<PathBuf> = Vec::new();
    let push_root_variants = |out: &mut Vec<PathBuf>, base: &Path| {
        for rel in REL_SKINS {
            out.push(base.join(rel));
        }
    };

    if let Some(root) = client_root {
        push_root_variants(&mut candidates, root);
        push_root_variants(&mut candidates, &root.join("game"));
        if let Some(parent) = root.parent() {
            push_root_variants(&mut candidates, parent);
        }
    }
    if let Some(cd) = compat_data {
        let drive_c = if cd.ends_with("drive_c") {
            cd.to_path_buf()
        } else if cd.ends_with("pfx") {
            cd.join("drive_c")
        } else if cd.join("pfx/drive_c").is_dir() || !cd.join("drive_c").is_dir() {
            cd.join("pfx/drive_c")
        } else {
            cd.join("drive_c")
        };
        push_root_variants(&mut candidates, &drive_c.join("FF14"));
        push_root_variants(
            &mut candidates,
            &drive_c.join("Program Files/上海数龙科技有限公司/最终幻想XIV"),
        );
        push_root_variants(
            &mut candidates,
            &drive_c.join("Program Files (x86)/上海数龙科技有限公司/最终幻想XIV"),
        );
    }
    if let Some(home) = env::var_os("HOME").map(PathBuf::from) {
        push_root_variants(
            &mut candidates,
            &home.join(".local/share/ff14-cn/pfx/drive_c/Program Files/上海数龙科技有限公司/最终幻想XIV"),
        );
    }
    if let Some(cache_path) = default_m_def_cache_path() {
        candidates.push(cache_path);
    }

    for path in candidates {
        if let Some(bytes) = read_validated_local_image(&path, 512) {
            return Some(bytes);
        }
    }
    None
}

/// Loads the configured official character wallpaper (`CategoryCode=8322`, e.g. `"bg1"`..`"bg14"`)
/// from `$XDG_CACHE_HOME/sharlayan/wallpapers/` or Shengqu's news API, falling back to `m_def.jpg`.
pub fn load_or_fetch_launcher_background(
    client_root: Option<&Path>,
    compat_data: Option<&Path>,
    wallpaper_key: Option<&str>,
) -> Option<Vec<u8>> {
    if let Some(raw_key) = wallpaper_key
        .map(str::trim)
        .filter(|k| !k.is_empty() && !k.eq_ignore_ascii_case("default"))
    {
        if let Some(bytes) = load_or_fetch_character_wallpaper(raw_key) {
            return Some(bytes);
        }
    }
    load_or_fetch_m_def_background(client_root, compat_data)
}

fn wallpaper_cache_path_for_key(safe_key: &str) -> Option<PathBuf> {
    if let Some(xdg) = env::var_os("XDG_CACHE_HOME").filter(|s| !s.is_empty()) {
        return Some(
            PathBuf::from(xdg)
                .join("sharlayan/wallpapers")
                .join(format!("{safe_key}.jpg")),
        );
    }
    env::var_os("HOME").map(|h| {
        PathBuf::from(h)
            .join(".cache/sharlayan/wallpapers")
            .join(format!("{safe_key}.jpg"))
    })
}

/// Computes the stable cache key for a `CategoryCode=8322` official wallpaper entry
/// (using `title` if ASCII-safe like `"bg1"`, otherwise `"wp_<id>"`).
pub fn wallpaper_key_for_item(item: &CnBannerItem) -> String {
    let clean: String = item
        .title
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
        .collect();
    if !clean.is_empty() {
        clean
    } else {
        format!("wp_{}", item.id)
    }
}

/// Loads a `CategoryCode=8322` wallpaper from XDG disk cache (`< 1ms`) or downloads and caches it.
pub fn load_or_fetch_wallpaper_item_bytes(item: &CnBannerItem) -> Result<Vec<u8>, String> {
    let safe_key = wallpaper_key_for_item(item);
    if let Some(cache_path) = wallpaper_cache_path_for_key(&safe_key) {
        if let Some(bytes) = read_validated_local_image(&cache_path, 1024) {
            return Ok(bytes);
        }
    }
    let bytes = fetch_banner_image_bytes(&item.image_url)?;
    if bytes.len() <= 1024 {
        return Err("downloaded wallpaper image too small".to_string());
    }
    if let Some(cache_path) = wallpaper_cache_path_for_key(&safe_key) {
        let _ = write_atomic_cache_file(&cache_path, &bytes);
    }
    Ok(bytes)
}

fn load_or_fetch_character_wallpaper(key: &str) -> Option<Vec<u8>> {
    let safe_key: String = key
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
        .collect();
    if safe_key.is_empty() {
        return None;
    }

    if let Some(cache_path) = wallpaper_cache_path_for_key(&safe_key) {
        if let Some(bytes) = read_validated_local_image(&cache_path, 1024) {
            return Some(bytes);
        }
    }

    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(6))
        .timeout_read(Duration::from_secs(12))
        .build();

    let raw = fetch_json_text(&agent, CN_WALLPAPER_LIST_URL).ok()?;
    let items = parse_banners_json(&raw).ok()?;
    let matched = items
        .iter()
        .find(|item| wallpaper_key_for_item(item).eq_ignore_ascii_case(&safe_key))
        .or_else(|| {
            if safe_key.eq_ignore_ascii_case("character") {
                items.first()
            } else {
                None
            }
        })?;

    load_or_fetch_wallpaper_item_bytes(matched).ok()
}

/// Loads `m_def.jpg` locally (`< 1ms`), or automatically downloads, MD5-verifies, and caches it
/// from Shengqu's `791000814/8821` launcher manifest when no official launcher shell is installed.
pub fn load_or_fetch_m_def_background(
    client_root: Option<&Path>,
    compat_data: Option<&Path>,
) -> Option<Vec<u8>> {
    if let Some(local) = load_local_m_def_background(client_root, compat_data) {
        return Some(local);
    }

    let bytes = fetch_remote_m_def_background().ok()?;
    if let Some(cache_path) = default_m_def_cache_path() {
        let _ = write_atomic_cache_file(&cache_path, &bytes);
    }
    Some(bytes)
}

/// Fetches and MD5-verifies `LauncherSkin3.0/images/m_def.jpg` directly from Shengqu's `791000814/8821` CDN.
pub fn fetch_remote_m_def_background() -> Result<Vec<u8>, String> {
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(6))
        .timeout_read(Duration::from_secs(12))
        .build();

    let manifest_text = fetch_json_text(&agent, CN_PRE_ALL_FILES_LIST_URL)
        .or_else(|_| fetch_json_text(&agent, CN_PRE_ALL_FILES_LIST_BACKUP_URL))?;
    let manifest = parse_all_files_list(&manifest_text)?;

    let entry = manifest
        .files
        .iter()
        .find(|f| f.rel_path.ends_with("LauncherSkin3.0/images/m_def.jpg"))
        .ok_or_else(|| "m_def.jpg entry not found in 791000814 manifest".to_string())?;
    if entry.size == 0 || entry.size > MAX_LAUNCHER_IMAGE_BYTES {
        return Err(format!("unexpected m_def.jpg manifest size: {}", entry.size));
    }

    let primary_url = build_apppc_file_url(
        &manifest.apppc_base_url,
        &manifest.app_id,
        &manifest.v3_version,
        &entry.rel_path,
    );
    let backup_url = derive_cn_backup_cdn_url(&primary_url);
    let mut url_candidates = vec![primary_url.clone()];
    if backup_url != primary_url {
        url_candidates.push(backup_url);
    }

    // 1. `791000814` on `ff.autopatch.sdo.com` runs in `No Auth` mode (direct GET without Wangsu prefix)
    let mut last_err = String::from("no candidate URLs attempted");
    for raw_url in &url_candidates {
        match download_and_verify_asset(&agent, None, raw_url, entry.size, &entry.md5_upper) {
            Ok(bytes) => return Ok(bytes),
            Err(err) => last_err = err,
        }
    }

    // 2. Fallback to `v3ctrl.xml` signed GET if CDN ever enables Wangsu anti-leech on `791000814`
    if let Ok(signers) = CdnAuthSigner::fetch_launcher_shell_signers(&agent) {
        for signer in &signers {
            for raw_url in &url_candidates {
                match download_and_verify_asset(
                    &agent,
                    Some(signer),
                    raw_url,
                    entry.size,
                    &entry.md5_upper,
                ) {
                    Ok(bytes) => return Ok(bytes),
                    Err(err) => last_err = err,
                }
            }
        }
    }
    Err(last_err)
}

fn download_and_verify_asset(
    agent: &ureq::Agent,
    signer: Option<&CdnAuthSigner>,
    raw_url: &str,
    expected_size: u64,
    expected_md5_upper: &str,
) -> Result<Vec<u8>, String> {
    let resp = if let Some(s) = signer {
        let signed = s.sign_url_now(raw_url)?;
        let mut req = agent.get(&signed.url);
        if let Some(ref referer) = signed.referer {
            req = req.set("Referer", referer);
        }
        req.call()
    } else {
        agent.get(raw_url).call()
    }
    .map_err(|e| match e {
        ureq::Error::Status(code, _) => format!("m_def.jpg GET returned HTTP {code}"),
        ureq::Error::Transport(t) => format!("m_def.jpg transport error: {:?}", t.kind()),
    })?;

    let mut bytes = Vec::with_capacity((expected_size as usize).min(2 * 1024 * 1024));
    resp.into_reader()
        .take(expected_size.saturating_add(1).min(MAX_LAUNCHER_IMAGE_BYTES + 1))
        .read_to_end(&mut bytes)
        .map_err(|e| format!("reading m_def.jpg stream failed: {e}"))?;

    if bytes.len() as u64 != expected_size {
        return Err(format!(
            "m_def.jpg size mismatch: expected {expected_size}, got {}",
            bytes.len()
        ));
    }
    let actual_md5 = Md5Hasher::digest_upper_hex(&bytes);
    if !actual_md5.eq_ignore_ascii_case(expected_md5_upper.trim()) {
        return Err(format!(
            "m_def.jpg MD5 mismatch: expected {expected_md5_upper}, got {actual_md5}"
        ));
    }
    if !is_supported_image_magic(&bytes) {
        return Err("m_def.jpg payload is not a valid JPEG or PNG image".to_string());
    }
    Ok(bytes)
}

fn write_atomic_cache_file(dest: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("failed creating cache dir {}: {e}", parent.display()))?;
    }
    let (mut f, tmp) = create_exclusive_patch_temp_file(dest)
        .map_err(|e| format!("failed creating temp cache file: {e}"))?;
    let commit_res = (|| -> Result<(), String> {
        f.write_all(bytes)
            .map_err(|e| format!("failed writing temp cache file: {e}"))?;
        f.sync_all()
            .map_err(|e| format!("failed syncing temp cache file: {e}"))?;
        drop(f);
        fs::rename(&tmp, dest).map_err(|e| format!("failed committing cached image: {e}"))?;
        sync_parent_dir(dest);
        Ok(())
    })();
    if commit_res.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    commit_res
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_real_cn_news_banners_and_world_status_envelopes() {
        let news_json = r#"{"Data":[{"Id":396041,"CategoryCode":8325,"HomeImagePath":"","OutLink":"","PublishDate":"2026/11/27 19:57:44","Summary":"维护公告","Title":"《最终幻想14》12月1日全区全服更新维护公告","TitleClass":"Strong"},{"Id":1,"CategoryCode":8324,"Summary":"333","Title":"Hidden"}]}"#;
        let pub_ts = parse_beijing_datetime_unix_sec("2026/11/27 19:57:44").unwrap();
        let items =
            parse_news_json_with_cutoff(news_json, 7, 24, Some(pub_ts + 3600)).unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].tag_kind, CnNewsTagKind::Maintenance);
        assert!(items[0].is_important);
        assert!(items[0].is_new);
        assert_eq!(items[0].date_short, "2026-11-27");
        assert_eq!(items[0].date_mm_dd, "11-27");
        assert_eq!(
            items[0].link_url,
            "https://ff.web.sdo.com/web7/news/news.html?id=396041"
        );

        // After 25 hours, `is_new` flips to false under the 24h NEWS cutoff
        let stale =
            parse_news_json_with_cutoff(news_json, 7, 24, Some(pub_ts + 25 * 3600)).unwrap();
        assert!(!stale[0].is_new);

        let worlds_json = r#"{"IsSuccess":true,"Data":[{"AreaName":"陆行鸟","Group":[{"name":"拉诺西亚","runing":true,"isnew":false,"isint":false,"isout":true,"iscreate":false,"isupgrade":true}]}]}"#;
        let groups = parse_world_status_json(worlds_json).unwrap();
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].area_name, "陆行鸟");
        assert_eq!(groups[0].worlds[0].name, "拉诺西亚");
        assert_eq!(groups[0].worlds[0].tier_label(), "优待");
        assert_eq!(groups[0].worlds[0].special_tag(), "优待");
        assert!(!groups[0].worlds[0].transfer_in);
        assert!(groups[0].worlds[0].transfer_out);
        assert!(!groups[0].worlds[0].can_create_char);

        let failed_worlds_json = r#"{"IsSuccess":false,"Message":"maintenance","Data":[]}"#;
        assert!(parse_world_status_json(failed_worlds_json).is_err());
    }

    #[test]
    fn discovers_launcher3update_local_m_def_and_rejects_non_image_captive_html() {
        let dir = std::env::temp_dir().join(format!("sharlayan-news-mdef-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let root = dir.join("FF14");
        let skin_dir = root.join("Launcher3Update/LauncherSkin3.0/images");
        fs::create_dir_all(&skin_dir).unwrap();

        // 1. Captive-portal HTML (> 512 bytes) placed at `LauncherSkin3.0/images/m_def.jpg` must be rejected!
        let fake_html_dir = root.join("LauncherSkin3.0/images");
        fs::create_dir_all(&fake_html_dir).unwrap();
        let html_portal = "<html><body>Captive Wi-Fi Portal</body></html>".repeat(20);
        fs::write(fake_html_dir.join("m_def.jpg"), html_portal.as_bytes()).unwrap();

        // 2. Valid JPEG magic (`FF D8 FF ...`) at `Launcher3Update/LauncherSkin3.0/images/m_def.jpg` is discovered!
        let mut jpeg = vec![0xFF, 0xD8, 0xFF, 0xE0];
        jpeg.resize(1024, 0xA5);
        fs::write(skin_dir.join("m_def.jpg"), &jpeg).unwrap();

        let loaded = load_local_m_def_background(Some(&root), None)
            .expect("must discover Launcher3Update/LauncherSkin3.0/images/m_def.jpg");
        assert_eq!(loaded, jpeg);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    #[ignore = "requires live Shengqu CDN network access"]
    fn live_fetches_official_m_def_background_and_verifies_md5() {
        let bytes = fetch_remote_m_def_background().expect("live m_def.jpg fetch should succeed");
        assert!(bytes.len() > 50_000, "unexpectedly small m_def.jpg: {}", bytes.len());
        // Verify JPEG SOI (`FF D8 FF`)
        assert_eq!(&bytes[..3], &[0xFF, 0xD8, 0xFF]);
    }
}
