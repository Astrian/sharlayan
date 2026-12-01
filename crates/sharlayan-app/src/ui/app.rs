//! Stateful `iced 0.13` orchestration layer (`ui/app.rs`).
//!
//! Connects pure stateless views in `ui/views/*` with:
//! - 60Hz `evdev` Xbox gamepad polling + 250ms UI timer (`Subscription::run`)
//! - Keyboard shortcuts (`Arrow` / `Enter` / `Esc` / `Tab` / `X` / `Y` / `[` / `]`)
//! - Ephemeral LAN Auth v2 HTTP listener (created ONLY on Item 2, destroyed immediately on leave!)
//! - Official Daoyu QR polling & smart local form (`6-char OTP` vs `static password` + secondary OTP)
//! - Automatic background `1-Read-3-Compute` patcher & dual-mode integrity verifier
//! - Single-use ticket minting right when `[A] 启动游戏` is pressed, handing off cleanly to the supervisor!

use std::collections::HashMap;
use std::fs;
use std::net::{IpAddr, Ipv4Addr};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use iced::keyboard::key::Named;
use iced::keyboard::{self, Key};
use iced::widget::{column, container, image, stack, text_input};
use iced::{window, Element, Font, Length, Size, Subscription, Task, Theme};
use sharlayan_cn::auth::{
    LoginPollOutcome, PendingSecondaryOtp, PrimaryCredentialOutcome, QrLoginChallenge, SdoCasClient,
};
use sharlayan_cn::lan_bridge::CnLanAuthBackend;
use sharlayan_cn::news::{
    fetch_banner_image_bytes, fetch_cn_launcher_feed, CnAreaWorldGroup, CnBannerItem, CnNewsItem,
    PRIMARY_PORTAL_LINKS, SECONDARY_PORTAL_LINKS,
};
use sharlayan_cn::updater::{
    build_patch_http_agent, check_cn_update_plan, default_verify_index_path,
    execute_cn_update_plan, repair_cn_damaged_files, resolve_client_root, verify_cn_client,
    PatchUpdatePlan,
};
use sharlayan_cn::CnSdoProvider;
use sharlayan_core::browser::{
    is_steam_gaming_mode, open_external_url, open_steam_onscreen_keyboard,
};
use sharlayan_core::config::{LauncherConfig, SavedAuthSession};
use sharlayan_core::region::{DataCenterRoute, RegionProvider, SensitiveTicket};
use sharlayan_core::storage::IoSchedulePolicy;
use sharlayan_core::verify::{VerifyIndex, VerifyMode};
use sharlayan_lan_auth::{
    classify_credential_channel, detect_lan_ipv4, CredentialChannel, EphemeralLanAuthV2Session,
    LanUiEvent, LanV2SessionResult, DEFAULT_PAIRING_TIMEOUT,
};
use zeroize::Zeroize;

use crate::ui::focus::{
    next_account_popover_focus, next_area_popover_focus, next_dashboard_focus, next_login_focus,
    next_settings_focus, FocusDir, FocusId, LoginRailItem,
};
use crate::ui::gamepad::{GamepadAction, GamepadPoller};
use crate::ui::qr_render::{render_daoyu_qr_handle, render_url_qr_handle};
use crate::ui::theme::{
    app_root_style, PaletteTokens, GAMESCOPE_SCALE_FACTOR, LOGICAL_HEIGHT, LOGICAL_WIDTH,
};
use crate::ui::views::bottom_bar::{view_bottom_bar, BottomActionState, BottomBarProps};
use crate::ui::views::dashboard::{view_top_bar, view_upper_content, DashboardUpperProps};
use crate::ui::views::login::{
    view_login, LoginViewProps, LOGIN_ACCOUNT_INPUT_ID, LOGIN_SECRET_INPUT_ID,
};
use crate::ui::views::modals::{
    view_account_popover, view_area_popover, view_settings_modal, ActiveModal,
};
use crate::ui::views::{LocalAuthStepResult, UiMessage};

/// Initial paths & overrides passed into a single GUI window session.
#[derive(Debug, Clone, Default)]
pub struct GuiLaunchConfig {
    pub client_root: Option<PathBuf>,
    pub lan_ip_override: Option<String>,
}

