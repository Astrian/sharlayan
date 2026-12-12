//! Pure presentation view modules and shared stateless UI helpers.
//!
//! All files inside `ui/views/` are side-effect-free layout functions taking read-only state slices
//! and emitting [`UiMessage`] values — safe to tweak spacing, colors, or element order by hand!

pub mod bottom_bar;
pub mod dashboard;
pub mod login;
pub mod preferences;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

use iced::widget::{container, image, svg, text};
use iced::{Background, Border, Color, ContentFit, Element, Length, Padding};
use sharlayan_core::config::ControllerPromptStyle;

use crate::ui::focus::{DashboardTab, FocusDir, LoginRailItem};
use crate::ui::gamepad::GamepadAction;
use crate::ui::theme::{gamepad_badge_style, PaletteTokens, FONT_XS, RADIUS_PILL};

/// Left-sidebar category tabs on `Main - Preference page` (`165:5006` / `180:6672`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum PrefCategory {
    #[default]
    GameAndEnv = 0,
    NetworkAndUpdate = 1,
    Personalization = 2,
    Information = 3,
}

impl PrefCategory {
    pub const TOP_THREE: [Self; 3] = [
        Self::GameAndEnv,
        Self::NetworkAndUpdate,
        Self::Personalization,
    ];
    #[allow(dead_code)]
    pub const ALL: [Self; 4] = [
        Self::GameAndEnv,
        Self::NetworkAndUpdate,
        Self::Personalization,
        Self::Information,
    ];

    pub fn from_index(idx: usize) -> Self {
        match idx {
            0 => Self::GameAndEnv,
            1 => Self::NetworkAndUpdate,
            2 => Self::Personalization,
            _ => Self::Information,
        }
    }

    pub fn index(self) -> usize {
        self as usize
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::GameAndEnv => "游戏与环境",
            Self::NetworkAndUpdate => "网络与更新",
            Self::Personalization => "个性化",
            Self::Information => "关于",
        }
    }

    pub fn icon(self) -> SvgIcon {
        match self {
            Self::GameAndEnv => SvgIcon::AppsLine,
            Self::NetworkAndUpdate => SvgIcon::GlobalLine,
            Self::Personalization => SvgIcon::PaintBrushLine,
            Self::Information => SvgIcon::Information2Line,
        }
    }
}

/// Embedded 5-piece Steam Library custom artwork exported from Figma (`marketing assets` `205:7463`).
pub const EMBEDDED_STEAM_GRID_ARTWORK: sharlayan_core::steam_shortcut::SteamGridArtwork<'static> =
    sharlayan_core::steam_shortcut::SteamGridArtwork {
        icon_png: include_bytes!("../../../assets/steam-grid/icon.png"),
        header_png: include_bytes!("../../../assets/steam-grid/header.png"),
        capsule_png: include_bytes!("../../../assets/steam-grid/capsule.png"),
        hero_png: include_bytes!("../../../assets/steam-grid/hero.png"),
        logo_png: include_bytes!("../../../assets/steam-grid/logo.png"),
    };

/// Active popup `Context menu` (`181:349` / `188:6911`) on the Preferences page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PrefContextMenuKind {
    StorageLocation,
    StorageMigrationConfirm {
        target_path: PathBuf,
        target_label: String,
    },
    ProtonVersion,
    EntryDataCenter,
    GameRepair,
    SteamShortcut,
    ControllerStyle,
    AssetMergePreference,
}

/// Strategy requested when running client verification / two-phase resource repair.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VerifyTaskKind {
    /// `< 2s` metadata + `VerifyIndex::recent_unverified` check without automatic download repair.
    FastCheck,
    /// Phase 1 priority rollback: MD5-checks & repairs ONLY recent in-place unverified files.
    Phase1RecentRepair,
    /// Phase 2 full client Deep MD5 scan & single-file CDN repair.
    Phase2DeepRepair,
}

/// One of the 8 gamepad keys used in the 5-key random sequence confirmation (`188:6956`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReinstallChallengeKey {
    A,
    B,
    X,
    Y,
    DpadUp,
    DpadDown,
    DpadLeft,
    DpadRight,
}

impl ReinstallChallengeKey {
    pub const ALL: [Self; 8] = [
        Self::A,
        Self::B,
        Self::X,
        Self::Y,
        Self::DpadUp,
        Self::DpadDown,
        Self::DpadLeft,
        Self::DpadRight,
    ];

    pub fn matches_gamepad(self, action: GamepadAction) -> bool {
        matches!(
            (self, action),
            (Self::A, GamepadAction::Confirm)
                | (Self::B, GamepadAction::Back)
                | (Self::X, GamepadAction::ShortcutX)
                | (Self::Y, GamepadAction::ShortcutY)
                | (Self::DpadUp, GamepadAction::Move(FocusDir::Up))
                | (Self::DpadDown, GamepadAction::Move(FocusDir::Down))
                | (Self::DpadLeft, GamepadAction::Move(FocusDir::Left))
                | (Self::DpadRight, GamepadAction::Move(FocusDir::Right))
        )
    }

