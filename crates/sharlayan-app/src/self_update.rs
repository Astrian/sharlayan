//! Atomic self-updater for Sharlayan (supporting both portable `.tar.gz` installs and `.AppImage` bundles).
//!
//! Security & Reliability Guarantees:
//! 1. Detects read-only / package-managed paths (`/usr`, `/app`, Flatpak) and disables in-place mutation.
//! 2. Enforces origin/tag URL pinning on GitHub Releases assets and verifies detached Ed25519 signatures
//!    (`SHA256SUMS.txt.sig`) against the embedded release public key before trusting `SHA256SUMS.txt`.
//! 3. Verifies downloaded release archives against `SHA256SUMS.txt` BEFORE unpacking or replacing.
//! 4. Executes a pre-commit `--help` startup smoke check on the staged executable so broken builds or
//!    missing shared libraries abort cleanly without touching the live installation.
//! 5. Preserves the previous verified executable at `<exe>.old` (via zero-gap hardlink/copy) and uses
//!    same-filesystem `fsync` + atomic `fs::rename`, enabling automatic Supervisor rollback if `execv` fails.
//! 6. Coordinates with the parent Supervisor (`main.rs`) via `execv` hot-restart so Steam Gaming Mode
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

pub const GITHUB_LATEST_RELEASE_API: &str =
    "https://api.github.com/repos/Astrian/sharlayan/releases/latest";
pub const GITHUB_RELEASES_HTML_URL: &str = "https://github.com/Astrian/sharlayan/releases/latest";
pub const TRUSTED_RELEASE_HTML_PREFIX: &str = "https://github.com/Astrian/sharlayan/releases/";
pub const TRUSTED_RELEASE_DOWNLOAD_PREFIX: &str =
    "https://github.com/Astrian/sharlayan/releases/download/";

const MAX_SHA256SUMS_BYTES: usize = 64 * 1024;
const MAX_RELEASE_ARCHIVE_BYTES: u64 = 256 * 1024 * 1024;
const MAX_TAR_METADATA_HEADER_BYTES: u64 = 64 * 1024;
const MAX_TAR_EXTRACTED_TOTAL_BYTES: u64 = 512 * 1024 * 1024;
const MAX_TAR_ENTRY_COUNT: usize = 2048;
const SMOKE_TEST_TIMEOUT: Duration = Duration::from_secs(10);

/// Optional 32-byte (64-hex) Ed25519 release signing public key compiled into official CI builds
/// via `SHARLAYAN_RELEASE_ED25519_PUBKEY`. Automatic in-place self-update is fail-closed unless
/// this public key is embedded and `SHA256SUMS.txt.sig` verifies cleanly.
pub const EMBEDDED_RELEASE_ED25519_PUBKEY_HEX: Option<&str> =
    option_env!("SHARLAYAN_RELEASE_ED25519_PUBKEY");

/// Returns `true` when this binary was compiled with an official Ed25519 release verification key.
pub fn has_embedded_release_signing_pubkey() -> bool {
    EMBEDDED_RELEASE_ED25519_PUBKEY_HEX
        .map(str::trim)
        .is_some_and(|s| !s.is_empty())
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
    /// Raw GitHub tag (e.g. `"v0.2.0"`).
    pub tag_name: String,
    /// Browser release page URL.
    pub html_url: String,
    /// Selected binary asset filename (`Sharlayan-v0.2.0-x86_64.AppImage` or `sharlayan-v0.2.0-x86_64-linux.tar.gz`).
    pub asset_name: String,
    pub asset_download_url: String,
    pub asset_size_bytes: u64,
    /// Companion `SHA256SUMS.txt` download URL.
    pub sha256sums_url: String,
    /// Optional detached Ed25519 signature (`SHA256SUMS.txt.sig`) download URL.
    pub sha256sums_sig_url: String,
    pub install_mode: InstallMode,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateCheckOutcome {
    UpToDate { current_version: String },
    UpdateAvailable(ReleaseUpdateCandidate),
}

#[derive(Deserialize)]
struct GithubReleaseDto {
    #[serde(default)]
    tag_name: String,
    #[serde(default)]
    html_url: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    assets: Vec<GithubAssetDto>,
}

#[derive(Deserialize)]
struct GithubAssetDto {
    #[serde(default)]
    name: String,
    #[serde(default)]
    browser_download_url: String,
    #[serde(default)]
    size: u64,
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

fn build_update_http_agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(10))
        .timeout_read(Duration::from_secs(30))
        .user_agent(&format!(
            "Sharlayan/{} (Linux x86_64)",
            env!("CARGO_PKG_VERSION")
        ))
        .build()
}

