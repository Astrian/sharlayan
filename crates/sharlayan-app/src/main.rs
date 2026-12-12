pub mod self_update;
mod ui;

use std::env;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::net::IpAddr;
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use sharlayan_cn::auth::{LoginPollOutcome, SdoCasClient};
use sharlayan_cn::com_bridge::{launch_cn_game, prepare_prefix_compat};
use sharlayan_cn::lan_bridge::CnLanAuthBackend;
use sharlayan_cn::updater::{
    bootstrap_sdo_runtime_components, build_patch_http_agent, check_cn_update_plan,
    default_verify_index_path, discover_cn_client_root, execute_cn_update_plan,
    expand_compat_data_client_candidates, is_valid_cn_client_root, repair_cn_damaged_files,
    resolve_client_root, verify_cn_client, verify_cn_recent_unverified,
};
use sharlayan_cn::CnSdoProvider;
use sharlayan_core::browser::is_gamescope_compositor;
use sharlayan_core::config::{AssetMergePreference, LauncherConfig, SavedAuthSession};
use sharlayan_core::proton::{
    assemble_prefix_ff14_symlinks, default_sharlayan_game_bin_dir, default_sharlayan_prefix_dir,
    default_sharlayan_sdo_dir, discover_default_proton, discover_proton,
    discover_proton_with_preference, ProtonInstallation,
};
use sharlayan_core::region::{DataCenterRoute, RegionProvider, SensitiveTicket};
use sharlayan_core::steam_shortcut::{
    graceful_shutdown_steam_and_wait, install_sharlayan_steam_shortcut, is_steam_client_running,
    relaunch_steam_background, remove_sharlayan_steam_shortcut,
};
use sharlayan_core::storage::IoSchedulePolicy;
use sharlayan_core::verify::{
    current_unix_timestamp_secs, FileIssueKind, VerifyIndex, VerifyMode,
};
use sharlayan_lan_auth::{
    detect_lan_ipv4, EphemeralLanAuthV2Session, LanUiEvent, LanV2SessionResult,
    DEFAULT_PAIRING_TIMEOUT,
};
use ui::{run_gui_once, GuiExitDecision, GuiLaunchConfig};
use zeroize::Zeroize;

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    let exit_code = match run_cli(&args) {
        Ok(()) => 0,
        Err(err) => {
            eprintln!("错误: {err}");
            1
        }
    };
    if exit_code != 0 {
        std::process::exit(exit_code);
    }
}

fn run_cli(args: &[String]) -> Result<(), String> {
    match args.first().map(String::as_str) {
        None => cmd_gui_supervisor(&[]),
        Some("gui") => cmd_gui_supervisor(&args[1..]),
        Some("--internal-gui-once") => cmd_internal_gui_once(&args[1..]),
        Some("inspect") => {
            let dir = args
                .get(1)
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("."));
            cmd_inspect(&dir)
        }
        Some("servers") => cmd_servers(),
        Some("update") => cmd_update(&args[1..]),
        Some("verify") => cmd_verify(&args[1..]),
        Some("prepare-compat") => cmd_prepare_compat(&args[1..]),
        Some("launch") => cmd_launch(&args[1..]),
        Some("logout") => cmd_logout(),
        Some("add-to-steam") => cmd_add_to_steam(&args[1..]),
        Some("self-update") => cmd_self_update(&args[1..]),
        Some("uninstall") => cmd_uninstall(&args[1..]),
        Some("--help") | Some("-h") | Some("help") => {
            print_help();
            Ok(())
        }
        Some(flag) if flag.starts_with("--") => cmd_gui_supervisor(args),
        Some(other) => Err(format!(
            "未知子命令 `{other}`，请运行 `sharlayan --help` 查看帮助"
        )),
    }
}

fn print_help() {
    println!(
        "Sharlayan (萨雷安) v{} — Bazzite & Linux 掌机原生《最终幻想 XIV》启动器",
        env!("CARGO_PKG_VERSION")
    );
    println!();
    println!("用法:");
    println!("  sharlayan [gui] [选项]                       启动原生掌机手柄图形界面 (游戏运行期间零驻留守护)");
    println!("  sharlayan inspect [<ff14-dir>]               探测块设备调度策略、本地客户端版本、Proton 与会话状态");
    println!("  sharlayan servers                            实时拉取国服四大区开放状态与启动参数 (server.json)");
    println!("  sharlayan update [选项]                      检查并执行国服 V3 流式“一读三算”增量补丁更新");
    println!("  sharlayan verify [选项]                      执行 <2s 快速元数据校验或深度全量 MD5 校验/单文件修复");
    println!("  sharlayan prepare-compat [选项]              只读提取生成兼容 .tlb 并在 Prefix 内编译 SdoComBridge.exe");
    println!("  sharlayan launch [选项]                      命令行模式：认证、COM 凭据交接并拉起 ffxiv_dx11.exe");
    println!("  sharlayan logout                             清除本机 0600 权限保存的盛趣登录态");
    println!("  sharlayan add-to-steam [--restart-steam]     将 Sharlayan 与全套封面添加至本地 Steam 游戏库");
    println!("  sharlayan self-update [--check-only]         检查并原子更新 Sharlayan 启动器自身");
    println!("  sharlayan uninstall [--purge] [--yes]        卸载启动器、桌面快捷方式与 Steam 库条目（保留游戏本体）");
    println!();
    println!("通用路径选项:");
    println!("  --compat-data <dir>   指定 STEAM_COMPAT_DATA_PATH (如 .../ff14-cn/compatdata)");
    println!("  --game-dir <dir>      指定客户端根目录 (默认 <compat-data>/pfx/drive_c/FF14)");
    println!("  --steam-root <dir>    指定 Steam 根目录 (默认自动探测 ~/.local/share/Steam)");
    println!("  --lan-ip <IPv4>       局域网辅助登录二维码使用的本机局域网 IP (默认自动探测)");
    println!("  --once                (gui) 拉起游戏并退出后不再重新打开启动器界面");
    println!();
    println!("update / verify 选项:");
    println!(
        "  --check-only          (update) 仅对比远程 ver2.dat 规划最短补丁链路，不下载修改文件"
    );
    println!("  --merge-pref <方案>   (update) 整理方案: better (注重质量，默认全量校验原子替换) | faster (内置盘为注重速度 / SD 卡为注重效率，原地合并省空间)");
    println!("  --recent              (verify) 仅对近期原地合并（「注重速度」/「注重效率」）未校验的资源文件执行定向 MD5 回溯校验");
    println!(
        "  --deep                (verify) 强制执行全盘流式 MD5 深度校验 (MicroSD 自动限流单并发)"
    );
    println!("  --repair              (verify) 对校验异常或缺失的文件自动签名拉取单文件修复");
    println!();
    println!("launch 选项:");
    println!("  --area <名称或ID>     选择大区 (豆豆柴/8, 莫古力/6, 猫小胖/7, 陆行鸟/1)");
    println!("  --auth <模式>         认证方式: auto (默认优先复用会话) | qr (叨鱼扫码) | lan (手机网页双向加密辅助) | otp (本地动态码)");
    println!("  --no-wait             确认 COM 凭据交接完成后立即返回，不阻塞等待游戏进程退出");
}

#[derive(Serialize, Deserialize)]
struct SupervisorHandoffPayload {
    #[serde(default)]
    restart_exec_path: Option<PathBuf>,
    #[serde(default)]
    area_id: String,
    #[serde(default)]
    ticket: String,
    #[serde(default)]
    snda_id: String,
    #[serde(default)]
    account_masked: String,
}

enum SupervisorNextAction {
    LaunchGame {
        area_id: String,
        ticket: SensitiveTicket,
    },
    RestartUpdatedLauncher {
        exec_path: PathBuf,
    },
}

impl Drop for SupervisorHandoffPayload {
    fn drop(&mut self) {
        self.ticket.zeroize();
        self.snda_id.zeroize();
    }
}

/// Resolves the only directory this process may place a GUI handoff file in: a 0700 directory
/// owned by the current euid (`$XDG_RUNTIME_DIR`, or a private `$TMPDIR/sharlayan-runtime-<euid>`).
fn resolve_private_runtime_dir() -> Result<PathBuf, String> {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};

    let euid = unsafe { libc::geteuid() };
    let is_private_owned_dir = |dir: &Path| -> bool {
        let Ok(meta) = fs::symlink_metadata(dir) else {
            return false;
        };
        let ft = meta.file_type();
        !ft.is_symlink() && ft.is_dir() && meta.uid() == euid && (meta.mode() & 0o077) == 0
    };

    let base_dir = match env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .filter(|p| is_private_owned_dir(p))
    {
        Some(xdg) => xdg,
        None => {
            let fallback = env::temp_dir().join(format!("sharlayan-runtime-{euid}"));
            if !fallback.exists() {
                fs::DirBuilder::new()
                    .recursive(true)
                    .mode(0o700)
                    .create(&fallback)
                    .map_err(|e| format!("无法创建安全运行时目录 {}: {e}", fallback.display()))?;
            }
            let meta = fs::symlink_metadata(&fallback)
                .map_err(|e| format!("无法校验运行时目录 {}: {e}", fallback.display()))?;
            if meta.file_type().is_symlink() || !meta.file_type().is_dir() || meta.uid() != euid {
                return Err(format!(
                    "拒绝使用所有权异常的运行时目录: {}",
                    fallback.display()
                ));
            }
            if (meta.mode() & 0o077) != 0 {
                fs::set_permissions(&fallback, fs::Permissions::from_mode(0o700))
                    .map_err(|e| format!("无法收紧运行时目录 0700 权限: {e}"))?;
            }
            if !is_private_owned_dir(&fallback) {
                return Err(format!(
                    "运行时目录权限不符合 0700 安全约束: {}",
                    fallback.display()
                ));
            }
            fallback
        }
    };

    Ok(base_dir)
}

