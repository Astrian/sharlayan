//! Design tokens, color palettes, typography sizes, and reusable widget styles.
//!
//! Hand-editing guide:
//! - Tweak colors in [`PaletteTokens::light`] (official launcher silver-white + `emerald-500`)
//!   or [`PaletteTokens::dark`].
//! - Tweak layout spacing, corner radii, and font sizes in the constants at the top of this file.

use iced::border::Radius;
use iced::font::{Family, Stretch, Style as FontStyle, Weight};
use iced::gradient::Linear;
use iced::widget::{button, container, text_input};
use iced::{Background, Border, Color, Element, Font, Gradient, Radians, Shadow, Theme, Vector};

// ============================================================================
// Layout & Typography Constants (Logical px @ 960x540 16:9 @2x handheld canvas)
// At 2.0x integer Retina scale on 1920x1080, 12px logical = 24px physical,
// 16px logical = 32px physical.
// ============================================================================

pub const LOGICAL_WIDTH: f32 = 960.0;
pub const LOGICAL_HEIGHT: f32 = 540.0;

#[allow(dead_code)]
pub const BOTTOM_BAR_WIDTH: f32 = 944.0;
pub const BOTTOM_BAR_HEIGHT: f32 = 60.0;
pub const BOTTOM_BAR_MARGIN: f32 = 8.0;
pub const START_BTN_WIDTH: f32 = 174.0;
pub const LOADING_BOX_WIDTH: f32 = 228.0;

pub const RADIUS_SM: f32 = 8.0;
pub const RADIUS_MD: f32 = 8.0;
pub const RADIUS_LG: f32 = 12.0;
pub const RADIUS_PILL: f32 = 999.0;

pub const FOCUS_RING_WIDTH: f32 = 2.0;
/// `outline-2` (`2px` stroke) + `outline-offset-2` (`2px` gap) = `4px` constant outer bleed.
pub const FOCUS_OUTLINE_WIDTH: f32 = 2.0;
pub const FOCUS_OUTLINE_OFFSET: f32 = 2.0;
pub const FOCUS_OUTLINE_BLEED: f32 = FOCUS_OUTLINE_WIDTH + FOCUS_OUTLINE_OFFSET;

/// Display serif bold font (`Noto Serif SC Bold`, static TrueType `glyf` subset avoiding `swash 0.1` `CFF2` tofu).
pub const FONT_SERIF_BOLD: Font = Font {
    family: Family::Name("Noto Serif SC"),
    weight: Weight::Bold,
    stretch: Stretch::Normal,
    style: FontStyle::Normal,
};

/// 14-degree true-sheared CJK sans italic subset (`Sharlayan Sans Italic`, static TrueType `glyf`).
pub const FONT_SANS_ITALIC: Font = Font {
    family: Family::Name("Sharlayan Sans"),
    weight: Weight::Normal,
    stretch: Stretch::Normal,
    style: FontStyle::Italic,
};

pub const FONT_XS: f32 = 12.0;
pub const FONT_SM: f32 = 13.5;
pub const FONT_NEWS: f32 = 14.0;
pub const FONT_BODY: f32 = 16.0;
#[allow(dead_code)]
pub const FONT_MD: f32 = 16.0;
pub const FONT_LG: f32 = 24.0;
pub const FONT_XL: f32 = 32.0;
pub const FONT_SAS: f32 = 64.0;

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
#[allow(dead_code)]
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

#[allow(dead_code)]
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

#[allow(dead_code)]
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

/// Primary `emerald-500` CTA button (kept available for future upper-tab widgets).
#[allow(dead_code)]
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

// ============================================================================
// Figma 960x540 Login & Good-to-know Component Styles
// ============================================================================

