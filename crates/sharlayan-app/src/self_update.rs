//! Atomic self-updater for Sharlayan (supporting both portable `.tar.gz` installs and `.AppImage` bundles).
//!
//! Security & Reliability Guarantees:
//! 1. Detects read-only / package-managed paths (`/usr`, `/app`, Flatpak) and disables in-place mutation.
//! 2. Verifies downloaded release archives against `SHA256SUMS.txt` BEFORE unpacking or replacing.
//! 3. Uses same-filesystem temporary files + `fsync` + atomic `fs::rename` so interrupted downloads
//!    never leave a half-written or unbootable executable.
//! 4. Coordinates with the parent Supervisor (`main.rs`) via `execv` hot-restart so Steam Gaming Mode
//!    (`gamescope`) stays alive without dropping back to the Steam Library.

use std::env;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant};

use flate2::read::GzDecoder;
use serde::Deserialize;
use sha2::{Digest, Sha256};

pub const GITHUB_LATEST_RELEASE_API: &str =
    "https://api.github.com/repos/Astrian/sharlayan/releases/latest";
pub const GITHUB_RELEASES_HTML_URL: &str = "https://github.com/Astrian/sharlayan/releases/latest";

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

/// Parses `"v0.2.1"` or `"0.2.1"` into `(0, 2, 1)`. Rejects pre-release suffixes (`-rc1`, `-beta`).
pub fn parse_stable_semver(raw: &str) -> Option<(u64, u64, u64)> {
    let trimmed = raw.trim().trim_start_matches(['v', 'V']);
    if trimmed.is_empty() || trimmed.contains('-') {
        return None;
    }
    let core = trimmed.split('+').next().unwrap_or(trimmed);
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    let patch = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor, patch))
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

    let want_appimage = matches!(install_mode, InstallMode::AppImage { .. });
    let selected_asset = if want_appimage {
        dto.assets.iter().find(|a| {
            let low = a.name.to_ascii_lowercase();
            low.ends_with("x86_64.appimage") || low.ends_with(".appimage")
        })
    } else {
        dto.assets.iter().find(|a| {
            let low = a.name.to_ascii_lowercase();
            low.ends_with("x86_64-linux.tar.gz") || low.ends_with("linux.tar.gz")
        })
    }
    .or_else(|| {
        // Fallback for ReadOnly mode so user can still see the new version & open HTML URL
        dto.assets.first()
    });

    let sums_url = dto
        .assets
        .iter()
        .find(|a| a.name.eq_ignore_ascii_case("SHA256SUMS.txt"))
        .map(|a| a.browser_download_url.clone())
        .unwrap_or_default();

    let clean_ver = dto.tag_name.trim().trim_start_matches(['v', 'V']).to_string();
    let html_url = if dto.html_url.trim().is_empty() {
        GITHUB_RELEASES_HTML_URL.to_string()
    } else {
        dto.html_url
    };

    let (asset_name, asset_download_url, asset_size_bytes) = match selected_asset {
        Some(a) => (a.name.clone(), a.browser_download_url.clone(), a.size),
        None => (String::new(), String::new(), 0),
    };

    Ok(UpdateCheckOutcome::UpdateAvailable(
        ReleaseUpdateCandidate {
            version: clean_ver,
            tag_name: dto.tag_name,
            html_url,
            asset_name,
            asset_download_url,
            asset_size_bytes,
            sha256sums_url: sums_url,
            install_mode,
        },
    ))
}

/// Parses `SHA256SUMS.txt` lines (`<64-hex>  <filename>` or `<64-hex> *<filename>`) and returns
/// the expected lowercase 64-character SHA-256 hex digest for `target_filename`.
pub fn find_expected_sha256(sums_text: &str, target_filename: &str) -> Option<String> {
    for line in sums_text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let mut parts = trimmed.split_whitespace();
        let hash = parts.next()?;
        let raw_name = parts.next()?;
        let clean_name = raw_name
            .trim_start_matches('*')
            .rsplit('/')
            .next()
            .unwrap_or(raw_name);
        if clean_name == target_filename
            && hash.len() == 64
            && hash.chars().all(|c| c.is_ascii_hexdigit())
        {
            return Some(hash.to_ascii_lowercase());
        }
    }
    None
}