/// Checks GitHub Releases `releases/latest` against `env!("CARGO_PKG_VERSION")`.
pub fn check_for_launcher_update() -> Result<UpdateCheckOutcome, String> {
    let mode = detect_install_mode();
    check_for_launcher_update_with_endpoint(
        GITHUB_LATEST_RELEASE_API,
        env!("CARGO_PKG_VERSION"),
        mode,
    )
}

pub fn check_for_launcher_update_with_endpoint(
    api_url: &str,
    current_version: &str,
    install_mode: InstallMode,
) -> Result<UpdateCheckOutcome, String> {
    let agent = build_update_http_agent();
    let resp = agent
        .get(api_url)
        .set("Accept", "application/vnd.github+json")
        .call()
        .map_err(|e| sharlayan_cn::auth::format_redacted_ureq_error("检查启动器更新失败", e))?;
    let dto: GithubReleaseDto = resp
        .into_json()
        .map_err(|e| format!("解析版本发布信息失败: {e}"))?;

    if dto.draft || dto.prerelease || !is_newer_version(current_version, &dto.tag_name) {
        return Ok(UpdateCheckOutcome::UpToDate {
            current_version: current_version.trim_start_matches(['v', 'V']).to_string(),
        });
    }

    let selected_asset = match &install_mode {
        InstallMode::AppImage { .. } => dto.assets.iter().find(|a| {
            let low = a.name.to_ascii_lowercase();
            low.ends_with("x86_64.appimage") || low.ends_with(".appimage")
        }),
        InstallMode::StandaloneDir { .. } => dto.assets.iter().find(|a| {
            let low = a.name.to_ascii_lowercase();
            low.ends_with("x86_64-linux.tar.gz") || low.ends_with("linux.tar.gz")
        }),
        InstallMode::ManagedReadOnly { .. } => None,
    };

    let sums_url = dto
        .assets
        .iter()
        .find(|a| a.name.eq_ignore_ascii_case("SHA256SUMS.txt"))
        .map(|a| a.browser_download_url.clone())
        .unwrap_or_default();

    let sums_sig_url = dto
        .assets
        .iter()
        .find(|a| a.name.eq_ignore_ascii_case("SHA256SUMS.txt.sig"))
        .map(|a| a.browser_download_url.clone())
        .unwrap_or_default();

    let clean_tag = dto.tag_name.trim().to_string();
    let clean_ver = clean_tag.trim_start_matches(['v', 'V']).to_string();
    let raw_html = dto.html_url.trim();
    let html_url = if api_url == GITHUB_LATEST_RELEASE_API {
        if raw_html.starts_with(TRUSTED_RELEASE_HTML_PREFIX) {
            raw_html.to_string()
        } else {
            GITHUB_RELEASES_HTML_URL.to_string()
        }
    } else if raw_html.starts_with("https://")
        || raw_html.starts_with("http://127.0.0.1:")
        || raw_html.starts_with("http://[::1]:")
    {
        raw_html.to_string()
    } else {
        GITHUB_RELEASES_HTML_URL.to_string()
    };

    let (asset_name, asset_download_url, asset_size_bytes) = match selected_asset {
        Some(a) => (a.name.clone(), a.browser_download_url.clone(), a.size),
        None => (String::new(), String::new(), 0),
    };

    // Enforce strict origin + tag prefix pinning when querying the official GitHub Releases API
    // so a poisoned JSON response cannot redirect binary/sums downloads to an arbitrary origin.
    if api_url == GITHUB_LATEST_RELEASE_API {
        let expected_prefix = format!("{TRUSTED_RELEASE_DOWNLOAD_PREFIX}{clean_tag}/");
        for url in [&asset_download_url, &sums_url, &sums_sig_url] {
            if !url.is_empty() && !url.starts_with(&expected_prefix) {
                return Err(
                    "检测到不受信任的版本下载源域名或标签路径不匹配，已拒绝自动更新".to_string(),
                );
            }
        }
    }

    Ok(UpdateCheckOutcome::UpdateAvailable(
        ReleaseUpdateCandidate {
            version: clean_ver,
            tag_name: clean_tag,
            html_url,
            asset_name,
            asset_download_url,
            asset_size_bytes,
            sha256sums_url: sums_url,
            sha256sums_sig_url: sums_sig_url,
            install_mode,
        },
    ))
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
            .ok_or_else(|| "SHA256SUMS.txt.sig 签名长度无效".to_string())?
    } else {
        return Err("SHA256SUMS.txt.sig 签名格式无效".to_string());
    };

    let verifier = UnparsedPublicKey::new(&ED25519, &pk_bytes);
    verifier
        .verify(message, &sig_bytes)
        .map_err(|_| "SHA256SUMS.txt 数字签名校验失败（疑似发布源或网络被篡改），已拒绝自动更新".to_string())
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