/// Decision recorded right before the GUI window exits back to the zero-overhead supervisor.
#[derive(Debug)]
pub enum GuiExitDecision {
    QuitLauncher,
    LaunchGame {
        area_id: String,
        ticket: SensitiveTicket,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ScreenMode {
    Login,
    Dashboard,
}

enum LanGuiBridgeEvent {
    Ui(LanUiEvent),
    Finished(Result<LanV2SessionResult<(SensitiveTicket, SavedAuthSession)>, String>),
}

struct ActiveLanGuiHandle {
    cancel_flag: Arc<AtomicBool>,
    started_at: Instant,
    ttl: Duration,
    rx: mpsc::Receiver<LanGuiBridgeEvent>,
}

impl Drop for ActiveLanGuiHandle {
    fn drop(&mut self) {
        self.cancel_flag.store(true, Ordering::SeqCst);
    }
}

enum PatchWorkerMsg {
    Progress(String),
    Finished(Result<(String, String), String>),
}

const CJK_FONT_CANDIDATES: &[(&str, &str)] = &[
    (
        "/usr/local/share/fonts/MiSans/MiSans-Regular.ttf",
        "MiSans",
    ),
    (
        "/usr/share/fonts/MiSans/MiSans-Regular.ttf",
        "MiSans",
    ),
    (
        "/usr/share/fonts/wenquanyi/wqy-microhei/wqy-microhei.ttc",
        "WenQuanYi Micro Hei",
    ),
];

/// Runs a single GUI window instance and returns [`GuiExitDecision`] once closed or launching game.
pub fn run_gui_once(gui_cfg: GuiLaunchConfig) -> Result<GuiExitDecision, String> {
    let shared_decision = Arc::new(Mutex::new(GuiExitDecision::QuitLauncher));
    let decision_for_app = Arc::clone(&shared_decision);

    let gaming_mode = is_steam_gaming_mode();
    let win_settings = window::Settings {
        size: Size::new(LOGICAL_WIDTH, LOGICAL_HEIGHT),
        min_size: Some(Size::new(960.0, 540.0)),
        decorations: !gaming_mode,
        ..Default::default()
    };

    let mut custom_font_bytes: Option<Vec<u8>> = None;
    let mut default_font = Font::DEFAULT;
    for &(path, family_name) in CJK_FONT_CANDIDATES {
        if let Ok(bytes) = fs::read(path) {
            custom_font_bytes = Some(bytes);
            default_font = Font::with_name(family_name);
            break;
        }
    }

    let mut builder = iced::application(
        SharlayanGuiApp::title,
        SharlayanGuiApp::update,
        SharlayanGuiApp::view,
    )
    .subscription(SharlayanGuiApp::subscription)
    .theme(SharlayanGuiApp::theme)
    .scale_factor(SharlayanGuiApp::scale_factor)
    .window(win_settings)
    .default_font(default_font);

    if let Some(font_bytes) = custom_font_bytes {
        builder = builder.font(font_bytes);
    }

    builder
        .run_with(move || SharlayanGuiApp::new(gui_cfg, decision_for_app, gaming_mode))
        .map_err(|e| format!("GUI 运行异常: {e}"))?;

    let mut guard = shared_decision
        .lock()
        .map_err(|_| "GUI 退出状态锁异常".to_string())?;
    Ok(std::mem::replace(&mut *guard, GuiExitDecision::QuitLauncher))
}

struct SharlayanGuiApp {
    decision_sink: Arc<Mutex<GuiExitDecision>>,
    window_scale: f64,
    launcher_cfg_path: Option<PathBuf>,
    launcher_cfg: LauncherConfig,
    session_path: Option<PathBuf>,
    saved_session: Option<SavedAuthSession>,
    client_root: Option<PathBuf>,
    lan_ip_override: Option<String>,
    storage_summary: String,

    screen: ScreenMode,
    focus: FocusId,
    active_modal: ActiveModal,

    // --- Shared Data Centers & Version ---
    routes: Vec<DataCenterRoute>,
    selected_area_id: String,
    version_label: String,

    // --- Login State ---
    active_rail: LoginRailItem,
    pending_rail_switch: Option<(LoginRailItem, Instant)>,

    daoyu_challenge: Option<QrLoginChallenge>,
    daoyu_qr_image: Option<image::Handle>,
    daoyu_status_text: String,
    daoyu_expired: bool,
    daoyu_started_at: Option<Instant>,
    daoyu_last_poll: Instant,
    daoyu_poll_inflight: bool,

    lan_handle: Option<ActiveLanGuiHandle>,
    lan_qr_image: Option<image::Handle>,
    lan_url: String,
    lan_sas_code: Option<String>,
    lan_stage_text: String,

    local_account: String,
    local_secret: String,
    local_secondary_pending: Option<PendingSecondaryOtp>,
    local_secondary_prompt: String,
    local_submitting: bool,
    local_error: String,

    // --- Main Dashboard State ---
    banners: Vec<CnBannerItem>,
    banner_images: HashMap<u64, image::Handle>,
    active_banner_idx: usize,
    active_news_tab: usize,
    news_items: Vec<CnNewsItem>,
    topic_items: Vec<CnNewsItem>,
    world_groups: Vec<CnAreaWorldGroup>,
    active_world_area_idx: usize,

    action_state: BottomActionState,
    patch_rx: Option<mpsc::Receiver<PatchWorkerMsg>>,
    verify_banner: String,
}

impl Drop for SharlayanGuiApp {
    fn drop(&mut self) {
        self.local_account.zeroize();
        self.local_secret.zeroize();
    }
}

impl SharlayanGuiApp {
    fn new(
        gui_cfg: GuiLaunchConfig,
        decision_sink: Arc<Mutex<GuiExitDecision>>,
        gaming_mode: bool,
    ) -> (Self, Task<UiMessage>) {
        let launcher_cfg_path = LauncherConfig::default_path();
        let mut launcher_cfg = launcher_cfg_path
            .as_deref()
            .map(LauncherConfig::load_from)
            .unwrap_or_default();

        let client_root = gui_cfg
            .client_root
            .or_else(|| launcher_cfg.game_root_path.clone())
            .or_else(|| {
                launcher_cfg
                    .compat_data_path
                    .as_ref()
                    .map(|cd| cd.join("pfx/drive_c/FF14"))
            })
            .map(|p| resolve_client_root(&p));

        if let Some(ref root) = client_root {
            launcher_cfg.game_root_path = Some(root.clone());
            if let Some(ref cp) = launcher_cfg_path {
                let _ = launcher_cfg.save_to(cp);
            }
        }

        let session_path = SavedAuthSession::default_cn_path();
        let saved_session = session_path
            .as_deref()
            .and_then(SavedAuthSession::load_private);

        let selected_area_id = launcher_cfg
            .selected_area_id
            .clone()
            .unwrap_or_else(|| "1".to_string());

        let mut version_label = "正在读取本地版本...".to_string();
        let mut storage_summary = "客户端路径未配置（可通过 --compat-data 或 --game-dir 指定）".to_string();
        if let Some(ref root) = client_root {
            let threads = thread::available_parallelism()
                .map(|n| n.get())
                .unwrap_or(4);
            let policy = IoSchedulePolicy::for_path(root, threads);
            storage_summary = format!(
                "客户端目录: {}  |  介质: {:?} (并发度 {})",
                root.display(),
                policy.storage_kind,
                policy.file_concurrency
            );
            let provider = CnSdoProvider;
            if let Ok(ver) = provider.read_local_version(&root.join("game")) {
                version_label = format!("{} ({})", ver.display_version, ver.internal_version);
            }
        }

        let has_session = saved_session.is_some();
        let screen = if has_session {
            ScreenMode::Dashboard
        } else {
            ScreenMode::Login
        };
        let initial_focus = if has_session {
            FocusId::BottomStartGame
        } else {
            FocusId::LoginRail(LoginRailItem::DaoyuQr)
        };

        let app = Self {
            decision_sink,
            window_scale: if gaming_mode {
                GAMESCOPE_SCALE_FACTOR
            } else {
                1.0
            },
            launcher_cfg_path,
            launcher_cfg,
            session_path,
            saved_session,
            client_root: client_root.clone(),
            lan_ip_override: gui_cfg.lan_ip_override,
            storage_summary,

            screen,
            focus: initial_focus,
            active_modal: ActiveModal::None,

            routes: default_fallback_routes(),
            selected_area_id: selected_area_id.clone(),
            version_label,

            active_rail: LoginRailItem::DaoyuQr,
            pending_rail_switch: None,

            daoyu_challenge: None,
            daoyu_qr_image: None,
            daoyu_status_text: "正在连接盛趣认证中心生成二维码...".to_string(),
            daoyu_expired: false,
            daoyu_started_at: None,
            daoyu_last_poll: Instant::now(),
            daoyu_poll_inflight: false,

            lan_handle: None,
            lan_qr_image: None,
            lan_url: String::new(),
            lan_sas_code: None,
            lan_stage_text: String::new(),

            local_account: String::new(),
            local_secret: String::new(),
            local_secondary_pending: None,
            local_secondary_prompt: String::new(),
            local_submitting: false,
            local_error: String::new(),

            banners: Vec::new(),
            banner_images: HashMap::new(),
            active_banner_idx: 0,
            active_news_tab: 0,
            news_items: Vec::new(),
            topic_items: Vec::new(),
            world_groups: Vec::new(),
            active_world_area_idx: 0,

            action_state: if client_root.is_some() {
                BottomActionState::CheckingVersion
            } else {
                BottomActionState::Error("未配置客户端目录 (--compat-data)".to_string())
            },
            patch_rx: None,
            verify_banner: String::new(),
        };

        let mut tasks = vec![spawn_bootstrap_task(client_root)];
        if gaming_mode {
            tasks.push(
                window::get_latest()
                    .and_then(|id| window::change_mode(id, window::Mode::Fullscreen)),
            );
        }
        if !has_session {
            tasks.push(spawn_daoyu_qr_task(selected_area_id));
        }

        (app, Task::batch(tasks))
    }

    fn title(&self) -> String {
        format!("Sharlayan · 最终幻想 XIV ({})", self.version_label)
    }

    fn theme(&self) -> Theme {
        if self.launcher_cfg.dark_mode {
            Theme::Dark
        } else {
            Theme::Light
        }
    }

    fn scale_factor(&self) -> f64 {
        self.window_scale
    }

    fn palette(&self) -> PaletteTokens {
        PaletteTokens::for_mode(self.launcher_cfg.dark_mode)
    }

    fn is_typing_in_text_input(&self) -> bool {
        self.screen == ScreenMode::Login
            && self.active_rail == LoginRailItem::LocalHandheld
            && matches!(
                self.focus,
                FocusId::LoginFormAccount | FocusId::LoginFormSecret
            )
    }

    fn selected_route(&self) -> Option<&DataCenterRoute> {
        self.routes
            .iter()
            .find(|r| r.effective_area_id() == self.selected_area_id || r.id == self.selected_area_id)
            .or_else(|| self.routes.first())
    }

    fn selected_area_name(&self) -> &str {
        self.selected_route()
            .map(|r| r.name.as_str())
            .unwrap_or("陆行鸟")
    }

    fn selected_area_open(&self) -> bool {
        self.selected_route().map(|r| r.is_open).unwrap_or(false)
    }

    fn sync_world_tab_to_selected_area(&mut self) {
        let target_name = self.selected_area_name().to_string();
        if let Some(pos) = self
            .world_groups
            .iter()
            .position(|g| g.area_name == target_name)
        {
            self.active_world_area_idx = pos;
        }
    }

    /// Reconciles `server.json` Data Center flags with real-time per-World `getServerStatus`
    /// (`server.json` often keeps `state=1` during scheduled maintenance even when all 8 Worlds
    /// inside that Data Center report `runing=false`).
    fn reconcile_routes_with_world_status(&mut self) {
        if self.world_groups.is_empty() {
            return;
        }
        for route in &mut self.routes {
            if let Some(grp) = self
                .world_groups
                .iter()
                .find(|g| g.area_name == route.name && !g.worlds.is_empty())
            {
                let any_world_running = grp.worlds.iter().any(|w| w.running);
                if !any_world_running {
                    route.is_open = false;
                    route.status_label = "维护中".to_string();
                }
            }
        }
    }

    fn stop_lan_session(&mut self) {
        if let Some(handle) = self.lan_handle.take() {
            handle.cancel_flag.store(true, Ordering::SeqCst);
        }
        self.lan_qr_image = None;
        self.lan_url.clear();
        self.lan_sas_code = None;
    }

    fn start_lan_session(&mut self) {
        self.stop_lan_session();

        let lan_ip = match self.lan_ip_override.clone().or_else(|| {
            detect_lan_ipv4().map(|ip| ip.to_string())
        }) {
            Some(ip) => ip,
            None => {
                self.lan_stage_text = "未能探测到局域网 Wi-Fi IP，请检查网络连接".to_string();
                return;
            }
        };

        let (tx, rx) = mpsc::channel::<LanGuiBridgeEvent>();
        let tx_events = tx.clone();
        let backend = CnLanAuthBackend::new(self.selected_area_id.clone());

        match EphemeralLanAuthV2Session::start(
            IpAddr::V4(Ipv4Addr::UNSPECIFIED),
            &lan_ip,
            DEFAULT_PAIRING_TIMEOUT,
            backend,
            None,
            move |ev| {
                let _ = tx_events.send(LanGuiBridgeEvent::Ui(ev));
            },
        ) {
            Ok(session) => {
                let ticket_meta = session.ticket().clone();
                let cancel_flag = session.cancel_handle();
                self.lan_url = ticket_meta.pairing_url.clone();
                self.lan_qr_image = render_url_qr_handle(&ticket_meta.pairing_url).ok();
                self.lan_stage_text =
                    "连接后将显示 4 位双向确认码 · 支持叨鱼推送 / 密码填充 / 动态码".to_string();
                self.lan_handle = Some(ActiveLanGuiHandle {
                    cancel_flag,
                    started_at: Instant::now(),
                    ttl: ticket_meta.ttl,
                    rx,
                });

                thread::spawn(move || {
                    let res = session.wait();
                    let _ = tx.send(LanGuiBridgeEvent::Finished(res));
                });
            }
            Err(err) => {
                self.lan_stage_text = format!("开启局域网配对监听失败: {err}");
            }
        }
    }

    fn activate_login_rail(&mut self, item: LoginRailItem) -> Task<UiMessage> {
        self.pending_rail_switch = None;
        if self.active_rail == LoginRailItem::MobileBrowser && item != LoginRailItem::MobileBrowser {
            self.stop_lan_session();
        }
        self.active_rail = item;

        match item {
            LoginRailItem::DaoyuQr => {
                if self.daoyu_challenge.is_none() || self.daoyu_expired {
                    self.daoyu_status_text = "正在获取叨鱼二维码...".to_string();
                    self.daoyu_expired = false;
                    return spawn_daoyu_qr_task(self.selected_area_id.clone());
                }
            }
            LoginRailItem::MobileBrowser => {
                if self.lan_handle.is_none() {
                    self.start_lan_session();
                }
            }
            LoginRailItem::LocalHandheld => {}
        }
        Task::none()
    }

    fn complete_login_and_enter_dashboard(
        &mut self,
        session: SavedAuthSession,
    ) -> Task<UiMessage> {
        self.stop_lan_session();
        self.daoyu_challenge = None;
        self.daoyu_qr_image = None;
        self.local_account.zeroize();
        self.local_account.clear();
        self.local_secret.zeroize();
        self.local_secret.clear();
        self.local_secondary_pending = None;
        self.local_error.clear();
        self.local_submitting = false;

        if let Some(ref sp) = self.session_path {
            let _ = session.save_private(sp);
        }
        self.saved_session = Some(session);
        self.screen = ScreenMode::Dashboard;
        self.active_modal = ActiveModal::None;
        self.focus = FocusId::BottomStartGame;

        // Re-check patch plan if not already updating or ready
        if matches!(self.action_state, BottomActionState::Error(_)) && self.client_root.is_some() {
            self.action_state = BottomActionState::CheckingVersion;
            return spawn_bootstrap_task(self.client_root.clone());
        }
        Task::none()
    }

    fn start_auto_patch_worker(&mut self, plan: PatchUpdatePlan) {
        let Some(ref client_root) = self.client_root else {
            return;
        };
        if self.patch_rx.is_some() {
            return;
        }

        let root = client_root.clone();
        let (tx, rx) = mpsc::channel::<PatchWorkerMsg>();
        self.patch_rx = Some(rx);
        self.action_state = BottomActionState::Updating {
            progress_0_to_100: 2.0,
            detail: format!("准备升级至 {}...", plan.target_v3_version),
        };

        thread::spawn(move || {
            let threads = thread::available_parallelism()
                .map(|n| n.get())
                .unwrap_or(4);
            let policy = IoSchedulePolicy::for_path(&root, threads);
            let agent = build_patch_http_agent();
            let idx_path = default_verify_index_path(&root);
            let mut verify_index = VerifyIndex::load_from(&idx_path);
            let tx_prog = tx.clone();

            let res = execute_cn_update_plan(
                &agent,
                &root,
                &plan,
                &policy,
                &mut verify_index,
                move |msg| {
                    let _ = tx_prog.send(PatchWorkerMsg::Progress(msg.to_string()));
                },
            );
            let _ = verify_index.save_to(&idx_path);

            match res {
                Ok(summaries) => {
                    let provider = CnSdoProvider;
                    let (disp, v3) = match provider.read_local_version(&root.join("game")) {
                        Ok(v) => (v.display_version, v.internal_version),
                        Err(_) => {
                            let view = summaries
                                .last()
                                .map(|s| s.version_view.clone())
                                .unwrap_or_else(|| plan.target_v3_version.clone());
                            (view, plan.target_v3_version.clone())
                        }
                    };
                    let _ = tx.send(PatchWorkerMsg::Finished(Ok((disp, v3))));
                }
                Err(err) => {
                    let _ = tx.send(PatchWorkerMsg::Finished(Err(err)));
                }
            }
        });
    }

    fn subscription(&self) -> Subscription<UiMessage> {
        let gamepad_sub = Subscription::run(gamepad_and_tick_stream);
        let kb_sub = if self.is_typing_in_text_input() {
            keyboard::on_key_press(map_key_while_typing)
        } else {
            keyboard::on_key_press(map_key_navigation)
        };

        Subscription::batch([gamepad_sub, kb_sub])
    }

    fn update(&mut self, msg: UiMessage) -> Task<UiMessage> {
        match msg {
            UiMessage::Tick250ms => self.on_tick_250ms(),
            UiMessage::Gamepad(act) => self.on_gamepad_action(act),

            // --- Login Actions ---
            UiMessage::SelectLoginRail(item) => {
                self.focus = FocusId::LoginRail(item);
                self.activate_login_rail(item)
            }
            UiMessage::RefreshDaoyuQr => {
                self.daoyu_expired = false;
                self.daoyu_status_text = "正在刷新叨鱼二维码...".to_string();
                spawn_daoyu_qr_task(self.selected_area_id.clone())
            }
            UiMessage::RefreshLanQr => {
                self.start_lan_session();
                Task::none()
            }
            UiMessage::LocalAccountChanged(val) => {
                self.local_account = val;
                self.local_error.clear();
                Task::none()
            }
            UiMessage::LocalSecretChanged(val) => {
                self.local_secret.zeroize();
                self.local_secret = val;
                self.local_error.clear();
                Task::none()
            }
            UiMessage::FocusLocalInput(target) => {
                self.focus = target;
                open_steam_onscreen_keyboard();
                match target {
                    FocusId::LoginFormAccount => {
                        text_input::focus(text_input::Id::new(LOGIN_ACCOUNT_INPUT_ID))
                    }
                    FocusId::LoginFormSecret => {
                        text_input::focus(text_input::Id::new(LOGIN_SECRET_INPUT_ID))
                    }
                    _ => Task::none(),
                }
            }
            UiMessage::BackFromSecondaryOtp => {
                self.local_secondary_pending = None;
                self.local_secondary_prompt.clear();
                self.local_secret.zeroize();
                self.local_secret.clear();
                self.local_error.clear();
                self.focus = FocusId::LoginFormSecret;
                text_input::focus(text_input::Id::new(LOGIN_SECRET_INPUT_ID))
            }
            UiMessage::SubmitLocalForm => self.submit_local_login_form(),

            // --- Dashboard Top Bar & Links ---
            UiMessage::OpenExternalUrl(url) => {
                let _ = open_external_url(&url);
                Task::none()
            }
            UiMessage::ToggleSettingsModal => {
                if self.active_modal == ActiveModal::Settings {
                    self.active_modal = ActiveModal::None;
                    self.focus = FocusId::TopSettings;
                } else {
                    self.active_modal = ActiveModal::Settings;
                    self.focus = FocusId::SettingsFastVerify;
                }
                Task::none()
            }
            UiMessage::CloseActiveModal => {
                let prev = self.active_modal;
                self.active_modal = ActiveModal::None;
                self.focus = match prev {
                    ActiveModal::AccountPopover => FocusId::BottomAccount,
                    ActiveModal::AreaPopover => FocusId::BottomAreaSelector,
                    ActiveModal::Settings => FocusId::TopSettings,
                    ActiveModal::None => FocusId::BottomStartGame,
                };
                Task::none()
            }

            // --- Banners, News & Worlds ---
            UiMessage::PrevBanner => {
                if !self.banners.is_empty() {
                    self.active_banner_idx = if self.active_banner_idx == 0 {
                        self.banners.len() - 1
                    } else {
                        self.active_banner_idx - 1
                    };
                }
                self.ensure_active_banner_image_task()
            }
            UiMessage::NextBanner => {
                if !self.banners.is_empty() {
                    self.active_banner_idx = (self.active_banner_idx + 1) % self.banners.len();
                }
                self.ensure_active_banner_image_task()
            }
            UiMessage::SelectNewsTab(tab) => {
                self.active_news_tab = tab.min(1);
                Task::none()
            }
            UiMessage::SelectWorldAreaTab(idx) => {
                if idx < self.world_groups.len() {
                    self.active_world_area_idx = idx;
                }
                Task::none()
            }
            UiMessage::RefreshDashboardData => spawn_bootstrap_task(self.client_root.clone()),

            // --- Bottom Bar ---
            UiMessage::ToggleAccountPopover => {
                if self.active_modal == ActiveModal::AccountPopover {
                    self.active_modal = ActiveModal::None;
                    self.focus = FocusId::BottomAccount;
                } else {
                    self.active_modal = ActiveModal::AccountPopover;
                    self.focus = FocusId::AccountLogoutConfirm;
                }
                Task::none()
            }
            UiMessage::ConfirmLogout => {
                if let Some(ref sp) = self.session_path {
                    let _ = SavedAuthSession::clear_private(sp);
                }
                self.saved_session = None;
                self.active_modal = ActiveModal::None;
                self.screen = ScreenMode::Login;
                self.active_rail = LoginRailItem::DaoyuQr;
                self.focus = FocusId::LoginRail(LoginRailItem::DaoyuQr);
                self.daoyu_challenge = None;
                self.daoyu_qr_image = None;
                self.daoyu_expired = false;
                self.daoyu_status_text = "已退出账号，请重新扫码或输入登录".to_string();
                spawn_daoyu_qr_task(self.selected_area_id.clone())
            }
            UiMessage::ToggleAreaPopover => {
                if self.active_modal == ActiveModal::AreaPopover {
                    self.active_modal = ActiveModal::None;
                    self.focus = FocusId::BottomAreaSelector;
                } else {
                    self.active_modal = ActiveModal::AreaPopover;
                    let idx = self
                        .routes
                        .iter()
                        .position(|r| r.effective_area_id() == self.selected_area_id)
                        .unwrap_or(0);
                    self.focus = FocusId::AreaOption(idx);
                }
                Task::none()
            }
            UiMessage::SelectDataCenter(area_id) => {
                self.selected_area_id = area_id.clone();
                self.launcher_cfg.selected_area_id = Some(area_id);
                if let Some(ref cp) = self.launcher_cfg_path {
                    let _ = self.launcher_cfg.save_to(cp);
                }
                self.sync_world_tab_to_selected_area();
                self.active_modal = ActiveModal::None;
                self.focus = FocusId::BottomStartGame;
                Task::none()
            }
            UiMessage::StartGamePressed => self.on_start_game_pressed(),

            // --- Settings & Verify ---
            UiMessage::ToggleDarkMode => {
                self.launcher_cfg.dark_mode = !self.launcher_cfg.dark_mode;
                if let Some(ref cp) = self.launcher_cfg_path {
                    let _ = self.launcher_cfg.save_to(cp);
                }
                Task::none()
            }
            UiMessage::StartVerify { deep_and_repair } => self.start_verify_task(deep_and_repair),

            // --- Async Completions ---
            UiMessage::BootstrapLoaded {
                routes,
                feed,
                update_plan,
            } => {
                if let Ok(r_list) = routes {
                    if !r_list.is_empty() {
                        self.routes = r_list;
                        if !self
                            .routes
                            .iter()
                            .any(|r| r.effective_area_id() == self.selected_area_id)
                        {
                            if let Some(first) = self.routes.first() {
                                self.selected_area_id = first.effective_area_id().to_string();
                            }
                        }
                    }
                }
                if let Ok(f) = feed {
                    if !f.banners.is_empty() {
                        self.banners = f.banners;
                        self.active_banner_idx = 0;
                    }
                    self.news_items = f.news;
                    self.topic_items = f.topics;
                    if !f.world_groups.is_empty() {
                        self.world_groups = f.world_groups;
                        self.sync_world_tab_to_selected_area();
                    }
                }
                self.reconcile_routes_with_world_status();
                match update_plan {
                    Ok(plan) => {
                        self.version_label =
                            format!("{} ({})", plan.local_display_version, plan.local_v3_version);
                        if plan.is_up_to_date() {
                            if !matches!(self.action_state, BottomActionState::Verifying { .. }) {
                                self.action_state = BottomActionState::Ready {
                                    version_view: plan.local_display_version,
                                };
                            }
                        } else {
                            self.start_auto_patch_worker(plan);
                        }
                    }
                    Err(err) => {
                        if self.client_root.is_some()
                            && matches!(self.action_state, BottomActionState::CheckingVersion)
                        {
                            self.action_state = BottomActionState::Error(err);
                        }
                    }
                }
                self.ensure_active_banner_image_task()
            }
            UiMessage::BannerImageLoaded { banner_id, bytes } => {
                if let Ok(raw) = bytes {
                    self.banner_images
                        .insert(banner_id, image::Handle::from_bytes(raw));
                }
                Task::none()
            }
            UiMessage::DaoyuQrReady(res) => {
                match res {
                    Ok(challenge) => {
                        self.daoyu_qr_image = Some(render_daoyu_qr_handle(&challenge.bitmap));
                        self.daoyu_challenge = Some(challenge);
                        self.daoyu_expired = false;
                        self.daoyu_started_at = Some(Instant::now());
                        self.daoyu_last_poll = Instant::now();
                        self.daoyu_poll_inflight = false;
                        self.daoyu_status_text =
                            "请使用手机「叨鱼」App 扫描上方二维码并确认登录".to_string();
                    }
                    Err(err) => {
                        self.daoyu_expired = true;
                        self.daoyu_status_text = format!("二维码获取失败: {err}");
                    }
                }
                Task::none()
            }
            UiMessage::DaoyuQrPolled(res) => {
                self.daoyu_poll_inflight = false;
                match res {
                    Ok(LoginPollOutcome::WaitingScan) => Task::none(),
                    Ok(LoginPollOutcome::ScannedPendingConfirm) => {
                        self.daoyu_status_text =
                            "✓ 已扫码！请在手机「叨鱼」App 上点击【确认登录】...".to_string();
                        Task::none()
                    }
                    Ok(LoginPollOutcome::Expired(msg)) => {
                        self.daoyu_expired = true;
                        self.daoyu_challenge = None;
                        self.daoyu_status_text = format!("二维码已过期 ({msg})，按 A 重新获取");
                        Task::none()
                    }
                    Ok(LoginPollOutcome::Authenticated { session, .. }) => {
                        self.complete_login_and_enter_dashboard(session)
                    }
                    Err(_) => Task::none(),
                }
            }
            UiMessage::LocalLoginFinished(res) => {
                self.local_submitting = false;
                match res {
                    Ok(LocalAuthStepResult::Authenticated(session)) => {
                        self.complete_login_and_enter_dashboard(session)
                    }
                    Ok(LocalAuthStepResult::NeedSecondaryOtp { pending, prompt }) => {
                        self.local_secondary_pending = Some(pending);
                        self.local_secondary_prompt = prompt;
                        self.local_secret.zeroize();
                        self.local_secret.clear();
                        self.local_error.clear();
                        self.focus = FocusId::LoginFormSecret;
                        open_steam_onscreen_keyboard();
                        text_input::focus(text_input::Id::new(LOGIN_SECRET_INPUT_ID))
                    }
                    Err(err) => {
                        self.local_secret.zeroize();
                        self.local_secret.clear();
                        self.local_error = err;
                        Task::none()
                    }
                }
            }
            UiMessage::AutoPatchProgress(line) => {
                let prev_pct = match self.action_state {
                    BottomActionState::Updating {
                        progress_0_to_100, ..
                    } => progress_0_to_100,
                    _ => 5.0,
                };
                let (pct, detail) = parse_patch_progress_line(&line, prev_pct);
                self.action_state = BottomActionState::Updating {
                    progress_0_to_100: pct,
                    detail,
                };
                Task::none()
            }
            UiMessage::AutoPatchFinished(res) => {
                self.patch_rx = None;
                match res {
                    Ok((disp, v3)) => {
                        self.version_label = format!("{disp} ({v3})");
                        self.action_state = BottomActionState::Ready { version_view: disp };
                    }
                    Err(err) => {
                        self.action_state = BottomActionState::Error(format!("更新中断: {err}"));
                    }
                }
                Task::none()
            }
            UiMessage::VerifyFinished(res) => {
                let provider = CnSdoProvider;
                let ready_view = self
                    .client_root
                    .as_ref()
                    .and_then(|r| provider.read_local_version(&r.join("game")).ok())
                    .map(|v| v.display_version)
                    .unwrap_or_else(|| self.version_label.clone());
                match res {
                    Ok(summary) => {
                        self.verify_banner = summary;
                        self.action_state = BottomActionState::Ready {
                            version_view: ready_view,
                        };
                    }
                    Err(err) => {
                        self.verify_banner = format!("校验发现异常: {err}");
                        self.action_state = BottomActionState::Error(err);
                    }
                }
                Task::none()
            }
            UiMessage::MintTicketAndExitFinished(res) => match res {
                Ok((ticket, refreshed_session)) => {
                    if let Some(ref sp) = self.session_path {
                        let _ = refreshed_session.save_private(sp);
                    }
                    if let Ok(mut guard) = self.decision_sink.lock() {
                        *guard = GuiExitDecision::LaunchGame {
                            area_id: self.selected_area_id.clone(),
                            ticket,
                        };
                    }
                    iced::exit()
                }
                Err(err) => {
                    // Saved TGT expired — clear session and guide user back to Login screen!
                    if let Some(ref sp) = self.session_path {
                        let _ = SavedAuthSession::clear_private(sp);
                    }
                    self.saved_session = None;
                    self.screen = ScreenMode::Login;
                    self.active_rail = LoginRailItem::DaoyuQr;
                    self.focus = FocusId::LoginRail(LoginRailItem::DaoyuQr);
                    self.daoyu_expired = false;
                    self.daoyu_status_text = format!("登录态已过期 ({err})，请重新扫码登录");
                    spawn_daoyu_qr_task(self.selected_area_id.clone())
                }
            },
        }
    }

    fn on_tick_250ms(&mut self) -> Task<UiMessage> {
        let mut tasks = Vec::new();
        let now = Instant::now();

        // 1. Poll background auto-patch channel
        let mut patch_done: Option<Result<(String, String), String>> = None;
        let mut latest_patch_line: Option<String> = None;
        if let Some(ref rx) = self.patch_rx {
            while let Ok(msg) = rx.try_recv() {
                match msg {
                    PatchWorkerMsg::Progress(line) => latest_patch_line = Some(line),
                    PatchWorkerMsg::Finished(res) => patch_done = Some(res),
                }
            }
        }
        if let Some(line) = latest_patch_line {
            tasks.push(self.update(UiMessage::AutoPatchProgress(line)));
        }
        if let Some(res) = patch_done {
            tasks.push(self.update(UiMessage::AutoPatchFinished(res)));
        }

        // 2. Login screen periodic logic (250ms rail debounce, Daoyu QR poll, LAN v2 events)
        if self.screen == ScreenMode::Login {
            if let Some((target_rail, moved_at)) = self.pending_rail_switch {
                if now.duration_since(moved_at) >= Duration::from_millis(250) {
                    tasks.push(self.activate_login_rail(target_rail));
                }
            }

            if self.active_rail == LoginRailItem::DaoyuQr
                && !self.daoyu_expired
                && !self.daoyu_poll_inflight
            {
                if let Some(started) = self.daoyu_started_at {
                    if now.duration_since(started) >= Duration::from_secs(150) {
                        self.daoyu_expired = true;
                        self.daoyu_challenge = None;
                        self.daoyu_status_text = "二维码已达 150 秒有效期，按 A 重新获取".to_string();
                    }
                }
                if let Some(ref challenge) = self.daoyu_challenge {
                    if now.duration_since(self.daoyu_last_poll) >= Duration::from_secs(2) {
                        self.daoyu_last_poll = now;
                        self.daoyu_poll_inflight = true;
                        let ch_clone = challenge.clone();
                        let area = self.selected_area_id.clone();
                        tasks.push(perform_blocking(
                            move || {
                                let cas = SdoCasClient::new();
                                cas.poll_qr_login(&ch_clone, &area)
                            },
                            UiMessage::DaoyuQrPolled,
                        ));
                    }
                }
            }

            // Drain LAN Companion v2 events
            let mut lan_events = Vec::new();
            if let Some(ref handle) = self.lan_handle {
                while let Ok(ev) = handle.rx.try_recv() {
                    lan_events.push(ev);
                }
            }
            for ev in lan_events {
                match ev {
                    LanGuiBridgeEvent::Ui(LanUiEvent::HandshakeReady { sas_code }) => {
                        self.lan_sas_code = Some(sas_code);
                        self.lan_stage_text =
                            "手机已建立双向 ECDH 握手，请核对上方 4 位确认码".to_string();
                    }
                    LanGuiBridgeEvent::Ui(LanUiEvent::SasConfirmed) => {
                        self.lan_stage_text =
                            "✓ 手机端已确认安全码一致，正在输入盛趣通行证...".to_string();
                    }
                    LanGuiBridgeEvent::Ui(LanUiEvent::PushTriggered {
                        account_masked,
                        serial_num,
                    }) => {
                        self.lan_stage_text = if serial_num.is_empty() {
                            format!("已向 {account_masked} 发送叨鱼一键推送，请在手机确认...")
                        } else {
                            format!(
                                "已向 {account_masked} 发送叨鱼推送 (确认码 {serial_num})..."
                            )
                        };
                    }
                    LanGuiBridgeEvent::Ui(LanUiEvent::FallbackToPassword {
                        account_masked, ..
                    }) => {
                        self.lan_stage_text =
                            format!("等待手机端为 {account_masked} 输入密码或 6 位动态密码...");
                    }
                    LanGuiBridgeEvent::Ui(LanUiEvent::NeedSecondaryOtp { account_masked }) => {
                        self.lan_stage_text = format!(
                            "账号 {account_masked} 触发安全保护，等待手机输入 6 位动态密码..."
                        );
                    }
                    LanGuiBridgeEvent::Ui(LanUiEvent::Authenticated { .. }) => {
                        self.lan_stage_text = "✓ 手机端已完成认证，正在进入主界面...".to_string();
                    }
                    LanGuiBridgeEvent::Finished(Ok(LanV2SessionResult::Authenticated((
                        _ticket,
                        session,
                    )))) => {
                        tasks.push(self.complete_login_and_enter_dashboard(session));
                    }
                    LanGuiBridgeEvent::Finished(Ok(LanV2SessionResult::TimedOut)) => {
                        self.stop_lan_session();
                        self.lan_stage_text = "局域网配对已达 180 秒超时销毁，按 A 重新生成".to_string();
                    }
                    LanGuiBridgeEvent::Finished(Ok(LanV2SessionResult::Cancelled)) => {}
                    LanGuiBridgeEvent::Finished(Err(err)) => {
                        self.stop_lan_session();
                        self.lan_stage_text = format!("局域网辅助登录中止: {err}");
                    }
                }
            }
        }

        if tasks.is_empty() {
            Task::none()
        } else {
            Task::batch(tasks)
        }
    }

    fn on_gamepad_action(&mut self, act: GamepadAction) -> Task<UiMessage> {
        match self.screen {
            ScreenMode::Login => self.on_login_gamepad(act),
            ScreenMode::Dashboard => self.on_dashboard_gamepad(act),
        }
    }

    fn on_login_gamepad(&mut self, act: GamepadAction) -> Task<UiMessage> {
        match act {
            GamepadAction::Move(dir) => {
                let next = next_login_focus(self.focus, dir, self.active_rail);
                self.focus = next;
                if let FocusId::LoginRail(target) = next {
                    if target != self.active_rail {
                        self.pending_rail_switch = Some((target, Instant::now()));
                    } else {
                        self.pending_rail_switch = None;
                    }
                    return Task::none();
                }
                if next == FocusId::LoginFormAccount {
                    return text_input::focus(text_input::Id::new(LOGIN_ACCOUNT_INPUT_ID));
                }
                if next == FocusId::LoginFormSecret {
                    return text_input::focus(text_input::Id::new(LOGIN_SECRET_INPUT_ID));
                }
                Task::none()
            }
            GamepadAction::Confirm => match self.focus {
                FocusId::LoginRail(LoginRailItem::DaoyuQr) => {
                    if self.daoyu_expired || self.daoyu_challenge.is_none() {
                        self.update(UiMessage::RefreshDaoyuQr)
                    } else {
                        Task::none()
                    }
                }
                FocusId::LoginRail(LoginRailItem::MobileBrowser) => {
                    self.update(UiMessage::RefreshLanQr)
                }
                FocusId::LoginRail(LoginRailItem::LocalHandheld) => {
                    let target = if self.local_secondary_pending.is_some() {
                        FocusId::LoginFormSecret
                    } else {
                        FocusId::LoginFormAccount
                    };
                    self.update(UiMessage::FocusLocalInput(target))
                }
                FocusId::LoginFormAccount => {
                    self.update(UiMessage::FocusLocalInput(FocusId::LoginFormAccount))
                }
                FocusId::LoginFormSecret => {
                    self.update(UiMessage::FocusLocalInput(FocusId::LoginFormSecret))
                }
                FocusId::LoginFormSubmit => self.submit_local_login_form(),
                _ => Task::none(),
            },
            GamepadAction::Back => {
                if matches!(
                    self.focus,
                    FocusId::LoginFormAccount
                        | FocusId::LoginFormSecret
                        | FocusId::LoginFormSubmit
                ) {
                    if self.local_secondary_pending.is_some() {
                        return self.update(UiMessage::BackFromSecondaryOtp);
                    }
                    self.focus = FocusId::LoginRail(LoginRailItem::LocalHandheld);
                }
                Task::none()
            }
            _ => Task::none(),
        }
    }

    fn on_dashboard_gamepad(&mut self, act: GamepadAction) -> Task<UiMessage> {
        // Modal focus trapping when a popover or settings drawer is open
        if self.active_modal != ActiveModal::None {
            return match act {
                GamepadAction::Back | GamepadAction::Menu => {
                    self.update(UiMessage::CloseActiveModal)
                }
                GamepadAction::Move(dir) => {
                    self.focus = match self.active_modal {
                        ActiveModal::AccountPopover => next_account_popover_focus(self.focus, dir),
                        ActiveModal::AreaPopover => {
                            next_area_popover_focus(self.focus, dir, self.routes.len())
                        }
                        ActiveModal::Settings => {
                            next_settings_focus(self.focus, dir, SECONDARY_PORTAL_LINKS.len())
                        }
                        ActiveModal::None => self.focus,
                    };
                    Task::none()
                }
                GamepadAction::Confirm => self.activate_focused_dashboard_element(),
                _ => Task::none(),
            };
        }

        match act {
            GamepadAction::Move(dir) => {
                let news_len = if self.active_news_tab == 0 {
                    self.news_items.len()
                } else {
                    self.topic_items.len()
                };
                let next = next_dashboard_focus(
                    self.focus,
                    dir,
                    PRIMARY_PORTAL_LINKS.len(),
                    news_len,
                    self.world_groups.len(),
                );
                self.focus = next;
                if let FocusId::NewsTab(tab) = next {
                    self.active_news_tab = tab.min(1);
                } else if let FocusId::WorldAreaTab(idx) = next {
                    if idx < self.world_groups.len() {
                        self.active_world_area_idx = idx;
                    }
                }
                Task::none()
            }
            GamepadAction::Confirm => self.activate_focused_dashboard_element(),
            GamepadAction::ShortcutX => self.update(UiMessage::ToggleAreaPopover),
            GamepadAction::ShortcutY => self.update(UiMessage::RefreshDashboardData),
            GamepadAction::BumperLeft => self.update(UiMessage::PrevBanner),
            GamepadAction::BumperRight => self.update(UiMessage::NextBanner),
            GamepadAction::Menu => self.update(UiMessage::ToggleSettingsModal),
            GamepadAction::Back => Task::none(),
        }
    }

    fn activate_focused_dashboard_element(&mut self) -> Task<UiMessage> {
        match self.focus {
            FocusId::TopPortal(idx) => {
                if let Some(&(_, url)) = PRIMARY_PORTAL_LINKS.get(idx) {
                    return self.update(UiMessage::OpenExternalUrl(url.to_string()));
                }
                Task::none()
            }
            FocusId::TopSettings => self.update(UiMessage::ToggleSettingsModal),
            FocusId::BannerCard => {
                if let Some(b) = self.banners.get(self.active_banner_idx) {
                    return self.update(UiMessage::OpenExternalUrl(b.link_url.clone()));
                }
                Task::none()
            }
            FocusId::NewsTab(tab) => self.update(UiMessage::SelectNewsTab(tab)),
            FocusId::NewsItem(idx) => {
                let list = if self.active_news_tab == 0 {
                    &self.news_items
                } else {
                    &self.topic_items
                };
                if let Some(item) = list.get(idx) {
                    return self.update(UiMessage::OpenExternalUrl(item.link_url.clone()));
                }
                Task::none()
            }
            FocusId::WorldAreaTab(idx) => self.update(UiMessage::SelectWorldAreaTab(idx)),
            FocusId::BottomAccount => self.update(UiMessage::ToggleAccountPopover),
            FocusId::BottomAreaSelector => self.update(UiMessage::ToggleAreaPopover),
            FocusId::BottomStartGame => self.update(UiMessage::StartGamePressed),

            // Modal elements
            FocusId::AccountLogoutConfirm => self.update(UiMessage::ConfirmLogout),
            FocusId::AccountPopoverClose | FocusId::SettingsClose => {
                self.update(UiMessage::CloseActiveModal)
            }
            FocusId::AreaOption(idx) => {
                if let Some(r) = self.routes.get(idx) {
                    return self
                        .update(UiMessage::SelectDataCenter(r.effective_area_id().to_string()));
                }
                Task::none()
            }
            FocusId::SettingsFastVerify => self.update(UiMessage::StartVerify {
                deep_and_repair: false,
            }),
            FocusId::SettingsDeepRepair => self.update(UiMessage::StartVerify {
                deep_and_repair: true,
            }),
            FocusId::SettingsToggleTheme => self.update(UiMessage::ToggleDarkMode),
            FocusId::SettingsSecondaryLink(idx) => {
                if let Some(&(_, url)) = SECONDARY_PORTAL_LINKS.get(idx) {
                    return self.update(UiMessage::OpenExternalUrl(url.to_string()));
                }
                Task::none()
            }
            _ => Task::none(),
        }
    }

    fn submit_local_login_form(&mut self) -> Task<UiMessage> {
        if self.local_submitting {
            return Task::none();
        }
        if let Some(pending) = self.local_secondary_pending.clone() {
            let mut otp = self.local_secret.clone();
            if otp.trim().is_empty() {
                otp.zeroize();
                self.local_error = "请输入叨鱼 6 位动态密码".to_string();
                return Task::none();
            }
            self.local_submitting = true;
            self.local_error.clear();
            return perform_blocking(
                move || {
                    let cas = SdoCasClient::new();
                    let res = cas
                        .complete_secondary_otp_step(&pending, otp.trim())
                        .map(|(_ticket, session)| LocalAuthStepResult::Authenticated(session));
                    otp.zeroize();
                    res
                },
                UiMessage::LocalLoginFinished,
            );
        }

        let mut account = self.local_account.trim().to_string();
        let mut secret = self.local_secret.clone();
        if account.is_empty() {
            secret.zeroize();
            self.local_error = "请输入盛趣通行证、手机号或邮箱".to_string();
            return Task::none();
        }
        if secret.trim().is_empty() {
            account.zeroize();
            secret.zeroize();
            self.local_error = "请输入 6 位叨鱼动态密码或静态密码".to_string();
            return Task::none();
        }

        let area_id = self.selected_area_id.clone();
        self.local_submitting = true;
        self.local_error.clear();

        perform_blocking(
            move || {
                let cas = SdoCasClient::new();
                let channel = classify_credential_channel(&secret);
                let res = match channel {
                    CredentialChannel::DaoyuOtp => cas
                        .login_with_daoyu_dynamic_code(Some(&account), secret.trim(), &area_id)
                        .map(|(_ticket, session)| LocalAuthStepResult::Authenticated(session)),
                    _ => match cas.submit_primary_password_step(&account, &secret, &area_id) {
                        Ok(PrimaryCredentialOutcome::Authenticated { session, .. }) => {
                            Ok(LocalAuthStepResult::Authenticated(session))
                        }
                        Ok(PrimaryCredentialOutcome::NeedSecondaryOtp { pending, prompt }) => {
                            Ok(LocalAuthStepResult::NeedSecondaryOtp { pending, prompt })
                        }
                        Err(e) => Err(e),
                    },
                };
                account.zeroize();
                secret.zeroize();
                res
            },
            UiMessage::LocalLoginFinished,
        )
    }

    fn start_verify_task(&mut self, deep_and_repair: bool) -> Task<UiMessage> {
        let Some(ref client_root) = self.client_root else {
            self.verify_banner = "未配置客户端目录，无法执行校验".to_string();
            return Task::none();
        };
        if matches!(
            self.action_state,
            BottomActionState::Updating { .. }
                | BottomActionState::Verifying { .. }
                | BottomActionState::Launching
        ) {
            return Task::none();
        }

        let root = client_root.clone();
        let label = if deep_and_repair {
            "正在执行全盘深度 MD5 校验与受损文件自动修复..."
        } else {
            "正在执行 2 秒快速元数据完整性校验..."
        };
        self.verify_banner = label.to_string();
        self.action_state = BottomActionState::Verifying {
            detail: label.to_string(),
        };

        perform_blocking(
            move || {
                let threads = thread::available_parallelism()
                    .map(|n| n.get())
                    .unwrap_or(4);
                let policy = IoSchedulePolicy::for_path(&root, threads);
                let mode = if deep_and_repair {
                    VerifyMode::Deep
                } else {
                    VerifyMode::Fast
                };
                let idx_path = default_verify_index_path(&root);
                let mut verify_index = VerifyIndex::load_from(&idx_path);
                let agent = build_patch_http_agent();
                let t0 = Instant::now();

                let (remote, report) =
                    verify_cn_client(&agent, &root, mode, &policy, &mut verify_index)?;
                let _ = verify_index.save_to(&idx_path);

                if report.is_clean() {
                    return Ok(format!(
                        "✓ 校验全部通过！共检查 {} 个文件（耗时 {:.2}s）",
                        report.total_files,
                        t0.elapsed().as_secs_f64()
                    ));
                }

                if deep_and_repair {
                    let fixed = repair_cn_damaged_files(
                        &agent,
                        &root,
                        &remote,
                        &report,
                        &policy,
                        &mut verify_index,
                        |_| {},
                    )?;
                    let _ = verify_index.save_to(&idx_path);
                    Ok(format!(
                        "✓ 已自动修复 {fixed} 个受损/缺失文件（总耗时 {:.1}s）",
                        t0.elapsed().as_secs_f64()
                    ))
                } else {
                    Err(format!(
                        "发现 {} 个异常文件，请点击右侧「深度全量校验与单文件修复」",
                        report.issues.len()
                    ))
                }
            },
            UiMessage::VerifyFinished,
        )
    }

    fn on_start_game_pressed(&mut self) -> Task<UiMessage> {
        if !self.selected_area_open() {
            return Task::none();
        }
        if !matches!(
            self.action_state,
            BottomActionState::Ready { .. } | BottomActionState::Error(_)
        ) {
            return Task::none();
        }
        let Some(saved) = self.saved_session.clone() else {
            self.screen = ScreenMode::Login;
            return Task::none();
        };

        self.action_state = BottomActionState::Launching;
        let area_id = self.selected_area_id.clone();

        perform_blocking(
            move || {
                let cas = SdoCasClient::new();
                cas.resume_saved_session(&saved, &area_id)
            },
            UiMessage::MintTicketAndExitFinished,
        )
    }

    fn ensure_active_banner_image_task(&self) -> Task<UiMessage> {
        if let Some(b) = self.banners.get(self.active_banner_idx) {
            if !self.banner_images.contains_key(&b.id) && !b.image_url.is_empty() {
                let banner_id = b.id;
                let url = b.image_url.clone();
                return perform_blocking(
                    move || {
                        let bytes = fetch_banner_image_bytes(&url);
                        (banner_id, bytes)
                    },
                    |(banner_id, bytes)| UiMessage::BannerImageLoaded { banner_id, bytes },
                );
            }
        }
        Task::none()
    }

    fn view(&self) -> Element<'_, UiMessage> {
        let p = self.palette();

        let content: Element<'_, UiMessage> = match self.screen {
            ScreenMode::Login => {
                let lan_ttl = self
                    .lan_handle
                    .as_ref()
                    .map(|h| {
                        h.ttl
                            .saturating_sub(h.started_at.elapsed())
                            .as_secs()
                    })
                    .unwrap_or(0);

                view_login(LoginViewProps {
                    palette: p,
                    focus: self.focus,
                    active_rail: self.active_rail,
                    area_name: self.selected_area_name(),
                    daoyu_qr_image: self.daoyu_qr_image.as_ref(),
                    daoyu_status_text: &self.daoyu_status_text,
                    daoyu_expired: self.daoyu_expired,
                    lan_qr_image: self.lan_qr_image.as_ref(),
                    lan_url: &self.lan_url,
                    lan_sas_code: self.lan_sas_code.as_deref(),
                    lan_stage_text: &self.lan_stage_text,
                    lan_ttl_secs: lan_ttl,
                    local_account: &self.local_account,
                    local_secret: &self.local_secret,
                    local_secondary_mode: self.local_secondary_pending.is_some(),
                    local_secondary_prompt: &self.local_secondary_prompt,
                    local_submitting: self.local_submitting,
                    local_error: &self.local_error,
                })
            }
            ScreenMode::Dashboard => {
                let active_banner_img = self
                    .banners
                    .get(self.active_banner_idx)
                    .and_then(|b| self.banner_images.get(&b.id));

                let account_masked = self
                    .saved_session
                    .as_ref()
                    .map(|s| s.account_masked.as_str())
                    .unwrap_or("未登录");

                let base_dashboard = column![
                    view_top_bar(p, self.focus, &self.version_label),
                    view_upper_content(DashboardUpperProps {
                        palette: p,
                        focus: self.focus,
                        banners: &self.banners,
                        active_banner_idx: self.active_banner_idx,
                        active_banner_image: active_banner_img,
                        active_news_tab: self.active_news_tab,
                        news_items: &self.news_items,
                        topic_items: &self.topic_items,
                        routes: &self.routes,
                        world_groups: &self.world_groups,
                        active_world_area_idx: self.active_world_area_idx,
                    }),
                    view_bottom_bar(BottomBarProps {
                        palette: p,
                        focus: self.focus,
                        account_masked,
                        selected_area_name: self.selected_area_name(),
                        selected_area_open: self.selected_area_open(),
                        action_state: &self.action_state,
                    }),
                ]
                .width(Length::Fill)
                .height(Length::Fill);

                match self.active_modal {
                    ActiveModal::None => base_dashboard.into(),
                    ActiveModal::AccountPopover => stack![
                        base_dashboard,
                        view_account_popover(p, self.focus, account_masked),
                    ]
                    .into(),
                    ActiveModal::AreaPopover => stack![
                        base_dashboard,
                        view_area_popover(p, self.focus, &self.routes, &self.selected_area_id),
                    ]
                    .into(),
                    ActiveModal::Settings => {
                        let busy = matches!(
                            self.action_state,
                            BottomActionState::Updating { .. }
                                | BottomActionState::Verifying { .. }
                                | BottomActionState::Launching
                        );
                        stack![
                            base_dashboard,
                            view_settings_modal(
                                p,
                                self.focus,
                                &self.storage_summary,
                                &self.verify_banner,
                                busy,
                            ),
                        ]
                        .into()
                    }
                }
            }
        };

        container(content)
            .width(Length::Fill)
            .height(Length::Fill)
            .style(app_root_style(p))
            .into()
    }
}

