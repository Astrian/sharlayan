//! Figma `944 × 60` Floating Mica Main Dashboard Bottom Bar (`ui/views/bottom_bar.rs`).
//!
//! Implements all 8 Figma `Bottom bar` (`72:419`) states with unified `174 × 60` narrow right status:
//! - Left (`72:347`): Red `shut-down-line` (`24×24` Hold-to-Quit button) + `4×4` separator dot +
//!   `som***@example.com` (or `"未登录"` when unauthenticated)
//! - Center (`72:350`): `[L1/LB]` + 3-Tab switcher (`news`, `systemstat` with Green/Yellow/Red DC bar, `pref`) + `[R1/RB]`
//! - Right (`174 × 60` across all variants):
//!   - Ready & Logged In -> `174 × 60` emerald gradient `"启动游戏"` (`Noto Serif SC Bold 24px`)
//!   - Unauthenticated (`Ready`) -> `174 × 60` emerald gradient `"前往登录"` (`Noto Serif SC Bold 24px`)
//!   - Await Install (`78:3566`) -> `174 × 60` emerald gradient `"安装游戏"` (`Noto Serif SC Bold 24px`)
//!   - Await Patch (`145:2011`) -> `174 × 60` emerald gradient `"更新可用"` (`Noto Serif SC Bold 24px`)
//!   - Selected DC Maintenance (`72:379`) -> `174 × 60` neutral grey `"还没开门"` (`Noto Serif SC Bold 24px`)
//!   - Transitional (`CheckingVersion` / `Verifying` / `Launching`) -> `174 × 60` neutral grey `"请稍等"` (`MiSans 16px`)
//!   - Downloading (`72:400`) / Asset Merging (`145:2637`) -> `174 × 60` narrow progress fill (`正在下载 - 约 1h` / `资源整理 - 约 1h`)
//! - Overhanging `Important ops tooltip` (`147:2886` / `147:2898` at `x=24, y=448`): `(A) 按住以关闭启动器`.

use iced::border::Radius;
use iced::mouse;
use iced::widget::{
    button, column, container, horizontal_space, mouse_area, row, stack, text, vertical_space,
};
use iced::{Alignment, Background, Border, Color, Element, Length, Padding};
use sharlayan_core::config::ControllerPromptStyle;

use crate::ui::focus::{DashboardTab, FocusId};
use crate::ui::mica::{mica_dock_backdrop, DualModeMicaSurface};
use crate::ui::theme::{
    figma_bottom_bar_shadow_style, figma_controller_prompt_button_style,
    figma_launch_cta_button_style, figma_right_disabled_surface_style, figma_tab_item_button_style,
    with_focus_outline, PaletteTokens, BOTTOM_BAR_HEIGHT, BOTTOM_BAR_MARGIN, FOCUS_OUTLINE_BLEED,
    FOCUS_OUTLINE_WIDTH, FONT_BODY, FONT_LG, FONT_SERIF_BOLD, FONT_XS, RADIUS_LG, RADIUS_PILL,
    START_BTN_WIDTH,
};
use crate::ui::views::{svg_icon, ControllerGlyphSet, SvgIcon, UiMessage};

/// Overall Data Center health indicator bar (`8 × 2`, `rounded-[3px]`) under the `systemstat` tab (`58:3157`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DcOverallIndicator {
    /// All DCs operational (`#10B981`).
    Green,
    /// One or some DCs down (`#D97706`).
    Yellow,
    /// All DCs down or in maintenance (`#EF4444`).
    Red,
}

#[derive(Debug, Clone)]
pub enum BottomActionState {
    CheckingVersion,
    AwaitInstall,
    AwaitPatch,
    CountingResources,
    Downloading {
        ratio_0_to_1: f32,
        dock_text: String,
    },
    DownloadPaused {
        is_install: bool,
    },
    DownloadError {
        is_install: bool,
    },
    ApplyingPatch {
        ratio_0_to_1: f32,
        dock_text: String,
    },
    AssetMergeError,
    Verifying,
    Ready,
    Launching,
}