/// Wraps any element in a zero-layout-shift `outline-2 outline-offset-2 outline-accent` ring.
///
/// Always reserves `FOCUS_OUTLINE_BLEED` (`4px`) padding so toggling `focused` never shifts geometry;
/// compensate parent left/top or item spacing by `4px` to match exact Figma inner coordinates.
pub fn with_focus_outline<'a, M: 'a>(
    element: impl Into<Element<'a, M>>,
    p: PaletteTokens,
    focused: bool,
    inner_radius: f32,
) -> Element<'a, M> {
    container(element)
        .padding(FOCUS_OUTLINE_BLEED)
        .style(move |_theme| container::Style {
            background: None,
            border: Border {
                color: if focused {
                    p.accent
                } else {
                    Color::TRANSPARENT
                },
                width: FOCUS_OUTLINE_WIDTH,
                radius: (inner_radius + FOCUS_OUTLINE_BLEED).into(),
            },
            ..Default::default()
        })
        .into()
}

/// Figma `login method list item` (`4:108`): `#10B981` when selected, transparent when default.
pub fn figma_rail_item_style(
    p: PaletteTokens,
    selected: bool,
) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |_theme, status| {
        let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
        let bg = if selected {
            if matches!(status, button::Status::Pressed) {
                p.accent_active
            } else {
                p.accent
            }
        } else if hovered {
            if p.is_dark {
                Color::from_rgba(1.0, 1.0, 1.0, 0.06)
            } else {
                Color::from_rgba(17.0 / 255.0, 24.0 / 255.0, 39.0 / 255.0, 0.05)
            }
        } else {
            Color::TRANSPARENT
        };
        button::Style {
            background: Some(Background::Color(bg)),
            text_color: if selected {
                Color::WHITE
            } else {
                p.text_primary
            },
            border: Border {
                color: Color::TRANSPARENT,
                width: 0.0,
                radius: RADIUS_MD.into(),
            },
            shadow: Shadow::default(),
        }
    }
}

/// Figma `Button/Primary` (`26:680`): `#10B981` default, `#059669` pressed, `8px` radius.
pub fn figma_primary_button_style(
    p: PaletteTokens,
) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |_theme, status| match status {
        button::Status::Disabled => button::Style {
            background: Some(Background::Color(p.bg_surface_alt)),
            text_color: p.text_muted,
            border: Border {
                color: p.border_subtle,
                width: 1.0,
                radius: RADIUS_MD.into(),
            },
            shadow: Shadow::default(),
        },
        button::Status::Pressed => button::Style {
            background: Some(Background::Color(p.accent_active)),
            text_color: Color::WHITE,
            border: Border {
                color: Color::TRANSPARENT,
                width: 0.0,
                radius: RADIUS_MD.into(),
            },
            shadow: Shadow::default(),
        },
        button::Status::Hovered => button::Style {
            background: Some(Background::Color(p.accent_hover)),
            text_color: Color::WHITE,
            border: Border {
                color: Color::TRANSPARENT,
                width: 0.0,
                radius: RADIUS_MD.into(),
            },
            shadow: Shadow::default(),
        },
        button::Status::Active => button::Style {
            background: Some(Background::Color(p.accent)),
            text_color: Color::WHITE,
            border: Border {
                color: Color::TRANSPARENT,
                width: 0.0,
                radius: RADIUS_MD.into(),
            },
            shadow: Shadow::default(),
        },
    }
}

/// Figma `Input box` (`26:2586`): `1px` border (`#CBD5E1` inactive, `#10B981` active, `#EF4444` error), `8px` radius.
pub fn figma_input_style(
    p: PaletteTokens,
    focused: bool,
    has_error: bool,
) -> impl Fn(&Theme, text_input::Status) -> text_input::Style {
    move |_theme, status| {
        let active = focused || matches!(status, text_input::Status::Focused);
        let border_color = if has_error {
            p.danger
        } else if active {
            p.accent
        } else {
            p.border_strong
        };
        text_input::Style {
            background: Background::Color(p.bg_surface),
            border: Border {
                color: border_color,
                width: 1.0,
                radius: RADIUS_MD.into(),
            },
            icon: p.text_muted,
            placeholder: if p.is_dark {
                p.text_muted
            } else {
                Color::from_rgba(71.0 / 255.0, 85.0 / 255.0, 105.0 / 255.0, 0.80)
            },
            value: p.text_primary,
            selection: p.accent_soft_bg,
        }
    }
}

