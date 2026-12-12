//! Stateful `iced 0.13` orchestration layer (`ui/app.rs`).
//!
//! Connects pure stateless views in `ui/views/*` with:
//! - First-run `Good-to-know` (`使用前须知`) persistence + `<5ms` read-only `m_def.jpg` background loader
//! - 60Hz `evdev` gamepad polling + 80ms UI timer (`Subscription::run`) for smooth Hold-to-Quit fill
//! - Official Daoyu QR polling (`WaitingScan` -> `ScannedPendingConfirm` -> `Authenticated`)
//! - Ephemeral LAN Auth v2 HTTP listener (`QR` -> `4-digit SAS` -> `Phone Await` -> `Authenticated`)
//! - Handheld Virtual Keyboard Wizard (`Account` -> `Auto Daoyu Push` -> `Password/OTP` -> `Risk Control`)
//! - `Options (≡) 暂时跳过` unauthenticated Dashboard browse/update mode
//! - 3-Tab Dashboard (`News` + `Progress bento`, Surge-style `SystemStat` matrix, 4-category `Pref` + overlays)
//! - Single-use ticket minting right when `[A] 启动游戏` is pressed, handing off cleanly to the supervisor!

use std::collections::HashMap;
use std::env;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::net::IpAddr;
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
use iced::widget::{column, container, image, scrollable, stack, text_input};
use iced::{window, ContentFit, Element, Font, Length, Size, Subscription, Task, Theme};
use rand::Rng;
use sharlayan_cn::auth::{
    is_cas_risk_control_error, LoginPollOutcome, PrimaryCredentialOutcome, PushLoginChallenge,
    QrLoginChallenge, SdoCasClient,
};
use sharlayan_cn::com_bridge::prepare_prefix_compat;
use sharlayan_cn::lan_bridge::CnLanAuthBackend;
use sharlayan_cn::news::{
    fetch_banner_image_bytes, fetch_cn_launcher_feed, load_or_fetch_launcher_background,
    load_or_fetch_m_def_background, load_or_fetch_wallpaper_item_bytes, wallpaper_key_for_item,
    CnAreaWorldGroup, CnBannerItem, CnNewsItem, BENTO_QUICK_LINKS,
};
use sharlayan_cn::updater::{
    bootstrap_sdo_runtime_components, build_patch_http_agent, check_cn_update_plan,
    default_verify_index_path, discover_cn_client_root, execute_cn_update_plan_with_control,
    install_cn_client_from_scratch, is_valid_cn_client_root, read_local_binary_version_summary,
    repair_cn_damaged_files, verify_cn_client, verify_cn_recent_unverified, DownloadControl,
    PatchStageProgress, PatchUpdatePlan,
};
use sharlayan_cn::CnSdoProvider;
use sharlayan_core::browser::{
    is_gamescope_compositor, open_external_url, open_steam_onscreen_keyboard,
    try_pick_directory_native,
};
use sharlayan_core::config::{
    AssetMergePreference, ControllerPromptStyle, LauncherConfig, SavedAuthSession,
};
use sharlayan_core::proton::{
    assemble_prefix_ff14_symlinks, default_sharlayan_prefix_dir, default_sharlayan_sdo_dir,
    discover_all_installed_protons, discover_proton_with_preference,
};
use sharlayan_core::region::{DataCenterRoute, RegionProvider, SensitiveTicket};
use sharlayan_core::steam_shortcut::{
    detect_steam_shortcut_status, graceful_shutdown_steam_and_wait,
    install_sharlayan_steam_shortcut, is_steam_client_running, relaunch_steam_background,
    SteamShortcutStatus,
};
use sharlayan_core::storage::{
    detect_storage_kind, discover_external_cn_game_dirs, discover_partition_volumes,
    format_free_space_gb, statvfs_free_bytes, IoSchedulePolicy, StorageKind,
};
use sharlayan_core::verify::{current_unix_timestamp_secs, VerifyIndex, VerifyMode};
use sharlayan_lan_auth::{
    classify_credential_channel, detect_lan_ipv4, CredentialChannel, EphemeralLanAuthV2Session,
    LanUiEvent, LanV2SessionResult, DEFAULT_PAIRING_TIMEOUT,
};
use zeroize::Zeroize;

use crate::self_update::{
    check_for_launcher_update, download_and_apply_self_update, has_embedded_release_signing_pubkey,
    ReleaseUpdateCandidate, UpdateCheckOutcome,
};
use crate::ui::focus::{
    bottom_bar_trigger_jump, entry_focus_for_upper_tab, next_dashboard_focus, next_login_focus,
    DashboardFocusCtx, DashboardTab, FocusDir, FocusId, LocalWizardStep, LoginRailItem,
};
use crate::ui::gamepad::{GamepadAction, GamepadPoller};
use crate::ui::mica::{DashboardMicaSet, LoadedWallpaperMicaBundle, MicaWallpaperSource};
use crate::ui::qr_render::{
    render_carousel_banner_handle, render_daoyu_qr_handle, render_url_qr_handle,
    render_wallpaper_thumb_handle,
};
use crate::ui::theme::{app_root_style, PaletteTokens, LOGICAL_HEIGHT, LOGICAL_WIDTH};
use crate::ui::views::bottom_bar::{
    view_bottom_bar, view_quit_hold_tooltip, BottomActionState, BottomBarProps, DcOverallIndicator,
};
use crate::ui::views::dashboard::{
    view_upper_content, DashboardUpperProps, NEWS_COMPACT_SCROLL_ID,
};
use crate::ui::views::login::{
    view_good_to_know, view_login, GoodToKnowProps, LoginViewProps, LOGIN_WIZARD_INPUT_ID,
};
use crate::ui::views::preferences::{
    pref_item_count_for_category, view_acknowledgements_modal, view_blocking_task_modal,
    view_custom_storage_path_modal, view_pref_context_menu_overlay, view_reinstall_confirm_modal,
    BlockingTaskModalProps, ContextMenuAction, PrefContextMenuItem, PrefContextMenuModal,
    PreferencesTabProps, ACKNOWLEDGEMENTS_SCROLL_ID, PREF_BODY_SCROLL_ID,
    PREF_CUSTOM_PATH_INPUT_ID, PREF_SPEED_LIMIT_INPUT_ID,
};
use crate::ui::views::{
    set_svg_raster_scale, LocalAccountStepOutcome, LocalPasswordStepOutcome, PrefCategory,
    PrefContextMenuKind, ProgressBentoState, ReinstallChallengeKey, UiMessage, VerifyTaskKind,
    EMBEDDED_STEAM_GRID_ARTWORK,
};

const QUIT_HOLD_DURATION: Duration = Duration::from_millis(900);

/// Keystroke coalescing window for `LauncherConfig::save_to` while the speed-limit field is edited.
///
/// Writing + `fsync` on every keystroke stalls the UI thread; the pending value is forced out as
/// soon as editing ends or the window exits, so the last keystroke is never dropped.
const CONFIG_SAVE_DEBOUNCE: Duration = Duration::from_millis(400);

/// Dirty/deadline state for the debounced config persistence.
#[derive(Debug, Default)]
struct ConfigSaveDebounce {
    dirty: bool,
    due_at: Option<Instant>,
}

impl ConfigSaveDebounce {
    fn mark_dirty(&mut self, now: Instant) {
        self.dirty = true;
        self.due_at = Some(now + CONFIG_SAVE_DEBOUNCE);
    }

    /// Returns `true` exactly once when a pending write has been quiet long enough.
    fn take_if_due(&mut self, now: Instant) -> bool {
        if self.dirty && self.due_at.is_some_and(|due| now >= due) {
            self.clear();
            return true;
        }
        false
    }

    /// Returns `true` exactly once when a write is pending, regardless of the deadline.
    fn take_pending(&mut self) -> bool {
        let had_pending = self.dirty;
        self.clear();
        had_pending
    }

    fn clear(&mut self) {
        self.dirty = false;
        self.due_at = None;
    }
}

/// Result of the off-thread storage scan (`/proc/mounts`, `statvfs`, external volume discovery).
#[derive(Debug, Clone, PartialEq, Eq)]
struct StorageTelemetry {
    display_label: String,
    free_space_footer: String,
    is_sdcard_target: bool,
}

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
    RestartLauncher {
        exec_path: PathBuf,
    },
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

enum MigrationWorkerMsg {
    Progress {
        copied_bytes: u64,
        total_bytes: u64,
        bytes_per_sec: f64,
    },
    Finished(Result<(PathBuf, String), String>),
}

enum SelfUpdateWorkerMsg {
    Progress {
        downloaded_bytes: u64,
        total_bytes: u64,
        bytes_per_sec: f64,
    },
    Finished(Result<PathBuf, String>),
}

/// Loads bundled static TrueType UI sans fonts (`usWeightClass = 400 / 700`, `glyf`) shipped
/// inside an AppImage (`$APPDIR/usr/share/fonts/...`) or next to the executable
/// (`../share/fonts/...`, `fonts/...`).
///
/// Prefers `Sharlayan UI Sans` (Allo Latin + Noto Sans SC CJK static synthesis), falling back to
/// plain `Noto Sans SC` when only the legacy directory is present.
fn load_bundled_cjk_sans_fonts() -> (Option<&'static str>, Vec<std::borrow::Cow<'static, [u8]>>) {
    const BUNDLED_FAMILIES: &[(&str, &str, &[&str])] = &[
        (
            "Sharlayan UI Sans",
            "SharlayanUISans",
            &["SharlayanUISans-Regular.ttf", "SharlayanUISans-Bold.ttf"],
        ),
        (
            "Noto Sans SC",
            "NotoSansSC",
            &["NotoSansSC-Regular.ttf", "NotoSansSC-Bold.ttf"],
        ),
    ];
    const MAX_FONT_BYTES: u64 = 20 * 1024 * 1024;

    let mut base_dirs: Vec<PathBuf> = Vec::new();
    if let Some(appdir) = env::var_os("APPDIR").filter(|v| !v.is_empty()) {
        base_dirs.push(PathBuf::from(appdir).join("usr/share/fonts"));
    }
    if let Ok(exe) = env::current_exe() {
        if let Some(exe_dir) = exe.parent() {
            base_dirs.push(exe_dir.join("../share/fonts"));
            base_dirs.push(exe_dir.join("fonts"));
        }
    }

    for &(family_name, subdir, files) in BUNDLED_FAMILIES {
        for base in &base_dirs {
            let dir = base.join(subdir);
            if !dir.is_dir() {
                continue;
            }
            let mut loaded = Vec::new();
            for name in files {
                let path = dir.join(name);
                if let Ok(meta) = fs::metadata(&path) {
                    if meta.is_file() && meta.len() > 0 && meta.len() <= MAX_FONT_BYTES {
                        if let Ok(bytes) = fs::read(&path) {
                            loaded.push(std::borrow::Cow::Owned(bytes));
                        }
                    }
                }
            }
            if !loaded.is_empty() {
                return (Some(family_name), loaded);
            }
        }
    }
    (None, Vec::new())
}

