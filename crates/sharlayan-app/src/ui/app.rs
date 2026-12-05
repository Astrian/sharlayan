//! Stateful `iced 0.13` orchestration layer (`ui/app.rs`).
//!
//! Connects pure stateless views in `ui/views/*` with:
//! - First-run `Good-to-know` (`使用前须知`) persistence + `<5ms` read-only `m_def.jpg` background loader
//! - 60Hz `evdev` Xbox gamepad polling + 250ms UI timer (`Subscription::run`)
//! - Official Daoyu QR polling (`WaitingScan` -> `ScannedPendingConfirm` -> `Authenticated`)
//! - Ephemeral LAN Auth v2 HTTP listener (`QR` -> `4-digit SAS` -> `Phone Await` -> `Authenticated`)
//! - Handheld Virtual Keyboard Wizard (`Account` -> `Auto Daoyu Push` -> `Password/OTP` -> `Risk Control`)
//! - `Options (≡) 暂时跳过` unauthenticated Dashboard browse/update mode
//! - Single-use ticket minting right when `[A] 启动游戏` is pressed, handing off cleanly to the supervisor!

use std::collections::HashMap;
use std::env;
use std::net::{IpAddr, Ipv4Addr};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use iced::event::{self, Event};
use iced::keyboard::key::Named;
use iced::keyboard::{self, Key};
use iced::mouse;
use iced::touch;
use iced::widget::{column, container, image, stack, text_input};
use iced::{window, ContentFit, Element, Font, Length, Size, Subscription, Task, Theme};
use sharlayan_cn::auth::{
    LoginPollOutcome, PrimaryCredentialOutcome, PushLoginChallenge, QrLoginChallenge, SdoCasClient,
};
use sharlayan_cn::lan_bridge::CnLanAuthBackend;
use sharlayan_cn::news::{
    fetch_banner_image_bytes, fetch_cn_launcher_feed, load_or_fetch_launcher_background,
    CnAreaWorldGroup, CnBannerItem, CnNewsItem, BENTO_QUICK_LINKS, SECONDARY_PORTAL_LINKS,
};
use sharlayan_cn::updater::{
    build_patch_http_agent, check_cn_update_plan, default_verify_index_path,
    discover_cn_client_root, execute_cn_update_plan_with_stats, format_patch_apply_status,
    format_patch_download_status, is_valid_cn_client_root, read_local_binary_version_summary,
    repair_cn_damaged_files, verify_cn_client, PatchStageProgress, PatchUpdatePlan,
};
use sharlayan_cn::CnSdoProvider;
use sharlayan_core::browser::{open_external_url, open_steam_onscreen_keyboard};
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
    bottom_bar_trigger_jump, entry_focus_for_upper_tab, next_dashboard_focus, next_login_focus,
    DashboardFocusCtx, DashboardTab, FocusDir, FocusId, LocalWizardStep, LoginRailItem,
};
use crate::ui::gamepad::{GamepadAction, GamepadPoller};
use crate::ui::mica::{DashboardMicaSet, LoadedWallpaperMicaBundle, MicaWallpaperSource};
use crate::ui::qr_render::{
    render_carousel_banner_handle, render_daoyu_qr_handle, render_url_qr_handle,
};
use crate::ui::theme::{app_root_style, PaletteTokens, LOGICAL_HEIGHT, LOGICAL_WIDTH};
use crate::ui::views::bottom_bar::{
    view_bottom_bar, BottomActionState, BottomBarProps, DcOverallIndicator,
};
use crate::ui::views::dashboard::{view_upper_content, DashboardUpperProps};
use crate::ui::views::login::{
    view_good_to_know, view_login, GoodToKnowProps, LoginViewProps, LOGIN_WIZARD_INPUT_ID,
};
use crate::ui::views::{
    set_svg_raster_scale, LocalAccountStepOutcome, LocalPasswordStepOutcome, UiMessage,
};

/// Initial paths & overrides passed into a single GUI window session.
#[derive(Debug, Clone, Default)]
pub struct GuiLaunchConfig {
    pub explicit_game_dir: Option<PathBuf>,
    pub explicit_compat_data: Option<PathBuf>,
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
    GoodToKnow,
    Login,
    Dashboard,
}

enum LanGuiBridgeEvent {
    Ui(LanUiEvent),
    Finished(Result<LanV2SessionResult<(SensitiveTicket, SavedAuthSession)>, String>),
}

struct ActiveLanGuiHandle {
    cancel_flag: Arc<AtomicBool>,
    rx: mpsc::Receiver<LanGuiBridgeEvent>,
}

impl Drop for ActiveLanGuiHandle {
    fn drop(&mut self) {
        self.cancel_flag.store(true, Ordering::SeqCst);
    }
}

enum PatchWorkerMsg {
    Stage(PatchStageProgress),
    Finished(Result<(String, String), String>),
}

fn detect_system_cjk_sans_font() -> Font {
    let mut mi_sans_dirs = vec![
        PathBuf::from("/usr/local/share/fonts/MiSans"),
        PathBuf::from("/usr/share/fonts/MiSans"),
    ];
    if let Some(home) = env::var_os("HOME").map(PathBuf::from) {
        mi_sans_dirs.insert(0, home.join(".local/share/fonts/MiSans"));
    }
    for dir in mi_sans_dirs {
        if dir.exists() {
            return Font::with_name("MiSans");
        }
    }
    if Path::new("/usr/share/fonts/google-noto-sans-cjk-fonts").exists() {
        return Font::with_name("Noto Sans CJK SC");
    }
    if Path::new("/usr/share/fonts/wenquanyi/wqy-microhei").exists() {
        return Font::with_name("WenQuanYi Micro Hei");
    }
    Font::DEFAULT
}

const NOTO_SERIF_SC_BOLD_SUBSET: &[u8] =
    include_bytes!("../../assets/fonts/NotoSerifSC-Bold-Subset.ttf");
const SHARLAYAN_SANS_ITALIC_SUBSET: &[u8] =
    include_bytes!("../../assets/fonts/SharlayanSans-Italic-Subset.ttf");
const UNFOCUS_SENTINEL_ID: &str = "sharlayan-unfocus-sentinel";

fn unfocus_all_text_inputs() -> Task<UiMessage> {
    text_input::focus(text_input::Id::new(UNFOCUS_SENTINEL_ID))
}

fn focus_wizard_text_input() -> Task<UiMessage> {
    Task::batch([
        text_input::focus(text_input::Id::new(LOGIN_WIZARD_INPUT_ID)),
        text_input::move_cursor_to_end(text_input::Id::new(LOGIN_WIZARD_INPUT_ID)),
    ])
}

/// Runs a single GUI window instance and returns [`GuiExitDecision`] once closed or launching game.
pub fn run_gui_once(gui_cfg: GuiLaunchConfig) -> Result<GuiExitDecision, String> {
    let shared_decision = Arc::new(Mutex::new(GuiExitDecision::QuitLauncher));
    let decision_for_app = Arc::clone(&shared_decision);

    let win_settings = window::Settings {
        size: Size::new(LOGICAL_WIDTH, LOGICAL_HEIGHT),
        // Leave `min_size` unconstrained so HiDPI X11 (`gamescope` RandR) and `1280x720`/`800`
        // Steam containers are never forced into oversized `WM_NORMAL_HINTS` buffers; dynamic
        // `compute_canvas_window_scale` fits `960x540` proportionally to any viewport size.
        min_size: None,
        decorations: false,
        ..Default::default()
    };

    let base_sans_font = detect_system_cjk_sans_font();

    iced::application(
        SharlayanGuiApp::title,
        SharlayanGuiApp::update,
        SharlayanGuiApp::view,
    )
    .subscription(SharlayanGuiApp::subscription)
    .theme(SharlayanGuiApp::theme)
    .scale_factor(SharlayanGuiApp::scale_factor)
    .window(win_settings)
    .font(NOTO_SERIF_SC_BOLD_SUBSET)
    .font(SHARLAYAN_SANS_ITALIC_SUBSET)
    .default_font(base_sans_font)
    .run_with(move || SharlayanGuiApp::new(gui_cfg, decision_for_app, base_sans_font))
    .map_err(|e| format!("GUI 运行异常: {e}"))?;

    let mut guard = shared_decision
        .lock()
        .map_err(|_| "GUI 退出状态锁异常".to_string())?;
    Ok(std::mem::replace(&mut *guard, GuiExitDecision::QuitLauncher))
}

/// Computes `(application_scale_factor, effective_physical_scale)` so any physical window surface
/// (`1280x720`, `1280x800`, `1920x1080`, `2560x1600`, `3840x2160`) maps cleanly onto Sharlayan's
/// `960 × 540` (`LOGICAL_WIDTH × LOGICAL_HEIGHT`) Figma canvas while cancelling out arbitrary OS
/// DPI factors (`1.0x`, `1.75x`, `2.0x`, or `gamescope`'s `160x100mm` `3.0x` RandR EDID).
fn compute_canvas_window_scale(os_logical_size: Size, os_scale: f32) -> Option<(f64, f32)> {
    if !os_scale.is_finite()
        || os_scale <= 0.0
        || !os_logical_size.width.is_finite()
        || !os_logical_size.height.is_finite()
        || os_logical_size.width < 64.0
        || os_logical_size.height < 64.0
    {
        return None;
    }
    let scale_w = (os_logical_size.width as f64) / (LOGICAL_WIDTH as f64);
    let scale_h = (os_logical_size.height as f64) / (LOGICAL_HEIGHT as f64);
    let app_scale = scale_w.min(scale_h).clamp(0.25, 8.0);
    let effective_phys_scale = ((os_scale as f64) * app_scale) as f32;
    Some((app_scale, effective_phys_scale))
}

fn query_window_metrics_task(id: window::Id) -> Task<UiMessage> {
    window::get_size(id).then(move |os_logical_size| {
        window::get_scale_factor(id).map(move |os_scale| UiMessage::WindowMetricsDetected {
            os_logical_size,
            os_scale,
        })
    })
}

struct SharlayanGuiApp {
    decision_sink: Arc<Mutex<GuiExitDecision>>,
    window_scale: f64,
    logical_viewport: Size,
    scale_sync_ticks_remaining: u8,
    is_fullscreen: bool,
    base_sans_font: Font,
    launcher_cfg_path: Option<PathBuf>,
    launcher_cfg: LauncherConfig,
    session_path: Option<PathBuf>,
    saved_session: Option<SavedAuthSession>,
    client_root: Option<PathBuf>,
    lan_ip_override: Option<String>,
    storage_summary: String,
    m_def_bg_image: Option<image::Handle>,
    mica_wallpaper_src: Option<MicaWallpaperSource>,
    mica_dashboard_set: Option<DashboardMicaSet>,