fn secure_runtime_handoff_path(seq: u64) -> Result<PathBuf, String> {
    let base_dir = resolve_private_runtime_dir()?;
    sweep_stale_orphan_handoff_files(&base_dir);

    let mut nonce_bytes = [0u8; 16];
    use rand::RngCore as _;
    rand::thread_rng().fill_bytes(&mut nonce_bytes);
    let nonce: String = nonce_bytes.iter().map(|b| format!("{b:02x}")).collect();

    Ok(base_dir.join(format!(
        "sharlayan-handoff-{}-{seq}-{nonce}.json",
        std::process::id()
    )))
}

fn sweep_stale_orphan_handoff_files(base_dir: &Path) {
    use std::os::unix::fs::MetadataExt;
    let euid = unsafe { libc::geteuid() };
    let Ok(entries) = fs::read_dir(base_dir) else {
        return;
    };
    let now = std::time::SystemTime::now();
    for entry in entries.flatten() {
        let fname = entry.file_name();
        let Some(name_str) = fname.to_str() else {
            continue;
        };
        if !name_str.starts_with("sharlayan-handoff-") || !name_str.ends_with(".json") {
            continue;
        }
        let p = entry.path();
        let Ok(meta) = fs::symlink_metadata(&p) else {
            continue;
        };
        if meta.file_type().is_symlink() || !meta.is_file() || meta.uid() != euid {
            continue;
        }
        let is_stale = meta
            .modified()
            .ok()
            .and_then(|m| now.duration_since(m).ok())
            .is_some_and(|age| age > Duration::from_secs(300));
        if is_stale {
            shred_and_unlink_file(&p, meta.len());
        }
    }
}

fn shred_and_unlink_file(path: &Path, len_hint: u64) {
    if len_hint > 0 && len_hint <= 64 * 1024 {
        if let Ok(mut f) = OpenOptions::new().write(true).open(path) {
            let zeros = vec![0u8; len_hint as usize];
            let _ = f.write_all(&zeros);
            let _ = f.sync_all();
        }
    }
    let _ = fs::remove_file(path);
}

fn compat_data_has_valid_cn_client(cd: &Path) -> Option<PathBuf> {
    expand_compat_data_client_candidates(cd)
        .into_iter()
        .find(|p| is_valid_cn_client_root(p))
}

fn cmd_gui_supervisor(args: &[String]) -> Result<(), String> {
    let mut flags = LaunchFlags::default();
    let mut run_once_only = false;

    let mut i = 0usize;
    while i < args.len() {
        match args[i].as_str() {
            "--compat-data" => {
                i += 1;
                flags.compat_data = Some(PathBuf::from(
                    args.get(i).ok_or("--compat-data 缺少路径参数")?,
                ));
            }
            "--game-dir" | "--game-root" => {
                i += 1;
                flags.game_dir = Some(PathBuf::from(args.get(i).ok_or("--game-dir 缺少路径参数")?));
            }
            "--steam-root" => {
                i += 1;
                flags.steam_root = Some(PathBuf::from(
                    args.get(i).ok_or("--steam-root 缺少路径参数")?,
                ));
            }
            "--lan-ip" => {
                i += 1;
                flags.lan_ip = Some(args.get(i).ok_or("--lan-ip 缺少 IPv4 参数")?.clone());
            }
            "--once" => {
                run_once_only = true;
            }
            other => return Err(format!("未知 GUI 选项 `{other}`")),
        }
        i += 1;
    }

    // Persist explicit path flags upfront so child GUI & future runs inherit them seamlessly
    let cfg_path = LauncherConfig::default_path();
    let mut cfg = cfg_path
        .as_deref()
        .map(LauncherConfig::load_from)
        .unwrap_or_default();
    let mut cfg_dirty = false;

    if let Some(ref cd) = flags.compat_data {
        if cfg.compat_data_path.as_ref() != Some(cd) {
            cfg.compat_data_path = Some(cd.clone());
            cfg_dirty = true;
        }
        if flags.game_dir.is_none() {
            if let Some(found) = discover_cn_client_root(None, Some(cd), None, None, None) {
                if cfg.game_root_path.as_ref() != Some(&found) {
                    cfg.game_root_path = Some(found);
                    cfg_dirty = true;
                }
            }
        }
    } else if cfg.compat_data_path.is_none() {
        if let Some(cd) = env::var_os("STEAM_COMPAT_DATA_PATH").map(PathBuf::from) {
            if let Some(found) = compat_data_has_valid_cn_client(&cd) {
                cfg.compat_data_path = Some(cd);
                cfg.game_root_path = Some(found);
                cfg_dirty = true;
            }
        }
    }
    if let Some(ref gd) = flags.game_dir {
        cfg.game_root_path = Some(resolve_client_root(gd));
        cfg_dirty = true;
    }
    if let Some(ref sr) = flags.steam_root {
        cfg.steam_root_path = Some(sr.clone());
        cfg_dirty = true;
    }
    if cfg_dirty {
        if let Some(ref cp) = cfg_path {
            let _ = cfg.save_to(cp);
        }
    }

    let exe_path = env::current_exe().map_err(|e| format!("无法解析当前可执行文件路径: {e}"))?;
    let mut seq = 0u64;

    loop {
        seq += 1;
        let handoff_file = secure_runtime_handoff_path(seq)?;
        let _ = fs::remove_file(&handoff_file);

        let mut child_cmd = Command::new(&exe_path);
        child_cmd.arg("--internal-gui-once").arg(&handoff_file);
        // Under `gamescope` Xwayland, RandR exposes handheld physical mm (`160x100mm`), causing
        // `winit` to compute `3.0x` DPI (`2880x1620` hints). Pin X11 base scale to `1.0` so the
        // GUI's physical-viewport-to-960x540 scaler operates on clean 1:1 pixel dimensions.
        if is_gamescope_compositor() && env::var_os("WINIT_X11_SCALE_FACTOR").is_none() {
            child_cmd.env("WINIT_X11_SCALE_FACTOR", "1");
        }
        if let Some(ref gd) = flags.game_dir {
            child_cmd.arg("--game-dir").arg(gd);
        }
        if let Some(ref cd) = flags.compat_data {
            child_cmd.arg("--compat-data").arg(cd);
        }
        if let Some(ref lip) = flags.lan_ip {
            child_cmd.arg("--lan-ip").arg(lip);
        }

        let status = child_cmd
            .status()
            .map_err(|e| format!("启动 GUI 子进程失败: {e}"))?;

        let handoff_opt = read_and_shred_handoff(&handoff_file)?;
        if !status.success() && handoff_opt.is_none() {
            return Err(format!("GUI 窗口进程异常退出 (状态码: {status})"));
        }

        let Some(next_action) = handoff_opt else {
            // User closed the launcher window normally -> exit back to Steam / Desktop!
            return Ok(());
        };

        match next_action {
            SupervisorNextAction::RestartUpdatedLauncher { exec_path } => {
                // Replace the running Supervisor process image in place via POSIX `execv`
                // so our PID stays identical under Steam Gaming Mode (`gamescope`)!
                if env::var_os("SHARLAYAN_LAN_WEB_DIST")
                    .is_some_and(|v| v.to_string_lossy().starts_with("/tmp/.mount_"))
                {
                    env::remove_var("SHARLAYAN_LAN_WEB_DIST");
                }
                let orig_args: Vec<std::ffi::OsString> = env::args_os().skip(1).collect();
                let err = Command::new(&exec_path).args(&orig_args).exec();
                // If `exec()` returned, `execv` failed — attempt automatic `.old` rollback!
                let old_backup = self_update::rollback_backup_path_for(&exec_path);
                if old_backup.is_file() {
                    eprintln!(
                        "警告: 启动新版本 ({}) 失败 ({err})，正在自动回滚至上一版本 ({})...",
                        exec_path.display(),
                        old_backup.display()
                    );
                    if fs::rename(&old_backup, &exec_path).is_ok() {
                        sharlayan_core::patch::sync_parent_dir(&exec_path);
                        let rb_err = Command::new(&exec_path).args(&orig_args).exec();
                        return Err(format!(
                            "热重启新版本失败 ({err}) 且自动回滚启动 ({}) 亦失败: {rb_err}",
                            exec_path.display()
                        ));
                    }
                }
                return Err(format!(
                    "热重启新版本启动器 ({}) 失败: {err}",
                    exec_path.display()
                ));
            }
            SupervisorNextAction::LaunchGame { area_id, ticket } => {
                // At this point the GUI process has 100% exited:
                // 0 MB wgpu VRAM, 0 X11/Wayland windows, 0 /dev/input gamepad fds held!
                if let Err(err) = supervisor_launch_game_blocking(&flags, &area_id, &ticket) {
                    eprintln!("启动游戏遇到错误: {err}");
                }
                drop(ticket);
            }
        }

        if run_once_only {
            return Ok(());
        }
    }
}

