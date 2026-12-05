//! Pure presentation view modules and shared stateless UI helpers.
//!
//! All files inside `ui/views/` are side-effect-free layout functions taking read-only state slices
//! and emitting [`UiMessage`] values — safe to tweak spacing, colors, or element order by hand!

pub mod bottom_bar;
pub mod dashboard;
pub mod login;

use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

use iced::widget::{container, image, svg, text};
use iced::{Background, Border, Color, ContentFit, Element, Length, Padding};

use crate::ui::focus::{DashboardTab, LoginRailItem};
use crate::ui::gamepad::GamepadAction;
use crate::ui::theme::{gamepad_badge_style, PaletteTokens, FONT_XS, RADIUS_PILL};

#[derive(Debug, Clone)]
pub enum UiMessage {
    // --- Timer, Window & Input ---
    Tick250ms,
    WindowOpened(iced::window::Id),
    QueryWindowScale(iced::window::Id),
    WindowMetricsDetected {
        os_logical_size: iced::Size,
        os_scale: f32,
    },
    ToggleFullscreen,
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

    // --- Main Dashboard: Bento News, Links & Worlds ---
    OpenExternalUrl(String),
    OpenActiveBanner,
    PrevBanner,
    NextBanner,
    StepSelectedNews(isize),
    HoverNewsCarousel,
    HoverQuickLinkCard,
    HoverQuickLink(usize),
    HoverNewsRow(usize),
    SelectWorldAreaTab(usize),
    SelectDataCenter(String),
    RefreshDashboardData,

    // --- Main Dashboard: Floating Bottom Bar (`72:419`) ---
    SelectDashboardTab(DashboardTab),
    PrevDashboardTab,
    NextDashboardTab,
    QuitLauncherPressed,
    ConfirmLogout,
    StartGamePressed,

    // --- Settings & Client Integrity (`pref` tab) ---
    StartVerify { deep_and_repair: bool },
    ToggleDarkMode,

    // --- Background Async Completions ---
    MDefBackgroundLoaded(Option<Box<crate::ui::mica::LoadedWallpaperMicaBundle>>),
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
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SvgIcon {
    PhoneLockLine,
    QrScanLine,
    KeyboardBoxLine,
    DaoyuConfirmPhone,
    LanAwaitHourglass,
    ShutDownLine,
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
    ControllerAOutline,
    ControllerBOutline,
    ControllerOptionsOutline,
    ControllerDpadVerticalOutline,
    ControllerDpadLeftOutline,
    ControllerL1Outline,
    ControllerR1Outline,
    ControllerStickRHorizontal,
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
            Self::ControllerStickRHorizontal => {
                include_bytes!("../../../assets/icons/controller_stick_r_horizontal.svg")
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct SvgRasterCacheKey {
    icon: SvgIcon,
    phys_w: u32,
    phys_h: u32,
    tint_rgba: Option<[u8; 4]>,
}

fn svg_raster_cache() -> &'static Mutex<HashMap<SvgRasterCacheKey, image::Handle>> {
    static CACHE: OnceLock<Mutex<HashMap<SvgRasterCacheKey, image::Handle>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::with_capacity(32)))
}

/// Updates the effective physical pixel scale (`os_scale_factor * app_scale_factor`) used to
/// supersample [`SvgIcon`] assets to crisp `1:1` display resolution.
pub fn set_svg_raster_scale(effective_scale: f32) {
    let milli = (effective_scale.clamp(1.0, 4.0) * 1000.0).round() as u32;
    SVG_RASTER_SCALE_MILLI.store(milli.max(1000), Ordering::Relaxed);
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
                // `tiny_skia` stores premultiplied RGBA; unpremultiply cleanly after 16x averaging.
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

    let cached_handle = svg_raster_cache().lock().ok().and_then(|mut map| {
        if let Some(existing) = map.get(&key) {
            return Some(existing.clone());
        }
        let rgba = rasterize_supersampled_svg_rgba(icon, phys_w, phys_h, tint_rgba)?;
        let handle = image::Handle::from_rgba(phys_w, phys_h, rgba);
        map.insert(key, handle.clone());
        Some(handle)
    });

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
        let all_icons = [
            SvgIcon::PhoneLockLine,
            SvgIcon::QrScanLine,
            SvgIcon::KeyboardBoxLine,
            SvgIcon::DaoyuConfirmPhone,
            SvgIcon::LanAwaitHourglass,
            SvgIcon::ShutDownLine,
            SvgIcon::LogoutBoxRLine,
            SvgIcon::FileList3Line,
            SvgIcon::PulseLine,
            SvgIcon::Settings3Line,
            SvgIcon::GlobalLine,
            SvgIcon::Wallet3Line,
            SvgIcon::Store2Line,
            SvgIcon::CustomerService2Line,
            SvgIcon::PlantLine,
            SvgIcon::MedalLine,
            SvgIcon::ControllerAOutline,
            SvgIcon::ControllerBOutline,
            SvgIcon::ControllerOptionsOutline,
            SvgIcon::ControllerDpadVerticalOutline,
            SvgIcon::ControllerDpadLeftOutline,
            SvgIcon::ControllerL1Outline,
            SvgIcon::ControllerR1Outline,
            SvgIcon::ControllerStickRHorizontal,
            SvgIcon::RightStickHoverTag,
            SvgIcon::NewsNewBadge,
            SvgIcon::TagMaint,
            SvgIcon::TagIssue,
            SvgIcon::TagFix,
            SvgIcon::TagImp,
            SvgIcon::TagMaintImp,
            SvgIcon::TagIssueImp,
            SvgIcon::TagFixImp,
            SvgIcon::PageDiamond,
        ];

        for icon in all_icons {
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
            ) {
                None
            } else {
                Some([15, 23, 42, 255])
            };
            let rgba = rasterize_supersampled_svg_rgba(icon, 42, 42, tint)
                .unwrap_or_else(|| panic!("{icon:?} failed to rasterize at 42x42"));
            assert_eq!(rgba.len(), 42 * 42 * 4);
            let non_transparent_px = rgba.as_chunks::<4>().0.iter().filter(|px| px[3] > 0).count();
            assert!(
                non_transparent_px > 20,
                "{icon:?} rendered too few visible pixels: {non_transparent_px}"
            );
        }
    }
}
