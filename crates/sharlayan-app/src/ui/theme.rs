//! Design tokens, color palettes, typography sizes, and reusable widget styles.
//!
//! Hand-editing guide:
//! - Tweak colors in [`PaletteTokens::light`] (official launcher silver-white + `emerald-500`)
//!   or [`PaletteTokens::dark`].
//! - Tweak layout spacing, corner radii, and font sizes in the constants at the top of this file.

use iced::widget::{button, container, text_input};
use iced::{Background, Border, Color, Shadow, Theme, Vector};

// ============================================================================
// Layout & Typography Constants (Logical px @ 1200x675 16:9 handheld canvas)
// At 1.6x scale on 1920x1080, 14px logical = 22.4px physical (> 18px floor).
// ============================================================================

pub const LOGICAL_WIDTH: f32 = 1200.0;
pub const LOGICAL_HEIGHT: f32 = 675.0;
pub const GAMESCOPE_SCALE_FACTOR: f64 = 1.6;

pub const TOP_BAR_HEIGHT: f32 = 58.0;
pub const BOTTOM_BAR_HEIGHT: f32 = 84.0;
pub const START_BTN_WIDTH: f32 = 248.0;

pub const RADIUS_SM: f32 = 8.0;
pub const RADIUS_MD: f32 = 12.0;
pub const RADIUS_LG: f32 = 16.0;
pub const RADIUS_PILL: f32 = 999.0;

pub const FOCUS_RING_WIDTH: f32 = 2.5;

pub const FONT_XS: f32 = 12.5;
pub const FONT_SM: f32 = 14.0;
pub const FONT_BODY: f32 = 15.5;
pub const FONT_MD: f32 = 17.5;
pub const FONT_LG: f32 = 21.0;
pub const FONT_XL: f32 = 26.0;
pub const FONT_SAS: f32 = 44.0;

const fn rgb_hex(hex: u32) -> Color {
    Color::from_rgb(
        ((hex >> 16) & 0xFF) as f32 / 255.0,
        ((hex >> 8) & 0xFF) as f32 / 255.0,
        (hex & 0xFF) as f32 / 255.0,
    )
}

const fn rgba_hex(hex: u32, alpha: f32) -> Color {
    Color::from_rgba(
        ((hex >> 16) & 0xFF) as f32 / 255.0,
        ((hex >> 8) & 0xFF) as f32 / 255.0,
        (hex & 0xFF) as f32 / 255.0,
        alpha,
    )
}

/// Complete semantic color palette shared across all pure presentation views.
#[derive(Debug, Clone, Copy)]
pub struct PaletteTokens {
    pub is_dark: bool,
    pub bg_app: Color,
    pub bg_surface: Color,
    pub bg_surface_alt: Color,
    pub bg_overlay: Color,
    pub border_subtle: Color,
    pub border_strong: Color,
    pub text_primary: Color,
    pub text_secondary: Color,
    pub text_muted: Color,
    /// `emerald-500` (`#10B981`) matching `web/lan-auth`
    pub accent: Color,
    /// `emerald-400` (`#34D399`)
    pub accent_hover: Color,
    /// `emerald-600` (`#059669`)
    pub accent_active: Color,
    pub accent_soft_bg: Color,
    /// `amber-500` (`#F59E0B`) matching `web/lan-auth` SAS & notices
    pub warning: Color,
    pub warning_soft_bg: Color,
    pub warning_border: Color,
    /// `red-500` (`#EF4444`)
    pub danger: Color,
    pub danger_soft_bg: Color,
    pub badge_bg: Color,
    pub badge_text: Color,
}

impl PaletteTokens {
    /// Default theme: Official FFXIV 7.0 Launcher silver-alabaster light surfaces + `emerald-500`.
    pub const fn light() -> Self {
        Self {
            is_dark: false,
            bg_app: rgb_hex(0xF2F4F7),
            bg_surface: rgb_hex(0xFFFFFF),
            bg_surface_alt: rgb_hex(0xF8FAFC),
            bg_overlay: rgba_hex(0x0F172A, 0.45),
            border_subtle: rgb_hex(0xE2E8F0),
            border_strong: rgb_hex(0xCBD5E1),
            text_primary: rgb_hex(0x111827),
            text_secondary: rgb_hex(0x475569),
            text_muted: rgb_hex(0x94A3B8),
            accent: rgb_hex(0x10B981),
            accent_hover: rgb_hex(0x34D399),
            accent_active: rgb_hex(0x059669),
            accent_soft_bg: rgb_hex(0xECFDF5),
            warning: rgb_hex(0xD97706),
            warning_soft_bg: rgb_hex(0xFEF3C7),
            warning_border: rgb_hex(0xFDE68A),
            danger: rgb_hex(0xEF4444),
            danger_soft_bg: rgb_hex(0xFEF2F2),
            badge_bg: rgba_hex(0x0F172A, 0.08),
            badge_text: rgb_hex(0x334155),
        }
    }

