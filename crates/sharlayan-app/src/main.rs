use std::env;
use std::io::{self, Write};
use std::net::{IpAddr, Ipv4Addr};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use sharlayan_cn::auth::{LoginPollOutcome, SdoCasClient};
use sharlayan_cn::com_bridge::{launch_cn_game, prepare_prefix_compat};
use sharlayan_cn::CnSdoProvider;
use sharlayan_core::config::{LauncherConfig, SavedAuthSession};
use sharlayan_core::proton::{discover_default_proton, discover_proton, ProtonInstallation};
use sharlayan_core::region::{DataCenterRoute, RegionProvider, SensitiveTicket};
use sharlayan_core::storage::IoSchedulePolicy;
use sharlayan_lan_auth::{
    detect_lan_ipv4, CompanionAuthMode, CompanionSubmission, EphemeralLanAuthSession,
    LanSessionResult, DEFAULT_PAIRING_TIMEOUT,
};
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
        Some("inspect") => {
            let dir = args
                .get(1)
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("."));
            cmd_inspect(&dir)
        }
        Some("servers") => cmd_servers(),
        Some("prepare-compat") => cmd_prepare_compat(&args[1..]),
        Some("launch") => cmd_launch(&args[1..]),
        Some("logout") => cmd_logout(),
        Some("--help") | Some("-h") | Some("help") | None => {
            print_help();
            Ok(())
        }
        Some(other) => Err(format!("未知子命令 `{other}`，请运行 `sharlayan --help` 查看帮助")),
    }
}

fn print_help() {
    println!(
        "Sharlayan (萨雷安) v{} — Bazzite & Linux 掌机原生《最终幻想 XIV》启动器",
        env!("CARGO_PKG_VERSION")
    );
    println!();
    println!("用法:");
    println!("  sharlayan inspect [<ff14-dir>]               探测块设备调度策略、本地客户端版本、Proton 与会话状态");
    println!("  sharlayan servers                            实时拉取国服四大区开放状态与启动参数 (server.json)");
    println!("  sharlayan prepare-compat [选项]              只读提取生成兼容 .tlb 并在 Prefix 内编译 SdoComBridge.exe");
    println!("  sharlayan launch [选项]                      完成国服认证、COM 凭据交接并直接拉起 ffxiv_dx11.exe");
    println!("  sharlayan logout                             清除本机 0600 加密权限保存的盛趣登录态");
    println!();
    println!("launch / prepare-compat 选项:");
    println!("  --compat-data <dir>   指定 STEAM_COMPAT_DATA_PATH (如 .../ff14-cn/compatdata)");
    println!("  --game-dir <dir>      指定客户端根目录 (默认 <compat-data>/pfx/drive_c/FF14)");
    println!("  --steam-root <dir>    指定 Steam 根目录 (默认自动探测 ~/.local/share/Steam)");
    println!("  --area <名称或ID>     选择大区 (豆豆柴/8, 莫古力/6, 猫小胖/7, 陆行鸟/1)");
    println!("  --auth <模式>         认证方式: auto (默认优先复用会话) | qr (叨鱼扫码) | lan (手机网页加密辅助) | otp (本地动态码)");
    println!("  --lan-ip <IPv4>       局域网辅助登录二维码使用的本机局域网 IP (默认自动探测)");
    println!("  --no-wait             确认 COM 凭据交接完成后立即返回，不阻塞等待游戏进程退出");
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
        "LAN Companion    : on-demand only (timeout={}s, X25519+ChaCha20-Poly1305 E2EE)",
        DEFAULT_PAIRING_TIMEOUT.as_secs()
    );

    let game_dir = if ff14_dir.join("LocalVersion3.xml").is_file()
        && ff14_dir.join("ffxiv_dx11.exe").is_file()
    {
        ff14_dir.to_path_buf()
    } else {
        ff14_dir.join("game")
    };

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
            "--game-dir" => {
                i += 1;
                flags.game_dir = Some(PathBuf::from(
                    args.get(i).ok_or("--game-dir 缺少路径参数")?,
                ));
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

fn resolve_environment(
    flags: &LaunchFlags,
    cfg: &mut LauncherConfig,
) -> Result<(ProtonInstallation, PathBuf, PathBuf), String> {
    let compat_data = flags
        .compat_data
        .clone()
        .or_else(|| env::var_os("STEAM_COMPAT_DATA_PATH").map(PathBuf::from))
        .or_else(|| cfg.compat_data_path.clone())
        .ok_or_else(|| {
            "未指定 Proton compatdata 目录，首次运行请传入 `--compat-data <path>`".to_string()
        })?;

    let game_dir = flags
        .game_dir
        .clone()
        .or_else(|| cfg.game_root_path.clone())
        .unwrap_or_else(|| compat_data.join("pfx/drive_c/FF14"));

    let proton = if let Some(ref sr) = flags.steam_root.clone().or_else(|| cfg.steam_root_path.clone()) {
        discover_proton(sr)
            .ok_or_else(|| format!("在 {} 下未找到可用的 Proton 与 SteamLinuxRuntime", sr.display()))?
    } else {
        discover_default_proton()
            .ok_or_else(|| "未能在默认 Steam 路径探测到 Proton 与 SteamLinuxRuntime".to_string())?
    };

    cfg.compat_data_path = Some(compat_data.clone());
    cfg.game_root_path = Some(game_dir.clone());
    if flags.steam_root.is_some() {
        cfg.steam_root_path = flags.steam_root.clone();
    }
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

    println!("正在准备兼容层组件 (纯只读提取官方 TYPELIB + 编译 SdoComBridge)...");
    let prepared = prepare_prefix_compat(&proton, &compat_data, &game_dir)?;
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
        return Err(format!("大区 `{}` 当前处于维护状态 ({})", route.name, route.status_label));
    }

    cfg.selected_area_id = Some(route.effective_area_id().to_string());
    if let Some(ref p) = cfg_path {
        let _ = cfg.save_to(p);
    }

    // Pre-warm .tlb & SdoComBridge.exe before authentication so QR ticket never expires waiting on csc.exe!
    prepare_prefix_compat(&proton, &compat_data, &game_dir)?;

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
        &game_dir,
        &route,
        &ticket,
        !flags.no_wait,
    )?;

    println!(
        "✓ COM 凭据交接已完成 (桥接状态: {})",
        outcome.bridge_final_status
    );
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
            println!("  [2] 局域网手机网页辅助输入 (手机密码管理器填充 / 8位动态码 / 叨鱼推送)");
            println!("  [3] 本地极简输入叨鱼 8 位动态码");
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
        other => return Err(format!("不支持的 --auth 模式 `{other}` (可选: auto, qr, lan, otp)")),
    };

    match chosen.as_str() {
        "1" => run_qr_flow(cas, area_id),
        "2" => run_lan_companion_flow(cas, lan_ip_override, area_id),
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
    cas: &SdoCasClient,
    lan_ip_override: Option<&str>,
    area_id: &str,
) -> Result<(SensitiveTicket, SavedAuthSession), String> {
    let lan_ip = match lan_ip_override {
        Some(s) => s.to_string(),
        None => detect_lan_ipv4()
            .map(|ip| ip.to_string())
            .ok_or_else(|| "无法自动探测局域网 IPv4，请使用 --lan-ip 指定".to_string())?,
    };

    let session = EphemeralLanAuthSession::start(
        IpAddr::V4(Ipv4Addr::UNSPECIFIED),
        &lan_ip,
        DEFAULT_PAIRING_TIMEOUT,
    )?;

    let ticket_meta = session.ticket().clone();
    println!();
    println!("=== 局域网手机网页辅助输入 (按需临时开启，提交或 180s 超时即刻销毁) ===");
    println!("  配对确认码 : 【 {} 】 (请在手机网页顶部核对此 4 位数字)", ticket_meta.verification_pin);
    println!("  手机访问地址: {}", ticket_meta.pairing_url);
    if let Ok(qr) = ticket_meta.render_terminal_qr() {
        print!("{qr}");
    }
    println!("请用同一局域网下的手机相机扫码打开页面并提交...");

    match session.wait()? {
        LanSessionResult::Cancelled => Err("已取消局域网辅助登录，临时端口已销毁".to_string()),
        LanSessionResult::TimedOut => Err("局域网辅助登录已达 180 秒超时，临时端口已销毁".to_string()),
        LanSessionResult::Submitted(submission) => {
            println!("✓ 已收到手机端加密凭据，临时 HTTP 端口已立即关闭，正在向盛趣认证服务器验证...");
            execute_companion_submission(cas, &submission, area_id)
        }
    }
}