impl BottomActionState {
    /// Returns true when the right-hand `174 × 60` primary CTA button is clickable.
    pub fn can_launch_or_login(&self, is_logged_in: bool, selected_area_open: bool) -> bool {
        match self {
            Self::AwaitInstall
            | Self::AwaitPatch
            | Self::DownloadPaused { .. }
            | Self::DownloadError { .. }
            | Self::AssetMergeError => true,
            Self::Ready => !is_logged_in || selected_area_open,
            Self::CheckingVersion
            | Self::CountingResources
            | Self::Downloading { .. }
            | Self::ApplyingPatch { .. }
            | Self::Verifying
            | Self::Launching => false,
        }
    }
}

pub struct BottomBarProps<'a> {
    pub palette: PaletteTokens,
    pub controller_style: ControllerPromptStyle,
    pub focus: FocusId,
    pub active_tab: DashboardTab,
    pub dc_indicator: DcOverallIndicator,
    pub pref_update_dot: bool,
    pub is_logged_in: bool,
    pub account_masked: &'a str,
    pub selected_area_open: bool,
    pub quit_locked: bool,
    pub action_state: &'a BottomActionState,
    pub bottom_bar_mica: Option<&'a DualModeMicaSurface>,
}

pub fn view_bottom_bar<'a>(props: BottomBarProps<'a>) -> Element<'a, UiMessage> {
    let p = props.palette;
    let glyphs = ControllerGlyphSet::for_style(props.controller_style);
    let can_start = props
        .action_state
        .can_launch_or_login(props.is_logged_in, props.selected_area_open);

    // ------------------------------------------------------------------------
    // 1. Left: Hold-to-Quit (`shut-down-line` `24×24`) + `4×4` Dot + Account (`72:347`)
    // ------------------------------------------------------------------------
    let quit_focused = props.focus == FocusId::BottomQuit && !props.quit_locked;
    let quit_tint = if props.quit_locked {
        Color {
            a: 0.35,
            ..p.danger
        }
    } else {
        p.danger
    };
    let quit_visual = container(svg_icon(SvgIcon::ShutDownLine, 24.0, 24.0, Some(quit_tint)))
        .padding(2.0);
    let quit_interactive: Element<'a, UiMessage> = if props.quit_locked {
        quit_visual.into()
    } else {
        mouse_area(quit_visual)
            .on_enter(UiMessage::HoverBottomQuit(true))
            .on_exit(UiMessage::HoverBottomQuit(false))
            .on_press(UiMessage::QuitHoldStarted)
            .on_release(UiMessage::QuitHoldReleased)
            .interaction(mouse::Interaction::Pointer)
            .into()
    };

    let sep_dot = container(text(""))
        .width(Length::Fixed(4.0))
        .height(Length::Fixed(4.0))
        .style(move |_theme| container::Style {
            background: Some(Background::Color(if p.is_dark {
                Color::from_rgb(100.0 / 255.0, 116.0 / 255.0, 139.0 / 255.0)
            } else {
                Color::from_rgb(203.0 / 255.0, 213.0 / 255.0, 225.0 / 255.0)
            })),
            border: Border {
                color: Color::TRANSPARENT,
                width: 0.0,
                radius: RADIUS_PILL.into(),
            },
            ..Default::default()
        });

    let account_display = if props.is_logged_in {
        props.account_masked
    } else {
        "未登录"
    };

    let left_slot: Element<'a, UiMessage> = container(
        row![
            with_focus_outline(quit_interactive, p, quit_focused, 4.0),
            row![
                sep_dot,
                text(account_display).size(FONT_XS).color(p.text_secondary),
            ]
            .spacing(8.0)
            .align_y(Alignment::Center),
        ]
        .spacing(2.0)
        .align_y(Alignment::Center),
    )
    .padding(Padding {
        top: 0.0,
        right: 0.0,
        bottom: 0.0,
        left: 16.0 - 2.0 - FOCUS_OUTLINE_BLEED,
    })
    .align_y(Alignment::Center)
    .height(Length::Fill)
    .into();

    // ------------------------------------------------------------------------
    // 2. Center: `[L1/LB]` + 3-Tab Bar (`news` / `systemstat` / `pref`) + `[R1/RB]` (`72:350`)
    // ------------------------------------------------------------------------
    let l1_btn = button(svg_icon(
        glyphs.bumper_left,
        24.0,
        24.0,
        Some(p.text_secondary),
    ))
    .padding(2.0)
    .style(figma_controller_prompt_button_style(p))
    .on_press(UiMessage::PrevDashboardTab);

    let r1_btn = button(svg_icon(
        glyphs.bumper_right,
        24.0,
        24.0,
        Some(p.text_secondary),
    ))
    .padding(2.0)
    .style(figma_controller_prompt_button_style(p))
    .on_press(UiMessage::NextDashboardTab);

    let mut tabs_row = row![].spacing(0.0).align_y(Alignment::Center);
    for tab in DashboardTab::ALL {
        let is_active = props.active_tab == tab;
        let is_focused = props.focus == FocusId::BottomTab(tab);
        tabs_row = tabs_row.push(view_tab_item(
            p,
            tab,
            is_active,
            is_focused,
            props.dc_indicator,
            props.pref_update_dot,
        ));
    }

    let center_tabs = container(
        row![l1_btn, tabs_row, r1_btn]
            .spacing(2.0)
            .align_y(Alignment::Center),
    )
    .width(Length::Fill)
    .height(Length::Fill)
    .align_x(Alignment::Center)
    .align_y(Alignment::Center);

    // ------------------------------------------------------------------------
    // 3. Right: Unified `174 × 60` (`START_BTN_WIDTH`) Primary Action or Narrow Progress
    // ------------------------------------------------------------------------
    let right_slot: Element<'a, UiMessage> = match props.action_state {
        BottomActionState::CountingResources => {
            view_narrow_loading_progress_box(p, 0.0, "正在下载 - 预统计")
        }
        BottomActionState::Downloading {
            ratio_0_to_1,
            dock_text,
        }
        | BottomActionState::ApplyingPatch {
            ratio_0_to_1,
            dock_text,
        } => view_narrow_loading_progress_box(p, *ratio_0_to_1, dock_text),

        BottomActionState::AwaitInstall
        | BottomActionState::DownloadPaused { is_install: true }
        | BottomActionState::DownloadError { is_install: true } => {
            view_active_launch_button(p, "安装游戏")
        }

        BottomActionState::AwaitPatch
        | BottomActionState::DownloadPaused { is_install: false }
        | BottomActionState::DownloadError { is_install: false }
        | BottomActionState::AssetMergeError => view_active_launch_button(p, "更新可用"),

        BottomActionState::CheckingVersion
        | BottomActionState::Verifying
        | BottomActionState::Launching => container(
            text("请稍等")
                .size(FONT_BODY)
                .color(p.text_secondary),
        )
        .width(Length::Fixed(START_BTN_WIDTH))
        .height(Length::Fill)
        .align_x(Alignment::Center)
        .align_y(Alignment::Center)
        .style(figma_right_disabled_surface_style(p))
        .into(),

        BottomActionState::Ready => {
            if !props.is_logged_in {
                view_active_launch_button(p, "前往登录")
            } else if props.selected_area_open {
                view_active_launch_button(p, "启动游戏")
            } else {
                container(
                    text("还没开门")
                        .font(FONT_SERIF_BOLD)
                        .size(FONT_LG)
                        .color(Color::WHITE),
                )
                .width(Length::Fixed(START_BTN_WIDTH))
                .height(Length::Fill)
                .align_x(Alignment::Center)
                .align_y(Alignment::Center)
                .style(figma_right_disabled_surface_style(p))
                .into()
            }
        }
    };

    // ------------------------------------------------------------------------
    // 4. Assemble Full-Width (`0.5rem = 8px` Margin) Mica Bar + Shadow + Focus Ring
    // ------------------------------------------------------------------------
    let bar_foreground = row![left_slot, horizontal_space(), right_slot]
        .width(Length::Fill)
        .height(Length::Fill)
        .align_y(Alignment::Center);

    let inner_bar: Element<'a, UiMessage> = stack![
        mica_dock_backdrop(p, props.bottom_bar_mica, BOTTOM_BAR_HEIGHT, RADIUS_LG),
        bar_foreground,
        center_tabs,
    ]
    .width(Length::Fill)
    .height(Length::Fixed(BOTTOM_BAR_HEIGHT))
    .into();

    let shadow_layer: Element<'a, UiMessage> = container(
        container(text(""))
            .width(Length::Fill)
            .height(Length::Fixed(BOTTOM_BAR_HEIGHT))
            .style(figma_bottom_bar_shadow_style(p)),
    )
    .padding(BOTTOM_BAR_MARGIN)
    .width(Length::Fill)
    .height(Length::Fill)
    .into();

    let bar_layer: Element<'a, UiMessage> = container(inner_bar)
        .padding(BOTTOM_BAR_MARGIN)
        .width(Length::Fill)
        .height(Length::Fill)
        .into();

    let start_focused = props.focus == FocusId::BottomStartGame && can_start;
    let ring_inset = BOTTOM_BAR_MARGIN - FOCUS_OUTLINE_BLEED; // `8.0 - 4.0 = 4.0`
    let launch_focus_ring_layer: Element<'a, UiMessage> = container(
        row![
            horizontal_space(),
            container(text(""))
                .width(Length::Fixed(START_BTN_WIDTH + FOCUS_OUTLINE_BLEED * 2.0))
                .height(Length::Fixed(BOTTOM_BAR_HEIGHT + FOCUS_OUTLINE_BLEED * 2.0))
                .style(move |_theme| container::Style {
                    background: None,
                    border: Border {
                        color: if start_focused {
                            p.accent
                        } else {
                            Color::TRANSPARENT
                        },
                        width: FOCUS_OUTLINE_WIDTH,
                        radius: Radius {
                            top_left: FOCUS_OUTLINE_BLEED,
                            top_right: RADIUS_LG + FOCUS_OUTLINE_BLEED,
                            bottom_right: RADIUS_LG + FOCUS_OUTLINE_BLEED,
                            bottom_left: FOCUS_OUTLINE_BLEED,
                        },
                    },
                    ..Default::default()
                }),
        ]
        .width(Length::Fill)
        .height(Length::Fixed(BOTTOM_BAR_HEIGHT + FOCUS_OUTLINE_BLEED * 2.0)),
    )
    .padding(ring_inset)
    .width(Length::Fill)
    .height(Length::Fill)
    .into();

    stack![shadow_layer, bar_layer, launch_focus_ring_layer]
        .width(Length::Fill)
        .height(Length::Fixed(BOTTOM_BAR_HEIGHT + BOTTOM_BAR_MARGIN * 2.0))
        .into()
}