    screen: ScreenMode,
    focus: FocusId,
    active_dashboard_tab: DashboardTab,

    // --- Shared Data Centers & Version ---
    routes: Vec<DataCenterRoute>,
    selected_area_id: String,
    version_label: String,
    binary_version_label: String,

    // --- Login State ---
    active_rail: LoginRailItem,

    daoyu_challenge: Option<QrLoginChallenge>,
    daoyu_qr_image: Option<image::Handle>,
    daoyu_scanned_pending_confirm: bool,
    daoyu_status_text: String,
    daoyu_expired: bool,
    daoyu_started_at: Option<Instant>,
    daoyu_last_poll: Instant,
    daoyu_poll_inflight: bool,

    lan_handle: Option<ActiveLanGuiHandle>,
    lan_qr_image: Option<image::Handle>,
    lan_sas_code: Option<String>,
    lan_sas_confirmed: bool,
    lan_error_or_expired: bool,
    lan_stage_text: String,

    wizard_step: LocalWizardStep,
    input_editing: bool,
    consecutive_input_lefts: usize,
    local_account: String,
    local_secret: String,
    local_push_challenge: Option<PushLoginChallenge>,
    local_push_started_at: Option<Instant>,
    local_push_last_poll: Instant,
    local_push_poll_inflight: bool,
    local_submitting: bool,
    local_error: String,

