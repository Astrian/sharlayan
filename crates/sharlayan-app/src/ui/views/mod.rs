//! Pure presentation view modules and shared stateless UI helpers.
//!
//! All files inside `ui/views/` are side-effect-free layout functions taking read-only state slices
//! and emitting [`UiMessage`] values — safe to tweak spacing, colors, or element order by hand!

pub mod bottom_bar;
pub mod dashboard;
pub mod login;

use iced::widget::{container, svg, text};
use iced::{Background, Border, Color, Element, Length, Padding};

use crate::ui::focus::{DashboardTab, LoginRailItem};
use crate::ui::gamepad::GamepadAction;
use crate::ui::theme::{gamepad_badge_style, PaletteTokens, FONT_XS, RADIUS_PILL};

#[derive(Debug, Clone)]
pub enum UiMessage {
    // --- Timer & Input ---
    Tick250ms,
    Gamepad(GamepadAction),

    // --- First-Run Disclaimer (`Good-to-know`) ---
    AcceptDisclaimer,

    // --- Login Screen ---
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

    // --- Main Dashboard: Links, News & Worlds ---
    OpenExternalUrl(String),
    NextBanner,
    SelectNewsTab(usize),
    SelectWorldAreaTab(usize),
    SelectDataCenter(String),
    RefreshDashboardData,

    // --- Main Dashboard: Floating Bottom Bar (`58:3045`) ---
    SelectDashboardTab(DashboardTab),
    PrevDashboardTab,
    NextDashboardTab,
    ConfirmLogout,
    StartGamePressed,

    // --- Settings & Client Integrity (`pref` tab) ---
    StartVerify { deep_and_repair: bool },
    ToggleDarkMode,

    // --- Background Async Completions ---
    MDefBackgroundLoaded(Option<(Vec<u8>, Option<iced::widget::image::Handle>)>),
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
    DaoyuQrPolled(Result<sharlayan_cn::auth::LoginPollOutcome, String>),
    LocalAccountStepFinished(Result<LocalAccountStepOutcome, String>),
    LocalPushPolled(Result<sharlayan_cn::auth::LoginPollOutcome, String>),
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

/// Embedded SVG icon assets exported from the Figma `components` library.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SvgIcon {
    PhoneLockLine,
    QrScanLine,
    KeyboardBoxLine,
    DaoyuConfirmPhone,
    LanAwaitHourglass,
    LogoutBoxRLine,
    FileList3Line,
    PulseLine,
    Settings3Line,
    ControllerAOutline,
    ControllerBOutline,
    ControllerOptionsOutline,
    ControllerDpadVerticalOutline,
    ControllerDpadLeftOutline,
    ControllerL1Outline,
    ControllerR1Outline,
}

impl SvgIcon {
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
            Self::LogoutBoxRLine => include_bytes!("../../../assets/icons/logout_box_r_line.svg"),
            Self::FileList3Line => include_bytes!("../../../assets/icons/file_list_3_line.svg"),
            Self::PulseLine => include_bytes!("../../../assets/icons/pulse_line.svg"),
            Self::Settings3Line => include_bytes!("../../../assets/icons/settings_3_line.svg"),
            Self::ControllerAOutline => {
                include_bytes!("../../../assets/icons/controller_a_outline.svg")
            }
            Self::ControllerBOutline => {
                include_bytes!("../../../assets/icons/controller_b_outline.svg")
            }
            Self::ControllerOptionsOutline => {
                include_bytes!("../../../assets/icons/controller_options_outline.svg")
            }
            Self::ControllerDpadVerticalOutline => {
                include_bytes!("../../../assets/icons/controller_dpad_vertical_outline.svg")
            }
            Self::ControllerDpadLeftOutline => {
                include_bytes!("../../../assets/icons/controller_dpad_left_outline.svg")
            }
            Self::ControllerL1Outline => {
                include_bytes!("../../../assets/icons/controller_l1_outline.svg")
            }
            Self::ControllerR1Outline => {
                include_bytes!("../../../assets/icons/controller_r1_outline.svg")
            }
        }
    }
}

/// Renders an embedded [`SvgIcon`] at fixed logical pixel dimensions with optional monochrome tinting.
pub fn svg_icon<'a>(
    icon: SvgIcon,
    width: f32,
    height: f32,
    tint: Option<Color>,
) -> Element<'a, UiMessage> {
    svg(svg::Handle::from_memory(icon.bytes()))
        .width(Length::Fixed(width))
        .height(Length::Fixed(height))
        .style(move |_theme, _status| svg::Style { color: tint })
        .into()
}

/// Renders a compact controller glyph pill such as `A`, `B`, `X`, `LB`, `RB`, or `≡`.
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