// ============================================================================
// Background Streams & Async Task Builders
// ============================================================================

struct StreamStopGuard(Arc<AtomicBool>);

impl Drop for StreamStopGuard {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

fn map_key_while_typing(key: Key, _modifiers: keyboard::Modifiers) -> Option<UiMessage> {
    match key {
        Key::Named(Named::Escape) => Some(UiMessage::Gamepad(GamepadAction::Back)),
        Key::Named(Named::ArrowUp) => Some(UiMessage::Gamepad(GamepadAction::Move(FocusDir::Up))),
        Key::Named(Named::ArrowDown) => {
            Some(UiMessage::Gamepad(GamepadAction::Move(FocusDir::Down)))
        }
        _ => None,
    }
}

fn map_key_navigation(key: Key, modifiers: keyboard::Modifiers) -> Option<UiMessage> {
    match key {
        Key::Named(Named::ArrowUp) => Some(UiMessage::Gamepad(GamepadAction::Move(FocusDir::Up))),
        Key::Named(Named::ArrowDown) => {
            Some(UiMessage::Gamepad(GamepadAction::Move(FocusDir::Down)))
        }
        Key::Named(Named::ArrowLeft) => {
            Some(UiMessage::Gamepad(GamepadAction::Move(FocusDir::Left)))
        }
        Key::Named(Named::ArrowRight) => {
            Some(UiMessage::Gamepad(GamepadAction::Move(FocusDir::Right)))
        }
        Key::Named(Named::Tab) => Some(UiMessage::Gamepad(GamepadAction::Move(
            if modifiers.shift() {
                FocusDir::Left
            } else {
                FocusDir::Right
            },
        ))),
        Key::Named(Named::Enter | Named::Space) => Some(UiMessage::Gamepad(GamepadAction::Confirm)),
        Key::Named(Named::Escape) => Some(UiMessage::Gamepad(GamepadAction::Back)),
        Key::Named(Named::PageUp) => Some(UiMessage::Gamepad(GamepadAction::BumperLeft)),
        Key::Named(Named::PageDown) => Some(UiMessage::Gamepad(GamepadAction::BumperRight)),
        Key::Named(Named::F1) => Some(UiMessage::Gamepad(GamepadAction::Menu)),
        Key::Character(ref c) => match c.as_str() {
            "x" | "X" => Some(UiMessage::Gamepad(GamepadAction::ShortcutX)),
            "y" | "Y" => Some(UiMessage::Gamepad(GamepadAction::ShortcutY)),
            "[" => Some(UiMessage::Gamepad(GamepadAction::BumperLeft)),
            "]" => Some(UiMessage::Gamepad(GamepadAction::BumperRight)),
            "m" | "M" => Some(UiMessage::Gamepad(GamepadAction::Menu)),
            _ => None,
        },
        _ => None,
    }
}

fn gamepad_and_tick_stream() -> impl iced::futures::Stream<Item = UiMessage> {
    iced::stream::channel(64, |mut output| async move {
        let stop_flag = Arc::new(AtomicBool::new(false));
        let stop_for_thread = Arc::clone(&stop_flag);
        let _guard = StreamStopGuard(stop_flag);

        thread::spawn(move || {
            let mut poller = GamepadPoller::new();
            let mut last_tick = Instant::now();
            while !stop_for_thread.load(Ordering::Relaxed) && !output.is_closed() {
                for act in poller.poll_actions() {
                    let _ = output.try_send(UiMessage::Gamepad(act));
                }
                let now = Instant::now();
                if now.duration_since(last_tick) >= Duration::from_millis(250) {
                    last_tick = now;
                    if let Err(e) = output.try_send(UiMessage::Tick250ms) {
                        if e.is_disconnected() {
                            break;
                        }
                    }
                }
                thread::sleep(Duration::from_millis(16));
            }
        });

        std::future::pending::<()>().await;
    })
}

/// Runs blocking I/O (`ureq` / disk verification) on a dedicated OS thread and delivers its result
/// asynchronously via a non-blocking `oneshot` channel so `iced`'s executor never stalls.
fn perform_blocking<T, F, M>(work: F, map: M) -> Task<UiMessage>
where
    T: Send + 'static,
    F: FnOnce() -> T + Send + 'static,
    M: Fn(T) -> UiMessage + Send + Sync + 'static,
{
    let (tx, rx) = iced::futures::channel::oneshot::channel::<T>();
    thread::spawn(move || {
        let _ = tx.send(work());
    });
    Task::future(async move {
        match rx.await {
            Ok(val) => map(val),
            Err(_) => UiMessage::Tick250ms,
        }
    })
}

fn spawn_bootstrap_task(client_root: Option<PathBuf>) -> Task<UiMessage> {
    perform_blocking(
        move || {
            let h_routes = thread::spawn(|| {
                let provider = CnSdoProvider;
                provider.fetch_data_centers()
            });
            let h_feed = thread::spawn(fetch_cn_launcher_feed);
            let h_plan = thread::spawn(move || match client_root {
                Some(root) => {
                    let agent = build_patch_http_agent();
                    check_cn_update_plan(&agent, &root)
                }
                None => Err("未配置客户端目录".to_string()),
            });

            let routes = h_routes
                .join()
                .unwrap_or_else(|_| Err("拉取大区列表线程异常".to_string()));
            let feed = h_feed
                .join()
                .unwrap_or_else(|_| Err("拉取资讯列表线程异常".to_string()));
            let update_plan = h_plan
                .join()
                .unwrap_or_else(|_| Err("检查补丁计划线程异常".to_string()));

            (routes, feed, update_plan)
        },
        |(routes, feed, update_plan)| UiMessage::BootstrapLoaded {
            routes,
            feed,
            update_plan,
        },
    )
}

fn spawn_daoyu_qr_task(area_id: String) -> Task<UiMessage> {
    perform_blocking(
        move || {
            let cas = SdoCasClient::new();
            cas.request_qr_login(&area_id)
        },
        UiMessage::DaoyuQrReady,
    )
}

fn parse_patch_progress_line(line: &str, prev_pct: f32) -> (f32, String) {
    let trimmed = line.trim();
    if trimmed.contains("正在获取盛趣版本中心") {
        return (4.0, "正在获取版本中心鉴权...".to_string());
    }
    if trimmed.contains("正在下载补丁包") {
        let short = trimmed
            .split("(暂存至")
            .next()
            .unwrap_or(trimmed)
            .trim()
            .to_string();
        return (12.0_f32.max(prev_pct), short);
    }
    // Match `[seq/total] 合并 game/sqpack/...`
    if let Some(rest) = trimmed.strip_prefix('[') {
        if let Some((ratio_part, tail)) = rest.split_once(']') {
            if let Some((a, b)) = ratio_part.split_once('/') {
                if let (Ok(seq), Ok(total)) = (a.trim().parse::<f32>(), b.trim().parse::<f32>()) {
                    if total > 0.0 {
                        let pct = (18.0 + (seq / total) * 81.0).clamp(prev_pct, 99.0);
                        let file_label = tail
                            .split('(')
                            .next()
                            .unwrap_or(tail)
                            .trim();
                        return (
                            pct,
                            format!("[{}/{}] {}", seq as usize, total as usize, file_label),
                        );
                    }
                }
            }
        }
    }
    (prev_pct, shorten_chars(trimmed, 36))
}

fn shorten_chars(s: &str, max_chars: usize) -> String {
    let count = s.chars().count();
    if count <= max_chars {
        return s.to_string();
    }
    let prefix: String = s.chars().take(max_chars.saturating_sub(1)).collect();
    format!("{prefix}…")
}

fn default_fallback_routes() -> Vec<DataCenterRoute> {
    [
        ("1", "陆行鸟"),
        ("6", "莫古力"),
        ("7", "猫小胖"),
        ("8", "豆豆柴"),
    ]
    .into_iter()
    .map(|(id, name)| DataCenterRoute {
        id: id.to_string(),
        name: name.to_string(),
        is_open: true,
        status_label: "同步中".to_string(),
        launch_params: Default::default(),
    })
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_patch_progress_ratios_and_clamps() {
        let (pct0, lbl0) =
            parse_patch_progress_line("  正在下载补丁包 Patch_7.58.zip (暂存至 /tmp)...", 2.0);
        assert!(pct0 >= 12.0);
        assert!(lbl0.contains("正在下载补丁包"));

        let (pct1, lbl1) = parse_patch_progress_line(
            "    [50/100] 合并 game/sqpack/ffxiv/040000.win32.dat0 (1024.0 MiB)...",
            pct0,
        );
        assert!(pct1 > 55.0 && pct1 < 65.0);
        assert_eq!(lbl1, "[50/100] 合并 game/sqpack/ffxiv/040000.win32.dat0");
    }

    #[test]
    fn ui_message_debug_redacts_secrets_and_omits_dc_travel() {
        let ticket = SensitiveTicket::new(
            "TOP_SECRET_GAME_TICKET".into(),
            "999888777".into(),
            "1".into(),
            "wa***@sdo.com".into(),
        );
        let sess = SavedAuthSession {
            tgt: "TOP_SECRET_TGT".into(),
            auto_login_session_key: "TOP_SECRET_AUTO_KEY".into(),
            guid: "guid123".into(),
            account_masked: "wa***@sdo.com".into(),
            updated_unix_sec: 1,
        };
        let msg = UiMessage::MintTicketAndExitFinished(Ok((ticket, sess)));
        let dbg_str = format!("{msg:?}");
        assert!(!dbg_str.contains("TOP_SECRET_GAME_TICKET"));
        assert!(!dbg_str.contains("999888777"));
        assert!(!dbg_str.contains("TOP_SECRET_TGT"));
        assert!(!dbg_str.contains("TOP_SECRET_AUTO_KEY"));

        for &(label, url) in PRIMARY_PORTAL_LINKS.iter().chain(SECONDARY_PORTAL_LINKS) {
            assert!(!label.contains("超域传送"));
            assert!(!url.contains("datacentertravel"));
        }
    }
}