/// Figma `Controller prompt item` (`26:1164` Default / `41:267` `Touch active`):
/// `p-[4px]`, `rounded-[4px]`, transparent default, `rgba(52, 211, 153, 0.25)` when pressed.
pub fn figma_controller_prompt_button_style(
    p: PaletteTokens,
) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |_theme, status| {
        let bg = match status {
            button::Status::Pressed => {
                Some(Background::Color(Color::from_rgba(
                    52.0 / 255.0,
                    211.0 / 255.0,
                    153.0 / 255.0,
                    0.25,
                )))
            }
            button::Status::Hovered => {
                Some(Background::Color(Color::from_rgba(
                    52.0 / 255.0,
                    211.0 / 255.0,
                    153.0 / 255.0,
                    if p.is_dark { 0.16 } else { 0.12 },
                )))
            }
            button::Status::Active | button::Status::Disabled => None,
        };
        button::Style {
            background: bg,
            text_color: p.text_secondary,
            border: Border {
                color: Color::TRANSPARENT,
                width: 0.0,
                radius: 4.0.into(),
            },
            shadow: Shadow::default(),
        }
    }
}

/// Figma 4-digit SAS card (`26:2016`): `60x85`, `bg-[rgba(15,23,42,0.08)]`, `2px` border `rgba(45,55,72,0.15)`, `rounded-[8px]`.
pub fn figma_sas_digit_box_style(p: PaletteTokens) -> impl Fn(&Theme) -> container::Style {
    move |_theme| container::Style {
        background: Some(Background::Color(if p.is_dark {
            Color::from_rgba(1.0, 1.0, 1.0, 0.08)
        } else {
            Color::from_rgba(15.0 / 255.0, 23.0 / 255.0, 42.0 / 255.0, 0.08)
        })),
        border: Border {
            color: if p.is_dark {
                Color::from_rgba(1.0, 1.0, 1.0, 0.18)
            } else {
                Color::from_rgba(45.0 / 255.0, 55.0 / 255.0, 72.0 / 255.0, 0.15)
            },
            width: 2.0,
            radius: RADIUS_MD.into(),
        },
        ..Default::default()
    }
}

// ============================================================================
// Figma 944x60 Floating Main Dashboard Bottom Bar Styles (`58:3045`)
// ============================================================================

/// Blends a sampled wallpaper zone color (`front` / `mid` / `back`) with the theme's Acrylic
/// luminosity tint so the 3-stop gradient achieves a Windows 11 Mica / Acrylic diffused glow
/// while suppressing sharp high-frequency wallpaper lines underneath.
pub fn blend_acrylic_stop(sampled: Color, is_dark: bool) -> Color {
    if is_dark {
        let base = rgb_hex(0x1A202C);
        let w = 0.22_f32;
        Color::from_rgba(
            sampled.r * w + base.r * (1.0 - w),
            sampled.g * w + base.g * (1.0 - w),
            sampled.b * w + base.b * (1.0 - w),
            0.88,
        )
    } else {
        let base = rgb_hex(0xF8FAFC);
        let w = 0.34_f32;
        Color::from_rgba(
            sampled.r * w + base.r * (1.0 - w),
            sampled.g * w + base.g * (1.0 - w),
            sampled.b * w + base.b * (1.0 - w),
            0.84,
        )
    }
}

