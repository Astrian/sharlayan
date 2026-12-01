//! Pure presentation view modules and shared stateless UI helpers.
//!
//! All files inside `ui/views/` are side-effect-free layout functions taking read-only state slices
//! and emitting [`UiMessage`] values — safe to tweak spacing, colors, or element order by hand!

pub mod bottom_bar;
pub mod dashboard;
pub mod login;
pub mod modals;

use iced::widget::{container, text};
use iced::{Background, Border, Color, Element, Padding};

use crate::ui::focus::{FocusId, LoginRailItem};
use crate::ui::gamepad::GamepadAction;
use crate::ui::theme::{gamepad_badge_style, PaletteTokens, FONT_XS, RADIUS_PILL};

#[derive(Debug, Clone)]
pub enum UiMessage {
    // --- Timer & Input ---
    Tick250ms,
    Gamepad(GamepadAction),

    // --- Login Screen ---
    SelectLoginRail(LoginRailItem),
    RefreshDaoyuQr,
    RefreshLanQr,
    LocalAccountChanged(String),
    LocalSecretChanged(String),
    FocusLocalInput(FocusId),
    SubmitLocalForm,
    BackFromSecondaryOtp,

    // --- Main Dashboard: Top Bar & Links ---
    OpenExternalUrl(String),
    ToggleSettingsModal,
    CloseActiveModal,

    // --- Main Dashboard: News & Worlds ---
    PrevBanner,
    NextBanner,
    SelectNewsTab(usize),
    SelectWorldAreaTab(usize),
    RefreshDashboardData,

    // --- Main Dashboard: Bottom Bar ---
    ToggleAccountPopover,
    ConfirmLogout,
    ToggleAreaPopover,
    SelectDataCenter(String),
    StartGamePressed,

    // --- Settings & Client Integrity ---
    StartVerify { deep_and_repair: bool },
    ToggleDarkMode,

    // --- Background Async Completions ---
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
    LocalLoginFinished(Result<LocalAuthStepResult, String>),
    AutoPatchProgress(String),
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
pub enum LocalAuthStepResult {
    Authenticated(sharlayan_core::config::SavedAuthSession),
    NeedSecondaryOtp {
        pending: sharlayan_cn::auth::PendingSecondaryOtp,
        prompt: String,
    },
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
