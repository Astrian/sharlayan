//! Atomic self-updater v2 for Sharlayan (supporting both portable `.tar.gz` installs and `.AppImage` bundles).
//!
//! Security & Reliability Guarantees:
//! 1. Detects read-only / package-managed paths (`/usr`, `/app`, Flatpak) and disables in-place mutation.
//! 2. Dual-source signed manifest discovery: primary Bitiful CDN (`{UPDATE_BASE}/{channel}/latest.json(.sig)`)
//!    with automatic fallback to GitHub Releases (`releases/latest/download/{channel}-latest.json(.sig)`).
//! 3. Verifies detached 64-byte Ed25519 signatures against the embedded release public key BEFORE
//!    parsing or trusting `latest.json` (fail-closed on official builds).
//! 4. Enforces strict HTTPS origin/tag URL allowlists and custom safe redirect handling (rejecting
//!    `https -> http` downgrades and untrusted redirect hosts while allowing GitHub's official asset CDN).
//! 5. Verifies downloaded release archives against the signed `assets[].sha256` BEFORE unpacking or replacing.
//! 6. Executes a pre-commit `--help` startup smoke check on the staged executable so broken builds or
//!    missing shared libraries abort cleanly without touching the live installation.
//! 7. Preserves the previous verified executable at `<exe>.old` (via zero-gap hardlink/copy) and uses
//!    same-filesystem `fsync` + atomic `fs::rename`, enabling automatic Supervisor rollback if `execv` fails.
//! 8. Coordinates with the parent Supervisor (`main.rs`) via `execv` hot-restart so Steam Gaming Mode
//!    (`gamescope`) stays alive without dropping back to the Steam Library.

use std::env;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use flate2::read::GzDecoder;
use ring::signature::{UnparsedPublicKey, ED25519};
use serde::Deserialize;
use sha2::{Digest, Sha256};

pub const DEFAULT_UPDATE_BASE: &str = "https://sharlayan.astrianzheng.cn";
pub const UPDATE_CHANNEL: &str = "beta";
pub const GITHUB_RELEASES_HTML_URL: &str = "https://github.com/Astrian/sharlayan/releases/latest";
pub const GITHUB_LATEST_DOWNLOAD_PREFIX: &str =
    "https://github.com/Astrian/sharlayan/releases/latest/download/";
pub const TRUSTED_RELEASE_DOWNLOAD_PREFIX: &str =
    "https://github.com/Astrian/sharlayan/releases/download/";

const MAX_MANIFEST_BYTES: usize = 32 * 1024;
const MAX_SIGNATURE_BYTES: usize = 512;
const MAX_RELEASE_ARCHIVE_BYTES: u64 = 256 * 1024 * 1024;
const MAX_REDIRECT_HOPS: usize = 5;
const MAX_TAR_METADATA_HEADER_BYTES: u64 = 64 * 1024;
const MAX_TAR_EXTRACTED_TOTAL_BYTES: u64 = 512 * 1024 * 1024;
const MAX_TAR_ENTRY_COUNT: usize = 2048;
const SMOKE_TEST_TIMEOUT: Duration = Duration::from_secs(10);

const TRUSTED_GITHUB_REDIRECT_HOSTS: &[&str] = &[
    "github.com",
    "objects.githubusercontent.com",
    "release-assets.githubusercontent.com",
    "codeload.github.com",
];

/// Optional 32-byte (64-hex) Ed25519 release signing public key compiled into official CI builds
/// via `SHARLAYAN_RELEASE_ED25519_PUBKEY`. Automatic in-place self-update is fail-closed unless
/// this public key is embedded and `latest.json.sig` verifies cleanly.
pub const EMBEDDED_RELEASE_ED25519_PUBKEY_HEX: Option<&str> =
    option_env!("SHARLAYAN_RELEASE_ED25519_PUBKEY");

/// Optional compile-time override for the primary update CDN base URL (`SHARLAYAN_UPDATE_BASE`).
pub const EMBEDDED_UPDATE_BASE: Option<&str> = option_env!("SHARLAYAN_UPDATE_BASE");

/// Returns the effective primary update CDN base URL without trailing slash.
pub fn effective_update_base() -> String {
    let raw = EMBEDDED_UPDATE_BASE
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(DEFAULT_UPDATE_BASE);
    raw.trim_end_matches('/').to_string()
}

/// Returns `true` when this binary was compiled with an official Ed25519 release verification key.
pub fn has_embedded_release_signing_pubkey() -> bool {
    EMBEDDED_RELEASE_ED25519_PUBKEY_HEX
        .map(str::trim)
        .is_some_and(|s| !s.is_empty())
}

/// Origin from which the signed update manifest was obtained.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ManifestSource {
    PrimaryCdn,
    GitHubFallback,
    CustomEndpoint,
}

impl ManifestSource {
    pub fn display_name(self) -> &'static str {
        match self {
            Self::PrimaryCdn => "Bitiful CDN",
            Self::GitHubFallback => "GitHub Releases (回退源)",
            Self::CustomEndpoint => "自定义端点",
        }
    }
}

/// Endpoint descriptor for fetching a signed `latest.json` + `.sig` pair.
#[derive(Debug, Clone)]
pub struct ManifestEndpoint {
    pub source: ManifestSource,
    pub manifest_url: String,
    pub sig_url: String,
    pub connect_timeout: Duration,
    pub read_timeout: Duration,
}

pub fn default_manifest_endpoints() -> Vec<ManifestEndpoint> {
    let base = effective_update_base();
    vec![
        ManifestEndpoint {
            source: ManifestSource::PrimaryCdn,
            manifest_url: format!("{base}/{UPDATE_CHANNEL}/latest.json"),
            sig_url: format!("{base}/{UPDATE_CHANNEL}/latest.json.sig"),
            connect_timeout: Duration::from_secs(5),
            read_timeout: Duration::from_secs(10),
        },
        ManifestEndpoint {
            source: ManifestSource::GitHubFallback,
            manifest_url: format!("{GITHUB_LATEST_DOWNLOAD_PREFIX}{UPDATE_CHANNEL}-latest.json"),
            sig_url: format!("{GITHUB_LATEST_DOWNLOAD_PREFIX}{UPDATE_CHANNEL}-latest.json.sig"),
            connect_timeout: Duration::from_secs(10),
            read_timeout: Duration::from_secs(15),
        },
    ]
}

/// Detected runtime packaging & filesystem mutability mode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InstallMode {
    /// Running from a writable `.AppImage` file on disk (`$APPIMAGE`).
    AppImage { appimage_path: PathBuf },
    /// Running from a writable user-space directory (e.g. `~/.local/opt/sharlayan/sharlayan`).
    StandaloneDir {
        exe_path: PathBuf,
        install_dir: PathBuf,
    },
    /// System package manager (`/usr/bin`), Flatpak, Nix store, or read-only directory.
    ManagedReadOnly { reason: String },
}