fn read_and_shred_handoff(path: &Path) -> Result<Option<SupervisorNextAction>, String> {
    use std::os::unix::fs::MetadataExt;

    let Ok(meta) = fs::symlink_metadata(path) else {
        return Ok(None);
    };
    let euid = unsafe { libc::geteuid() };
    if meta.file_type().is_symlink()
        || !meta.is_file()
        || meta.uid() != euid
        || (meta.mode() & 0o077) != 0
        || meta.len() > 64 * 1024
    {
        let _ = fs::remove_file(path);
        return Err("拒绝读取权限或类型异常的 GUI 交接文件".to_string());
    }

    let mut raw_bytes = fs::read(path).unwrap_or_default();
    shred_and_unlink_file(path, meta.len());
    if raw_bytes.is_empty() {
        return Ok(None);
    }

    let parsed_res = serde_json::from_slice::<SupervisorHandoffPayload>(&raw_bytes);
    raw_bytes.zeroize();

    let payload = parsed_res.map_err(|_| "解析 GUI 启动交接凭据失败".to_string())?;
    if let Some(ref exec_path) = payload.restart_exec_path {
        return Ok(Some(SupervisorNextAction::RestartUpdatedLauncher {
            exec_path: exec_path.clone(),
        }));
    }
    if payload.ticket.trim().is_empty() || payload.snda_id.trim().is_empty() {
        return Err("GUI 启动交接凭据不完整 (缺少单次 ticket 或 snda_id)".to_string());
    }
    let area_id = payload.area_id.clone();
    let ticket = SensitiveTicket::new(
        payload.ticket.clone(),
        payload.snda_id.clone(),
        payload.area_id.clone(),
        payload.account_masked.clone(),
    );
    Ok(Some(SupervisorNextAction::LaunchGame { area_id, ticket }))
}

fn supervisor_launch_game_blocking(
    flags: &LaunchFlags,
    area_id: &str,
    ticket: &SensitiveTicket,
) -> Result<(), String> {
    let cfg_path = LauncherConfig::default_path();
    let mut cfg = cfg_path
        .as_deref()
        .map(LauncherConfig::load_from)
        .unwrap_or_default();

    let (proton, compat_data, game_dir) = resolve_environment(flags, &mut cfg)?;
    let provider = CnSdoProvider;
    let routes = provider.fetch_data_centers()?;
    let route = select_data_center(&routes, Some(area_id), None)?;
    if !route.is_open {
        return Err(format!("大区 `{}` 当前处于维护状态", route.name));
    }

    cfg.selected_area_id = Some(route.effective_area_id().to_string());
    if let Some(ref cp) = cfg_path {
        let _ = cfg.save_to(cp);
    }

    let prefix_ff14_root = ensure_sdo_runtime_and_symlinks(&compat_data, &game_dir)?;
    prepare_prefix_compat(&proton, &compat_data, &prefix_ff14_root)?;
    let outcome = launch_cn_game(
        &proton,
        &compat_data,
        &prefix_ff14_root,
        &route,
        ticket,
        true,
    )?;
    if !outcome.handoff_confirmed {
        eprintln!(
            "[sharlayan] warning: game exited without confirmed COM credential delivery (bridge={})",
            outcome.bridge_final_status
        );
    }
    Ok(())
}

fn ensure_sdo_runtime_and_symlinks(compat_data: &Path, game_dir: &Path) -> Result<PathBuf, String> {
    let sdo_dir = default_sharlayan_sdo_dir();
    let game_root = resolve_client_root(game_dir);
    let has_local_sdo = game_root
        .join("sdo/sdologin/SdoLoginComServer.exe")
        .is_file()
        || sdo_dir.join("sdologin/SdoLoginComServer.exe").is_file();
    if !has_local_sdo {
        let agent = build_patch_http_agent();
        bootstrap_sdo_runtime_components(&agent, &sdo_dir, |msg| {
            eprintln!("[Sharlayan SDO] {msg}");
        })?;
    }
    assemble_prefix_ff14_symlinks(compat_data, &game_root, &sdo_dir)
}

/// `--internal-gui-once` is a supervisor→GUI child contract, not a public write primitive.
/// Restrict the output to the private runtime directory with the supervisor's filename shape so
/// invoking it directly cannot write an arbitrary `0600` file wherever the user points it.
fn validate_internal_handoff_path(path: &Path) -> Result<(), String> {
    let base_dir = resolve_private_runtime_dir()?;
    validate_internal_handoff_path_within(&base_dir, path)
}

fn validate_internal_handoff_path_within(base_dir: &Path, path: &Path) -> Result<(), String> {
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or("--internal-gui-once 交接路径缺少文件名")?;
    if !name.starts_with("sharlayan-handoff-") || !name.ends_with(".json") {
        return Err(
            "--internal-gui-once 交接路径必须是运行时目录内的 sharlayan-handoff-*.json".to_string(),
        );
    }
    let parent = path
        .parent()
        .ok_or("--internal-gui-once 交接路径缺少父目录")?;
    let canonical_base = base_dir
        .canonicalize()
        .map_err(|e| format!("无法解析安全运行时目录 {}: {e}", base_dir.display()))?;
    let canonical_parent = parent
        .canonicalize()
        .map_err(|e| format!("无法解析交接路径父目录 {}: {e}", parent.display()))?;
    if canonical_parent != canonical_base {
        return Err(format!(
            "--internal-gui-once 仅允许写入安全运行时目录 {}，拒绝 {}",
            base_dir.display(),
            path.display()
        ));
    }
    if fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_symlink()) {
        return Err("--internal-gui-once 拒绝符号链接交接路径".to_string());
    }
    Ok(())
}

fn cmd_internal_gui_once(args: &[String]) -> Result<(), String> {
    let handoff_path = PathBuf::from(args.first().ok_or("--internal-gui-once 缺少交接路径参数")?);
    validate_internal_handoff_path(&handoff_path)?;

    let mut compat_data: Option<PathBuf> = None;
    let mut game_dir: Option<PathBuf> = None;
    let mut lan_ip: Option<String> = None;

    let mut i = 1usize;
    while i < args.len() {
        match args[i].as_str() {
            "--compat-data" => {
                i += 1;
                compat_data = Some(PathBuf::from(
                    args.get(i).ok_or("--compat-data 缺少路径参数")?,
                ));
            }
            "--game-dir" | "--game-root" => {
                i += 1;
                game_dir = Some(PathBuf::from(args.get(i).ok_or("--game-dir 缺少路径参数")?));
            }
            "--lan-ip" => {
                i += 1;
                lan_ip = Some(args.get(i).ok_or("--lan-ip 缺少 IPv4 参数")?.clone());
            }
            other => return Err(format!("未知内部 GUI 选项 `{other}`")),
        }
        i += 1;
    }

    let decision = run_gui_once(GuiLaunchConfig {
        explicit_game_dir: game_dir,
        explicit_compat_data: compat_data,
        lan_ip_override: lan_ip,
    })?;

    let payload_opt = match decision {
        GuiExitDecision::QuitLauncher => None,
        GuiExitDecision::RestartLauncher { exec_path } => Some(SupervisorHandoffPayload {
            restart_exec_path: Some(exec_path),
            area_id: String::new(),
            ticket: String::new(),
            snda_id: String::new(),
            account_masked: String::new(),
        }),
        GuiExitDecision::LaunchGame { area_id, ticket } => Some(SupervisorHandoffPayload {
            restart_exec_path: None,
            area_id,
            ticket: ticket.ticket().to_string(),
            snda_id: ticket.snda_id().to_string(),
            account_masked: ticket.account_masked().to_string(),
        }),
    };

    if let Some(payload) = payload_opt {
        use std::os::unix::fs::PermissionsExt;
        let mut serialized =
            serde_json::to_vec(&payload).map_err(|_| "序列化交接数据失败".to_string())?;
        drop(payload);

        let write_handoff_res = (|| -> Result<(), String> {
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&handoff_path)
                .map_err(|e| format!("创建 0600 独占交接文件失败: {e}"))?;
            file.set_permissions(fs::Permissions::from_mode(0o600))
                .map_err(|e| format!("锁定交接文件 0600 权限失败: {e}"))?;
            file.write_all(&serialized)
                .map_err(|e| format!("写入交接数据失败: {e}"))?;
            file.sync_all()
                .map_err(|e| format!("同步交接文件落盘失败: {e}"))?;
            Ok(())
        })();
        let len_hint = serialized.len() as u64;
        serialized.zeroize();
        if let Err(err) = write_handoff_res {
            shred_and_unlink_file(&handoff_path, len_hint);
            return Err(err);
        }
        sharlayan_core::patch::sync_parent_dir(&handoff_path);
    }

    Ok(())
}

fn cmd_add_to_steam(args: &[String]) -> Result<(), String> {
    let restart_steam = args.iter().any(|a| a == "--restart-steam");
    let cfg = LauncherConfig::default_path()
        .as_deref()
        .map(LauncherConfig::load_from)
        .unwrap_or_default();

    let was_running = is_steam_client_running();
    if was_running && restart_steam && !is_gamescope_compositor() {
        println!("正在安全关闭运行中的 Steam 客户端以写入快捷方式...");
        graceful_shutdown_steam_and_wait(Duration::from_secs(18))?;
    } else if was_running {
        eprintln!(
            "提示: 检测到 Steam 正在运行，若写入后未立即生效请重启 Steam（或传入 --restart-steam）。"
        );
    }

    let out = install_sharlayan_steam_shortcut(
        cfg.steam_root_path.as_deref(),
        &ui::views::EMBEDDED_STEAM_GRID_ARTWORK,
    )?;
    println!(
        "✓ 已将 Sharlayan 添加至 {} 个 Steam 账号库 (AppID={}, 路径={})",
        out.profiles_updated,
        out.app_id,
        out.exe_path.display()
    );

    if was_running && restart_steam && !is_gamescope_compositor() {
        println!("正在后台重新拉起 Steam 客户端...");
        relaunch_steam_background();
    }
    Ok(())
}