    // --- Main Dashboard State ---
    banners: Vec<CnBannerItem>,
    banner_images: HashMap<u64, image::Handle>,
    active_banner_idx: usize,
    news_items: Vec<CnNewsItem>,
    topic_items: Vec<CnNewsItem>,
    selected_news_idx: usize,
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
        base_sans_font: Font,
    ) -> (Self, Task<UiMessage>) {
        let launcher_cfg_path = LauncherConfig::default_path();
        let mut launcher_cfg = launcher_cfg_path
            .as_deref()
            .map(LauncherConfig::load_from)
            .unwrap_or_default();

        let env_steam_cd = env::var_os("STEAM_COMPAT_DATA_PATH").map(PathBuf::from);
        let client_root = discover_cn_client_root(
            gui_cfg.explicit_game_dir.as_deref(),
            gui_cfg.explicit_compat_data.as_deref(),
            launcher_cfg.game_root_path.as_deref(),
            launcher_cfg.compat_data_path.as_deref(),
            env_steam_cd.as_deref(),
        );

        let mut cfg_dirty = false;
        if let Some(ref cd) = gui_cfg.explicit_compat_data {
            if launcher_cfg.compat_data_path.as_ref() != Some(cd) {
                launcher_cfg.compat_data_path = Some(cd.clone());
                cfg_dirty = true;
            }
        }
        if let Some(ref root) = client_root {
            if (gui_cfg.explicit_game_dir.is_some()
                || gui_cfg.explicit_compat_data.is_some()
                || is_valid_cn_client_root(root))
                && launcher_cfg.game_root_path.as_ref() != Some(root)
            {
                launcher_cfg.game_root_path = Some(root.clone());
                cfg_dirty = true;
            }
        }
        if cfg_dirty {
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

        let mut version_label = "未检测到本地客户端".to_string();
        let mut binary_version_label = "未安装".to_string();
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
            if let Some((disp, full)) = read_local_binary_version_summary(root) {
                binary_version_label = disp;
                version_label = full;
            }
        }

        let has_session = saved_session.is_some();
        let (screen, initial_focus) = if !launcher_cfg.disclaimer_accepted {
            (ScreenMode::GoodToKnow, FocusId::DisclaimerAccept)
        } else if has_session {
            (ScreenMode::Dashboard, FocusId::BottomTab(DashboardTab::News))
        } else {
            (
                ScreenMode::Login,
                FocusId::LoginRail(LoginRailItem::DaoyuQr),
            )
        };

        let compat_for_bg = launcher_cfg.compat_data_path.clone();
        let wallpaper_key_for_bg = launcher_cfg.wallpaper_key.clone();

        let app = Self {
            decision_sink,
            window_scale: 1.0,
            logical_viewport: Size::new(LOGICAL_WIDTH, LOGICAL_HEIGHT),
            scale_sync_ticks_remaining: 8,
            is_fullscreen: true,
            base_sans_font,
            launcher_cfg_path,
            launcher_cfg,
            session_path,
            saved_session,
            client_root: client_root.clone(),
            lan_ip_override: gui_cfg.lan_ip_override,
            storage_summary,
            m_def_bg_image: None,
            mica_wallpaper_src: None,
            mica_dashboard_set: None,

            screen,
            focus: initial_focus,
            active_dashboard_tab: DashboardTab::News,

            routes: default_fallback_routes(),
            selected_area_id: selected_area_id.clone(),
            version_label,
            binary_version_label,

            active_rail: LoginRailItem::DaoyuQr,

            daoyu_challenge: None,
            daoyu_qr_image: None,
            daoyu_scanned_pending_confirm: false,
            daoyu_status_text: "正在获取二维码...".to_string(),
            daoyu_expired: false,
            daoyu_started_at: None,
            daoyu_last_poll: Instant::now(),
            daoyu_poll_inflight: false,

            lan_handle: None,
            lan_qr_image: None,
            lan_sas_code: None,
            lan_sas_confirmed: false,
            lan_error_or_expired: false,
            lan_stage_text: "正在开启局域网加密通道...".to_string(),

            wizard_step: LocalWizardStep::AccountInput,
            input_editing: false,
            consecutive_input_lefts: 0,
            local_account: String::new(),
            local_secret: String::new(),
            local_push_challenge: None,
            local_push_started_at: None,
            local_push_last_poll: Instant::now(),
            local_push_poll_inflight: false,
            local_submitting: false,
            local_error: String::new(),

            banners: Vec::new(),
            banner_images: HashMap::new(),
            active_banner_idx: 0,
            news_items: Vec::new(),
            topic_items: Vec::new(),
            selected_news_idx: 0,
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

        let mut tasks = vec![
            spawn_m_def_bg_task(client_root.clone(), compat_for_bg, wallpaper_key_for_bg),
            spawn_bootstrap_task(client_root),
        ];
        if screen == ScreenMode::Login {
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

    fn current_wizard_input_char_len(&self) -> usize {
        match self.wizard_step {
            LocalWizardStep::AccountInput => self.local_account.chars().count(),
            LocalWizardStep::PasswordInput => self.local_secret.chars().count(),
            LocalWizardStep::DaoyuPushConfirm | LocalWizardStep::BlockedRiskControl => 0,
        }
    }

    fn is_wizard_input_focusable(&self) -> bool {
        self.screen == ScreenMode::Login
            && self.active_rail == LoginRailItem::LocalHandheld
            && matches!(
                self.wizard_step,
                LocalWizardStep::AccountInput | LocalWizardStep::PasswordInput
            )
    }

    fn selected_route(&self) -> Option<&DataCenterRoute> {
        self.routes
            .iter()
            .find(|r| {
                r.effective_area_id() == self.selected_area_id || r.id == self.selected_area_id
            })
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

    fn can_launch_or_login(&self) -> bool {
        self.action_state
            .can_launch_or_login(self.saved_session.is_some(), self.selected_area_open())
    }

    fn dc_overall_indicator(&self) -> DcOverallIndicator {
        compute_dc_overall_indicator(&self.routes)
    }

    fn visible_news_total_count(&self) -> usize {
        self.news_items.len().min(7) + self.topic_items.len().min(4)
    }

    fn resolve_news_item_by_linear_idx(&self, linear_idx: usize) -> Option<&CnNewsItem> {
        let news_len = self.news_items.len().min(7);
        if linear_idx < news_len {
            self.news_items.get(linear_idx)
        } else {
            self.topic_items.get(linear_idx - news_len)
        }
    }

    fn dashboard_focus_ctx(&self) -> DashboardFocusCtx {
        let total_news = self.visible_news_total_count();
        let in_lower_half = total_news > 0 && self.selected_news_idx >= (total_news / 2).max(3);
        let area_tab_count = if !self.routes.is_empty() {
            self.routes.len()
        } else {
            self.world_groups.len()
        };
        let active_area_idx = if !self.routes.is_empty() {
            self.routes
                .iter()
                .position(|r| r.effective_area_id() == self.selected_area_id)
                .unwrap_or(0)
        } else {
            self.active_world_area_idx
        };
        DashboardFocusCtx {
            active_tab: self.active_dashboard_tab,
            is_logged_in: self.saved_session.is_some(),
            can_launch_action: self.can_launch_or_login(),
            quick_link_count: BENTO_QUICK_LINKS.len(),
            news_selected_in_lower_half: in_lower_half,
            area_tab_count,
            active_area_idx,
            secondary_link_count: SECONDARY_PORTAL_LINKS.len(),
        }
    }

    fn sanitize_dashboard_focus(&mut self) {
        if self.screen != ScreenMode::Dashboard {
            return;
        }
        let invalid_launch = self.focus == FocusId::BottomStartGame && !self.can_launch_or_login();
        let invalid_logout =
            self.focus == FocusId::SettingsLogout && self.saved_session.is_none();
        if invalid_launch || invalid_logout {
            self.focus = FocusId::BottomTab(self.active_dashboard_tab);
        }
        let total = self.visible_news_total_count();
        if total == 0 {
            self.selected_news_idx = 0;
        } else if self.selected_news_idx >= total {
            self.selected_news_idx = total - 1;
        }
    }

    fn switch_dashboard_tab(&mut self, new_tab: DashboardTab) {
        self.active_dashboard_tab = new_tab;
        if matches!(self.focus, FocusId::BottomTab(_)) {
            self.focus = FocusId::BottomTab(new_tab);
        } else if !self.focus.is_bottom_bar() {
            self.focus = entry_focus_for_upper_tab(self.dashboard_focus_ctx());
        }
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

    fn cancel_local_push_if_any(&mut self) {
        if let Some(ch) = self.local_push_challenge.take() {
            let area = self.selected_area_id.clone();
            thread::spawn(move || {
                let cas = SdoCasClient::new();
                cas.cancel_daoyu_push(&ch, &area);
            });
        }
        self.local_push_started_at = None;
        self.local_push_poll_inflight = false;
    }

    fn stop_lan_session(&mut self) {
        if let Some(handle) = self.lan_handle.take() {
            handle.cancel_flag.store(true, Ordering::SeqCst);
        }
        self.lan_qr_image = None;
        self.lan_sas_code = None;
        self.lan_sas_confirmed = false;
        self.lan_error_or_expired = false;
    }

    fn start_lan_session(&mut self) {
        self.stop_lan_session();

        let lan_ip = match self
            .lan_ip_override
            .clone()
            .or_else(|| detect_lan_ipv4().map(|ip| ip.to_string()))
        {
            Some(ip) => ip,
            None => {
                self.lan_error_or_expired = true;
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
                self.lan_qr_image = render_url_qr_handle(&ticket_meta.pairing_url).ok();
                self.lan_error_or_expired = self.lan_qr_image.is_none();
                self.lan_stage_text = "正在等待手机扫码连接...".to_string();
                self.lan_handle = Some(ActiveLanGuiHandle { cancel_flag, rx });

                thread::spawn(move || {
                    let res = session.wait();
                    let _ = tx.send(LanGuiBridgeEvent::Finished(res));
                });
            }
            Err(err) => {
                self.lan_error_or_expired = true;
                self.lan_stage_text = format!("开启局域网配对监听失败: {err}");
            }
        }
    }

    fn activate_login_rail(&mut self, item: LoginRailItem) -> Task<UiMessage> {
        self.input_editing = false;
        self.consecutive_input_lefts = 0;
        if self.active_rail == LoginRailItem::MobileBrowser && item != LoginRailItem::MobileBrowser
        {
            self.stop_lan_session();
        }
        if self.active_rail == LoginRailItem::LocalHandheld && item != LoginRailItem::LocalHandheld
        {
            self.cancel_local_push_if_any();
        }
        self.active_rail = item;

        match item {
            LoginRailItem::DaoyuQr => {
                if self.daoyu_challenge.is_none() || self.daoyu_expired {
                    self.daoyu_scanned_pending_confirm = false;
                    self.daoyu_expired = false;
                    self.daoyu_status_text = "正在获取二维码...".to_string();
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

    fn enter_login_screen(&mut self) -> Task<UiMessage> {
        self.screen = ScreenMode::Login;
        self.active_rail = LoginRailItem::DaoyuQr;
        self.focus = FocusId::LoginRail(LoginRailItem::DaoyuQr);
        self.input_editing = false;
        self.consecutive_input_lefts = 0;
        let mut tasks = vec![unfocus_all_text_inputs()];
        if self.daoyu_challenge.is_none() || self.daoyu_expired {
            self.daoyu_scanned_pending_confirm = false;
            self.daoyu_expired = false;
            self.daoyu_status_text = "正在获取二维码...".to_string();
            tasks.push(spawn_daoyu_qr_task(self.selected_area_id.clone()));
        }
        Task::batch(tasks)
    }

    fn complete_login_and_enter_dashboard(
        &mut self,
        session: SavedAuthSession,
    ) -> Task<UiMessage> {
        self.stop_lan_session();
        self.cancel_local_push_if_any();
        self.daoyu_challenge = None;
        self.daoyu_qr_image = None;
        self.daoyu_scanned_pending_confirm = false;
        self.wizard_step = LocalWizardStep::AccountInput;
        self.input_editing = false;
        self.consecutive_input_lefts = 0;
        self.local_account.zeroize();
        self.local_account.clear();
        self.local_secret.zeroize();
        self.local_secret.clear();
        self.local_error.clear();
        self.local_submitting = false;

        if let Some(ref sp) = self.session_path {
            let _ = session.save_private(sp);
        }
        self.saved_session = Some(session);
        self.screen = ScreenMode::Dashboard;
        self.focus = if self.can_launch_or_login() {
            FocusId::BottomStartGame
        } else {
            FocusId::BottomTab(self.active_dashboard_tab)
        };

        if matches!(self.action_state, BottomActionState::Error(_)) && self.client_root.is_some() {
            self.action_state = BottomActionState::CheckingVersion;
            self.sanitize_dashboard_focus();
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
        self.action_state = BottomActionState::CheckingVersion;
        self.sanitize_dashboard_focus();

        thread::spawn(move || {
            let threads = thread::available_parallelism()
                .map(|n| n.get())
                .unwrap_or(4);
            let policy = IoSchedulePolicy::for_path(&root, threads);
            let agent = build_patch_http_agent();
            let idx_path = default_verify_index_path(&root);
            let mut verify_index = VerifyIndex::load_from(&idx_path);
            let tx_stage = tx.clone();

            let res = execute_cn_update_plan_with_stats(
                &agent,
                &root,
                &plan,
                &policy,
                &mut verify_index,
                &mut |_| {},
                move |stage| {
                    let _ = tx_stage.send(PatchWorkerMsg::Stage(stage));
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
        let open_sub = window::open_events().map(UiMessage::WindowOpened);
        let resize_sub = window::resize_events().map(|(id, _)| UiMessage::QueryWindowScale(id));
        let event_sub = if self.input_editing && self.is_wizard_input_focusable() {
            event::listen_with(map_runtime_event_editing)
        } else if self.screen == ScreenMode::Login {
            event::listen_with(map_runtime_event_login_nav)
        } else {
            event::listen_with(map_runtime_event_dashboard_nav)
        };

        Subscription::batch([gamepad_sub, open_sub, resize_sub, event_sub])
    }

    fn update(&mut self, msg: UiMessage) -> Task<UiMessage> {
        match msg {
            UiMessage::Tick250ms => self.on_tick_250ms(),
            UiMessage::WindowOpened(id) => {
                self.scale_sync_ticks_remaining = 8;
                let metrics_task = query_window_metrics_task(id);
                if self.is_fullscreen {
                    Task::batch([
                        window::change_mode(id, window::Mode::Fullscreen),
                        metrics_task,
                    ])
                } else {
                    metrics_task
                }
            }
            UiMessage::QueryWindowScale(id) => {
                self.scale_sync_ticks_remaining = 6;
                query_window_metrics_task(id)
            }
            UiMessage::WindowMetricsDetected {
                os_logical_size,
                os_scale,
            } => {
                if let Some((app_scale, effective_phys_scale)) =
                    compute_canvas_window_scale(os_logical_size, os_scale)
                {
                    if (self.window_scale - app_scale).abs() > 1e-4 {
                        self.window_scale = app_scale;
                    }
                    let lw = ((os_logical_size.width as f64) / app_scale) as f32;
                    let lh = ((os_logical_size.height as f64) / app_scale) as f32;
                    self.logical_viewport = Size::new(lw, lh);
                    if let (Some(src), Some(cur_set)) =
                        (&self.mica_wallpaper_src, &self.mica_dashboard_set)
                    {
                        if (cur_set.viewport_w as f32 - lw).abs() > 2.0
                            || (cur_set.viewport_h as f32 - lh).abs() > 2.0
                        {
                            self.mica_dashboard_set = Some(src.bake_dashboard_set(lw, lh));
                        }
                    }
                    set_svg_raster_scale(effective_phys_scale);
                }
                Task::none()
            }
            UiMessage::ToggleFullscreen => {
                self.is_fullscreen = !self.is_fullscreen;
                self.scale_sync_ticks_remaining = 6;
                let target_mode = if self.is_fullscreen {
                    window::Mode::Fullscreen
                } else {
                    window::Mode::Windowed
                };
                window::get_latest().and_then(move |id| {
                    Task::batch([
                        window::toggle_decorations(id),
                        window::change_mode(id, target_mode),
                        query_window_metrics_task(id),
                    ])
                })
            }
            UiMessage::Gamepad(act) => self.on_gamepad_action(act),

            // --- First-Run Disclaimer ---
            UiMessage::AcceptDisclaimer => {
                self.launcher_cfg.disclaimer_accepted = true;
                if let Some(ref cp) = self.launcher_cfg_path {
                    let _ = self.launcher_cfg.save_to(cp);
                }
                if self.saved_session.is_some() {
                    self.screen = ScreenMode::Dashboard;
                    self.focus = if self.can_launch_or_login() {
                        FocusId::BottomStartGame
                    } else {
                        FocusId::BottomTab(self.active_dashboard_tab)
                    };
                    Task::none()
                } else {
                    self.enter_login_screen()
                }
            }

            // --- Login Actions ---
            UiMessage::SelectLoginRail(item) => {
                self.focus = FocusId::LoginRail(item);
                let rail_task = self.activate_login_rail(item);
                Task::batch([unfocus_all_text_inputs(), rail_task])
            }
            UiMessage::SkipLoginForNow => {
                self.stop_lan_session();
                self.cancel_local_push_if_any();
                self.input_editing = false;
                self.consecutive_input_lefts = 0;
                self.screen = ScreenMode::Dashboard;
                self.focus = if self.can_launch_or_login() {
                    FocusId::BottomStartGame
                } else {
                    FocusId::BottomTab(self.active_dashboard_tab)
                };
                unfocus_all_text_inputs()
            }
            UiMessage::RefreshDaoyuQr => {
                self.daoyu_scanned_pending_confirm = false;
                self.daoyu_expired = false;
                self.daoyu_challenge = None;
                self.daoyu_qr_image = None;
                self.daoyu_status_text = "正在获取二维码...".to_string();
                spawn_daoyu_qr_task(self.selected_area_id.clone())
            }
            UiMessage::RefreshLanQr => {
                self.start_lan_session();
                Task::none()
            }
            UiMessage::LocalAccountChanged(val) => {
                self.local_account = val;
                self.local_error.clear();
                self.consecutive_input_lefts = 0;
                Task::none()
            }
            UiMessage::LocalSecretChanged(val) => {
                self.local_secret.zeroize();
                self.local_secret = val;
                self.local_error.clear();
                self.consecutive_input_lefts = 0;
                Task::none()
            }
            UiMessage::FocusLocalInput => {
                self.focus = FocusId::LoginFormInput;
                self.input_editing = true;
                self.consecutive_input_lefts = 0;
                open_steam_onscreen_keyboard();
                focus_wizard_text_input()
            }
            UiMessage::PointerFocusedInput => {
                if self.is_wizard_input_focusable() {
                    self.focus = FocusId::LoginFormInput;
                    self.input_editing = true;
                    self.consecutive_input_lefts = 0;
                    open_steam_onscreen_keyboard();
                    return text_input::focus(text_input::Id::new(LOGIN_WIZARD_INPUT_ID));
                }
                Task::none()
            }
            UiMessage::PointerClickedOutsideInput => {
                self.input_editing = false;
                self.consecutive_input_lefts = 0;
                Task::none()
            }
            UiMessage::QuickTypeIntoInput(mut ch_str) => {
                if self.is_wizard_input_focusable()
                    && self.focus == FocusId::LoginFormInput
                    && !self.input_editing
                {
                    match self.wizard_step {
                        LocalWizardStep::AccountInput => self.local_account.push_str(&ch_str),
                        LocalWizardStep::PasswordInput => self.local_secret.push_str(&ch_str),
                        LocalWizardStep::DaoyuPushConfirm
                        | LocalWizardStep::BlockedRiskControl => {}
                    }
                    ch_str.zeroize();
                    self.local_error.clear();
                    self.input_editing = true;
                    self.consecutive_input_lefts = 0;
                    return focus_wizard_text_input();
                }
                ch_str.zeroize();
                Task::none()
            }
            UiMessage::CapturedArrowLeftInInput => {
                let char_len = self.current_wizard_input_char_len();
                if char_len == 0 || self.consecutive_input_lefts >= char_len {
                    self.input_editing = false;
                    self.consecutive_input_lefts = 0;
                    self.focus = FocusId::LoginRail(LoginRailItem::LocalHandheld);
                    return unfocus_all_text_inputs();
                }
                self.consecutive_input_lefts += 1;
                Task::none()
            }
            UiMessage::ExitInputEditingOrBack => {
                self.input_editing = false;
                self.consecutive_input_lefts = 0;
                let t_unfocus = unfocus_all_text_inputs();
                let t_back = self.on_gamepad_action(GamepadAction::Back);
                Task::batch([t_unfocus, t_back])
            }
            UiMessage::SwitchPushToPassword => {
                self.cancel_local_push_if_any();
                self.wizard_step = LocalWizardStep::PasswordInput;
                self.local_secret.zeroize();
                self.local_secret.clear();
                self.local_error.clear();
                self.focus = FocusId::LoginFormInput;
                self.input_editing = false;
                self.consecutive_input_lefts = 0;
                unfocus_all_text_inputs()
            }
            UiMessage::BackLoginStep => {
                self.cancel_local_push_if_any();
                self.local_error.clear();
                self.local_submitting = false;
                self.input_editing = false;
                self.consecutive_input_lefts = 0;
                match self.wizard_step {
                    LocalWizardStep::DaoyuPushConfirm | LocalWizardStep::PasswordInput => {
                        self.local_secret.zeroize();
                        self.local_secret.clear();
                        self.wizard_step = LocalWizardStep::AccountInput;
                        self.focus = FocusId::LoginFormInput;
                        unfocus_all_text_inputs()
                    }
                    LocalWizardStep::BlockedRiskControl => {
                        self.local_secret.zeroize();
                        self.local_secret.clear();
                        self.wizard_step = if self.local_account.trim().is_empty() {
                            LocalWizardStep::AccountInput
                        } else {
                            LocalWizardStep::PasswordInput
                        };
                        self.focus = FocusId::LoginFormInput;
                        unfocus_all_text_inputs()
                    }
                    LocalWizardStep::AccountInput => {
                        self.focus = FocusId::LoginRail(LoginRailItem::LocalHandheld);
                        unfocus_all_text_inputs()
                    }
                }
            }
            UiMessage::SubmitLocalForm => {
                self.input_editing = false;
                self.consecutive_input_lefts = 0;
                let submit_task = self.submit_local_wizard_step();
                self.focus = if self.local_submitting {
                    FocusId::LoginFormSubmit
                } else {
                    FocusId::LoginFormInput
                };
                Task::batch([unfocus_all_text_inputs(), submit_task])
            }

            // --- Dashboard Bento News, Links & Worlds ---
            UiMessage::OpenExternalUrl(url) => {
                let _ = open_external_url(&url);
                Task::none()
            }
            UiMessage::OpenActiveBanner => {
                if let Some(b) = self.banners.get(self.active_banner_idx) {
                    let _ = open_external_url(&b.link_url);
                }
                Task::none()
            }
            UiMessage::PrevBanner => {
                if !self.banners.is_empty() {
                    let len = self.banners.len();
                    self.active_banner_idx = (self.active_banner_idx + len - 1) % len;
                }
                self.ensure_active_banner_image_task()
            }
            UiMessage::NextBanner => {
                if !self.banners.is_empty() {
                    self.active_banner_idx = (self.active_banner_idx + 1) % self.banners.len();
                }
                self.ensure_active_banner_image_task()
            }
            UiMessage::StepSelectedNews(delta) => {
                let total = self.visible_news_total_count();
                if total > 0 {
                    let next = (self.selected_news_idx as isize + delta)
                        .clamp(0, total.saturating_sub(1) as isize)
                        as usize;
                    self.selected_news_idx = next;
                }
                Task::none()
            }
            UiMessage::HoverNewsCarousel => {
                if self.screen == ScreenMode::Dashboard
                    && self.active_dashboard_tab == DashboardTab::News
                {
                    self.focus = FocusId::NewsCarousel;
                }
                Task::none()
            }
            UiMessage::HoverQuickLinkCard => {
                if self.screen == ScreenMode::Dashboard
                    && self.active_dashboard_tab == DashboardTab::News
                    && !matches!(self.focus, FocusId::NewsQuickLink(_))
                {
                    self.focus = FocusId::NewsQuickLink(0);
                }
                Task::none()
            }
            UiMessage::HoverQuickLink(idx) => {
                if self.screen == ScreenMode::Dashboard
                    && self.active_dashboard_tab == DashboardTab::News
                {
                    self.focus = FocusId::NewsQuickLink(idx.min(BENTO_QUICK_LINKS.len().saturating_sub(1)));
                }
                Task::none()
            }
            UiMessage::HoverNewsRow(linear_idx) => {
                if self.screen == ScreenMode::Dashboard
                    && self.active_dashboard_tab == DashboardTab::News
                {
                    let total = self.visible_news_total_count();
                    if total > 0 {
                        self.selected_news_idx = linear_idx.min(total - 1);
                    }
                    self.focus = FocusId::NewsList;
                }
                Task::none()
            }
            UiMessage::SelectWorldAreaTab(idx) => {
                if idx < self.world_groups.len() {
                    self.active_world_area_idx = idx;
                    if let Some(grp) = self.world_groups.get(idx) {
                        if let Some(matched) = self
                            .routes
                            .iter()
                            .find(|r| r.name == grp.area_name)
                        {
                            let area_id = matched.effective_area_id().to_string();
                            return self.update(UiMessage::SelectDataCenter(area_id));
                        }
                    }
                }
                Task::none()
            }
            UiMessage::RefreshDashboardData => spawn_bootstrap_task(self.client_root.clone()),

            // --- Floating Bottom Bar (`72:419`) ---
            UiMessage::SelectDashboardTab(tab) => {
                self.switch_dashboard_tab(tab);
                Task::none()
            }
            UiMessage::PrevDashboardTab => {
                self.switch_dashboard_tab(self.active_dashboard_tab.prev());
                Task::none()
            }
            UiMessage::NextDashboardTab => {
                self.switch_dashboard_tab(self.active_dashboard_tab.next());
                Task::none()
            }
            UiMessage::QuitLauncherPressed => {
                self.stop_lan_session();
                self.cancel_local_push_if_any();
                if let Ok(mut guard) = self.decision_sink.lock() {
                    *guard = GuiExitDecision::QuitLauncher;
                }
                iced::exit()
            }
            UiMessage::ConfirmLogout => {
                if let Some(ref sp) = self.session_path {
                    let _ = SavedAuthSession::clear_private(sp);
                }
                self.saved_session = None;
                self.daoyu_challenge = None;
                self.daoyu_qr_image = None;
                self.enter_login_screen()
            }
            UiMessage::SelectDataCenter(area_id) => {
                self.selected_area_id = area_id.clone();
                self.launcher_cfg.selected_area_id = Some(area_id);
                if let Some(ref cp) = self.launcher_cfg_path {
                    let _ = self.launcher_cfg.save_to(cp);
                }
                self.sync_world_tab_to_selected_area();
                self.sanitize_dashboard_focus();
                Task::none()
            }
            UiMessage::StartGamePressed => self.on_start_game_pressed(),

            // --- Settings & Verify (`pref` tab) ---
            UiMessage::ToggleDarkMode => {
                self.launcher_cfg.dark_mode = !self.launcher_cfg.dark_mode;
                if let Some(ref cp) = self.launcher_cfg_path {
                    let _ = self.launcher_cfg.save_to(cp);
                }
                Task::none()
            }
            UiMessage::StartVerify { deep_and_repair } => self.start_verify_task(deep_and_repair),

            // --- Async Completions ---
            UiMessage::MDefBackgroundLoaded(opt_bundle) => {
                if let Some(bundle) = opt_bundle {
                    let bundle = *bundle;
                    self.m_def_bg_image = Some(image::Handle::from_bytes(bundle.raw_bytes));
                    let lw = self.logical_viewport.width;
                    let lh = self.logical_viewport.height;
                    let rebaked = if (lw - LOGICAL_WIDTH).abs() > 2.0
                        || (lh - LOGICAL_HEIGHT).abs() > 2.0
                    {
                        bundle.source.as_ref().map(|s| s.bake_dashboard_set(lw, lh))
                    } else {
                        bundle.initial_set
                    };
                    self.mica_wallpaper_src = bundle.source;
                    self.mica_dashboard_set = rebaked;
                }
                Task::none()
            }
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
                        if !plan.local_display_version.trim().is_empty() {
                            self.binary_version_label = plan.local_display_version.clone();
                        }
                        self.version_label = format!(
                            "{} ({})",
                            plan.local_display_version, plan.local_v3_version
                        );
                        if plan.is_up_to_date() {
                            if !matches!(self.action_state, BottomActionState::Verifying) {
                                let was_checking =
                                    matches!(self.action_state, BottomActionState::CheckingVersion);
                                self.action_state = BottomActionState::Ready;
                                if was_checking
                                    && self.screen == ScreenMode::Dashboard
                                    && self.can_launch_or_login()
                                    && self.focus == FocusId::BottomTab(DashboardTab::News)
                                {
                                    self.focus = FocusId::BottomStartGame;
                                }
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
                self.sanitize_dashboard_focus();
                self.ensure_active_banner_image_task()
            }
            UiMessage::BannerImageLoaded { banner_id, bytes } => {
                if let Ok(raw) = bytes {
                    let handle = render_carousel_banner_handle(&raw)
                        .unwrap_or_else(|| image::Handle::from_bytes(raw));
                    self.banner_images.insert(banner_id, handle);
                }
                Task::none()
            }
            UiMessage::DaoyuQrReady(res) => {
                match res {
                    Ok(challenge) => {
                        self.daoyu_qr_image = Some(render_daoyu_qr_handle(&challenge.bitmap));
                        self.daoyu_challenge = Some(challenge);
                        self.daoyu_scanned_pending_confirm = false;
                        self.daoyu_expired = false;
                        self.daoyu_started_at = Some(Instant::now());
                        self.daoyu_last_poll = Instant::now();
                        self.daoyu_poll_inflight = false;
                        self.daoyu_status_text.clear();
                    }
                    Err(err) => {
                        self.daoyu_scanned_pending_confirm = false;
                        self.daoyu_expired = true;
                        self.daoyu_status_text = format!("二维码获取失败: {}", clean_cas_user_error(&err));
                    }
                }
                Task::none()
            }
            UiMessage::DaoyuQrPolled(res) => {
                self.daoyu_poll_inflight = false;
                match res {
                    Ok(LoginPollOutcome::WaitingScan) => Task::none(),
                    Ok(LoginPollOutcome::ScannedPendingConfirm) => {
                        self.daoyu_scanned_pending_confirm = true;
                        Task::none()
                    }
                    Ok(LoginPollOutcome::Expired(msg)) => {
                        self.daoyu_scanned_pending_confirm = false;
                        self.daoyu_expired = true;
                        self.daoyu_challenge = None;
                        self.daoyu_status_text = format!("二维码已失效 ({})", clean_cas_user_error(&msg));
                        Task::none()
                    }
                    Ok(LoginPollOutcome::Authenticated { session, .. }) => {
                        self.complete_login_and_enter_dashboard(session)
                    }
                    Err(_) => Task::none(),
                }
            }
            UiMessage::LocalAccountStepFinished(res) => {
                self.local_submitting = false;
                match res {
                    Ok(LocalAccountStepOutcome::PushSent(challenge)) => {
                        self.local_push_challenge = Some(challenge);
                        self.local_push_started_at = Some(Instant::now());
                        self.local_push_last_poll = Instant::now();
                        self.local_push_poll_inflight = false;
                        self.wizard_step = LocalWizardStep::DaoyuPushConfirm;
                        self.local_error.clear();
                        if self.focus != FocusId::LoginRail(LoginRailItem::LocalHandheld) {
                            self.focus = FocusId::LoginFormSubmit;
                        }
                        Task::none()
                    }
                    Ok(LocalAccountStepOutcome::ProceedToPassword) => {
                        self.wizard_step = LocalWizardStep::PasswordInput;
                        self.local_secret.zeroize();
                        self.local_secret.clear();
                        self.local_error.clear();
                        self.focus = FocusId::LoginFormInput;
                        self.input_editing = false;
                        self.consecutive_input_lefts = 0;
                        unfocus_all_text_inputs()
                    }
                    Err(err) => {
                        self.local_error = clean_cas_user_error(&err);
                        Task::none()
                    }
                }
            }
            UiMessage::LocalPushPolled(res) => {
                self.local_push_poll_inflight = false;
                match res {
                    Ok(LoginPollOutcome::WaitingScan | LoginPollOutcome::ScannedPendingConfirm) => {
                        Task::none()
                    }
                    Ok(LoginPollOutcome::Authenticated { session, .. }) => {
                        self.complete_login_and_enter_dashboard(session)
                    }
                    Ok(LoginPollOutcome::Expired(_)) | Err(_) => {
                        self.local_push_challenge = None;
                        self.local_push_started_at = None;
                        if self.wizard_step == LocalWizardStep::DaoyuPushConfirm {
                            self.wizard_step = LocalWizardStep::PasswordInput;
                            self.focus = FocusId::LoginFormInput;
                            self.input_editing = false;
                            self.consecutive_input_lefts = 0;
                            return unfocus_all_text_inputs();
                        }
                        Task::none()
                    }
                }
            }
            UiMessage::LocalPasswordStepFinished(res) => {
                self.local_submitting = false;
                match res {
                    Ok(LocalPasswordStepOutcome::Authenticated(session)) => {
                        self.complete_login_and_enter_dashboard(session)
                    }
                    Ok(LocalPasswordStepOutcome::BlockedRiskControl) => {
                        self.local_secret.zeroize();
                        self.local_secret.clear();
                        self.local_error.clear();
                        self.wizard_step = LocalWizardStep::BlockedRiskControl;
                        self.focus = FocusId::LoginRail(LoginRailItem::LocalHandheld);
                        self.input_editing = false;
                        self.consecutive_input_lefts = 0;
                        unfocus_all_text_inputs()
                    }
                    Err(err) => {
                        self.local_secret.zeroize();
                        self.local_secret.clear();
                        self.local_error = clean_cas_user_error(&err);
                        self.focus = FocusId::LoginFormInput;
                        self.input_editing = false;
                        self.consecutive_input_lefts = 0;
                        unfocus_all_text_inputs()
                    }
                }
            }
            UiMessage::AutoPatchStage(stage) => {
                self.action_state = match stage {
                    PatchStageProgress::Preparing { .. } => BottomActionState::CheckingVersion,
                    PatchStageProgress::Downloading {
                        downloaded_bytes,
                        total_bytes,
                        bytes_per_sec,
                    } => {
                        let ratio = if total_bytes > 0 {
                            (downloaded_bytes as f64 / total_bytes as f64).clamp(0.0, 1.0) as f32
                        } else {
                            0.0
                        };
                        BottomActionState::Downloading {
                            ratio_0_to_1: ratio,
                            status_text: format_patch_download_status(
                                downloaded_bytes,
                                total_bytes,
                                bytes_per_sec,
                            ),
                        }
                    }
                    PatchStageProgress::Applying {
                        processed_bytes,
                        total_bytes,
                        files_done,
                        files_total,
                        bytes_per_sec,
                    } => {
                        let ratio = if total_bytes > 0 {
                            (processed_bytes as f64 / total_bytes as f64).clamp(0.0, 1.0) as f32
                        } else if files_total > 0 {
                            (files_done as f64 / files_total as f64).clamp(0.0, 1.0) as f32
                        } else {
                            0.0
                        };
                        BottomActionState::ApplyingPatch {
                            ratio_0_to_1: ratio,
                            status_text: format_patch_apply_status(
                                processed_bytes,
                                total_bytes,
                                files_done,
                                files_total,
                                bytes_per_sec,
                            ),
                        }
                    }
                };
                self.sanitize_dashboard_focus();
                Task::none()
            }
            UiMessage::AutoPatchFinished(res) => {
                self.patch_rx = None;
                match res {
                    Ok((disp, v3)) => {
                        self.binary_version_label = disp.clone();
                        self.version_label = format!("{disp} ({v3})");
                        self.action_state = BottomActionState::Ready;
                        if self.screen == ScreenMode::Dashboard && self.can_launch_or_login() {
                            self.focus = FocusId::BottomStartGame;
                        }
                    }
                    Err(err) => {
                        self.action_state = BottomActionState::Error(format!("更新中断: {err}"));
                    }
                }
                self.sanitize_dashboard_focus();
                Task::none()
            }
            UiMessage::VerifyFinished(res) => {
                match res {
                    Ok(summary) => {
                        self.verify_banner = summary;
                        self.action_state = BottomActionState::Ready;
                    }
                    Err(err) => {
                        self.verify_banner = format!("校验发现异常: {err}");
                        self.action_state = BottomActionState::Error(err);
                    }
                }
                self.sanitize_dashboard_focus();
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
                    if let Some(ref sp) = self.session_path {
                        let _ = SavedAuthSession::clear_private(sp);
                    }
                    self.saved_session = None;
                    self.daoyu_expired = false;
                    self.daoyu_status_text =
                        format!("登录态已过期 ({})", clean_cas_user_error(&err));
                    self.enter_login_screen()
                }
            },
        }
    }

    fn on_tick_250ms(&mut self) -> Task<UiMessage> {
        let mut tasks = Vec::new();
        let now = Instant::now();

        if self.scale_sync_ticks_remaining > 0 {
            self.scale_sync_ticks_remaining -= 1;
            tasks.push(window::get_latest().and_then(query_window_metrics_task));
        }

        // 1. Poll background auto-patch channel
        let mut patch_done: Option<Result<(String, String), String>> = None;
        let mut latest_patch_stage: Option<PatchStageProgress> = None;
        if let Some(ref rx) = self.patch_rx {
            while let Ok(msg) = rx.try_recv() {
                match msg {
                    PatchWorkerMsg::Stage(stage) => latest_patch_stage = Some(stage),
                    PatchWorkerMsg::Finished(res) => patch_done = Some(res),
                }
            }
        }
        if let Some(stage) = latest_patch_stage {
            tasks.push(self.update(UiMessage::AutoPatchStage(stage)));
        }
        if let Some(res) = patch_done {
            tasks.push(self.update(UiMessage::AutoPatchFinished(res)));
        }

        // 2. Login screen periodic logic (Daoyu QR poll, LAN v2 events, Local Push poll)
        if self.screen == ScreenMode::Login {
            // 2a. Daoyu QR poll
            if self.active_rail == LoginRailItem::DaoyuQr
                && !self.daoyu_expired
                && !self.daoyu_poll_inflight
            {
                if let Some(started) = self.daoyu_started_at {
                    if now.duration_since(started) >= Duration::from_secs(150) {
                        self.daoyu_scanned_pending_confirm = false;
                        self.daoyu_expired = true;
                        self.daoyu_challenge = None;
                        self.daoyu_status_text = "二维码已达 150 秒有效期".to_string();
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

            // 2b. Handheld Wizard Daoyu 1-tap Push poll
            if self.active_rail == LoginRailItem::LocalHandheld
                && self.wizard_step == LocalWizardStep::DaoyuPushConfirm
                && !self.local_push_poll_inflight
            {
                if let Some(started) = self.local_push_started_at {
                    if now.duration_since(started) >= Duration::from_secs(120) {
                        self.cancel_local_push_if_any();
                        self.wizard_step = LocalWizardStep::PasswordInput;
                        self.focus = FocusId::LoginFormInput;
                    }
                }
                if let Some(ref ch) = self.local_push_challenge {
                    if now.duration_since(self.local_push_last_poll) >= Duration::from_secs(2) {
                        self.local_push_last_poll = now;
                        self.local_push_poll_inflight = true;
                        let ch_clone = ch.clone();
                        let area = self.selected_area_id.clone();
                        tasks.push(perform_blocking(
                            move || {
                                let cas = SdoCasClient::new();
                                cas.poll_daoyu_push(&ch_clone, &area)
                            },
                            UiMessage::LocalPushPolled,
                        ));
                    }
                }
            }

            // 2c. Drain LAN Companion v2 events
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
                        self.lan_sas_confirmed = false;
                    }
                    LanGuiBridgeEvent::Ui(LanUiEvent::SasConfirmed) => {
                        self.lan_sas_confirmed = true;
                    }
                    LanGuiBridgeEvent::Ui(
                        LanUiEvent::PushTriggered { .. }
                        | LanUiEvent::FallbackToPassword { .. }
                        | LanUiEvent::NeedSecondaryOtp { .. }
                        | LanUiEvent::Authenticated { .. },
                    ) => {
                        self.lan_sas_confirmed = true;
                    }
                    LanGuiBridgeEvent::Finished(Ok(LanV2SessionResult::Authenticated((
                        _ticket,
                        session,
                    )))) => {
                        tasks.push(self.complete_login_and_enter_dashboard(session));
                    }
                    LanGuiBridgeEvent::Finished(Ok(LanV2SessionResult::TimedOut)) => {
                        self.stop_lan_session();
                        self.lan_error_or_expired = true;
                        self.lan_stage_text = "配对二维码已超时".to_string();
                    }
                    LanGuiBridgeEvent::Finished(Ok(LanV2SessionResult::Cancelled)) => {}
                    LanGuiBridgeEvent::Finished(Err(err)) => {
                        self.stop_lan_session();
                        self.lan_error_or_expired = true;
                        self.lan_stage_text = format!("局域网配对异常: {err}");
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
            ScreenMode::GoodToKnow => match act {
                GamepadAction::Confirm => self.update(UiMessage::AcceptDisclaimer),
                _ => Task::none(),
            },
            ScreenMode::Login => self.on_login_gamepad(act),
            ScreenMode::Dashboard => self.on_dashboard_gamepad(act),
        }
    }

    fn on_login_gamepad(&mut self, act: GamepadAction) -> Task<UiMessage> {
        match act {
            GamepadAction::Menu => self.update(UiMessage::SkipLoginForNow),
            GamepadAction::Move(dir) => {
                let next = next_login_focus(self.focus, dir, self.active_rail, self.wizard_step);
                self.focus = next;
                self.input_editing = false;
                self.consecutive_input_lefts = 0;
                let unfocus_task = unfocus_all_text_inputs();
                if let FocusId::LoginRail(target) = next {
                    if target != self.active_rail {
                        let rail_task = self.activate_login_rail(target);
                        return Task::batch([unfocus_task, rail_task]);
                    }
                }
                unfocus_task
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
                    if self.lan_error_or_expired || self.lan_handle.is_none() {
                        self.update(UiMessage::RefreshLanQr)
                    } else {
                        Task::none()
                    }
                }
                FocusId::LoginRail(LoginRailItem::LocalHandheld) => match self.wizard_step {
                    LocalWizardStep::AccountInput | LocalWizardStep::PasswordInput => {
                        self.focus = FocusId::LoginFormInput;
                        self.input_editing = false;
                        self.consecutive_input_lefts = 0;
                        unfocus_all_text_inputs()
                    }
                    LocalWizardStep::DaoyuPushConfirm => {
                        self.focus = FocusId::LoginFormSubmit;
                        self.input_editing = false;
                        unfocus_all_text_inputs()
                    }
                    LocalWizardStep::BlockedRiskControl => Task::none(),
                },
                FocusId::LoginFormInput => self.update(UiMessage::FocusLocalInput),
                FocusId::LoginFormSubmit => match self.wizard_step {
                    LocalWizardStep::DaoyuPushConfirm => {
                        self.update(UiMessage::SwitchPushToPassword)
                    }
                    LocalWizardStep::AccountInput | LocalWizardStep::PasswordInput => {
                        self.update(UiMessage::SubmitLocalForm)
                    }
                    LocalWizardStep::BlockedRiskControl => Task::none(),
                },
                _ => Task::none(),
            },
            GamepadAction::Back => match self.active_rail {
                LoginRailItem::DaoyuQr => {
                    if self.daoyu_scanned_pending_confirm || self.daoyu_expired {
                        self.update(UiMessage::RefreshDaoyuQr)
                    } else {
                        Task::none()
                    }
                }
                LoginRailItem::MobileBrowser => {
                    if self.lan_sas_code.is_some()
                        || self.lan_sas_confirmed
                        || self.lan_error_or_expired
                    {
                        self.update(UiMessage::RefreshLanQr)
                    } else {
                        Task::none()
                    }
                }
                LoginRailItem::LocalHandheld => {
                    self.input_editing = false;
                    self.consecutive_input_lefts = 0;
                    if self.wizard_step != LocalWizardStep::AccountInput {
                        self.update(UiMessage::BackLoginStep)
                    } else if !matches!(self.focus, FocusId::LoginRail(_)) {
                        self.focus = FocusId::LoginRail(LoginRailItem::LocalHandheld);
                        unfocus_all_text_inputs()
                    } else {
                        Task::none()
                    }
                }
            },
            _ => Task::none(),
        }
    }

    fn on_dashboard_gamepad(&mut self, act: GamepadAction) -> Task<UiMessage> {
        match act {
            GamepadAction::Move(dir) => {
                let next = next_dashboard_focus(self.focus, dir, self.dashboard_focus_ctx());
                self.focus = next;
                if let FocusId::WorldAreaTab(idx) = next {
                    if let Some(route) = self.routes.get(idx) {
                        let area_id = route.effective_area_id().to_string();
                        if area_id != self.selected_area_id {
                            return self.update(UiMessage::SelectDataCenter(area_id));
                        }
                    } else if idx < self.world_groups.len() {
                        self.active_world_area_idx = idx;
                    }
                }
                Task::none()
            }
            GamepadAction::RightStick(dir) => {
                if self.active_dashboard_tab == DashboardTab::News {
                    match (self.focus, dir) {
                        (FocusId::NewsCarousel, FocusDir::Left) => {
                            return self.update(UiMessage::PrevBanner);
                        }
                        (FocusId::NewsCarousel, FocusDir::Right) => {
                            return self.update(UiMessage::NextBanner);
                        }
                        (FocusId::NewsList, FocusDir::Up) => {
                            return self.update(UiMessage::StepSelectedNews(-1));
                        }
                        (FocusId::NewsList, FocusDir::Down) => {
                            return self.update(UiMessage::StepSelectedNews(1));
                        }
                        _ => {}
                    }
                }
                Task::none()
            }
            GamepadAction::Confirm => self.activate_focused_dashboard_element(),
            GamepadAction::BumperLeft => self.update(UiMessage::PrevDashboardTab),
            GamepadAction::BumperRight => self.update(UiMessage::NextDashboardTab),
            GamepadAction::TriggerLeft => {
                self.focus =
                    bottom_bar_trigger_jump(self.focus, true, self.can_launch_or_login());
                Task::none()
            }
            GamepadAction::TriggerRight => {
                self.focus =
                    bottom_bar_trigger_jump(self.focus, false, self.can_launch_or_login());
                Task::none()
            }
            GamepadAction::ShortcutX => {
                if self.active_dashboard_tab == DashboardTab::News {
                    self.update(UiMessage::NextBanner)
                } else {
                    Task::none()
                }
            }
            GamepadAction::ShortcutY => self.update(UiMessage::RefreshDashboardData),
            GamepadAction::Menu => self.update(UiMessage::SelectDashboardTab(DashboardTab::Pref)),
            GamepadAction::Back => Task::none(),
        }
    }

    fn activate_focused_dashboard_element(&mut self) -> Task<UiMessage> {
        match self.focus {
            FocusId::NewsCarousel => self.update(UiMessage::OpenActiveBanner),
            FocusId::NewsQuickLink(idx) => {
                if let Some(&(_, url)) = BENTO_QUICK_LINKS.get(idx) {
                    return self.update(UiMessage::OpenExternalUrl(url.to_string()));
                }
                Task::none()
            }
            FocusId::NewsList => {
                if let Some(item) = self
                    .resolve_news_item_by_linear_idx(self.selected_news_idx)
                    .cloned()
                {
                    return self.update(UiMessage::OpenExternalUrl(item.link_url));
                }
                Task::none()
            }
            FocusId::WorldAreaTab(idx) => {
                if let Some(r) = self.routes.get(idx) {
                    return self
                        .update(UiMessage::SelectDataCenter(r.effective_area_id().to_string()));
                }
                self.update(UiMessage::SelectWorldAreaTab(idx))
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
            FocusId::SettingsLogout => self.update(UiMessage::ConfirmLogout),
            FocusId::BottomQuit => self.update(UiMessage::QuitLauncherPressed),
            FocusId::BottomTab(tab) => self.update(UiMessage::SelectDashboardTab(tab)),
            FocusId::BottomStartGame => self.update(UiMessage::StartGamePressed),
            _ => Task::none(),
        }
    }

    fn submit_local_wizard_step(&mut self) -> Task<UiMessage> {
        if self.local_submitting {
            return Task::none();
        }

        match self.wizard_step {
            LocalWizardStep::AccountInput => {
                let mut account = self.local_account.trim().to_string();
                if account.is_empty() {
                    self.local_error = "请输入手机号、邮箱或个性账号".to_string();
                    return Task::none();
                }

                let area_id = self.selected_area_id.clone();
                self.local_submitting = true;
                self.local_error.clear();

                perform_blocking(
                    move || {
                        let cas = SdoCasClient::new();
                        let outcome = match cas.get_push_message_status(&account, &area_id) {
                            Ok(status) if status.can_push => {
                                match cas.request_daoyu_push(&account, &area_id) {
                                    Ok(ch) => Ok(LocalAccountStepOutcome::PushSent(ch)),
                                    Err(_) => Ok(LocalAccountStepOutcome::ProceedToPassword),
                                }
                            }
                            Ok(_) | Err(_) => Ok(LocalAccountStepOutcome::ProceedToPassword),
                        };
                        account.zeroize();
                        outcome
                    },
                    UiMessage::LocalAccountStepFinished,
                )
            }

            LocalWizardStep::PasswordInput => {
                let mut account = self.local_account.trim().to_string();
                let mut secret = self.local_secret.clone();
                if account.is_empty() {
                    secret.zeroize();
                    self.wizard_step = LocalWizardStep::AccountInput;
                    self.local_error = "请先输入盛趣通行证账号".to_string();
                    return Task::none();
                }
                if secret.trim().is_empty() {
                    account.zeroize();
                    secret.zeroize();
                    self.local_error = "请输入动态密码或静态密码".to_string();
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
                            CredentialChannel::DaoyuOtp => {
                                match cas.login_with_daoyu_dynamic_code(
                                    Some(&account),
                                    secret.trim(),
                                    &area_id,
                                ) {
                                    Ok((_ticket, session)) => {
                                        Ok(LocalPasswordStepOutcome::Authenticated(session))
                                    }
                                    Err(first_err) => {
                                        // Retry exact-case static password if user has a 6-char lowercase static password
                                        if secret.chars().any(|c| c.is_ascii_lowercase()) {
                                            classify_primary_password_attempt(
                                                &cas, &account, &secret, &area_id,
                                            )
                                        } else if is_cas_risk_control_error(&first_err) {
                                            Ok(LocalPasswordStepOutcome::BlockedRiskControl)
                                        } else {
                                            Err(first_err)
                                        }
                                    }
                                }
                            }
                            _ => classify_primary_password_attempt(
                                &cas, &account, &secret, &area_id,
                            ),
                        };
                        account.zeroize();
                        secret.zeroize();
                        res
                    },
                    UiMessage::LocalPasswordStepFinished,
                )
            }

            LocalWizardStep::DaoyuPushConfirm | LocalWizardStep::BlockedRiskControl => Task::none(),
        }
    }

    fn start_verify_task(&mut self, deep_and_repair: bool) -> Task<UiMessage> {
        let Some(ref client_root) = self.client_root else {
            self.verify_banner = "未配置客户端目录，无法执行校验".to_string();
            return Task::none();
        };
        if matches!(
            self.action_state,
            BottomActionState::Downloading { .. }
                | BottomActionState::ApplyingPatch { .. }
                | BottomActionState::Verifying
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
        self.action_state = BottomActionState::Verifying;
        self.sanitize_dashboard_focus();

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
        let Some(saved) = self.saved_session.clone() else {
            return self.enter_login_screen();
        };
        if !self.selected_area_open() {
            return Task::none();
        }
        if !matches!(
            self.action_state,
            BottomActionState::Ready | BottomActionState::Error(_)
        ) {
            return Task::none();
        }

        self.action_state = BottomActionState::Launching;
        self.sanitize_dashboard_focus();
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
            ScreenMode::GoodToKnow => view_good_to_know(GoodToKnowProps {
                palette: p,
                base_sans_font: self.base_sans_font,
                focus: self.focus,
                bg_image: self.m_def_bg_image.as_ref(),
            }),

            ScreenMode::Login => view_login(LoginViewProps {
                palette: p,
                base_sans_font: self.base_sans_font,
                focus: self.focus,
                active_rail: self.active_rail,
                bg_image: self.m_def_bg_image.as_ref(),
                daoyu_qr_image: self.daoyu_qr_image.as_ref(),
                daoyu_scanned_pending_confirm: self.daoyu_scanned_pending_confirm,
                daoyu_expired: self.daoyu_expired,
                daoyu_status_text: &self.daoyu_status_text,
                lan_qr_image: self.lan_qr_image.as_ref(),
                lan_sas_code: self.lan_sas_code.as_deref(),
                lan_sas_confirmed: self.lan_sas_confirmed,
                lan_error_or_expired: self.lan_error_or_expired,
                lan_stage_text: &self.lan_stage_text,
                wizard_step: self.wizard_step,
                local_account: &self.local_account,
                local_secret: &self.local_secret,
                local_submitting: self.local_submitting,
                local_error: &self.local_error,
            }),

            ScreenMode::Dashboard => {
                let active_banner_img = self
                    .banners
                    .get(self.active_banner_idx)
                    .and_then(|b| self.banner_images.get(&b.id));

                let is_logged_in = self.saved_session.is_some();
                let account_masked = self
                    .saved_session
                    .as_ref()
                    .map(|s| s.account_masked.as_str())
                    .unwrap_or("未登录");

                let busy = matches!(
                    self.action_state,
                    BottomActionState::CheckingVersion
                        | BottomActionState::Downloading { .. }
                        | BottomActionState::ApplyingPatch { .. }
                        | BottomActionState::Verifying
                        | BottomActionState::Launching
                );
                let error_banner = match self.action_state {
                    BottomActionState::Error(ref e) => Some(e.as_str()),
                    _ => None,
                };

                let foreground = column![
                    view_upper_content(DashboardUpperProps {
                        palette: p,
                        focus: self.focus,
                        active_tab: self.active_dashboard_tab,
                        version_label: &self.version_label,
                        binary_version_label: &self.binary_version_label,
                        mica_set: self.mica_dashboard_set.as_ref(),
                        banners: &self.banners,
                        active_banner_idx: self.active_banner_idx,
                        active_banner_image: active_banner_img,
                        news_items: &self.news_items,
                        topic_items: &self.topic_items,
                        selected_news_idx: self.selected_news_idx,
                        routes: &self.routes,
                        selected_area_id: &self.selected_area_id,
                        world_groups: &self.world_groups,
                        active_world_area_idx: self.active_world_area_idx,
                        is_logged_in,
                        account_masked,
                        storage_summary: &self.storage_summary,
                        verify_banner: &self.verify_banner,
                        verify_or_patch_busy: busy,
                        error_banner,
                    }),
                    view_bottom_bar(BottomBarProps {
                        palette: p,
                        focus: self.focus,
                        active_tab: self.active_dashboard_tab,
                        dc_indicator: self.dc_overall_indicator(),
                        is_logged_in,
                        account_masked,
                        selected_area_open: self.selected_area_open(),
                        action_state: &self.action_state,
                        bottom_bar_mica: self.mica_dashboard_set.as_ref().map(|m| &m.bottom_bar),
                    }),
                ]
                .spacing(0.0)
                .width(Length::Fill)
                .height(Length::Fill);

                if let Some(bg_handle) = self.m_def_bg_image.as_ref().filter(|_| !p.is_dark) {
                    stack![
                        image(bg_handle.clone())
                            .width(Length::Fill)
                            .height(Length::Fill)
                            .content_fit(ContentFit::Cover),
                        foreground,
                    ]
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .into()
                } else {
                    foreground.into()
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
// Helper Classifiers, Background Streams & Async Task Builders
// ============================================================================

fn classify_primary_password_attempt(
    cas: &SdoCasClient,
    account: &str,
    secret: &str,
    area_id: &str,
) -> Result<LocalPasswordStepOutcome, String> {
    match cas.submit_primary_password_step(account, secret, area_id) {
        Ok(PrimaryCredentialOutcome::Authenticated { session, .. }) => {
            Ok(LocalPasswordStepOutcome::Authenticated(session))
        }
        Ok(PrimaryCredentialOutcome::NeedSecondaryOtp { .. }) => {
            Ok(LocalPasswordStepOutcome::BlockedRiskControl)
        }
        Err(err) => {
            if is_cas_risk_control_error(&err) {
                Ok(LocalPasswordStepOutcome::BlockedRiskControl)
            } else {
                Err(err)
            }
        }
    }
}

fn is_cas_risk_control_error(err: &str) -> bool {
    const RISK_KEYWORDS: &[&str] = &[
        "额外安全校验",
        "二次验证",
        "登录保护",
        "风控",
        "异地",
        "行为异常",
        "滑块",
        "极验",
        "图形验证码",
        "短信验证",
        "手机验证",
        "安全验证",
    ];
    RISK_KEYWORDS.iter().any(|kw| err.contains(kw))
}

fn clean_cas_user_error(err: &str) -> String {
    err.split(" (code=")
        .next()
        .unwrap_or(err)
        .trim()
        .to_string()
}

struct StreamStopGuard(Arc<AtomicBool>);

impl Drop for StreamStopGuard {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

fn map_runtime_event_editing(
    event: Event,
    status: event::Status,
    _window: window::Id,
) -> Option<UiMessage> {
    match event {
        Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left))
        | Event::Touch(touch::Event::FingerPressed { .. })
            if status == event::Status::Ignored =>
        {
            Some(UiMessage::PointerClickedOutsideInput)
        }
        Event::Keyboard(keyboard::Event::KeyPressed { key, .. }) => match key {
            Key::Named(Named::Escape) => Some(UiMessage::ExitInputEditingOrBack),
            Key::Named(Named::ArrowLeft) if status == event::Status::Captured => {
                Some(UiMessage::CapturedArrowLeftInInput)
            }
            Key::Named(Named::ArrowLeft) if status == event::Status::Ignored => {
                Some(UiMessage::Gamepad(GamepadAction::Move(FocusDir::Left)))
            }
            Key::Named(Named::ArrowUp) if status == event::Status::Ignored => {
                Some(UiMessage::Gamepad(GamepadAction::Move(FocusDir::Up)))
            }
            Key::Named(Named::ArrowDown | Named::Tab) if status == event::Status::Ignored => {
                Some(UiMessage::Gamepad(GamepadAction::Move(FocusDir::Down)))
            }
            Key::Named(Named::F1) => Some(UiMessage::Gamepad(GamepadAction::Menu)),
            Key::Named(Named::F11) => Some(UiMessage::ToggleFullscreen),
            _ => None,
        },
        _ => None,
    }
}

fn map_runtime_event_login_nav(
    event: Event,
    status: event::Status,
    _window: window::Id,
) -> Option<UiMessage> {
    match event {
        Event::Touch(touch::Event::FingerPressed { position, .. })
            if (474.0..=839.0).contains(&position.x) && (116.0..=162.0).contains(&position.y) =>
        {
            Some(UiMessage::PointerFocusedInput)
        }
        Event::Keyboard(keyboard::Event::KeyPressed {
            key,
            modifiers,
            text,
            ..
        }) if status == event::Status::Ignored => match key {
            Key::Named(Named::ArrowUp) => {
                Some(UiMessage::Gamepad(GamepadAction::Move(FocusDir::Up)))
            }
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
            Key::Named(Named::Enter | Named::Space) => {
                Some(UiMessage::Gamepad(GamepadAction::Confirm))
            }
            Key::Named(Named::Escape) => Some(UiMessage::Gamepad(GamepadAction::Back)),
            Key::Named(Named::F1) => Some(UiMessage::Gamepad(GamepadAction::Menu)),
            Key::Named(Named::F11) => Some(UiMessage::ToggleFullscreen),
            _ if !modifiers.command() && !modifiers.control() && !modifiers.alt() => {
                let s = text?;
                let first = s.chars().next()?;
                if !first.is_control() {
                    Some(UiMessage::QuickTypeIntoInput(s.to_string()))
                } else {
                    None
                }
            }
            _ => None,
        },
        _ => None,
    }
}

fn map_runtime_event_dashboard_nav(
    event: Event,
    status: event::Status,
    _window: window::Id,
) -> Option<UiMessage> {
    if status != event::Status::Ignored {
        return None;
    }
    let Event::Keyboard(keyboard::Event::KeyPressed { key, modifiers, .. }) = event else {
        return None;
    };
    match key {
        Key::Named(Named::ArrowUp) => Some(UiMessage::Gamepad(if modifiers.shift() {
            GamepadAction::RightStick(FocusDir::Up)
        } else {
            GamepadAction::Move(FocusDir::Up)
        })),
        Key::Named(Named::ArrowDown) => Some(UiMessage::Gamepad(if modifiers.shift() {
            GamepadAction::RightStick(FocusDir::Down)
        } else {
            GamepadAction::Move(FocusDir::Down)
        })),
        Key::Named(Named::ArrowLeft) => Some(UiMessage::Gamepad(if modifiers.shift() {
            GamepadAction::RightStick(FocusDir::Left)
        } else {
            GamepadAction::Move(FocusDir::Left)
        })),
        Key::Named(Named::ArrowRight) => Some(UiMessage::Gamepad(if modifiers.shift() {
            GamepadAction::RightStick(FocusDir::Right)
        } else {
            GamepadAction::Move(FocusDir::Right)
        })),
        Key::Named(Named::Tab) => Some(UiMessage::Gamepad(GamepadAction::Move(
            if modifiers.shift() {
                FocusDir::Left
            } else {
                FocusDir::Right
            },
        ))),
        Key::Named(Named::Enter | Named::Space) => {
            Some(UiMessage::Gamepad(GamepadAction::Confirm))
        }
        Key::Named(Named::Escape) => Some(UiMessage::Gamepad(GamepadAction::Back)),
        Key::Named(Named::PageUp) => Some(UiMessage::Gamepad(GamepadAction::BumperLeft)),
        Key::Named(Named::PageDown) => Some(UiMessage::Gamepad(GamepadAction::BumperRight)),
        Key::Named(Named::Home) => Some(UiMessage::Gamepad(GamepadAction::TriggerLeft)),
        Key::Named(Named::End) => Some(UiMessage::Gamepad(GamepadAction::TriggerRight)),
        Key::Named(Named::F1) => Some(UiMessage::Gamepad(GamepadAction::Menu)),
        Key::Named(Named::F11) => Some(UiMessage::ToggleFullscreen),
        Key::Character(ref c) => match c.as_str() {
            "x" | "X" => Some(UiMessage::Gamepad(GamepadAction::ShortcutX)),
            "y" | "Y" => Some(UiMessage::Gamepad(GamepadAction::ShortcutY)),
            "[" => Some(UiMessage::Gamepad(GamepadAction::BumperLeft)),
            "]" => Some(UiMessage::Gamepad(GamepadAction::BumperRight)),
            "{" => Some(UiMessage::Gamepad(GamepadAction::TriggerLeft)),
            "}" => Some(UiMessage::Gamepad(GamepadAction::TriggerRight)),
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

fn spawn_m_def_bg_task(
    client_root: Option<PathBuf>,
    compat_data: Option<PathBuf>,
    wallpaper_key: Option<String>,
) -> Task<UiMessage> {
    perform_blocking(
        move || {
            let bytes = load_or_fetch_launcher_background(
                client_root.as_deref(),
                compat_data.as_deref(),
                wallpaper_key.as_deref(),
            )?;
            Some(Box::new(LoadedWallpaperMicaBundle::build(bytes)))
        },
        UiMessage::MDefBackgroundLoaded,
    )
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

fn compute_dc_overall_indicator(routes: &[DataCenterRoute]) -> DcOverallIndicator {
    if routes.is_empty() {
        return DcOverallIndicator::Green;
    }
    let open_count = routes.iter().filter(|r| r.is_open).count();
    if open_count == routes.len() {
        DcOverallIndicator::Green
    } else if open_count == 0 {
        DcOverallIndicator::Red
    } else {
        DcOverallIndicator::Yellow
    }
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
    fn computes_dc_overall_indicator_green_yellow_red() {
        let mut routes = default_fallback_routes();
        assert_eq!(compute_dc_overall_indicator(&routes), DcOverallIndicator::Green);

        routes[1].is_open = false;
        assert_eq!(
            compute_dc_overall_indicator(&routes),
            DcOverallIndicator::Yellow
        );

        for r in &mut routes {
            r.is_open = false;
        }
        assert_eq!(compute_dc_overall_indicator(&routes), DcOverallIndicator::Red);
    }

    #[test]
    fn classifies_risk_control_vs_regular_password_errors() {
        assert!(is_cas_risk_control_error("异地登录触发风控 (code=-105, type=1)"));
        assert!(is_cas_risk_control_error("需要图形验证码 (code=-101, type=1)"));
        assert!(!is_cas_risk_control_error("密码错误，请重新输入 (code=-10515003, type=1)"));
        assert_eq!(
            clean_cas_user_error("密码错误，请重新输入 (code=-10515003, type=1)"),
            "密码错误，请重新输入"
        );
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

        for &(label, url) in BENTO_QUICK_LINKS.iter().chain(SECONDARY_PORTAL_LINKS) {
            assert!(!label.contains("超域传送"));
            assert!(!url.contains("datacentertravel"));
        }
    }

    #[test]
    fn login_runtime_event_mappers_preserve_left_escape_and_touch_focus() {
        let win = window::Id::unique();

        // 1. Touch inside input box on Login immediately focuses input (`outline-2`)
        let touch_ev = Event::Touch(touch::Event::FingerPressed {
            id: touch::Finger(1),
            position: iced::Point::new(520.0, 136.0),
        });
        assert!(matches!(
            map_runtime_event_login_nav(touch_ev, event::Status::Captured, win),
            Some(UiMessage::PointerFocusedInput)
        ));

        // 2. ArrowLeft while editing (`Status::Captured` by text_input) emits CapturedArrowLeftInInput
        let left_ev = Event::Keyboard(keyboard::Event::KeyPressed {
            key: Key::Named(Named::ArrowLeft),
            modified_key: Key::Named(Named::ArrowLeft),
            physical_key: keyboard::key::Physical::Code(keyboard::key::Code::ArrowLeft),
            location: keyboard::Location::Standard,
            modifiers: keyboard::Modifiers::default(),
            text: None,
        });
        assert!(matches!(
            map_runtime_event_editing(left_ev.clone(), event::Status::Captured, win),
            Some(UiMessage::CapturedArrowLeftInInput)
        ));
        assert!(matches!(
            map_runtime_event_login_nav(left_ev, event::Status::Ignored, win),
            Some(UiMessage::Gamepad(GamepadAction::Move(FocusDir::Left)))
        ));

        // 3. Escape while editing (`Status::Captured`) still exits input editing cleanly
        let esc_ev = Event::Keyboard(keyboard::Event::KeyPressed {
            key: Key::Named(Named::Escape),
            modified_key: Key::Named(Named::Escape),
            physical_key: keyboard::key::Physical::Code(keyboard::key::Code::Escape),
            location: keyboard::Location::Standard,
            modifiers: keyboard::Modifiers::default(),
            text: None,
        });
        assert!(matches!(
            map_runtime_event_editing(esc_ev, event::Status::Captured, win),
            Some(UiMessage::ExitInputEditingOrBack)
        ));
    }

    #[test]
    fn adaptive_canvas_scale_cancels_gamescope_edid_and_fits_steam_containers() {
        // 1. ROG Ally X in `gamescope` Xwayland (`1920x1080` over `160x100mm` -> `os_scale = 3.0`):
        //    `os_logical_size` = `640x360`, so `app_scale` must be `2/3` (`0.6667`) -> `2.0x` net!
        let (app_scale, eff) =
            compute_canvas_window_scale(Size::new(640.0, 360.0), 3.0).expect("valid metrics");
        assert!((app_scale - (2.0 / 3.0)).abs() < 1e-5);
        assert!((eff - 2.0).abs() < 1e-5);

        // 2. ROG Ally X in `gamescope` with `WINIT_X11_SCALE_FACTOR=1` (`1920x1080 @ 1.0x`):
        let (app_scale, eff) =
            compute_canvas_window_scale(Size::new(1920.0, 1080.0), 1.0).expect("valid metrics");
        assert!((app_scale - 2.0).abs() < 1e-5);
        assert!((eff - 2.0).abs() < 1e-5);

        // 3. Steam Deck / Steam Non-Steam Default `1280x800` container (`os_scale = 2.0` -> `640x400`):
        //    `app_scale = 640 / 960 = 2/3`, `eff = 4/3 (1.3333)` -> `960x600` logical canvas (zero clip!)
        let (app_scale, eff) =
            compute_canvas_window_scale(Size::new(640.0, 400.0), 2.0).expect("valid metrics");
        assert!((app_scale - (2.0 / 3.0)).abs() < 1e-5);
        assert!((eff - (4.0 / 3.0)).abs() < 1e-5);

        // 4. KDE Wayland Desktop fractional scale `175%` (`1920x1080 / 1.75 = 1097.1428 x 617.1428`):
        //    Still locks cleanly to `eff = 2.0` (`960x540` exact Figma canvas!)
        let (app_scale, eff) = compute_canvas_window_scale(
            Size::new(1920.0 / 1.75, 1080.0 / 1.75),
            1.75,
        )
        .expect("valid metrics");
        assert!((app_scale - (2.0 / 1.75)).abs() < 1e-5);
        assert!((eff - 2.0).abs() < 1e-5);

        // 5. Reject degenerate `0x0` transient unmapped surfaces
        assert!(compute_canvas_window_scale(Size::new(0.0, 0.0), 1.0).is_none());
    }
}