    pub fn icon_for(self, style: ControllerPromptStyle, matched: bool) -> SvgIcon {
        match (style, matched, self) {
            (ControllerPromptStyle::SteamDeck, false, Self::A) => SvgIcon::ControllerAOutline,
            (ControllerPromptStyle::SteamDeck, false, Self::B) => SvgIcon::ControllerBOutline,
            (ControllerPromptStyle::SteamDeck, false, Self::X) => SvgIcon::ControllerXOutline,
            (ControllerPromptStyle::SteamDeck, false, Self::Y) => SvgIcon::ControllerYOutline,
            (ControllerPromptStyle::SteamDeck, false, Self::DpadUp) => {
                SvgIcon::ControllerDpadUpOutline
            }
            (ControllerPromptStyle::SteamDeck, false, Self::DpadDown) => {
                SvgIcon::ControllerDpadDownOutline
            }
            (ControllerPromptStyle::SteamDeck, false, Self::DpadLeft) => {
                SvgIcon::ControllerDpadLeftOutline
            }
            (ControllerPromptStyle::SteamDeck, false, Self::DpadRight) => {
                SvgIcon::ControllerDpadRightOutline
            }
            (ControllerPromptStyle::SteamDeck, true, Self::A) => SvgIcon::ControllerAFilled,
            (ControllerPromptStyle::SteamDeck, true, Self::B) => SvgIcon::ControllerBFilled,
            (ControllerPromptStyle::SteamDeck, true, Self::X) => SvgIcon::ControllerXFilled,
            (ControllerPromptStyle::SteamDeck, true, Self::Y) => SvgIcon::ControllerYFilled,
            (ControllerPromptStyle::SteamDeck, true, Self::DpadUp) => {
                SvgIcon::ControllerDpadUpFilled
            }
            (ControllerPromptStyle::SteamDeck, true, Self::DpadDown) => {
                SvgIcon::ControllerDpadDownFilled
            }
            (ControllerPromptStyle::SteamDeck, true, Self::DpadLeft) => {
                SvgIcon::ControllerDpadLeftFilled
            }
            (ControllerPromptStyle::SteamDeck, true, Self::DpadRight) => {
                SvgIcon::ControllerDpadRightFilled
            }
            (ControllerPromptStyle::Xbox, false, Self::A) => SvgIcon::XboxAOutline,
            (ControllerPromptStyle::Xbox, false, Self::B) => SvgIcon::XboxBOutline,
            (ControllerPromptStyle::Xbox, false, Self::X) => SvgIcon::XboxXOutline,
            (ControllerPromptStyle::Xbox, false, Self::Y) => SvgIcon::XboxYOutline,
            (ControllerPromptStyle::Xbox, false, Self::DpadUp) => SvgIcon::XboxDpadUpOutline,
            (ControllerPromptStyle::Xbox, false, Self::DpadDown) => SvgIcon::XboxDpadDownOutline,
            (ControllerPromptStyle::Xbox, false, Self::DpadLeft) => SvgIcon::XboxDpadLeftOutline,
            (ControllerPromptStyle::Xbox, false, Self::DpadRight) => SvgIcon::XboxDpadRightOutline,
            (ControllerPromptStyle::Xbox, true, Self::A) => SvgIcon::XboxAFilled,
            (ControllerPromptStyle::Xbox, true, Self::B) => SvgIcon::XboxBFilled,
            (ControllerPromptStyle::Xbox, true, Self::X) => SvgIcon::XboxXFilled,
            (ControllerPromptStyle::Xbox, true, Self::Y) => SvgIcon::XboxYFilled,
            (ControllerPromptStyle::Xbox, true, Self::DpadUp) => SvgIcon::XboxDpadUpFilled,
            (ControllerPromptStyle::Xbox, true, Self::DpadDown) => SvgIcon::XboxDpadDownFilled,
            (ControllerPromptStyle::Xbox, true, Self::DpadLeft) => SvgIcon::XboxDpadLeftFilled,
            (ControllerPromptStyle::Xbox, true, Self::DpadRight) => SvgIcon::XboxDpadRightFilled,
        }
    }
}

/// Brand-resolved monochrome outline icons for Steam Deck vs Xbox Controller (`188:6854`).
#[derive(Debug, Clone, Copy)]
pub struct ControllerGlyphSet {
    pub a_outline: SvgIcon,
    pub b_outline: SvgIcon,
    pub menu_outline: SvgIcon,
    pub bumper_left: SvgIcon,
    pub bumper_right: SvgIcon,
    pub dpad_vertical_outline: SvgIcon,
    pub dpad_left_outline: SvgIcon,
    pub stick_r_horizontal: SvgIcon,
}

impl ControllerGlyphSet {
    pub const fn for_style(style: ControllerPromptStyle) -> Self {
        match style {
            ControllerPromptStyle::SteamDeck => Self {
                a_outline: SvgIcon::ControllerAOutline,
                b_outline: SvgIcon::ControllerBOutline,
                menu_outline: SvgIcon::ControllerOptionsOutline,
                bumper_left: SvgIcon::ControllerL1Outline,
                bumper_right: SvgIcon::ControllerR1Outline,
                dpad_vertical_outline: SvgIcon::ControllerDpadVerticalOutline,
                dpad_left_outline: SvgIcon::ControllerDpadLeftOutline,
                stick_r_horizontal: SvgIcon::ControllerStickRHorizontal,
            },
            ControllerPromptStyle::Xbox => Self {
                a_outline: SvgIcon::XboxAOutline,
                b_outline: SvgIcon::XboxBOutline,
                menu_outline: SvgIcon::XboxMenuOutline,
                bumper_left: SvgIcon::XboxLbOutline,
                bumper_right: SvgIcon::XboxRbOutline,
                dpad_vertical_outline: SvgIcon::XboxDpadVerticalOutline,
                dpad_left_outline: SvgIcon::XboxDpadLeftOutline,
                stick_r_horizontal: SvgIcon::XboxStickRHorizontal,
            },
        }
    }
}