fn cmd_uninstall(args: &[String]) -> Result<(), String> {
    let mut purge = false;
    let mut assume_yes = false;
    let mut restart_steam = false;
    for arg in args {
        match arg.as_str() {
            "--purge" => purge = true,
            "--yes" | "-y" => assume_yes = true,
            "--restart-steam" => restart_steam = true,
            "--help" | "-h" => {
                println!("用法: sharlayan uninstall [--purge] [--yes] [--restart-steam]");
                println!();
                println!("默认卸载范围:");
                println!("  - 移除 ~/.local/opt/sharlayan 与 ~/.local/bin/sharlayan（或当前可写 AppImage）");
                println!("  - 移除桌面快捷方式与图标 (~/.local/share/applications/sharlayan.desktop)");
                println!("  - 从 Steam shortcuts.vdf 移除 Sharlayan 快捷方式与封面图");
                println!("  - 保留游戏本体目录、启动器配置、登录会话与 Proton Prefix");
                println!();
                println!("选项:");
                println!("  --purge           额外安全销毁登录会话并清理配置、缓存、Proton Prefix 与 SDO 组件（仍绝不删除游戏本体目录）");
                println!("  --yes, -y         跳过交互式确认提示");
                println!("  --restart-steam   卸载前安全关闭运行中的 Steam，移除条目后再后台重启");
                return Ok(());
            }
            other => {
                return Err(format!(
                    "uninstall 未知参数 `{other}`（支持 --purge / --yes / --restart-steam）"
                ));
            }
        }
    }

    let home = env::var_os("HOME")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .ok_or_else(|| "无法解析 $HOME 环境变量".to_string())?;

    let cfg = LauncherConfig::default_path()
        .as_deref()
        .map(LauncherConfig::load_from)
        .unwrap_or_default();
    let install_mode = self_update::detect_install_mode();

    let opt_dir = home.join(".local/opt/sharlayan");
    let bin_link = home.join(".local/bin/sharlayan");
    let desktop_file = home.join(".local/share/applications/sharlayan.desktop");
    let icon_file = home.join(".local/share/icons/hicolor/scalable/apps/sharlayan.svg");
    let config_dir = env::var_os("XDG_CONFIG_HOME")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".config"))
        .join("sharlayan");
    let data_dir = env::var_os("XDG_DATA_HOME")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".local/share"))
        .join("sharlayan");
    let cache_dir = env::var_os("XDG_CACHE_HOME")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".cache"))
        .join("sharlayan");
    let sharlayan_home = home.join(".sharlayan");
    let prefix_dir = default_sharlayan_prefix_dir();
    let sdo_dir = default_sharlayan_sdo_dir();
    let default_game_bin = default_sharlayan_game_bin_dir();

    println!("即将卸载 Sharlayan 启动器：");
    match &install_mode {
        self_update::InstallMode::AppImage { appimage_path } => {
            println!("  - AppImage 文件: {}", appimage_path.display());
        }
        self_update::InstallMode::StandaloneDir { exe_path, .. } => {
            println!("  - 启动器程序: {}", exe_path.display());
        }
        self_update::InstallMode::ManagedReadOnly { reason } => {
            println!("  - 提示: {reason}（不会删除系统只读目录中的程序，仅清理用户空间残留与 Steam 快捷方式）");
        }
    }
    if opt_dir.exists() {
        println!("  - 安装目录: {}", opt_dir.display());
    }
    if bin_link.symlink_metadata().is_ok() {
        println!("  - 命令行入口: {}", bin_link.display());
    }
    if desktop_file.exists() || icon_file.exists() {
        println!("  - 桌面快捷方式与图标: {}", desktop_file.display());
    }
    println!("  - Steam 游戏库中的 Sharlayan 快捷方式与封面图");

    if purge {
        println!("  - [--purge] 安全销毁登录会话并清理配置/数据/缓存/Proton Prefix/SDO 组件:");
        println!("      {}, {}, {}", config_dir.display(), data_dir.display(), cache_dir.display());
        println!("      {}, {}", prefix_dir.display(), sdo_dir.display());
    } else {
        println!("  - 保留: 启动器配置、登录会话与 Proton Prefix（如需一并清理请追加 --purge）");
    }

    let preserved_game_dir = cfg
        .game_root_path
        .clone()
        .unwrap_or_else(|| default_game_bin.clone());
    println!(
        "  - 绝不删除游戏本体目录: {}（如需释放空间请手动删除）",
        preserved_game_dir.display()
    );

    if !assume_yes {
        // SAFETY: `isatty` is a standard POSIX query on STDIN_FILENO (fd 0).
        let is_tty = unsafe { libc::isatty(libc::STDIN_FILENO) != 0 };
        if !is_tty {
            return Err("非交互终端下卸载需要显式传入 --yes 参数确认".to_string());
        }
        print!("确认继续卸载？[y/N] ");
        let _ = io::stdout().flush();
        let mut answer = String::new();
        io::stdin()
            .read_line(&mut answer)
            .map_err(|e| format!("读取确认输入失败: {e}"))?;
        let trimmed = answer.trim();
        if !trimmed.eq_ignore_ascii_case("y") && !trimmed.eq_ignore_ascii_case("yes") {
            println!("已取消卸载。");
            return Ok(());
        }
    }

    // 1. Remove Steam shortcut & grid artwork
    let steam_was_running = is_steam_client_running();
    if steam_was_running && restart_steam && !is_gamescope_compositor() {
        println!("正在安全关闭运行中的 Steam 客户端以移除快捷方式...");
        let _ = graceful_shutdown_steam_and_wait(Duration::from_secs(18));
    }
    match remove_sharlayan_steam_shortcut(cfg.steam_root_path.as_deref()) {
        Ok(out) if out.removed_entries > 0 => {
            println!(
                "✓ 已从 {} 个 Steam 账号库移除 Sharlayan 快捷方式与 {} 张封面图",
                out.profiles_updated, out.removed_grid_files
            );
            if steam_was_running && !restart_steam {
                println!("  提示: 检测到 Steam 正在运行，重启 Steam 后列表将刷新。");
            }
        }
        Ok(_) => {}
        Err(e) => {
            eprintln!("警告: 移除 Steam 快捷方式失败（已跳过）: {e}");
        }
    }
    if steam_was_running && restart_steam && !is_gamescope_compositor() {
        println!("正在后台重新拉起 Steam 客户端...");
        relaunch_steam_background();
    }

    // 2. Remove desktop entry & icon
    for path in [&desktop_file, &icon_file] {
        if path.symlink_metadata().is_ok() {
            let _ = fs::remove_file(path);
        }
    }
    if let Some(app_dir) = desktop_file.parent() {
        let _ = Command::new("update-desktop-database")
            .arg(app_dir)
            .status();
    }
    let _ = Command::new("gtk-update-icon-cache")
        .args(["-f", "-t"])
        .arg(home.join(".local/share/icons/hicolor"))
        .status();

    // 3. Remove ~/.local/bin/sharlayan symlink / entry
    if bin_link.symlink_metadata().is_ok() {
        let _ = fs::remove_file(&bin_link);
    }

    // 4. Remove user-space launcher binary / install directory
    match &install_mode {
        self_update::InstallMode::AppImage { appimage_path } => {
            let _ = fs::remove_file(appimage_path);
            let old = PathBuf::from(format!("{}.old", appimage_path.display()));
            let _ = fs::remove_file(&old);
        }
        self_update::InstallMode::StandaloneDir { exe_path, .. } => {
            if !exe_path.starts_with(&opt_dir) {
                let _ = fs::remove_file(exe_path);
                let old = PathBuf::from(format!("{}.old", exe_path.display()));
                let _ = fs::remove_file(&old);
            }
        }
        self_update::InstallMode::ManagedReadOnly { .. } => {}
    }
    if opt_dir.exists() {
        fs::remove_dir_all(&opt_dir)
            .map_err(|e| format!("清理安装目录 {} 失败: {e}", opt_dir.display()))?;
    }

    // 5. Optional --purge: securely wipe session & remove launcher config/cache/prefix/sdo
    //    (NEVER delete configured game_dir or ~/.sharlayan/game_bin!)
    if purge {
        if let Some(session_path) = SavedAuthSession::default_cn_path() {
            if session_path.exists() {
                let _ = SavedAuthSession::clear_private(&session_path);
            }
        }

        let protected_game_paths: Vec<PathBuf> = [Some(default_game_bin), cfg.game_root_path.clone()]
            .into_iter()
            .flatten()
            .map(|p| fs::canonicalize(&p).unwrap_or(p))
            .collect();

        let is_protected_dir = |candidate: &Path| -> bool {
            let canon = fs::canonicalize(candidate).unwrap_or_else(|_| candidate.to_path_buf());
            protected_game_paths
                .iter()
                .any(|g| g == &canon || g.starts_with(&canon))
        };

        for dir in [&config_dir, &data_dir, &cache_dir, &prefix_dir, &sdo_dir] {
            if !dir.exists() {
                continue;
            }
            if is_protected_dir(dir) {
                eprintln!(
                    "跳过 {}: 该目录包含已配置的游戏本体路径",
                    dir.display()
                );
                continue;
            }
            let _ = fs::remove_dir_all(dir);
        }

        // Only remove ~/.sharlayan itself if it is completely empty (preserves game_bin/).
        if sharlayan_home.is_dir() {
            let _ = fs::remove_dir(&sharlayan_home);
        }
    }

    println!("✓ Sharlayan 已卸载完成。");
    Ok(())
}