/// Dedicated outer drop-shadow quad (`shadow-[0px_0px_8px_0px_rgba(0,0,0,0.5)]`) rendered behind
/// the translucent Acrylic bottom bar with `Color::TRANSPARENT` fill.
///
/// Separating the shadow onto its own unclipped `Color::TRANSPARENT` solid quad avoids two
/// `iced_wgpu 0.13` limitations:
/// 1. `gradient.wgsl` does not render `Style.shadow` on `Background::Gradient` quads;
/// 2. `solid.wgsl` darkens semi-transparent fills if `shadow` is attached to a non-zero-alpha quad.
pub fn figma_bottom_bar_shadow_style(p: PaletteTokens) -> impl Fn(&Theme) -> container::Style {
    move |_theme| container::Style {
        background: Some(Background::Color(Color::TRANSPARENT)),
        border: Border {
            color: Color::TRANSPARENT,
            width: 0.0,
            radius: RADIUS_LG.into(),
        },
        shadow: Shadow {
            color: Color::from_rgba(0.0, 0.0, 0.0, if p.is_dark { 0.36 } else { 0.20 }),
            offset: Vector::new(0.0, 0.0),
            blur_radius: BOTTOM_BAR_MARGIN,
        },
        ..Default::default()
    }
}

/// Outer `944 × 60` `rounded-[12px]` Acrylic/Mica Bottom Bar shell:
/// - No solid background color: uses a 3-stop horizontal Oklab `Gradient::Linear` (`0.0` 前 -> `0.5` 中 -> `1.0` 后)
///   tinted from `m_def.jpg`'s bottom strip, plus a `1px` specular glass rim border.
pub fn figma_bottom_bar_shell_style(
    p: PaletteTokens,
    acrylic_stops: Option<[Color; 3]>,
) -> impl Fn(&Theme) -> container::Style {
    let [c_front, c_mid, c_back] = match acrylic_stops {
        Some([f, m, b]) => [
            blend_acrylic_stop(f, p.is_dark),
            blend_acrylic_stop(m, p.is_dark),
            blend_acrylic_stop(b, p.is_dark),
        ],
        None if p.is_dark => [
            Color::from_rgba(26.0 / 255.0, 32.0 / 255.0, 44.0 / 255.0, 0.88),
            Color::from_rgba(30.0 / 255.0, 41.0 / 255.0, 59.0 / 255.0, 0.86),
            Color::from_rgba(23.0 / 255.0, 30.0 / 255.0, 42.0 / 255.0, 0.88),
        ],
        None => [
            Color::from_rgba(241.0 / 255.0, 245.0 / 255.0, 249.0 / 255.0, 0.86),
            Color::from_rgba(248.0 / 255.0, 250.0 / 255.0, 252.0 / 255.0, 0.83),
            Color::from_rgba(238.0 / 255.0, 242.0 / 255.0, 247.0 / 255.0, 0.86),
        ],
    };

    let specular_border = if p.is_dark {
        Color::from_rgba(1.0, 1.0, 1.0, 0.12)
    } else {
        Color::from_rgba(1.0, 1.0, 1.0, 0.58)
    };

    move |_theme| {
        let grad = Linear::new(Radians(std::f32::consts::FRAC_PI_2))
            .add_stop(0.0, c_front)
            .add_stop(0.5, c_mid)
            .add_stop(1.0, c_back);

        container::Style {
            background: Some(Background::Gradient(Gradient::Linear(grad))),
            border: Border {
                color: specular_border,
                width: 1.0,
                radius: RADIUS_LG.into(),
            },
            shadow: Shadow::default(),
            ..Default::default()
        }
    }
}