/// Visual state of the `400 × 120` News-page `Progress bento` (`143:1700`).
#[derive(Debug, Clone, PartialEq)]
pub enum ProgressBentoState {
    /// Normal idle state (`61:3386`): `Progress bento` is hidden and `News list` spans `400 × 456`.
    Hidden,
    /// `158:3326` `Status=Resources counting`: `准备开始下载` / `正进行资源预统计`.
    ResourcesCounting,
    /// `145:1780` `Status=Await download`: `安装游戏` + emerald `download-line`.
    AwaitDownload,
    /// `145:1799` `Status=Await patch`: `游戏需要更新` + version string + emerald `download-line`.
    AwaitPatch { target_version: String },
    /// `143:1699` `Status=Downloading`: `正在下载` + `50%` + `pause-line` + green bar + throughput & ETA.
    Downloading {
        percent_text: String,
        ratio_0_to_1: f32,
        bytes_and_speed: String,
        eta_text: String,
    },
    /// `143:1701` `Status=Download paused`: `下载暂停` + `50%` + `download-line` + green bar + bytes.
    DownloadPaused {
        percent_text: String,
        ratio_0_to_1: f32,
        bytes_text: String,
    },
    /// `143:1720` `Status=Download error`: `下载暂停` + `出现错误` + `download-line` + red bar + reason.
    DownloadError { ratio_0_to_1: f32, reason: String },
    /// `143:1739` `Status=Asset merging`: `资源整理中` + `50%` (no pause button) + green bar + throughput & ETA.
    AssetMerging {
        percent_text: String,
        ratio_0_to_1: f32,
        bytes_and_speed: String,
        eta_text: String,
    },
    /// `145:1757` `Status=Asset merged error`: `资源整理出错` + `play-line` + red bar + reason.
    AssetMergedError { ratio_0_to_1: f32, reason: String },
}

impl ProgressBentoState {
    pub fn is_visible(&self) -> bool {
        !matches!(self, Self::Hidden)
    }

    pub fn is_actionable(&self) -> bool {
        matches!(
            self,
            Self::AwaitDownload
                | Self::AwaitPatch { .. }
                | Self::Downloading { .. }
                | Self::DownloadPaused { .. }
                | Self::DownloadError { .. }
                | Self::AssetMergedError { .. }
        )
    }
}

#[derive(Debug, Clone)]
pub enum UiMessage {
    // --- Timer, Window & Input ---
    Tick80ms,
    SwallowModalClick,
    BackgroundWorkerAborted(String),
    WindowOpened(iced::window::Id),
    QueryWindowScale(iced::window::Id),
    WindowMetricsDetected {
        os_logical_size: iced::Size,
        os_scale: f32,
    },
    MicaViewportRebaked {
        bake_gen: u64,
        set: Box<crate::ui::mica::DashboardMicaSet>,
    },
    ToggleFullscreen,
    Gamepad(GamepadAction),

    // --- First-Run Disclaimer (`Good-to-know`) ---
    AcceptDisclaimer,

    // --- Login Screen ---
    OpenLoginScreen,
    SelectLoginRail(LoginRailItem),
    SkipLoginForNow,
    RefreshDaoyuQr,
    RefreshLanQr,
    LocalAccountChanged(String),
    LocalSecretChanged(String),
    FocusLocalInput,
    PointerFocusedInput,
    PointerClickedOutsideInput,
    QuickTypeIntoInput(String),
    CapturedArrowLeftInInput,
    ExitInputEditingOrBack,
    SubmitLocalForm,
    SwitchPushToPassword,
    BackLoginStep,

    // --- Main Dashboard: Bento News, Progress Bento, Links & Worlds ---
    OpenExternalUrl(String),
    OpenActiveBanner,
    PrevBanner,
    NextBanner,
    StepSelectedNews(isize),
    HoverNewsCarousel,
    HoverQuickLinkCard,
    HoverQuickLink(usize),
    HoverNewsRow(usize),
    HoverProgressBento,
    ProgressBentoActionPressed,
    SelectDataCenter(String),
    RefreshDashboardData,

    // --- Main Dashboard: Floating Bottom Bar (`72:419`) & Hold-to-Quit ---
    SelectDashboardTab(DashboardTab),
    PrevDashboardTab,
    NextDashboardTab,
    HoverBottomQuit(bool),
    QuitHoldStarted,
    QuitHoldReleased,
    ConfirmLogout,
    StartGamePressed,

    // --- Preferences (`165:5006`) ---
    SelectPrefCategory(PrefCategory),
    HoverPrefItem(usize),
    OpenPrefContextMenu(PrefContextMenuKind),
    OpenAcknowledgementsModal,
    HoverContextMenuItem(usize),
    ActivateContextMenuItem(usize),
    ClosePrefOverlay,
    SpeedLimitInputChanged(String),
    FocusSpeedLimitInput,
    SelectWallpaperSlot(usize),
    RepairProtonPrefixPressed,
    StartVerify {
        kind: VerifyTaskKind,
    },
    OpenReinstallConfirmModal,
    ReinstallKeyPressed(ReinstallChallengeKey),
    CustomStoragePathInputChanged(String),
    SubmitCustomStoragePathModal,
    SteamShortcutRowPressed,
    LauncherUpdateActionPressed,
    ToggleAutoCheckLauncherUpdate,