fn cmd_self_update(args: &[String]) -> Result<(), String> {
    let mut check_only = false;
    let mut allow_unsigned = false;
    for arg in args {
        match arg.as_str() {
            "--check-only" => check_only = true,
            "--allow-unsigned-self-update" => allow_unsigned = true,
            other => {
                return Err(format!(
                    "未知 self-update 选项 `{other}` (可选: --check-only, --allow-unsigned-self-update)"
                ));
            }
        }
    }

    println!(
        "正在检查 Sharlayan 最新版本 (当前 v{}，通道 {})...",
        env!("CARGO_PKG_VERSION"),
        self_update::UPDATE_CHANNEL
    );
    if !self_update::has_embedded_release_signing_pubkey() {
        eprintln!(
            "提示: 当前构建未内嵌官方 Ed25519 发布签名公钥 (SHARLAYAN_RELEASE_ED25519_PUBKEY)，默认已禁用自动覆盖更新。"
        );
    }
    match self_update::check_for_launcher_update()? {
        self_update::UpdateCheckOutcome::UpToDate {
            current_version,
            channel,
            source,
        } => {
            println!(
                "✓ 当前已是最新版本 (v{current_version}，通道: {channel}，来源: {})",
                source.display_name()
            );
            Ok(())
        }
        self_update::UpdateCheckOutcome::UpdateAvailable(cand) => {
            println!(
                "发现新版本: {} (通道: {}，来源: {}，发布页: {})",
                cand.tag_name,
                cand.channel,
                cand.source.display_name(),
                cand.notes_url
            );
            if let Some(ref reason) = cand.forced_reason {
                eprintln!("注意: {reason}");
            }
            if !cand.notes.is_empty() {
                println!("更新说明:\n{}", cand.notes);
            }
            if !cand.manifest_signature_verified {
                eprintln!(
                    "警告: 当前构建未校验 {} 的 Ed25519 清单签名！",
                    cand.tag_name
                );
            }
            if check_only {
                return Ok(());
            }
            if !cand.install_mode.can_self_update_in_place() {
                return Err(format!(
                    "当前安装方式不支持原地覆盖，请前往 {} 下载更新",
                    cand.notes_url
                ));
            }
            println!("正在下载并校验 {} ...", cand.asset_name);
            let on_prog = |dl: u64, tot: u64, _bps: f64| {
                if tot > 0 {
                    print!(
                        "\r  已下载 {:.1}% ({} / {} bytes)   ",
                        (dl as f64 / tot as f64) * 100.0,
                        dl,
                        tot
                    );
                    let _ = io::stdout().flush();
                }
            };
            let exec_path = if allow_unsigned {
                self_update::download_and_apply_self_update_allowing_unsigned(&cand, on_prog)?
            } else {
                self_update::download_and_apply_self_update(&cand, on_prog)?
            };
            println!("\n✓ 已完成原子更新: {}", exec_path.display());
            Ok(())
        }
    }
}

fn cmd_inspect(ff14_dir: &Path) -> Result<(), String> {
    let threads = thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4);
    let policy = IoSchedulePolicy::for_path(ff14_dir, threads);
    println!("Target Directory : {}", ff14_dir.display());
    println!("Storage Class    : {:?}", policy.storage_kind);
    println!(
        "I/O Policy       : concurrency={}, stream_buf={} MiB, staging={}",
        policy.file_concurrency,
        policy.stream_buffer_bytes / (1024 * 1024),
        policy.staging_dir.display()
    );
    println!(
        "LAN Companion v2 : on-demand only (timeout={}s, Mutual X25519 + 4-digit SAS + ChaCha20-Poly1305)",
        DEFAULT_PAIRING_TIMEOUT.as_secs()
    );

    let root = resolve_client_root(ff14_dir);
    let game_dir = root.join("game");

    let provider = CnSdoProvider;
    match provider.read_local_version(&game_dir) {
        Ok(ver) => {
            println!(
                "CN Game Version  : v={} (view={}, ffxivgame.ver={})",
                ver.internal_version,
                ver.display_version,
                ver.engine_version.as_deref().unwrap_or("N/A")
            );
        }
        Err(err) => {
            println!("CN Game Version  : not detected ({err})");
        }
    }

    match discover_default_proton() {
        Some(proton) => {
            println!(
                "Proton Runtime   : {} via {}",
                proton.proton_name,
                proton.runtime_entry.display()
            );
        }
        None => {
            println!("Proton Runtime   : not found in default Steam paths");
        }
    }

    if let Some(sess_path) = SavedAuthSession::default_cn_path() {
        if let Some(sess) = SavedAuthSession::load_private(&sess_path) {
            println!(
                "Saved CN Session : present (account={}, file={})",
                sess.account_masked,
                sess_path.display()
            );
        } else {
            println!("Saved CN Session : none");
        }
    }
    Ok(())
}

fn cmd_servers() -> Result<(), String> {
    let provider = CnSdoProvider;
    let routes = provider.fetch_data_centers()?;
    println!("国服《最终幻想 XIV》实时大区列表 (共 {} 个):", routes.len());
    for r in &routes {
        let lobby = r
            .launch_params
            .get("Dev.LobbyHost01")
            .map(String::as_str)
            .unwrap_or("N/A");
        println!(
            "  [AreaID={:<2}] {} — 状态: {} ({}) | Lobby: {}",
            r.effective_area_id(),
            r.name,
            r.status_label,
            if r.is_open { "开放" } else { "维护中" },
            lobby
        );
    }
    Ok(())
}

fn resolve_client_root_from_flags(
    compat_data: Option<PathBuf>,
    game_dir: Option<PathBuf>,
) -> Result<PathBuf, String> {
    let cfg_path = LauncherConfig::default_path();
    let mut cfg = cfg_path
        .as_deref()
        .map(LauncherConfig::load_from)
        .unwrap_or_default();

    let env_cd = env::var_os("STEAM_COMPAT_DATA_PATH").map(PathBuf::from);
    let resolved = discover_cn_client_root(
        game_dir.as_deref(),
        compat_data.as_deref(),
        cfg.game_root_path.as_deref(),
        cfg.compat_data_path.as_deref(),
        env_cd.as_deref(),
    )
    .ok_or_else(|| {
        "未指定客户端目录，请传入 `--game-dir <path>` 或 `--compat-data <path>`".to_string()
    })?;

    if let Some(ref cd) = compat_data {
        cfg.compat_data_path = Some(cd.clone());
    }
    if game_dir.is_some() || compat_data.is_some() || is_valid_cn_client_root(&resolved) {
        cfg.game_root_path = Some(resolved.clone());
        if let Some(ref p) = cfg_path {
            let _ = cfg.save_to(p);
        }
    }
    Ok(resolved)
}

fn parse_cli_merge_preference(raw: &str) -> Result<AssetMergePreference, String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "better" | "注重质量" => Ok(AssetMergePreference::Better),
        "faster" | "注重速度" | "注重效率" => Ok(AssetMergePreference::Faster),
        other => Err(format!(
            "无效的 --merge-pref 整理方案 `{other}`（可选: better/注重质量 或 faster/注重速度/注重效率）"
        )),
    }
}

fn cmd_update(args: &[String]) -> Result<(), String> {
    let mut compat_data = None;
    let mut game_dir = None;
    let mut check_only = false;
    let mut explicit_merge_pref = None;

    let mut i = 0usize;
    while i < args.len() {
        match args[i].as_str() {
            "--compat-data" => {
                i += 1;
                compat_data = Some(PathBuf::from(
                    args.get(i).ok_or("--compat-data 缺少路径参数")?,
                ));
            }
            "--game-dir" | "--game-root" => {
                i += 1;
                game_dir = Some(PathBuf::from(args.get(i).ok_or("--game-dir 缺少路径参数")?));
            }
            "--merge-pref" => {
                i += 1;
                let raw = args
                    .get(i)
                    .ok_or("--merge-pref 缺少档位参数 (better|faster)")?;
                explicit_merge_pref = Some(parse_cli_merge_preference(raw)?);
            }
            "--check-only" => check_only = true,
            other => return Err(format!("未知 update 选项 `{other}`")),
        }
        i += 1;
    }

    let cfg = LauncherConfig::default_path()
        .map(|p| LauncherConfig::load_from(&p))
        .unwrap_or_default();
    let merge_pref = explicit_merge_pref.unwrap_or_else(|| cfg.effective_asset_merge_preference());
    let client_root = resolve_client_root_from_flags(compat_data, game_dir)?;
    let threads = thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4);
    let policy = IoSchedulePolicy::for_path_with_preference(&client_root, threads, merge_pref);
    let agent = build_patch_http_agent();

    println!(
        "客户端目录: {} (存储介质: {:?}, 整理方案: {}, 并发度: {}, 暂存区: {})",
        client_root.display(),
        policy.storage_kind,
        policy
            .merge_preference
            .display_label_for_storage(policy.storage_kind),
        policy.file_concurrency,
        policy.staging_dir.display()
    );

    let plan = check_cn_update_plan(&agent, &client_root)?;
    println!(
        "版本对比  : 本地 {} ({}) -> 远程目标 {}",
        plan.local_v3_version, plan.local_display_version, plan.target_v3_version
    );

    if plan.is_up_to_date() {
        println!("✓ 当前客户端已是最新版本，无需更新。");
        return Ok(());
    }

    println!("最短补丁链 (共 {} 步):", plan.steps.len());
    for (idx, step) in plan.steps.iter().enumerate() {
        println!(
            "  [{}] {} : {} -> {} ({})",
            idx + 1,
            step.name,
            step.from,
            step.to,
            step.version_view
        );
    }

    if check_only {
        println!("(--check-only 模式：未下载或修改任何文件)");
        return Ok(());
    }

    let idx_path = default_verify_index_path(&client_root);
    let mut verify_index = VerifyIndex::load_from(&idx_path);
    let t0 = Instant::now();
    let summaries = execute_cn_update_plan(
        &agent,
        &client_root,
        &plan,
        &policy,
        &mut verify_index,
        |msg| {
            println!("{msg}");
            let _ = io::stdout().flush();
        },
    )?;
    let _ = verify_index.save_to(&idx_path);

    println!(
        "✓ 增量更新全部完成！共应用 {} 个版本包，总耗时 {:.1}s",
        summaries.len(),
        t0.elapsed().as_secs_f64()
    );
    for s in &summaries {
        println!(
            "  • {} -> {} ({}) : 差分合并={} 项 (原地快速={}, 回退原子={}), 整包替换={} 项, 清理旧文件={} 项, 非顺序回退寻道={} 次",
            s.from_ver,
            s.to_ver,
            s.version_view,
            s.delta_applied,
            s.inplace_applied,
            s.inplace_cow_fallbacks,
            s.new_written,
            s.deleted,
            s.fallback_seeks_total
        );
    }
    Ok(())
}