/// Renders Figma `Important ops tooltip` (`147:2886` Default / `147:2898` `Press and hold`):
/// `135 × 36`, `rounded-[4px]`, `bg-[rgba(71,85,105,0.95)]`, floating at `(x = 24, y = 448)`
/// right above the bottom-left Quit Launcher icon (`147:2937`).
pub fn view_quit_hold_tooltip<'a>(
    controller_style: ControllerPromptStyle,
    hold_ratio: Option<f32>,
) -> Element<'a, UiMessage> {
    const TOOLTIP_W: f32 = 156.0;
    const TOOLTIP_H: f32 = 36.0;

    let glyphs = ControllerGlyphSet::for_style(controller_style);
    let text_color = Color::from_rgb(241.0 / 255.0, 245.0 / 255.0, 249.0 / 255.0); // `#F1F5F9`

    let base_bg: Element<'a, UiMessage> = container(text(""))
        .width(Length::Fixed(TOOLTIP_W))
        .height(Length::Fixed(TOOLTIP_H))
        .style(|_theme| container::Style {
            background: Some(Background::Color(Color::from_rgba(
                71.0 / 255.0,
                85.0 / 255.0,
                105.0 / 255.0,
                0.95,
            ))),
            border: Border {
                color: Color::TRANSPARENT,
                width: 0.0,
                radius: 4.0.into(),
            },
            ..Default::default()
        })
        .into();

    let fill_w = hold_ratio
        .map(|r| (TOOLTIP_W * r.clamp(0.0, 1.0)).round())
        .unwrap_or(0.0);
    let right_r = (fill_w - (TOOLTIP_W - 4.0)).clamp(0.0, 4.0);
    let progress_layer: Element<'a, UiMessage> = row![
        container(text(""))
            .width(Length::Fixed(fill_w))
            .height(Length::Fixed(TOOLTIP_H))
            .style(move |_theme| container::Style {
                background: Some(Background::Color(Color::from_rgba(
                    248.0 / 255.0,
                    250.0 / 255.0,
                    252.0 / 255.0,
                    0.22,
                ))),
                border: Border {
                    color: Color::TRANSPARENT,
                    width: 0.0,
                    radius: Radius {
                        top_left: 4.0,
                        top_right: right_r,
                        bottom_right: right_r,
                        bottom_left: 4.0,
                    },
                },
                ..Default::default()
            }),
        horizontal_space(),
    ]
    .width(Length::Fixed(TOOLTIP_W))
    .height(Length::Fixed(TOOLTIP_H))
    .into();

    let fg_row: Element<'a, UiMessage> = container(
        row![
            svg_icon(glyphs.a_outline, 24.0, 24.0, Some(text_color)),
            text("按住以关闭启动器")
                .size(FONT_XS)
                .color(text_color)
                .wrapping(text::Wrapping::None),
        ]
        .spacing(6.0)
        .align_y(Alignment::Center),
    )
    .padding(Padding::from([0.0, 10.0]))
    .width(Length::Fixed(TOOLTIP_W))
    .height(Length::Fixed(TOOLTIP_H))
    .align_x(Alignment::Center)
    .align_y(Alignment::Center)
    .into();

    let badge = stack![base_bg, progress_layer, fg_row]
        .width(Length::Fixed(TOOLTIP_W))
        .height(Length::Fixed(TOOLTIP_H));

    container(
        column![
            vertical_space(),
            row![
                container(badge).padding(Padding {
                    top: 0.0,
                    right: 0.0,
                    bottom: 56.0,
                    left: 24.0,
                }),
                horizontal_space(),
            ],
        ]
        .width(Length::Fill)
        .height(Length::Fill),
    )
    .width(Length::Fill)
    .height(Length::Fill)
    .into()
}