    // --- Background Async Completions ---
    StorageTelemetryLoaded {
        display_label: String,
        free_space_footer: String,
        is_sdcard_target: bool,
    },
    SteamShortcutTelemetryLoaded {
        status: sharlayan_core::steam_shortcut::SteamShortcutStatus,
        trigger_row_action: bool,
        steam_running: bool,
    },
    SteamShortcutInstallFinished(Result<String, String>),
    LauncherUpdateChecked {
        res: Result<crate::self_update::UpdateCheckOutcome, String>,
        manual: bool,
    },
    SelfUpdateApplyFinished(Result<PathBuf, String>),
    MDefBackgroundLoaded(Option<Box<crate::ui::mica::LoadedWallpaperMicaBundle>>),
    /// Fixed official default `m_def.jpg` backdrop for the pre-login screens (`使用前须知` / `登录`),
    /// deliberately independent of `LauncherConfig::wallpaper_key`.
    LoginBackgroundLoaded(Option<image::Handle>),
    WallpaperThumbLoaded {
        slot_idx: usize,
        bytes: Result<Vec<u8>, String>,
    },
    NativeDirectoryPicked(Option<PathBuf>),
    ProtonRepairFinished(Result<String, String>),
    StorageMigrationFinished(Result<(PathBuf, String), String>),
    BootstrapLoaded {
        routes: Result<Vec<sharlayan_core::region::DataCenterRoute>, String>,
        feed: Result<sharlayan_cn::news::CnLauncherFeed, String>,
        update_plan: Result<sharlayan_cn::updater::PatchUpdatePlan, String>,
    },
    BannerImageLoaded {
        banner_id: u64,
        bytes: Result<Vec<u8>, String>,
    },
    DaoyuQrReady(Result<sharlayan_cn::auth::QrLoginChallenge, String>),
    DaoyuQrPolled {
        poll_gen: u64,
        res: Result<sharlayan_cn::auth::LoginPollOutcome, String>,
    },
    LocalAccountStepFinished(Result<LocalAccountStepOutcome, String>),
    LocalPushPolled {
        poll_gen: u64,
        res: Result<sharlayan_cn::auth::LoginPollOutcome, String>,
    },
    LocalPasswordStepFinished(Result<LocalPasswordStepOutcome, String>),
    AutoPatchStage(sharlayan_cn::updater::PatchStageProgress),
    AutoPatchFinished(Result<(String, String), String>),
    VerifyFinished(Result<String, String>),
    MintTicketAndExitFinished(
        Result<
            (
                sharlayan_core::region::SensitiveTicket,
                sharlayan_core::config::SavedAuthSession,
            ),
            String,
        >,
    ),
}

#[derive(Debug, Clone)]
pub enum LocalAccountStepOutcome {
    PushSent(sharlayan_cn::auth::PushLoginChallenge),
    ProceedToPassword,
}

#[derive(Debug, Clone)]
pub enum LocalPasswordStepOutcome {
    Authenticated(sharlayan_core::config::SavedAuthSession),
    BlockedRiskControl,
}

/// Embedded SVG icon assets exported from the Figma `components` library (`4:114`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SvgIcon {
    PhoneLockLine,
    QrScanLine,
    KeyboardBoxLine,
    DaoyuConfirmPhone,
    LanAwaitHourglass,
    ShutDownLine,
    #[allow(dead_code)]
    LogoutBoxRLine,
    FileList3Line,
    PulseLine,
    Settings3Line,
    GlobalLine,
    Wallet3Line,
    Store2Line,
    CustomerService2Line,
    PlantLine,
    MedalLine,
    PauseLine,
    DownloadLine,
    PlayLine,
    RefreshLine,
    UserSharedLine,
    UserReceivedLine,
    UserAddLine,
    AppsLine,
    PaintBrushLine,
    ArrowRightLine,
    Information2Line,
    CheckLine,
    BgSelectedCorner,

    // --- Steam Deck / Steam Controller Icons (`23:20`) ---
    ControllerAOutline,
    ControllerBOutline,
    ControllerXOutline,
    ControllerYOutline,
    ControllerOptionsOutline,
    ControllerDpadUpOutline,
    ControllerDpadDownOutline,
    ControllerDpadLeftOutline,
    ControllerDpadRightOutline,
    ControllerDpadVerticalOutline,
    ControllerL1Outline,
    ControllerR1Outline,
    ControllerStickRHorizontal,
    ControllerAFilled,
    ControllerBFilled,
    ControllerXFilled,
    ControllerYFilled,
    ControllerDpadUpFilled,
    ControllerDpadDownFilled,
    ControllerDpadLeftFilled,
    ControllerDpadRightFilled,

    // --- Xbox Controller Icons (`190:291`) ---
    XboxAOutline,
    XboxBOutline,
    XboxXOutline,
    XboxYOutline,
    XboxMenuOutline,
    XboxDpadUpOutline,
    XboxDpadDownOutline,
    XboxDpadLeftOutline,
    XboxDpadRightOutline,
    XboxDpadVerticalOutline,
    XboxLbOutline,
    XboxRbOutline,
    XboxStickRHorizontal,
    XboxAFilled,
    XboxBFilled,
    XboxXFilled,
    XboxYFilled,
    XboxDpadUpFilled,
    XboxDpadDownFilled,
    XboxDpadLeftFilled,
    XboxDpadRightFilled,

    // --- News Badges & Carousel Diamonds ---
    RightStickHoverTag,
    NewsNewBadge,
    TagMaint,
    TagIssue,
    TagFix,
    TagImp,
    TagMaintImp,
    TagIssueImp,
    TagFixImp,
    PageDiamond,
}