impl InstallMode {
    pub fn can_self_update_in_place(&self) -> bool {
        matches!(self, Self::AppImage { .. } | Self::StandaloneDir { .. })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseUpdateCandidate {
    /// Clean version string without leading `v` (e.g. `"0.2.0"`).
    pub version: String,
    /// Release tag (e.g. `"v0.2.0"`).
    pub tag_name: String,
    /// Release channel (e.g. `"beta"`).
    pub channel: String,
    /// Which manifest source delivered this candidate.
    pub source: ManifestSource,
    /// Browser release notes page URL (HTTPS-verified or fallback).
    pub notes_url: String,
    /// Optional concise release notes embedded in signed `latest.json` (extracted from signed git tag).
    pub notes: String,
    /// Non-`None` when current version is revoked or below `min_supported` (advisory banner only).
    pub forced_reason: Option<String>,
    /// Selected binary asset filename (`Sharlayan-v0.2.0-x86_64.AppImage` or `sharlayan-v0.2.0-x86_64-linux.tar.gz`).
    pub asset_name: String,
    /// Ordered download URLs (Bitiful CDN primary -> GitHub Releases fallback).
    pub asset_urls: Vec<String>,
    /// Expected lowercase 64-hex SHA-256 digest from the signed `latest.json`.
    pub asset_sha256: String,
    pub asset_size_bytes: u64,
    /// Whether `latest.json` passed Ed25519 signature verification before parsing.
    pub manifest_signature_verified: bool,
    pub install_mode: InstallMode,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateCheckOutcome {
    UpToDate {
        current_version: String,
        channel: String,
        source: ManifestSource,
    },
    UpdateAvailable(Box<ReleaseUpdateCandidate>),
}

#[derive(Deserialize)]
struct UpdateManifest {
    schema: u32,
    #[serde(default)]
    channel: String,
    #[serde(default)]
    version: String,
    #[serde(default)]
    tag: String,
    #[serde(default)]
    #[allow(dead_code)]
    published_at: String,
    #[serde(default)]
    notes_url: String,
    #[serde(default)]
    notes: String,
    #[serde(default)]
    min_supported: String,
    #[serde(default)]
    revoked: Vec<String>,
    #[serde(default)]
    assets: Vec<UpdateManifestAsset>,
}

#[derive(Deserialize)]
struct UpdateManifestAsset {
    #[serde(default)]
    kind: String,
    #[serde(default)]
    arch: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    size: u64,
    #[serde(default)]
    sha256: String,
    #[serde(default)]
    urls: Vec<String>,
}

/// Detects how Sharlayan is currently installed and whether atomic in-place self-update is safe.
pub fn detect_install_mode() -> InstallMode {
    if Path::new("/.flatpak-info").exists() {
        return InstallMode::ManagedReadOnly {
            reason: "当前运行在 Flatpak 沙盒中，请通过软件商店更新".to_string(),
        };
    }

    if let Some(raw_appimage) = env::var_os("APPIMAGE").filter(|s| !s.is_empty()) {
        let appimage_path = strip_deleted_proc_suffix(PathBuf::from(raw_appimage));
        if let Some(parent) = appimage_path.parent() {
            if is_dir_writable(parent) {
                return InstallMode::AppImage { appimage_path };
            }
        }
        return InstallMode::ManagedReadOnly {
            reason: format!("AppImage 所在目录只读 ({})", appimage_path.display()),
        };
    }

    let Ok(raw_exe) = env::current_exe() else {
        return InstallMode::ManagedReadOnly {
            reason: "无法解析当前可执行文件路径".to_string(),
        };
    };
    let exe_path = strip_deleted_proc_suffix(raw_exe);
    let exe_str = exe_path.to_string_lossy();
    if exe_str.starts_with("/usr/")
        || exe_str.starts_with("/bin/")
        || exe_str.starts_with("/sbin/")
        || exe_str.starts_with("/app/")
        || exe_str.starts_with("/nix/store/")
    {
        return InstallMode::ManagedReadOnly {
            reason: "当前由系统包管理器安装，请通过系统包管理器更新".to_string(),
        };
    }

    let Some(install_dir) = exe_path.parent().map(Path::to_path_buf) else {
        return InstallMode::ManagedReadOnly {
            reason: "无法定位启动器安装目录".to_string(),
        };
    };
    if !is_dir_writable(&install_dir) {
        return InstallMode::ManagedReadOnly {
            reason: format!("启动器目录无写入权限 ({})", install_dir.display()),
        };
    }

    InstallMode::StandaloneDir {
        exe_path,
        install_dir,
    }
}

fn strip_deleted_proc_suffix(path: PathBuf) -> PathBuf {
    let s = path.to_string_lossy();
    if let Some(clean) = s.strip_suffix(" (deleted)") {
        PathBuf::from(clean)
    } else {
        path
    }
}

fn is_dir_writable(dir: &Path) -> bool {
    if !dir.is_dir() {
        return false;
    }
    let probe = dir.join(format!(".sharlayan-write-probe-{}", std::process::id()));
    match OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(&probe)
    {
        Ok(_) => {
            let _ = fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

/// Parses `"v0.2.1"` or `"0.2.1"` into `(0, 2, 1)`. Rejects pre-release or build suffixes (`-rc1`, `+meta`).
pub fn parse_stable_semver(raw: &str) -> Option<(u64, u64, u64)> {
    let trimmed = raw.trim();
    if !is_safe_release_tag(trimmed) {
        return None;
    }
    let core = trimmed.trim_start_matches(['v', 'V']);
    if core.is_empty() || core.contains('-') || core.contains('+') {
        return None;
    }
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    let patch = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor, patch))
}

fn is_safe_release_tag(tag: &str) -> bool {
    !tag.is_empty()
        && tag.len() <= 64
        && !tag.contains("..")
        && tag
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

pub fn is_newer_version(current_ver: &str, candidate_tag: &str) -> bool {
    let Some(cur) = parse_stable_semver(current_ver) else {
        return false;
    };
    let Some(cand) = parse_stable_semver(candidate_tag) else {
        return false;
    };
    cand > cur
}

// ============================================================================
// Minimal URL Parsing & Safe Redirect Enforcement (No Extra Crates)
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq)]
struct ParsedHttpUrl {
    scheme: String,
    host: String,
    authority: String,
    path_and_query: String,
}

fn parse_http_url(raw: &str) -> Result<ParsedHttpUrl, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.bytes().any(|b| b <= 0x20 || b == 0x7f) {
        return Err("更新链接包含非法空白或控制字符".to_string());
    }
    let (scheme, rest) = if let Some(r) = trimmed.strip_prefix("https://") {
        ("https", r)
    } else if let Some(r) = trimmed.strip_prefix("http://") {
        ("http", r)
    } else {
        return Err("更新链接仅支持 HTTP(S) 协议".to_string());
    };

    let (authority, path_and_query) = match rest.find(['/', '?', '#']) {
        Some(idx) => {
            let tail = &rest[idx..];
            let no_frag = tail.split('#').next().unwrap_or(tail);
            (&rest[..idx], no_frag)
        }
        None => (rest, "/"),
    };

    if authority.is_empty() || authority.contains('@') {
        return Err("更新链接主机段无效或包含禁止的用户凭据字段".to_string());
    }

    let host = if let Some(bracket_rest) = authority.strip_prefix('[') {
        let Some(end) = bracket_rest.find(']') else {
            return Err("更新链接 IPv6 主机格式无效".to_string());
        };
        let after = &bracket_rest[end + 1..];
        if !after.is_empty() && !after.starts_with(':') {
            return Err("更新链接 IPv6 端口格式无效".to_string());
        }
        format!("[{}]", bracket_rest[..end].to_ascii_lowercase())
    } else {
        let h = authority.split(':').next().unwrap_or("");
        if h.is_empty() {
            return Err("更新链接主机名为空".to_string());
        }
        h.to_ascii_lowercase()
    };

    let path_norm = if path_and_query.is_empty() {
        "/".to_string()
    } else if path_and_query.starts_with('/') {
        path_and_query.to_string()
    } else {
        format!("/{path_and_query}")
    };

    Ok(ParsedHttpUrl {
        scheme: scheme.to_string(),
        host,
        authority: authority.to_string(),
        path_and_query: path_norm,
    })
}

fn is_loopback_host(host: &str) -> bool {
    host == "127.0.0.1" || host == "[::1]"
}

fn resolve_redirect_url(current: &ParsedHttpUrl, location: &str) -> Result<String, String> {
    let loc = location.trim();
    if loc.is_empty() {
        return Err("重定向响应缺少 Location 头".to_string());
    }
    if loc.starts_with("https://") || loc.starts_with("http://") {
        return Ok(loc.to_string());
    }
    if let Some(scheme_rel) = loc.strip_prefix("//") {
        return Ok(format!("{}://{scheme_rel}", current.scheme));
    }
    if loc.starts_with('/') {
        return Ok(format!("{}://{}{loc}", current.scheme, current.authority));
    }
    let base_dir = match current.path_and_query.rsplit_once('/') {
        Some((dir, _)) => dir,
        None => "",
    };
    Ok(format!(
        "{}://{}{base_dir}/{loc}",
        current.scheme, current.authority
    ))
}

fn trusted_update_hosts(update_base: &str) -> Vec<String> {
    let mut hosts = Vec::with_capacity(TRUSTED_GITHUB_REDIRECT_HOSTS.len() + 1);
    if let Ok(parsed) = parse_http_url(update_base) {
        if parsed.scheme == "https" {
            hosts.push(parsed.host);
        }
    }
    for &h in TRUSTED_GITHUB_REDIRECT_HOSTS {
        if !hosts.iter().any(|existing| existing == h) {
            hosts.push(h.to_string());
        }
    }
    hosts
}

fn validate_redirect_target(
    prev: &ParsedHttpUrl,
    next: &ParsedHttpUrl,
    allowed_hosts: &[String],
    allow_loopback: bool,
) -> Result<(), String> {
    // Strictly forbid HTTPS -> HTTP protocol downgrade on any redirect hop.
    if prev.scheme == "https" && next.scheme != "https" {
        return Err("检测到更新源重定向试图降级为明文 HTTP，已拒绝自动更新".to_string());
    }
    if next.scheme == "http" && !(allow_loopback && is_loopback_host(&next.host)) {
        return Err("检测到非 HTTPS 更新重定向目标，已拒绝自动更新".to_string());
    }
    let host_allowed = allowed_hosts.iter().any(|h| h == &next.host)
        || (allow_loopback && is_loopback_host(&next.host));
    if !host_allowed {
        return Err(format!(
            "检测到重定向至不受信任的域名 ({})，已拒绝自动更新",
            next.host
        ));
    }
    Ok(())
}

fn build_update_http_agent(connect_timeout: Duration, read_timeout: Duration) -> ureq::Agent {
    ureq::AgentBuilder::new()
        .redirects(0)
        .timeout_connect(connect_timeout)
        .timeout_read(read_timeout)
        .user_agent(&format!(
            "Sharlayan/{} (Linux x86_64)",
            env!("CARGO_PKG_VERSION")
        ))
        .build()
}

fn fetch_response_with_safe_redirects(
    agent: &ureq::Agent,
    initial_url: &str,
    allowed_hosts: &[String],
    allow_loopback: bool,
    context_label: &str,
) -> Result<ureq::Response, String> {
    let mut current_url = initial_url.to_string();
    let mut current_parsed = parse_http_url(&current_url)?;
    if current_parsed.scheme == "http"
        && !(allow_loopback && is_loopback_host(&current_parsed.host))
    {
        return Err(format!("{context_label}: 拒绝使用非 HTTPS 更新地址"));
    }

    for _hop in 0..=MAX_REDIRECT_HOPS {
        let resp = match agent.get(&current_url).call() {
            Ok(r) => r,
            Err(ureq::Error::Status(code, _)) => {
                return Err(format!("{context_label}: 服务器返回 HTTP {code}"));
            }
            Err(e) => {
                return Err(sharlayan_cn::auth::format_redacted_ureq_error(
                    context_label,
                    e,
                ));
            }
        };

        let status = resp.status();
        if matches!(status, 301 | 302 | 303 | 307 | 308) {
            let Some(loc) = resp.header("Location") else {
                return Err(format!("{context_label}: HTTP {status} 响应缺少 Location 头"));
            };
            let next_url = resolve_redirect_url(&current_parsed, loc)?;
            let next_parsed = parse_http_url(&next_url)?;
            validate_redirect_target(&current_parsed, &next_parsed, allowed_hosts, allow_loopback)?;
            current_url = next_url;
            current_parsed = next_parsed;
            continue;
        }

        return Ok(resp);
    }

    Err(format!(
        "{context_label}: 重定向次数超过安全上限 ({MAX_REDIRECT_HOPS})"
    ))
}

fn fetch_bounded_bytes(
    agent: &ureq::Agent,
    url: &str,
    max_bytes: usize,
    allowed_hosts: &[String],
    allow_loopback: bool,
    context_label: &str,
) -> Result<Vec<u8>, String> {
    let resp = fetch_response_with_safe_redirects(
        agent,
        url,
        allowed_hosts,
        allow_loopback,
        context_label,
    )?;
    let mut reader = resp.into_reader().take((max_bytes + 1) as u64);
    let mut out = Vec::with_capacity(max_bytes.min(4096));
    reader
        .read_to_end(&mut out)
        .map_err(|e| format!("{context_label}: 读取响应失败: {e}"))?;
    if out.len() > max_bytes {
        return Err(format!(
            "{context_label}: 响应体积超出安全上限 ({max_bytes} 字节)，已拒绝"
        ));
    }
    Ok(out)
}

fn validate_asset_url_against_tag(
    url: &str,
    clean_tag: &str,
    update_base: &str,
    allow_loopback: bool,
) -> Result<(), String> {
    let parsed = parse_http_url(url)?;
    if allow_loopback && parsed.scheme == "http" && is_loopback_host(&parsed.host) {
        return Ok(());
    }
    if parsed.scheme != "https" {
        return Err("检测到非 HTTPS 版本下载链接，已拒绝自动更新".to_string());
    }
    let clean_base = update_base.trim_end_matches('/');
    let expected_cdn_prefix = format!("{clean_base}/releases/{clean_tag}/");
    let expected_gh_prefix = format!("{TRUSTED_RELEASE_DOWNLOAD_PREFIX}{clean_tag}/");
    if url.starts_with(&expected_cdn_prefix) || url.starts_with(&expected_gh_prefix) {
        Ok(())
    } else {
        Err("检测到不受信任的版本下载源域名或标签路径不匹配，已拒绝自动更新".to_string())
    }
}

fn sanitize_notes_url(raw: &str, allow_loopback: bool) -> String {
    let trimmed = raw.trim();
    if let Ok(parsed) = parse_http_url(trimmed) {
        if parsed.scheme == "https" || (allow_loopback && is_loopback_host(&parsed.host)) {
            return trimmed.to_string();
        }
    }
    GITHUB_RELEASES_HTML_URL.to_string()
}

/// Checks the configured dual-source signed manifests (Bitiful CDN primary -> GitHub Releases fallback)
/// against `env!("CARGO_PKG_VERSION")`.
pub fn check_for_launcher_update() -> Result<UpdateCheckOutcome, String> {
    let mode = detect_install_mode();
    let endpoints = default_manifest_endpoints();
    let update_base = effective_update_base();
    check_for_launcher_update_with_endpoints(
        &endpoints,
        env!("CARGO_PKG_VERSION"),
        mode,
        EMBEDDED_RELEASE_ED25519_PUBKEY_HEX,
        &update_base,
        false,
    )
}

pub fn check_for_launcher_update_with_endpoints(
    endpoints: &[ManifestEndpoint],
    current_version: &str,
    install_mode: InstallMode,
    pinned_pubkey_hex: Option<&str>,
    update_base: &str,
    allow_loopback: bool,
) -> Result<UpdateCheckOutcome, String> {
    if endpoints.is_empty() {
        return Err("未配置任何更新清单源".to_string());
    }

    let allowed_hosts = trusted_update_hosts(update_base);
    let pinned_pk = pinned_pubkey_hex.map(str::trim).filter(|s| !s.is_empty());
    let mut errors: Vec<String> = Vec::new();

    for ep in endpoints {
        match check_single_manifest_endpoint(
            ep,
            current_version,
            &install_mode,
            pinned_pk,
            update_base,
            &allowed_hosts,
            allow_loopback,
        ) {
            Ok(outcome) => return Ok(outcome),
            Err(err) => {
                errors.push(format!("[{}] {err}", ep.source.display_name()));
            }
        }
    }

    Err(format!("检查启动器更新失败: {}", errors.join("；")))
}

fn check_single_manifest_endpoint(
    ep: &ManifestEndpoint,
    current_version: &str,
    install_mode: &InstallMode,
    pinned_pk: Option<&str>,
    update_base: &str,
    allowed_hosts: &[String],
    allow_loopback: bool,
) -> Result<UpdateCheckOutcome, String> {
    let agent = build_update_http_agent(ep.connect_timeout, ep.read_timeout);

    // 1. Fetch raw `latest.json` bytes (bounded to 32 KiB)
    let manifest_bytes = fetch_bounded_bytes(
        &agent,
        &ep.manifest_url,
        MAX_MANIFEST_BYTES,
        allowed_hosts,
        allow_loopback,
        "拉取更新清单 latest.json 失败",
    )?;

    // 2. Verify detached Ed25519 signature BEFORE parsing JSON whenever a pinned public key is present!
    let sig_verified = if let Some(pk_hex) = pinned_pk {
        let sig_bytes = fetch_bounded_bytes(
            &agent,
            &ep.sig_url,
            MAX_SIGNATURE_BYTES,
            allowed_hosts,
            allow_loopback,
            "拉取清单签名 latest.json.sig 失败",
        )?;
        verify_ed25519_detached_signature(pk_hex, &manifest_bytes, &sig_bytes)?;
        true
    } else {
        false
    };

    // 3. Parse and strictly validate manifest schema & fields
    let manifest: UpdateManifest = serde_json::from_slice(&manifest_bytes)
        .map_err(|e| format!("解析版本清单 latest.json 失败: {e}"))?;

    if manifest.schema != 1 {
        return Err(format!(
            "不支持的更新清单格式版本 (schema={})",
            manifest.schema
        ));
    }
    if manifest.channel.trim() != UPDATE_CHANNEL {
        return Err(format!(
            "更新清单通道不匹配 (期望 {UPDATE_CHANNEL}，实际 {})",
            manifest.channel.trim()
        ));
    }

    let clean_ver = manifest.version.trim().to_string();
    let Some(target_semver) = parse_stable_semver(&clean_ver) else {
        return Err("更新清单版本号格式非法".to_string());
    };
    let clean_tag = manifest.tag.trim().to_string();
    if clean_tag != format!("v{clean_ver}") {
        return Err(format!(
            "更新清单 tag ({clean_tag}) 与 version ({clean_ver}) 不一致"
        ));
    }

    let cur_clean = current_version.trim().trim_start_matches(['v', 'V']).to_string();
    let Some(cur_semver) = parse_stable_semver(&cur_clean) else {
        return Err("本地版本号格式异常".to_string());
    };

    if target_semver <= cur_semver {
        return Ok(UpdateCheckOutcome::UpToDate {
            current_version: cur_clean,
            channel: UPDATE_CHANNEL.to_string(),
            source: ep.source,
        });
    }

    // Advisory forced-update detection (revoked / min_supported); never disables the app.
    let mut forced_reason: Option<String> = None;
    if manifest
        .revoked
        .iter()
        .any(|r| r.trim().trim_start_matches(['v', 'V']) == cur_clean)
    {
        forced_reason = Some(format!(
            "当前版本 v{cur_clean} 已被撤回，请尽快升级至 v{clean_ver}"
        ));
    } else if !manifest.min_supported.trim().is_empty() {
        let min_clean = manifest
            .min_supported
            .trim()
            .trim_start_matches(['v', 'V']);
        if let Some(min_semver) = parse_stable_semver(min_clean) {
            if cur_semver < min_semver {
                forced_reason = Some(format!(
                    "当前版本 v{cur_clean} 低于最低支持版本 v{min_clean}，请尽快升级至 v{clean_ver}"
                ));
            }
        }
    }

    let wanted_kind = match install_mode {
        InstallMode::AppImage { .. } => Some("appimage"),
        InstallMode::StandaloneDir { .. } => Some("tarball"),
        InstallMode::ManagedReadOnly { .. } => None,
    };

    let selected_asset = wanted_kind.and_then(|kind| {
        manifest.assets.iter().find(|a| {
            a.kind.eq_ignore_ascii_case(kind)
                && (a.arch.trim().is_empty() || a.arch.trim().eq_ignore_ascii_case("x86_64"))
        })
    });

    let (asset_name, asset_urls, asset_sha256, asset_size_bytes) = match selected_asset {
        Some(a) => {
            if a.name.is_empty() || a.name.contains('/') || a.name.contains('\\') {
                return Err("更新清单中的安装包文件名非法".to_string());
            }
            if !a
                .name
                .to_ascii_lowercase()
                .contains(&clean_tag.to_ascii_lowercase())
            {
                return Err(format!(
                    "安装包文件名 ({}) 与发布标签 ({clean_tag}) 不一致",
                    a.name
                ));
            }
            if a.size == 0 || a.size > MAX_RELEASE_ARCHIVE_BYTES {
                return Err("更新清单中的安装包体积超出安全范围".to_string());
            }
            let sha = a.sha256.trim().to_ascii_lowercase();
            if sha.len() != 64 || !sha.chars().all(|c| c.is_ascii_hexdigit()) {
                return Err("更新清单中的安装包 SHA-256 摘要格式无效".to_string());
            }
            if a.urls.is_empty() {
                return Err("更新清单中的安装包缺少下载地址".to_string());
            }
            let mut valid_urls = Vec::with_capacity(a.urls.len());
            for u in &a.urls {
                let u_trim = u.trim();
                validate_asset_url_against_tag(u_trim, &clean_tag, update_base, allow_loopback)?;
                valid_urls.push(u_trim.to_string());
            }
            (a.name.clone(), valid_urls, sha, a.size)
        }
        None => (String::new(), Vec::new(), String::new(), 0),
    };

    let notes_url = sanitize_notes_url(&manifest.notes_url, allow_loopback);
    let notes = manifest.notes.trim().to_string();

    Ok(UpdateCheckOutcome::UpdateAvailable(Box::new(
        ReleaseUpdateCandidate {
            version: clean_ver,
            tag_name: clean_tag,
            channel: UPDATE_CHANNEL.to_string(),
            source: ep.source,
            notes_url,
            notes,
            forced_reason,
            asset_name,
            asset_urls,
            asset_sha256,
            asset_size_bytes,
            manifest_signature_verified: sig_verified,
            install_mode: install_mode.clone(),
        },
    )))
}

/// Parses `SHA256SUMS.txt` lines (`<64-hex>  <filename>` or `<64-hex> *<filename>`) and returns
/// the expected lowercase 64-character SHA-256 hex digest for `target_filename`.
pub fn find_expected_sha256(sums_text: &str, target_filename: &str) -> Option<String> {
    if target_filename.is_empty() || target_filename.contains('/') || target_filename.contains('\\')
    {
        return None;
    }
    for line in sums_text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let mut parts = trimmed.split_whitespace();
        let (Some(hash), Some(raw_name)) = (parts.next(), parts.next()) else {
            continue;
        };
        if parts.next().is_some() {
            continue;
        }
        let clean_name = raw_name.trim_start_matches('*').trim_start_matches("./");
        if clean_name == target_filename
            && hash.len() == 64
            && hash.chars().all(|c| c.is_ascii_hexdigit())
        {
            return Some(hash.to_ascii_lowercase());
        }
    }
    None
}

fn decode_hex_bytes(hex: &str) -> Option<Vec<u8>> {
    let trimmed = hex.trim();
    if trimmed.is_empty() || !trimmed.len().is_multiple_of(2) {
        return None;
    }
    let (pairs, rem) = trimmed.as_bytes().as_chunks::<2>();
    if !rem.is_empty() {
        return None;
    }
    let mut out = Vec::with_capacity(pairs.len());
    for &[c0, c1] in pairs {
        let hi = (c0 as char).to_digit(16)?;
        let lo = (c1 as char).to_digit(16)?;
        out.push(((hi << 4) | lo) as u8);
    }
    Some(out)
}

/// Verifies a detached Ed25519 signature (`64` raw bytes or `128` hex chars) over `message`
/// against a `32`-byte (`64` hex chars) pinned public key.
pub fn verify_ed25519_detached_signature(
    pubkey_hex: &str,
    message: &[u8],
    sig_raw_or_hex: &[u8],
) -> Result<(), String> {
    let pk_bytes = decode_hex_bytes(pubkey_hex)
        .filter(|b| b.len() == 32)
        .ok_or_else(|| "内嵌发布签名公钥格式无效 (期望 64 位十六进制 Ed25519 公钥)".to_string())?;
    let sig_bytes: Vec<u8> = if sig_raw_or_hex.len() == 64 {
        sig_raw_or_hex.to_vec()
    } else if let Ok(s) = std::str::from_utf8(sig_raw_or_hex) {
        decode_hex_bytes(s)
            .filter(|b| b.len() == 64)
            .ok_or_else(|| "数字签名文件长度无效".to_string())?
    } else {
        return Err("数字签名文件格式无效".to_string());
    };

    let verifier = UnparsedPublicKey::new(&ED25519, &pk_bytes);
    verifier
        .verify(message, &sig_bytes)
        .map_err(|_| "更新清单 Ed25519 数字签名校验失败（疑似发布源或网络被篡改），已拒绝自动更新".to_string())
}

/// Returns the rollback backup path (`<exe>.old`) created before atomic binary replacement.
pub fn rollback_backup_path_for(exe_path: &Path) -> PathBuf {
    let mut os = exe_path.as_os_str().to_os_string();
    os.push(".old");
    PathBuf::from(os)
}

/// Preserves `current_exe` at `<current_exe>.old` via hardlink (falling back to atomic copy)
/// BEFORE `fs::rename` replaces `current_exe`, so `current_exe` has zero missing-inode window.
fn preserve_previous_executable_backup(current_exe: &Path) -> Result<Option<PathBuf>, String> {
    if !current_exe.is_file() {
        return Ok(None);
    }
    let old_path = rollback_backup_path_for(current_exe);
    let _ = fs::remove_file(&old_path);
    if fs::hard_link(current_exe, &old_path).is_err() {
        fs::copy(current_exe, &old_path)
            .map_err(|e| format!("无法创建回滚备份 {}: {e}", old_path.display()))?;
        let _ = fs::set_permissions(&old_path, fs::Permissions::from_mode(0o755));
        if let Ok(f) = File::open(&old_path) {
            let _ = f.sync_all();
        }
    }
    sharlayan_core::patch::sync_parent_dir(&old_path);
    Ok(Some(old_path))
}

/// Runs a fast `--help` startup smoke test on the staged executable BEFORE committing it over the
/// running binary, catching missing shared libraries (`DT_NEEDED`), ABI errors, or corrupt builds.
fn smoke_test_staged_executable(staged_bin: &Path, is_appimage: bool) -> Result<(), String> {
    let mut cmd = Command::new(staged_bin);
    if is_appimage {
        cmd.arg("--appimage-extract-and-run");
    }
    cmd.arg("--help")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let mut child = cmd.spawn().map_err(|e| {
        format!(
            "新版本可执行文件冒烟启动失败 ({})，已保留当前版本: {e}",
            staged_bin.display()
        )
    })?;
    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                if !status.success() {
                    return Err(format!(
                        "新版本可执行文件冒烟自检 (--help) 退出异常 ({status})，已保留当前版本并中止更新"
                    ));
                }
                return Ok(());
            }
            Ok(None) => {
                if started.elapsed() >= SMOKE_TEST_TIMEOUT {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(format!(
                        "新版本可执行文件冒烟自检超时 ({}s)，已保留当前版本并中止更新",
                        SMOKE_TEST_TIMEOUT.as_secs()
                    ));
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!(
                    "等待新版本冒烟自检结果失败 ({})，已保留当前版本: {e}",
                    staged_bin.display()
                ));
            }
        }
    }
}

