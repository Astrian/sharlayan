//! Figma `944 × 60` Floating Acrylic Main Dashboard Bottom Bar (`ui/views/bottom_bar.rs`).
//!
//! Implements all Figma `Bottom bar` (`72:419`) states:
//! - Left (`72:347`): Red `shut-down-line` (`24×24` Quit Launcher button) + `4×4` separator dot +
//!   `som***@example.com` (or `"未登录"` when unauthenticated)
//! - Center (`72:350`): `[L1]` + 3-Tab switcher (`news`, `systemstat` with Green/Yellow/Red DC bar, `pref`) + `[R1]`
//! - Right (`72:357` / `72:376` / `72:395` / `72:415`):
//!   - Ready & Logged In -> `174 × 60` emerald gradient `"启动游戏"` (`Noto Serif SC Bold 24px`)
//!   - Unauthenticated -> `174 × 60` emerald gradient `"前往登录"` (`Noto Serif SC Bold 24px`)
//!   - Selected DC Maintenance -> `174 × 60` neutral grey `"还没开门"` (`Noto Serif SC Bold 24px`)
//!   - Transitional (`CheckingVersion` / `Verifying` / `Launching`) -> `174 × 60` neutral grey `"请稍等"` (`MiSans 16px`)
//!   - Asset / Patch Downloading & Merging -> `228 × 60` progress bar (`92 GB / 140 GB - 1h 05m 29s`, `MiSans 12px`)

use iced::border::Radius;
use iced::widget::{button, column, container, horizontal_space, row, stack, text, vertical_space};
use iced::{Alignment, Background, Border, Color, Element, Length, Padding};

use crate::ui::focus::{DashboardTab, FocusId};
use crate::ui::mica::{mica_dock_backdrop, DualModeMicaSurface};
use crate::ui::theme::{
    figma_bottom_bar_shadow_style, figma_controller_prompt_button_style,
    figma_launch_cta_button_style, figma_right_disabled_surface_style, figma_tab_item_button_style,
    with_focus_outline, PaletteTokens, BOTTOM_BAR_HEIGHT, BOTTOM_BAR_MARGIN, FOCUS_OUTLINE_BLEED,
    FOCUS_OUTLINE_WIDTH, FONT_BODY, FONT_LG, FONT_SERIF_BOLD, FONT_XS, LOADING_BOX_WIDTH,
    RADIUS_LG, RADIUS_PILL, START_BTN_WIDTH,
};
use crate::ui::views::{svg_icon, SvgIcon, UiMessage};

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
    Downloading {
        ratio_0_to_1: f32,
        status_text: String,
    },
    ApplyingPatch {
        ratio_0_to_1: f32,
        status_text: String,
    },
    Verifying,
    Ready,
    Launching,
    Error(String),
}

impl BottomActionState {
    /// Returns true when the right-hand primary button is clickable (`启动游戏` or `前往登录`).
    pub fn can_launch_or_login(&self, is_logged_in: bool, selected_area_open: bool) -> bool {
        match self {
            Self::Ready | Self::Error(_) => !is_logged_in || selected_area_open,
            Self::CheckingVersion
            | Self::Downloading { .. }
            | Self::ApplyingPatch { .. }
            | Self::Verifying
            | Self::Launching => false,
        }
    }
}

pub struct BottomBarProps<'a> {
    pub palette: PaletteTokens,
    pub focus: FocusId,
    pub active_tab: DashboardTab,
    pub dc_indicator: DcOverallIndicator,
    pub is_logged_in: bool,
    pub account_masked: &'a str,
    pub selected_area_open: bool,
    pub action_state: &'a BottomActionState,
    pub bottom_bar_mica: Option<&'a DualModeMicaSurface>,
}