impl SvgIcon {
    #[allow(dead_code)]
    pub const ALL: [Self; 81] = [
        Self::PhoneLockLine,
        Self::QrScanLine,
        Self::KeyboardBoxLine,
        Self::DaoyuConfirmPhone,
        Self::LanAwaitHourglass,
        Self::ShutDownLine,
        Self::LogoutBoxRLine,
        Self::FileList3Line,
        Self::PulseLine,
        Self::Settings3Line,
        Self::GlobalLine,
        Self::Wallet3Line,
        Self::Store2Line,
        Self::CustomerService2Line,
        Self::PlantLine,
        Self::MedalLine,
        Self::PauseLine,
        Self::DownloadLine,
        Self::PlayLine,
        Self::RefreshLine,
        Self::UserSharedLine,
        Self::UserReceivedLine,
        Self::UserAddLine,
        Self::AppsLine,
        Self::PaintBrushLine,
        Self::ArrowRightLine,
        Self::Information2Line,
        Self::CheckLine,
        Self::BgSelectedCorner,
        Self::ControllerAOutline,
        Self::ControllerBOutline,
        Self::ControllerXOutline,
        Self::ControllerYOutline,
        Self::ControllerOptionsOutline,
        Self::ControllerDpadUpOutline,
        Self::ControllerDpadDownOutline,
        Self::ControllerDpadLeftOutline,
        Self::ControllerDpadRightOutline,
        Self::ControllerDpadVerticalOutline,
        Self::ControllerL1Outline,
        Self::ControllerR1Outline,
        Self::ControllerStickRHorizontal,
        Self::ControllerAFilled,
        Self::ControllerBFilled,
        Self::ControllerXFilled,
        Self::ControllerYFilled,
        Self::ControllerDpadUpFilled,
        Self::ControllerDpadDownFilled,
        Self::ControllerDpadLeftFilled,
        Self::ControllerDpadRightFilled,
        Self::XboxAOutline,
        Self::XboxBOutline,
        Self::XboxXOutline,
        Self::XboxYOutline,
        Self::XboxMenuOutline,
        Self::XboxDpadUpOutline,
        Self::XboxDpadDownOutline,
        Self::XboxDpadLeftOutline,
        Self::XboxDpadRightOutline,
        Self::XboxDpadVerticalOutline,
        Self::XboxLbOutline,
        Self::XboxRbOutline,
        Self::XboxStickRHorizontal,
        Self::XboxAFilled,
        Self::XboxBFilled,
        Self::XboxXFilled,
        Self::XboxYFilled,
        Self::XboxDpadUpFilled,
        Self::XboxDpadDownFilled,
        Self::XboxDpadLeftFilled,
        Self::XboxDpadRightFilled,
        Self::RightStickHoverTag,
        Self::NewsNewBadge,
        Self::TagMaint,
        Self::TagIssue,
        Self::TagFix,
        Self::TagImp,
        Self::TagMaintImp,
        Self::TagIssueImp,
        Self::TagFixImp,
        Self::PageDiamond,
    ];