    /// Optional dark theme for dim bedroom handheld sessions.
    pub const fn dark() -> Self {
        Self {
            is_dark: true,
            bg_app: rgb_hex(0x11151C),
            bg_surface: rgb_hex(0x1A202C),
            bg_surface_alt: rgb_hex(0x222938),
            bg_overlay: rgba_hex(0x020617, 0.70),
            border_subtle: rgb_hex(0x2D3748),
            border_strong: rgb_hex(0x4A5568),
            text_primary: rgb_hex(0xF1F5F9),
            text_secondary: rgb_hex(0x94A3B8),
            text_muted: rgb_hex(0x64748B),
            accent: rgb_hex(0x10B981),
            accent_hover: rgb_hex(0x34D399),
            accent_active: rgb_hex(0x059669),
            accent_soft_bg: rgba_hex(0x10B981, 0.16),
            warning: rgb_hex(0xF59E0B),
            warning_soft_bg: rgba_hex(0xF59E0B, 0.16),
            warning_border: rgba_hex(0xF59E0B, 0.40),
            danger: rgb_hex(0xF87171),
            danger_soft_bg: rgba_hex(0xEF4444, 0.18),
            badge_bg: rgba_hex(0xFFFFFF, 0.12),
            badge_text: rgb_hex(0xE2E8F0),
        }
    }

    pub const fn for_mode(dark_mode: bool) -> Self {
        if dark_mode {
            Self::dark()
        } else {
            Self::light()
        }
    }
}

// ============================================================================
// Reusable Container & Button Style Helpers
// ============================================================================

pub fn app_root_style(p: PaletteTokens) -> impl Fn(&Theme) -> container::Style {
    move |_theme| container::Style {
        background: Some(Background::Color(p.bg_app)),
        text_color: Some(p.text_primary),
        ..Default::default()
    }
}

pub fn card_style(p: PaletteTokens, radius: f32) -> impl Fn(&Theme) -> container::Style {
    move |_theme| container::Style {
        background: Some(Background::Color(p.bg_surface)),
        border: Border {
            color: p.border_subtle,
            width: 1.0,
            radius: radius.into(),
        },
        shadow: Shadow {
            color: Color::from_rgba(0.0, 0.0, 0.0, if p.is_dark { 0.25 } else { 0.04 }),
            offset: Vector::new(0.0, 2.0),
            blur_radius: 8.0,
        },
        ..Default::default()
    }
}

pub fn bar_surface_style(p: PaletteTokens, top_border: bool) -> impl Fn(&Theme) -> container::Style {
    move |_theme| container::Style {
        background: Some(Background::Color(p.bg_surface)),
        border: Border {
            color: p.border_subtle,
            width: if top_border { 1.0 } else { 0.0 },
            radius: 0.0.into(),
        },
        shadow: Shadow {
            color: Color::from_rgba(0.0, 0.0, 0.0, if p.is_dark { 0.30 } else { 0.06 }),
            offset: Vector::new(0.0, if top_border { -2.0 } else { 2.0 }),
            blur_radius: 10.0,
        },
        ..Default::default()
    }
}

pub fn sas_box_style(p: PaletteTokens) -> impl Fn(&Theme) -> container::Style {
    move |_theme| container::Style {
        background: Some(Background::Color(p.warning_soft_bg)),
        border: Border {
            color: p.warning_border,
            width: 2.0,
            radius: RADIUS_MD.into(),
        },
        ..Default::default()
    }
}

pub fn gamepad_badge_style(p: PaletteTokens, on_accent: bool) -> impl Fn(&Theme) -> container::Style {
    move |_theme| container::Style {
        background: Some(Background::Color(if on_accent {
            Color::from_rgba(0.0, 0.0, 0.0, 0.22)
        } else {
            p.badge_bg
        })),
        text_color: Some(if on_accent { Color::WHITE } else { p.badge_text }),
        border: Border {
            color: if on_accent {
                Color::from_rgba(1.0, 1.0, 1.0, 0.35)
            } else {
                p.border_strong
            },
            width: 1.0,
            radius: RADIUS_PILL.into(),
        },
        ..Default::default()
    }
}

