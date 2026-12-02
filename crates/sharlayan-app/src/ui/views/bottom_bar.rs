//! Figma `944 × 60` Floating Frosted-Glass Main Dashboard Bottom Bar (`ui/views/bottom_bar.rs`).
//!
//! Implements all 4 Figma `Main - *` bottom bar states (`58:3041`, `58:3219`, `58:3258`, `58:3351`)
//! plus transitional `"请稍等"` status:
//! - Left (`58:3058` / `58:3358`): `som***@example.com` + red `logout-box-r-line` (`16×16`) or `"未登录"`
//! - Center (`58:3209`): `[L1]` + 3-Tab switcher (`news`, `systemstat` with Green/Yellow/Red DC bar, `pref`) + `[R1]`
//! - Right (`58:3062` / `58:3236` / `58:3275`):
//!   - Ready & Logged In -> `174 × 60` emerald gradient `"启动游戏"` (`Noto Serif SC Bold 24px`)
//!   - Unauthenticated -> `174 × 60` emerald gradient `"前往登录"` (`Noto Serif SC Bold 24px`)
//!   - Selected DC Maintenance -> `174 × 60` neutral grey `"还没开门"` (`Noto Serif SC Bold 24px`)
//!   - Transitional (`CheckingVersion` / `ApplyingPatch` / `Verifying` / `Launching`) -> `174 × 60` neutral grey `"请稍等"` (`MiSans 16px`)
//!   - Asset / Patch Downloading -> `250 × 60` progress bar (`92 GB / 140 GB - 1h 05m 29s`, `MiSans 12px`)

use iced::border::Radius;
use iced::widget::{button, column, container, horizontal_space, image, row, stack, text, vertical_space};
use iced::{Alignment, Background, Border, Color, ContentFit, Element, Length, Padding};

use crate::ui::focus::{DashboardTab, FocusId};
use crate::ui::theme::{
    figma_bottom_bar_shell_style, figma_controller_prompt_button_style,
    figma_launch_cta_button_style, figma_right_disabled_surface_style, figma_tab_item_button_style,
    with_focus_outline, PaletteTokens, BOTTOM_BAR_HEIGHT, BOTTOM_BAR_MARGIN, BOTTOM_BAR_WIDTH,
    FOCUS_OUTLINE_BLEED, FOCUS_OUTLINE_WIDTH, FONT_BODY, FONT_LG, FONT_SERIF_BOLD, FONT_XS,
    LOADING_BOX_WIDTH, RADIUS_LG, START_BTN_WIDTH,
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
    ApplyingPatch,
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
            | Self::ApplyingPatch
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
    pub frosted_bar_image: Option<&'a image::Handle>,
}