    pub fn bytes(self) -> &'static [u8] {
        match self {
            Self::PhoneLockLine => include_bytes!("../../../assets/icons/phone_lock_line.svg"),
            Self::QrScanLine => include_bytes!("../../../assets/icons/qr_scan_line.svg"),
            Self::KeyboardBoxLine => include_bytes!("../../../assets/icons/keyboard_box_line.svg"),
            Self::DaoyuConfirmPhone => {
                include_bytes!("../../../assets/icons/daoyu_confirm_phone.svg")
            }
            Self::LanAwaitHourglass => {
                include_bytes!("../../../assets/icons/lan_await_hourglass.svg")
            }
            Self::ShutDownLine => include_bytes!("../../../assets/icons/shut_down_line.svg"),
            Self::LogoutBoxRLine => include_bytes!("../../../assets/icons/logout_box_r_line.svg"),
            Self::FileList3Line => include_bytes!("../../../assets/icons/file_list_3_line.svg"),
            Self::PulseLine => include_bytes!("../../../assets/icons/pulse_line.svg"),
            Self::Settings3Line => include_bytes!("../../../assets/icons/settings_3_line.svg"),
            Self::GlobalLine => include_bytes!("../../../assets/icons/global_line.svg"),
            Self::Wallet3Line => include_bytes!("../../../assets/icons/wallet_3_line.svg"),
            Self::Store2Line => include_bytes!("../../../assets/icons/store_2_line.svg"),
            Self::CustomerService2Line => {
                include_bytes!("../../../assets/icons/customer_service_2_line.svg")
            }
            Self::PlantLine => include_bytes!("../../../assets/icons/plant_line.svg"),
            Self::MedalLine => include_bytes!("../../../assets/icons/medal_line.svg"),
            Self::PauseLine => include_bytes!("../../../assets/icons/pause_line.svg"),
            Self::DownloadLine => include_bytes!("../../../assets/icons/download_line.svg"),
            Self::PlayLine => include_bytes!("../../../assets/icons/play_line.svg"),
            Self::RefreshLine => include_bytes!("../../../assets/icons/refresh_line.svg"),
            Self::UserSharedLine => include_bytes!("../../../assets/icons/user_shared_line.svg"),
            Self::UserReceivedLine => {
                include_bytes!("../../../assets/icons/user_received_line.svg")
            }
            Self::UserAddLine => include_bytes!("../../../assets/icons/user_add_line.svg"),
            Self::AppsLine => include_bytes!("../../../assets/icons/apps_line.svg"),
            Self::PaintBrushLine => include_bytes!("../../../assets/icons/paint_brush_line.svg"),
            Self::ArrowRightLine => include_bytes!("../../../assets/icons/arrow_right_line.svg"),
            Self::Information2Line => {
                include_bytes!("../../../assets/icons/information_2_line.svg")
            }
            Self::CheckLine => include_bytes!("../../../assets/icons/check_line.svg"),
            Self::BgSelectedCorner => {
                include_bytes!("../../../assets/icons/bg_selected_corner.svg")
            }

            Self::ControllerAOutline => {
                include_bytes!("../../../assets/icons/controller_a_outline.svg")
            }
            Self::ControllerBOutline => {
                include_bytes!("../../../assets/icons/controller_b_outline.svg")
            }
            Self::ControllerXOutline => {
                include_bytes!("../../../assets/icons/controller_x_outline.svg")
            }
            Self::ControllerYOutline => {
                include_bytes!("../../../assets/icons/controller_y_outline.svg")
            }
            Self::ControllerOptionsOutline => {
                include_bytes!("../../../assets/icons/controller_options_outline.svg")
            }
            Self::ControllerDpadUpOutline => {
                include_bytes!("../../../assets/icons/controller_dpad_up_outline.svg")
            }
            Self::ControllerDpadDownOutline => {
                include_bytes!("../../../assets/icons/controller_dpad_down_outline.svg")
            }
            Self::ControllerDpadLeftOutline => {
                include_bytes!("../../../assets/icons/controller_dpad_left_outline.svg")
            }
            Self::ControllerDpadRightOutline => {
                include_bytes!("../../../assets/icons/controller_dpad_right_outline.svg")
            }
            Self::ControllerDpadVerticalOutline => {
                include_bytes!("../../../assets/icons/controller_dpad_vertical_outline.svg")
            }
            Self::ControllerL1Outline => {
                include_bytes!("../../../assets/icons/controller_l1_outline.svg")
            }
            Self::ControllerR1Outline => {
                include_bytes!("../../../assets/icons/controller_r1_outline.svg")
            }
            Self::ControllerStickRHorizontal => {
                include_bytes!("../../../assets/icons/controller_stick_r_horizontal.svg")
            }
            Self::ControllerAFilled => include_bytes!("../../../assets/icons/controller_a.svg"),
            Self::ControllerBFilled => include_bytes!("../../../assets/icons/controller_b.svg"),
            Self::ControllerXFilled => include_bytes!("../../../assets/icons/controller_x.svg"),
            Self::ControllerYFilled => include_bytes!("../../../assets/icons/controller_y.svg"),
            Self::ControllerDpadUpFilled => {
                include_bytes!("../../../assets/icons/controller_dpad_up.svg")
            }
            Self::ControllerDpadDownFilled => {
                include_bytes!("../../../assets/icons/controller_dpad_down.svg")
            }
            Self::ControllerDpadLeftFilled => {
                include_bytes!("../../../assets/icons/controller_dpad_left.svg")
            }
            Self::ControllerDpadRightFilled => {
                include_bytes!("../../../assets/icons/controller_dpad_right.svg")
            }

            Self::XboxAOutline => include_bytes!("../../../assets/icons/xbox_a_outline.svg"),
            Self::XboxBOutline => include_bytes!("../../../assets/icons/xbox_b_outline.svg"),
            Self::XboxXOutline => include_bytes!("../../../assets/icons/xbox_x_outline.svg"),
            Self::XboxYOutline => include_bytes!("../../../assets/icons/xbox_y_outline.svg"),
            Self::XboxMenuOutline => include_bytes!("../../../assets/icons/xbox_menu_outline.svg"),
            Self::XboxDpadUpOutline => {
                include_bytes!("../../../assets/icons/xbox_dpad_up_outline.svg")
            }
            Self::XboxDpadDownOutline => {
                include_bytes!("../../../assets/icons/xbox_dpad_down_outline.svg")
            }
            Self::XboxDpadLeftOutline => {
                include_bytes!("../../../assets/icons/xbox_dpad_left_outline.svg")
            }
            Self::XboxDpadRightOutline => {
                include_bytes!("../../../assets/icons/xbox_dpad_right_outline.svg")
            }
            Self::XboxDpadVerticalOutline => {
                include_bytes!("../../../assets/icons/xbox_dpad_vertical_outline.svg")
            }
            Self::XboxLbOutline => include_bytes!("../../../assets/icons/xbox_lb_outline.svg"),
            Self::XboxRbOutline => include_bytes!("../../../assets/icons/xbox_rb_outline.svg"),
            Self::XboxStickRHorizontal => {
                include_bytes!("../../../assets/icons/xbox_stick_r_horizontal.svg")
            }
            Self::XboxAFilled => include_bytes!("../../../assets/icons/xbox_a.svg"),
            Self::XboxBFilled => include_bytes!("../../../assets/icons/xbox_b.svg"),
            Self::XboxXFilled => include_bytes!("../../../assets/icons/xbox_x.svg"),
            Self::XboxYFilled => include_bytes!("../../../assets/icons/xbox_y.svg"),
            Self::XboxDpadUpFilled => include_bytes!("../../../assets/icons/xbox_dpad_up.svg"),
            Self::XboxDpadDownFilled => include_bytes!("../../../assets/icons/xbox_dpad_down.svg"),
            Self::XboxDpadLeftFilled => include_bytes!("../../../assets/icons/xbox_dpad_left.svg"),
            Self::XboxDpadRightFilled => {
                include_bytes!("../../../assets/icons/xbox_dpad_right.svg")
            }

            Self::RightStickHoverTag => {
                include_bytes!("../../../assets/icons/right_stick_hover_tag.svg")
            }
            Self::NewsNewBadge => include_bytes!("../../../assets/icons/news_new_badge.svg"),
            Self::TagMaint => include_bytes!("../../../assets/icons/tag_maint.svg"),
            Self::TagIssue => include_bytes!("../../../assets/icons/tag_issue.svg"),
            Self::TagFix => include_bytes!("../../../assets/icons/tag_fix.svg"),
            Self::TagImp => include_bytes!("../../../assets/icons/tag_imp.svg"),
            Self::TagMaintImp => include_bytes!("../../../assets/icons/tag_maint_imp.svg"),
            Self::TagIssueImp => include_bytes!("../../../assets/icons/tag_issue_imp.svg"),
            Self::TagFixImp => include_bytes!("../../../assets/icons/tag_fix_imp.svg"),
            Self::PageDiamond => include_bytes!("../../../assets/icons/page_diamond.svg"),
        }
    }
}