pub fn view_bottom_bar<'a>(props: BottomBarProps<'a>) -> Element<'a, UiMessage> {
    let p = props.palette;
    let can_start = props
        .action_state
        .can_launch_or_login(props.is_logged_in, props.selected_area_open);

    // ------------------------------------------------------------------------
    // 1. Left: Quit Launcher (`shut-down-line` `24×24`) + `4×4` Dot + Account (`72:347`)
    // ------------------------------------------------------------------------
    let quit_focused = props.focus == FocusId::BottomQuit;
    let quit_btn = button(svg_icon(SvgIcon::ShutDownLine, 24.0, 24.0, Some(p.danger)))
        .padding(2.0)
        .style(figma_controller_prompt_button_style(p))
        .on_press(UiMessage::QuitLauncherPressed);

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

    // `8px` Figma gap between `24×24` power icon and `4×4` dot:
    // `2px` button padding + `4px` focus bleed + `2px` spacing = `8px` exact!
    let left_slot: Element<'a, UiMessage> = container(
        row![
            with_focus_outline(quit_btn, p, quit_focused, 4.0),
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
    // 2. Center: `[L1]` + 3-Tab Bar (`news` / `systemstat` / `pref`) + `[R1]` (`72:350`)
    // ------------------------------------------------------------------------
    let l1_btn = button(svg_icon(
        SvgIcon::ControllerL1Outline,
        24.0,
        24.0,
        Some(p.text_secondary),
    ))
    .padding(2.0)
    .style(figma_controller_prompt_button_style(p))
    .on_press(UiMessage::PrevDashboardTab);

    let r1_btn = button(svg_icon(
        SvgIcon::ControllerR1Outline,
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
    // 3. Right: Primary Action (`174 × 60`) or Download/Merge Progress (`228 × 60`)
    // ------------------------------------------------------------------------
    let right_slot: Element<'a, UiMessage> = match props.action_state {
        BottomActionState::Downloading {
            ratio_0_to_1,
            status_text,
        }
        | BottomActionState::ApplyingPatch {
            ratio_0_to_1,
            status_text,
        } => view_loading_progress_box(p, *ratio_0_to_1, status_text),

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

        BottomActionState::Ready | BottomActionState::Error(_) => {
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
    // 4. Assemble Full-Width (`0.5rem = 8px` Margin) Acrylic Bar + Shadow + Focus Ring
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

fn view_tab_item<'a>(
    p: PaletteTokens,
    tab: DashboardTab,
    active: bool,
    focused: bool,
    dc_indicator: DcOverallIndicator,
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

fn view_active_launch_button<'a>(
    p: PaletteTokens,
    label: &'a str,
) -> Element<'a, UiMessage> {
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

fn view_loading_progress_box<'a>(
    p: PaletteTokens,
    ratio_0_to_1: f32,
    status_text: &'a str,
) -> Element<'a, UiMessage> {
    let clamped = ratio_0_to_1.clamp(0.0, 1.0);
    let fill_w = (LOADING_BOX_WIDTH * clamped).round();
    let right_r = (fill_w - (LOADING_BOX_WIDTH - RADIUS_LG)).clamp(0.0, RADIUS_LG);

    let fill_layer = row![
        container(text(""))
            .width(Length::Fixed(fill_w))
            .height(Length::Fill)
            .style(move |_theme| container::Style {
                background: Some(Background::Color(if p.is_dark {
                    Color::from_rgba(16.0 / 255.0, 185.0 / 255.0, 129.0 / 255.0, 0.34)
                } else {
                    Color::from_rgba(110.0 / 255.0, 231.0 / 255.0, 183.0 / 255.0, 0.42)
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
    .width(Length::Fixed(LOADING_BOX_WIDTH))
    .height(Length::Fill);

    let label_layer = container(text(status_text).size(FONT_XS).color(p.text_secondary))
        .width(Length::Fixed(LOADING_BOX_WIDTH))
        .height(Length::Fill)
        .align_x(Alignment::Center)
        .align_y(Alignment::Center);

    container(stack![fill_layer, label_layer])
        .width(Length::Fixed(LOADING_BOX_WIDTH))
        .height(Length::Fill)
        .style(figma_right_disabled_surface_style(p))
        .into()
}
