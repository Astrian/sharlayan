//! Full-width flush Bottom Dock (`ui/views/bottom_bar.rs`):
//! - Left: Account capsule (click / press `A` to open logout popover)
//! - Center/Right: Update status indicator + `[X]` Data Center selector
//! - Far Bottom-Right Corner: **Full-height bleed** (`0px` corner radius) `[A] 启动游戏` button!

use iced::widget::{button, column, container, horizontal_space, progress_bar, row, text};
use iced::{Alignment, Background, Border, Color, Element, Length, Padding};

use crate::ui::focus::FocusId;
use crate::ui::theme::{
    bar_surface_style, focusable_outline_button, primary_cta_button, PaletteTokens,
    BOTTOM_BAR_HEIGHT, FONT_BODY, FONT_LG, FONT_MD, FONT_SM, FONT_XS, RADIUS_MD, RADIUS_PILL,
    START_BTN_WIDTH,
};
use crate::ui::views::{controller_badge, status_dot, UiMessage};

#[derive(Debug, Clone)]
pub enum BottomActionState {
    CheckingVersion,
    Updating {
        progress_0_to_100: f32,
        detail: String,
    },
    Verifying {
        detail: String,
    },
    Ready {
        version_view: String,
    },
    Launching,
    Error(String),
}

pub struct BottomBarProps<'a> {
    pub palette: PaletteTokens,
    pub focus: FocusId,
    pub account_masked: &'a str,
    pub selected_area_name: &'a str,
    pub selected_area_open: bool,
    pub action_state: &'a BottomActionState,
}