fn validate_official_github_candidate_urls(candidate: &ReleaseUpdateCandidate) -> Result<(), String> {
    let clean_tag = candidate.tag_name.trim();
    if !is_safe_release_tag(clean_tag) {
        return Err("发布版本标签格式异常，已拒绝自动更新".to_string());
    }
    let expected_prefix = format!("{TRUSTED_RELEASE_DOWNLOAD_PREFIX}{clean_tag}/");
    for url in [
        &candidate.asset_download_url,
        &candidate.sha256sums_url,
        &candidate.sha256sums_sig_url,
    ] {
        if !url.is_empty() && !url.starts_with(&expected_prefix) {
            return Err(
                "检测到不受信任的版本下载源域名或标签路径不匹配，已拒绝自动更新".to_string(),
            );
        }
    }
    Ok(())
}

fn validate_candidate_url_safety(candidate: &ReleaseUpdateCandidate) -> Result<(), String> {
    let clean_tag = candidate.tag_name.trim();
    if !is_safe_release_tag(clean_tag) {
        return Err("发布版本标签格式异常，已拒绝自动更新".to_string());
    }
    let expected_gh_prefix = format!("{TRUSTED_RELEASE_DOWNLOAD_PREFIX}{clean_tag}/");
    let is_allowed_url = |u: &str| -> bool {
        u.starts_with(&expected_gh_prefix)
            || u.starts_with("http://127.0.0.1:")
            || u.starts_with("http://[::1]:")
    };
    for url in [
        &candidate.asset_download_url,
        &candidate.sha256sums_url,
        &candidate.sha256sums_sig_url,
    ] {
        if !url.is_empty() && !is_allowed_url(url) {
            return Err(
                "检测到不受信任的版本下载源域名或协议，已拒绝自动更新".to_string(),
            );
        }
    }
    Ok(())
}

/// Downloads `candidate`, strictly verifies detached Ed25519 signature (`SHA256SUMS.txt.sig`)
/// against the embedded release public key (fail-closed when the binary has no embedded key!),
/// verifies `SHA-256` against `SHA256SUMS.txt`, runs a `--help` startup smoke test, preserves
/// `<exe>.old`, and atomically replaces the local binary.
///
/// Returns the executable path to `execv` for an in-place Supervisor hot-restart.
pub fn download_and_apply_self_update<F>(
    candidate: &ReleaseUpdateCandidate,
    on_progress: F,
) -> Result<PathBuf, String>
where
    F: FnMut(u64, u64, f64),
{
    let Some(pinned_pk) = EMBEDDED_RELEASE_ED25519_PUBKEY_HEX
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return Err(
            "当前构建未内嵌官方 Ed25519 发布签名公钥 (SHARLAYAN_RELEASE_ED25519_PUBKEY)，已禁用自动覆盖更新；请前往 GitHub Releases 页面手动下载校验，或在 CLI 显式传入 --allow-unsigned-self-update"
                .to_string(),
        );
    };
    validate_official_github_candidate_urls(candidate)?;
    download_and_apply_self_update_with_pubkey(candidate, Some(pinned_pk), on_progress)
}

/// CLI opt-in escape hatch (`sharlayan self-update --allow-unsigned-self-update`) for custom
/// local builds without an embedded Ed25519 public key. Still enforces official GitHub Releases
/// URL pinning, `SHA256SUMS.txt` digest verification, and loud stderr warnings.
pub fn download_and_apply_self_update_allowing_unsigned<F>(
    candidate: &ReleaseUpdateCandidate,
    on_progress: F,
) -> Result<PathBuf, String>
where
    F: FnMut(u64, u64, f64),
{
    validate_official_github_candidate_urls(candidate)?;
    let pinned_pk = EMBEDDED_RELEASE_ED25519_PUBKEY_HEX
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if pinned_pk.is_none() {
        eprintln!(
            "警告: 当前构建未内嵌 Ed25519 发布签名公钥，正在按 --allow-unsigned-self-update 仅依赖同源 SHA256SUMS.txt 更新！"
        );
    }
    download_and_apply_self_update_with_pubkey(candidate, pinned_pk, on_progress)
}