fn execute_companion_submission(
    cas: &SdoCasClient,
    sub: &CompanionSubmission,
    area_id: &str,
) -> Result<(SensitiveTicket, SavedAuthSession), String> {
    match sub.mode {
        CompanionAuthMode::DaoyuOtp => {
            let acc_opt = (!sub.account.trim().is_empty()).then_some(sub.account.as_str());
            cas.login_with_daoyu_dynamic_code(acc_opt, &sub.secret, area_id)
        }
        CompanionAuthMode::Password => {
            let otp_opt = (!sub.otp.trim().is_empty()).then_some(sub.otp.as_str());
            cas.login_with_static_password(&sub.account, &sub.secret, otp_opt, area_id)
        }
        CompanionAuthMode::DaoyuPush => {
            let challenge = cas.request_daoyu_push(&sub.account, area_id)?;
            if challenge.serial_num.is_empty() {
                println!("✓ 已向手机叨鱼 App 发送一键登录推送，请在手机上点击确认...");
            } else {
                println!(
                    "✓ 已向手机叨鱼 App 发送推送 (序列号: {})，请在手机上点击确认...",
                    challenge.serial_num
                );
            }
            let deadline = Instant::now() + Duration::from_secs(90);
            while Instant::now() < deadline {
                thread::sleep(Duration::from_secs(2));
                match cas.poll_daoyu_push(&challenge, area_id)? {
                    LoginPollOutcome::WaitingScan | LoginPollOutcome::ScannedPendingConfirm => {}
                    LoginPollOutcome::Expired(msg) => {
                        return Err(format!("叨鱼推送已过期或拒绝: {msg}"));
                    }
                    LoginPollOutcome::Authenticated { ticket, session } => {
                        return Ok((ticket, session));
                    }
                }
            }
            Err("等待叨鱼一键推送确认超时 (90 秒)".to_string())
        }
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