/// Interactive surface button with crisp `emerald-500` gamepad Focus Ring.
pub fn focusable_ghost_button(
    p: PaletteTokens,
    focused: bool,
    selected: bool,
    radius: f32,
) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |_theme, status| {
        let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
        let bg = if selected {
            p.accent_soft_bg
        } else if focused || hovered {
            p.bg_surface_alt
        } else {
            Color::TRANSPARENT
        };
        let border_color = if focused {
            p.accent
        } else if selected {
            Color::from_rgba(p.accent.r, p.accent.g, p.accent.b, 0.45)
        } else {
            Color::TRANSPARENT
        };
        button::Style {
            background: Some(Background::Color(bg)),
            text_color: if selected { p.accent_active } else { p.text_primary },
            border: Border {
                color: border_color,
                width: if focused { FOCUS_RING_WIDTH } else { 1.0 },
                radius: radius.into(),
            },
            shadow: if focused {
                Shadow {
                    color: Color::from_rgba(p.accent.r, p.accent.g, p.accent.b, 0.28),
                    offset: Vector::new(0.0, 0.0),
                    blur_radius: 10.0,
                }
            } else {
                Shadow::default()
            },
        }
    }
}

/// Outlined pill/card button (used for Account capsule, Data Center selector, Settings actions).
pub fn focusable_outline_button(
    p: PaletteTokens,
    focused: bool,
    radius: f32,
) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |_theme, status| {
        let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
        button::Style {
            background: Some(Background::Color(if focused {
                p.accent_soft_bg
            } else if hovered {
                p.bg_surface_alt
            } else {
                p.bg_surface
            })),
            text_color: p.text_primary,
            border: Border {
                color: if focused { p.accent } else { p.border_strong },
                width: if focused { FOCUS_RING_WIDTH } else { 1.0 },
                radius: radius.into(),
            },
            shadow: if focused {
                Shadow {
                    color: Color::from_rgba(p.accent.r, p.accent.g, p.accent.b, 0.28),
                    offset: Vector::new(0.0, 0.0),
                    blur_radius: 10.0,
                }
            } else {
                Shadow::default()
            },
        }
    }
}

/// Primary `emerald-500` CTA button (supports square `0.0` radius for the full-height bottom-right Start Game button!).
pub fn primary_cta_button(
    p: PaletteTokens,
    focused: bool,
    radius: f32,
) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |_theme, status| match status {
        button::Status::Disabled => button::Style {
            background: Some(Background::Color(p.bg_surface_alt)),
            text_color: p.text_muted,
            border: Border {
                color: p.border_subtle,
                width: 1.0,
                radius: radius.into(),
            },
            shadow: Shadow::default(),
        },
        button::Status::Pressed => button::Style {
            background: Some(Background::Color(p.accent_active)),
            text_color: Color::WHITE,
            border: Border {
                color: Color::WHITE,
                width: if focused { 3.0 } else { 0.0 },
                radius: radius.into(),
            },
            shadow: Shadow::default(),
        },
        button::Status::Hovered | button::Status::Active => button::Style {
            background: Some(Background::Color(
                if matches!(status, button::Status::Hovered) || focused {
                    p.accent_hover
                } else {
                    p.accent
                },
            )),
            text_color: Color::WHITE,
            border: Border {
                color: if focused {
                    if p.is_dark {
                        Color::WHITE
                    } else {
                        rgb_hex(0x064E3B)
                    }
                } else {
                    Color::TRANSPARENT
                },
                width: if focused { 3.0 } else { 0.0 },
                radius: radius.into(),
            },
            shadow: if focused {
                Shadow {
                    color: Color::from_rgba(p.accent.r, p.accent.g, p.accent.b, 0.45),
                    offset: Vector::new(0.0, 0.0),
                    blur_radius: 14.0,
                }
            } else {
                Shadow::default()
            },
        },
    }
}

pub fn styled_text_input(
    p: PaletteTokens,
    focused: bool,
) -> impl Fn(&Theme, text_input::Status) -> text_input::Style {
    move |_theme, status| {
        let active = focused || matches!(status, text_input::Status::Focused);
        text_input::Style {
            background: Background::Color(p.bg_surface),
            border: Border {
                color: if active { p.accent } else { p.border_strong },
                width: if active { FOCUS_RING_WIDTH } else { 1.5 },
                radius: RADIUS_SM.into(),
            },
            icon: p.text_muted,
            placeholder: p.text_muted,
            value: p.text_primary,
            selection: p.accent_soft_bg,
        }
    }
}