pub fn download_and_apply_self_update_with_pubkey<F>(
    candidate: &ReleaseUpdateCandidate,
    pinned_pubkey_hex: Option<&str>,
    mut on_progress: F,
) -> Result<PathBuf, String>
where
    F: FnMut(u64, u64, f64),
{
    if !candidate.install_mode.can_self_update_in_place() {
        return Err("当前安装目录为只读，无法执行原地更新".to_string());
    }
    if candidate.asset_download_url.is_empty() || candidate.asset_name.is_empty() {
        return Err("当前版本发布中未找到匹配的 Linux x86_64 安装包".to_string());
    }
    if candidate.sha256sums_url.is_empty() {
        return Err("版本发布缺少 SHA256SUMS.txt 校验文件，已拒绝自动更新".to_string());
    }
    validate_candidate_url_safety(candidate)?;

    let clean_tag = candidate.tag_name.trim();
    if !clean_tag.is_empty()
        && !candidate
            .asset_name
            .to_ascii_lowercase()
            .contains(&clean_tag.to_ascii_lowercase())
    {
        return Err(format!(
            "安装包文件名 ({}) 与发布版本标签 ({clean_tag}) 不一致，已拒绝自动更新",
            candidate.asset_name
        ));
    }

    let agent = build_update_http_agent();
    on_progress(0, candidate.asset_size_bytes, 0.0);

    // 1. Fetch `SHA256SUMS.txt` (bounded) and verify detached Ed25519 signature `SHA256SUMS.txt.sig`
    let mut sums_reader = agent
        .get(&candidate.sha256sums_url)
        .call()
        .map_err(|e| sharlayan_cn::auth::format_redacted_ureq_error("拉取 SHA256SUMS.txt 失败", e))?
        .into_reader()
        .take((MAX_SHA256SUMS_BYTES + 1) as u64);
    let mut sums_bytes = Vec::with_capacity(1024);
    sums_reader
        .read_to_end(&mut sums_bytes)
        .map_err(|e| format!("读取 SHA256SUMS.txt 失败: {e}"))?;
    if sums_bytes.len() > MAX_SHA256SUMS_BYTES {
        return Err("SHA256SUMS.txt 体积超出安全上限 (64 KiB)，已拒绝自动更新".to_string());
    }
    let sums_text = String::from_utf8(sums_bytes)
        .map_err(|_| "SHA256SUMS.txt 不是有效的 UTF-8 文本".to_string())?;

    if candidate.sha256sums_sig_url.is_empty() {
        eprintln!(
            "警告: 版本发布 ({}) 缺少 SHA256SUMS.txt.sig 数字签名文件！",
            candidate.tag_name
        );
    }

    if let Some(pk_hex) = pinned_pubkey_hex.map(str::trim).filter(|s| !s.is_empty()) {
        if candidate.sha256sums_sig_url.is_empty() {
            return Err("版本发布缺少 SHA256SUMS.txt.sig 数字签名，已拒绝自动更新".to_string());
        }
        let mut sig_reader = agent
            .get(&candidate.sha256sums_sig_url)
            .call()
            .map_err(|e| {
                sharlayan_cn::auth::format_redacted_ureq_error("拉取 SHA256SUMS.txt.sig 失败", e)
            })?
            .into_reader()
            .take(4096);
        let mut sig_bytes = Vec::with_capacity(128);
        sig_reader
            .read_to_end(&mut sig_bytes)
            .map_err(|e| format!("读取 SHA256SUMS.txt.sig 失败: {e}"))?;
        verify_ed25519_detached_signature(pk_hex, sums_text.as_bytes(), &sig_bytes)?;
    }

    let expected_sha256 = find_expected_sha256(&sums_text, &candidate.asset_name).ok_or_else(|| {
        format!(
            "SHA256SUMS.txt 中未包含 {} 的校验条目",
            candidate.asset_name
        )
    })?;

    // 2. Determine staging directory on the SAME filesystem as the target binary so `fs::rename` is atomic!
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
    let _ = fs::remove_file(&dl_tmp);

    // 3. Stream download while computing SHA-256
    let dl_result = (|| -> Result<String, String> {
        let resp = agent
            .get(&candidate.asset_download_url)
            .call()
            .map_err(|e| sharlayan_cn::auth::format_redacted_ureq_error("下载更新包失败", e))?;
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

    let actual_sha256 = match dl_result {
        Ok(h) => h,
        Err(e) => {
            let _ = fs::remove_file(&dl_tmp);
            return Err(e);
        }
    };

    if actual_sha256 != expected_sha256 {
        let _ = fs::remove_file(&dl_tmp);
        return Err(format!(
            "更新包 SHA-256 校验失败（期望 {}…，实际 {}…），已中止更新",
            &expected_sha256[..12],
            &actual_sha256[..12]
        ));
    }

    // 4. Verified! Perform smoke test, `.old` backup, and atomic replacement depending on InstallMode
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

    // Sync & atomically replace `lan-auth-dist/` first if included in the tarball
    let staged_web = payload_root.join("lan-auth-dist");
    if staged_web.is_dir() {
        let dest_web = install_dir.join("lan-auth-dist");
        let old_web = install_dir.join(".lan-auth-dist.old.tmp");
        let _ = fs::remove_dir_all(&old_web);
        if dest_web.exists() {
            fs::rename(&dest_web, &old_web)
                .map_err(|e| format!("备份旧版局域网登录前端资源失败: {e}"))?;
        }
        if let Err(e) = fs::rename(&staged_web, &dest_web) {
            // Rollback old web assets if rename failed
            if old_web.exists() {
                let _ = fs::rename(&old_web, &dest_web);
            }
            return Err(format!("替换局域网登录前端资源失败: {e}"));
        }
        let _ = fs::remove_dir_all(&old_web);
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
                html_url: GITHUB_RELEASES_HTML_URL.into(),
                asset_name: "sharlayan-v0.2.0-x86_64-linux.tar.gz".into(),
                asset_download_url: format!(
                    "{TRUSTED_RELEASE_DOWNLOAD_PREFIX}v0.2.0/sharlayan-v0.2.0-x86_64-linux.tar.gz"
                ),
                asset_size_bytes: 123,
                sha256sums_url: format!("{TRUSTED_RELEASE_DOWNLOAD_PREFIX}v0.2.0/SHA256SUMS.txt"),
                sha256sums_sig_url: String::new(),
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
    fn mock_github_release_verifies_ed25519_sig_sha256_smoke_test_and_old_rollback_backup() {
        use ring::rand::SystemRandom;
        use ring::signature::{Ed25519KeyPair, KeyPair};

        let base = PathBuf::from(format!(
            "/tmp/sharlayan-self-update-qa-{}",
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

        // Generate an offline Ed25519 release signing keypair + attacker keypair
        let rng = SystemRandom::new();
        let pkcs8 = Ed25519KeyPair::generate_pkcs8(&rng).unwrap();
        let signer = Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).unwrap();
        let pubkey_hex: String = signer
            .public_key()
            .as_ref()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();

        let tar_gz = build_synthetic_tar_gz(&[
            ("sharlayan/sharlayan", &new_elf),
            ("sharlayan/lan-auth-dist/index.html", new_portal_html),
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

        // Spin up local Mock GitHub Releases HTTP server
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let origin = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());

        let release_json = serde_json::json!({
            "tag_name": "v0.2.0",
            "html_url": format!("{origin}/html/v0.2.0"),
            "draft": false,
            "prerelease": false,
            "assets": [
                {
                    "name": "sharlayan-v0.2.0-x86_64-linux.tar.gz",
                    "browser_download_url": format!("{origin}/dl/sharlayan-v0.2.0-x86_64-linux.tar.gz"),
                    "size": tar_gz.len()
                },
                {
                    "name": "Sharlayan-v0.2.0-x86_64.AppImage",
                    "browser_download_url": format!("{origin}/dl/Sharlayan-v0.2.0-x86_64.AppImage"),
                    "size": new_appimg.len()
                },
                {
                    "name": "SHA256SUMS.txt",
                    "browser_download_url": format!("{origin}/dl/SHA256SUMS.txt"),
                    "size": 200
                },
                {
                    "name": "SHA256SUMS.txt.sig",
                    "browser_download_url": format!("{origin}/dl/SHA256SUMS.txt.sig"),
                    "size": 64
                }
            ]
        })
        .to_string()
        .into_bytes();

        let sums_good = format!(
            "{tar_sha}  sharlayan-v0.2.0-x86_64-linux.tar.gz\n\
             {appimg_sha}  Sharlayan-v0.2.0-x86_64.AppImage\n"
        )
        .into_bytes();
        let sig_good = signer.sign(&sums_good).as_ref().to_vec();

        // Signed sums pointing to a broken ELF that fails `--help` smoke test (`exit 1`)
        let sums_broken_smoke =
            format!("{broken_tar_sha}  sharlayan-v0.2.0-x86_64-linux.tar.gz\n").into_bytes();
        let sig_broken_smoke = signer.sign(&sums_broken_smoke).as_ref().to_vec();

        // Compromised Release scenario: attacker replaces BOTH `SHA256SUMS.txt` AND `.tar.gz`
        // so SHA-256 matches, but without the offline Ed25519 private key!
        let attacker_pkcs8 = Ed25519KeyPair::generate_pkcs8(&rng).unwrap();
        let attacker_signer = Ed25519KeyPair::from_pkcs8(attacker_pkcs8.as_ref()).unwrap();
        let sig_attacker = attacker_signer.sign(&sums_broken_smoke).as_ref().to_vec();

        let sums_bad =
            b"0000000000000000000000000000000000000000000000000000000000000000  sharlayan-v0.2.0-x86_64-linux.tar.gz\n"
                .to_vec();
        let sig_for_bad_hash = signer.sign(&sums_bad).as_ref().to_vec();

        let mut routes: HashMap<String, Vec<u8>> = HashMap::new();
        routes.insert("/repos/latest".into(), release_json);
        routes.insert("/dl/sharlayan-v0.2.0-x86_64-linux.tar.gz".into(), tar_gz);
        routes.insert(
            "/dl/broken-sharlayan-v0.2.0-x86_64-linux.tar.gz".into(),
            broken_tar_gz,
        );
        routes.insert("/dl/Sharlayan-v0.2.0-x86_64.AppImage".into(), new_appimg.clone());
        routes.insert("/dl/SHA256SUMS.txt".into(), sums_good);
        routes.insert("/dl/SHA256SUMS.txt.sig".into(), sig_good);
        routes.insert("/dl/SHA256SUMS_BAD.txt".into(), sums_bad);
        routes.insert("/dl/SHA256SUMS_BAD.txt.sig".into(), sig_for_bad_hash);
        routes.insert("/dl/SHA256SUMS_BROKEN_SMOKE.txt".into(), sums_broken_smoke);
        routes.insert(
            "/dl/SHA256SUMS_BROKEN_SMOKE.txt.sig".into(),
            sig_broken_smoke,
        );
        routes.insert("/dl/SHA256SUMS_ATTACKER.txt.sig".into(), sig_attacker);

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
                        if let Some(body) = routes.get(path) {
                            let hdr = format!(
                                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                body.len()
                            );
                            let _ = s.write_all(hdr.as_bytes());
                            let _ = s.write_all(body);
                        } else {
                            let _ =
                                s.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n");
                        }
                    }
                    Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });

        let mode_dir = InstallMode::StandaloneDir {
            exe_path: exe_path.clone(),
            install_dir: opt_dir.clone(),
        };
        let UpdateCheckOutcome::UpdateAvailable(cand_dir) = check_for_launcher_update_with_endpoint(
            &format!("{origin}/repos/latest"),
            "0.1.0",
            mode_dir,
        )
        .unwrap() else {
            panic!("expected UpdateAvailable");
        };
        assert_eq!(cand_dir.version, "0.2.0");
        assert_eq!(cand_dir.asset_name, "sharlayan-v0.2.0-x86_64-linux.tar.gz");

        // 1a. Missing `SHA256SUMS.txt.sig` when pinned Ed25519 key is active -> REJECTED!
        let mut unsigned_cand = cand_dir.clone();
        unsigned_cand.sha256sums_sig_url.clear();
        assert!(
            download_and_apply_self_update_with_pubkey(
                &unsigned_cand,
                Some(&pubkey_hex),
                |_, _, _| {}
            )
            .is_err(),
            "pinned Ed25519 build must reject unsigned releases"
        );

        // 1b. Compromised Release where BOTH archive AND SHA256SUMS match each other, but signed by attacker -> REJECTED!
        let mut hijacked_cand = cand_dir.clone();
        hijacked_cand.asset_download_url =
            format!("{origin}/dl/broken-sharlayan-v0.2.0-x86_64-linux.tar.gz");
        hijacked_cand.sha256sums_url = format!("{origin}/dl/SHA256SUMS_BROKEN_SMOKE.txt");
        hijacked_cand.sha256sums_sig_url = format!("{origin}/dl/SHA256SUMS_ATTACKER.txt.sig");
        assert!(
            download_and_apply_self_update_with_pubkey(
                &hijacked_cand,
                Some(&pubkey_hex),
                |_, _, _| {}
            )
            .is_err(),
            "Ed25519 verification must block attacker-replaced binary + sums pair"
        );
        assert_eq!(fs::read(&exe_path).unwrap(), old_elf);

        // 1c. Tampered SHA-256 archive mismatch -> REJECTED!
        let mut bad_hash_cand = cand_dir.clone();
        bad_hash_cand.sha256sums_url = format!("{origin}/dl/SHA256SUMS_BAD.txt");
        bad_hash_cand.sha256sums_sig_url = format!("{origin}/dl/SHA256SUMS_BAD.txt.sig");
        assert!(
            download_and_apply_self_update_with_pubkey(
                &bad_hash_cand,
                Some(&pubkey_hex),
                |_, _, _| {}
            )
            .is_err()
        );
        assert_eq!(fs::read(&exe_path).unwrap(), old_elf);

        // 1d. Valid signature + valid SHA-256 + valid `\x7FELF` header, EXCEPT `--help` smoke test exits 1 -> REJECTED!
        let mut broken_smoke_cand = cand_dir.clone();
        broken_smoke_cand.asset_download_url =
            format!("{origin}/dl/broken-sharlayan-v0.2.0-x86_64-linux.tar.gz");
        broken_smoke_cand.sha256sums_url = format!("{origin}/dl/SHA256SUMS_BROKEN_SMOKE.txt");
        broken_smoke_cand.sha256sums_sig_url =
            format!("{origin}/dl/SHA256SUMS_BROKEN_SMOKE.txt.sig");
        assert!(
            download_and_apply_self_update_with_pubkey(
                &broken_smoke_cand,
                Some(&pubkey_hex),
                |_, _, _| {}
            )
            .is_err(),
            "failed --help startup smoke test must abort update and keep old binary"
        );
        assert_eq!(
            fs::read(&exe_path).unwrap(),
            old_elf,
            "failed smoke test must leave running binary and lan-auth-dist untouched"
        );
        assert_eq!(
            fs::read(opt_dir.join("lan-auth-dist/index.html")).unwrap(),
            b"old"
        );

        // 2. Valid signed StandaloneDir atomic update passes smoke test, writes `sharlayan.old` backup,
        //    and replaces BOTH `sharlayan` and `lan-auth-dist/index.html`!
        let exec_after = download_and_apply_self_update_with_pubkey(
            &cand_dir,
            Some(&pubkey_hex),
            |_, _, _| {},
        )
        .unwrap();
        assert_eq!(exec_after, exe_path);
        assert_eq!(fs::read(&exe_path).unwrap(), new_elf);
        assert_eq!(
            fs::read(rollback_backup_path_for(&exe_path)).unwrap(),
            old_elf,
            "previous binary must be preserved at sharlayan.old for rollback"
        );
        assert_eq!(
            fs::read(opt_dir.join("lan-auth-dist/index.html")).unwrap(),
            new_portal_html
        );
        assert_eq!(
            fs::metadata(&exe_path).unwrap().permissions().mode() & 0o777,
            0o755
        );

        // 3. Valid signed AppImage atomic update verifies signature, smoke-tests `--appimage-extract-and-run --help`,
        //    preserves `Sharlayan.AppImage.old`, and replaces `$APPIMAGE`!
        let mode_appimg = InstallMode::AppImage {
            appimage_path: appimage_path.clone(),
        };
        let UpdateCheckOutcome::UpdateAvailable(cand_appimg) =
            check_for_launcher_update_with_endpoint(
                &format!("{origin}/repos/latest"),
                "0.1.0",
                mode_appimg,
            )
            .unwrap()
        else {
            panic!("expected AppImage UpdateAvailable");
        };
        assert_eq!(cand_appimg.asset_name, "Sharlayan-v0.2.0-x86_64.AppImage");
        let exec_appimg = download_and_apply_self_update_with_pubkey(
            &cand_appimg,
            Some(&pubkey_hex),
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