fn detect_system_cjk_sans_font(bundled_family: Option<&'static str>) -> Font {
    if let Some(family) = bundled_family {
        return Font::with_name(family);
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
struct UnfocusAllOperation;

impl<T> iced::advanced::widget::Operation<T> for UnfocusAllOperation {
    fn focusable(
        &mut self,
        state: &mut dyn iced::advanced::widget::operation::Focusable,
        _id: Option<&iced::advanced::widget::Id>,
    ) {
        if state.is_focused() {
            state.unfocus();
        }
    }

    fn container(
        &mut self,
        _id: Option<&iced::advanced::widget::Id>,
        _bounds: iced::Rectangle,
        operate_on_children: &mut dyn FnMut(&mut dyn iced::advanced::widget::Operation<T>),
    ) {
        operate_on_children(self);
    }
}

fn unfocus_all_text_inputs() -> Task<UiMessage> {
    iced::advanced::widget::operate(UnfocusAllOperation)
}

fn focus_wizard_text_input() -> Task<UiMessage> {
    Task::batch([
        text_input::focus(text_input::Id::new(LOGIN_WIZARD_INPUT_ID)),
        text_input::move_cursor_to_end(text_input::Id::new(LOGIN_WIZARD_INPUT_ID)),
    ])
}

fn focus_speed_limit_text_input() -> Task<UiMessage> {
    Task::batch([
        text_input::focus(text_input::Id::new(PREF_SPEED_LIMIT_INPUT_ID)),
        text_input::move_cursor_to_end(text_input::Id::new(PREF_SPEED_LIMIT_INPUT_ID)),
    ])
}

fn focus_custom_path_text_input() -> Task<UiMessage> {
    Task::batch([
        text_input::focus(text_input::Id::new(PREF_CUSTOM_PATH_INPUT_ID)),
        text_input::move_cursor_to_end(text_input::Id::new(PREF_CUSTOM_PATH_INPUT_ID)),
    ])
}

fn default_home_game_bin_path() -> PathBuf {
    env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".sharlayan/game_bin")
}

const SHARLAYAN_APP_ICON_SVG: &[u8] = include_bytes!("../../assets/icons/sharlayan.svg");

fn load_sharlayan_window_icon() -> Option<window::Icon> {
    const ICON_PX: u32 = 128;
    let tree =
        resvg::usvg::Tree::from_data(SHARLAYAN_APP_ICON_SVG, &resvg::usvg::Options::default())
            .ok()?;
    let size = tree.size();
    let mut pixmap = resvg::tiny_skia::Pixmap::new(ICON_PX, ICON_PX)?;
    let transform = resvg::tiny_skia::Transform::from_scale(
        ICON_PX as f32 / size.width().max(1.0),
        ICON_PX as f32 / size.height().max(1.0),
    );
    resvg::render(&tree, transform, &mut pixmap.as_mut());

    // Convert premultiplied RGBA from tiny-skia into straight RGBA for X11/Wayland window icons.
    let mut rgba = Vec::with_capacity((ICON_PX * ICON_PX * 4) as usize);
    for px in pixmap.pixels() {
        let c = px.demultiply();
        rgba.push(c.red());
        rgba.push(c.green());
        rgba.push(c.blue());
        rgba.push(c.alpha());
    }
    window::icon::from_rgba(rgba, ICON_PX, ICON_PX).ok()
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
        icon: load_sharlayan_window_icon(),
        platform_specific: window::settings::PlatformSpecific {
            application_id: "sharlayan".to_string(),
            ..Default::default()
        },
        ..Default::default()
    };

    let (bundled_sans_family, bundled_cjk_sans) = load_bundled_cjk_sans_fonts();
    let base_sans_font = detect_system_cjk_sans_font(bundled_sans_family);

    let mut app = iced::application(
        SharlayanGuiApp::title,
        SharlayanGuiApp::update,
        SharlayanGuiApp::view,
    )
    .subscription(SharlayanGuiApp::subscription)
    .theme(SharlayanGuiApp::theme)
    .scale_factor(SharlayanGuiApp::scale_factor)
    .window(win_settings)
    .font(NOTO_SERIF_SC_BOLD_SUBSET)
    .font(SHARLAYAN_SANS_ITALIC_SUBSET);
    for font_bytes in bundled_cjk_sans {
        app = app.font(font_bytes);
    }
    app.default_font(base_sans_font)
        .run_with(move || SharlayanGuiApp::new(gui_cfg, decision_for_app, base_sans_font))
        .map_err(|e| format!("GUI 运行异常: {e}"))?;

    let mut guard = shared_decision
        .lock()
        .map_err(|_| "GUI 退出状态锁异常".to_string())?;
    Ok(std::mem::replace(
        &mut *guard,
        GuiExitDecision::QuitLauncher,
    ))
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
    m_def_bg_image: Option<image::Handle>,
    /// Official default silver-mist `m_def.jpg` backdrop pinned to the pre-login screens
    /// (`使用前须知` / `登录`), so they never follow `LauncherConfig::wallpaper_key`.
    login_bg_image: Option<image::Handle>,
    mica_wallpaper_src: Option<MicaWallpaperSource>,
    mica_dashboard_set: Option<DashboardMicaSet>,
    mica_bake_gen: u64,

    screen: ScreenMode,
    focus: FocusId,
    active_dashboard_tab: DashboardTab,

    // --- Hold-to-Quit State (`147:2887`) ---
    quit_hovered: bool,
    quit_hold_started_at: Option<Instant>,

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
    daoyu_qr_gen: u64,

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
    local_push_gen: u64,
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

    action_state: BottomActionState,
    progress_bento: ProgressBentoState,
    pending_update_plan: Option<PatchUpdatePlan>,
    patch_rx: Option<mpsc::Receiver<PatchWorkerMsg>>,
    download_control: DownloadControl,
    patch_is_install: bool,
    last_patch_ratio: f32,
    last_patch_bytes: (u64, u64),
    last_stage_was_applying: bool,
    verify_banner: String,

    // --- 4-Category Preferences & Modal Overlays (`165:5006`) ---
    active_pref_cat: PrefCategory,
    pref_context_menu: Option<PrefContextMenuModal>,
    reinstall_modal: Option<([ReinstallChallengeKey; 5], usize)>,
    custom_path_modal: Option<String>,
    acknowledgements_modal: bool,
    speed_limit_input: String,
    speed_limit_editing: bool,
    config_save_debounce: ConfigSaveDebounce,
    storage_display_label: String,
    storage_free_space_footer: String,
    storage_migrating: bool,
    migration_rx: Option<mpsc::Receiver<MigrationWorkerMsg>>,
    migration_progress: Option<(f32, String, String)>,
    migration_target_display: String,
    is_sdcard_target: bool,
    proton_repairing: bool,
    verify_running: bool,
    verify_task_kind: VerifyTaskKind,
    steam_shortcut_status: SteamShortcutStatus,
    steam_shortcut_busy: bool,
    self_update_checking: bool,
    self_update_applying: bool,
    self_update_rx: Option<mpsc::Receiver<SelfUpdateWorkerMsg>>,
    self_update_progress: Option<(f32, String, String)>,
    self_update_checked_once: bool,
    available_self_update: Option<ReleaseUpdateCandidate>,
    modal_pulse_tick: u32,
    wallpaper_items: Vec<CnBannerItem>,
    wallpaper_thumbs: [Option<image::Handle>; 8],
    selected_wallpaper_slot: usize,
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
        if launcher_cfg.controller_prompt_style.is_none() {
            launcher_cfg.controller_prompt_style =
                Some(ControllerPromptStyle::detect_default_for_host());
            cfg_dirty = true;
        }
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
        let has_installed_client = client_root.as_deref().is_some_and(is_valid_cn_client_root);
        if let Some(ref root) = client_root {
            if let Some((disp, full)) = read_local_binary_version_summary(root) {
                binary_version_label = disp;
                version_label = full;
            }
        }

        let has_session = saved_session.is_some();
        let (screen, initial_focus) = if !launcher_cfg.disclaimer_accepted {
            (ScreenMode::GoodToKnow, FocusId::DisclaimerAccept)
        } else if has_session {
            (
                ScreenMode::Dashboard,
                FocusId::BottomTab(DashboardTab::News),
            )
        } else {
            (
                ScreenMode::Login,
                FocusId::LoginRail(LoginRailItem::DaoyuQr),
            )
        };

        let compat_for_bg = launcher_cfg.compat_data_path.clone();
        let wallpaper_key_for_bg = launcher_cfg.wallpaper_key.clone();
        let speed_limit_input = if launcher_cfg.download_speed_limit_kbps == 0 {
            String::new()
        } else {
            launcher_cfg.download_speed_limit_kbps.to_string()
        };

        let (initial_action, initial_bento) = if has_installed_client {
            (
                BottomActionState::CheckingVersion,
                ProgressBentoState::Hidden,
            )
        } else {
            (
                BottomActionState::AwaitInstall,
                ProgressBentoState::AwaitDownload,
            )
        };

        let mut app = Self {
            decision_sink,
            window_scale: 1.0,
            logical_viewport: Size::new(LOGICAL_WIDTH, LOGICAL_HEIGHT),
            scale_sync_ticks_remaining: 16,
            is_fullscreen: true,
            base_sans_font,
            launcher_cfg_path,
            launcher_cfg,
            session_path,
            saved_session,
            client_root: client_root.clone(),
            lan_ip_override: gui_cfg.lan_ip_override,
            m_def_bg_image: None,
            login_bg_image: None,
            mica_wallpaper_src: None,
            mica_dashboard_set: None,
            mica_bake_gen: 0,

            screen,
            focus: initial_focus,
            active_dashboard_tab: DashboardTab::News,

            quit_hovered: false,
            quit_hold_started_at: None,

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
            daoyu_qr_gen: 0,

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
            local_push_gen: 0,
            local_submitting: false,
            local_error: String::new(),

            banners: Vec::new(),
            banner_images: HashMap::new(),
            active_banner_idx: 0,
            news_items: Vec::new(),
            topic_items: Vec::new(),
            selected_news_idx: 0,
            world_groups: Vec::new(),

            action_state: initial_action,
            progress_bento: initial_bento,
            pending_update_plan: None,
            patch_rx: None,
            download_control: DownloadControl::new(speed_limit_input.parse::<u64>().unwrap_or(0)),
            patch_is_install: false,
            last_patch_ratio: 0.0,
            last_patch_bytes: (0, 0),
            last_stage_was_applying: false,
            verify_banner: String::new(),

            active_pref_cat: PrefCategory::GameAndEnv,
            pref_context_menu: None,
            reinstall_modal: None,
            custom_path_modal: None,
            acknowledgements_modal: false,
            speed_limit_input,
            speed_limit_editing: false,
            config_save_debounce: ConfigSaveDebounce::default(),
            storage_display_label: "正在检测…".to_string(),
            storage_free_space_footer: "正在检测可用空间…".to_string(),
            storage_migrating: false,
            migration_rx: None,
            migration_progress: None,
            migration_target_display: String::new(),
            is_sdcard_target: false,
            proton_repairing: false,
            verify_running: false,
            verify_task_kind: VerifyTaskKind::FastCheck,
            steam_shortcut_status: SteamShortcutStatus::NoSteamUserdata,
            steam_shortcut_busy: false,
            self_update_checking: false,
            self_update_applying: false,
            self_update_rx: None,
            self_update_progress: None,
            self_update_checked_once: false,
            available_self_update: None,
            modal_pulse_tick: 0,
            wallpaper_items: Vec::new(),
            wallpaper_thumbs: std::array::from_fn(|_| None),
            selected_wallpaper_slot: 0,
        };
        let storage_telemetry_task = app.spawn_storage_telemetry_task();
        let steam_shortcut_telemetry_task = app.spawn_steam_shortcut_telemetry_task(false);

        let auto_check_on_boot = app.launcher_cfg.auto_check_launcher_update;
        let initial_viewport = app.logical_viewport;
        let mut tasks = vec![
            spawn_m_def_bg_task(
                client_root.clone(),
                compat_for_bg.clone(),
                wallpaper_key_for_bg.clone(),
                initial_viewport,
            ),
            spawn_login_bg_task(client_root.clone(), compat_for_bg.clone()),
            spawn_bootstrap_task(client_root.filter(|p| is_valid_cn_client_root(p))),
            storage_telemetry_task,
            steam_shortcut_telemetry_task,
        ];
        if auto_check_on_boot {
            app.self_update_checking = true;
            tasks.push(perform_blocking(check_for_launcher_update, |res| {
                UiMessage::LauncherUpdateChecked { res, manual: false }
            }));
        }
        // Ensure slot 0 (`m_def.jpg`) thumbnail loads even if startup wallpaper is a custom `bg*` key
        if wallpaper_key_for_bg
            .as_deref()
            .is_some_and(|k| !k.trim().is_empty() && !k.eq_ignore_ascii_case("default"))
        {
            tasks.push(spawn_default_m_def_thumb_task(
                app.client_root.clone(),
                compat_for_bg,
            ));
        }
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

    fn controller_style(&self) -> ControllerPromptStyle {
        self.launcher_cfg.effective_controller_style()
    }

    fn save_config(&self) {
        if let Some(ref cp) = self.launcher_cfg_path {
            let _ = self.launcher_cfg.save_to(cp);
        }
    }

    fn effective_storage_path(&self) -> PathBuf {
        self.client_root
            .clone()
            .or_else(|| self.launcher_cfg.game_root_path.clone())
            .unwrap_or_else(default_home_game_bin_path)
    }

    /// Spawns the `/proc/mounts` + `statvfs` + external volume scan on a dedicated OS thread so the
    /// first frame never waits for disk probing.
    fn spawn_storage_telemetry_task(&self) -> Task<UiMessage> {
        let target = self.effective_storage_path();
        perform_blocking(
            move || Self::compute_storage_telemetry(&target),
            |telemetry| UiMessage::StorageTelemetryLoaded {
                display_label: telemetry.display_label,
                free_space_footer: telemetry.free_space_footer,
                is_sdcard_target: telemetry.is_sdcard_target,
            },
        )
    }

    fn compute_storage_telemetry(target: &Path) -> StorageTelemetry {
        let home_default = default_home_game_bin_path();

        let target_canon = fs::canonicalize(target).unwrap_or_else(|_| target.to_path_buf());
        let home_canon = fs::canonicalize(&home_default).unwrap_or_else(|_| home_default.clone());

        let display_label = if target_canon == home_canon {
            "用户目录".to_string()
        } else if let Some((ext_label, _)) =
            discover_external_cn_game_dirs().into_iter().find(|(_, p)| {
                let root = normalize_client_root_candidate(p);
                fs::canonicalize(&root).unwrap_or(root) == target_canon
            })
        {
            ext_label
        } else if let Some(part) = discover_partition_volumes().into_iter().find(|v| {
            let part_bin = v.mount_path.join(".sharlayan/game_bin");
            fs::canonicalize(&part_bin).unwrap_or(part_bin) == target_canon
        }) {
            part.display_label
        } else {
            "自定义".to_string()
        };

        let is_sdcard_target = detect_storage_kind(target) == StorageKind::RemovableFlash;
        let free_space_footer = match statvfs_free_bytes(target) {
            Some(free) => format!(
                "目前选择的位置有约 {} 的剩余空间。",
                format_free_space_gb(free)
            ),
            None => "目前选择的位置将在首次写入时自动创建目录。".to_string(),
        };

        StorageTelemetry {
            display_label,
            free_space_footer,
            is_sdcard_target,
        }
    }

    fn save_config_debounced(&mut self) {
        self.config_save_debounce.mark_dirty(Instant::now());
    }

    fn flush_config_save_if_due(&mut self, now: Instant) {
        if self.config_save_debounce.take_if_due(now) {
            self.save_config();
        }
    }

    fn flush_pending_config_save(&mut self) {
        if self.config_save_debounce.take_pending() {
            self.save_config();
        }
    }

    fn refresh_local_version_labels(&mut self) {
        if let Some(ref root) = self.client_root {
            if let Some((disp, full)) = read_local_binary_version_summary(root) {
                self.binary_version_label = disp;
                self.version_label = full;
                return;
            }
        }
        self.binary_version_label = "未安装".to_string();
        self.version_label = "未检测到本地客户端".to_string();
    }

    fn proton_display_label(&self) -> &str {
        self.launcher_cfg
            .preferred_proton_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("auto") && *s != "自动")
            .unwrap_or("自动")
    }

    /// Probes `shortcuts.vdf` (and optionally whether Steam is running) off the UI thread so disk
    /// and `/proc` scans never block rendering.
    fn spawn_steam_shortcut_telemetry_task(&self, trigger_row_action: bool) -> Task<UiMessage> {
        let steam_root = self.launcher_cfg.steam_root_path.clone();
        perform_blocking(
            move || {
                let status = detect_steam_shortcut_status(steam_root.as_deref());
                let steam_running = trigger_row_action && is_steam_client_running();
                (status, steam_running)
            },
            move |(status, steam_running)| UiMessage::SteamShortcutTelemetryLoaded {
                status,
                trigger_row_action,
                steam_running,
            },
        )
    }

    /// Returns `(right_label, disabled)` for the「添加到 Steam 游戏库」preference row.
    fn steam_shortcut_row_state(&self) -> (&'static str, bool) {
        if self.steam_shortcut_busy {
            return ("正在写入", true);
        }
        if is_gamescope_compositor() {
            return ("请先切换到桌面模式", true);
        }
        match self.steam_shortcut_status {
            SteamShortcutStatus::NoSteamUserdata => ("未检测到 Steam", true),
            SteamShortcutStatus::NotAdded { .. } => ("", false),
            SteamShortcutStatus::Added {
                exe_matches_current: true,
                ..
            } => ("已添加", false),
            SteamShortcutStatus::Added {
                exe_matches_current: false,
                ..
            } => ("路径待同步", false),
        }
    }

    fn show_launcher_update_badge(&self) -> bool {
        self.launcher_cfg.auto_check_launcher_update && self.available_self_update.is_some()
    }

    fn launcher_update_row_labels(&self) -> (String, String, bool) {
        if self.self_update_applying {
            return ("完成启动器升级".to_string(), "正在升级".to_string(), true);
        }
        if self.self_update_checking {
            return ("检查启动器更新".to_string(), "正在检查".to_string(), true);
        }
        if let Some(ref cand) = self.available_self_update {
            if cand.install_mode.can_self_update_in_place() && has_embedded_release_signing_pubkey()
            {
                if !self.can_apply_self_update_now() {
                    return (
                        "完成启动器升级".to_string(),
                        "等待当前任务完成".to_string(),
                        true,
                    );
                }
                return (
                    "完成启动器升级".to_string(),
                    format!("v{}", cand.version),
                    false,
                );
            }
            let title = if !has_embedded_release_signing_pubkey() {
                format!("发现新版本 v{}（本地未签名构建）", cand.version)
            } else {
                format!("发现新版本 v{}", cand.version)
            };
            return (title, "前往发布页".to_string(), false);
        }
        let right = if self.self_update_checked_once {
            "已是最新".to_string()
        } else {
            String::new()
        };
        ("检查启动器更新".to_string(), right, false)
    }

    fn has_blocking_task_modal(&self) -> bool {
        self.storage_migrating
            || self.proton_repairing
            || self.verify_running
            || self.steam_shortcut_busy
            || self.self_update_applying
    }

    fn has_critical_background_task(&self) -> bool {
        self.has_blocking_task_modal()
            || matches!(
                self.action_state,
                BottomActionState::ApplyingPatch { .. } | BottomActionState::Verifying
            )
    }

    /// Hot restarting into a new launcher binary is unsafe while a gameplay-asset workflow
    /// owns the download/merge/verify pipeline. A paused patch download still holds that pipeline,
    /// so it must block the restart just like an active download or asset merge.
    fn self_update_blocked_by_action(action: &BottomActionState) -> bool {
        matches!(
            action,
            BottomActionState::CountingResources
                | BottomActionState::Downloading { .. }
                | BottomActionState::DownloadPaused { .. }
                | BottomActionState::ApplyingPatch { .. }
                | BottomActionState::Verifying
                | BottomActionState::Launching
        )
    }

    fn can_apply_self_update_now(&self) -> bool {
        !self.self_update_applying
            && self.reinstall_modal.is_none()
            && !self.has_critical_background_task()
            && !Self::self_update_blocked_by_action(&self.action_state)
    }

    fn has_active_pref_overlay(&self) -> bool {
        self.has_blocking_task_modal()
            || self.pref_context_menu.is_some()
            || self.reinstall_modal.is_some()
            || self.custom_path_modal.is_some()
            || self.acknowledgements_modal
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

    fn is_any_text_input_editing(&self) -> bool {
        (self.input_editing && self.is_wizard_input_focusable())
            || (self.screen == ScreenMode::Dashboard
                && (self.speed_limit_editing || self.custom_path_modal.is_some()))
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
        DashboardFocusCtx {
            active_tab: self.active_dashboard_tab,
            can_launch_action: self.can_launch_or_login(),
            quick_link_count: BENTO_QUICK_LINKS.len(),
            news_selected_in_lower_half: in_lower_half,
            progress_bento_visible: self.progress_bento.is_visible(),
            active_pref_cat: self.active_pref_cat,
            pref_item_count: pref_item_count_for_category(
                self.active_pref_cat,
                self.is_sdcard_target,
            ),
        }
    }

    fn sanitize_dashboard_focus(&mut self) {
        if self.screen != ScreenMode::Dashboard {
            return;
        }
        let invalid_launch = self.focus == FocusId::BottomStartGame && !self.can_launch_or_login();
        let invalid_progress =
            self.focus == FocusId::NewsProgressBento && !self.progress_bento.is_visible();
        if invalid_launch || invalid_progress {
            self.focus = FocusId::BottomTab(self.active_dashboard_tab);
        }
        if let FocusId::PrefItem(idx) = self.focus {
            let max_items =
                pref_item_count_for_category(self.active_pref_cat, self.is_sdcard_target);
            if idx >= max_items {
                self.focus = FocusId::PrefItem(max_items.saturating_sub(1));
            }
        }
        if self.focus != FocusId::BottomQuit && !self.quit_hovered {
            self.quit_hold_started_at = None;
        }
        let total = self.visible_news_total_count();
        if total == 0 {
            self.selected_news_idx = 0;
        } else if self.selected_news_idx >= total {
            self.selected_news_idx = total - 1;
        }
    }

    fn switch_dashboard_tab(&mut self, new_tab: DashboardTab) {
        self.speed_limit_editing = false;
        self.quit_hold_started_at = None;
        self.active_dashboard_tab = new_tab;
        if matches!(self.focus, FocusId::BottomTab(_)) {
            self.focus = FocusId::BottomTab(new_tab);
        } else if !self.focus.is_bottom_bar() {
            self.focus = entry_focus_for_upper_tab(self.dashboard_focus_ctx());
        }
    }

    fn snap_pref_body_for_focus(&self) -> Task<UiMessage> {
        let rel_y = match self.focus {
            FocusId::PrefWallpaper(slot) => {
                if slot < 4 {
                    0.0
                } else {
                    0.35
                }
            }
            FocusId::PrefItem(idx) => {
                let count =
                    pref_item_count_for_category(self.active_pref_cat, self.is_sdcard_target);
                if self.active_pref_cat == PrefCategory::Personalization {
                    1.0
                } else if count <= 1 {
                    0.0
                } else {
                    (idx as f32 / (count - 1) as f32).clamp(0.0, 1.0)
                }
            }
            _ => return Task::none(),
        };
        scrollable::snap_to(
            scrollable::Id::new(PREF_BODY_SCROLL_ID),
            scrollable::RelativeOffset { x: 0.0, y: rel_y },
        )
    }

    fn reconcile_routes_with_world_status(&mut self) {
        reconcile_routes_one_way_maintenance(&mut self.routes, &self.world_groups);
    }

    fn cancel_local_push_if_any(&mut self) {
        self.local_push_gen = self.local_push_gen.wrapping_add(1);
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

    fn restore_idle_action_state_from_plan(&mut self) {
        if !self
            .client_root
            .as_deref()
            .is_some_and(is_valid_cn_client_root)
        {
            self.action_state = BottomActionState::AwaitInstall;
            self.progress_bento = ProgressBentoState::AwaitDownload;
        } else if let Some(plan) = self
            .pending_update_plan
            .as_ref()
            .filter(|p| !p.is_up_to_date())
        {
            let target_ver = plan
                .steps
                .last()
                .map(|s| s.version_view.clone())
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| plan.target_v3_version.clone());
            self.action_state = BottomActionState::AwaitPatch;
            self.progress_bento = ProgressBentoState::AwaitPatch {
                target_version: target_ver,
            };
        } else {
            self.action_state = BottomActionState::Ready;
            self.progress_bento = ProgressBentoState::Hidden;
        }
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

        let bind_ip: IpAddr = match lan_ip.parse() {
            Ok(ip) => ip,
            Err(_) => {
                self.lan_error_or_expired = true;
                self.lan_stage_text = format!("无效的局域网 IP 地址 ({lan_ip})");
                return;
            }
        };

        let (tx, rx) = mpsc::channel::<LanGuiBridgeEvent>();
        let tx_events = tx.clone();
        let backend = CnLanAuthBackend::new(self.selected_area_id.clone());

        match EphemeralLanAuthV2Session::start(
            bind_ip,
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
        self.speed_limit_editing = false;
        self.quit_hold_started_at = None;
        self.pref_context_menu = None;
        self.reinstall_modal = None;
        self.custom_path_modal = None;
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

    fn complete_login_and_enter_dashboard(&mut self, session: SavedAuthSession) -> Task<UiMessage> {
        self.stop_lan_session();
        self.cancel_local_push_if_any();
        self.daoyu_qr_gen = self.daoyu_qr_gen.wrapping_add(1);
        self.daoyu_poll_inflight = false;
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

        if matches!(
            self.action_state,
            BottomActionState::DownloadError { .. } | BottomActionState::AssetMergeError
        ) && self
            .client_root
            .as_deref()
            .is_some_and(is_valid_cn_client_root)
        {
            self.action_state = BottomActionState::CheckingVersion;
            self.progress_bento = ProgressBentoState::Hidden;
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
        let merge_pref = self.launcher_cfg.effective_asset_merge_preference();
        let (tx, rx) = mpsc::channel::<PatchWorkerMsg>();
        self.download_control.set_paused(false);
        self.download_control
            .set_speed_limit_kbps(self.launcher_cfg.download_speed_limit_kbps);
        let control = self.download_control.clone();
        self.patch_is_install = false;
        self.patch_rx = Some(rx);
        self.last_patch_ratio = 0.0;
        self.last_patch_bytes = (0, 0);
        self.last_stage_was_applying = false;
        self.action_state = BottomActionState::CountingResources;
        self.progress_bento = ProgressBentoState::ResourcesCounting;
        self.sanitize_dashboard_focus();

        thread::spawn(move || {
            let threads = thread::available_parallelism()
                .map(|n| n.get())
                .unwrap_or(4);
            let policy = IoSchedulePolicy::for_path_with_preference(&root, threads, merge_pref);
            let agent = build_patch_http_agent();
            let idx_path = default_verify_index_path(&root);
            let mut verify_index = VerifyIndex::load_from(&idx_path);
            let tx_stage = tx.clone();

            let res = execute_cn_update_plan_with_control(
                &agent,
                &root,
                &plan,
                &policy,
                &mut verify_index,
                &control,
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

    fn start_full_install_worker(&mut self) {
        if self.patch_rx.is_some() {
            return;
        }
        let target_root = self.effective_storage_path();
        self.client_root = Some(target_root.clone());
        self.launcher_cfg.game_root_path = Some(target_root.clone());
        self.save_config();

        let merge_pref = self.launcher_cfg.effective_asset_merge_preference();
        let compat_dir = self
            .launcher_cfg
            .compat_data_path
            .clone()
            .unwrap_or_else(default_sharlayan_prefix_dir);
        let (tx, rx) = mpsc::channel::<PatchWorkerMsg>();
        self.download_control.set_paused(false);
        self.download_control
            .set_speed_limit_kbps(self.launcher_cfg.download_speed_limit_kbps);
        let control = self.download_control.clone();
        self.patch_is_install = true;
        self.patch_rx = Some(rx);
        self.last_patch_ratio = 0.0;
        self.last_patch_bytes = (0, 0);
        self.last_stage_was_applying = false;
        self.action_state = BottomActionState::CountingResources;
        self.progress_bento = ProgressBentoState::ResourcesCounting;
        self.sanitize_dashboard_focus();

        thread::spawn(move || {
            let threads = thread::available_parallelism()
                .map(|n| n.get())
                .unwrap_or(4);
            let policy =
                IoSchedulePolicy::for_path_with_preference(&target_root, threads, merge_pref);
            let agent = build_patch_http_agent();
            let idx_path = default_verify_index_path(&target_root);
            let mut verify_index = VerifyIndex::load_from(&idx_path);
            let tx_stage = tx.clone();

            let res = install_cn_client_from_scratch(
                &agent,
                &target_root,
                &policy,
                &mut verify_index,
                Some(&idx_path),
                &control,
                |_| {},
                move |stage| {
                    let _ = tx_stage.send(PatchWorkerMsg::Stage(stage));
                },
            );
            let _ = verify_index.save_to(&idx_path);

            match res {
                Ok((disp, v3)) => {
                    // Best-effort standalone SDO login runtime bootstrap & prefix symlink assembly
                    let sdo_dir = default_sharlayan_sdo_dir();
                    if !sdo_dir.join("sdologin/SdoLoginComServer.exe").is_file() {
                        let _ = bootstrap_sdo_runtime_components(&agent, &sdo_dir, |_| {});
                    }
                    let _ = assemble_prefix_ff14_symlinks(&compat_dir, &target_root, &sdo_dir);
                    let _ = tx.send(PatchWorkerMsg::Finished(Ok((disp, v3))));
                }
                Err(err) => {
                    let _ = tx.send(PatchWorkerMsg::Finished(Err(err)));
                }
            }
        });
    }

    // ------------------------------------------------------------------------
    // Preferences Context Menu Builders & Action Dispatch
    // ------------------------------------------------------------------------

    fn build_pref_context_menu(&self, kind: PrefContextMenuKind) -> PrefContextMenuModal {
        let mut items = Vec::new();
        let mut title = None;

        match &kind {
            PrefContextMenuKind::StorageLocation => {
                let current_target = fs::canonicalize(self.effective_storage_path())
                    .unwrap_or_else(|_| self.effective_storage_path());
                let home_default = default_home_game_bin_path();
                let home_canon =
                    fs::canonicalize(&home_default).unwrap_or_else(|_| home_default.clone());
                let mut any_checked = false;

                let home_checked = current_target == home_canon;
                if home_checked {
                    any_checked = true;
                }
                items.push(PrefContextMenuItem {
                    section_header_above: None,
                    divider_above: false,
                    label: "用户目录".to_string(),
                    sublabel: statvfs_free_bytes(&home_default).map(|b| {
                        format!("内置存储 (~/.sharlayan) · 可用 {}", format_free_space_gb(b))
                    }),
                    checked: home_checked,
                    dangerous: false,
                    action: ContextMenuAction::SelectStorageHomeDefault,
                });

                let partitions = discover_partition_volumes();
                for (i, vol) in partitions.into_iter().enumerate() {
                    let target_dir = vol.mount_path.join(".sharlayan/game_bin");
                    let canon =
                        fs::canonicalize(&target_dir).unwrap_or_else(|_| target_dir.clone());
                    let checked = !any_checked && current_target == canon;
                    if checked {
                        any_checked = true;
                    }
                    let short_mnt = shorten_path_for_pref(&vol.mount_path);
                    let sub = match vol.free_bytes {
                        Some(b) => Some(format!("{short_mnt} · 可用 {}", format_free_space_gb(b))),
                        None => Some(short_mnt),
                    };
                    items.push(PrefContextMenuItem {
                        section_header_above: if i == 0 {
                            Some("分区".to_string())
                        } else {
                            None
                        },
                        divider_above: i == 0,
                        label: vol.display_label.clone(),
                        sublabel: sub,
                        checked,
                        dangerous: false,
                        action: ContextMenuAction::SelectStoragePartition {
                            mount_path: vol.mount_path,
                            label: vol.display_label,
                        },
                    });
                }

                let externals = discover_external_cn_game_dirs();
                for (i, (ext_label, ext_game_dir)) in externals.into_iter().enumerate() {
                    let root_dir = normalize_client_root_candidate(&ext_game_dir);
                    let canon = fs::canonicalize(&root_dir).unwrap_or_else(|_| root_dir.clone());
                    let checked = !any_checked && current_target == canon;
                    if checked {
                        any_checked = true;
                    }
                    items.push(PrefContextMenuItem {
                        section_header_above: if i == 0 {
                            Some("已检测客户端".to_string())
                        } else {
                            None
                        },
                        divider_above: i == 0,
                        label: ext_label.clone(),
                        sublabel: Some(shorten_path_for_pref(&root_dir)),
                        checked,
                        dangerous: false,
                        action: ContextMenuAction::SelectStorageExternal {
                            game_path: root_dir,
                            label: ext_label,
                        },
                    });
                }

                items.push(PrefContextMenuItem {
                    section_header_above: None,
                    divider_above: true,
                    label: "自定义...".to_string(),
                    sublabel: if !any_checked {
                        Some(shorten_path_for_pref(&self.effective_storage_path()))
                    } else {
                        None
                    },
                    checked: !any_checked,
                    dangerous: false,
                    action: ContextMenuAction::PickCustomStorageDirectory,
                });
            }

            PrefContextMenuKind::StorageMigrationConfirm {
                target_path,
                target_label,
            } => {
                title = Some(format!("切换存储位置至 {target_label}"));
                items.push(PrefContextMenuItem {
                    section_header_above: None,
                    divider_above: false,
                    label: "迁移现有游戏文件".to_string(),
                    sublabel: Some("将当前客户端资源移动到新位置".to_string()),
                    checked: false,
                    dangerous: false,
                    action: ContextMenuAction::ConfirmMigrateExistingFiles {
                        target_path: target_path.clone(),
                    },
                });
                items.push(PrefContextMenuItem {
                    section_header_above: None,
                    divider_above: false,
                    label: "仅切换路径并重新下载".to_string(),
                    sublabel: Some("保留原位置文件不作改动".to_string()),
                    checked: false,
                    dangerous: false,
                    action: ContextMenuAction::ConfirmSwitchWithoutMigration {
                        target_path: target_path.clone(),
                    },
                });
            }

            PrefContextMenuKind::ProtonVersion => {
                let current_pref = self
                    .launcher_cfg
                    .preferred_proton_name
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("auto") && *s != "自动");

                items.push(PrefContextMenuItem {
                    section_header_above: None,
                    divider_above: false,
                    label: "自动".to_string(),
                    sublabel: discover_proton_with_preference(None)
                        .map(|p| format!("当前默认: {}", p.proton_name)),
                    checked: current_pref.is_none(),
                    dangerous: false,
                    action: ContextMenuAction::SelectProtonAuto,
                });

                for (i, inst) in discover_all_installed_protons().into_iter().enumerate() {
                    let checked = current_pref == Some(inst.proton_name.as_str());
                    items.push(PrefContextMenuItem {
                        section_header_above: if i == 0 {
                            Some("已安装版本".to_string())
                        } else {
                            None
                        },
                        divider_above: i == 0,
                        label: inst.proton_name.clone(),
                        sublabel: None,
                        checked,
                        dangerous: false,
                        action: ContextMenuAction::SelectProtonNamed(inst.proton_name),
                    });
                }
            }

            PrefContextMenuKind::EntryDataCenter => {
                for route in &self.routes {
                    let area_id = route.effective_area_id().to_string();
                    let checked = area_id == self.selected_area_id;
                    items.push(PrefContextMenuItem {
                        section_header_above: None,
                        divider_above: false,
                        label: route.name.clone(),
                        sublabel: None,
                        checked,
                        dangerous: false,
                        action: ContextMenuAction::SelectDataCenter(area_id),
                    });
                }
            }

            PrefContextMenuKind::GameRepair => {
                let pending_recent_count = self
                    .client_root
                    .as_ref()
                    .map(|root| {
                        let idx_path = default_verify_index_path(root);
                        let mut idx = VerifyIndex::load_from(&idx_path);
                        idx.prune_recent_unverified(current_unix_timestamp_secs());
                        idx.recent_unverified_len()
                    })
                    .unwrap_or(0);
                items.extend(build_game_repair_menu_items(
                    pending_recent_count,
                    self.is_sdcard_target,
                ));
            }

            PrefContextMenuKind::SteamShortcut => {
                let steam_running = is_steam_client_running();
                if steam_running && !is_gamescope_compositor() {
                    title = Some("检测到 Steam 客户端正在运行".to_string());
                    items.push(PrefContextMenuItem {
                        section_header_above: None,
                        divider_above: false,
                        label: "安全重启 Steam 并添加".to_string(),
                        sublabel: Some(
                            "自动关闭 Steam 后写入快捷方式与全套封面，并重新启动 Steam".to_string(),
                        ),
                        checked: false,
                        dangerous: false,
                        action: ContextMenuAction::ConfirmSteamShortcutWithRestart,
                    });
                    items.push(PrefContextMenuItem {
                        section_header_above: None,
                        divider_above: false,
                        label: "仅写入文件（稍后手动重启 Steam）".to_string(),
                        sublabel: None,
                        checked: false,
                        dangerous: false,
                        action: ContextMenuAction::ConfirmSteamShortcutDirectWrite,
                    });
                } else {
                    title = Some("Steam 游戏库快捷方式".to_string());
                    items.push(PrefContextMenuItem {
                        section_header_above: None,
                        divider_above: false,
                        label: "同步快捷方式路径与全套封面".to_string(),
                        sublabel: Some("更新 shortcuts.vdf 与五件套库艺术作品".to_string()),
                        checked: false,
                        dangerous: false,
                        action: ContextMenuAction::ConfirmSteamShortcutDirectWrite,
                    });
                }
            }

            PrefContextMenuKind::ControllerStyle => {
                let current = self.controller_style();
                for style in [
                    ControllerPromptStyle::SteamDeck,
                    ControllerPromptStyle::Xbox,
                ] {
                    items.push(PrefContextMenuItem {
                        section_header_above: None,
                        divider_above: false,
                        label: style.display_label().to_string(),
                        sublabel: None,
                        checked: current == style,
                        dangerous: false,
                        action: ContextMenuAction::SelectControllerStyle(style),
                    });
                }
            }

            PrefContextMenuKind::AssetMergePreference => {
                let cur_pref = self.launcher_cfg.effective_asset_merge_preference();
                items.extend(build_asset_merge_preference_menu_items(
                    cur_pref,
                    self.is_sdcard_target,
                ));
            }
        }

        let focused_idx = items.iter().position(|it| it.checked).unwrap_or(0);
        PrefContextMenuModal {
            title,
            items,
            focused_idx,
        }
    }

    fn handle_storage_target_choice(
        &mut self,
        raw_target: PathBuf,
        target_label: String,
    ) -> Task<UiMessage> {
        let target = normalize_client_root_candidate(&raw_target);
        let current = self.effective_storage_path();
        let target_canon = fs::canonicalize(&target).unwrap_or_else(|_| target.clone());
        let current_canon = fs::canonicalize(&current).unwrap_or_else(|_| current.clone());
        if target_canon == current_canon {
            return Task::none();
        }

        // A1 rule: if target already has an FFXIV CN client, link/switch immediately!
        if is_valid_cn_client_root(&target) {
            return self.commit_storage_target_switch(target);
        }

        // If current install exists and target is empty, ask whether to migrate or switch cleanly
        if self
            .client_root
            .as_deref()
            .is_some_and(is_valid_cn_client_root)
        {
            let modal =
                self.build_pref_context_menu(PrefContextMenuKind::StorageMigrationConfirm {
                    target_path: target,
                    target_label,
                });
            self.pref_context_menu = Some(modal);
            return Task::none();
        }

        self.commit_storage_target_switch(target)
    }

    fn commit_storage_target_switch(&mut self, target_root: PathBuf) -> Task<UiMessage> {
        self.client_root = Some(target_root.clone());
        self.launcher_cfg.game_root_path = Some(target_root.clone());
        self.save_config();
        let telemetry_task = self.spawn_storage_telemetry_task();
        self.refresh_local_version_labels();

        if is_valid_cn_client_root(&target_root) {
            self.verify_banner = format!(
                "✓ 已切换客户端目录至 {}，正在检查版本状态...",
                shorten_path_for_pref(&target_root)
            );
            self.action_state = BottomActionState::CheckingVersion;
            self.progress_bento = ProgressBentoState::Hidden;
            self.sanitize_dashboard_focus();
            Task::batch([telemetry_task, spawn_bootstrap_task(Some(target_root))])
        } else {
            self.verify_banner = format!(
                "已将安装目标设为 {}，可返回新闻页安装游戏。",
                shorten_path_for_pref(&target_root)
            );
            self.action_state = BottomActionState::AwaitInstall;
            self.progress_bento = ProgressBentoState::AwaitDownload;
            self.sanitize_dashboard_focus();
            telemetry_task
        }
    }

    fn spawn_storage_migration_task(&mut self, target_root: PathBuf) -> Task<UiMessage> {
        if self.storage_migrating {
            return Task::none();
        }
        let Some(src_root) = self.client_root.clone() else {
            return self.commit_storage_target_switch(target_root);
        };
        let target_short = shorten_path_for_pref(&target_root);
        let (tx, rx) = mpsc::channel::<MigrationWorkerMsg>();
        self.storage_migrating = true;
        self.quit_hold_started_at = None;
        self.migration_rx = Some(rx);
        self.migration_progress = None;
        self.migration_target_display = target_short.clone();
        self.verify_banner = format!("正在将游戏资源迁移至 {target_short}，请勿关闭启动器...");
        self.action_state = BottomActionState::Verifying;
        self.sanitize_dashboard_focus();

        thread::spawn(move || {
            let tx_prog = tx.clone();
            let res = migrate_client_directory_with_progress(
                &src_root,
                &target_root,
                move |copied_bytes, total_bytes, bytes_per_sec| {
                    let _ = tx_prog.send(MigrationWorkerMsg::Progress {
                        copied_bytes,
                        total_bytes,
                        bytes_per_sec,
                    });
                },
            );
            let msg = match res {
                Ok(()) => Ok((
                    target_root.clone(),
                    format!("✓ 已完成客户端文件迁移至 {}", target_root.display()),
                )),
                Err(err) => Err(err),
            };
            let _ = tx.send(MigrationWorkerMsg::Finished(msg));
        });

        Task::none()
    }

    fn execute_context_menu_action(&mut self, action: ContextMenuAction) -> Task<UiMessage> {
        self.pref_context_menu = None;
        match action {
            ContextMenuAction::SelectStorageHomeDefault => {
                self.handle_storage_target_choice(default_home_game_bin_path(), "用户目录".into())
            }
            ContextMenuAction::SelectStoragePartition { mount_path, label } => {
                self.handle_storage_target_choice(mount_path.join(".sharlayan/game_bin"), label)
            }
            ContextMenuAction::SelectStorageExternal { game_path, label } => {
                self.handle_storage_target_choice(game_path, label)
            }
            ContextMenuAction::PickCustomStorageDirectory => {
                let start_dir = self.effective_storage_path();
                perform_blocking(
                    move || try_pick_directory_native(Some(&start_dir)),
                    UiMessage::NativeDirectoryPicked,
                )
            }
            ContextMenuAction::ConfirmMigrateExistingFiles { target_path } => {
                self.spawn_storage_migration_task(target_path)
            }
            ContextMenuAction::ConfirmSwitchWithoutMigration { target_path } => {
                self.commit_storage_target_switch(target_path)
            }
            ContextMenuAction::SelectProtonAuto => {
                self.launcher_cfg.preferred_proton_name = None;
                self.save_config();
                Task::none()
            }
            ContextMenuAction::SelectProtonNamed(name) => {
                self.launcher_cfg.preferred_proton_name = Some(name);
                self.save_config();
                Task::none()
            }
            ContextMenuAction::SelectDataCenter(area_id) => {
                self.update(UiMessage::SelectDataCenter(area_id))
            }
            ContextMenuAction::RunPhase1RecentRepair => self.update(UiMessage::StartVerify {
                kind: VerifyTaskKind::Phase1RecentRepair,
            }),
            ContextMenuAction::RunFastVerify => self.update(UiMessage::StartVerify {
                kind: VerifyTaskKind::FastCheck,
            }),
            ContextMenuAction::RunDeepRepair => self.update(UiMessage::StartVerify {
                kind: VerifyTaskKind::Phase2DeepRepair,
            }),
            ContextMenuAction::OpenReinstallModal => {
                self.update(UiMessage::OpenReinstallConfirmModal)
            }
            ContextMenuAction::ConfirmSteamShortcutWithRestart => {
                self.start_steam_shortcut_install_task(true)
            }
            ContextMenuAction::ConfirmSteamShortcutDirectWrite => {
                self.start_steam_shortcut_install_task(false)
            }
            ContextMenuAction::SelectControllerStyle(style) => {
                self.launcher_cfg.controller_prompt_style = Some(style);
                self.save_config();
                Task::none()
            }
            ContextMenuAction::SelectAssetMergePreference(pref) => {
                self.launcher_cfg.set_asset_merge_preference(pref);
                self.save_config();
                Task::none()
            }
        }
    }

    fn execute_reinstall_reset(&mut self) -> Task<UiMessage> {
        if self.patch_rx.is_some() || self.has_critical_background_task() {
            self.verify_banner =
                "当前有正在进行的下载或维护任务，请等待完成后再执行重新安装。".to_string();
            return Task::none();
        }
        let target = self.effective_storage_path();
        // Safety guard: only delete files if `target` is Sharlayan's own managed `.sharlayan/game_bin`
        // directory, NEVER an external launcher's shared game folder (`~/.xlcore_cn` etc.)!
        let is_managed_game_bin = target.to_string_lossy().contains(".sharlayan/game_bin");

        if is_managed_game_bin && target.exists() {
            let game_sub = target.join("game");
            let _ = if game_sub.is_dir() {
                fs::remove_dir_all(&game_sub)
            } else {
                fs::remove_dir_all(&target)
            };
            let _ = fs::remove_file(default_verify_index_path(&target));
            let _ = fs::create_dir_all(&target);
            self.verify_banner = "已清理受管客户端目录，切换至待安装状态。".to_string();
        } else {
            // For external linked directories, unlink back to managed `~/.sharlayan/game_bin` cleanly!
            let home_bin = default_home_game_bin_path();
            self.client_root = Some(home_bin.clone());
            self.launcher_cfg.game_root_path = Some(home_bin);
            self.save_config();
            self.verify_banner =
                "已解除外部客户端关联并重置为用户目录全新安装状态（外部原文件未删除）。"
                    .to_string();
        }

        let telemetry_task = self.spawn_storage_telemetry_task();
        self.refresh_local_version_labels();
        self.pending_update_plan = None;
        self.action_state = BottomActionState::AwaitInstall;
        self.progress_bento = ProgressBentoState::AwaitDownload;
        self.sanitize_dashboard_focus();
        telemetry_task
    }

    fn subscription(&self) -> Subscription<UiMessage> {
        let gamepad_sub = Subscription::run(gamepad_and_tick_stream);
        let open_sub = window::open_events().map(UiMessage::WindowOpened);
        let resize_sub = window::resize_events().map(|(id, _)| UiMessage::QueryWindowScale(id));
        let event_sub = if self.is_any_text_input_editing() {
            event::listen_with(map_runtime_event_editing)
        } else if self.screen == ScreenMode::Login {
            event::listen_with(map_runtime_event_login_nav)
        } else if self.reinstall_modal.is_some() {
            event::listen_with(map_runtime_event_reinstall_modal)
        } else {
            event::listen_with(map_runtime_event_dashboard_nav)
        };

        Subscription::batch([gamepad_sub, open_sub, resize_sub, event_sub])
    }

    fn update(&mut self, msg: UiMessage) -> Task<UiMessage> {
        // Leaving the speed-limit field (blur, Escape, tab switch, overlay open) must persist the
        // last typed value immediately instead of waiting for the debounce deadline.
        let was_speed_limit_editing = self.speed_limit_editing;
        let task = self.update_inner(msg);
        if was_speed_limit_editing && !self.speed_limit_editing {
            self.flush_pending_config_save();
        }
        task
    }

    fn update_inner(&mut self, msg: UiMessage) -> Task<UiMessage> {
        match msg {
            UiMessage::Tick80ms => self.on_tick_80ms(),
            UiMessage::SwallowModalClick => Task::none(),
            UiMessage::StorageTelemetryLoaded {
                display_label,
                free_space_footer,
                is_sdcard_target,
            } => {
                self.storage_display_label = display_label;
                self.storage_free_space_footer = free_space_footer;
                self.is_sdcard_target = is_sdcard_target;
                self.sanitize_dashboard_focus();
                Task::none()
            }
            UiMessage::BackgroundWorkerAborted(reason) => {
                self.self_update_checking = false;
                self.steam_shortcut_busy = false;
                self.proton_repairing = false;
                self.verify_running = false;
                self.local_submitting = false;
                self.daoyu_poll_inflight = false;
                self.local_push_poll_inflight = false;
                if matches!(
                    self.action_state,
                    BottomActionState::Verifying | BottomActionState::Launching
                ) {
                    self.restore_idle_action_state_from_plan();
                }
                if self.screen == ScreenMode::Login {
                    self.local_error = reason;
                } else {
                    self.verify_banner = reason;
                }
                self.sanitize_dashboard_focus();
                Task::none()
            }
            UiMessage::WindowOpened(id) => {
                self.scale_sync_ticks_remaining = 16;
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
                self.scale_sync_ticks_remaining = 12;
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
                    set_svg_raster_scale(effective_phys_scale);
                    if let (Some(src), Some(cur_set)) =
                        (&self.mica_wallpaper_src, &self.mica_dashboard_set)
                    {
                        if (cur_set.viewport_w as f32 - lw).abs() > 2.0
                            || (cur_set.viewport_h as f32 - lh).abs() > 2.0
                        {
                            self.mica_bake_gen = self.mica_bake_gen.wrapping_add(1);
                            let bake_gen = self.mica_bake_gen;
                            let src_clone = src.clone();
                            return perform_blocking(
                                move || Box::new(src_clone.bake_dashboard_set(lw, lh)),
                                move |set| UiMessage::MicaViewportRebaked { bake_gen, set },
                            );
                        }
                    }
                }
                Task::none()
            }
            UiMessage::MicaViewportRebaked { bake_gen, set } => {
                if bake_gen == self.mica_bake_gen {
                    self.mica_dashboard_set = Some(*set);
                }
                Task::none()
            }
            UiMessage::ToggleFullscreen => {
                self.is_fullscreen = !self.is_fullscreen;
                self.scale_sync_ticks_remaining = 12;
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
                self.save_config();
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
            UiMessage::OpenLoginScreen => self.enter_login_screen(),
            UiMessage::SelectLoginRail(item) => {
                self.focus = FocusId::LoginRail(item);
                let rail_task = self.activate_login_rail(item);
                Task::batch([unfocus_all_text_inputs(), rail_task])
            }
            UiMessage::SkipLoginForNow => {
                self.stop_lan_session();
                self.cancel_local_push_if_any();
                self.daoyu_qr_gen = self.daoyu_qr_gen.wrapping_add(1);
                self.daoyu_poll_inflight = false;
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
                self.daoyu_qr_gen = self.daoyu_qr_gen.wrapping_add(1);
                self.daoyu_poll_inflight = false;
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
                self.speed_limit_editing = false;
                self.consecutive_input_lefts = 0;
                unfocus_all_text_inputs()
            }
            UiMessage::QuickTypeIntoInput(mut ch_str) => {
                if self.is_wizard_input_focusable()
                    && self.focus == FocusId::LoginFormInput
                    && !self.input_editing
                {
                    match self.wizard_step {
                        LocalWizardStep::AccountInput => self.local_account.push_str(&ch_str),
                        LocalWizardStep::PasswordInput => self.local_secret.push_str(&ch_str),
                        LocalWizardStep::DaoyuPushConfirm | LocalWizardStep::BlockedRiskControl => {
                        }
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
                if self.screen == ScreenMode::Dashboard && self.speed_limit_editing {
                    if self.speed_limit_input.is_empty()
                        || self.consecutive_input_lefts >= self.speed_limit_input.chars().count()
                    {
                        self.speed_limit_editing = false;
                        self.consecutive_input_lefts = 0;
                        self.focus = FocusId::PrefSidebar(self.active_pref_cat);
                        return unfocus_all_text_inputs();
                    }
                    self.consecutive_input_lefts += 1;
                    return Task::none();
                }
                if self.custom_path_modal.is_some() {
                    return Task::none();
                }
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
                if self.custom_path_modal.is_some() {
                    self.custom_path_modal = None;
                    return unfocus_all_text_inputs();
                }
                if self.speed_limit_editing {
                    self.speed_limit_editing = false;
                    self.consecutive_input_lefts = 0;
                    return unfocus_all_text_inputs();
                }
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

            // --- Dashboard Bento News, Progress Bento, Links & Worlds ---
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
                    if self.progress_bento.is_visible() && total > 1 {
                        let rel_y = (next as f32 / (total - 1) as f32).clamp(0.0, 1.0);
                        return scrollable::snap_to(
                            scrollable::Id::new(NEWS_COMPACT_SCROLL_ID),
                            scrollable::RelativeOffset { x: 0.0, y: rel_y },
                        );
                    }
                }
                Task::none()
            }
            UiMessage::HoverNewsCarousel => {
                if self.screen == ScreenMode::Dashboard
                    && self.active_dashboard_tab == DashboardTab::News
                    && !self.has_active_pref_overlay()
                {
                    self.focus = FocusId::NewsCarousel;
                }
                Task::none()
            }
            UiMessage::HoverQuickLinkCard => {
                if self.screen == ScreenMode::Dashboard
                    && self.active_dashboard_tab == DashboardTab::News
                    && !matches!(self.focus, FocusId::NewsQuickLink(_))
                    && !self.has_active_pref_overlay()
                {
                    self.focus = FocusId::NewsQuickLink(0);
                }
                Task::none()
            }
            UiMessage::HoverQuickLink(idx) => {
                if self.screen == ScreenMode::Dashboard
                    && self.active_dashboard_tab == DashboardTab::News
                    && !self.has_active_pref_overlay()
                {
                    self.focus =
                        FocusId::NewsQuickLink(idx.min(BENTO_QUICK_LINKS.len().saturating_sub(1)));
                }
                Task::none()
            }
            UiMessage::HoverNewsRow(linear_idx) => {
                if self.screen == ScreenMode::Dashboard
                    && self.active_dashboard_tab == DashboardTab::News
                    && !self.has_active_pref_overlay()
                {
                    let total = self.visible_news_total_count();
                    if total > 0 {
                        self.selected_news_idx = linear_idx.min(total - 1);
                    }
                    self.focus = FocusId::NewsList;
                }
                Task::none()
            }
            UiMessage::HoverProgressBento => {
                if self.screen == ScreenMode::Dashboard
                    && self.active_dashboard_tab == DashboardTab::News
                    && self.progress_bento.is_visible()
                    && !self.has_active_pref_overlay()
                {
                    self.focus = FocusId::NewsProgressBento;
                }
                Task::none()
            }
            UiMessage::ProgressBentoActionPressed => self.on_progress_bento_action_pressed(),
            UiMessage::RefreshDashboardData => spawn_bootstrap_task(
                self.client_root
                    .clone()
                    .filter(|p| is_valid_cn_client_root(p)),
            ),

            // --- Floating Bottom Bar (`72:419`) & Hold-to-Quit ---
            UiMessage::SelectDashboardTab(tab) => {
                self.switch_dashboard_tab(tab);
                unfocus_all_text_inputs()
            }
            UiMessage::PrevDashboardTab => {
                self.switch_dashboard_tab(self.active_dashboard_tab.prev());
                unfocus_all_text_inputs()
            }
            UiMessage::NextDashboardTab => {
                self.switch_dashboard_tab(self.active_dashboard_tab.next());
                unfocus_all_text_inputs()
            }
            UiMessage::HoverBottomQuit(inside) => {
                self.quit_hovered = inside;
                if inside && self.screen == ScreenMode::Dashboard && !self.has_active_pref_overlay()
                {
                    self.focus = FocusId::BottomQuit;
                } else if !inside {
                    self.quit_hold_started_at = None;
                }
                Task::none()
            }
            UiMessage::QuitHoldStarted => {
                if self.screen == ScreenMode::Dashboard
                    && !self.has_active_pref_overlay()
                    && !self.has_critical_background_task()
                {
                    self.focus = FocusId::BottomQuit;
                    if self.quit_hold_started_at.is_none() {
                        self.quit_hold_started_at = Some(Instant::now());
                    }
                }
                Task::none()
            }
            UiMessage::QuitHoldReleased => {
                self.quit_hold_started_at = None;
                Task::none()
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
                self.save_config();
                self.sanitize_dashboard_focus();
                Task::none()
            }
            UiMessage::StartGamePressed => self.on_start_game_pressed(),

            // --- 4-Category Preferences (`165:5006`) ---
            UiMessage::SelectPrefCategory(cat) => {
                self.active_pref_cat = cat;
                self.speed_limit_editing = false;
                self.focus = FocusId::PrefSidebar(cat);
                Task::batch([
                    unfocus_all_text_inputs(),
                    scrollable::snap_to(
                        scrollable::Id::new(PREF_BODY_SCROLL_ID),
                        scrollable::RelativeOffset { x: 0.0, y: 0.0 },
                    ),
                ])
            }
            UiMessage::HoverPrefItem(idx) => {
                if self.screen == ScreenMode::Dashboard
                    && self.active_dashboard_tab == DashboardTab::Pref
                    && !self.has_active_pref_overlay()
                {
                    let max_items =
                        pref_item_count_for_category(self.active_pref_cat, self.is_sdcard_target);
                    if max_items > 0 {
                        self.focus = FocusId::PrefItem(idx.min(max_items - 1));
                    }
                }
                Task::none()
            }
            UiMessage::OpenPrefContextMenu(kind) => {
                if self.storage_migrating && matches!(kind, PrefContextMenuKind::StorageLocation) {
                    return Task::none();
                }
                self.quit_hold_started_at = None;
                self.speed_limit_editing = false;
                self.pref_context_menu = Some(self.build_pref_context_menu(kind));
                unfocus_all_text_inputs()
            }
            UiMessage::HoverContextMenuItem(idx) => {
                if let Some(ref mut modal) = self.pref_context_menu {
                    if !modal.items.is_empty() {
                        modal.focused_idx = idx.min(modal.items.len() - 1);
                    }
                }
                Task::none()
            }
            UiMessage::ActivateContextMenuItem(idx) => {
                let act_opt = self
                    .pref_context_menu
                    .as_ref()
                    .and_then(|m| m.items.get(idx))
                    .map(|it| it.action.clone());
                if let Some(action) = act_opt {
                    return self.execute_context_menu_action(action);
                }
                Task::none()
            }
            UiMessage::OpenAcknowledgementsModal => {
                self.pref_context_menu = None;
                self.reinstall_modal = None;
                self.custom_path_modal = None;
                self.acknowledgements_modal = true;
                Task::none()
            }
            UiMessage::ClosePrefOverlay => {
                self.pref_context_menu = None;
                self.reinstall_modal = None;
                self.custom_path_modal = None;
                self.acknowledgements_modal = false;
                unfocus_all_text_inputs()
            }
            UiMessage::SpeedLimitInputChanged(raw) => {
                let digits_only: String =
                    raw.chars().filter(|c| c.is_ascii_digit()).take(8).collect();
                let parsed = digits_only.parse::<u64>().unwrap_or(0);
                self.speed_limit_input = if parsed == 0 {
                    String::new()
                } else {
                    parsed.to_string()
                };
                self.launcher_cfg.download_speed_limit_kbps = parsed;
                self.download_control.set_speed_limit_kbps(parsed);
                self.consecutive_input_lefts = 0;
                self.save_config_debounced();
                Task::none()
            }
            UiMessage::FocusSpeedLimitInput => {
                self.focus = FocusId::PrefItem(0);
                self.speed_limit_editing = true;
                self.consecutive_input_lefts = 0;
                open_steam_onscreen_keyboard();
                focus_speed_limit_text_input()
            }
            UiMessage::SelectWallpaperSlot(slot) => {
                let clamped = slot.min(7);
                self.focus = FocusId::PrefWallpaper(clamped);
                let viewport = self.logical_viewport;
                if clamped == 0 {
                    self.selected_wallpaper_slot = 0;
                    self.launcher_cfg.wallpaper_key = None;
                    self.save_config();
                    return spawn_m_def_bg_task(
                        self.client_root.clone(),
                        self.launcher_cfg.compat_data_path.clone(),
                        None,
                        viewport,
                    );
                }
                if let Some(item) = self.wallpaper_items.get(clamped - 1).cloned() {
                    let key = wallpaper_key_for_item(&item);
                    self.selected_wallpaper_slot = clamped;
                    self.launcher_cfg.wallpaper_key = Some(key);
                    self.save_config();
                    return perform_blocking(
                        move || {
                            let bytes = load_or_fetch_wallpaper_item_bytes(&item).ok()?;
                            Some(Box::new(LoadedWallpaperMicaBundle::build_for_viewport(
                                bytes,
                                viewport.width,
                                viewport.height,
                            )))
                        },
                        UiMessage::MDefBackgroundLoaded,
                    );
                }
                Task::none()
            }
            UiMessage::RepairProtonPrefixPressed => self.start_proton_prefix_repair_task(),
            UiMessage::StartVerify { kind } => self.start_verify_task(kind),
            UiMessage::OpenReinstallConfirmModal => {
                if self.patch_rx.is_some() || self.has_critical_background_task() {
                    self.verify_banner =
                        "当前有正在进行的下载或维护任务，请先暂停或等待完成后再执行重新安装。"
                            .to_string();
                    return Task::none();
                }
                let mut rng = rand::thread_rng();
                let seq = std::array::from_fn(|_| {
                    let idx = rng.gen_range(0..ReinstallChallengeKey::ALL.len());
                    ReinstallChallengeKey::ALL[idx]
                });
                self.quit_hold_started_at = None;
                self.pref_context_menu = None;
                self.reinstall_modal = Some((seq, 0));
                Task::none()
            }
            UiMessage::ReinstallKeyPressed(key) => {
                if let Some((seq, ref mut matched_len)) = self.reinstall_modal {
                    if advance_reinstall_challenge_step(&seq, matched_len, key) {
                        self.reinstall_modal = None;
                        return self.execute_reinstall_reset();
                    }
                }
                Task::none()
            }
            UiMessage::CustomStoragePathInputChanged(val) => {
                if self.custom_path_modal.is_some() {
                    self.custom_path_modal = Some(val);
                }
                Task::none()
            }
            UiMessage::SubmitCustomStoragePathModal => {
                let Some(raw) = self.custom_path_modal.take() else {
                    return Task::none();
                };
                let trimmed = raw.trim();
                if trimmed.is_empty() {
                    return unfocus_all_text_inputs();
                }
                let expanded = expand_tilde_path(trimmed);
                let label = shorten_path_for_pref(&expanded);
                let switch_task = self.handle_storage_target_choice(expanded, label);
                Task::batch([unfocus_all_text_inputs(), switch_task])
            }
            UiMessage::SteamShortcutRowPressed => self.handle_steam_shortcut_row_pressed(),
            UiMessage::LauncherUpdateActionPressed => self.handle_launcher_update_action_pressed(),
            UiMessage::ToggleAutoCheckLauncherUpdate => {
                self.launcher_cfg.auto_check_launcher_update =
                    !self.launcher_cfg.auto_check_launcher_update;
                self.save_config();
                Task::none()
            }

            // --- Async Completions ---
            UiMessage::SteamShortcutTelemetryLoaded {
                status,
                trigger_row_action,
                steam_running,
            } => {
                self.steam_shortcut_status = status;
                if !trigger_row_action || self.steam_shortcut_busy || is_gamescope_compositor() {
                    return Task::none();
                }
                if matches!(
                    self.steam_shortcut_status,
                    SteamShortcutStatus::NoSteamUserdata
                ) {
                    return Task::none();
                }
                if steam_running
                    || matches!(
                        self.steam_shortcut_status,
                        SteamShortcutStatus::Added {
                            exe_matches_current: true,
                            ..
                        }
                    )
                {
                    return self.update(UiMessage::OpenPrefContextMenu(
                        PrefContextMenuKind::SteamShortcut,
                    ));
                }
                self.start_steam_shortcut_install_task(false)
            }
            UiMessage::SteamShortcutInstallFinished(res) => {
                self.steam_shortcut_busy = false;
                match res {
                    Ok(msg) => self.verify_banner = msg,
                    Err(err) => self.verify_banner = format!("添加到 Steam 游戏库失败: {err}"),
                }
                self.spawn_steam_shortcut_telemetry_task(false)
            }
            UiMessage::LauncherUpdateChecked { res, manual } => {
                self.self_update_checking = false;
                match res {
                    Ok(UpdateCheckOutcome::UpToDate {
                        current_version, ..
                    }) => {
                        self.self_update_checked_once = true;
                        self.available_self_update = None;
                        if manual {
                            self.verify_banner =
                                format!("✓ Sharlayan 当前已是最新版本 (v{current_version})");
                        }
                    }
                    Ok(UpdateCheckOutcome::UpdateAvailable(cand)) => {
                        let cand = *cand;
                        self.self_update_checked_once = true;
                        let ver = cand.version.clone();
                        let forced_reason = cand.forced_reason.clone();
                        let can_in_place = cand.install_mode.can_self_update_in_place()
                            && has_embedded_release_signing_pubkey();
                        self.available_self_update = Some(cand);
                        if let Some(reason) = forced_reason {
                            self.verify_banner = format!("⚠ {reason}");
                        } else if manual {
                            self.verify_banner = if can_in_place {
                                format!("发现新版本 v{ver}，点击「完成启动器升级」即可校验签名并自动重启升级。")
                            } else if !has_embedded_release_signing_pubkey() {
                                format!(
                                    "发现新版本 v{ver}；当前为未内嵌发布签名公钥的本地构建，再次点击可前往发布页手动下载。"
                                )
                            } else {
                                format!("发现新版本 v{ver}，再次点击可前往发布页下载更新。")
                            };
                        }
                    }
                    Err(err) => {
                        if manual {
                            self.verify_banner = err;
                        }
                    }
                }
                Task::none()
            }
            UiMessage::SelfUpdateApplyFinished(res) => {
                self.self_update_applying = false;
                self.self_update_rx = None;
                self.self_update_progress = None;
                match res {
                    Ok(exec_path) => {
                        self.flush_pending_config_save();
                        self.stop_lan_session();
                        self.cancel_local_push_if_any();
                        if let Ok(mut guard) = self.decision_sink.lock() {
                            *guard = GuiExitDecision::RestartLauncher { exec_path };
                        }
                        return iced::exit();
                    }
                    Err(err) => {
                        self.verify_banner = format!("自动更新失败: {err}");
                    }
                }
                Task::none()
            }
            UiMessage::MDefBackgroundLoaded(opt_bundle) => {
                if let Some(bundle) = opt_bundle {
                    let bundle = *bundle;
                    let is_default_wp = self
                        .launcher_cfg
                        .wallpaper_key
                        .as_deref()
                        .map(|k| k.trim().is_empty() || k.eq_ignore_ascii_case("default"))
                        .unwrap_or(true);
                    if is_default_wp && self.wallpaper_thumbs[0].is_none() {
                        self.wallpaper_thumbs[0] = render_wallpaper_thumb_handle(&bundle.raw_bytes);
                    }
                    self.m_def_bg_image = Some(image::Handle::from_bytes(bundle.raw_bytes));
                    let lw = self.logical_viewport.width;
                    let lh = self.logical_viewport.height;
                    let needs_async_rebake = bundle.initial_set.as_ref().is_some_and(|set| {
                        (set.viewport_w as f32 - lw).abs() > 2.0
                            || (set.viewport_h as f32 - lh).abs() > 2.0
                    });
                    self.mica_bake_gen = self.mica_bake_gen.wrapping_add(1);
                    self.mica_wallpaper_src = bundle.source;
                    self.mica_dashboard_set = bundle.initial_set;
                    if needs_async_rebake {
                        if let Some(ref src) = self.mica_wallpaper_src {
                            let bake_gen = self.mica_bake_gen;
                            let src_clone = src.clone();
                            return perform_blocking(
                                move || Box::new(src_clone.bake_dashboard_set(lw, lh)),
                                move |set| UiMessage::MicaViewportRebaked { bake_gen, set },
                            );
                        }
                    }
                }
                Task::none()
            }
            UiMessage::WallpaperThumbLoaded { slot_idx, bytes } => {
                if slot_idx < 8 {
                    if let Ok(raw) = bytes {
                        self.wallpaper_thumbs[slot_idx] = render_wallpaper_thumb_handle(&raw)
                            .or_else(|| Some(image::Handle::from_bytes(raw)));
                    }
                }
                Task::none()
            }
            UiMessage::LoginBackgroundLoaded(handle) => {
                // Keep the first successful load: the pre-login backdrop stays pinned to the official
                // default gray regardless of later main-screen wallpaper switches.
                if self.login_bg_image.is_none() {
                    self.login_bg_image = handle;
                }
                Task::none()
            }
            UiMessage::NativeDirectoryPicked(opt_dir) => {
                if let Some(picked) = opt_dir {
                    let label = shorten_path_for_pref(&picked);
                    return self.handle_storage_target_choice(picked, label);
                }
                // Inside `gamescope` (or when desktop has neither `kdialog` nor `zenity`), open handheld modal!
                if sharlayan_core::browser::is_gamescope_compositor()
                    || (CommandProbe::no_desktop_dialog())
                {
                    let initial = self.effective_storage_path().to_string_lossy().to_string();
                    self.quit_hold_started_at = None;
                    self.custom_path_modal = Some(initial);
                    open_steam_onscreen_keyboard();
                    return focus_custom_path_text_input();
                }
                Task::none()
            }
            UiMessage::ProtonRepairFinished(res) => {
                self.proton_repairing = false;
                self.verify_banner = match res {
                    Ok(msg) => msg,
                    Err(err) => format!("兼容层修复失败: {err}"),
                };
                if matches!(self.action_state, BottomActionState::Verifying) {
                    self.restore_idle_action_state_from_plan();
                }
                self.sanitize_dashboard_focus();
                Task::none()
            }
            UiMessage::StorageMigrationFinished(res) => {
                self.storage_migrating = false;
                self.migration_rx = None;
                self.migration_progress = None;
                match res {
                    Ok((new_root, msg)) => {
                        self.verify_banner = msg;
                        self.commit_storage_target_switch(new_root)
                    }
                    Err(err) => {
                        self.verify_banner = format!("迁移文件失败: {err}");
                        self.restore_idle_action_state_from_plan();
                        self.sanitize_dashboard_focus();
                        Task::none()
                    }
                }
            }
            UiMessage::BootstrapLoaded {
                routes,
                feed,
                update_plan,
            } => {
                let mut extra_tasks = Vec::new();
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
                    }
                    if !f.wallpapers.is_empty() {
                        self.wallpaper_items = f.wallpapers.into_iter().take(7).collect();
                        self.sync_selected_wallpaper_slot();
                        for (i, wp) in self.wallpaper_items.iter().enumerate() {
                            let slot = i + 1;
                            if self.wallpaper_thumbs[slot].is_none() {
                                let item_clone = wp.clone();
                                extra_tasks.push(perform_blocking(
                                    move || {
                                        let bytes = load_or_fetch_wallpaper_item_bytes(&item_clone);
                                        (slot, bytes)
                                    },
                                    |(slot_idx, bytes)| UiMessage::WallpaperThumbLoaded {
                                        slot_idx,
                                        bytes,
                                    },
                                ));
                            }
                        }
                    }
                }
                self.reconcile_routes_with_world_status();

                let has_client = self
                    .client_root
                    .as_deref()
                    .is_some_and(is_valid_cn_client_root);
                if has_client {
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
                                self.pending_update_plan = None;
                                if !matches!(self.action_state, BottomActionState::Verifying) {
                                    let was_checking = matches!(
                                        self.action_state,
                                        BottomActionState::CheckingVersion
                                    );
                                    self.action_state = BottomActionState::Ready;
                                    self.progress_bento = ProgressBentoState::Hidden;
                                    if was_checking
                                        && self.screen == ScreenMode::Dashboard
                                        && self.can_launch_or_login()
                                        && self.focus == FocusId::BottomTab(DashboardTab::News)
                                    {
                                        self.focus = FocusId::BottomStartGame;
                                    }
                                }
                            } else {
                                let target_ver = plan
                                    .steps
                                    .last()
                                    .map(|s| s.version_view.clone())
                                    .filter(|s| !s.trim().is_empty())
                                    .unwrap_or_else(|| plan.target_v3_version.clone());
                                self.pending_update_plan = Some(plan);
                                self.action_state = BottomActionState::AwaitPatch;
                                self.progress_bento = ProgressBentoState::AwaitPatch {
                                    target_version: target_ver,
                                };
                            }
                        }
                        Err(err) => {
                            if matches!(self.action_state, BottomActionState::CheckingVersion) {
                                self.action_state =
                                    BottomActionState::DownloadError { is_install: false };
                                self.progress_bento = ProgressBentoState::DownloadError {
                                    ratio_0_to_1: 0.0,
                                    reason: err,
                                };
                            }
                        }
                    }
                } else {
                    self.action_state = BottomActionState::AwaitInstall;
                    self.progress_bento = ProgressBentoState::AwaitDownload;
                }

                self.sanitize_dashboard_focus();
                extra_tasks.push(self.ensure_active_banner_image_task());
                Task::batch(extra_tasks)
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
                self.daoyu_qr_gen = self.daoyu_qr_gen.wrapping_add(1);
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
                        self.daoyu_status_text =
                            format!("二维码获取失败: {}", clean_cas_user_error(&err));
                    }
                }
                Task::none()
            }
            UiMessage::DaoyuQrPolled { poll_gen, res } => {
                if poll_gen != self.daoyu_qr_gen
                    || self.screen != ScreenMode::Login
                    || self.active_rail != LoginRailItem::DaoyuQr
                {
                    return Task::none();
                }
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
                        self.daoyu_status_text =
                            format!("二维码已失效 ({})", clean_cas_user_error(&msg));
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
                        self.local_push_gen = self.local_push_gen.wrapping_add(1);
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
            UiMessage::LocalPushPolled { poll_gen, res } => {
                if poll_gen != self.local_push_gen
                    || self.screen != ScreenMode::Login
                    || self.active_rail != LoginRailItem::LocalHandheld
                    || self.wizard_step != LocalWizardStep::DaoyuPushConfirm
                {
                    return Task::none();
                }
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
                if self.download_control.is_paused()
                    && matches!(stage, PatchStageProgress::Downloading { .. })
                {
                    return Task::none();
                }
                match stage {
                    PatchStageProgress::Preparing { .. } => {
                        self.last_stage_was_applying = false;
                        self.action_state = BottomActionState::CountingResources;
                        self.progress_bento = ProgressBentoState::ResourcesCounting;
                    }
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
                        self.last_patch_ratio = ratio;
                        self.last_patch_bytes = (downloaded_bytes, total_bytes);
                        self.last_stage_was_applying = false;
                        self.action_state = BottomActionState::Downloading {
                            ratio_0_to_1: ratio,
                            dock_text: format_narrow_dock_progress(
                                "正在下载",
                                downloaded_bytes,
                                total_bytes,
                                bytes_per_sec,
                            ),
                        };
                        self.progress_bento = ProgressBentoState::Downloading {
                            percent_text: format!("{:.0}%", (ratio * 100.0).floor()),
                            ratio_0_to_1: ratio,
                            bytes_and_speed: format_bento_bytes_and_speed(
                                downloaded_bytes,
                                total_bytes,
                                bytes_per_sec,
                            ),
                            eta_text: format_bento_eta(
                                downloaded_bytes,
                                total_bytes,
                                bytes_per_sec,
                            ),
                        };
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
                        self.last_patch_ratio = ratio;
                        self.last_patch_bytes = (processed_bytes, total_bytes);
                        self.last_stage_was_applying = true;
                        self.action_state = BottomActionState::ApplyingPatch {
                            ratio_0_to_1: ratio,
                            dock_text: format_narrow_dock_progress(
                                "资源整理",
                                processed_bytes,
                                total_bytes,
                                bytes_per_sec,
                            ),
                        };
                        let bytes_and_speed = if total_bytes > 0 {
                            format_bento_bytes_and_speed(
                                processed_bytes,
                                total_bytes,
                                bytes_per_sec,
                            )
                        } else {
                            format!("已整理 {files_done} / {files_total} 个文件")
                        };
                        self.progress_bento = ProgressBentoState::AssetMerging {
                            percent_text: format!("{:.0}%", (ratio * 100.0).floor()),
                            ratio_0_to_1: ratio,
                            bytes_and_speed,
                            eta_text: format_bento_eta(processed_bytes, total_bytes, bytes_per_sec),
                        };
                    }
                }
                self.sanitize_dashboard_focus();
                Task::none()
            }
            UiMessage::AutoPatchFinished(res) => {
                self.patch_rx = None;
                self.download_control.set_paused(false);
                let was_install = self.patch_is_install;
                self.patch_is_install = false;
                let mut telemetry_task = Task::none();
                match res {
                    Ok((disp, v3)) => {
                        self.pending_update_plan = None;
                        self.binary_version_label = disp.clone();
                        self.version_label = format!("{disp} ({v3})");
                        self.action_state = BottomActionState::Ready;
                        self.progress_bento = ProgressBentoState::Hidden;
                        telemetry_task = self.spawn_storage_telemetry_task();
                        if self.screen == ScreenMode::Dashboard && self.can_launch_or_login() {
                            self.focus = FocusId::BottomStartGame;
                        }
                    }
                    Err(err) => {
                        if self.last_stage_was_applying {
                            self.action_state = BottomActionState::AssetMergeError;
                            self.progress_bento = ProgressBentoState::AssetMergedError {
                                ratio_0_to_1: self.last_patch_ratio,
                                reason: err,
                            };
                        } else {
                            self.action_state = BottomActionState::DownloadError {
                                is_install: was_install,
                            };
                            self.progress_bento = ProgressBentoState::DownloadError {
                                ratio_0_to_1: self.last_patch_ratio,
                                reason: err,
                            };
                        }
                    }
                }
                self.sanitize_dashboard_focus();
                telemetry_task
            }
            UiMessage::VerifyFinished(res) => {
                self.verify_running = false;
                match res {
                    Ok(summary) => {
                        self.verify_banner = summary;
                    }
                    Err(err) => {
                        self.verify_banner = format!("校验提示: {err}");
                    }
                }
                self.restore_idle_action_state_from_plan();
                self.sanitize_dashboard_focus();
                Task::none()
            }
            UiMessage::MintTicketAndExitFinished(res) => match res {
                Ok((ticket, refreshed_session)) => {
                    self.flush_pending_config_save();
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
                    self.action_state = BottomActionState::Ready;
                    self.daoyu_expired = false;
                    self.daoyu_status_text =
                        format!("登录态已过期 ({})", clean_cas_user_error(&err));
                    self.enter_login_screen()
                }
            },
        }
    }

    fn sync_selected_wallpaper_slot(&mut self) {
        let Some(configured_key) = self
            .launcher_cfg
            .wallpaper_key
            .as_ref()
            .filter(|k| !k.trim().is_empty() && !k.eq_ignore_ascii_case("default"))
        else {
            self.selected_wallpaper_slot = 0;
            return;
        };
        if let Some(pos) = self
            .wallpaper_items
            .iter()
            .position(|it| wallpaper_key_for_item(it).eq_ignore_ascii_case(configured_key))
        {
            self.selected_wallpaper_slot = pos + 1;
        }
    }

    fn on_tick_80ms(&mut self) -> Task<UiMessage> {
        let mut tasks = Vec::new();
        let now = Instant::now();
        self.flush_config_save_if_due(now);

        // 0. Check press-and-hold Quit Launcher timer (`900ms`), strictly locked during critical tasks & overlays
        let on_dashboard = self.screen == ScreenMode::Dashboard;
        let has_overlay = self.has_active_pref_overlay();
        let has_critical = self.has_critical_background_task();
        if should_complete_quit_hold(
            &mut self.quit_hold_started_at,
            now,
            on_dashboard,
            has_overlay,
            has_critical,
        ) {
            self.flush_pending_config_save();
            self.stop_lan_session();
            self.cancel_local_push_if_any();
            if let Ok(mut guard) = self.decision_sink.lock() {
                *guard = GuiExitDecision::QuitLauncher;
            }
            return iced::exit();
        }

        if self.has_blocking_task_modal() {
            self.modal_pulse_tick = self.modal_pulse_tick.wrapping_add(1);
        }

        // 0b. Poll background storage migration progress/completion channel
        let mut mig_done: Option<Result<(PathBuf, String), String>> = None;
        let mut latest_mig_prog: Option<(u64, u64, f64)> = None;
        if let Some(ref rx) = self.migration_rx {
            while let Ok(msg) = rx.try_recv() {
                match msg {
                    MigrationWorkerMsg::Progress {
                        copied_bytes,
                        total_bytes,
                        bytes_per_sec,
                    } => latest_mig_prog = Some((copied_bytes, total_bytes, bytes_per_sec)),
                    MigrationWorkerMsg::Finished(res) => mig_done = Some(res),
                }
            }
        }
        if let Some((copied, total, bps)) = latest_mig_prog {
            let ratio = if total > 0 {
                (copied as f64 / total as f64).clamp(0.0, 1.0) as f32
            } else {
                0.0
            };
            self.migration_progress = Some((
                ratio,
                format_bento_bytes_and_speed(copied, total, bps),
                format_bento_eta(copied, total, bps),
            ));
        }
        if let Some(res) = mig_done {
            tasks.push(self.update(UiMessage::StorageMigrationFinished(res)));
        }

        // 0c. Poll background self-update download & atomic replacement channel
        let mut self_upd_done: Option<Result<PathBuf, String>> = None;
        let mut latest_self_upd_prog: Option<(u64, u64, f64)> = None;
        if let Some(ref rx) = self.self_update_rx {
            while let Ok(msg) = rx.try_recv() {
                match msg {
                    SelfUpdateWorkerMsg::Progress {
                        downloaded_bytes,
                        total_bytes,
                        bytes_per_sec,
                    } => {
                        latest_self_upd_prog = Some((downloaded_bytes, total_bytes, bytes_per_sec))
                    }
                    SelfUpdateWorkerMsg::Finished(res) => self_upd_done = Some(res),
                }
            }
        }
        if let Some((dl, tot, bps)) = latest_self_upd_prog {
            let ratio = if tot > 0 {
                (dl as f64 / tot as f64).clamp(0.0, 1.0) as f32
            } else {
                0.0
            };
            self.self_update_progress = Some((
                ratio,
                format_bento_bytes_and_speed(dl, tot, bps),
                format_bento_eta(dl, tot, bps),
            ));
        }
        if let Some(res) = self_upd_done {
            tasks.push(self.update(UiMessage::SelfUpdateApplyFinished(res)));
        }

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
                        let poll_gen = self.daoyu_qr_gen;
                        let ch_clone = challenge.clone();
                        let area = self.selected_area_id.clone();
                        tasks.push(perform_blocking(
                            move || {
                                let cas = SdoCasClient::new();
                                cas.poll_qr_login(&ch_clone, &area)
                            },
                            move |res| UiMessage::DaoyuQrPolled { poll_gen, res },
                        ));
                    }
                }
            }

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
                        let poll_gen = self.local_push_gen;
                        let ch_clone = ch.clone();
                        let area = self.selected_area_id.clone();
                        tasks.push(perform_blocking(
                            move || {
                                let cas = SdoCasClient::new();
                                cas.poll_daoyu_push(&ch_clone, &area)
                            },
                            move |res| UiMessage::LocalPushPolled { poll_gen, res },
                        ));
                    }
                }
            }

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
        if act == GamepadAction::ConfirmReleased {
            self.quit_hold_started_at = None;
            return Task::none();
        }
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
        // 0. Non-dismissible blocking task modal locks all gamepad actions (including Quit/Tabs)
        if self.has_blocking_task_modal() {
            return Task::none();
        }

        // 1. 5-Key Reinstall Confirmation Modal intercepts all gamepad inputs
        if self.reinstall_modal.is_some() {
            if act == GamepadAction::Menu {
                return self.update(UiMessage::ClosePrefOverlay);
            }
            for candidate in ReinstallChallengeKey::ALL {
                if candidate.matches_gamepad(act) {
                    return self.update(UiMessage::ReinstallKeyPressed(candidate));
                }
            }
            return Task::none();
        }

        // 2. Custom Storage Path modal intercepts Back / Confirm
        if self.custom_path_modal.is_some() {
            return match act {
                GamepadAction::Back | GamepadAction::Menu => {
                    self.update(UiMessage::ClosePrefOverlay)
                }
                GamepadAction::Confirm => self.update(UiMessage::SubmitCustomStoragePathModal),
                _ => Task::none(),
            };
        }

        // 2.5. Acknowledgements modal intercepts Up/Down/RightStick scroll & Back/Confirm
        if self.acknowledgements_modal {
            return match act {
                GamepadAction::Move(FocusDir::Up) | GamepadAction::RightStick(FocusDir::Up) => {
                    scrollable::scroll_by(
                        scrollable::Id::new(ACKNOWLEDGEMENTS_SCROLL_ID),
                        scrollable::AbsoluteOffset { x: 0.0, y: -72.0 },
                    )
                }
                GamepadAction::Move(FocusDir::Down)
                | GamepadAction::RightStick(FocusDir::Down) => scrollable::scroll_by(
                    scrollable::Id::new(ACKNOWLEDGEMENTS_SCROLL_ID),
                    scrollable::AbsoluteOffset { x: 0.0, y: 72.0 },
                ),
                GamepadAction::Back | GamepadAction::Menu | GamepadAction::Confirm => {
                    self.update(UiMessage::ClosePrefOverlay)
                }
                _ => Task::none(),
            };
        }

        // 3. Preferences Context Menu intercepts D-Pad Up/Down, Confirm, Back
        if let Some(ref mut modal) = self.pref_context_menu {
            return match act {
                GamepadAction::Move(FocusDir::Up) => {
                    modal.focused_idx = modal.focused_idx.saturating_sub(1);
                    Task::none()
                }
                GamepadAction::Move(FocusDir::Down) => {
                    if !modal.items.is_empty() {
                        modal.focused_idx = (modal.focused_idx + 1).min(modal.items.len() - 1);
                    }
                    Task::none()
                }
                GamepadAction::Confirm => {
                    let idx = modal.focused_idx;
                    self.update(UiMessage::ActivateContextMenuItem(idx))
                }
                GamepadAction::Back | GamepadAction::Menu => {
                    self.update(UiMessage::ClosePrefOverlay)
                }
                _ => Task::none(),
            };
        }

        // 4. Normal 3-Tab Dashboard navigation
        match act {
            GamepadAction::Move(dir) => {
                let prev = self.focus;
                let next = next_dashboard_focus(prev, dir, self.dashboard_focus_ctx());
                if next != prev {
                    self.quit_hold_started_at = None;
                }
                self.focus = next;
                if let FocusId::PrefSidebar(cat) = next {
                    if cat != self.active_pref_cat {
                        return self.update(UiMessage::SelectPrefCategory(cat));
                    }
                }
                if matches!(next, FocusId::PrefItem(_) | FocusId::PrefWallpaper(_)) {
                    return self.snap_pref_body_for_focus();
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
            GamepadAction::ConfirmReleased => {
                self.quit_hold_started_at = None;
                Task::none()
            }
            GamepadAction::BumperLeft => self.update(UiMessage::PrevDashboardTab),
            GamepadAction::BumperRight => self.update(UiMessage::NextDashboardTab),
            GamepadAction::TriggerLeft => {
                self.quit_hold_started_at = None;
                self.focus = bottom_bar_trigger_jump(self.focus, true, self.can_launch_or_login());
                Task::none()
            }
            GamepadAction::TriggerRight => {
                self.quit_hold_started_at = None;
                self.focus = bottom_bar_trigger_jump(self.focus, false, self.can_launch_or_login());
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
            GamepadAction::Back => {
                if matches!(self.focus, FocusId::PrefItem(_) | FocusId::PrefWallpaper(_)) {
                    self.focus = FocusId::PrefSidebar(self.active_pref_cat);
                }
                Task::none()
            }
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
            FocusId::NewsProgressBento => self.update(UiMessage::ProgressBentoActionPressed),
            FocusId::PrefSidebar(cat) => self.update(UiMessage::SelectPrefCategory(cat)),
            FocusId::PrefWallpaper(slot) => self.update(UiMessage::SelectWallpaperSlot(slot)),
            FocusId::PrefItem(idx) => self.activate_focused_pref_item(idx),
            FocusId::BottomQuit => self.update(UiMessage::QuitHoldStarted),
            FocusId::BottomTab(tab) => self.update(UiMessage::SelectDashboardTab(tab)),
            FocusId::BottomStartGame => self.update(UiMessage::StartGamePressed),
            _ => Task::none(),
        }
    }

    fn activate_focused_pref_item(&mut self, idx: usize) -> Task<UiMessage> {
        match self.active_pref_cat {
            PrefCategory::GameAndEnv => match idx {
                0 => self.update(UiMessage::OpenExternalUrl("https://i.sdo.com/".to_string())),
                1 => {
                    if self.saved_session.is_some() {
                        self.update(UiMessage::ConfirmLogout)
                    } else {
                        self.enter_login_screen()
                    }
                }
                2 => {
                    if self.storage_migrating {
                        Task::none()
                    } else {
                        self.update(UiMessage::OpenPrefContextMenu(
                            PrefContextMenuKind::StorageLocation,
                        ))
                    }
                }
                3 => self.update(UiMessage::OpenPrefContextMenu(
                    PrefContextMenuKind::ProtonVersion,
                )),
                4 => {
                    if self.proton_repairing {
                        Task::none()
                    } else {
                        self.update(UiMessage::RepairProtonPrefixPressed)
                    }
                }
                5 => self.update(UiMessage::OpenPrefContextMenu(
                    PrefContextMenuKind::EntryDataCenter,
                )),
                6 => self.update(UiMessage::OpenPrefContextMenu(
                    PrefContextMenuKind::GameRepair,
                )),
                7 => {
                    if self.steam_shortcut_row_state().1 {
                        Task::none()
                    } else {
                        self.update(UiMessage::SteamShortcutRowPressed)
                    }
                }
                _ => Task::none(),
            },
            PrefCategory::NetworkAndUpdate => match idx {
                0 => self.update(UiMessage::FocusSpeedLimitInput),
                1 => self.update(UiMessage::OpenPrefContextMenu(
                    PrefContextMenuKind::AssetMergePreference,
                )),
                _ => Task::none(),
            },
            PrefCategory::Personalization => match idx {
                0 => self.update(UiMessage::OpenPrefContextMenu(
                    PrefContextMenuKind::ControllerStyle,
                )),
                _ => Task::none(),
            },
            PrefCategory::Information => match idx {
                0 => {
                    if self.self_update_checking || self.self_update_applying {
                        Task::none()
                    } else {
                        self.update(UiMessage::LauncherUpdateActionPressed)
                    }
                }
                1 => self.update(UiMessage::ToggleAutoCheckLauncherUpdate),
                5 => self.update(UiMessage::OpenAcknowledgementsModal),
                other => {
                    let url = match other {
                        2 => "https://github.com/Astrian/sharlayan",
                        3 => "https://github.com/Astrian/sharlayan/blob/main/README.md",
                        4 => "https://github.com/Astrian/sharlayan/blob/main/UNLICENSE",
                        6 => "https://ff.web.sdo.com/",
                        7 => "https://ff14risingstones.web.sdo.com/pc/index.html#/post",
                        8 => "https://ff.web.sdo.com/web8/index.html#/newstab/newscont/217463",
                        9 => "https://space.bilibili.com/6655514",
                        _ => return Task::none(),
                    };
                    self.update(UiMessage::OpenExternalUrl(url.to_string()))
                }
            },
        }
    }

    fn on_progress_bento_action_pressed(&mut self) -> Task<UiMessage> {
        match self.action_state {
            BottomActionState::AwaitInstall => self.prompt_or_begin_install(),
            BottomActionState::AwaitPatch => {
                if let Some(plan) = self.pending_update_plan.clone() {
                    self.start_auto_patch_worker(plan);
                }
                Task::none()
            }
            BottomActionState::Downloading { ratio_0_to_1, .. } => {
                self.download_control.set_paused(true);
                let (dl, tot) = self.last_patch_bytes;
                self.action_state = BottomActionState::DownloadPaused {
                    is_install: self.patch_is_install,
                };
                self.progress_bento = ProgressBentoState::DownloadPaused {
                    percent_text: format!("{:.0}%", (ratio_0_to_1 * 100.0).floor()),
                    ratio_0_to_1,
                    bytes_text: format_bento_bytes_only(dl, tot),
                };
                self.sanitize_dashboard_focus();
                Task::none()
            }
            BottomActionState::DownloadPaused { is_install } => {
                if self.patch_rx.is_some() {
                    self.download_control.set_paused(false);
                    let (dl, tot) = self.last_patch_bytes;
                    let ratio = self.last_patch_ratio;
                    self.action_state = BottomActionState::Downloading {
                        ratio_0_to_1: ratio,
                        dock_text: "正在下载 - 恢复中".to_string(),
                    };
                    self.progress_bento = ProgressBentoState::Downloading {
                        percent_text: format!("{:.0}%", (ratio * 100.0).floor()),
                        ratio_0_to_1: ratio,
                        bytes_and_speed: format_bento_bytes_only(dl, tot),
                        eta_text: "正在恢复...".to_string(),
                    };
                    self.sanitize_dashboard_focus();
                    Task::none()
                } else if is_install {
                    self.prompt_or_begin_install()
                } else {
                    Task::none()
                }
            }
            BottomActionState::DownloadError { is_install: true } => self.prompt_or_begin_install(),
            BottomActionState::DownloadError { is_install: false }
            | BottomActionState::AssetMergeError => {
                if let Some(plan) = self.pending_update_plan.clone() {
                    self.start_auto_patch_worker(plan);
                    Task::none()
                } else {
                    self.action_state = BottomActionState::CheckingVersion;
                    self.progress_bento = ProgressBentoState::ResourcesCounting;
                    spawn_bootstrap_task(self.client_root.clone())
                }
            }
            _ => Task::none(),
        }
    }

    fn prompt_or_begin_install(&mut self) -> Task<UiMessage> {
        if self
            .client_root
            .as_deref()
            .is_some_and(is_valid_cn_client_root)
        {
            self.action_state = BottomActionState::CheckingVersion;
            self.progress_bento = ProgressBentoState::Hidden;
            return spawn_bootstrap_task(self.client_root.clone());
        }
        self.start_full_install_worker();
        Task::none()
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
                            _ => {
                                classify_primary_password_attempt(&cas, &account, &secret, &area_id)
                            }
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

    fn handle_steam_shortcut_row_pressed(&mut self) -> Task<UiMessage> {
        if self.steam_shortcut_busy || is_gamescope_compositor() {
            return Task::none();
        }
        self.spawn_steam_shortcut_telemetry_task(true)
    }

    fn start_steam_shortcut_install_task(&mut self, restart_steam: bool) -> Task<UiMessage> {
        if self.steam_shortcut_busy {
            return Task::none();
        }
        self.steam_shortcut_busy = true;
        let steam_root = self.launcher_cfg.steam_root_path.clone();

        perform_blocking(
            move || {
                let was_running = is_steam_client_running();
                if was_running && restart_steam && !is_gamescope_compositor() {
                    graceful_shutdown_steam_and_wait(Duration::from_secs(18))?;
                }
                let out = install_sharlayan_steam_shortcut(
                    steam_root.as_deref(),
                    &EMBEDDED_STEAM_GRID_ARTWORK,
                )?;
                if was_running && restart_steam && !is_gamescope_compositor() {
                    relaunch_steam_background();
                }
                if out.was_updated_in_place {
                    Ok(format!(
                        "✓ 已同步 Steam 游戏库快捷方式路径与五件套封面 (AppID={})",
                        out.app_id
                    ))
                } else {
                    Ok(format!(
                        "✓ 已将 Sharlayan 与五件套封面添加至 Steam 游戏库 (AppID={})",
                        out.app_id
                    ))
                }
            },
            UiMessage::SteamShortcutInstallFinished,
        )
    }

    fn handle_launcher_update_action_pressed(&mut self) -> Task<UiMessage> {
        if self.self_update_checking || self.self_update_applying {
            return Task::none();
        }
        if let Some(cand) = self.available_self_update.clone() {
            if !cand.install_mode.can_self_update_in_place()
                || !has_embedded_release_signing_pubkey()
            {
                return self.update(UiMessage::OpenExternalUrl(cand.notes_url));
            }
            return self.start_self_update_apply_task(cand);
        }
        self.self_update_checking = true;
        perform_blocking(check_for_launcher_update, |res| {
            UiMessage::LauncherUpdateChecked { res, manual: true }
        })
    }

    fn start_self_update_apply_task(&mut self, cand: ReleaseUpdateCandidate) -> Task<UiMessage> {
        if !self.can_apply_self_update_now() {
            if !self.self_update_applying {
                self.verify_banner =
                    "当前正在整理合并资源、迁移游戏目录或执行其他锁定任务，请等待完成后再升级启动器。"
                        .to_string();
            }
            return Task::none();
        }
        let (tx, rx) = mpsc::channel::<SelfUpdateWorkerMsg>();
        self.self_update_applying = true;
        self.self_update_rx = Some(rx);
        self.self_update_progress = None;

        thread::spawn(move || {
            let tx_prog = tx.clone();
            let res = download_and_apply_self_update(&cand, move |dl, tot, bps| {
                let _ = tx_prog.send(SelfUpdateWorkerMsg::Progress {
                    downloaded_bytes: dl,
                    total_bytes: tot,
                    bytes_per_sec: bps,
                });
            });
            let _ = tx.send(SelfUpdateWorkerMsg::Finished(res));
        });

        Task::none()
    }

    fn start_proton_prefix_repair_task(&mut self) -> Task<UiMessage> {
        if self.proton_repairing
            || matches!(
                self.action_state,
                BottomActionState::Downloading { .. }
                    | BottomActionState::ApplyingPatch { .. }
                    | BottomActionState::Verifying
                    | BottomActionState::Launching
            )
        {
            return Task::none();
        }
        self.proton_repairing = true;

        let compat_dir = self
            .launcher_cfg
            .compat_data_path
            .clone()
            .unwrap_or_else(default_sharlayan_prefix_dir);
        let game_root = self.effective_storage_path();
        let preferred_proton = self.launcher_cfg.preferred_proton_name.clone();
        self.verify_banner = "正在初始化并修复 Proton 兼容层与 SDO 组件...".to_string();
        self.action_state = BottomActionState::Verifying;
        self.sanitize_dashboard_focus();

        perform_blocking(
            move || {
                let Some(proton) = discover_proton_with_preference(preferred_proton.as_deref())
                else {
                    return Err("未在系统中找到可用的 Steam Proton 运行时".to_string());
                };
                fs::create_dir_all(&compat_dir)
                    .map_err(|e| format!("无法创建兼容层目录 {}: {e}", compat_dir.display()))?;
                // Run `wineboot -u` inside the prefix to repair registry/DLL symlinks while keeping user saves intact!
                let status = proton
                    .command_in_prefix(&compat_dir, "wineboot", &["-u"])
                    .status()
                    .map_err(|e| format!("调用 Proton ({}) 失败: {e}", proton.proton_name))?;
                if !status.success() {
                    return Err(format!("wineboot 退出码异常: {status}"));
                }
                // Ensure standalone SDO runtime (`~/.sharlayan/sdo`) + `drive_c/FF14/{game,sdo}` symlinks + COM bridge!
                let sdo_dir = default_sharlayan_sdo_dir();
                let has_sdo = game_root
                    .join("sdo/sdologin/SdoLoginComServer.exe")
                    .is_file()
                    || sdo_dir.join("sdologin/SdoLoginComServer.exe").is_file();
                if !has_sdo {
                    let agent = build_patch_http_agent();
                    bootstrap_sdo_runtime_components(&agent, &sdo_dir, |_| {})?;
                }
                let prefix_ff14 = assemble_prefix_ff14_symlinks(&compat_dir, &game_root, &sdo_dir)?;
                prepare_prefix_compat(&proton, &compat_dir, &prefix_ff14)?;

                Ok(format!(
                    "✓ 已使用 {} 完成兼容层与 SDO 组件修复（角色宏与界面存档已保留）",
                    proton.proton_name
                ))
            },
            UiMessage::ProtonRepairFinished,
        )
    }

    fn start_verify_task(&mut self, kind: VerifyTaskKind) -> Task<UiMessage> {
        let Some(ref client_root) = self
            .client_root
            .clone()
            .filter(|p| is_valid_cn_client_root(p))
        else {
            self.verify_banner = "当前存储位置尚未安装客户端，无法执行校验。".to_string();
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
        let faster_label = AssetMergePreference::Faster.display_label_for_sdcard(self.is_sdcard_target);
        let label = match kind {
            VerifyTaskKind::FastCheck => "正在执行 2 秒快速元数据完整性校验...".to_string(),
            VerifyTaskKind::Phase1RecentRepair => {
                format!("正在优先回溯校验近期「{faster_label}」更新修改过的资源文件并自动修复...")
            }
            VerifyTaskKind::Phase2DeepRepair => {
                "正在执行全盘深度 MD5 校验与受损文件自动修复...".to_string()
            }
        };
        self.verify_running = true;
        self.verify_task_kind = kind;
        self.quit_hold_started_at = None;
        self.verify_banner = label;
        self.action_state = BottomActionState::Verifying;
        self.sanitize_dashboard_focus();

        perform_blocking(
            move || {
                let threads = thread::available_parallelism()
                    .map(|n| n.get())
                    .unwrap_or(4);
                let policy = IoSchedulePolicy::for_path(&root, threads);
                let idx_path = default_verify_index_path(&root);
                let mut verify_index = VerifyIndex::load_from(&idx_path);
                let agent = build_patch_http_agent();
                let t0 = Instant::now();

                match kind {
                    VerifyTaskKind::Phase1RecentRepair => {
                        verify_index.prune_recent_unverified(current_unix_timestamp_secs());
                        let (remote, report) = verify_cn_recent_unverified(
                            &agent,
                            &root,
                            &policy,
                            &mut verify_index,
                        )?;
                        let _ = verify_index.save_to(&idx_path);

                        if report.total_files == 0 {
                            return Ok(
                                "✓ 当前无待回溯的近期未校验文件；若需全量排查可选择「完整资源修复」。"
                                    .to_string(),
                            );
                        }
                        if report.is_clean() {
                            return Ok(format!(
                                "✓ 近期更新的 {} 个资源文件全部校验通过（耗时 {:.1}s）！若仍遇到资源异常，可再次打开「游戏资源修复」选择「完整资源修复」执行全盘深度校验。",
                                report.total_files,
                                t0.elapsed().as_secs_f64()
                            ));
                        }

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
                            "✓ 已定向定位并修复 {fixed} 个近期更新异常文件（总耗时 {:.1}s）！若仍有问题可继续执行「完整资源修复」。",
                            t0.elapsed().as_secs_f64()
                        ))
                    }
                    VerifyTaskKind::FastCheck | VerifyTaskKind::Phase2DeepRepair => {
                        let deep_and_repair = matches!(kind, VerifyTaskKind::Phase2DeepRepair);
                        let mode = if deep_and_repair {
                            VerifyMode::Deep
                        } else {
                            VerifyMode::Fast
                        };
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
                                "发现 {} 个异常文件，可在「游戏资源修复」中选择修复",
                                report.issues.len()
                            ))
                        }
                    }
                }
            },
            UiMessage::VerifyFinished,
        )
    }

    fn on_start_game_pressed(&mut self) -> Task<UiMessage> {
        match self.action_state {
            BottomActionState::AwaitInstall
            | BottomActionState::AwaitPatch
            | BottomActionState::DownloadPaused { .. }
            | BottomActionState::DownloadError { .. }
            | BottomActionState::AssetMergeError => {
                return self.on_progress_bento_action_pressed();
            }
            BottomActionState::Ready => {}
            _ => return Task::none(),
        }

        let Some(saved) = self.saved_session.clone() else {
            return self.enter_login_screen();
        };
        if !self.selected_area_open() {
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
        let controller_style = self.controller_style();

        // Dashboard follows the user-selected wallpaper; the pre-login screens are pinned to the
        // official default silver-mist `m_def.jpg` and must not react to wallpaper switches.
        let active_bg = self
            .mica_dashboard_set
            .as_ref()
            .and_then(|m| m.bg_cover.as_ref())
            .or(self.m_def_bg_image.as_ref());
        let login_bg = self.login_bg_image.as_ref();

        let content: Element<'_, UiMessage> = match self.screen {
            ScreenMode::GoodToKnow => view_good_to_know(GoodToKnowProps {
                palette: p,
                base_sans_font: self.base_sans_font,
                focus: self.focus,
                bg_image: login_bg,
            }),

            ScreenMode::Login => view_login(LoginViewProps {
                palette: p,
                controller_style,
                base_sans_font: self.base_sans_font,
                focus: self.focus,
                active_rail: self.active_rail,
                bg_image: login_bg,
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

                let proton_label = self.proton_display_label();
                let status_banner = if self.verify_banner.trim().is_empty() {
                    None
                } else {
                    Some(self.verify_banner.as_str())
                };

                let (steam_shortcut_label, steam_shortcut_disabled) =
                    self.steam_shortcut_row_state();
                let (upd_row_title, upd_right_label, upd_busy) = self.launcher_update_row_labels();
                let show_update_badge = self.show_launcher_update_badge();
                let upper_panel_size = crate::ui::mica::compute_upper_panel_dimensions(
                    self.logical_viewport.width,
                    self.logical_viewport.height,
                );

                let foreground = column![
                    view_upper_content(DashboardUpperProps {
                        palette: p,
                        controller_style,
                        focus: self.focus,
                        active_tab: self.active_dashboard_tab,
                        binary_version_label: &self.binary_version_label,
                        mica_set: self.mica_dashboard_set.as_ref(),
                        upper_panel_size,
                        banners: &self.banners,
                        active_banner_idx: self.active_banner_idx,
                        active_banner_image: active_banner_img,
                        news_items: &self.news_items,
                        topic_items: &self.topic_items,
                        selected_news_idx: self.selected_news_idx,
                        progress_bento: &self.progress_bento,
                        routes: &self.routes,
                        world_groups: &self.world_groups,
                        pref: PreferencesTabProps {
                            base_sans_font: self.base_sans_font,
                            active_category: self.active_pref_cat,
                            focus: self.focus,
                            mica_set: self.mica_dashboard_set.as_ref(),
                            upper_panel_size,
                            is_logged_in,
                            account_masked,
                            storage_display_label: &self.storage_display_label,
                            storage_free_space_footer: &self.storage_free_space_footer,
                            storage_migrating: self.storage_migrating,
                            is_sdcard_target: self.is_sdcard_target,
                            asset_merge_preference: self
                                .launcher_cfg
                                .effective_asset_merge_preference(),
                            speed_limit_input: &self.speed_limit_input,
                            speed_limit_editing: self.speed_limit_editing,
                            proton_display_label: proton_label,
                            proton_repairing: self.proton_repairing,
                            selected_dc_name: self.selected_area_name(),
                            steam_shortcut_label,
                            steam_shortcut_disabled,
                            launcher_update_row_title: upd_row_title,
                            launcher_update_right_label: upd_right_label,
                            launcher_update_busy: upd_busy,
                            launcher_update_badge: show_update_badge,
                            launcher_update_notes: self
                                .available_self_update
                                .as_ref()
                                .map(|c| c.notes.as_str())
                                .filter(|s| !s.is_empty()),
                            auto_check_launcher_update: self
                                .launcher_cfg
                                .auto_check_launcher_update,
                            controller_style,
                            wallpaper_thumbs: &self.wallpaper_thumbs,
                            selected_wallpaper_slot: self.selected_wallpaper_slot,
                            status_banner,
                        },
                    }),
                    view_bottom_bar(BottomBarProps {
                        palette: p,
                        controller_style,
                        focus: self.focus,
                        active_tab: self.active_dashboard_tab,
                        dc_indicator: self.dc_overall_indicator(),
                        pref_update_dot: show_update_badge,
                        is_logged_in,
                        account_masked,
                        selected_area_open: self.selected_area_open(),
                        quit_locked: self.has_critical_background_task(),
                        action_state: &self.action_state,
                        bottom_bar_mica: self.mica_dashboard_set.as_ref().map(|m| &m.bottom_bar),
                    }),
                ]
                .spacing(0.0)
                .width(Length::Fill)
                .height(Length::Fill);

                let mut root_stack = stack![].width(Length::Fill).height(Length::Fill);

                if let Some(bg_handle) = active_bg.filter(|_| !p.is_dark) {
                    root_stack = root_stack.push(
                        image(bg_handle.clone())
                            .width(Length::Fill)
                            .height(Length::Fill)
                            .content_fit(ContentFit::Cover),
                    );
                }
                root_stack = root_stack.push(foreground);

                // Floating Hold-to-Quit tooltip (`147:2887`) when Quit button is focused/hovered/held
                let show_quit_tooltip = !self.has_active_pref_overlay()
                    && !self.has_critical_background_task()
                    && (self.focus == FocusId::BottomQuit
                        || self.quit_hovered
                        || self.quit_hold_started_at.is_some());
                if show_quit_tooltip {
                    let hold_ratio = self.quit_hold_started_at.map(|t0| {
                        (t0.elapsed().as_secs_f32() / QUIT_HOLD_DURATION.as_secs_f32())
                            .clamp(0.0, 1.0)
                    });
                    root_stack =
                        root_stack.push(view_quit_hold_tooltip(controller_style, hold_ratio));
                }

                // Floating Preferences Modal Overlays
                if let Some(ref menu_modal) = self.pref_context_menu {
                    root_stack = root_stack.push(view_pref_context_menu_overlay(menu_modal, p));
                }
                if let Some((ref seq, matched_len)) = self.reinstall_modal {
                    root_stack = root_stack.push(view_reinstall_confirm_modal(
                        seq,
                        matched_len,
                        controller_style,
                        p,
                    ));
                }
                if let Some(ref custom_val) = self.custom_path_modal {
                    root_stack =
                        root_stack.push(view_custom_storage_path_modal(custom_val.as_str(), p));
                }
                if self.acknowledgements_modal {
                    root_stack =
                        root_stack.push(view_acknowledgements_modal(self.base_sans_font, p));
                }
                if self.has_blocking_task_modal() {
                    let pulse_phase = (self.modal_pulse_tick as f32) * 0.08;
                    let (title, detail, ratio, left_txt, right_txt) = if self.self_update_applying {
                        let ver = self
                            .available_self_update
                            .as_ref()
                            .map(|c| c.version.as_str())
                            .unwrap_or("新版本");
                        let detail = format!(
                            "正在下载并校验 Sharlayan v{ver}，更新完成后将自动重启启动器。"
                        );
                        match self.self_update_progress {
                            Some((r, ref l, ref rt)) => {
                                ("正在更新 Sharlayan", detail, Some(r), l.clone(), rt.clone())
                            }
                            None => (
                                "正在更新 Sharlayan",
                                detail,
                                None,
                                "正在连接下载源并校验签名...".to_string(),
                                String::new(),
                            ),
                        }
                    } else if self.steam_shortcut_busy {
                        (
                            "正在添加到 Steam 游戏库",
                            "正在安全同步 shortcuts.vdf 与五件套库艺术作品，请稍候...".to_string(),
                            None,
                            "请稍候...".to_string(),
                            String::new(),
                        )
                    } else if self.storage_migrating {
                        let detail = format!("目标位置：{}", self.migration_target_display);
                        match self.migration_progress {
                            Some((r, ref l, ref rt)) => {
                                ("正在迁移游戏文件", detail, Some(r), l.clone(), rt.clone())
                            }
                            None => (
                                "正在迁移游戏文件",
                                detail,
                                None,
                                "正在统计待迁移文件...".to_string(),
                                String::new(),
                            ),
                        }
                    } else if self.proton_repairing {
                        (
                            "正在修复 Proton 兼容层",
                            "正在重新初始化兼容层环境，角色宏与界面存档将被完整保留。".to_string(),
                            None,
                            "请稍候...".to_string(),
                            String::new(),
                        )
                    } else {
                        match self.verify_task_kind {
                            VerifyTaskKind::Phase1RecentRepair => {
                                let faster_label = AssetMergePreference::Faster
                                    .display_label_for_sdcard(self.is_sdcard_target);
                                (
                                    "正在回溯修复近期更新资源",
                                    format!(
                                        "正在对近期「{faster_label}」合并的资源文件执行定向 MD5 校验与自动修复。"
                                    ),
                                    None,
                                    "请稍候...".to_string(),
                                    String::new(),
                                )
                            }
                            VerifyTaskKind::Phase2DeepRepair => (
                                "正在修复游戏资源",
                                "正在执行全盘 MD5 深度校验并自动修复受损或缺失文件。".to_string(),
                                None,
                                "请稍候...".to_string(),
                                String::new(),
                            ),
                            VerifyTaskKind::FastCheck => (
                                "正在校验游戏完整性",
                                "正在执行快速元数据完整性校验...".to_string(),
                                None,
                                "请稍候...".to_string(),
                                String::new(),
                            ),
                        }
                    };
                    root_stack = root_stack.push(view_blocking_task_modal(
                        BlockingTaskModalProps {
                            title,
                            detail,
                            ratio_0_to_1: ratio,
                            progress_left: left_txt,
                            progress_right: right_txt,
                            pulse_phase,
                        },
                        p,
                    ));
                }

                root_stack.into()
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
// Formatting, Storage Helpers, Background Streams & Async Task Builders
// ============================================================================

struct CommandProbe;
impl CommandProbe {
    fn no_desktop_dialog() -> bool {
        !Path::new("/usr/bin/kdialog").is_file() && !Path::new("/usr/bin/zenity").is_file()
    }
}

fn normalize_client_root_candidate(path: &Path) -> PathBuf {
    if (path.join("ffxiv_dx11.exe").is_file() || path.join("ffxivgame.ver").is_file())
        && path
            .file_name()
            .and_then(|s| s.to_str())
            .is_some_and(|n| n.eq_ignore_ascii_case("game"))
    {
        if let Some(parent) = path.parent() {
            return parent.to_path_buf();
        }
    }
    path.to_path_buf()
}

fn expand_tilde_path(raw: &str) -> PathBuf {
    if let Some(rest) = raw.strip_prefix("~/") {
        if let Some(home) = env::var_os("HOME").map(PathBuf::from) {
            return home.join(rest);
        }
    }
    PathBuf::from(raw)
}

fn shorten_path_for_pref(path: &Path) -> String {
    if let Some(home) = env::var_os("HOME").map(PathBuf::from) {
        if let Ok(rel) = path.strip_prefix(&home) {
            return format!("~/{}", rel.display());
        }
    }
    let s = path.display().to_string();
    if s.chars().count() <= 28 {
        s
    } else {
        let tail: String = s
            .chars()
            .rev()
            .take(25)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        format!("…{tail}")
    }
}

fn migrate_client_directory_with_progress<F>(
    src_root: &Path,
    dst_root: &Path,
    mut on_progress: F,
) -> Result<(), String>
where
    F: FnMut(u64, u64, f64),
{
    fs::create_dir_all(dst_root)
        .map_err(|e| format!("创建目标目录 {} 失败: {e}", dst_root.display()))?;

    let mut total_bytes = 0u64;
    for sub in ["game", "boot", "sdo"] {
        let s = src_root.join(sub);
        if s.exists() {
            total_bytes = total_bytes.saturating_add(dir_total_bytes(&s));
        }
    }

    let mut copied_bytes = 0u64;
    let started = Instant::now();
    let mut last_emit = Instant::now();
    on_progress(0, total_bytes, 0.0);

    for sub in ["game", "boot", "sdo"] {
        let s = src_root.join(sub);
        if !s.exists() {
            continue;
        }
        let d = dst_root.join(sub);
        if fs::rename(&s, &d).is_ok() {
            copied_bytes = copied_bytes.saturating_add(dir_total_bytes(&d));
            let bps = copied_bytes as f64 / started.elapsed().as_secs_f64().max(0.001);
            on_progress(copied_bytes, total_bytes, bps);
            continue;
        }
        copy_dir_recursive_with_progress(
            &s,
            &d,
            total_bytes,
            &mut copied_bytes,
            started,
            &mut last_emit,
            &mut on_progress,
        )?;
        let _ = fs::remove_dir_all(&s);
    }
    let bps = copied_bytes as f64 / started.elapsed().as_secs_f64().max(0.001);
    on_progress(
        total_bytes.max(copied_bytes),
        total_bytes.max(copied_bytes),
        bps,
    );
    Ok(())
}

fn dir_total_bytes(path: &Path) -> u64 {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return 0;
    };
    if meta.is_file() {
        return meta.len();
    }
    if !meta.is_dir() {
        return 0;
    }
    let Ok(rd) = fs::read_dir(path) else {
        return 0;
    };
    let mut sum = 0u64;
    for entry in rd.flatten() {
        sum = sum.saturating_add(dir_total_bytes(&entry.path()));
    }
    sum
}

fn copy_dir_recursive_with_progress<F>(
    src: &Path,
    dst: &Path,
    total_bytes: u64,
    copied_bytes: &mut u64,
    started: Instant,
    last_emit: &mut Instant,
    on_progress: &mut F,
) -> Result<(), String>
where
    F: FnMut(u64, u64, f64),
{
    fs::create_dir_all(dst).map_err(|e| format!("mkdir {}: {e}", dst.display()))?;
    let entries = fs::read_dir(src).map_err(|e| format!("readdir {}: {e}", src.display()))?;
    let mut buf = vec![0u8; 4 * 1024 * 1024];
    for entry in entries {
        let entry = entry.map_err(|e| format!("direntry: {e}"))?;
        let sp = entry.path();
        let dp = dst.join(entry.file_name());
        let ft = entry.file_type().map_err(|e| format!("filetype: {e}"))?;
        if ft.is_dir() {
            copy_dir_recursive_with_progress(
                &sp,
                &dp,
                total_bytes,
                copied_bytes,
                started,
                last_emit,
                on_progress,
            )?;
        } else if ft.is_file() {
            let mut reader = File::open(&sp).map_err(|e| format!("open {}: {e}", sp.display()))?;
            let mut writer =
                File::create(&dp).map_err(|e| format!("create {}: {e}", dp.display()))?;
            loop {
                let n = reader
                    .read(&mut buf)
                    .map_err(|e| format!("read {}: {e}", sp.display()))?;
                if n == 0 {
                    break;
                }
                writer
                    .write_all(&buf[..n])
                    .map_err(|e| format!("write {}: {e}", dp.display()))?;
                *copied_bytes = copied_bytes.saturating_add(n as u64);
                if last_emit.elapsed() >= Duration::from_millis(150) {
                    *last_emit = Instant::now();
                    let bps = *copied_bytes as f64 / started.elapsed().as_secs_f64().max(0.001);
                    on_progress(*copied_bytes, total_bytes, bps);
                }
            }
        }
    }
    Ok(())
}

/// Formats narrow `174 × 60` Dock progress text (`72:400` `"正在下载 - 约 12m"` / `145:2637` `"资源整理 - 约 2m"`).
fn format_narrow_dock_progress(
    stage_prefix: &str,
    done_bytes: u64,
    total_bytes: u64,
    bytes_per_sec: f64,
) -> String {
    let clamped = done_bytes.min(total_bytes);
    if total_bytes > clamped && bytes_per_sec > 1024.0 {
        let rem_secs = (((total_bytes - clamped) as f64) / bytes_per_sec).ceil() as u64;
        let short_eta = if rem_secs >= 3600 {
            let h = (rem_secs + 1800) / 3600;
            format!("{h}h")
        } else if rem_secs >= 60 {
            let m = (rem_secs + 30) / 60;
            format!("{m}m")
        } else {
            format!("{}s", rem_secs.max(1))
        };
        format!("{stage_prefix} - 约 {short_eta}")
    } else if total_bytes > 0 {
        let pct = ((clamped as f64 / total_bytes as f64) * 100.0).floor() as u64;
        format!("{stage_prefix} - {pct}%")
    } else {
        stage_prefix.to_string()
    }
}

fn format_bento_bytes_only(done_bytes: u64, total_bytes: u64) -> String {
    const MIB: f64 = (1024 * 1024) as f64;
    const GIB: f64 = (1024 * 1024 * 1024) as f64;
    let clamped = if total_bytes > 0 {
        done_bytes.min(total_bytes)
    } else {
        done_bytes
    };
    if total_bytes >= 1024 * 1024 * 1024 {
        format!(
            "{:.1} GB / {:.1} GB",
            clamped as f64 / GIB,
            total_bytes as f64 / GIB
        )
    } else if total_bytes > 0 {
        format!(
            "{:.0} MB / {:.0} MB",
            clamped as f64 / MIB,
            total_bytes as f64 / MIB
        )
    } else {
        format!("{:.1} MB", clamped as f64 / MIB)
    }
}

fn format_bento_bytes_and_speed(done_bytes: u64, total_bytes: u64, bytes_per_sec: f64) -> String {
    let size_str = format_bento_bytes_only(done_bytes, total_bytes);
    if bytes_per_sec >= 1024.0 * 1024.0 {
        format!("{size_str} ({:.1} MB/s)", bytes_per_sec / (1024.0 * 1024.0))
    } else if bytes_per_sec > 1024.0 {
        format!("{size_str} ({:.0} KB/s)", bytes_per_sec / 1024.0)
    } else {
        size_str
    }
}

fn format_bento_eta(done_bytes: u64, total_bytes: u64, bytes_per_sec: f64) -> String {
    let clamped = done_bytes.min(total_bytes);
    if total_bytes > clamped && bytes_per_sec > 1024.0 {
        let rem_secs = (((total_bytes - clamped) as f64) / bytes_per_sec).ceil() as u64;
        let h = rem_secs / 3600;
        let m = (rem_secs % 3600) / 60;
        let s = rem_secs % 60;
        if h > 0 {
            format!("预计剩余 {h}h{m:02}m")
        } else if m > 0 {
            format!("预计剩余 {m}m{s:02}s")
        } else {
            format!("预计剩余 {s}s")
        }
    } else {
        String::new()
    }
}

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

fn map_runtime_event_reinstall_modal(
    event: Event,
    status: event::Status,
    _window: window::Id,
) -> Option<UiMessage> {
    if status != event::Status::Ignored {
        return None;
    }
    let Event::Keyboard(keyboard::Event::KeyPressed { key, .. }) = event else {
        return None;
    };
    match key {
        Key::Named(Named::Escape | Named::F1) => Some(UiMessage::ClosePrefOverlay),
        Key::Named(Named::ArrowUp) => Some(UiMessage::ReinstallKeyPressed(
            ReinstallChallengeKey::DpadUp,
        )),
        Key::Named(Named::ArrowDown) => Some(UiMessage::ReinstallKeyPressed(
            ReinstallChallengeKey::DpadDown,
        )),
        Key::Named(Named::ArrowLeft) => Some(UiMessage::ReinstallKeyPressed(
            ReinstallChallengeKey::DpadLeft,
        )),
        Key::Named(Named::ArrowRight) => Some(UiMessage::ReinstallKeyPressed(
            ReinstallChallengeKey::DpadRight,
        )),
        Key::Named(Named::Enter | Named::Space) => {
            Some(UiMessage::ReinstallKeyPressed(ReinstallChallengeKey::A))
        }
        Key::Character(ref c) => match c.as_str() {
            "a" | "A" => Some(UiMessage::ReinstallKeyPressed(ReinstallChallengeKey::A)),
            "b" | "B" => Some(UiMessage::ReinstallKeyPressed(ReinstallChallengeKey::B)),
            "x" | "X" => Some(UiMessage::ReinstallKeyPressed(ReinstallChallengeKey::X)),
            "y" | "Y" => Some(UiMessage::ReinstallKeyPressed(ReinstallChallengeKey::Y)),
            "m" | "M" => Some(UiMessage::ClosePrefOverlay),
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

fn should_complete_quit_hold(
    quit_hold_started_at: &mut Option<Instant>,
    now: Instant,
    on_dashboard: bool,
    has_overlay: bool,
    has_critical_task: bool,
) -> bool {
    if !on_dashboard || has_overlay || has_critical_task {
        *quit_hold_started_at = None;
        return false;
    }
    if let Some(hold_t0) = *quit_hold_started_at {
        if now.saturating_duration_since(hold_t0) >= QUIT_HOLD_DURATION {
            *quit_hold_started_at = None;
            return true;
        }
    }
    false
}

fn advance_reinstall_challenge_step(
    seq: &[ReinstallChallengeKey; 5],
    matched_len: &mut usize,
    key: ReinstallChallengeKey,
) -> bool {
    if seq.get(*matched_len) == Some(&key) {
        *matched_len += 1;
        *matched_len >= 5
    } else {
        *matched_len = 0;
        false
    }
}

fn map_runtime_event_dashboard_nav(
    event: Event,
    status: event::Status,
    _window: window::Id,
) -> Option<UiMessage> {
    if matches!(event, Event::Window(window::Event::Unfocused)) {
        return Some(UiMessage::QuitHoldReleased);
    }
    if let Event::Keyboard(keyboard::Event::KeyReleased {
        key: Key::Named(Named::Enter | Named::Space),
        ..
    }) = event
    {
        return Some(UiMessage::Gamepad(GamepadAction::ConfirmReleased));
    }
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
        Key::Named(Named::Enter | Named::Space) => Some(UiMessage::Gamepad(GamepadAction::Confirm)),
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
                if now.duration_since(last_tick) >= Duration::from_millis(80) {
                    last_tick = now;
                    if let Err(e) = output.try_send(UiMessage::Tick80ms) {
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

/// Runs blocking I/O (`ureq` / disk verification / Mica baking) on a dedicated OS thread with panic
/// isolation so worker panics or dropped channels always clear in-flight state instead of hanging.
fn perform_blocking<T, F, M>(work: F, map: M) -> Task<UiMessage>
where
    T: Send + 'static,
    F: FnOnce() -> T + Send + 'static,
    M: Fn(T) -> UiMessage + Send + Sync + 'static,
{
    let (tx, rx) = iced::futures::channel::oneshot::channel::<Result<T, ()>>();
    thread::spawn(move || {
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(work)).map_err(|_| ());
        let _ = tx.send(outcome);
    });
    Task::future(async move {
        match rx.await {
            Ok(Ok(val)) => map(val),
            Ok(Err(())) | Err(_) => UiMessage::BackgroundWorkerAborted(
                "后台工作线程意外中断，已安全恢复界面状态。".to_string(),
            ),
        }
    })
}

fn spawn_m_def_bg_task(
    client_root: Option<PathBuf>,
    compat_data: Option<PathBuf>,
    wallpaper_key: Option<String>,
    viewport: Size,
) -> Task<UiMessage> {
    perform_blocking(
        move || {
            let bytes = load_or_fetch_launcher_background(
                client_root.as_deref(),
                compat_data.as_deref(),
                wallpaper_key.as_deref(),
            )?;
            Some(Box::new(LoadedWallpaperMicaBundle::build_for_viewport(
                bytes,
                viewport.width,
                viewport.height,
            )))
        },
        UiMessage::MDefBackgroundLoaded,
    )
}

fn spawn_default_m_def_thumb_task(
    client_root: Option<PathBuf>,
    compat_data: Option<PathBuf>,
) -> Task<UiMessage> {
    perform_blocking(
        move || {
            load_or_fetch_m_def_background(client_root.as_deref(), compat_data.as_deref())
                .ok_or_else(|| "m_def.jpg unavailable".to_string())
        },
        |bytes| UiMessage::WallpaperThumbLoaded { slot_idx: 0, bytes },
    )
}

/// Loads the fixed official default `m_def.jpg` (silver-mist gray) backdrop for the pre-login
/// screens, independently of the user's main-screen wallpaper choice.
fn spawn_login_bg_task(
    client_root: Option<PathBuf>,
    compat_data: Option<PathBuf>,
) -> Task<UiMessage> {
    perform_blocking(
        move || {
            load_or_fetch_m_def_background(client_root.as_deref(), compat_data.as_deref())
                .map(image::Handle::from_bytes)
        },
        UiMessage::LoginBackgroundLoaded,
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

fn build_asset_merge_preference_menu_items(
    current: AssetMergePreference,
    is_sdcard_target: bool,
) -> Vec<PrefContextMenuItem> {
    vec![
        PrefContextMenuItem {
            section_header_above: None,
            divider_above: false,
            label: AssetMergePreference::Better
                .display_label_for_sdcard(is_sdcard_target)
                .to_string(),
            sublabel: None,
            checked: current == AssetMergePreference::Better,
            dangerous: false,
            action: ContextMenuAction::SelectAssetMergePreference(AssetMergePreference::Better),
        },
        PrefContextMenuItem {
            section_header_above: None,
            divider_above: false,
            label: AssetMergePreference::Faster
                .display_label_for_sdcard(is_sdcard_target)
                .to_string(),
            sublabel: None,
            checked: current == AssetMergePreference::Faster,
            dangerous: false,
            action: ContextMenuAction::SelectAssetMergePreference(AssetMergePreference::Faster),
        },
    ]
}

fn build_game_repair_menu_items(
    pending_recent_count: usize,
    is_sdcard_target: bool,
) -> Vec<PrefContextMenuItem> {
    let mut items = Vec::with_capacity(4);
    if pending_recent_count > 0 {
        let faster_label = AssetMergePreference::Faster.display_label_for_sdcard(is_sdcard_target);
        items.push(PrefContextMenuItem {
            section_header_above: None,
            divider_above: false,
            label: "近期更新定向修复（推荐）".to_string(),
            sublabel: Some(format!(
                "优先校验并单文件修复近期「{faster_label}」合并的 {pending_recent_count} 个资源文件"
            )),
            checked: false,
            dangerous: false,
            action: ContextMenuAction::RunPhase1RecentRepair,
        });
    }
    items.push(PrefContextMenuItem {
        section_header_above: None,
        divider_above: false,
        label: "快速完整性校验".to_string(),
        sublabel: Some(if pending_recent_count > 0 {
            "校验全部文件大小、索引及近期修改记录".to_string()
        } else {
            "约 2 秒校验全部文件大小与索引".to_string()
        }),
        checked: false,
        dangerous: false,
        action: ContextMenuAction::RunFastVerify,
    });
    items.push(PrefContextMenuItem {
        section_header_above: None,
        divider_above: false,
        label: if pending_recent_count > 0 {
            "完整资源修复（全盘深度校验）".to_string()
        } else {
            "完整资源修复".to_string()
        },
        sublabel: Some("全盘 MD5 校验并单文件修复异常资源".to_string()),
        checked: false,
        dangerous: false,
        action: ContextMenuAction::RunDeepRepair,
    });
    items.push(PrefContextMenuItem {
        section_header_above: None,
        divider_above: true,
        label: "重新安装游戏".to_string(),
        sublabel: None,
        checked: false,
        dangerous: true,
        action: ContextMenuAction::OpenReinstallModal,
    });
    items
}

fn reconcile_routes_one_way_maintenance(
    routes: &mut [DataCenterRoute],
    world_groups: &[sharlayan_cn::news::CnAreaWorldGroup],
) {
    if world_groups.is_empty() {
        return;
    }
    for route in routes {
        if let Some(grp) = world_groups
            .iter()
            .find(|g| g.area_name == route.name && !g.worlds.is_empty())
        {
            if !grp.worlds.iter().any(|w| w.running) {
                route.is_open = false;
                route.status_label = "维护中".to_string();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sharlayan_cn::news::SECONDARY_PORTAL_LINKS;

    #[test]
    fn config_save_debounce_coalesces_keystrokes_and_preserves_final_value() {
        let t0 = Instant::now();
        let mut debounce = ConfigSaveDebounce::default();

        debounce.mark_dirty(t0);
        assert!(debounce.dirty);
        assert!(
            !debounce.take_if_due(t0),
            "a fresh keystroke must not trigger an immediate fsync"
        );

        // Later keystrokes push the deadline out instead of accumulating writes.
        let t1 = t0 + CONFIG_SAVE_DEBOUNCE / 2;
        debounce.mark_dirty(t1);
        assert!(!debounce.take_if_due(t1 + CONFIG_SAVE_DEBOUNCE / 2));
        assert!(debounce.take_if_due(t1 + CONFIG_SAVE_DEBOUNCE));
        assert!(
            !debounce.take_if_due(t1 + CONFIG_SAVE_DEBOUNCE),
            "a flushed pending value must not be written twice"
        );

        // Blur / tab switch / exit force the last value out even before the deadline.
        let t2 = t1 + Duration::from_secs(1);
        debounce.mark_dirty(t2);
        assert!(debounce.take_pending());
        assert!(!debounce.take_pending());
    }

    #[test]
    fn computes_dc_overall_indicator_green_yellow_red() {
        let mut routes = default_fallback_routes();
        assert_eq!(
            compute_dc_overall_indicator(&routes),
            DcOverallIndicator::Green
        );

        routes[1].is_open = false;
        assert_eq!(
            compute_dc_overall_indicator(&routes),
            DcOverallIndicator::Yellow
        );

        for r in &mut routes {
            r.is_open = false;
        }
        assert_eq!(
            compute_dc_overall_indicator(&routes),
            DcOverallIndicator::Red
        );
    }

    #[test]
    fn paused_patch_download_blocks_self_update_hot_restart() {
        for is_install in [true, false] {
            assert!(
                SharlayanGuiApp::self_update_blocked_by_action(
                    &BottomActionState::DownloadPaused { is_install }
                ),
                "DownloadPaused {{ is_install: {is_install} }} must block self-update"
            );
        }
        assert!(SharlayanGuiApp::self_update_blocked_by_action(
            &BottomActionState::Downloading {
                ratio_0_to_1: 0.5,
                dock_text: "50%".into(),
            }
        ));
        assert!(SharlayanGuiApp::self_update_blocked_by_action(
            &BottomActionState::ApplyingPatch {
                ratio_0_to_1: 0.4,
                dock_text: "资源整理".into(),
            }
        ));
        assert!(SharlayanGuiApp::self_update_blocked_by_action(
            &BottomActionState::Verifying
        ));
        assert!(SharlayanGuiApp::self_update_blocked_by_action(
            &BottomActionState::CountingResources
        ));
        assert!(SharlayanGuiApp::self_update_blocked_by_action(
            &BottomActionState::Launching
        ));
        assert!(!SharlayanGuiApp::self_update_blocked_by_action(
            &BottomActionState::Ready
        ));
        assert!(!SharlayanGuiApp::self_update_blocked_by_action(
            &BottomActionState::DownloadError { is_install: false }
        ));
    }

    #[test]
    fn classifies_risk_control_vs_regular_password_errors() {
        assert!(is_cas_risk_control_error(
            "异地登录触发风控 (code=-105, type=1)"
        ));
        assert!(is_cas_risk_control_error(
            "需要图形验证码 (code=-101, type=1)"
        ));
        assert!(!is_cas_risk_control_error(
            "密码错误，请重新输入 (code=-10515003, type=1)"
        ));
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

        let touch_ev = Event::Touch(touch::Event::FingerPressed {
            id: touch::Finger(1),
            position: iced::Point::new(520.0, 136.0),
        });
        assert!(matches!(
            map_runtime_event_login_nav(touch_ev, event::Status::Captured, win),
            Some(UiMessage::PointerFocusedInput)
        ));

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
    fn narrow_dock_and_reinstall_challenge_match_figma_specs() {
        assert_eq!(
            format_narrow_dock_progress(
                "正在下载",
                100 * 1024 * 1024,
                460 * 1024 * 1024,
                1024.0 * 1024.0
            ),
            "正在下载 - 约 6m"
        );
        assert_eq!(
            format_narrow_dock_progress("资源整理", 0, 7200 * 1024 * 1024, 2.0 * 1024.0 * 1024.0),
            "资源整理 - 约 1h"
        );
        assert!(ReinstallChallengeKey::DpadUp.matches_gamepad(GamepadAction::Move(FocusDir::Up)));
        assert!(ReinstallChallengeKey::Y.matches_gamepad(GamepadAction::ShortcutY));
        assert!(!ReinstallChallengeKey::A.matches_gamepad(GamepadAction::Back));
    }

    #[test]
    fn adaptive_canvas_scale_cancels_gamescope_edid_and_fits_steam_containers() {
        let (app_scale, eff) =
            compute_canvas_window_scale(Size::new(640.0, 360.0), 3.0).expect("valid metrics");
        assert!((app_scale - (2.0 / 3.0)).abs() < 1e-5);
        assert!((eff - 2.0).abs() < 1e-5);

        let (app_scale, eff) =
            compute_canvas_window_scale(Size::new(1920.0, 1080.0), 1.0).expect("valid metrics");
        assert!((app_scale - 2.0).abs() < 1e-5);
        assert!((eff - 2.0).abs() < 1e-5);

        let (app_scale, eff) =
            compute_canvas_window_scale(Size::new(640.0, 400.0), 2.0).expect("valid metrics");
        assert!((app_scale - (2.0 / 3.0)).abs() < 1e-5);
        assert!((eff - (4.0 / 3.0)).abs() < 1e-5);

        let (app_scale, eff) =
            compute_canvas_window_scale(Size::new(1920.0 / 1.75, 1080.0 / 1.75), 1.75)
                .expect("valid metrics");
        assert!((app_scale - (2.0 / 1.75)).abs() < 1e-5);
        assert!((eff - 2.0).abs() < 1e-5);

        assert!(compute_canvas_window_scale(Size::new(0.0, 0.0), 1.0).is_none());
    }

    #[test]
    fn window_icon_rasterizes_and_streaming_migration_preserves_client_tree() {
        assert!(
            load_sharlayan_window_icon().is_some(),
            "embedded sharlayan.svg must rasterize cleanly into a 128x128 window::Icon"
        );

        let base = PathBuf::from(format!(
            "/tmp/sharlayan-qa-migration-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&base);

        let src = base.join("src_client");
        let dst_copy = base.join("dst_cross_fs");
        let dst_move = base.join("dst_move");
        fs::create_dir_all(src.join("game/sqpack/ffxiv")).unwrap();
        fs::create_dir_all(src.join("sdo/sdologin")).unwrap();

        let payload_dat = vec![0x5Au8; 384 * 1024];
        let payload_sdo = b"SDO_LOGIN_RUNTIME_DLL".to_vec();
        fs::write(
            src.join("game/sqpack/ffxiv/000000.win32.dat0"),
            &payload_dat,
        )
        .unwrap();
        fs::write(src.join("sdo/sdologin/sdologin.dll"), &payload_sdo).unwrap();

        // 1. Directly exercise `copy_dir_recursive_with_progress` (the cross-mount 4 MiB streaming path!)
        let total = dir_total_bytes(&src);
        assert_eq!(total, (payload_dat.len() + payload_sdo.len()) as u64);
        let mut copied = 0u64;
        let t0 = Instant::now();
        let mut last_emit = Instant::now();
        let mut max_reported = 0u64;
        copy_dir_recursive_with_progress(
            &src,
            &dst_copy,
            total,
            &mut copied,
            t0,
            &mut last_emit,
            &mut |done, tot, _bps| {
                assert!(done <= tot);
                max_reported = max_reported.max(done);
            },
        )
        .expect("cross-filesystem streaming copy must succeed");
        assert_eq!(copied, total);
        assert_eq!(
            fs::read(dst_copy.join("game/sqpack/ffxiv/000000.win32.dat0")).unwrap(),
            payload_dat
        );
        assert_eq!(
            fs::read(dst_copy.join("sdo/sdologin/sdologin.dll")).unwrap(),
            payload_sdo
        );

        // 2. Exercise `migrate_client_directory_with_progress` end-to-end
        let mut saw_completion = false;
        migrate_client_directory_with_progress(&src, &dst_move, |done, tot, _bps| {
            if tot > 0 && done == tot {
                saw_completion = true;
            }
        })
        .expect("full client directory migration must succeed");
        assert!(saw_completion);
        assert_eq!(
            fs::read(dst_move.join("game/sqpack/ffxiv/000000.win32.dat0")).unwrap(),
            payload_dat
        );
        assert_eq!(
            fs::read(dst_move.join("sdo/sdologin/sdologin.dll")).unwrap(),
            payload_sdo
        );

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn one_way_maintenance_reconciliation_never_reopens_closed_datacenter() {
        use sharlayan_cn::news::{CnAreaWorldGroup, CnWorldStatus};
        use std::collections::BTreeMap;

        let mut routes = vec![
            DataCenterRoute {
                id: "8".into(),
                name: "豆豆柴".into(),
                is_open: false,
                status_label: "停机维护".into(),
                launch_params: BTreeMap::new(),
            },
            DataCenterRoute {
                id: "1".into(),
                name: "陆行鸟".into(),
                is_open: true,
                status_label: "开放".into(),
                launch_params: BTreeMap::new(),
            },
        ];

        let groups = vec![
            CnAreaWorldGroup {
                area_name: "豆豆柴".into(),
                worlds: vec![
                    CnWorldStatus {
                        name: "水晶塔".into(),
                        running: true,
                        transfer_out: true,
                        transfer_in: true,
                        can_create_char: true,
                        is_new_preferred: false,
                        is_preferred: false,
                    },
                    CnWorldStatus {
                        name: "银泪湖".into(),
                        running: false,
                        transfer_out: false,
                        transfer_in: false,
                        can_create_char: false,
                        is_new_preferred: false,
                        is_preferred: false,
                    },
                ],
            },
            CnAreaWorldGroup {
                area_name: "陆行鸟".into(),
                worlds: vec![CnWorldStatus {
                    name: "拉诺西亚".into(),
                    running: false,
                    transfer_out: true,
                    transfer_in: true,
                    can_create_char: false,
                    is_new_preferred: false,
                    is_preferred: false,
                }],
            },
        ];

        reconcile_routes_one_way_maintenance(&mut routes, &groups);

        // 1. Closed DC (`server.json` `open = 0`) MUST stay closed even if a sub-world reports `running = true`!
        assert!(
            !routes[0].is_open,
            "closed DC must never be reopened by partial world running state"
        );
        assert_eq!(routes[0].status_label, "停机维护");

        // 2. Open DC (`server.json` `open = 1`) with 0 running worlds MUST be forced to `维护中`!
        assert!(!routes[1].is_open);
        assert_eq!(routes[1].status_label, "维护中");
    }

    #[test]
    fn hold_to_quit_5key_reinstall_challenge_and_ui_convention_constants_hold() {
        use crate::ui::mica::compute_upper_panel_dimensions;
        use crate::ui::theme::{
            BOTTOM_BAR_HEIGHT, BOTTOM_BAR_MARGIN, BOTTOM_BAR_WIDTH, FOCUS_OUTLINE_BLEED,
            LOGICAL_HEIGHT, LOGICAL_WIDTH, START_BTN_WIDTH,
        };

        // 1. Hold-to-Quit 900ms state machine + overlay / critical-task / window-unfocus cancellation
        let t0 = Instant::now();
        let mut hold = Some(t0);
        assert!(!should_complete_quit_hold(
            &mut hold,
            t0 + Duration::from_millis(500),
            true,
            false,
            false
        ));
        assert!(hold.is_some());

        // Overlay opening immediately cancels hold timer
        assert!(!should_complete_quit_hold(
            &mut hold,
            t0 + Duration::from_millis(950),
            true,
            true,
            false
        ));
        assert!(hold.is_none());

        // Window unfocus maps to `QuitHoldReleased`
        let win = window::Id::unique();
        assert!(matches!(
            map_runtime_event_dashboard_nav(
                Event::Window(window::Event::Unfocused),
                event::Status::Ignored,
                win
            ),
            Some(UiMessage::QuitHoldReleased)
        ));

        // Uninterrupted 900ms hold completes cleanly and resets timer
        let mut hold_ok = Some(t0);
        assert!(should_complete_quit_hold(
            &mut hold_ok,
            t0 + QUIT_HOLD_DURATION,
            true,
            false,
            false
        ));
        assert!(hold_ok.is_none());

        // 2. 5-key random reinstall confirmation sequence resets on mismatch and completes on 5th match
        let seq = [
            ReinstallChallengeKey::A,
            ReinstallChallengeKey::DpadUp,
            ReinstallChallengeKey::X,
            ReinstallChallengeKey::DpadLeft,
            ReinstallChallengeKey::Y,
        ];
        let mut matched = 0usize;
        assert!(!advance_reinstall_challenge_step(
            &seq,
            &mut matched,
            ReinstallChallengeKey::A
        ));
        assert_eq!(matched, 1);
        assert!(!advance_reinstall_challenge_step(
            &seq,
            &mut matched,
            ReinstallChallengeKey::DpadUp
        ));
        assert_eq!(matched, 2);
        // Wrong key resets progress back to 0!
        assert!(!advance_reinstall_challenge_step(
            &seq,
            &mut matched,
            ReinstallChallengeKey::B
        ));
        assert_eq!(matched, 0);
        // Full 5-key sequence completes ONLY on index 4
        for &k in &seq[..4] {
            assert!(!advance_reinstall_challenge_step(&seq, &mut matched, k));
        }
        assert_eq!(matched, 4);
        assert!(advance_reinstall_challenge_step(&seq, &mut matched, seq[4]));
        assert_eq!(matched, 5);

        // 3. Figma UI convention layout constants (`960x540` 16:9 & `960x600` 16:10)
        assert_eq!(LOGICAL_WIDTH, 960.0);
        assert_eq!(LOGICAL_HEIGHT, 540.0);
        assert_eq!(BOTTOM_BAR_WIDTH, 944.0);
        assert_eq!(BOTTOM_BAR_HEIGHT, 60.0);
        assert_eq!(BOTTOM_BAR_MARGIN, 8.0);
        assert_eq!(START_BTN_WIDTH, 174.0);
        assert_eq!(FOCUS_OUTLINE_BLEED, 4.0);
        assert_eq!(compute_upper_panel_dimensions(960.0, 540.0), (944.0, 456.0));
        assert_eq!(compute_upper_panel_dimensions(960.0, 600.0), (944.0, 516.0));
    }

    #[test]
    fn preferences_network_and_update_exposes_asset_merge_preference_and_two_phase_repair_menu() {
        // 1. `网络与更新` exposes 2 interactive rows (`速度限制` + `整理方案`) on BOTH SSD and MicroSD
        assert_eq!(
            pref_item_count_for_category(PrefCategory::NetworkAndUpdate, false),
            2
        );
        assert_eq!(
            pref_item_count_for_category(PrefCategory::NetworkAndUpdate, true),
            2
        );

        // 2. `整理方案` context menu renders clean labels without sublabels on both SSD and MicroSD
        let ssd_better_items =
            build_asset_merge_preference_menu_items(AssetMergePreference::Better, false);
        assert_eq!(ssd_better_items.len(), 2);
        assert_eq!(ssd_better_items[0].label, "注重质量");
        assert!(ssd_better_items[0].sublabel.is_none());
        assert!(ssd_better_items[0].checked);
        assert_eq!(ssd_better_items[1].label, "注重速度");
        assert!(ssd_better_items[1].sublabel.is_none());
        assert!(!ssd_better_items[1].checked);

        let sd_faster_items =
            build_asset_merge_preference_menu_items(AssetMergePreference::Faster, true);
        assert_eq!(sd_faster_items[0].label, "注重质量");
        assert!(sd_faster_items[0].sublabel.is_none());
        assert!(!sd_faster_items[0].checked);
        assert_eq!(sd_faster_items[1].label, "注重效率");
        assert!(sd_faster_items[1].sublabel.is_none());
        assert!(sd_faster_items[1].checked);

        // 3. `游戏资源修复` context menu prioritizes Phase 1 targeted repair when recent unverified entries exist
        let clean_menu = build_game_repair_menu_items(0, false);
        assert_eq!(clean_menu.len(), 3);
        assert!(matches!(
            clean_menu[0].action,
            ContextMenuAction::RunFastVerify
        ));
        assert!(matches!(
            clean_menu[1].action,
            ContextMenuAction::RunDeepRepair
        ));
        assert!(matches!(
            clean_menu[2].action,
            ContextMenuAction::OpenReinstallModal
        ));

        let recent_menu_sd = build_game_repair_menu_items(7, true);
        assert_eq!(recent_menu_sd.len(), 4);
        assert!(matches!(
            recent_menu_sd[0].action,
            ContextMenuAction::RunPhase1RecentRepair
        ));
        let recent_sub = recent_menu_sd[0].sublabel.as_deref().unwrap_or("");
        assert!(
            recent_sub.contains("7 个资源文件") && recent_sub.contains("注重效率"),
            "MicroSD repair sublabel must mention 注重效率, got: {recent_sub}"
        );
        assert!(matches!(
            recent_menu_sd[1].action,
            ContextMenuAction::RunFastVerify
        ));
        assert!(matches!(
            recent_menu_sd[2].action,
            ContextMenuAction::RunDeepRepair
        ));
        assert!(matches!(
            recent_menu_sd[3].action,
            ContextMenuAction::OpenReinstallModal
        ));
    }
}