/// Downloads `candidate` across its ordered mirrors (Bitiful CDN -> GitHub Releases fallback),
/// enforces that `latest.json` passed Ed25519 signature verification (fail-closed when the binary
/// has no embedded key!), verifies `SHA-256` against the signed manifest, runs a `--help` startup
/// smoke test, preserves `<exe>.old`, and atomically replaces the local binary.
///
/// Returns the executable path to `execv` for an in-place Supervisor hot-restart.
pub fn download_and_apply_self_update<F>(
    candidate: &ReleaseUpdateCandidate,
    on_progress: F,
) -> Result<PathBuf, String>
where
    F: FnMut(u64, u64, f64),
{
    if !has_embedded_release_signing_pubkey() {
        return Err(
            "当前构建未内嵌官方 Ed25519 发布签名公钥 (SHARLAYAN_RELEASE_ED25519_PUBKEY)，已禁用自动覆盖更新；请前往发布页手动下载校验，或在 CLI 显式传入 --allow-unsigned-self-update"
                .to_string(),
        );
    }
    if !candidate.manifest_signature_verified {
        return Err("更新清单未经 Ed25519 数字签名校验，已拒绝自动更新".to_string());
    }
    let update_base = effective_update_base();
    download_and_apply_self_update_inner(candidate, &update_base, false, on_progress)
}