/// Figma `Tab item` (`58:3098`): `40 × 40`, `rounded-[4px]`, `bg-[#f8fafc]` at `50%` opacity + `2px` shadow when active.
pub fn figma_tab_item_button_style(
    p: PaletteTokens,
    active: bool,
) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |_theme, status| {
        let bg = match status {
            button::Status::Pressed => Some(Background::Color(Color::from_rgba(
                52.0 / 255.0,
                211.0 / 255.0,
                153.0 / 255.0,
                0.28,
            ))),
            button::Status::Hovered if !active => Some(Background::Color(if p.is_dark {
                Color::from_rgba(1.0, 1.0, 1.0, 0.08)
            } else {
                Color::from_rgba(248.0 / 255.0, 250.0 / 255.0, 252.0 / 255.0, 0.35)
            })),
            _ if active => Some(Background::Color(if p.is_dark {
                Color::from_rgba(248.0 / 255.0, 250.0 / 255.0, 252.0 / 255.0, 0.16)
            } else {
                Color::from_rgba(248.0 / 255.0, 250.0 / 255.0, 252.0 / 255.0, 0.65)
            })),
            _ => None,
        };
        button::Style {
            background: bg,
            text_color: p.text_primary,
            border: Border {
                color: Color::TRANSPARENT,
                width: 0.0,
                radius: 4.0.into(),
            },
            shadow: if active {
                Shadow {
                    color: Color::from_rgba(0.0, 0.0, 0.0, if p.is_dark { 0.25 } else { 0.10 }),
                    offset: Vector::new(0.0, 0.0),
                    blur_radius: 2.0,
                }
            } else {
                Shadow::default()
            },
        }
    }
}

/// Right-flush `174 × 60` `Launch btn` (`58:3062` / `58:3368`):
/// `bg-gradient-to-b from-[#10b981] to-[#06a973]`, left corners `0px`, right corners `12px`.
pub fn figma_launch_cta_button_style(
    p: PaletteTokens,
) -> impl Fn(&Theme, button::Status) -> button::Style {
    let right_cap_radius = Radius {
        top_left: 0.0,
        top_right: RADIUS_LG,
        bottom_right: RADIUS_LG,
        bottom_left: 0.0,
    };
    move |_theme, status| {
        let (top_c, bot_c) = match status {
            button::Status::Pressed => (rgb_hex(0x059669), rgb_hex(0x047857)),
            button::Status::Hovered => (p.accent_hover, rgb_hex(0x10B981)),
            button::Status::Active | button::Status::Disabled => {
                (rgb_hex(0x10B981), rgb_hex(0x06A973))
            }
        };
        let grad = Linear::new(Radians::PI)
            .add_stop(0.0, top_c)
            .add_stop(1.0, bot_c);
        button::Style {
            background: Some(Background::Gradient(Gradient::Linear(grad))),
            text_color: Color::WHITE,
            border: Border {
                color: Color::TRANSPARENT,
                width: 0.0,
                radius: right_cap_radius,
            },
            shadow: Shadow::default(),
        }
    }
}

/// Disabled right-flush surface (`58:3237` `还没开门`, transitional `请稍等`, and `58:3308` loading track):
/// `bg-[rgba(210,210,210,0.8)]` in light mode (`rgba(51,65,85,0.82)` in dark mode), right corners `12px`.
pub fn figma_right_disabled_surface_style(p: PaletteTokens) -> impl Fn(&Theme) -> container::Style {
    let right_cap_radius = Radius {
        top_left: 0.0,
        top_right: RADIUS_LG,
        bottom_right: RADIUS_LG,
        bottom_left: 0.0,
    };
    move |_theme| container::Style {
        background: Some(Background::Color(if p.is_dark {
            Color::from_rgba(51.0 / 255.0, 65.0 / 255.0, 85.0 / 255.0, 0.82)
        } else {
            Color::from_rgba(210.0 / 255.0, 210.0 / 255.0, 210.0 / 255.0, 0.80)
        })),
        border: Border {
            color: Color::TRANSPARENT,
            width: 0.0,
            radius: right_cap_radius,
        },
        ..Default::default()
    }
}