fn cmd_verify(args: &[String]) -> Result<(), String> {
    let mut compat_data = None;
    let mut game_dir = None;
    let mut recent_only = false;
    let mut deep = false;
    let mut repair = false;

    let mut i = 0usize;
    while i < args.len() {
        match args[i].as_str() {
            "--compat-data" => {
                i += 1;
                compat_data = Some(PathBuf::from(
                    args.get(i).ok_or("--compat-data 缺少路径参数")?,
                ));
            }
            "--game-dir" | "--game-root" => {
                i += 1;
                game_dir = Some(PathBuf::from(args.get(i).ok_or("--game-dir 缺少路径参数")?));
            }
            "--recent" => recent_only = true,
            "--deep" => deep = true,
            "--repair" => repair = true,
            other => return Err(format!("未知 verify 选项 `{other}`")),
        }
        i += 1;
    }
    if recent_only && deep {
        return Err("--recent 与 --deep 不能同时指定".to_string());
    }

    let client_root = resolve_client_root_from_flags(compat_data, game_dir)?;
    let threads = thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4);
    let policy = IoSchedulePolicy::for_path(&client_root, threads);
    let mode = if deep {
        VerifyMode::Deep
    } else {
        VerifyMode::Fast
    };
    let idx_path = default_verify_index_path(&client_root);
    let mut verify_index = VerifyIndex::load_from(&idx_path);
    verify_index.prune_recent_unverified(current_unix_timestamp_secs());
    let agent = build_patch_http_agent();

    println!(
        "正在执行客户端{}校验 (目录: {}, 存储介质: {:?}, 并发度: {})...",
        if recent_only {
            "近期更新定向回溯 MD5 "
        } else if deep {
            "深度全量 MD5 "
        } else {
            "快速元数据索引"
        },
        client_root.display(),
        policy.storage_kind,
        policy.file_concurrency
    );

    let t0 = Instant::now();
    let (remote, report) = if recent_only {
        verify_cn_recent_unverified(&agent, &client_root, &policy, &mut verify_index)?
    } else {
        verify_cn_client(&agent, &client_root, mode, &policy, &mut verify_index)?
    };
    let elapsed = t0.elapsed();
    let _ = verify_index.save_to(&idx_path);

    println!(
        "校验结果 (基准版本 {}): 共 {} 个文件 | 索引秒过={} | 实际流式读取={} ({:.1} MiB) | 耗时 {:.2}s",
        remote.v3_version,
        report.total_files,
        report.matched_via_stat_cache,
        report.hashed_files,
        report.bytes_hashed as f64 / (1024.0 * 1024.0),
        elapsed.as_secs_f64()
    );

    if report.is_clean() {
        if recent_only && report.total_files == 0 {
            let faster_label =
                AssetMergePreference::Faster.display_label_for_storage(policy.storage_kind);
            println!(
                "✓ 当前无待回溯的近期「{faster_label}」合并记录（如需全盘检查可附加 `--deep`）。"
            );
        } else {
            println!("✓ 所有受检客户端文件完整性校验通过！");
        }
        return Ok(());
    }

    println!("! 发现 {} 个异常或版本待同步文件:", report.issues.len());
    for issue in report.issues.iter().take(25) {
        let detail = match &issue.kind {
            FileIssueKind::Missing => "缺失文件".to_string(),
            FileIssueKind::SizeMismatch { expected, actual } => {
                format!("大小不符 (期望 {expected}, 实际 {actual})")
            }
            FileIssueKind::Md5Mismatch { expected, actual } => {
                format!("MD5 不符 (期望 {expected}, 实际 {actual})")
            }
            FileIssueKind::IoError(e) => format!("读取错误 ({e})"),
        };
        println!("  - {} : {}", issue.rel_path, detail);
    }
    if report.issues.len() > 25 {
        println!("  ... 其余 {} 个条目已省略", report.issues.len() - 25);
    }

    if repair {
        let fixed = repair_cn_damaged_files(
            &agent,
            &client_root,
            &remote,
            &report,
            &policy,
            &mut verify_index,
            |msg| println!("{msg}"),
        )?;
        let _ = verify_index.save_to(&idx_path);
        println!("✓ 已通过 CDN 单文件通道完成 {fixed} 个文件的精确修复！");
        Ok(())
    } else {
        Err(format!(
            "共有 {} 个文件未通过校验 (若客户端尚未升级至最新补丁可先运行 `sharlayan update`，或附加 `--repair` 修复受损文件)",
            report.issues.len()
        ))
    }
}

#[derive(Default)]
struct LaunchFlags {
    compat_data: Option<PathBuf>,
    game_dir: Option<PathBuf>,
    steam_root: Option<PathBuf>,
    area: Option<String>,
    auth_mode: String,
    lan_ip: Option<String>,
    no_wait: bool,
}

fn parse_launch_flags(args: &[String]) -> Result<LaunchFlags, String> {
    let mut flags = LaunchFlags {
        auth_mode: "auto".to_string(),
        ..Default::default()
    };
    let mut i = 0usize;
    while i < args.len() {
        match args[i].as_str() {
            "--compat-data" => {
                i += 1;
                flags.compat_data = Some(PathBuf::from(
                    args.get(i).ok_or("--compat-data 缺少路径参数")?,
                ));
            }
            "--game-dir" | "--game-root" => {
                i += 1;
                flags.game_dir = Some(PathBuf::from(args.get(i).ok_or("--game-dir 缺少路径参数")?));
            }
            "--steam-root" => {
                i += 1;
                flags.steam_root = Some(PathBuf::from(
                    args.get(i).ok_or("--steam-root 缺少路径参数")?,
                ));
            }
            "--area" => {
                i += 1;
                flags.area = Some(args.get(i).ok_or("--area 缺少大区名称或 ID")?.clone());
            }
            "--auth" => {
                i += 1;
                flags.auth_mode = args.get(i).ok_or("--auth 缺少模式参数")?.clone();
            }
            "--lan-ip" => {
                i += 1;
                flags.lan_ip = Some(args.get(i).ok_or("--lan-ip 缺少 IPv4 参数")?.clone());
            }
            "--no-wait" => {
                flags.no_wait = true;
            }
            other => return Err(format!("未知选项 `{other}`")),
        }
        i += 1;
    }
    Ok(flags)
}

fn resolve_paths_and_persist_guards(
    flags: &LaunchFlags,
    cfg: &mut LauncherConfig,
    env_cd: Option<PathBuf>,
) -> (PathBuf, PathBuf) {
    let validated_env_cd = env_cd.filter(|cd| compat_data_has_valid_cn_client(cd).is_some());
    let compat_data = flags
        .compat_data
        .clone()
        .or_else(|| cfg.compat_data_path.clone())
        .or_else(|| validated_env_cd.clone())
        .unwrap_or_else(default_sharlayan_prefix_dir);

    let game_dir = discover_cn_client_root(
        flags.game_dir.as_deref(),
        flags.compat_data.as_deref(),
        cfg.game_root_path.as_deref(),
        cfg.compat_data_path.as_deref(),
        validated_env_cd.as_deref(),
    )
    .unwrap_or_else(default_sharlayan_game_bin_dir);

    // DEVELOPMENT §5.6 Redline: NEVER overwrite `config.json` with an unvalidated
    // `STEAM_COMPAT_DATA_PATH` injected by a blank Steam custom shortcut, and never clobber
    // `game_root_path` with an unvalidated fallback directory.
    if let Some(ref explicit_cd) = flags.compat_data {
        cfg.compat_data_path = Some(explicit_cd.clone());
    } else if cfg.compat_data_path.is_none() {
        if let Some(ref valid_cd) = validated_env_cd {
            cfg.compat_data_path = Some(valid_cd.clone());
        }
    }

    if flags.game_dir.is_some() || flags.compat_data.is_some() || is_valid_cn_client_root(&game_dir)
    {
        cfg.game_root_path = Some(game_dir.clone());
    }
    if flags.steam_root.is_some() {
        cfg.steam_root_path = flags.steam_root.clone();
    }
    (compat_data, game_dir)
}

fn resolve_environment(
    flags: &LaunchFlags,
    cfg: &mut LauncherConfig,
) -> Result<(ProtonInstallation, PathBuf, PathBuf), String> {
    let env_cd = env::var_os("STEAM_COMPAT_DATA_PATH").map(PathBuf::from);
    let mut staged_cfg = cfg.clone();
    let (compat_data, game_dir) = resolve_paths_and_persist_guards(flags, &mut staged_cfg, env_cd);

    let proton = if let Some(ref sr) = flags
        .steam_root
        .clone()
        .or_else(|| staged_cfg.steam_root_path.clone())
    {
        discover_proton(sr).ok_or_else(|| {
            format!(
                "在 {} 下未找到可用的 Proton 与 SteamLinuxRuntime",
                sr.display()
            )
        })?
    } else {
        discover_proton_with_preference(staged_cfg.preferred_proton_name.as_deref())
            .ok_or_else(|| "未能在默认 Steam 路径探测到 Proton 与 SteamLinuxRuntime".to_string())?
    };

    *cfg = staged_cfg;
    Ok((proton, compat_data, game_dir))
}