/// CLI opt-in escape hatch (`sharlayan self-update --allow-unsigned-self-update`) for custom
/// local builds without an embedded Ed25519 public key. Still enforces official URL allowlist,
/// redirect safety, and SHA-256 verification.
pub fn download_and_apply_self_update_allowing_unsigned<F>(
    candidate: &ReleaseUpdateCandidate,
    on_progress: F,
) -> Result<PathBuf, String>
where
    F: FnMut(u64, u64, f64),
{
    if !has_embedded_release_signing_pubkey() {
        eprintln!(
            "警告: 当前构建未内嵌 Ed25519 发布签名公钥，正在按 --allow-unsigned-self-update 仅依赖清单 SHA-256 更新！"
        );
    } else if !candidate.manifest_signature_verified {
        return Err("更新清单未经 Ed25519 数字签名校验，已拒绝自动更新".to_string());
    }
    let update_base = effective_update_base();
    download_and_apply_self_update_inner(candidate, &update_base, false, on_progress)
}

fn download_and_apply_self_update_inner<F>(
    candidate: &ReleaseUpdateCandidate,
    update_base: &str,
    allow_loopback: bool,
    mut on_progress: F,
) -> Result<PathBuf, String>
where
    F: FnMut(u64, u64, f64),
{
    if !candidate.install_mode.can_self_update_in_place() {
        return Err("当前安装目录为只读，无法执行原地更新".to_string());
    }
    if candidate.asset_urls.is_empty() || candidate.asset_name.is_empty() {
        return Err("当前版本发布中未找到匹配的 Linux x86_64 安装包".to_string());
    }
    if candidate.asset_sha256.len() != 64
        || !candidate
            .asset_sha256
            .chars()
            .all(|c| c.is_ascii_hexdigit())
    {
        return Err("版本清单缺少有效的安装包 SHA-256 摘要，已拒绝自动更新".to_string());
    }

    let clean_tag = candidate.tag_name.trim();
    if !is_safe_release_tag(clean_tag) {
        return Err("发布版本标签格式异常，已拒绝自动更新".to_string());
    }
    if !candidate
        .asset_name
        .to_ascii_lowercase()
        .contains(&clean_tag.to_ascii_lowercase())
    {
        return Err(format!(
            "安装包文件名 ({}) 与发布版本标签 ({clean_tag}) 不一致，已拒绝自动更新",
            candidate.asset_name
        ));
    }

    for url in &candidate.asset_urls {
        validate_asset_url_against_tag(url, clean_tag, update_base, allow_loopback)?;
    }

    let allowed_hosts = trusted_update_hosts(update_base);
    let agent = build_update_http_agent(Duration::from_secs(10), Duration::from_secs(45));
    on_progress(0, candidate.asset_size_bytes, 0.0);

    // 1. Determine staging directory on the SAME filesystem as the target binary so `fs::rename` is atomic!
    let target_parent = match &candidate.install_mode {
        InstallMode::AppImage { appimage_path } => appimage_path
            .parent()
            .ok_or_else(|| "无效的 AppImage 路径".to_string())?
            .to_path_buf(),
        InstallMode::StandaloneDir { install_dir, .. } => install_dir.clone(),
        InstallMode::ManagedReadOnly { reason } => return Err(reason.clone()),
    };
    fs::create_dir_all(&target_parent)
        .map_err(|e| format!("无法访问更新目录 {}: {e}", target_parent.display()))?;

    let dl_tmp = target_parent.join(format!(
        ".sharlayan-selfupdate-{}.download.tmp",
        std::process::id()
    ));

    // 2. Stream download across mirrors (primary CDN -> GitHub fallback) while computing SHA-256
    let mut dl_errors: Vec<String> = Vec::new();
    let mut actual_sha256: Option<String> = None;

    for url in &candidate.asset_urls {
        let _ = fs::remove_file(&dl_tmp);
        let attempt = (|| -> Result<String, String> {
            let resp = fetch_response_with_safe_redirects(
                &agent,
                url,
                &allowed_hosts,
                allow_loopback,
                "下载更新包失败",
            )?;
            let total = resp
                .header("Content-Length")
                .and_then(|s| s.parse::<u64>().ok())
                .filter(|&n| n > 0)
                .unwrap_or(candidate.asset_size_bytes);

            let mut reader = resp.into_reader();
            let mut out_file = OpenOptions::new()
                .create(true)
                .truncate(true)
                .write(true)
                .open(&dl_tmp)
                .map_err(|e| format!("无法创建临时更新包 {}: {e}", dl_tmp.display()))?;

            let mut hasher = Sha256::new();
            let mut buf = vec![0u8; 256 * 1024];
            let mut downloaded = 0u64;
            let started = Instant::now();
            let mut last_emit = Instant::now();

            loop {
                let n = reader
                    .read(&mut buf)
                    .map_err(|e| format!("下载更新包网络中断: {e}"))?;
                if n == 0 {
                    break;
                }
                downloaded = downloaded
                    .checked_add(n as u64)
                    .ok_or_else(|| "更新包体积溢出".to_string())?;
                if downloaded > MAX_RELEASE_ARCHIVE_BYTES {
                    return Err("更新包体积超出安全上限 (256 MiB)，已中止下载".to_string());
                }
                hasher.update(&buf[..n]);
                out_file
                    .write_all(&buf[..n])
                    .map_err(|e| format!("写入临时更新包失败: {e}"))?;
                if last_emit.elapsed() >= Duration::from_millis(80) {
                    let bps = downloaded as f64 / started.elapsed().as_secs_f64().max(0.001);
                    on_progress(downloaded, total.max(downloaded), bps);
                    last_emit = Instant::now();
                }
            }
            out_file
                .sync_all()
                .map_err(|e| format!("落盘同步更新包失败: {e}"))?;
            let bps = downloaded as f64 / started.elapsed().as_secs_f64().max(0.001);
            on_progress(downloaded, total.max(downloaded), bps);

            let digest_hex: String = hasher.finalize().iter().map(|b| format!("{b:02x}")).collect();
            Ok(digest_hex)
        })();

        match attempt {
            Ok(digest) => {
                actual_sha256 = Some(digest);
                break;
            }
            Err(e) => {
                let _ = fs::remove_file(&dl_tmp);
                dl_errors.push(e);
            }
        }
    }

    let Some(actual_sha256) = actual_sha256 else {
        return Err(dl_errors.join("；"));
    };

    let expected_sha256 = candidate.asset_sha256.to_ascii_lowercase();
    if actual_sha256 != expected_sha256 {
        let _ = fs::remove_file(&dl_tmp);
        return Err(format!(
            "更新包 SHA-256 校验失败（期望 {}…，实际 {}…），已中止更新",
            &expected_sha256[..12],
            &actual_sha256[..12]
        ));
    }

    // 3. Verified! Perform smoke test, `.old` backup, and atomic replacement depending on InstallMode
    match &candidate.install_mode {
        InstallMode::AppImage { appimage_path } => {
            let apply_res = (|| -> Result<(), String> {
                verify_elf_magic(&dl_tmp)?;
                fs::set_permissions(&dl_tmp, fs::Permissions::from_mode(0o755))
                    .map_err(|e| format!("设置 AppImage 可执行权限失败: {e}"))?;
                smoke_test_staged_executable(&dl_tmp, true)?;
                preserve_previous_executable_backup(appimage_path)?;
                fs::rename(&dl_tmp, appimage_path)
                    .map_err(|e| format!("原子替换 AppImage 失败: {e}"))?;
                sharlayan_core::patch::sync_parent_dir(appimage_path);
                Ok(())
            })();
            if let Err(e) = apply_res {
                let _ = fs::remove_file(&dl_tmp);
                return Err(e);
            }
            Ok(appimage_path.clone())
        }
        InstallMode::StandaloneDir {
            exe_path,
            install_dir,
        } => {
            let stage_dir = install_dir.join(format!(
                ".sharlayan-selfupdate-stage-{}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&stage_dir);
            let apply_res = extract_and_commit_tarball(&dl_tmp, &stage_dir, exe_path, install_dir);
            let _ = fs::remove_file(&dl_tmp);
            let _ = fs::remove_dir_all(&stage_dir);
            apply_res?;
            Ok(exe_path.clone())
        }
        InstallMode::ManagedReadOnly { reason } => {
            let _ = fs::remove_file(&dl_tmp);
            Err(reason.clone())
        }
    }
}

fn verify_elf_magic(path: &Path) -> Result<(), String> {
    let mut f = File::open(path).map_err(|e| format!("读取校验文件失败: {e}"))?;
    let mut magic = [0u8; 4];
    f.read_exact(&mut magic)
        .map_err(|_| "更新包中的可执行文件长度异常".to_string())?;
    if &magic != b"\x7FELF" {
        return Err("更新包中的可执行文件不是有效的 Linux ELF 二进制".to_string());
    }
    Ok(())
}

/// Pure-Rust POSIX USTAR / PAX `.tar.gz` extractor & atomic directory committer.
fn extract_and_commit_tarball(
    tar_gz_path: &Path,
    stage_dir: &Path,
    target_exe_path: &Path,
    install_dir: &Path,
) -> Result<(), String> {
    fs::create_dir_all(stage_dir)
        .map_err(|e| format!("创建解压暂存目录失败: {e}"))?;

    let gz_file = File::open(tar_gz_path).map_err(|e| format!("打开更新压缩包失败: {e}"))?;
    let mut tar_stream = GzDecoder::new(gz_file);
    unpack_ustar_stream(&mut tar_stream, stage_dir)?;

    // Locate extracted `sharlayan` binary (either `stage_dir/sharlayan` or `stage_dir/sharlayan/sharlayan`
    // depending on whether archive had a top-level `sharlayan/` folder).
    let payload_root = if stage_dir.join("sharlayan").is_dir()
        && stage_dir.join("sharlayan/sharlayan").is_file()
    {
        stage_dir.join("sharlayan")
    } else {
        stage_dir.to_path_buf()
    };

    let staged_bin = payload_root.join("sharlayan");
    if !staged_bin.is_file() {
        return Err("更新包中未找到 sharlayan 主程序".to_string());
    }
    verify_elf_magic(&staged_bin)?;
    fs::set_permissions(&staged_bin, fs::Permissions::from_mode(0o755))
        .map_err(|e| format!("设置新版本可执行权限失败: {e}"))?;
    // Run `--help` startup smoke test BEFORE mutating `lan-auth-dist/` or the running executable!
    smoke_test_staged_executable(&staged_bin, false)?;

    // Sync & atomically replace `lan-auth-dist/` and `fonts/` first if included in the tarball
    for (subdir, label) in [
        ("lan-auth-dist", "局域网登录前端资源"),
        ("fonts", "内置界面字体资源"),
    ] {
        let staged_dir = payload_root.join(subdir);
        if staged_dir.is_dir() {
            let dest_dir = install_dir.join(subdir);
            let old_dir = install_dir.join(format!(".{subdir}.old.tmp"));
            let _ = fs::remove_dir_all(&old_dir);
            if dest_dir.exists() {
                fs::rename(&dest_dir, &old_dir)
                    .map_err(|e| format!("备份旧版{label}失败: {e}"))?;
            }
            if let Err(e) = fs::rename(&staged_dir, &dest_dir) {
                // Rollback old assets if rename failed
                if old_dir.exists() {
                    let _ = fs::rename(&old_dir, &dest_dir);
                }
                return Err(format!("替换{label}失败: {e}"));
            }
            let _ = fs::remove_dir_all(&old_dir);
        }
    }

    // Preserve previous executable at `<target_exe_path>.old` (zero-gap hardlink/copy) and
    // atomically replace running executable via same-directory rename!
    let staged_exe_same_dir = install_dir.join(format!(
        ".sharlayan.bin-ready-{}.tmp",
        std::process::id()
    ));
    fs::rename(&staged_bin, &staged_exe_same_dir)
        .map_err(|e| format!("准备新版本主程序失败: {e}"))?;
    preserve_previous_executable_backup(target_exe_path)?;
    if let Err(e) = fs::rename(&staged_exe_same_dir, target_exe_path) {
        let _ = fs::remove_file(&staged_exe_same_dir);
        return Err(format!(
            "原子替换主程序 {} 失败: {e}",
            target_exe_path.display()
        ));
    }
    sharlayan_core::patch::sync_parent_dir(target_exe_path);

    Ok(())
}

/// Minimal, traversal-safe POSIX USTAR/PAX tar reader supporting regular files (`'0'` / `'\0'`),
/// directories (`'5'`), PAX extended path headers (`'x'`), and GNU LongLink (`'L'`).
fn unpack_ustar_stream<R: Read>(reader: &mut R, dest_root: &Path) -> Result<(), String> {
    let mut header = [0u8; 512];
    let mut pending_long_path: Option<String> = None;
    let mut entry_count = 0usize;
    let mut total_extracted_bytes = 0u64;

    loop {
        if !read_exact_or_eof(reader, &mut header)? {
            break;
        }
        // Two consecutive 512-byte zero blocks mark end-of-archive
        if header.iter().all(|&b| b == 0) {
            break;
        }

        entry_count += 1;
        if entry_count > MAX_TAR_ENTRY_COUNT {
            return Err("更新压缩包文件条目数超出安全上限".to_string());
        }

        let size = parse_tar_octal(&header[124..136])?;
        let typeflag = header[156];

        let rem = size % 512;
        let pad_tail = if rem == 0 { 0u64 } else { 512 - rem };
        let padded_blocks_bytes = size
            .checked_add(pad_tail)
            .ok_or_else(|| "tar 条目长度溢出".to_string())?;

        match typeflag {
            b'L' => {
                // GNU LongLink path payload
                if size > MAX_TAR_METADATA_HEADER_BYTES {
                    return Err("tar LongLink 头部长度超出安全上限".to_string());
                }
                let mut buf = vec![0u8; size as usize];
                reader
                    .read_exact(&mut buf)
                    .map_err(|e| format!("读取 tar LongLink 失败: {e}"))?;
                skip_bytes(reader, pad_tail)?;
                pending_long_path = Some(trim_nul_bytes(&buf).to_string());
            }
            b'x' | b'g' => {
                // PAX extended header (`<len> path=<value>\n`)
                if size > MAX_TAR_METADATA_HEADER_BYTES {
                    return Err("tar PAX 头部长度超出安全上限".to_string());
                }
                let mut buf = vec![0u8; size as usize];
                reader
                    .read_exact(&mut buf)
                    .map_err(|e| format!("读取 tar PAX 头失败: {e}"))?;
                skip_bytes(reader, pad_tail)?;
                if typeflag == b'x' {
                    if let Some(pax_path) = parse_pax_path(&buf) {
                        pending_long_path = Some(pax_path);
                    }
                }
            }
            b'5' => {
                let raw_path = take_or_parse_tar_header_path(&header, &mut pending_long_path);
                let safe_rel = sanitize_tar_rel_path(&raw_path)?;
                if !safe_rel.as_os_str().is_empty() {
                    fs::create_dir_all(dest_root.join(safe_rel))
                        .map_err(|e| format!("创建解压目录失败: {e}"))?;
                }
                skip_bytes(reader, padded_blocks_bytes)?;
            }
            b'0' | 0 => {
                if size > MAX_RELEASE_ARCHIVE_BYTES {
                    return Err("tar 单文件大小超出安全上限 (256 MiB)".to_string());
                }
                total_extracted_bytes = total_extracted_bytes
                    .checked_add(size)
                    .ok_or_else(|| "tar 解压总大小溢出".to_string())?;
                if total_extracted_bytes > MAX_TAR_EXTRACTED_TOTAL_BYTES {
                    return Err("tar 解压总大小超出安全上限 (512 MiB)".to_string());
                }
                let raw_path = take_or_parse_tar_header_path(&header, &mut pending_long_path);
                let safe_rel = sanitize_tar_rel_path(&raw_path)?;
                if safe_rel.as_os_str().is_empty() {
                    skip_bytes(reader, padded_blocks_bytes)?;
                    continue;
                }
                let out_path = dest_root.join(safe_rel);
                if let Some(parent) = out_path.parent() {
                    fs::create_dir_all(parent)
                        .map_err(|e| format!("创建解压父目录失败: {e}"))?;
                }
                let mut out_f = OpenOptions::new()
                    .create_new(true)
                    .write(true)
                    .open(&out_path)
                    .map_err(|e| format!("创建解压文件 {} 失败: {e}", out_path.display()))?;
                copy_exact_bytes(reader, &mut out_f, size)?;
                out_f
                    .sync_all()
                    .map_err(|e| format!("落盘解压文件失败: {e}"))?;
                skip_bytes(reader, pad_tail)?;
            }
            _ => {
                let _ = pending_long_path.take();
                // Skip symlinks/special entries inside update tarballs for safety
                skip_bytes(reader, padded_blocks_bytes)?;
            }
        }
    }
    Ok(())
}

fn take_or_parse_tar_header_path(header: &[u8; 512], pending_long_path: &mut Option<String>) -> String {
    if let Some(override_p) = pending_long_path.take() {
        return override_p;
    }
    let name = trim_nul_bytes(&header[0..100]);
    let prefix = if &header[257..262] == b"ustar" {
        trim_nul_bytes(&header[345..500])
    } else {
        ""
    };
    if prefix.is_empty() {
        name.to_string()
    } else {
        format!("{prefix}/{name}")
    }
}

fn sanitize_tar_rel_path(raw: &str) -> Result<PathBuf, String> {
    if raw.starts_with('/') || raw.contains('\\') {
        return Err(format!("拒绝绝对路径或反斜杠压缩包条目: {raw}"));
    }
    let trimmed = raw.trim_end_matches('/');
    if trimmed.is_empty() || trimmed == "." {
        return Ok(PathBuf::new());
    }
    let mut clean = PathBuf::new();
    for comp in Path::new(trimmed).components() {
        match comp {
            Component::CurDir => {}
            Component::Normal(seg) => clean.push(seg),
            _ => {
                return Err(format!("拒绝不安全的压缩包路径条目: {raw}"));
            }
        }
    }
    Ok(clean)
}

fn trim_nul_bytes(slice: &[u8]) -> &str {
    let end = slice.iter().position(|&b| b == 0).unwrap_or(slice.len());
    std::str::from_utf8(&slice[..end]).unwrap_or("")
}

fn parse_tar_octal(field: &[u8]) -> Result<u64, String> {
    // Handle binary big-endian extension (`0x80` high bit) if present, else standard ASCII octal
    if !field.is_empty() && (field[0] & 0x80) != 0 {
        let mut acc = 0u64;
        for &b in &field[field.len().saturating_sub(8)..] {
            acc = (acc << 8) | (b as u64);
        }
        return Ok(acc);
    }
    let text = trim_nul_bytes(field).trim();
    if text.is_empty() {
        return Ok(0);
    }
    u64::from_str_radix(text, 8).map_err(|e| format!("无效的 tar 八进制长度 `{text}`: {e}"))
}

fn parse_pax_path(pax_bytes: &[u8]) -> Option<String> {
    let text = std::str::from_utf8(pax_bytes).ok()?;
    for line in text.lines() {
        if let Some((_, kv)) = line.split_once(' ') {
            if let Some(val) = kv.strip_prefix("path=") {
                return Some(val.to_string());
            }
        }
    }
    None
}

fn read_exact_or_eof<R: Read>(r: &mut R, buf: &mut [u8]) -> Result<bool, String> {
    let mut filled = 0usize;
    while filled < buf.len() {
        match r.read(&mut buf[filled..]) {
            Ok(0) if filled == 0 => return Ok(false),
            Ok(0) => return Err("tar 压缩流意外截断".to_string()),
            Ok(n) => filled += n,
            Err(e) => return Err(format!("读取 tar 流错误: {e}")),
        }
    }
    Ok(true)
}

fn copy_exact_bytes<R: Read, W: Write>(r: &mut R, w: &mut W, mut rem: u64) -> Result<(), String> {
    let mut buf = [0u8; 64 * 1024];
    while rem > 0 {
        let want = rem.min(buf.len() as u64) as usize;
        r.read_exact(&mut buf[..want])
            .map_err(|e| format!("解压读取文件数据失败: {e}"))?;
        w.write_all(&buf[..want])
            .map_err(|e| format!("解压写入文件数据失败: {e}"))?;
        rem -= want as u64;
    }
    Ok(())
}

fn skip_bytes<R: Read>(r: &mut R, mut rem: u64) -> Result<(), String> {
    let mut scratch = [0u8; 4096];
    while rem > 0 {
        let want = rem.min(scratch.len() as u64) as usize;
        r.read_exact(&mut scratch[..want])
            .map_err(|e| format!("跳过 tar 填充块失败: {e}"))?;
        rem -= want as u64;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::write::GzEncoder;
    use flate2::Compression;
    use std::collections::HashMap;
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use std::thread;

    fn build_synthetic_tar_gz(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut tar_raw = Vec::new();
        for &(path, data) in entries {
            let mut hdr = [0u8; 512];
            let pb = path.as_bytes();
            hdr[..pb.len()].copy_from_slice(pb);
            hdr[100..107].copy_from_slice(b"0000755");
            hdr[108..115].copy_from_slice(b"0001000");
            hdr[116..123].copy_from_slice(b"0001000");
            let sz_oct = format!("{:011o}", data.len());
            hdr[124..135].copy_from_slice(sz_oct.as_bytes());
            hdr[136..147].copy_from_slice(b"14700000000");
            hdr[148..156].fill(b' ');
            hdr[156] = b'0';
            hdr[257..263].copy_from_slice(b"ustar\0");
            hdr[263..265].copy_from_slice(b"00");
            let cksum: u32 = hdr.iter().map(|&b| b as u32).sum();
            let ck_oct = format!("{cksum:06o}\0 ");
            hdr[148..156].copy_from_slice(ck_oct.as_bytes());

            tar_raw.extend_from_slice(&hdr);
            tar_raw.extend_from_slice(data);
            let rem = data.len() % 512;
            if rem != 0 {
                tar_raw.resize(tar_raw.len() + (512 - rem), 0);
            }
        }
        tar_raw.resize(tar_raw.len() + 1024, 0);

        let mut gz = GzEncoder::new(Vec::new(), Compression::fast());
        gz.write_all(&tar_raw).unwrap();
        gz.finish().unwrap()
    }

    #[test]
    fn semver_and_sha256sums_parser_handle_stable_and_prerelease_tags() {
        assert!(is_newer_version("0.1.0", "v0.1.1"));
        assert!(is_newer_version("0.1.9", "v0.2.0"));
        assert!(!is_newer_version("0.2.0", "v0.2.0"));
        assert!(!is_newer_version("0.2.0", "v0.1.9"));
        assert!(!is_newer_version("0.1.0", "v0.2.0-beta.1"));
        assert!(!is_newer_version("0.1.0", "v0.2.0+../../evil"));

        let sums = "\
            malformed_single_token_line_must_not_abort_search\n\
            deadbeef  too_short_hash.tar.gz\n\
            0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef  subdir/Sharlayan-v0.2.0-x86_64.AppImage\n\
            e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855  sharlayan-v0.2.0-x86_64-linux.tar.gz\n\
            0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef *Sharlayan-v0.2.0-x86_64.AppImage\n";
        assert_eq!(
            find_expected_sha256(sums, "sharlayan-v0.2.0-x86_64-linux.tar.gz").as_deref(),
            Some("e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855")
        );
        assert_eq!(
            find_expected_sha256(sums, "Sharlayan-v0.2.0-x86_64.AppImage").as_deref(),
            Some("0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef")
        );
        assert!(find_expected_sha256(
            "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef  subdir/only.tar.gz\n",
            "only.tar.gz"
        )
        .is_none());
    }

    #[test]
    fn rejects_tar_path_traversal_oversized_headers_and_fail_closed_without_pubkey() {
        assert!(sanitize_tar_rel_path("../outside").is_err());
        assert!(sanitize_tar_rel_path("sharlayan/../../outside").is_err());
        assert!(sanitize_tar_rel_path("/etc/passwd").is_err());
        assert!(sanitize_tar_rel_path("sharlayan\\evil").is_err());

        let stage = PathBuf::from(format!(
            "/tmp/sharlayan-tar-sec-test-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&stage);
        fs::create_dir_all(&stage).unwrap();

        let bad_tar_gz = build_synthetic_tar_gz(&[("sharlayan/../../escape.txt", b"nope")]);
        let mut gz = GzDecoder::new(bad_tar_gz.as_slice());
        assert!(unpack_ustar_stream(&mut gz, &stage).is_err());

        // Craft oversized GNU LongLink ('L') header claiming 1 GiB without allocating 1 GiB
        let mut huge_hdr = [0u8; 512];
        huge_hdr[..13].copy_from_slice(b"././@LongLink");
        huge_hdr[124..135].copy_from_slice(b"01000000000"); // 128 MiB > 64 KiB cap
        huge_hdr[156] = b'L';
        let mut cursor = std::io::Cursor::new(huge_hdr.to_vec());
        let err = unpack_ustar_stream(&mut cursor, &stage).unwrap_err();
        assert!(err.contains("LongLink"), "unexpected err: {err}");

        if !has_embedded_release_signing_pubkey() {
            let dummy_cand = ReleaseUpdateCandidate {
                version: "0.2.0".into(),
                tag_name: "v0.2.0".into(),
                channel: UPDATE_CHANNEL.into(),
                source: ManifestSource::PrimaryCdn,
                notes_url: GITHUB_RELEASES_HTML_URL.into(),
                notes: String::new(),
                forced_reason: None,
                asset_name: "sharlayan-v0.2.0-x86_64-linux.tar.gz".into(),
                asset_urls: vec![format!(
                    "{DEFAULT_UPDATE_BASE}/releases/v0.2.0/sharlayan-v0.2.0-x86_64-linux.tar.gz"
                )],
                asset_sha256: "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
                    .into(),
                asset_size_bytes: 123,
                manifest_signature_verified: true,
                install_mode: InstallMode::StandaloneDir {
                    exe_path: stage.join("sharlayan"),
                    install_dir: stage.clone(),
                },
            };
            let res = download_and_apply_self_update(&dummy_cand, |_, _, _| {});
            assert!(res.is_err());
            assert!(res.unwrap_err().contains("SHARLAYAN_RELEASE_ED25519_PUBKEY"));
        }

        let _ = fs::remove_dir_all(&stage);
    }

    #[test]
    fn rejects_https_downgrade_userinfo_and_untrusted_redirect_hosts() {
        let allowed = trusted_update_hosts(DEFAULT_UPDATE_BASE);

        // Userinfo spoofing must be rejected at parse time
        assert!(parse_http_url("https://github.com@evil.example.com/latest.json").is_err());

        // HTTPS -> HTTP downgrade must be rejected
        let from_https =
            parse_http_url("https://github.com/Astrian/sharlayan/releases/latest/download/beta-latest.json")
                .unwrap();
        let to_http = parse_http_url("http://release-assets.githubusercontent.com/file").unwrap();
        assert!(validate_redirect_target(&from_https, &to_http, &allowed, false).is_err());

        // Untrusted redirect host must be rejected
        let to_evil = parse_http_url("https://evil.example.com/payload.tar.gz").unwrap();
        assert!(validate_redirect_target(&from_https, &to_evil, &allowed, false).is_err());

        // Official GitHub asset CDN & Bitiful primary host must be allowed
        let to_gh_cdn =
            parse_http_url("https://release-assets.githubusercontent.com/github-production-release-asset/123")
                .unwrap();
        assert!(validate_redirect_target(&from_https, &to_gh_cdn, &allowed, false).is_ok());

        let to_gh_obj =
            parse_http_url("https://objects.githubusercontent.com/github-production-release-asset/456")
                .unwrap();
        assert!(validate_redirect_target(&from_https, &to_gh_obj, &allowed, false).is_ok());

        let to_bitiful =
            parse_http_url("https://sharlayan.astrianzheng.cn/releases/v0.2.0/sharlayan-v0.2.0-x86_64-linux.tar.gz")
                .unwrap();
        assert!(validate_redirect_target(&from_https, &to_bitiful, &allowed, false).is_ok());

        // Production asset URL allowlist checks
        assert!(validate_asset_url_against_tag(
            "https://sharlayan.astrianzheng.cn/releases/v0.2.0/sharlayan-v0.2.0-x86_64-linux.tar.gz",
            "v0.2.0",
            DEFAULT_UPDATE_BASE,
            false
        )
        .is_ok());
        assert!(validate_asset_url_against_tag(
            "https://github.com/Astrian/sharlayan/releases/download/v0.2.0/sharlayan-v0.2.0-x86_64-linux.tar.gz",
            "v0.2.0",
            DEFAULT_UPDATE_BASE,
            false
        )
        .is_ok());
        assert!(validate_asset_url_against_tag(
            "https://evil.example.com/releases/v0.2.0/sharlayan-v0.2.0-x86_64-linux.tar.gz",
            "v0.2.0",
            DEFAULT_UPDATE_BASE,
            false
        )
        .is_err());
        assert!(validate_asset_url_against_tag(
            "http://sharlayan.astrianzheng.cn/releases/v0.2.0/sharlayan-v0.2.0-x86_64-linux.tar.gz",
            "v0.2.0",
            DEFAULT_UPDATE_BASE,
            false
        )
        .is_err());
    }

    #[test]
    fn mock_v2_manifest_dual_source_fallback_redirects_forced_update_and_atomic_replace() {
        use ring::rand::SystemRandom;
        use ring::signature::{Ed25519KeyPair, KeyPair};

        let base = PathBuf::from(format!(
            "/tmp/sharlayan-self-update-v2-qa-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&base);
        let opt_dir = base.join("opt");
        let appimg_dir = base.join("appimg");
        fs::create_dir_all(opt_dir.join("lan-auth-dist")).unwrap();
        fs::create_dir_all(&appimg_dir).unwrap();

        let true_bin = fs::read("/usr/bin/true")
            .or_else(|_| fs::read("/bin/true"))
            .expect("expected /usr/bin/true or /bin/true on Linux");
        let false_bin = fs::read("/usr/bin/false")
            .or_else(|_| fs::read("/bin/false"))
            .expect("expected /usr/bin/false or /bin/false on Linux");

        let mut old_elf = true_bin.clone();
        old_elf.extend_from_slice(b"SHARLAYAN_OLD_V0_1_0");
        let mut new_elf = true_bin.clone();
        new_elf.extend_from_slice(b"SHARLAYAN_NEW_V0_2_0_VERIFIED");
        let mut new_appimg = true_bin;
        new_appimg.extend_from_slice(b"SHARLAYAN_NEW_APPIMAGE_V0_2_0");
        let mut broken_elf = false_bin;
        broken_elf.extend_from_slice(b"SHARLAYAN_BROKEN_SMOKE_V0_2_0");
        let new_portal_html = b"<!doctype html><title>Portal v0.2.0</title>";

        let exe_path = opt_dir.join("sharlayan");
        let appimage_path = appimg_dir.join("Sharlayan.AppImage");
        fs::write(&exe_path, &old_elf).unwrap();
        fs::set_permissions(&exe_path, fs::Permissions::from_mode(0o755)).unwrap();
        fs::write(opt_dir.join("lan-auth-dist/index.html"), b"old").unwrap();
        fs::write(&appimage_path, &old_elf).unwrap();
        fs::set_permissions(&appimage_path, fs::Permissions::from_mode(0o755)).unwrap();

        let rng = SystemRandom::new();
        let pkcs8 = Ed25519KeyPair::generate_pkcs8(&rng).unwrap();
        let signer = Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).unwrap();
        let pubkey_hex: String = signer
            .public_key()
            .as_ref()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();

        let attacker_pkcs8 = Ed25519KeyPair::generate_pkcs8(&rng).unwrap();
        let attacker_signer = Ed25519KeyPair::from_pkcs8(attacker_pkcs8.as_ref()).unwrap();

        let tar_gz = build_synthetic_tar_gz(&[
            ("sharlayan/sharlayan", &new_elf),
            ("sharlayan/lan-auth-dist/index.html", new_portal_html),
            (
                "sharlayan/fonts/SharlayanUISans/SharlayanUISans-Regular.ttf",
                b"TTF_V0_2_0_REGULAR",
            ),
        ]);
        let broken_tar_gz = build_synthetic_tar_gz(&[("sharlayan/sharlayan", &broken_elf)]);

        let tar_sha: String = Sha256::digest(&tar_gz)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        let broken_tar_sha: String = Sha256::digest(&broken_tar_gz)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        let appimg_sha: String = Sha256::digest(&new_appimg)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let origin = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());

        let build_manifest = |version: &str,
                              min_supported: &str,
                              revoked: Vec<&str>,
                              tar_urls: Vec<String>,
                              tar_hash: &str,
                              tar_len: usize|
         -> Vec<u8> {
            serde_json::json!({
                "schema": 1,
                "channel": "beta",
                "version": version,
                "tag": format!("v{version}"),
                "published_at": "2026-12-12T12:00:00Z",
                "notes_url": format!("{origin}/notes/v{version}"),
                "min_supported": min_supported,
                "revoked": revoked,
                "assets": [
                    {
                        "kind": "tarball",
                        "name": format!("sharlayan-v{version}-x86_64-linux.tar.gz"),
                        "size": tar_len,
                        "sha256": tar_hash,
                        "urls": tar_urls
                    },
                    {
                        "kind": "appimage",
                        "name": format!("Sharlayan-v{version}-x86_64.AppImage"),
                        "size": new_appimg.len(),
                        "sha256": appimg_sha,
                        "urls": [format!("{origin}/dl/Sharlayan-v{version}-x86_64.AppImage")]
                    }
                ]
            })
            .to_string()
            .into_bytes()
        };

        // Primary manifest has a failing first mirror (502) and a working second mirror!
        let manifest_good = build_manifest(
            "0.2.0",
            "0.1.0",
            vec![],
            vec![
                format!("{origin}/err/502"),
                format!("{origin}/dl/sharlayan-v0.2.0-x86_64-linux.tar.gz"),
            ],
            &tar_sha,
            tar_gz.len(),
        );
        let sig_good = signer.sign(&manifest_good).as_ref().to_vec();
        let sig_attacker = attacker_signer.sign(&manifest_good).as_ref().to_vec();

        // Forced update manifests: revoked & min_supported
        let manifest_revoked = build_manifest(
            "0.2.0",
            "0.1.0",
            vec!["0.1.0"],
            vec![format!("{origin}/dl/sharlayan-v0.2.0-x86_64-linux.tar.gz")],
            &tar_sha,
            tar_gz.len(),
        );
        let sig_revoked = signer.sign(&manifest_revoked).as_ref().to_vec();

        let manifest_min_sup = build_manifest(
            "0.2.0",
            "0.1.5",
            vec![],
            vec![format!("{origin}/dl/sharlayan-v0.2.0-x86_64-linux.tar.gz")],
            &tar_sha,
            tar_gz.len(),
        );
        let sig_min_sup = signer.sign(&manifest_min_sup).as_ref().to_vec();

        // Signed manifest pointing to broken ELF failing `--help` smoke test
        let manifest_broken_smoke = build_manifest(
            "0.2.0",
            "0.1.0",
            vec![],
            vec![format!("{origin}/dl/broken-sharlayan-v0.2.0-x86_64-linux.tar.gz")],
            &broken_tar_sha,
            broken_tar_gz.len(),
        );
        let sig_broken_smoke = signer.sign(&manifest_broken_smoke).as_ref().to_vec();

        // Oversized (> 32 KiB) manifest payload
        let oversized_manifest = vec![b' '; MAX_MANIFEST_BYTES + 128];

        enum MockReply {
            Ok(Vec<u8>),
            Status(u16),
            Redirect(String),
        }

        let mut routes: HashMap<String, MockReply> = HashMap::new();
        routes.insert("/beta/latest.json".into(), MockReply::Ok(manifest_good));
        routes.insert("/beta/latest.json.sig".into(), MockReply::Ok(sig_good));
        routes.insert(
            "/beta/attacker.json.sig".into(),
            MockReply::Ok(sig_attacker),
        );
        routes.insert(
            "/beta/revoked.json".into(),
            MockReply::Ok(manifest_revoked),
        );
        routes.insert(
            "/beta/revoked.json.sig".into(),
            MockReply::Ok(sig_revoked),
        );
        routes.insert(
            "/beta/minsup.json".into(),
            MockReply::Ok(manifest_min_sup),
        );
        routes.insert(
            "/beta/minsup.json.sig".into(),
            MockReply::Ok(sig_min_sup),
        );
        routes.insert(
            "/beta/broken-smoke.json".into(),
            MockReply::Ok(manifest_broken_smoke),
        );
        routes.insert(
            "/beta/broken-smoke.json.sig".into(),
            MockReply::Ok(sig_broken_smoke),
        );
        routes.insert(
            "/beta/oversized.json".into(),
            MockReply::Ok(oversized_manifest),
        );
        routes.insert("/err/502".into(), MockReply::Status(502));
        routes.insert(
            "/redir/evil".into(),
            MockReply::Redirect("https://evil.example.com/hijack.tar.gz".into()),
        );
        routes.insert(
            "/dl/sharlayan-v0.2.0-x86_64-linux.tar.gz".into(),
            MockReply::Ok(tar_gz),
        );
        routes.insert(
            "/dl/broken-sharlayan-v0.2.0-x86_64-linux.tar.gz".into(),
            MockReply::Ok(broken_tar_gz),
        );
        routes.insert(
            "/dl/Sharlayan-v0.2.0-x86_64.AppImage".into(),
            MockReply::Ok(new_appimg.clone()),
        );

        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = Arc::clone(&stop);
        let srv = thread::spawn(move || {
            while !stop_bg.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((mut s, _)) => {
                        let _ = s.set_nonblocking(false);
                        let mut buf = [0u8; 4096];
                        let n = s.read(&mut buf).unwrap_or(0);
                        let req = String::from_utf8_lossy(&buf[..n]);
                        let path = req
                            .lines()
                            .next()
                            .and_then(|l| l.split_whitespace().nth(1))
                            .unwrap_or("/");
                        match routes.get(path) {
                            Some(MockReply::Ok(body)) => {
                                let hdr = format!(
                                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                    body.len()
                                );
                                let _ = s.write_all(hdr.as_bytes());
                                let _ = s.write_all(body);
                            }
                            Some(MockReply::Status(code)) => {
                                let hdr = format!(
                                    "HTTP/1.1 {code} Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                                );
                                let _ = s.write_all(hdr.as_bytes());
                            }
                            Some(MockReply::Redirect(loc)) => {
                                let hdr = format!(
                                    "HTTP/1.1 302 Found\r\nLocation: {loc}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                                );
                                let _ = s.write_all(hdr.as_bytes());
                            }
                            None => {
                                let _ = s.write_all(
                                    b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n",
                                );
                            }
                        }
                    }
                    Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });

        let make_ep = |source: ManifestSource, json_path: &str, sig_path: &str| ManifestEndpoint {
            source,
            manifest_url: format!("{origin}{json_path}"),
            sig_url: format!("{origin}{sig_path}"),
            connect_timeout: Duration::from_secs(3),
            read_timeout: Duration::from_secs(5),
        };

        let mode_dir = InstallMode::StandaloneDir {
            exe_path: exe_path.clone(),
            install_dir: opt_dir.clone(),
        };

        // 1a. Primary 502 automatically falls back to GitHubFallback endpoint!
        let fallback_eps = vec![
            make_ep(ManifestSource::PrimaryCdn, "/err/502", "/err/502"),
            make_ep(
                ManifestSource::GitHubFallback,
                "/beta/latest.json",
                "/beta/latest.json.sig",
            ),
        ];
        let UpdateCheckOutcome::UpdateAvailable(cand_dir) =
            check_for_launcher_update_with_endpoints(
                &fallback_eps,
                "0.1.0",
                mode_dir.clone(),
                Some(&pubkey_hex),
                DEFAULT_UPDATE_BASE,
                true,
            )
            .unwrap()
        else {
            panic!("expected UpdateAvailable via GitHubFallback");
        };
        assert_eq!(cand_dir.source, ManifestSource::GitHubFallback);
        assert_eq!(cand_dir.version, "0.2.0");
        assert!(cand_dir.manifest_signature_verified);
        assert!(cand_dir.forced_reason.is_none());

        // 1b. Attacker-signed manifest is rejected BEFORE JSON parsing!
        let bad_sig_ep = vec![make_ep(
            ManifestSource::PrimaryCdn,
            "/beta/latest.json",
            "/beta/attacker.json.sig",
        )];
        assert!(check_for_launcher_update_with_endpoints(
            &bad_sig_ep,
            "0.1.0",
            mode_dir.clone(),
            Some(&pubkey_hex),
            DEFAULT_UPDATE_BASE,
            true,
        )
        .is_err());

        // 1c. Oversized (>32 KiB) manifest is rejected!
        let big_ep = vec![make_ep(
            ManifestSource::PrimaryCdn,
            "/beta/oversized.json",
            "/beta/latest.json.sig",
        )];
        assert!(check_for_launcher_update_with_endpoints(
            &big_ep,
            "0.1.0",
            mode_dir.clone(),
            Some(&pubkey_hex),
            DEFAULT_UPDATE_BASE,
            true,
        )
        .is_err());

        // 1d. Redirect to untrusted external host is rejected!
        let evil_redir_ep = vec![make_ep(
            ManifestSource::PrimaryCdn,
            "/redir/evil",
            "/beta/latest.json.sig",
        )];
        let redir_err = check_for_launcher_update_with_endpoints(
            &evil_redir_ep,
            "0.1.0",
            mode_dir.clone(),
            Some(&pubkey_hex),
            DEFAULT_UPDATE_BASE,
            true,
        )
        .unwrap_err();
        assert!(
            redir_err.contains("不受信任的域名"),
            "unexpected redirect err: {redir_err}"
        );

        // 1e. Same or newer local version returns UpToDate silently!
        let good_ep = vec![make_ep(
            ManifestSource::PrimaryCdn,
            "/beta/latest.json",
            "/beta/latest.json.sig",
        )];
        let up_to_date = check_for_launcher_update_with_endpoints(
            &good_ep,
            "0.2.0",
            mode_dir.clone(),
            Some(&pubkey_hex),
            DEFAULT_UPDATE_BASE,
            true,
        )
        .unwrap();
        assert!(matches!(
            up_to_date,
            UpdateCheckOutcome::UpToDate {
                source: ManifestSource::PrimaryCdn,
                ..
            }
        ));

        // 1f. Revoked & min_supported trigger advisory forced_reason
        let rev_ep = vec![make_ep(
            ManifestSource::PrimaryCdn,
            "/beta/revoked.json",
            "/beta/revoked.json.sig",
        )];
        let UpdateCheckOutcome::UpdateAvailable(rev_cand) =
            check_for_launcher_update_with_endpoints(
                &rev_ep,
                "0.1.0",
                mode_dir.clone(),
                Some(&pubkey_hex),
                DEFAULT_UPDATE_BASE,
                true,
            )
            .unwrap()
        else {
            panic!("expected revoked UpdateAvailable");
        };
        assert!(rev_cand
            .forced_reason
            .as_deref()
            .is_some_and(|r| r.contains("已被撤回")));

        let min_ep = vec![make_ep(
            ManifestSource::PrimaryCdn,
            "/beta/minsup.json",
            "/beta/minsup.json.sig",
        )];
        let UpdateCheckOutcome::UpdateAvailable(min_cand) =
            check_for_launcher_update_with_endpoints(
                &min_ep,
                "0.1.0",
                mode_dir.clone(),
                Some(&pubkey_hex),
                DEFAULT_UPDATE_BASE,
                true,
            )
            .unwrap()
        else {
            panic!("expected min_supported UpdateAvailable");
        };
        assert!(min_cand
            .forced_reason
            .as_deref()
            .is_some_and(|r| r.contains("低于最低支持版本")));

        // 2a. Tampered SHA-256 archive mismatch -> REJECTED!
        let mut bad_hash_cand = cand_dir.clone();
        bad_hash_cand.asset_sha256 =
            "0000000000000000000000000000000000000000000000000000000000000000".into();
        assert!(download_and_apply_self_update_inner(
            &bad_hash_cand,
            DEFAULT_UPDATE_BASE,
            true,
            |_, _, _| {}
        )
        .is_err());
        assert_eq!(fs::read(&exe_path).unwrap(), old_elf);

        // 2b. Asset download redirecting to untrusted host -> REJECTED!
        let mut evil_asset_cand = cand_dir.clone();
        evil_asset_cand.asset_urls = vec![format!("{origin}/redir/evil")];
        let asset_redir_err = download_and_apply_self_update_inner(
            &evil_asset_cand,
            DEFAULT_UPDATE_BASE,
            true,
            |_, _, _| {},
        )
        .unwrap_err();
        assert!(asset_redir_err.contains("不受信任的域名"));

        // 2c. Failed `--help` smoke test -> REJECTED and leaves binary + lan-auth-dist untouched!
        let smoke_ep = vec![make_ep(
            ManifestSource::PrimaryCdn,
            "/beta/broken-smoke.json",
            "/beta/broken-smoke.json.sig",
        )];
        let UpdateCheckOutcome::UpdateAvailable(broken_smoke_cand) =
            check_for_launcher_update_with_endpoints(
                &smoke_ep,
                "0.1.0",
                mode_dir.clone(),
                Some(&pubkey_hex),
                DEFAULT_UPDATE_BASE,
                true,
            )
            .unwrap()
        else {
            panic!("expected broken smoke candidate");
        };
        assert!(download_and_apply_self_update_inner(
            &broken_smoke_cand,
            DEFAULT_UPDATE_BASE,
            true,
            |_, _, _| {}
        )
        .is_err());
        assert_eq!(fs::read(&exe_path).unwrap(), old_elf);
        assert_eq!(
            fs::read(opt_dir.join("lan-auth-dist/index.html")).unwrap(),
            b"old"
        );

        // 3. Valid signed StandaloneDir update (first mirror 502 -> auto-fallback to second mirror!),
        //    passes smoke test, writes `sharlayan.old`, and replaces both binary & `lan-auth-dist`!
        let exec_after =
            download_and_apply_self_update_inner(&cand_dir, DEFAULT_UPDATE_BASE, true, |_, _, _| {})
                .unwrap();
        assert_eq!(exec_after, exe_path);
        assert_eq!(fs::read(&exe_path).unwrap(), new_elf);
        assert_eq!(
            fs::read(rollback_backup_path_for(&exe_path)).unwrap(),
            old_elf
        );
        assert_eq!(
            fs::read(opt_dir.join("lan-auth-dist/index.html")).unwrap(),
            new_portal_html
        );
        assert_eq!(
            fs::read(opt_dir.join("fonts/SharlayanUISans/SharlayanUISans-Regular.ttf")).unwrap(),
            b"TTF_V0_2_0_REGULAR"
        );
        assert_eq!(
            fs::metadata(&exe_path).unwrap().permissions().mode() & 0o777,
            0o755
        );

        // 4. Valid signed AppImage update
        let mode_appimg = InstallMode::AppImage {
            appimage_path: appimage_path.clone(),
        };
        let UpdateCheckOutcome::UpdateAvailable(cand_appimg) =
            check_for_launcher_update_with_endpoints(
                &good_ep,
                "0.1.0",
                mode_appimg,
                Some(&pubkey_hex),
                DEFAULT_UPDATE_BASE,
                true,
            )
            .unwrap()
        else {
            panic!("expected AppImage UpdateAvailable");
        };
        assert_eq!(cand_appimg.asset_name, "Sharlayan-v0.2.0-x86_64.AppImage");
        let exec_appimg = download_and_apply_self_update_inner(
            &cand_appimg,
            DEFAULT_UPDATE_BASE,
            true,
            |_, _, _| {},
        )
        .unwrap();
        assert_eq!(exec_appimg, appimage_path);
        assert_eq!(fs::read(&appimage_path).unwrap(), new_appimg);
        assert_eq!(
            fs::read(rollback_backup_path_for(&appimage_path)).unwrap(),
            old_elf
        );

        stop.store(true, Ordering::Relaxed);
        let _ = srv.join();
        let _ = fs::remove_dir_all(&base);
    }
}