/// Downloads `candidate`, verifies its `SHA-256` against `SHA256SUMS.txt`, and atomically replaces
/// the local binary (plus `lan-auth-dist/` for `.tar.gz` installs).
///
/// Returns the executable path to `execv` for an in-place Supervisor hot-restart.
pub fn download_and_apply_self_update<F>(
    candidate: &ReleaseUpdateCandidate,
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

    let agent = build_update_http_agent();
    on_progress(0, candidate.asset_size_bytes, 0.0);

    // 1. Fetch & parse `SHA256SUMS.txt` first
    let sums_text = agent
        .get(&candidate.sha256sums_url)
        .call()
        .map_err(|e| sharlayan_cn::auth::format_redacted_ureq_error("拉取 SHA256SUMS.txt 失败", e))?
        .into_string()
        .map_err(|e| format!("读取 SHA256SUMS.txt 失败: {e}"))?;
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
            hasher.update(&buf[..n]);
            out_file
                .write_all(&buf[..n])
                .map_err(|e| format!("写入临时更新包失败: {e}"))?;
            downloaded += n as u64;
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

    // 4. Verified! Perform atomic replacement depending on InstallMode
    match &candidate.install_mode {
        InstallMode::AppImage { appimage_path } => {
            // Verify ELF header on AppImage
            verify_elf_magic(&dl_tmp)?;
            fs::set_permissions(&dl_tmp, fs::Permissions::from_mode(0o755))
                .map_err(|e| format!("设置 AppImage 可执行权限失败: {e}"))?;
            if let Err(e) = fs::rename(&dl_tmp, appimage_path) {
                let _ = fs::remove_file(&dl_tmp);
                return Err(format!("原子替换 AppImage 失败: {e}"));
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

    // Sync & atomically replace `lan-auth-dist/` first if included in the tarball
    let staged_web = payload_root.join("lan-auth-dist");
    if staged_web.is_dir() {
        let dest_web = install_dir.join("lan-auth-dist");
        let old_web = install_dir.join(".lan-auth-dist.old.tmp");
        let _ = fs::remove_dir_all(&old_web);
        if dest_web.exists() {
            let _ = fs::rename(&dest_web, &old_web);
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

    // Atomically replace running executable via same-directory rename!
    let staged_exe_same_dir = install_dir.join(format!(
        ".sharlayan.bin-ready-{}.tmp",
        std::process::id()
    ));
    fs::rename(&staged_bin, &staged_exe_same_dir)
        .map_err(|e| format!("准备新版本主程序失败: {e}"))?;
    fs::rename(&staged_exe_same_dir, target_exe_path)
        .map_err(|e| format!("原子替换主程序 {} 失败: {e}", target_exe_path.display()))?;

    Ok(())
}

/// Minimal, traversal-safe POSIX USTAR/PAX tar reader supporting regular files (`'0'` / `'\0'`),
/// directories (`'5'`), PAX extended path headers (`'x'`), and GNU LongLink (`'L'`).
fn unpack_ustar_stream<R: Read>(reader: &mut R, dest_root: &Path) -> Result<(), String> {
    let mut header = [0u8; 512];
    let mut pending_long_path: Option<String> = None;

    loop {
        if !read_exact_or_eof(reader, &mut header)? {
            break;
        }
        // Two consecutive 512-byte zero blocks mark end-of-archive
        if header.iter().all(|&b| b == 0) {
            break;
        }

        let size = parse_tar_octal(&header[124..136])?;
        let typeflag = header[156];

        let raw_path = if let Some(override_p) = pending_long_path.take() {
            override_p
        } else {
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
        };

        let padded_blocks_bytes = size.div_ceil(512) * 512;
        let pad_tail = (padded_blocks_bytes - size) as usize;

        match typeflag {
            b'L' => {
                // GNU LongLink path payload
                let mut buf = vec![0u8; size as usize];
                reader
                    .read_exact(&mut buf)
                    .map_err(|e| format!("读取 tar LongLink 失败: {e}"))?;
                skip_bytes(reader, pad_tail)?;
                pending_long_path = Some(trim_nul_bytes(&buf).to_string());
            }
            b'x' | b'g' => {
                // PAX extended header (`<len> path=<value>\n`)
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
                let safe_rel = sanitize_tar_rel_path(&raw_path)?;
                if !safe_rel.as_os_str().is_empty() {
                    fs::create_dir_all(dest_root.join(safe_rel))
                        .map_err(|e| format!("创建解压目录失败: {e}"))?;
                }
                skip_bytes(reader, padded_blocks_bytes as usize)?;
            }
            b'0' | 0 => {
                let safe_rel = sanitize_tar_rel_path(&raw_path)?;
                if safe_rel.as_os_str().is_empty() {
                    skip_bytes(reader, padded_blocks_bytes as usize)?;
                    continue;
                }
                let out_path = dest_root.join(safe_rel);
                if let Some(parent) = out_path.parent() {
                    fs::create_dir_all(parent)
                        .map_err(|e| format!("创建解压父目录失败: {e}"))?;
                }
                let mut out_f = OpenOptions::new()
                    .create(true)
                    .truncate(true)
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
                // Skip symlinks/special entries inside update tarballs for safety
                skip_bytes(reader, padded_blocks_bytes as usize)?;
            }
        }
    }
    Ok(())
}

fn sanitize_tar_rel_path(raw: &str) -> Result<PathBuf, String> {
    let trimmed = raw.trim_matches('/');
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
        let want = (rem as usize).min(buf.len());
        r.read_exact(&mut buf[..want])
            .map_err(|e| format!("解压读取文件数据失败: {e}"))?;
        w.write_all(&buf[..want])
            .map_err(|e| format!("解压写入文件数据失败: {e}"))?;
        rem -= want as u64;
    }
    Ok(())
}

fn skip_bytes<R: Read>(r: &mut R, mut rem: usize) -> Result<(), String> {
    let mut scratch = [0u8; 4096];
    while rem > 0 {
        let want = rem.min(scratch.len());
        r.read_exact(&mut scratch[..want])
            .map_err(|e| format!("跳过 tar 填充块失败: {e}"))?;
        rem -= want;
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

        let sums = "\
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
    }

    #[test]
    fn mock_github_release_verifies_sha256_blocks_tampering_and_atomically_updates_dir_and_appimage() {
        let base = PathBuf::from(format!(
            "/tmp/sharlayan-self-update-qa-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&base);
        let opt_dir = base.join("opt");
        let appimg_dir = base.join("appimg");
        fs::create_dir_all(opt_dir.join("lan-auth-dist")).unwrap();
        fs::create_dir_all(&appimg_dir).unwrap();

        let old_elf = b"\x7FELFOLD_SHARLAYAN_V0_1_0";
        let new_elf = b"\x7FELFNEW_SHARLAYAN_V0_2_0_VERIFIED";
        let new_appimg = b"\x7FELFNEW_APPIMAGE_V0_2_0_VERIFIED";
        let new_portal_html = b"<!doctype html><title>Portal v0.2.0</title>";

        let exe_path = opt_dir.join("sharlayan");
        let appimage_path = appimg_dir.join("Sharlayan.AppImage");
        fs::write(&exe_path, old_elf).unwrap();
        fs::write(opt_dir.join("lan-auth-dist/index.html"), b"old").unwrap();
        fs::write(&appimage_path, old_elf).unwrap();

        let tar_gz = build_synthetic_tar_gz(&[
            ("sharlayan/sharlayan", new_elf),
            ("sharlayan/lan-auth-dist/index.html", new_portal_html),
        ]);
        let tar_sha: String = Sha256::digest(&tar_gz)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        let appimg_sha: String = Sha256::digest(new_appimg)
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
        let sums_bad =
            b"0000000000000000000000000000000000000000000000000000000000000000  sharlayan-v0.2.0-x86_64-linux.tar.gz\n"
                .to_vec();

        let mut routes: HashMap<String, Vec<u8>> = HashMap::new();
        routes.insert("/repos/latest".into(), release_json);
        routes.insert("/dl/sharlayan-v0.2.0-x86_64-linux.tar.gz".into(), tar_gz);
        routes.insert(
            "/dl/Sharlayan-v0.2.0-x86_64.AppImage".into(),
            new_appimg.to_vec(),
        );
        routes.insert("/dl/SHA256SUMS.txt".into(), sums_good);
        routes.insert("/dl/SHA256SUMS_BAD.txt".into(), sums_bad);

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
                            let _ = s.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n");
                        }
                    }
                    Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });

        // 1. StandaloneDir check + tampered SHA256SUMS rejection (old binary must remain untouched!)
        let mode_dir = InstallMode::StandaloneDir {
            exe_path: exe_path.clone(),
            install_dir: opt_dir.clone(),
        };
        let UpdateCheckOutcome::UpdateAvailable(mut cand_dir) =
            check_for_launcher_update_with_endpoint(&format!("{origin}/repos/latest"), "0.1.0", mode_dir)
                .unwrap()
        else {
            panic!("expected UpdateAvailable");
        };
        assert_eq!(cand_dir.version, "0.2.0");
        assert_eq!(cand_dir.asset_name, "sharlayan-v0.2.0-x86_64-linux.tar.gz");

        let mut bad_cand = cand_dir.clone();
        bad_cand.sha256sums_url = format!("{origin}/dl/SHA256SUMS_BAD.txt");
        assert!(download_and_apply_self_update(&bad_cand, |_, _, _| {}).is_err());
        assert_eq!(
            fs::read(&exe_path).unwrap(),
            old_elf,
            "tampered update must never overwrite existing binary"
        );

        // 2. Valid StandaloneDir atomic update replaces BOTH `sharlayan` and `lan-auth-dist/index.html`!
        cand_dir.sha256sums_url = format!("{origin}/dl/SHA256SUMS.txt");
        let exec_after = download_and_apply_self_update(&cand_dir, |_, _, _| {}).unwrap();
        assert_eq!(exec_after, exe_path);
        assert_eq!(fs::read(&exe_path).unwrap(), new_elf);
        assert_eq!(
            fs::read(opt_dir.join("lan-auth-dist/index.html")).unwrap(),
            new_portal_html
        );
        assert_eq!(
            fs::metadata(&exe_path).unwrap().permissions().mode() & 0o777,
            0o755
        );

        // 3. Valid AppImage atomic update selects `.AppImage` asset and replaces `$APPIMAGE`!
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
        let exec_appimg = download_and_apply_self_update(&cand_appimg, |_, _, _| {}).unwrap();
        assert_eq!(exec_appimg, appimage_path);
        assert_eq!(fs::read(&appimage_path).unwrap(), new_appimg);

        stop.store(true, Ordering::Relaxed);
        let _ = srv.join();
        let _ = fs::remove_dir_all(&base);
    }
}