fn view_tab_item<'a>(
    p: PaletteTokens,
    tab: DashboardTab,
    active: bool,
    focused: bool,
    dc_indicator: DcOverallIndicator,
    pref_update_dot: bool,
) -> Element<'a, UiMessage> {
    let icon = match tab {
        DashboardTab::News => SvgIcon::FileList3Line,
        DashboardTab::SystemStat => SvgIcon::PulseLine,
        DashboardTab::Pref => SvgIcon::Settings3Line,
    };

    let centered_icon = container(svg_icon(icon, 24.0, 24.0, Some(p.text_primary)))
        .width(Length::Fixed(40.0))
        .height(Length::Fixed(40.0))
        .align_x(Alignment::Center)
        .align_y(Alignment::Center);

    let tab_inner: Element<'a, UiMessage> = if tab == DashboardTab::SystemStat {
        let ind_color = match dc_indicator {
            DcOverallIndicator::Green => p.accent,
            DcOverallIndicator::Yellow => p.warning,
            DcOverallIndicator::Red => p.danger,
        };
        let indicator_layer = column![
            vertical_space(),
            container(text(""))
                .width(Length::Fixed(8.0))
                .height(Length::Fixed(2.0))
                .style(move |_theme| container::Style {
                    background: Some(Background::Color(ind_color)),
                    border: Border {
                        color: Color::TRANSPARENT,
                        width: 0.0,
                        radius: 3.0.into(),
                    },
                    ..Default::default()
                }),
        ]
        .padding(Padding {
            top: 0.0,
            right: 0.0,
            bottom: 3.0,
            left: 0.0,
        })
        .width(Length::Fixed(40.0))
        .height(Length::Fixed(40.0))
        .align_x(Alignment::Center);

        stack![centered_icon, indicator_layer].into()
    } else if tab == DashboardTab::Pref && pref_update_dot {
        let dot_color = p.accent;
        let dot_layer = column![
            row![
                horizontal_space(),
                container(text(""))
                    .width(Length::Fixed(7.0))
                    .height(Length::Fixed(7.0))
                    .style(move |_theme| container::Style {
                        background: Some(Background::Color(dot_color)),
                        border: Border {
                            color: Color::TRANSPARENT,
                            width: 0.0,
                            radius: RADIUS_PILL.into(),
                        },
                        ..Default::default()
                    }),
            ]
            .width(Length::Fill),
            vertical_space(),
        ]
        .padding(Padding {
            top: 6.0,
            right: 6.0,
            bottom: 0.0,
            left: 0.0,
        })
        .width(Length::Fixed(40.0))
        .height(Length::Fixed(40.0));

        stack![centered_icon, dot_layer].into()
    } else {
        centered_icon.into()
    };

    let btn = button(tab_inner)
        .padding(0.0)
        .width(Length::Fixed(40.0))
        .height(Length::Fixed(40.0))
        .style(figma_tab_item_button_style(p, active))
        .on_press(UiMessage::SelectDashboardTab(tab));

    with_focus_outline(btn, p, focused, 4.0)
}