pub fn view_bottom_bar<'a>(props: BottomBarProps<'a>) -> Element<'a, UiMessage> {
    let p = props.palette;

    // 1. Left: Account Capsule
    let acc_focused = props.focus == FocusId::BottomAccount;
    let account_capsule = button(
        row![
            container(text("账").size(FONT_SM).color(Color::WHITE))
                .width(34.0)
                .height(34.0)
                .align_x(Alignment::Center)
                .align_y(Alignment::Center)
                .style(move |_| container::Style {
                    background: Some(Background::Color(p.accent)),
                    border: Border {
                        color: Color::TRANSPARENT,
                        width: 0.0,
                        radius: RADIUS_PILL.into(),
                    },
                    ..Default::default()
                }),
            column![
                text("当前盛趣通行证").size(FONT_XS).color(p.text_muted),
                text(props.account_masked)
                    .size(FONT_BODY)
                    .color(p.text_primary),
            ]
            .spacing(1),
        ]
        .spacing(10)
        .align_y(Alignment::Center),
    )
    .padding(Padding::from([10.0, 16.0]))
    .style(focusable_outline_button(p, acc_focused, RADIUS_MD))
    .on_press(UiMessage::ToggleAccountPopover);

    // 2. Middle-Right: Update Status Indicator
    let status_widget: Element<'a, UiMessage> = match props.action_state {
        BottomActionState::CheckingVersion => column![
            text("正在检查客户端版本与补丁...").size(FONT_SM).color(p.text_secondary),
        ]
        .into(),
        BottomActionState::Updating {
            progress_0_to_100,
            detail,
        } => column![
            row![
                text(detail).size(FONT_XS).color(p.text_secondary),
                horizontal_space(),
                text(format!("{progress_0_to_100:.0}%"))
                    .size(FONT_XS)
                    .color(p.accent_active),
            ]
            .width(Length::Fixed(310.0)),
            progress_bar(0.0..=100.0, *progress_0_to_100)
                .width(Length::Fixed(310.0))
                .height(8.0)
                .style(move |_| progress_bar::Style {
                    background: Background::Color(p.bg_app),
                    bar: Background::Color(p.accent),
                    border: Border {
                        color: Color::TRANSPARENT,
                        width: 0.0,
                        radius: RADIUS_PILL.into(),
                    },
                }),
        ]
        .spacing(6)
        .into(),
        BottomActionState::Verifying { detail } => column![
            text(detail).size(FONT_SM).color(p.warning),
        ]
        .into(),
        BottomActionState::Ready { version_view } => column![
            row![
                status_dot(p.accent),
                text("客户端已就绪").size(FONT_SM).color(p.accent_active),
            ]
            .spacing(6)
            .align_y(Alignment::Center),
            text(version_view).size(FONT_XS).color(p.text_muted),
        ]
        .spacing(2)
        .into(),
        BottomActionState::Launching => column![
            text("正在换取大区票据并拉起游戏...").size(FONT_SM).color(p.accent_active),
        ]
        .into(),
        BottomActionState::Error(err) => column![
            text("状态提示").size(FONT_XS).color(p.danger),
            text(err).size(FONT_XS).color(p.danger),
        ]
        .max_width(300.0)
        .spacing(2)
        .into(),
    };

    // 3. Data Center Selector
    let area_focused = props.focus == FocusId::BottomAreaSelector;
    let dc_dot = if props.selected_area_open {
        p.accent
    } else {
        p.danger
    };
    let area_selector = button(
        row![
            controller_badge(p, "X", false),
            column![
                text("目标大区").size(FONT_XS).color(p.text_muted),
                row![
                    status_dot(dc_dot),
                    text(props.selected_area_name)
                        .size(FONT_MD)
                        .color(p.text_primary),
                    text("▾").size(FONT_SM).color(p.text_secondary),
                ]
                .spacing(6)
                .align_y(Alignment::Center),
            ]
            .spacing(1),
        ]
        .spacing(10)
        .align_y(Alignment::Center),
    )
    .padding(Padding::from([10.0, 16.0]))
    .style(focusable_outline_button(p, area_focused, RADIUS_MD))
    .on_press(UiMessage::ToggleAreaPopover);

    // 4. Full-Height Flush Bottom-Right Start Game Button (`radius = 0.0`!)
    let start_focused = props.focus == FocusId::BottomStartGame;
    let (cta_label, can_start) = match props.action_state {
        BottomActionState::CheckingVersion => ("检查版本中", false),
        BottomActionState::Updating {
            progress_0_to_100, ..
        } => {
            // Dynamic percentage shown inline via text below
            let _ = progress_0_to_100;
            ("自动更新中", false)
        }
        BottomActionState::Verifying { .. } => ("文件校验中", false),
        BottomActionState::Launching => ("正在启动...", false),
        BottomActionState::Ready { .. } | BottomActionState::Error(_) => {
            if props.selected_area_open {
                ("启动游戏", true)
            } else {
                ("大区维护中", false)
            }
        }
    };

    let cta_content: Element<'a, UiMessage> = if let BottomActionState::Updating {
        progress_0_to_100, ..
    } = props.action_state
    {
        column![
            text("正在自动更新").size(FONT_MD),
            text(format!("{progress_0_to_100:.0}%")).size(FONT_SM),
        ]
        .spacing(2)
        .align_x(Alignment::Center)
        .into()
    } else {
        row![
            controller_badge(p, "A", can_start),
            text(cta_label).size(FONT_LG),
        ]
        .spacing(10)
        .align_y(Alignment::Center)
        .into()
    };

    let start_btn = button(
        container(cta_content)
            .width(Length::Fill)
            .height(Length::Fill)
            .align_x(Alignment::Center)
            .align_y(Alignment::Center),
    )
    .padding(0.0)
    .width(Length::Fixed(START_BTN_WIDTH))
    .height(Length::Fill)
    .style(primary_cta_button(p, start_focused, 0.0));

    let start_btn = if can_start {
        start_btn.on_press(UiMessage::StartGamePressed)
    } else {
        start_btn
    };

    container(
        row![
            container(
                row![
                    account_capsule,
                    horizontal_space(),
                    status_widget,
                    area_selector,
                ]
                .spacing(18)
                .align_y(Alignment::Center)
                .height(Length::Fill),
            )
            .padding(Padding {
                top: 0.0,
                right: 18.0,
                bottom: 0.0,
                left: 20.0,
            })
            .width(Length::Fill)
            .height(Length::Fill),
            start_btn,
        ]
        .height(Length::Fill),
    )
    .width(Length::Fill)
    .height(Length::Fixed(BOTTOM_BAR_HEIGHT))
    .style(bar_surface_style(p, true))
    .into()
}