fn cmd_prepare_compat(args: &[String]) -> Result<(), String> {
    let flags = parse_launch_flags(args)?;
    let cfg_path = LauncherConfig::default_path();
    let mut cfg = cfg_path
        .as_deref()
        .map(LauncherConfig::load_from)
        .unwrap_or_default();

    let (proton, compat_data, game_dir) = resolve_environment(&flags, &mut cfg)?;
    if let Some(ref p) = cfg_path {
        let _ = cfg.save_to(p);
    }

    println!(
        "正在准备兼容层组件 (检查 SDO 组件 + 软链接组装 + 只读提取 TYPELIB + 编译 SdoComBridge)..."
    );
    let prefix_ff14_root = ensure_sdo_runtime_and_symlinks(&compat_data, &game_dir)?;
    let prepared = prepare_prefix_compat(&proton, &compat_data, &prefix_ff14_root)?;
    println!("✓ 独立兼容类型库 : {}", prepared.tlb_path.display());
    println!("✓ 进程外 COM 桥接: {}", prepared.bridge_exe_path.display());
    Ok(())
}

fn cmd_logout() -> Result<(), String> {
    if let Some(path) = SavedAuthSession::default_cn_path() {
        SavedAuthSession::clear_private(&path)?;
        println!("已清除保存的登录会话: {}", path.display());
    }
    Ok(())
}

fn select_data_center(
    routes: &[DataCenterRoute],
    flag_area: Option<&str>,
    saved_area: Option<&str>,
) -> Result<DataCenterRoute, String> {
    if let Some(query) = flag_area {
        let q = query.trim();
        if let Some(found) = routes
            .iter()
            .find(|r| r.effective_area_id() == q || r.id == q || r.name == q)
        {
            return Ok(found.clone());
        }
        return Err(format!("未找到匹配 `{q}` 的大区"));
    }

    if let Some(saved) = saved_area {
        if let Some(found) = routes
            .iter()
            .find(|r| r.effective_area_id() == saved || r.id == saved || r.name == saved)
        {
            println!(
                "已选择上次使用的大区: {} (AreaID={}, 状态={}) [可用 --area 切换]",
                found.name,
                found.effective_area_id(),
                found.status_label
            );
            return Ok(found.clone());
        }
    }

    println!("请选择国服大区:");
    for (idx, r) in routes.iter().enumerate() {
        println!(
            "  [{}] {} (AreaID={}, 状态={})",
            idx + 1,
            r.name,
            r.effective_area_id(),
            r.status_label
        );
    }
    print!("输入序号 [默认 1]: ");
    let _ = io::stdout().flush();
    let mut line = String::new();
    io::stdin()
        .read_line(&mut line)
        .map_err(|e| format!("读取输入失败: {e}"))?;
    let trimmed = line.trim();
    let idx = if trimmed.is_empty() {
        1usize
    } else {
        trimmed.parse::<usize>().map_err(|_| "无效的大区序号")?
    };
    routes
        .get(idx.saturating_sub(1))
        .cloned()
        .ok_or_else(|| "大区序号超出范围".to_string())
}

fn cmd_launch(args: &[String]) -> Result<(), String> {
    let flags = parse_launch_flags(args)?;
    let cfg_path = LauncherConfig::default_path();
    let mut cfg = cfg_path
        .as_deref()
        .map(LauncherConfig::load_from)
        .unwrap_or_default();

    let (proton, compat_data, game_dir) = resolve_environment(&flags, &mut cfg)?;
    let provider = CnSdoProvider;

    if let Ok(ver) = provider.read_local_version(&game_dir.join("game")) {
        println!(
            "Sharlayan 萨雷安 | 客户端版本: {} ({}) | 运行时: {}",
            ver.display_version, ver.internal_version, proton.proton_name
        );
    }

    let routes = provider.fetch_data_centers()?;
    let route = select_data_center(
        &routes,
        flags.area.as_deref(),
        cfg.selected_area_id.as_deref(),
    )?;
    if !route.is_open {
        return Err(format!(
            "大区 `{}` 当前处于维护状态 ({})",
            route.name, route.status_label
        ));
    }

    cfg.selected_area_id = Some(route.effective_area_id().to_string());
    if let Some(ref p) = cfg_path {
        let _ = cfg.save_to(p);
    }

    let prefix_ff14_root = ensure_sdo_runtime_and_symlinks(&compat_data, &game_dir)?;
    prepare_prefix_compat(&proton, &compat_data, &prefix_ff14_root)?;

    let cas = SdoCasClient::new();
    let sess_path = SavedAuthSession::default_cn_path();
    let area_id = route.effective_area_id();

    let (ticket, new_session) = authenticate_user(
        &cas,
        &flags.auth_mode,
        flags.lan_ip.as_deref(),
        area_id,
        sess_path.as_deref(),
    )?;

    if let Some(ref sp) = sess_path {
        if let Err(e) = new_session.save_private(sp) {
            eprintln!("提示: 保存会话态失败 ({e})，不影响本次启动");
        }
    }

    println!(
        "✓ 认证成功 (账号: {}, 目标大区: {} [AreaID={}])",
        ticket.account_masked(),
        route.name,
        area_id
    );
    println!("正在启动瞬态 SdoComBridge 并拉起 ffxiv_dx11.exe ...");

    let outcome = launch_cn_game(
        &proton,
        &compat_data,
        &prefix_ff14_root,
        &route,
        &ticket,
        !flags.no_wait,
    )?;

    if outcome.handoff_confirmed {
        println!(
            "✓ COM 凭据交接已完成 (桥接状态: {})",
            outcome.bridge_final_status
        );
    } else {
        eprintln!(
            "警告: 60s COM 凭据交接观察窗口已结束，尚未收到 SDOLGetModule 确认 (当前桥接状态: {})；桥接进程将继续在后台等待至超时。",
            outcome.bridge_final_status
        );
    }
    if let Some(code) = outcome.game_exit_code {
        println!("游戏进程已退出 (退出码: {code})");
    }
    Ok(())
}

fn authenticate_user(
    cas: &SdoCasClient,
    auth_mode: &str,
    lan_ip_override: Option<&str>,
    area_id: &str,
    sess_path: Option<&Path>,
) -> Result<(SensitiveTicket, SavedAuthSession), String> {
    if auth_mode == "auto" {
        if let Some(sp) = sess_path {
            if let Some(saved) = SavedAuthSession::load_private(sp) {
                println!(
                    "检测到已保存会话 ({})，正在为 AreaID={} 换取单次游戏票据...",
                    saved.account_masked, area_id
                );
                match cas.resume_saved_session(&saved, area_id) {
                    Ok(pair) => return Ok(pair),
                    Err(e) => {
                        println!("已保存会话需重新认证: {e}");
                    }
                }
            }
        }
    }

    let chosen = match auth_mode {
        "qr" => "1".to_string(),
        "lan" => "2".to_string(),
        "otp" => "3".to_string(),
        "auto" => {
            println!();
            println!("请选择掌机无键盘登录方式:");
            println!("  [1] 官方叨鱼 App 扫码登录 (推荐)");
            println!("  [2] 局域网手机网页双向加密扫码 (YouTube TV 式 5 步流: 一键推送 -> 自动回落密码/6位动态码)");
            println!("  [3] 本地极简输入叨鱼 6 位动态密码");
            print!("输入序号 [默认 1]: ");
            let _ = io::stdout().flush();
            let mut buf = String::new();
            io::stdin()
                .read_line(&mut buf)
                .map_err(|e| format!("读取输入失败: {e}"))?;
            let t = buf.trim();
            if t.is_empty() {
                "1".to_string()
            } else {
                t.to_string()
            }
        }
        other => {
            return Err(format!(
                "不支持的 --auth 模式 `{other}` (可选: auto, qr, lan, otp)"
            ))
        }
    };

    match chosen.as_str() {
        "1" => run_qr_flow(cas, area_id),
        "2" => run_lan_companion_flow(lan_ip_override, area_id),
        "3" => run_local_otp_flow(cas, area_id),
        _ => Err("无效的登录方式序号".to_string()),
    }
}

fn run_qr_flow(
    cas: &SdoCasClient,
    area_id: &str,
) -> Result<(SensitiveTicket, SavedAuthSession), String> {
    let challenge = cas.request_qr_login(area_id)?;
    println!();
    println!("=== 请打开手机【叨鱼 App】扫描下方二维码登录 ===");
    print!("{}", challenge.bitmap.render_unicode_halfblock());
    println!("等待手机扫码并点击确认 (最长 150 秒)...");

    let deadline = Instant::now() + Duration::from_secs(150);
    let mut announced_scanned = false;
    while Instant::now() < deadline {
        thread::sleep(Duration::from_secs(2));
        match cas.poll_qr_login(&challenge, area_id)? {
            LoginPollOutcome::WaitingScan => {}
            LoginPollOutcome::ScannedPendingConfirm => {
                if !announced_scanned {
                    println!("✓ 已扫码！请在手机叨鱼 App 上点击【确认登录】...");
                    announced_scanned = true;
                }
            }
            LoginPollOutcome::Expired(msg) => {
                return Err(format!("二维码已过期或取消: {msg}"));
            }
            LoginPollOutcome::Authenticated { ticket, session } => {
                return Ok((ticket, session));
            }
        }
    }
    Err("扫码等待超时 (150 秒)".to_string())
}