pub fn view_bottom_bar<'a>(props: BottomBarProps<'a>) -> Element<'a, UiMessage> {
    let p = props.palette;
    let can_start = props
        .action_state
        .can_launch_or_login(props.is_logged_in, props.selected_area_open);

    // ------------------------------------------------------------------------
    // 1. Left: Account Info + Logout (`58:3058` / `58:3358`)
    // ------------------------------------------------------------------------
    let left_account: Element<'a, UiMessage> = if props.is_logged_in {
        let acc_focused = props.focus == FocusId::BottomAccount;
        let inner_btn = button(
            row![
                text(props.account_masked)
                    .size(FONT_XS)
                    .color(p.text_secondary),
                svg_icon(SvgIcon::LogoutBoxRLine, 16.0, 16.0, Some(p.danger)),
            ]
            .spacing(4.0)
            .align_y(Alignment::Center),
        )
        .padding(Padding::from([4.0, 6.0]))
        .style(figma_controller_prompt_button_style(p))
        .on_press(UiMessage::ConfirmLogout);

        container(with_focus_outline(inner_btn, p, acc_focused, 4.0))
            .padding(Padding {
                top: 0.0,
                right: 0.0,
                bottom: 0.0,
                // `16px` Figma left inset minus `6px` button padding minus `4px` outline bleed = `6px`
                left: 16.0 - 6.0 - FOCUS_OUTLINE_BLEED,
            })
            .align_y(Alignment::Center)
            .height(Length::Fill)
            .into()
    } else {
        container(text("未登录").size(FONT_XS).color(p.text_secondary))
            .padding(Padding {
                top: 0.0,
                right: 0.0,
                bottom: 0.0,
                left: 16.0,
            })
            .align_y(Alignment::Center)
            .height(Length::Fill)
            .into()
    };

    // ------------------------------------------------------------------------
    // 2. Center: `[L1]` + 3-Tab Bar (`news` / `systemstat` / `pref`) + `[R1]` (`58:3209`)
    // ------------------------------------------------------------------------
    let l1_btn = button(
        container(svg_icon(
            SvgIcon::ControllerL1Outline,
            12.0,
            12.0,
            Some(p.text_secondary),
        ))
        .width(Length::Fixed(16.0))
        .height(Length::Fixed(16.0))
        .align_x(Alignment::Center)
        .align_y(Alignment::Center),
    )
    .padding(2.0)
    .style(figma_controller_prompt_button_style(p))
    .on_press(UiMessage::PrevDashboardTab);

    let r1_btn = button(
        container(svg_icon(
            SvgIcon::ControllerR1Outline,
            12.0,
            12.0,
            Some(p.text_secondary),
        ))
        .width(Length::Fixed(16.0))
        .height(Length::Fixed(16.0))
        .align_x(Alignment::Center)
        .align_y(Alignment::Center),
    )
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

    // `8px` Figma gap between `16×16` L1/R1 icon and `40×40` Tab item:
    // `2px` bumper button padding + `4px` tab focus bleed + `2px` row spacing = `8px` exact!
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
    // 3. Right: Primary Action (`174 × 60`) or Download Progress (`250 × 60`)
    // ------------------------------------------------------------------------
    let right_slot: Element<'a, UiMessage> = match props.action_state {
        BottomActionState::Downloading {
            ratio_0_to_1,
            status_text,
        } => view_loading_progress_box(p, *ratio_0_to_1, status_text),

        BottomActionState::CheckingVersion
        | BottomActionState::ApplyingPatch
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
    // 4. Assemble `944 × 60` Frosted Bar + Zero-Shift Outer Focus Ring for `Launch btn`
    // ------------------------------------------------------------------------
    let has_frosted = props.frosted_bar_image.is_some() && !p.is_dark;
    let bar_foreground = row![left_account, horizontal_space(), right_slot]
        .width(Length::Fill)
        .height(Length::Fill)
        .align_y(Alignment::Center);

    let inner_bar: Element<'a, UiMessage> = if let Some(frost_handle) =
        props.frosted_bar_image.filter(|_| !p.is_dark)
    {
        container(stack![
            image(frost_handle.clone())
                .width(Length::Fixed(BOTTOM_BAR_WIDTH))
                .height(Length::Fixed(BOTTOM_BAR_HEIGHT))
                .content_fit(ContentFit::Fill),
            bar_foreground,
            center_tabs,
        ])
        .width(Length::Fixed(BOTTOM_BAR_WIDTH))
        .height(Length::Fixed(BOTTOM_BAR_HEIGHT))
        .style(figma_bottom_bar_shell_style(p, has_frosted))
        .into()
    } else {
        container(stack![bar_foreground, center_tabs])
            .width(Length::Fixed(BOTTOM_BAR_WIDTH))
            .height(Length::Fixed(BOTTOM_BAR_HEIGHT))
            .style(figma_bottom_bar_shell_style(p, false))
            .into()
    };

    let start_focused = props.focus == FocusId::BottomStartGame && can_start;
    let launch_focus_ring_layer: Element<'a, UiMessage> = row![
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
    .width(Length::Fixed(BOTTOM_BAR_WIDTH + FOCUS_OUTLINE_BLEED * 2.0))
    .height(Length::Fixed(BOTTOM_BAR_HEIGHT + FOCUS_OUTLINE_BLEED * 2.0))
    .into();

    let outer_margin = BOTTOM_BAR_MARGIN - FOCUS_OUTLINE_BLEED; // `8.0 - 4.0 = 4.0`
    container(stack![
        launch_focus_ring_layer,
        container(inner_bar).padding(FOCUS_OUTLINE_BLEED),
    ])
    .padding(Padding {
        top: 0.0,
        right: outer_margin,
        bottom: outer_margin,
        left: outer_margin,
    })
    .width(Length::Fill)
    .align_x(Alignment::Center)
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
    // Smoothly round the right edge only when the fill enters the final `12px` right corner curve!
    let right_r = (fill_w - (LOADING_BOX_WIDTH - RADIUS_LG)).clamp(0.0, RADIUS_LG);

    let fill_layer = row![
        container(text(""))
            .width(Length::Fixed(fill_w))
            .height(Length::Fill)
            .style(move |_theme| container::Style {
                background: Some(Background::Color(if p.is_dark {
                    Color::from_rgba(16.0 / 255.0, 185.0 / 255.0, 129.0 / 255.0, 0.34)
                } else {
                    // Slightly deepened pastel emerald (`emerald-300` @ 42%) per user feedback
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