/// Bento module surface (`61:3386` / `95:1113` / `95:1268`):
/// - Default (`elevated = false`): Windows 11 Mica wallpaper-tinted translucent surface
///   (`alpha = 0.72` Light / `0.76` Dark), subtle `1px` specular edge, minimal ambient shadow.
/// - Hovered / Focused (`elevated = true`): Transitions to `100%` opaque (`#F8FAFC` Light /
///   `#1E293B` Dark) with deepened, wider-blur floating drop shadow and **no focus outline**.
pub fn bento_card_style(
    p: PaletteTokens,
    mica_tint: Option<Color>,
    elevated: bool,
    radius: f32,
) -> impl Fn(&Theme) -> container::Style {
    move |_theme| {
        if elevated {
            let bg = if p.is_dark {
                Color::from_rgb(30.0 / 255.0, 41.0 / 255.0, 59.0 / 255.0)
            } else {
                Color::from_rgb(248.0 / 255.0, 250.0 / 255.0, 252.0 / 255.0)
            };
            container::Style {
                text_color: Some(p.text_primary),
                background: Some(Background::Color(bg)),
                border: Border {
                    color: if p.is_dark {
                        Color::from_rgba(1.0, 1.0, 1.0, 0.14)
                    } else {
                        Color::from_rgba(1.0, 1.0, 1.0, 0.90)
                    },
                    width: 1.0,
                    radius: radius.into(),
                },
                shadow: Shadow {
                    color: if p.is_dark {
                        Color::from_rgba(0.0, 0.0, 0.0, 0.52)
                    } else {
                        Color::from_rgba(15.0 / 255.0, 23.0 / 255.0, 42.0 / 255.0, 0.24)
                    },
                    offset: Vector::new(0.0, 4.0),
                    blur_radius: 14.0,
                },
            }
        } else {
            let bg = match (p.is_dark, mica_tint) {
                (false, Some(t)) => {
                    let w = 0.12_f32;
                    Color::from_rgba(
                        (248.0 / 255.0) * (1.0 - w) + t.r * w,
                        (250.0 / 255.0) * (1.0 - w) + t.g * w,
                        (252.0 / 255.0) * (1.0 - w) + t.b * w,
                        0.72,
                    )
                }
                (false, None) => Color::from_rgba(248.0 / 255.0, 250.0 / 255.0, 252.0 / 255.0, 0.72),
                (true, Some(t)) => {
                    let w = 0.16_f32;
                    Color::from_rgba(
                        (24.0 / 255.0) * (1.0 - w) + t.r * w,
                        (32.0 / 255.0) * (1.0 - w) + t.g * w,
                        (46.0 / 255.0) * (1.0 - w) + t.b * w,
                        0.76,
                    )
                }
                (true, None) => Color::from_rgba(24.0 / 255.0, 32.0 / 255.0, 46.0 / 255.0, 0.76),
            };
            container::Style {
                text_color: Some(p.text_primary),
                background: Some(Background::Color(bg)),
                border: Border {
                    color: if p.is_dark {
                        Color::from_rgba(1.0, 1.0, 1.0, 0.08)
                    } else {
                        Color::from_rgba(1.0, 1.0, 1.0, 0.45)
                    },
                    width: 1.0,
                    radius: radius.into(),
                },
                shadow: Shadow {
                    color: Color::from_rgba(0.0, 0.0, 0.0, if p.is_dark { 0.16 } else { 0.05 }),
                    offset: Vector::new(0.0, 1.0),
                    blur_radius: 4.0,
                },
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn acrylic_stop_blending_preserves_tint_and_readability_in_both_themes() {
        let cool = Color::from_rgb(0.20, 0.45, 0.85);
        let warm = Color::from_rgb(0.88, 0.52, 0.22);

        let light_cool = blend_acrylic_stop(cool, false);
        let light_warm = blend_acrylic_stop(warm, false);
        assert!(light_cool.b > light_cool.r);
        assert!(light_warm.r > light_warm.b);
        assert!(light_cool.r > 0.65 && light_warm.g > 0.65);
        assert!((light_cool.a - 0.84).abs() < 1e-4);

        let dark_cool = blend_acrylic_stop(cool, true);
        let dark_warm = blend_acrylic_stop(warm, true);
        assert!(dark_cool.b > dark_cool.r);
        assert!(dark_warm.r > dark_warm.b);
        assert!(dark_cool.r < 0.35 && dark_warm.b < 0.35);
        assert!((dark_cool.a - 0.88).abs() < 1e-4);
    }
}