fn run_lan_companion_flow(
    lan_ip_override: Option<&str>,
    area_id: &str,
) -> Result<(SensitiveTicket, SavedAuthSession), String> {
    let lan_ip = match lan_ip_override {
        Some(s) => s.trim().to_string(),
        None => detect_lan_ipv4()
            .map(|ip| ip.to_string())
            .ok_or_else(|| "无法自动探测局域网 IPv4，请使用 --lan-ip 指定".to_string())?,
    };
    let bind_ip: IpAddr = lan_ip
        .parse()
        .map_err(|_| format!("无效的局域网 IP 地址 `{lan_ip}`"))?;

    let backend = CnLanAuthBackend::new(area_id.to_string());
    let session = EphemeralLanAuthV2Session::start(
        bind_ip,
        &lan_ip,
        DEFAULT_PAIRING_TIMEOUT,
        backend,
        None,
        |ev| match ev {
            LanUiEvent::HandshakeReady { sas_code } => {
                println!();
                println!("  ╔══════════════════════════════════════════════╗");
                println!("  ║  手机已建立双向 ECDH 握手，请核对 4 位确认码 ║");
                println!("  ║                【  {sas_code}  】                  ║");
                println!("  ╚══════════════════════════════════════════════╝");
            }
            LanUiEvent::SasConfirmed => {
                println!("✓ 手机端已确认安全码一致，等待输入盛趣账号...");
            }
            LanUiEvent::PushTriggered {
                account_masked,
                serial_num,
            } => {
                if serial_num.is_empty() {
                    println!("✓ 已向账号 {account_masked} 发起叨鱼一键登录推送...");
                } else {
                    println!(
                        "✓ 已向账号 {account_masked} 发起叨鱼一键登录推送 (确认码: {serial_num})..."
                    );
                }
            }
            LanUiEvent::FallbackToPassword {
                account_masked,
                reason,
            } => {
                println!("↻ 账号 {account_masked} 已切换至密码/动态密码输入 ({reason})");
            }
            LanUiEvent::NeedSecondaryOtp { account_masked } => {
                println!("! 账号 {account_masked} 触发额外安全验证风控，已引导手机端改用 6 位叨鱼动态密码...");
            }
            LanUiEvent::Authenticated { account_masked } => {
                println!("✓ 手机端已完成账号 {account_masked} 登录，临时端口已立即销毁！");
            }
        },
    )?;

    let ticket_meta = session.ticket().clone();
    println!();
    println!("=== 局域网手机网页辅助登录 v2 (双向公钥协商 + 180s 超时自动销毁) ===");
    println!("  手机扫码地址: {}", ticket_meta.pairing_url);
    if let Ok(qr) = ticket_meta.render_terminal_qr() {
        print!("{qr}");
    }
    println!("请使用同一 Wi-Fi 下的手机相机扫描上方二维码，连接后屏幕将显示 4 位双向确认码...");

    match session.wait()? {
        LanV2SessionResult::Cancelled => Err("已取消局域网辅助登录，临时端口已销毁".to_string()),
        LanV2SessionResult::TimedOut => {
            Err("局域网辅助登录已达 180 秒超时，临时端口已销毁".to_string())
        }
        LanV2SessionResult::Authenticated(pair) => Ok(pair),
    }
}

fn run_local_otp_flow(
    cas: &SdoCasClient,
    area_id: &str,
) -> Result<(SensitiveTicket, SavedAuthSession), String> {
    print!("请输入盛趣通行证/手机号/邮箱: ");
    let _ = io::stdout().flush();
    let mut account = String::new();
    io::stdin()
        .read_line(&mut account)
        .map_err(|e| format!("读取账号失败: {e}"))?;

    print!("请输入叨鱼 App 首页 6 位动态密码 (支持大小写字母/数字): ");
    let _ = io::stdout().flush();
    let mut otp = String::new();
    io::stdin()
        .read_line(&mut otp)
        .map_err(|e| format!("读取动态码失败: {e}"))?;

    let acc_opt = (!account.trim().is_empty()).then_some(account.trim());
    let res = cas.login_with_daoyu_dynamic_code(acc_opt, otp.trim(), area_id);
    account.zeroize();
    otp.zeroize();
    res
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn internal_gui_handoff_path_is_confined_to_the_private_runtime_dir() {
        let base =
            env::temp_dir().join(format!("sharlayan-handoff-guard-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();
        let base = base.canonicalize().unwrap();

        let good = base.join("sharlayan-handoff-123-1-0123456789abcdef0123456789abcdef.json");
        assert!(validate_internal_handoff_path_within(&base, &good).is_ok());

        let outside = env::temp_dir().join("sharlayan-handoff-outside.json");
        let err = validate_internal_handoff_path_within(&base, &outside).unwrap_err();
        assert!(
            err.contains("仅允许写入安全运行时目录"),
            "unexpected error: {err}"
        );

        let wrong_name = base.join("arbitrary.json");
        let err = validate_internal_handoff_path_within(&base, &wrong_name).unwrap_err();
        assert!(err.contains("sharlayan-handoff-"), "unexpected error: {err}");

        let link = base.join("sharlayan-handoff-123-2-0123456789abcdef0123456789abcdef.json");
        std::os::unix::fs::symlink("/etc/passwd", &link).unwrap();
        let err = validate_internal_handoff_path_within(&base, &link).unwrap_err();
        assert!(err.contains("符号链接"), "unexpected error: {err}");

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn cli_path_guard_never_persists_unvalidated_steam_compat_data_path() {
        let base = env::temp_dir().join(format!(
            "sharlayan-cli-d4-guard-test-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&base);
        let empty_steam_compat = base.join("empty_shortcut_compatdata");
        let valid_steam_compat = base.join("valid_compatdata");
        let valid_client = valid_steam_compat.join("pfx/drive_c/FF14");
        fs::create_dir_all(&empty_steam_compat).unwrap();
        fs::create_dir_all(valid_client.join("game")).unwrap();
        fs::write(valid_client.join("game/ffxiv_dx11.exe"), b"MZ_STUB").unwrap();
        fs::write(
            valid_client.join("game/ffxivgame.ver"),
            b"2026.12.01.0000.0000",
        )
        .unwrap();

        // 1. Blank `STEAM_COMPAT_DATA_PATH` injected by Steam shortcut MUST NOT pollute `cfg.compat_data_path`!
        let mut cfg = LauncherConfig::default();
        let flags = LaunchFlags::default();
        let (resolved_cd, _resolved_gd) =
            resolve_paths_and_persist_guards(&flags, &mut cfg, Some(empty_steam_compat.clone()));
        assert_ne!(
            resolved_cd, empty_steam_compat,
            "blank Steam shortcut compatdata must not hijack runtime prefix"
        );
        assert!(
            cfg.compat_data_path.is_none(),
            "blank STEAM_COMPAT_DATA_PATH must NEVER be persisted to LauncherConfig"
        );

        // 2. Even if `cfg.game_root_path` points to an existing valid external client, a blank
        //    `STEAM_COMPAT_DATA_PATH` must still NOT overwrite `cfg.compat_data_path`!
        let mut cfg_with_game = LauncherConfig {
            game_root_path: Some(valid_client.clone()),
            ..LauncherConfig::default()
        };
        let (resolved_cd2, resolved_gd2) =
            resolve_paths_and_persist_guards(&flags, &mut cfg_with_game, Some(empty_steam_compat));
        assert_eq!(resolved_cd2, default_sharlayan_prefix_dir());
        assert_eq!(resolved_gd2, valid_client);
        assert!(cfg_with_game.compat_data_path.is_none());

        // 3. A `STEAM_COMPAT_DATA_PATH` that genuinely houses a valid CN client IS adopted cleanly.
        let mut cfg_valid_env = LauncherConfig::default();
        let (resolved_cd3, resolved_gd3) = resolve_paths_and_persist_guards(
            &flags,
            &mut cfg_valid_env,
            Some(valid_steam_compat.clone()),
        );
        assert_eq!(resolved_cd3, valid_steam_compat);
        assert_eq!(resolved_gd3, valid_client);
        assert_eq!(cfg_valid_env.compat_data_path, Some(valid_steam_compat));
        assert_eq!(cfg_valid_env.game_root_path, Some(valid_client));

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn handoff_reader_enforces_0600_shreds_and_unlinks_immediately() {
        let dir = env::temp_dir().join(format!("sharlayan-handoff-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();

        // 1. World-readable (0644) handoff file must be rejected & deleted
        let insecure = dir.join("handoff-insecure.json");
        fs::write(
            &insecure,
            r#"{"area_id":"8","ticket":"SENTINEL_TICKET","snda_id":"SENTINEL_SNDA","account_masked":"13***00"}"#,
        )
        .unwrap();
        fs::set_permissions(&insecure, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(read_and_shred_handoff(&insecure).is_err());
        assert!(!insecure.exists());

        // 2. Proper 0600 handoff file is parsed, shredded, and unlinked immediately
        let secure = dir.join("handoff-secure.json");
        fs::write(
            &secure,
            r#"{"area_id":"8","ticket":"SENTINEL_TICKET","snda_id":"SENTINEL_SNDA","account_masked":"13***00"}"#,
        )
        .unwrap();
        fs::set_permissions(&secure, fs::Permissions::from_mode(0o600)).unwrap();
        let action = read_and_shred_handoff(&secure).unwrap();
        assert!(
            !secure.exists(),
            "handoff file must be unlinked immediately"
        );
        match action {
            Some(SupervisorNextAction::LaunchGame { area_id, ticket }) => {
                assert_eq!(area_id, "8");
                assert_eq!(ticket.ticket(), "SENTINEL_TICKET");
                assert_eq!(ticket.snda_id(), "SENTINEL_SNDA");
            }
            _ => panic!("expected LaunchGame"),
        }

        // 3. CLI arg validation rejects unknown flags
        assert!(run_cli(&["unknown-subcmd".to_string()]).is_err());
        assert!(cmd_self_update(&["--bogus-flag".to_string()]).is_err());

        let _ = fs::remove_dir_all(&dir);
    }
}