static SVG_RASTER_SCALE_MILLI: AtomicU32 = AtomicU32::new(2000);
const MAX_SVG_RASTER_CACHE_ENTRIES: usize = 512;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct SvgRasterCacheKey {
    icon: SvgIcon,
    phys_w: u32,
    phys_h: u32,
    tint_rgba: Option<[u8; 4]>,
}

fn svg_raster_cache() -> &'static Mutex<HashMap<SvgRasterCacheKey, image::Handle>> {
    static CACHE: OnceLock<Mutex<HashMap<SvgRasterCacheKey, image::Handle>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::with_capacity(128)))
}

/// Updates the effective physical pixel scale (`os_scale_factor * app_scale_factor`) used to
/// supersample [`SvgIcon`] assets to crisp `1:1` display resolution (quantized to `0.05x` steps
/// so live window drag-resizing never floods the raster cache with transient intermediate sizes).
pub fn set_svg_raster_scale(effective_scale: f32) {
    let raw_milli = (effective_scale.clamp(1.0, 4.0) * 1000.0).round() as u32;
    let quantized = (((raw_milli + 25) / 50) * 50).clamp(1000, 4000);
    SVG_RASTER_SCALE_MILLI.store(quantized, Ordering::Relaxed);
}

/// Rasterizes an [`SvgIcon`] at `4×` supersampled resolution (`16` subpixels per physical pixel)
/// via `resvg` and downsamples to `(phys_w, phys_h)` straight RGBA8 with optical coverage compensation
/// for crisp dark-on-light strokes under `Rgba8UnormSrgb` GPU blending.
pub fn rasterize_supersampled_svg_rgba(
    icon: SvgIcon,
    phys_w: u32,
    phys_h: u32,
    tint_rgba: Option<[u8; 4]>,
) -> Option<Vec<u8>> {
    const SS: u32 = 4;
    let phys_w = phys_w.max(1);
    let phys_h = phys_h.max(1);
    let hi_w = phys_w.checked_mul(SS)?;
    let hi_h = phys_h.checked_mul(SS)?;

    let tree = resvg::usvg::Tree::from_data(icon.bytes(), &resvg::usvg::Options::default()).ok()?;
    let tree_size = tree.size();
    if tree_size.width() <= 0.0 || tree_size.height() <= 0.0 {
        return None;
    }

    let mut pixmap = resvg::tiny_skia::Pixmap::new(hi_w, hi_h)?;
    let transform = resvg::tiny_skia::Transform::from_scale(
        hi_w as f32 / tree_size.width(),
        hi_h as f32 / tree_size.height(),
    );
    resvg::render(&tree, transform, &mut pixmap.as_mut());

    let src = pixmap.data();
    let mut out = vec![0u8; (phys_w * phys_h * 4) as usize];
    let samples = (SS * SS) as f32;

    let dark_tint_gamma = tint_rgba.map(|[r, g, b, _]| {
        let luma = (0.2126 * r as f32 + 0.7152 * g as f32 + 0.0722 * b as f32) / 255.0;
        luma < 0.5
    });

    for py in 0..phys_h {
        for px in 0..phys_w {
            let mut sum_r_pm = 0u32;
            let mut sum_g_pm = 0u32;
            let mut sum_b_pm = 0u32;
            let mut sum_a = 0u32;

            for sy in 0..SS {
                let row_idx = ((py * SS + sy) * hi_w + (px * SS)) as usize * 4;
                for sx in 0..SS {
                    let i = row_idx + (sx as usize) * 4;
                    sum_r_pm += src[i] as u32;
                    sum_g_pm += src[i + 1] as u32;
                    sum_b_pm += src[i + 2] as u32;
                    sum_a += src[i + 3] as u32;
                }
            }

            let dst_idx = ((py * phys_w + px) * 4) as usize;
            if sum_a == 0 {
                continue;
            }

            if let Some([tr, tg, tb, ta]) = tint_rgba {
                let mut cov = (sum_a as f32) / (samples * 255.0);
                if dark_tint_gamma == Some(true) {
                    cov = cov.powf(0.80);
                }
                let final_a = (cov * (ta as f32)).round().clamp(0.0, 255.0) as u8;
                if final_a > 0 {
                    out[dst_idx] = tr;
                    out[dst_idx + 1] = tg;
                    out[dst_idx + 2] = tb;
                    out[dst_idx + 3] = final_a;
                }
            } else {
                let inv_a = 255.0 / (sum_a as f32);
                out[dst_idx] = ((sum_r_pm as f32) * inv_a).round().clamp(0.0, 255.0) as u8;
                out[dst_idx + 1] = ((sum_g_pm as f32) * inv_a).round().clamp(0.0, 255.0) as u8;
                out[dst_idx + 2] = ((sum_b_pm as f32) * inv_a).round().clamp(0.0, 255.0) as u8;
                out[dst_idx + 3] = ((sum_a as f32) / samples).round().clamp(0.0, 255.0) as u8;
            }
        }
    }

    Some(out)
}