fn view_active_launch_button<'a>(p: PaletteTokens, label: &'a str) -> Element<'a, UiMessage> {
    button(
        container(
            text(label)
                .font(FONT_SERIF_BOLD)
                .size(FONT_LG)
                .color(Color::WHITE),
        )
        .width(Length::Fill)
        .height(Length::Fill)
        .align_x(Alignment::Center)
        .align_y(Alignment::Center),
    )
    .padding(0.0)
    .width(Length::Fixed(START_BTN_WIDTH))
    .height(Length::Fill)
    .style(figma_launch_cta_button_style(p))
    .on_press(UiMessage::StartGamePressed)
    .into()
}

/// Narrow `174 × 60` (`START_BTN_WIDTH`) progress fill matching Figma `72:400` (`正在下载 - 约 1h`)
/// and `145:2637` (`资源整理 - 约 1h`).
fn view_narrow_loading_progress_box<'a>(
    p: PaletteTokens,
    ratio_0_to_1: f32,
    status_text: &'a str,
) -> Element<'a, UiMessage> {
    let clamped = ratio_0_to_1.clamp(0.0, 1.0);
    let fill_w = (START_BTN_WIDTH * clamped).round();
    let right_r = (fill_w - (START_BTN_WIDTH - RADIUS_LG)).clamp(0.0, RADIUS_LG);

    let fill_layer = row![
        container(text(""))
            .width(Length::Fixed(fill_w))
            .height(Length::Fill)
            .style(move |_theme| container::Style {
                background: Some(Background::Color(if p.is_dark {
                    Color::from_rgba(16.0 / 255.0, 185.0 / 255.0, 129.0 / 255.0, 0.34)
                } else {
                    Color::from_rgba(236.0 / 255.0, 253.0 / 255.0, 245.0 / 255.0, 0.42)
                })),
                border: Border {
                    color: Color::TRANSPARENT,
                    width: 0.0,
                    radius: Radius {
                        top_left: 0.0,
                        top_right: right_r,
                        bottom_right: right_r,
                        bottom_left: 0.0,
                    },
                },
                ..Default::default()
            }),
        horizontal_space(),
    ]
    .width(Length::Fixed(START_BTN_WIDTH))
    .height(Length::Fill);

    let label_layer = container(
        text(status_text)
            .size(FONT_XS)
            .color(p.text_secondary)
            .wrapping(text::Wrapping::None),
    )
    .width(Length::Fixed(START_BTN_WIDTH))
    .height(Length::Fill)
    .align_x(Alignment::Center)
    .align_y(Alignment::Center);

    container(stack![fill_layer, label_layer])
        .width(Length::Fixed(START_BTN_WIDTH))
        .height(Length::Fill)
        .style(figma_right_disabled_surface_style(p))
        .into()
}