/// Renders an embedded [`SvgIcon`] at fixed logical pixel dimensions using `4×` supersampled
/// rasterization + `FilterMethod::Linear` bilinear sampling to eliminate fractional-DPI stair-stepping.
pub fn svg_icon<'a>(
    icon: SvgIcon,
    width: f32,
    height: f32,
    tint: Option<Color>,
) -> Element<'a, UiMessage> {
    let eff_scale = SVG_RASTER_SCALE_MILLI.load(Ordering::Relaxed) as f32 / 1000.0;
    let phys_w = (width * eff_scale).round().max(1.0) as u32;
    let phys_h = (height * eff_scale).round().max(1.0) as u32;
    let tint_rgba = tint.map(Color::into_rgba8);

    let key = SvgRasterCacheKey {
        icon,
        phys_w,
        phys_h,
        tint_rgba,
    };

    let cached_hit = svg_raster_cache()
        .lock()
        .ok()
        .and_then(|map| map.get(&key).cloned());
    let cached_handle = match cached_hit {
        Some(existing) => Some(existing),
        None => {
            // Perform 4x supersampled resvg rasterization OUTSIDE the global cache mutex!
            rasterize_supersampled_svg_rgba(icon, phys_w, phys_h, tint_rgba).map(|rgba| {
                let handle = image::Handle::from_rgba(phys_w, phys_h, rgba);
                if let Ok(mut map) = svg_raster_cache().lock() {
                    if map.len() >= MAX_SVG_RASTER_CACHE_ENTRIES {
                        map.clear();
                    }
                    map.insert(key, handle.clone());
                }
                handle
            })
        }
    };

    if let Some(handle) = cached_handle {
        image(handle)
            .width(Length::Fixed(width))
            .height(Length::Fixed(height))
            .content_fit(ContentFit::Fill)
            .filter_method(image::FilterMethod::Linear)
            .into()
    } else {
        svg(svg::Handle::from_memory(icon.bytes()))
            .width(Length::Fixed(width))
            .height(Length::Fixed(height))
            .style(move |_theme, _status| svg::Style { color: tint })
            .into()
    }
}

/// Renders a compact controller glyph pill such as `A`, `B`, `X`, `LB`, `RB`, or `≡`.
#[allow(dead_code)]
pub fn controller_badge<'a>(
    p: PaletteTokens,
    glyph: &'a str,
    on_accent: bool,
) -> Element<'a, UiMessage> {
    container(text(glyph).size(FONT_XS))
        .padding(Padding {
            top: 2.0,
            right: 7.0,
            bottom: 2.0,
            left: 7.0,
        })
        .style(gamepad_badge_style(p, on_accent))
        .into()
}

/// Renders a small colored status indicator circle (`●`).
#[allow(dead_code)]
pub fn status_dot<'a>(color: Color) -> Element<'a, UiMessage> {
    container(text(""))
        .width(9.0)
        .height(9.0)
        .style(move |_theme| container::Style {
            background: Some(Background::Color(color)),
            border: Border {
                color: Color::TRANSPARENT,
                width: 0.0,
                radius: RADIUS_PILL.into(),
            },
            ..Default::default()
        })
        .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn supersampled_svg_rasterizer_renders_all_embedded_icons_cleanly() {
        assert_eq!(SvgIcon::ALL.len(), 81);
        for icon in SvgIcon::ALL {
            let tint = if matches!(
                icon,
                SvgIcon::DaoyuConfirmPhone
                    | SvgIcon::LanAwaitHourglass
                    | SvgIcon::RightStickHoverTag
                    | SvgIcon::NewsNewBadge
                    | SvgIcon::TagMaint
                    | SvgIcon::TagIssue
                    | SvgIcon::TagFix
                    | SvgIcon::TagImp
                    | SvgIcon::TagMaintImp
                    | SvgIcon::TagIssueImp
                    | SvgIcon::TagFixImp
                    | SvgIcon::BgSelectedCorner
            ) {
                None
            } else {
                Some([15, 23, 42, 255])
            };
            let rgba = rasterize_supersampled_svg_rgba(icon, 42, 42, tint)
                .unwrap_or_else(|| panic!("{icon:?} failed to rasterize at 42x42"));
            assert_eq!(rgba.len(), 42 * 42 * 4);
            let non_transparent_px = rgba
                .as_chunks::<4>()
                .0
                .iter()
                .filter(|px| px[3] > 0)
                .count();
            assert!(
                non_transparent_px > 12,
                "{icon:?} rendered too few visible pixels: {non_transparent_px}"
            );
        }
    }
}
